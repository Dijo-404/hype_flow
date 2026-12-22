//! Rebuilds the published Unified encoder on this machine from a small recipe.
//!
//! The result keeps 29 convolutions in float32 and stores matrix weights as signed bytes,
//! which AVX-VNNI kernels need. `tools/rebuild-encoder.py` writes the recipe.

use anyhow::{Context, Result, bail, ensure};
use bzip2::read::BzDecoder;
use sha2::{Digest, Sha256};
use std::{
    fs::File,
    io::{BufWriter, Read, Write},
    os::unix::fs::FileExt,
    path::Path,
};

const RECIPE: &[u8] = include_bytes!("../assets/unified-encoder.recipe.bz2");
const SHA256: &str = "085e7c1d959847e2c0f089fcce880425d195ea83aaf05f2c6c46ad68bb99e5e5";
/// Growth of the encoder file over the published one.
pub const EXTRA_BYTES: u64 = 715_471;
const BLOCK: usize = 1 << 20;
// Larger than any tensor or literal in the recipe.
const MAX_LENGTH: usize = 1 << 26;

/// Signed weights saturate, and lose accuracy, on x86 CPUs without VNNI.
pub fn supported() -> bool {
    #[cfg(target_arch = "x86_64")]
    return is_x86_feature_detected!("avxvnni") || is_x86_feature_detected!("avx512vnni");
    #[cfg(not(target_arch = "x86_64"))]
    false
}

pub fn encoder(source: &Path, target: &Path) -> Result<()> {
    let digest = apply(BzDecoder::new(RECIPE), &File::open(source)?, target)?;
    ensure!(
        digest == SHA256,
        "The rebuilt speech model failed its SHA-256 check"
    );
    Ok(())
}

fn number<const N: usize>(input: &mut impl Read) -> Result<[u8; N]> {
    let mut bytes = [0; N];
    input.read_exact(&mut bytes).context("Truncated recipe")?;
    Ok(bytes)
}

fn length(input: &mut impl Read) -> Result<usize> {
    let length = u32::from_le_bytes(number(input)?) as usize;
    ensure!(length <= MAX_LENGTH, "Invalid recipe length");
    Ok(length)
}

fn apply(mut recipe: impl Read, source: &File, target: &Path) -> Result<String> {
    ensure!(&number::<4>(&mut recipe)? == b"HFR1", "Invalid recipe");
    let mut output = BufWriter::new(File::create_new(target)?);
    let mut digest = Sha256::new();
    let mut emit = |bytes: &[u8]| -> Result<()> {
        digest.update(bytes);
        output.write_all(bytes)?;
        Ok(())
    };
    loop {
        let mut tag = [0];
        if recipe.read(&mut tag)? == 0 {
            break;
        }
        match tag[0] {
            0 => {
                let mut bytes = vec![0; length(&mut recipe)?];
                recipe.read_exact(&mut bytes).context("Truncated recipe")?;
                emit(&bytes)?;
            }
            tag @ (1 | 2) => {
                let mut offset = u64::from_le_bytes(number(&mut recipe)?);
                let mut left = length(&mut recipe)?;
                let mut block = vec![0; BLOCK.min(left)];
                while left > 0 {
                    let part = &mut block[..left.min(BLOCK)];
                    source.read_exact_at(part, offset)?;
                    if tag == 2 {
                        part.iter_mut().for_each(|byte| *byte ^= 0x80);
                    }
                    emit(part)?;
                    offset += part.len() as u64;
                    left -= part.len();
                }
            }
            3 => {
                let offset = u64::from_le_bytes(number(&mut recipe)?);
                let (rows, columns) = (length(&mut recipe)?, length(&mut recipe)?);
                ensure!(
                    rows.checked_mul(columns)
                        .is_some_and(|size| size <= MAX_LENGTH),
                    "Invalid recipe shape"
                );
                let mut input = vec![0; rows * columns];
                source.read_exact_at(&mut input, offset)?;
                let mut turned = Vec::with_capacity(input.len());
                for column in 0..columns {
                    turned.extend((0..rows).map(|row| input[row * columns + column] ^ 0x80));
                }
                emit(&turned)?;
            }
            _ => bail!("Invalid recipe operation"),
        }
    }
    output.into_inner()?.sync_all()?;
    Ok(format!("{:x}", digest.finalize()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    #[ignore = "needs the published encoder in HYPE_FLOW_PUBLISHED_ENCODER"]
    fn rebuilds_the_published_encoder() {
        let source = std::env::var_os("HYPE_FLOW_PUBLISHED_ENCODER").unwrap();
        let root = tempfile::tempdir_in(".").unwrap();
        let target = root.path().join("encoder");
        encoder(Path::new(&source), &target).unwrap();
        let growth = fs::metadata(target).unwrap().len() - fs::metadata(source).unwrap().len();
        assert_eq!(growth, EXTRA_BYTES);
    }

    #[test]
    fn applies_every_operation_and_rejects_damage() {
        let root = tempfile::tempdir().unwrap();
        let source = root.path().join("source");
        fs::write(&source, [1, 2, 3, 4, 5, 6]).unwrap();
        let source = File::open(source).unwrap();
        let mut recipe = b"HFR1\x00\x02\0\0\0ab".to_vec();
        recipe.extend(b"\x01\x04\0\0\0\0\0\0\0\x02\0\0\0");
        recipe.extend(b"\x02\0\0\0\0\0\0\0\0\x02\0\0\0");
        recipe.extend(b"\x03\0\0\0\0\0\0\0\0\x02\0\0\0\x03\0\0\0");
        let target = root.path().join("target");
        let digest = apply(&recipe[..], &source, &target).unwrap();
        let expected = [
            b'a', b'b', 5, 6, 0x81, 0x82, 0x81, 0x84, 0x82, 0x85, 0x83, 0x86,
        ];
        assert_eq!(fs::read(target).unwrap(), expected);
        assert_eq!(digest, format!("{:x}", Sha256::digest(expected)));
        for (name, damaged) in [
            ("short", &recipe[..recipe.len() - 1]),
            ("magic", b"nope".as_slice()),
            ("tag", b"HFR1\x09"),
            ("range", b"HFR1\x01\x05\0\0\0\0\0\0\0\x02\0\0\0"),
        ] {
            assert!(apply(damaged, &source, &root.path().join(name)).is_err());
        }
    }
}
