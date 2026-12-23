use anyhow::{Context, Result, bail, ensure};
use bzip2::read::BzDecoder;
use sha2::{Digest, Sha256};
use std::{
    fs::File,
    io::{self, BufWriter, Read, Write},
    os::unix::fs::FileExt,
    path::Path,
};
use tempfile::NamedTempFile;

const RECIPE: &[u8] = include_bytes!("../assets/unified-encoder.recipe.bz2");
const SHA256: &str = "f7d0656c02a3f673f7da3eeb90054c29343b7d2e16b0fc628a77422afaae8558";
const GRAMMAR_RECIPE: &[u8] = include_bytes!("../assets/grammar.recipe.bz2");
pub const GRAMMAR_SHA256: &str = "0a3bf00159dc25254221eda9b3eae22046be822a3cc8ada2ecef04e8e8c69e01";
pub const MODEL: &str = "encoder.int8.onnx";
pub const WEIGHTS: &str = "encoder.weights";
pub const MODEL_BYTES: u64 = 526_091;
pub const WEIGHTS_BYTES: u64 = 653_524_992;
pub const SIGNED_BYTES: u64 = 654_756_023;
pub const FOUR_BIT_MODEL_BYTES: u64 = 1_052_441;
pub const FOUR_BIT_WEIGHTS_BYTES: u64 = 368_443_392;
const COPY: usize = 1 << 20;
const MAX_LENGTH: usize = 1 << 26;

pub fn supported() -> bool {
    #[cfg(target_arch = "x86_64")]
    return is_x86_feature_detected!("avxvnni") || is_x86_feature_detected!("avx512vnni");
    #[cfg(not(target_arch = "x86_64"))]
    false
}

pub fn encoder(source: &Path, folder: &Path) -> Result<()> {
    rebuild(RECIPE, SHA256, source, folder)
}

pub fn renew_graph(folder: &Path, stage: &Path) -> Result<()> {
    replace_graph(BzDecoder::new(RECIPE), SHA256, folder, stage)
}

pub fn grammar(source: &Path, folder: &Path) -> Result<()> {
    rebuild(GRAMMAR_RECIPE, GRAMMAR_SHA256, source, folder)
}

fn rebuild(recipe: &[u8], expected: &str, source: &Path, folder: &Path) -> Result<()> {
    let digest = apply(BzDecoder::new(recipe), &File::open(source)?, folder)?;
    ensure!(
        digest == expected,
        "The rebuilt model failed its SHA-256 check"
    );
    Ok(())
}

