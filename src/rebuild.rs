use anyhow::{Context, Result, bail, ensure};
use bzip2::read::BzDecoder;
use sha2::{Digest, Sha256};
use std::{
    fs::File,
    io::{BufWriter, Read, Write},
    os::unix::fs::FileExt,
    path::Path,
    thread,
};

const RECIPE: &[u8] = include_bytes!("../assets/unified-encoder.recipe.bz2");
const SHA256: &str = "468726c0872410f258970fb35ce157020fb82887599ec77b59685a3ccbb66968";
pub const MODEL: &str = "encoder.int8.onnx";
pub const WEIGHTS: &str = "encoder.weights";
pub const MODEL_BYTES: u64 = 1_052_441;
pub const WEIGHTS_BYTES: u64 = 368_443_392;
pub const SIGNED_BYTES: u64 = 654_756_023;
const COPY: usize = 1 << 20;
const MAX_LENGTH: usize = 1 << 26;
const BLOCK: usize = 128;

pub fn supported() -> bool {
    #[cfg(target_arch = "x86_64")]
    return is_x86_feature_detected!("avxvnni") || is_x86_feature_detected!("avx512vnni");
    #[cfg(not(target_arch = "x86_64"))]
    false
}

pub fn encoder(source: &Path, folder: &Path) -> Result<()> {
    let digest = apply(BzDecoder::new(RECIPE), &File::open(source)?, folder)?;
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

fn apply(mut recipe: impl Read, source: &File, folder: &Path) -> Result<String> {
    ensure!(&number::<4>(&mut recipe)? == b"HFR2", "Invalid recipe");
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
                let (inputs, outputs) = (length(&mut recipe)?, length(&mut recipe)?);
                let [zero, turned] = number(&mut recipe)?;
                let scale = f32::from_le_bytes(number(&mut recipe)?);
                let size = inputs.saturating_mul(outputs);
                ensure!(
                    size > 0 && size <= MAX_LENGTH && inputs.is_multiple_of(BLOCK),
                    "Invalid recipe shape"
                );
                let mut weights = vec![0; size];
                source.read_exact_at(&mut weights, offset)?;
                let flip = if signed { 0x80 } else { 0 };
                let turned = turned == 1 && !signed;
                let weight = |block: usize, index: usize| {
                    let (output, input) = (block * BLOCK / inputs, block * BLOCK % inputs + index);
                    let place = if turned {
                        output * inputs + input
                    } else {
                        input * outputs + output
                    };
                    i16::from(weights[place] ^ flip) - i16::from(zero)
                };
                let (codes, scales) = quantize(size / BLOCK, scale, weight);
                emit(codes.as_flattened())?;
                emit(scales.as_flattened())?;
            }
            3 => {
                output.into_inner()?.sync_all()?;
                output = BufWriter::new(File::create_new(folder.join(WEIGHTS))?);
            }
            _ => bail!("Invalid recipe operation"),
        }
    }
    output.into_inner()?.sync_all()?;
    Ok(format!("{:x}", digest.finalize()))
}

type Codes = [u8; BLOCK / 2];

fn quantize(
    blocks: usize,
    scale: f32,
    weight: impl Fn(usize, usize) -> i16 + Sync,
) -> (Vec<Codes>, Vec<[u8; 4]>) {
    let mut codes = vec![[0; BLOCK / 2]; blocks];
    let mut scales = vec![[0; 4]; blocks];
    let share = blocks.div_ceil(thread::available_parallelism().map_or(1, usize::from));
    thread::scope(|scope| {
        let shares = codes.chunks_mut(share).zip(scales.chunks_mut(share));
        for (part, (codes, scales)) in shares.enumerate() {
            let weight = &weight;
            scope.spawn(move || {
                for (index, (codes, stored)) in codes.iter_mut().zip(scales).enumerate() {
                    let values = std::array::from_fn(|at| weight(part * share + index, at));
                    let step = best_step(&values);
                    let encoded = encode(&values, 1.0 / step);
                    for (pair, code) in encoded.as_chunks::<2>().0.iter().zip(codes) {
                        let [low, high] = pair.map(|value| (value + 8) as u8);
                        *code = low | high << 4;
                    }
                    *stored = ((step * f64::from(scale)) as f32).to_le_bytes();
                }
            });
        }
    });
    (codes, scales)
}