fn replace_graph(mut recipe: impl Read, expected: &str, folder: &Path, stage: &Path) -> Result<()> {
    let mut weights = File::open(folder.join(WEIGHTS))?;
    ensure!(&number::<5>(&mut recipe)? == b"HFR3\0", "Invalid recipe");
    let mut graph = vec![0; length(&mut recipe)?];
    recipe.read_exact(&mut graph).context("Truncated recipe")?;
    let mut digest = Sha256::new_with_prefix(&graph);
    io::copy(&mut weights, &mut digest)?;
    ensure!(
        format!("{:x}", digest.finalize()) == expected,
        "The installed weights failed their SHA-256 check"
    );
    let mut staged = NamedTempFile::new_in(stage)?;
    staged.write_all(&graph)?;
    staged.as_file().sync_all()?;
    staged.persist(folder.join(MODEL))?;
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

fn apply(mut recipe: impl Read, source: &File, folder: &Path) -> Result<String> {
    ensure!(&number::<4>(&mut recipe)? == b"HFR3", "Invalid recipe");
    let signed = source.metadata()?.len() == SIGNED_BYTES;
    let offset = |recipe: &mut _| -> Result<u64> {
        let offsets = [number(recipe)?, number(recipe)?];
        Ok(u64::from_le_bytes(offsets[usize::from(signed)]))
    };
    let mut output = BufWriter::new(File::create_new(folder.join(MODEL))?);
    let mut digest = Sha256::new();
    loop {
        let mut tag = [0];
        if recipe.read(&mut tag)? == 0 {
            break;
        }
        let mut emit = |bytes: &[u8]| -> Result<()> {
            digest.update(bytes);
            Ok(output.write_all(bytes)?)
        };
        match tag[0] {
            0 => {
                let mut bytes = vec![0; length(&mut recipe)?];
                recipe.read_exact(&mut bytes).context("Truncated recipe")?;
                emit(&bytes)?;
            }
            1 => {
                let mut offset = offset(&mut recipe)?;
                let mut left = length(&mut recipe)?;
                let mut block = vec![0; COPY.min(left)];
                while left > 0 {
                    let part = &mut block[..left.min(COPY)];
                    source.read_exact_at(part, offset)?;
                    emit(part)?;
                    offset += part.len() as u64;
                    left -= part.len();
                }
            }
            2 => {
                let offset = offset(&mut recipe)?;
                let (rows, columns) = (length(&mut recipe)?, length(&mut recipe)?);
                let size = rows.saturating_mul(columns);
                ensure!(size <= MAX_LENGTH, "Invalid recipe shape");
                let mut weights = vec![0; size];
                source.read_exact_at(&mut weights, offset)?;
                if !signed {
                    weights = (0..size)
                        .map(|at| weights[at % rows * columns + at / rows] ^ 0x80)
                        .collect();
                }
                emit(&weights)?;
            }
            3 => {
                output.into_inner()?.sync_all()?;
                output = BufWriter::new(File::create_new(folder.join(WEIGHTS))?);
            }
            4 => {
                let mut offset = offset(&mut recipe)?;
                let mut left = length(&mut recipe)?;
                let [zero, lowest] = [number(&mut recipe)?, number(&mut recipe)?]
                    .map(|value| f32::from(i16::from_le_bytes(value)));
                let scale = f32::from_le_bytes(number(&mut recipe)?);
                let mut block = vec![0; COPY.min(left * 4)];
                while left > 0 {
                    let part = &mut block[..COPY.min(left * 4)];
                    source.read_exact_at(part, offset)?;
                    let codes: Vec<_> = (part.as_chunks().0.iter())
                        .map(|weight| {
                            (f32::from_le_bytes(*weight) / scale).round_ties_even() + zero
                        })
                        .map(|code| code.clamp(lowest, lowest + 255.0) as i16 as u8)
                        .collect();
                    emit(&codes)?;
                    offset += part.len() as u64;
                    left -= codes.len();
                }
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

    const SOURCE: [u8; 6] = [1, 2, 3, 4, 5, 6];

    fn run(recipe: &[u8], source: &[u8], source_bytes: u64) -> Result<(String, Vec<u8>, Vec<u8>)> {
        let root = tempfile::tempdir()?;
        let path = root.path().join("source");
        fs::write(&path, source)?;
        File::options()
            .write(true)
            .open(&path)?
            .set_len(source_bytes)?;
        let digest = apply(recipe, &File::open(path)?, root.path())?;
        let read = |name| fs::read(root.path().join(name)).unwrap_or_default();
        Ok((digest, read(MODEL), read(WEIGHTS)))
    }

    #[test]
    fn applies_every_operation_and_rejects_damage() {
        let mut recipe = b"HFR3\x00\x02\0\0\0ab\x03".to_vec();
        recipe.extend(b"\x01\x01\0\0\0\0\0\0\0\x04\0\0\0\0\0\0\0\x02\0\0\0");
        recipe.extend([2].iter().chain(&[0; 16]));
        recipe.extend(b"\x02\0\0\0\x03\0\0\0");
        let (digest, model, output) = run(&recipe, &SOURCE, 6).unwrap();
        assert_eq!(model, b"ab");
        assert_eq!(output, [2, 3, 0x81, 0x84, 0x82, 0x85, 0x83, 0x86]);
        assert_eq!(
            digest,
            format!("{:x}", Sha256::digest([&model[..], &output].concat()))
        );
        let (_, _, output) = run(&recipe, &SOURCE, SIGNED_BYTES).unwrap();
        assert_eq!(output, [5, 6, 1, 2, 3, 4, 5, 6]);

        for damaged in [
            &recipe[..recipe.len() - 1],
            b"nope",
            b"HFR3\x09",
            b"HFR3\x01\xff\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\x02\0\0\0",
        ] {
            assert!(run(damaged, &SOURCE, 6).is_err());
        }
    }

    #[test]
    fn a_new_graph_replaces_the_old_one_only_beside_the_right_weights() {
        let folder = tempfile::tempdir().unwrap();
        let read = || fs::read(folder.path().join(MODEL)).unwrap();
        fs::write(folder.path().join(MODEL), b"old").unwrap();
        let expected = format!("{:x}", Sha256::digest(b"abweights"));
        let stage = tempfile::tempdir().unwrap();
        let recipe = &b"HFR3\0\x02\0\0\0ab\x03"[..];
        let renew = |stage: &Path| replace_graph(recipe, &expected, folder.path(), stage);
        assert!(renew(stage.path()).is_err());
        fs::write(folder.path().join(WEIGHTS), b"damaged").unwrap();
        assert!(renew(stage.path()).is_err());
        fs::write(folder.path().join(WEIGHTS), b"weights").unwrap();
        assert!(renew(&stage.path().join("missing")).is_err());
        assert_eq!(read(), b"old");
        renew(stage.path()).unwrap();
        assert_eq!(read(), b"ab");
        assert_eq!(fs::read_dir(folder.path()).unwrap().count(), 2);
    }

    #[test]
    fn float_weights_round_half_to_even_and_stay_in_range() {
        let mut recipe = b"HFR3\x04\x04\0\0\0\0\0\0\0".to_vec();
        recipe.extend([0; 8].iter().chain(&[5, 0, 0, 0]));
        for (zero, lowest, want) in [
            (0_i16, -128_i16, [0, 0, 2, 0x80, 127]),
            (100, 0, [100, 100, 102, 0, 255]),
        ] {
            let end = [
                &zero.to_le_bytes()[..],
                &lowest.to_le_bytes(),
                &0.5_f32.to_le_bytes(),
            ];
            let weights = [9.0_f32, 0.25, -0.25, 0.75, -100.0, 100.0].map(f32::to_le_bytes);
            let round = [&recipe[..], &end.concat()].concat();
            assert_eq!(run(&round, weights.as_flattened(), 24).unwrap().1, want);
        }
    }
}