fn encode(values: &[i16; BLOCK], inverse: f64) -> [i16; BLOCK] {
    // Adding this rounds half to even with plain vector instructions, the same on every CPU.
    const ROUND: f32 = 12_582_912.0;
    let inverse = inverse as f32;
    values.map(|value| (f32::from(value) * inverse + ROUND - ROUND).clamp(-8.0, 7.0) as i16)
}

fn best_step(values: &[i16; BLOCK]) -> f64 {
    let squares: i32 = values
        .iter()
        .map(|&value| i32::from(value) * i32::from(value))
        .sum();
    let spread = (f64::from(squares) / BLOCK as f64).sqrt();
    let peak = values.iter().fold(0, |peak: i16, &value| {
        if value.abs() > peak.abs() {
            value
        } else {
            peak
        }
    });
    let (mut best, mut step) = (0.0, 0.0);
    for percent in (60..106).step_by(3) {
        let codes = encode(values, -800.0 / f64::from(i32::from(peak) * percent));
        let mut sums = [0; 4];
        for (&value, code) in values.iter().zip(codes) {
            let (size, product, square) = (value.abs(), value * code, code * code);
            sums[0] += i32::from(size) * i32::from(product);
            sums[1] += i32::from(product);
            sums[2] += i32::from(size) * i32::from(square);
            sums[3] += i32::from(square);
        }
        let [top, top_plain, bottom, bottom_plain] = sums.map(f64::from);
        let (top, bottom) = (top + spread * top_plain, bottom + spread * bottom_plain);
        let gain = top * top / bottom;
        if gain > best {
            (best, step) = (gain, top / bottom);
        }
    }
    step
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    fn run(recipe: &[u8], source: &[u8]) -> Result<(String, Vec<u8>, Vec<u8>)> {
        let root = tempfile::tempdir()?;
        let path = root.path().join("source");
        fs::write(&path, source)?;
        let digest = apply(recipe, &File::open(path)?, root.path())?;
        let read = |name| fs::read(root.path().join(name)).unwrap_or_default();
        Ok((digest, read(MODEL), read(WEIGHTS)))
    }

    #[test]
    fn applies_every_operation_and_rejects_damage() {
        let mut weights = [10_u8; 256];
        for (index, weight) in weights.iter_mut().step_by(2).enumerate() {
            *weight = 10 + (index % 9) as u8;
        }
        weights[1] = 2;
        let mut recipe = b"HFR2\x00\x02\0\0\0ab\x03".to_vec();
        recipe.extend(b"\x01\x01\0\0\0\0\0\0\0\x09\0\0\0\0\0\0\0\x02\0\0\0");
        recipe.extend([2].iter().chain(&[0; 16]));
        recipe.extend(b"\x80\0\0\0\x02\0\0\0\x0a\0");
        recipe.extend(0.5_f32.to_le_bytes());
        let (digest, model, output) = run(&recipe, &weights).unwrap();
        assert_eq!(model, b"ab");
        assert_eq!(output[..2], weights[1..3]);
        assert_eq!(output.len(), 2 + 128 + 8);
        assert_eq!(
            digest,
            format!("{:x}", Sha256::digest([&model[..], &output].concat()))
        );
        let (codes, scales) = output[2..].split_at(128);
        assert_eq!(codes[..3], [0x78, 0x56, 0x34]);
        assert_eq!(scales[..4], (-0.5_f32).to_le_bytes());
        assert_eq!((codes[64], codes[65]), (0x80, 0x88));

        for damaged in [
            &recipe[..recipe.len() - 1],
            b"nope",
            b"HFR2\x09",
            b"HFR2\x01\xff\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\x02\0\0\0",
        ] {
            assert!(run(damaged, &weights).is_err());
        }
    }

    #[test]
    fn thread_shares_do_not_change_the_result() {
        let value = |block: usize, index: usize| ((block * 37 + index * 11) % 251) as i16 - 125;
        let single: Vec<_> = (0..40)
            .map(|block| quantize(1, 0.25, |_, index| value(block, index)))
            .collect();
        let (codes, scales) = quantize(40, 0.25, value);
        assert_eq!(codes.len(), 40);
        for (block, (code, scale)) in codes.into_iter().zip(scales).enumerate() {
            assert_eq!(single[block], (vec![code], vec![scale]));
        }
    }
}
