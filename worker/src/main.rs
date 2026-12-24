use std::env;
use std::ffi::{CStr, CString, OsStr};
use std::fs::{self, File};
use std::io::{self, Read, Write};
use std::os::fd::AsRawFd;
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::ptr::{self, NonNull};
use std::slice;
use std::sync::OnceLock;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread;
use std::time::Duration;

use anyhow::{Context, Result, ensure};

#[allow(dead_code, non_snake_case, unsafe_op_in_unsafe_fn)]
mod bindings;
mod grammar;
mod names;

use bindings::*;
use grammar::{Grammar, Known};

const SAMPLE_RATE: i32 = 16_000;
const MAX_SAMPLES: usize = SAMPLE_RATE as usize * 300;
const MAX_RESULT: usize = 1024 * 1024;
const VAD_WINDOW: usize = 512;
const QUIET_VAD_THRESHOLD: f32 = 0.15;
const MAX_GAIN: f32 = 10.0;
const PAD_BEFORE: i64 = 7_200;
const PAD_AFTER: i64 = 3_200;
const VOICE_MARGIN: usize = 1_600;
const VOICE_PAD: usize = 4_000;
const SURE: f64 = -0.5;
const SHORT_PIECE: usize = SAMPLE_RATE as usize * 6;
const CLEAR: f64 = -0.15;
const USAGE: u8 = 64;
const TEXT_REQUEST: usize = 1 << 31;
const MAX_TEXT: usize = 16 * 1024;
const MID_SENTENCE: &str = "i and or while which because that than when where who whose to of";
const FILLERS: &str = "um umm uh uhh er erm hmm mm";
const LOOSE_OPENERS: &str = "but yeah yes no well okay oh right";
const LINKING: &str =
    "so now then however therefore otherwise anyway basically obviously finally maybe";
const UNFINISHED: &str = "a an the another every my your our their am is are was were be been have has \
    had do does did can could will would shall should may might must not";
const LONG_STRETCH: usize = 20;
const LINKING_PAUSE: f64 = 0.7;
const SENTENCE_PAUSE: f64 = 1.5;

struct Options {
    encoder: CString,
    decoder: CString,
    joiner: CString,
    ctc: Option<CString>,
    tokens: CString,
    vocabulary: CString,
    threads: i32,
    hotwords: Option<(CString, f32)>,
    vad: Option<CString>,
    denoiser: Option<CString>,
    punctuation: Option<[CString; 2]>,
    grammar: Option<PathBuf>,
    warmup: bool,
    normalize_gain: bool,
    soft_speech_retry: bool,
    feature_dim: i32,
    provider: CString,
    blank_penalty: f32,
    max_active_paths: i32,
    vad_threshold: f32,
    vad_min_silence: f32,
    max_piece_seconds: usize,
}

impl Options {
    fn parse() -> Option<Self> {
        let mut args = env::args_os().skip(1);
        let model = args.next()?;
        let threads = CString::new(args.next()?.as_bytes()).ok()?;

        let mut hotwords = None;
        let mut ctc = false;
        let mut vad = None;
        let mut denoiser = None;
        let mut punctuation = None;
        let mut grammar = None;
        let mut warmup = false;
        let mut normalize_gain = false;
        let mut soft_speech_retry = false;
        let mut feature_dim = 128;
        let mut provider = CString::new("cpu").ok()?;
        let mut blank_penalty = 0.0_f32;
        let mut max_active_paths = 4_i32;
        let mut vad_threshold = 0.3_f32;
        let mut vad_min_silence = 0.45_f32;
        let mut max_piece_seconds = 20_usize;
        while let Some(flag) = args.next() {
            match flag.as_bytes() {
                b"--hotwords" => hotwords = Some((args.next()?, args.next()?)),
                b"--ctc" => ctc = true,
                b"--vad" => vad = Some(CString::new(args.next()?.as_bytes()).ok()?),
                b"--denoise" => denoiser = Some(CString::new(args.next()?.as_bytes()).ok()?),
                b"--punctuation" => {
                    let directory = args.next()?;
                    let file = |name: &str| {
                        CString::new([directory.as_bytes(), name.as_bytes()].concat()).ok()
                    };
                    punctuation = Some([file("/model.int8.onnx")?, file("/bpe.vocab")?]);
                }
                b"--grammar" => grammar = Some(PathBuf::from(args.next()?)),
                b"--warmup" => warmup = true,
                b"--normalize-gain" => normalize_gain = true,
                b"--soft-speech-retry" => soft_speech_retry = true,
                b"--feature-dim" => feature_dim = args.next()?.to_str()?.parse().ok()?,
                b"--provider" => provider = CString::new(args.next()?.as_bytes()).ok()?,
                b"--blank-penalty" => blank_penalty = args.next()?.to_str()?.parse().ok()?,
                b"--max-active-paths" => max_active_paths = args.next()?.to_str()?.parse().ok()?,
                b"--vad-threshold" => vad_threshold = args.next()?.to_str()?.parse().ok()?,
                b"--vad-min-silence" => vad_min_silence = args.next()?.to_str()?.parse().ok()?,
                b"--max-piece-seconds" => {
                    max_piece_seconds = args.next()?.to_str()?.parse().ok()?
                }
                _ => return None,
            }
        }

        if ctc && (feature_dim != 80 || hotwords.is_some())
            || !matches!(feature_dim, 80 | 128)
            || !(0.0..=2.0).contains(&blank_penalty)
            || !(1..=16).contains(&max_active_paths)
            || !(0.1..=0.9).contains(&vad_threshold)
            || !(0.1..=2.0).contains(&vad_min_silence)
            || !(5..=30).contains(&max_piece_seconds)
        {
            return None;
        }
        if provider.as_bytes() != b"cpu" {
            let path = std::path::Path::new(provider.to_str().ok()?.strip_prefix("cpu:")?);
            let canonical = path.canonicalize().ok()?;
            let root = std::path::Path::new(&model).canonicalize().ok()?;
            if !canonical.starts_with(root) || !canonical.is_file() {
                return None;
            }
        }
        let mut end = ptr::null_mut();
        let count = unsafe { libc::strtol(threads.as_ptr(), &mut end, 10) };
        if end
            != threads
                .as_ptr()
                .wrapping_add(threads.as_bytes().len())
                .cast_mut()
            || !(1..=64).contains(&count)
        {
            return None;
        }
        let hotwords = match hotwords {
            Some((file, score)) => {
                let score = CString::new(score.as_bytes()).ok()?;
                let value = unsafe { libc::strtof(score.as_ptr(), &mut end) };
                if end
                    != score
                        .as_ptr()
                        .wrapping_add(score.as_bytes().len())
                        .cast_mut()
                    || !(0.5..=3.0).contains(&value)
                {
                    return None;
                }
                Some((CString::new(file.as_bytes()).ok()?, value))
            }
            None => None,
        };

        let model_file = |name: &str| {
            let directory = model.as_bytes();
            if directory.len() + 1 + name.len() >= 4096 {
                return None;
            }
            CString::new([directory, b"/", name.as_bytes()].concat()).ok()
        };
        Some(Self {
            encoder: model_file("encoder.int8.onnx")?,
            decoder: model_file("decoder.int8.onnx")?,
            joiner: model_file("joiner.int8.onnx")?,
            ctc: if ctc {
                Some(model_file("model.int8.onnx")?)
            } else {
                None
            },
            tokens: model_file("tokens.txt")?,
            vocabulary: model_file("bpe.vocab")?,
            threads: count as i32,
            hotwords,
            vad,
            denoiser,
            punctuation,
            grammar,
            warmup,
            normalize_gain,
            soft_speech_retry,
            feature_dim,
            provider,
            blank_penalty,
            max_active_paths,
            vad_threshold,
            vad_min_silence,
            max_piece_seconds,
        })
    }
}

fn read_count(input: &mut impl Read) -> io::Result<Option<usize>> {
    let mut header = [0; 4];
    loop {
        match input.read(&mut header[..1]) {
            Ok(0) => return Ok(None),
            Ok(_) => break,
            Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
            Err(error) => return Err(error),
        }
    }
    input.read_exact(&mut header[1..])?;
    Ok(Some(u32::from_le_bytes(header) as usize))
}

fn read_samples(input: &mut impl Read, count: usize) -> Result<Vec<f32>> {
    let mut pcm = Vec::new();
    pcm.try_reserve_exact(count * 2)?;
    pcm.resize(count * 2, 0);
    input.read_exact(&mut pcm).context("read PCM payload")?;

    let mut samples = Vec::new();
    samples.try_reserve_exact(count)?;
    let (pairs, _) = pcm.as_chunks::<2>();
    samples.extend(
        pairs
            .iter()
            .map(|&pair| f32::from(i16::from_le_bytes(pair)) / 32_768.0),
    );
    Ok(samples)
}

fn send_result(output: &mut impl Write, bytes: &[u8]) -> io::Result<()> {
    output.write_all(&(bytes.len() as u32).to_le_bytes())?;
    output.write_all(bytes)?;
    output.flush()
}

struct Native<'api, T> {
    _api: &'api SherpaApi,
    ptr: NonNull<T>,
    destroy: unsafe extern "C" fn(*const T),
}

impl<'api, T> Native<'api, T> {
    fn new(
        api: &'api SherpaApi,
        ptr: *const T,
        destroy: unsafe extern "C" fn(*const T),
    ) -> Option<Self> {
        Some(Self {
            _api: api,
            ptr: NonNull::new(ptr.cast_mut())?,
            destroy,
        })
    }

    fn as_ptr(&self) -> *const T {
        self.ptr.as_ptr()
    }

    fn get(&self) -> &T {
        unsafe { self.ptr.as_ref() }
    }
}

impl<T> Drop for Native<'_, T> {
    fn drop(&mut self) {
        unsafe { (self.destroy)(self.as_ptr()) };
    }
}

#[derive(Default)]
struct Heard {
    samples: Vec<f32>,
    before: String,
    text: String,
}

impl Heard {
    fn advance(&mut self, samples: &[f32]) {
        let mut pairs = samples.iter().zip(&self.samples);
        if pairs.all(|(new, old)| new == old) {
            self.text.clone_from(&self.before);
        } else {
            self.before.clone_from(&self.text);
        }
        self.samples = samples.to_vec();
    }
}

struct Decoder<'api> {
    api: &'api SherpaApi,
    vad: Option<Native<'api, SherpaOnnxVoiceActivityDetector>>,
    quiet_vad: Option<Native<'api, SherpaOnnxVoiceActivityDetector>>,
    denoiser: Option<Native<'api, SherpaOnnxOfflineSpeechDenoiser>>,
    punctuation: Option<Native<'api, SherpaOnnxOnlinePunctuation>>,
    recognizer: Native<'api, SherpaOnnxOfflineRecognizer>,
    boosted: String,
    hotwords: Option<(CString, f64)>,
    maximum: usize,
    preserve_pauses: bool,
    normalize_gain: bool,
    soft_speech_retry: bool,
}

impl<'api> Decoder<'api> {
    fn new(api: &'api SherpaApi, options: &'api Options) -> Result<Self> {
        let mut config = SherpaOnnxOfflineRecognizerConfig {
            feat_config: SherpaOnnxFeatureConfig {
                sample_rate: SAMPLE_RATE,
                feature_dim: options.feature_dim,
            },
            model_config: SherpaOnnxOfflineModelConfig {
                tokens: options.tokens.as_ptr(),
                num_threads: options.threads,
                provider: options.provider.as_ptr(),
                ..Default::default()
            },
            decoding_method: c"greedy_search".as_ptr(),
            blank_penalty: options.blank_penalty,
            ..Default::default()
        };
        if let Some(model) = &options.ctc {
            config.model_config.nemo_ctc.model = model.as_ptr();
        } else {
            config.model_config.transducer = SherpaOnnxOfflineTransducerModelConfig {
                encoder: options.encoder.as_ptr(),
                decoder: options.decoder.as_ptr(),
                joiner: options.joiner.as_ptr(),
            };
            config.model_config.model_type = c"nemo_transducer".as_ptr();
        }
        let boosted = options
            .hotwords
            .as_ref()
            .map(|(file, _)| fs::read_to_string(OsStr::from_bytes(file.as_bytes())));
        let boosted = boosted
            .transpose()
            .context("read the vocabulary")?
            .unwrap_or_default();
        // The vocabulary of a single stream cannot hold a slash.
        let whole = boosted.contains('/');
        if let Some((file, score)) = &options.hotwords {
            config.decoding_method = c"modified_beam_search".as_ptr();
            config.max_active_paths = options.max_active_paths;
            if whole {
                config.hotwords_file = file.as_ptr();
            }
            config.hotwords_score = *score;
            config.model_config.modeling_unit = c"bpe".as_ptr();
            config.model_config.bpe_vocab = options.vocabulary.as_ptr();
        }

        let recognizer = Native::new(
            api,
            keep_out_of_cache(&options.encoder, || unsafe {
                (api.SherpaOnnxCreateOfflineRecognizer)(&config)
            }),
            api.SherpaOnnxDestroyOfflineRecognizer,
        )
        .context("initialize offline recognizer")?;
        let detector = |model: &CString, threshold| {
            let piece = options.max_piece_seconds as f32;
            let config = SherpaOnnxVadModelConfig {
                silero_vad: SherpaOnnxSileroVadModelConfig {
                    model: model.as_ptr(),
                    threshold,
                    min_silence_duration: options.vad_min_silence,
                    min_speech_duration: 0.06,
                    window_size: VAD_WINDOW as i32,
                    max_speech_duration: piece,
                },
                sample_rate: SAMPLE_RATE,
                num_threads: 1,
                provider: c"cpu".as_ptr(),
                ..Default::default()
            };
            Native::new(
                api,
                unsafe { (api.SherpaOnnxCreateVoiceActivityDetector)(&config, piece + 5.0) },
                api.SherpaOnnxDestroyVoiceActivityDetector,
            )
            .context("initialize voice activity detector")
        };
        let vad = options
            .vad
            .as_ref()
            .map(|model| detector(model, options.vad_threshold))
            .transpose()?;
        let quiet_vad = options
            .vad
            .as_ref()
            .filter(|_| options.normalize_gain)
            .map(|model| detector(model, options.vad_threshold.min(QUIET_VAD_THRESHOLD)))
            .transpose()?;
        let denoiser = if let Some(model) = &options.denoiser {
            let config = SherpaOnnxOfflineSpeechDenoiserConfig {
                model: SherpaOnnxOfflineSpeechDenoiserModelConfig {
                    gtcrn: SherpaOnnxOfflineSpeechDenoiserGtcrnModelConfig {
                        model: model.as_ptr(),
                    },
                    num_threads: options.threads,
                    provider: c"cpu".as_ptr(),
                    ..Default::default()
                },
            };
            Some(
                Native::new(
                    api,
                    unsafe { (api.SherpaOnnxCreateOfflineSpeechDenoiser)(&config) },
                    api.SherpaOnnxDestroyOfflineSpeechDenoiser,
                )
                .context("initialize offline speech denoiser")?,
            )
        } else {
            None
        };
        let punctuation = options
            .punctuation
            .as_ref()
            .map(|[model, vocabulary]| {
                let config = SherpaOnnxOnlinePunctuationConfig {
                    model: SherpaOnnxOnlinePunctuationModelConfig {
                        cnn_bilstm: model.as_ptr(),
                        bpe_vocab: vocabulary.as_ptr(),
                        num_threads: 1,
                        provider: options.provider.as_ptr(),
                        ..Default::default()
                    },
                };
                Native::new(
                    api,
                    unsafe { (api.SherpaOnnxCreateOnlinePunctuation)(&config) },
                    api.SherpaOnnxDestroyOnlinePunctuation,
                )
                .context("initialize punctuation model")
            })
            .transpose()?;

        Ok(Self {
            api,
            vad,
            quiet_vad,
            denoiser,
            punctuation,
            recognizer,
            hotwords: options
                .hotwords
                .as_ref()
                .filter(|_| !whole)
                .map(|(_, score)| anyhow::Ok((CString::new(boosted.as_str())?, f64::from(*score))))
                .transpose()?,
            boosted,
            maximum: options.max_piece_seconds * SAMPLE_RATE as usize,
            preserve_pauses: options.ctc.is_some(),
            normalize_gain: options.normalize_gain,
            soft_speech_retry: options.soft_speech_retry,
        })
    }

    fn process(&self, samples: Vec<f32>, heard: &mut Heard, output: &mut impl Write) -> Result<()> {
        heard.advance(&samples);
        let api = self.api;
        let clean = self.denoiser.as_ref().and_then(|denoiser| {
            Native::new(
                api,
                unsafe {
                    (api.SherpaOnnxOfflineSpeechDenoiserRun)(
                        denoiser.as_ptr(),
                        samples.as_ptr(),
                        samples.len() as i32,
                        SAMPLE_RATE,
                    )
                },
                api.SherpaOnnxDestroyDenoisedAudio,
            )
        });
        let mut audio = samples;
        if let Some(denoised) = clean.as_ref().and_then(|clean| {
            let audio = clean.get();
            if audio.n > 0 && audio.sample_rate == SAMPLE_RATE && !audio.samples.is_null() {
                Some(unsafe { slice::from_raw_parts(audio.samples, audio.n as usize) })
            } else {
                None
            }
        }) {
            audio.clear();
            audio.extend_from_slice(denoised);
        }
        drop(clean);
        let quiet = self.normalize_gain && normalize_gain(&mut audio) == MAX_GAIN;
        if quiet
            && audio.len() < 2 * SAMPLE_RATE as usize
            && let Some(vad) = &self.vad
            && speech_only(api, vad.as_ptr(), &audio, false)?.0.is_empty()
        {
            return send_result(output, b"{\"text\":\"\"}").context("write empty result");
        }
        let audible = self.soft_speech_retry && audible_speech(&audio);
        let vad = if quiet { &self.quiet_vad } else { &self.vad };
        let (audio, time_map, retry) = if let Some(vad) = vad {
            let (speech, time_map, voice) =
                speech_only(api, vad.as_ptr(), &audio, self.preserve_pauses)?;
            let seconds = audio.len() as f32 / SAMPLE_RATE as f32;
            let mut stderr = io::stderr().lock();
            if speech.is_empty() {
                let _ = writeln!(stderr, "vad heard no speech in {seconds:.2} s");
                if !audible {
                    return send_result(output, b"{\"text\":\"\"}").context("write empty result");
                }
                let _ = writeln!(
                    stderr,
                    "energy gate found audible speech; retrying once without VAD"
                );
                (audio, time_map, None)
            } else {
                let kept = speech.len() as f32 / SAMPLE_RATE as f32;
                let _ = writeln!(stderr, "vad kept {kept:.2} of {seconds:.2} s");
                (speech, time_map, audible.then(|| padded(&audio, voice)))
            }
        } else {
            (audio, Vec::new(), None)
        };
        let mut response = self.decode_audio(audio, &time_map, self.maximum)?;
        if let Some((voice, map)) = retry
            && empty(&serde_json::from_slice(&response)?)
        {
            let map = [map];
            let mut retried = serde_json::from_slice(&self.decode(voice.clone())?)?;
            if !self.preserve_pauses && voice.len() > SHORT_PIECE && empty(&retried) {
                // After a soft start the beam search can rate silence above a whole sentence.
                let pieces = self.decode_audio(voice, &map, SHORT_PIECE)?;
                if clear(&serde_json::from_slice(&pieces)?) {
                    response = pieces;
                }
            } else if sure(&retried) {
                remap_timestamps(&mut retried, 0, &map);
                response = serde_json::to_vec(&retried)?;
            }
        }
        if let Some(punctuation) = &self.punctuation {
            let mut value: serde_json::Value = serde_json::from_slice(&response)?;
            let text = value["text"].as_str().unwrap_or_default().trim().to_owned();
            if !text.is_empty() {
                let stop = self.stop_between(punctuation, &heard.before, &text);
                let marked = (!self.preserve_pauses)
                    .then(|| stops_inside(&value, |spoken| self.marks(punctuation, spoken)))
                    .flatten();
                if let Some(stop) = stop {
                    value["stop"] = serde_json::json!(stop);
                }
                if let Some(marked) = &marked {
                    value["text"] = serde_json::json!(marked);
                }
                if stop.is_some() || marked.is_some() {
                    response = serde_json::to_vec(&value)?;
                }
                heard.text = text;
            }
        }
        send_result(output, &response).context("write offline stream result")
    }

    fn stop_between(
        &self,
        punctuation: &Native<'_, SherpaOnnxOnlinePunctuation>,
        before: &str,
        after: &str,
    ) -> Option<char> {
        let first = after
            .split(|letter: char| !letter.is_alphanumeric())
            .next()?;
        if !before.ends_with(char::is_alphanumeric)
            || !first.starts_with(char::is_uppercase)
            || listed(MID_SENTENCE, &first.to_lowercase())
        {
            return None;
        }
        let mut spoken = spoken(before);
        let last = spoken.len() - 1;
        spoken.extend(self::spoken(after));
        self.marks(punctuation, &spoken)?[last]
    }

    fn marks(
        &self,
        punctuation: &Native<'_, SherpaOnnxOnlinePunctuation>,
        spoken: &[String],
    ) -> Option<Vec<Option<char>>> {
        let api = self.api;
        let text = CString::new(spoken.join(" ")).ok()?;
        let marked = Native::new(
            api,
            unsafe {
                (api.SherpaOnnxOnlinePunctuationAddPunct)(punctuation.as_ptr(), text.as_ptr())
            },
            api.SherpaOnnxOnlinePunctuationFreeText,
        )?;
        let marked = unsafe { CStr::from_ptr(marked.as_ptr()) }.to_str().ok()?;
        let marks: Vec<_> = marked
            .split_whitespace()
            .map(|word| word.chars().last().filter(|mark| matches!(mark, '.' | '?')))
            .collect();
        (marks.len() == spoken.len()).then_some(marks)
    }

    fn decode_audio(
        &self,
        audio: Vec<f32>,
        time_map: &[SpeechRange],
        maximum: usize,
    ) -> Result<Vec<u8>> {
        let pieces = split_samples(&audio, maximum);
        if pieces.len() == 1 {
            let decoded = self.decode(audio)?;
            if time_map.is_empty() {
                return Ok(decoded);
            }
            let mut result: serde_json::Value = serde_json::from_slice(&decoded)?;
            remap_timestamps(&mut result, 0, time_map);
            return Ok(serde_json::to_vec(&result)?);
        }
        let mut text = String::new();
        let mut chunks = Vec::new();
        for piece in pieces {
            let processed_start = piece.start as f64 / SAMPLE_RATE as f64;
            let processed_end = piece.end as f64 / SAMPLE_RATE as f64;
            let offset = source_seconds(processed_start, time_map);
            let duration = source_seconds(processed_end, time_map) - offset;
            let piece_start = piece.start;
            let mut result: serde_json::Value =
                serde_json::from_slice(&self.decode(audio[piece].to_vec())?)?;
            remap_timestamps(&mut result, piece_start, time_map);
            if !time_map.is_empty()
                && let Some(times) = result
                    .get_mut("timestamps")
                    .and_then(serde_json::Value::as_array_mut)
            {
                for time in times {
                    if let Some(value) = time.as_f64() {
                        *time = serde_json::json!((value - offset).max(0.0));
                    }
                }
            }
            let part = result["text"]
                .as_str()
                .context("missing transcript")?
                .trim();
            if !text.is_empty() && !part.is_empty() {
                text.push(' ');
            }
            text.push_str(part);
            chunks.push(serde_json::json!({"audio_offset_seconds":offset,"audio_duration_seconds":duration,"result":result}));
        }
        let response = serde_json::to_vec(&serde_json::json!({"text":text,"chunks":chunks}))?;
        ensure!(
            response.len() <= MAX_RESULT,
            "result exceeds {MAX_RESULT} bytes"
        );
        Ok(response)
    }

    fn decode(&self, mut audio: Vec<f32>) -> Result<Vec<u8>> {
        // A last word that fills the encoder's last 80 ms step is often lost.
        if !self.preserve_pauses && matches!((audio.len() + 80) / 160 % 8, 7 | 0) {
            audio.resize(audio.len() + 320, 0.0);
        }
        let mut result = self.read(&audio, true)?;
        if let Some((_, boost)) = &self.hotwords {
            let boosted = serde_json::from_slice(&result)?;
            if names::doubtful(&boosted, &self.boosted, *boost) {
                let plain = serde_json::from_slice(&self.read(&audio, false)?)?;
                if let Some(checked) = names::check(&boosted, &plain, &self.boosted, *boost) {
                    result = serde_json::to_vec(&checked)?;
                }
            }
        }
        if guessed(&serde_json::from_slice(&result)?, &self.boosted) {
            return Ok(b"{\"text\":\"\"}".to_vec());
        }
        Ok(result)
    }

    fn read(&self, audio: &[f32], boosted: bool) -> Result<Vec<u8>> {
        let api = self.api;
        let recognizer = self.recognizer.as_ptr();
        let hotwords = self.hotwords.as_ref().filter(|_| boosted);
        let stream = Native::new(
            api,
            unsafe {
                match hotwords {
                    Some((words, _)) => {
                        (api.SherpaOnnxCreateOfflineStreamWithHotwords)(recognizer, words.as_ptr())
                    }
                    None => (api.SherpaOnnxCreateOfflineStream)(recognizer),
                }
            },
            api.SherpaOnnxDestroyOfflineStream,
        )
        .context("create offline stream")?;
        unsafe {
            (api.SherpaOnnxAcceptWaveformOffline)(
                stream.as_ptr(),
                SAMPLE_RATE,
                audio.as_ptr(),
                audio.len() as i32,
            );
            (api.SherpaOnnxDecodeOfflineStream)(recognizer, stream.as_ptr());
        }
        let result = Native::new(
            api,
            unsafe { (api.SherpaOnnxGetOfflineStreamResult)(stream.as_ptr()) },
            api.SherpaOnnxDestroyOfflineRecognizerResult,
        )
        .context("get offline stream result")?;
        let json = result.get().json;
        ensure!(!json.is_null(), "missing result JSON");
        let length = unsafe { libc::strnlen(json, MAX_RESULT + 1) };
        ensure!(length <= MAX_RESULT, "result exceeds {MAX_RESULT} bytes");
        Ok(unsafe { slice::from_raw_parts(json.cast::<u8>(), length) }.to_vec())
    }
}

fn bare(word: &str) -> String {
    word.trim_matches(|letter: char| !letter.is_alphanumeric())
        .to_lowercase()
}

fn spoken(text: &str) -> Vec<String> {
    let words = text.split_whitespace().map(bare);
    words.filter(|word| !word.is_empty()).collect()
}

fn listed(words: &str, word: &str) -> bool {
    words.split_whitespace().any(|item| item == word)
}

fn ends_sentence(word: &str) -> bool {
    word.trim_end_matches(['"', '\'', ')'])
        .ends_with(['.', '?', '!'])
}

fn capitalized(word: &str) -> String {
    if word.contains(char::is_uppercase) {
        return word.to_owned();
    }
    let mut letters = word.chars();
    let first = letters.next().into_iter().flat_map(char::to_uppercase);
    first.chain(letters).collect()
}

/// Ends sentences inside a long stretch without a full stop, where the model and a pause agree.
fn stops_inside(
    result: &serde_json::Value,
    marks: impl Fn(&[String]) -> Option<Vec<Option<char>>>,
) -> Option<String> {
    let words: Vec<_> = result["text"].as_str()?.split_whitespace().collect();
    let times = names::times(result);
    if times.len() != words.len() {
        return None;
    }
    let mut written: Vec<_> = words.iter().map(|word| (*word).to_owned()).collect();
    let mut start = 0;
    for stretch in words.split_inclusive(|word| ends_sentence(word)) {
        let (kept, spoken): (Vec<_>, Vec<_>) = (start..start + stretch.len())
            .map(|index| (index, bare(words[index])))
            .filter(|(_, word)| !word.is_empty() && !listed(FILLERS, word))
            .unzip();
        start += stretch.len();
        if kept.len() < LONG_STRETCH {
            continue;
        }
        let pauses: Vec<_> = kept
            .windows(2)
            .map(|pair| times[pair[1]].0 - times[pair[0]].1)
            .collect();
        let open = |at: usize| words[kept[at]].ends_with(char::is_alphanumeric);
        let places: Vec<_> = (7..kept.len() - 3)
            .filter(|&at| (at..at + 3).all(open))
            .filter(|&at| pauses.iter().filter(|&&other| other > pauses[at]).count() < 2)
            .filter(|&at| may_part(&spoken[at], &spoken[at + 1], pauses[at]))
            .collect();
        if places.is_empty() {
            continue;
        }
        let marks = marks(&spoken)?;
        for at in places {
            if let Some(mark) = marks[at] {
                let next = kept[at + 1];
                let last = &mut written[next - 1];
                last.truncate(last.trim_end_matches(',').len());
                last.push(mark);
                written[next] = capitalized(words[next]);
            }
        }
    }
    let written = written.join(" ");
    (written != words.join(" ")).then_some(written)
}

fn may_part(last: &str, next: &str, pause: f64) -> bool {
    let limit = if listed(LINKING, next) {
        LINKING_PAUSE
    } else {
        SENTENCE_PAUSE
    };
    pause >= limit
        && last != next
        && !last.contains(['\'', '’'])
        && !listed(UNFINISHED, last)
        && !listed(LOOSE_OPENERS, next)
        && (next == "i" || !listed(MID_SENTENCE, next))
}

fn speech_only(
    api: &SherpaApi,
    vad: *const SherpaOnnxVoiceActivityDetector,
    samples: &[f32],
    preserve_pauses: bool,
) -> Result<(Vec<f32>, Vec<SpeechRange>, std::ops::Range<usize>)> {
    let mut speech = Vec::new();
    let mut voice = samples.len()..0;
    let mut time_map = Vec::new();
    speech
        .try_reserve_exact(samples.len())
        .context("reserve voice activity buffer")?;

    unsafe {
        (api.SherpaOnnxVoiceActivityDetectorReset)(vad);
        for window in samples.chunks(VAD_WINDOW) {
            (api.SherpaOnnxVoiceActivityDetectorAcceptWaveform)(
                vad,
                window.as_ptr(),
                window.len() as i32,
            );
        }
        (api.SherpaOnnxVoiceActivityDetectorFlush)(vad);
    }

    let mut covered = 0;
    while unsafe { (api.SherpaOnnxVoiceActivityDetectorEmpty)(vad) } == 0 {
        let segment = Native::new(
            api,
            unsafe { (api.SherpaOnnxVoiceActivityDetectorFront)(vad) },
            api.SherpaOnnxDestroySpeechSegment,
        )
        .context("get voice activity segment")?;
        let start = i64::from(segment.get().start);
        voice.start = voice.start.min(start as usize);
        voice.end = (start + i64::from(segment.get().n)) as usize;
        let end = (start + i64::from(segment.get().n) + PAD_AFTER).min(samples.len() as i64);
        // CTC recognition is sensitive to replacing interior pauses with
        // synthetic audio. Keep the original timing inside the bounded piece.
        let start = if preserve_pauses && covered > 0 {
            covered
        } else {
            (start - PAD_BEFORE).max(covered)
        };
        if end > start {
            if covered > 0 && start > covered {
                speech.resize(speech.len() + (start - covered).min(1600) as usize, 0.0);
            }
            time_map.push(SpeechRange {
                processed_start: speech.len(),
                processed_end: speech.len() + (end - start) as usize,
                source_start: start as usize,
            });
            speech.extend_from_slice(&samples[start as usize..end as usize]);
            covered = end;
        }
        drop(segment);
        unsafe { (api.SherpaOnnxVoiceActivityDetectorPop)(vad) };
    }
    Ok((speech, time_map, voice))
}

fn padded(audio: &[f32], voice: std::ops::Range<usize>) -> (Vec<f32>, SpeechRange) {
    let start = voice.start.saturating_sub(VOICE_MARGIN);
    let voice = &audio[start..(voice.end + VOICE_MARGIN).min(audio.len())];
    let silence = [0.0; VOICE_PAD];
    let range = SpeechRange {
        processed_start: VOICE_PAD,
        processed_end: VOICE_PAD + voice.len(),
        source_start: start,
    };
    ([&silence, voice, &silence].concat(), range)
}

fn guessed(result: &serde_json::Value, boosted: &str) -> bool {
    let text = result["text"].as_str().unwrap_or_default().trim();
    let text = text.trim_end_matches(['.', ',', '?', '!']);
    boosted.lines().any(|term| term.eq_ignore_ascii_case(text)) && !sure(result)
}

fn empty(result: &serde_json::Value) -> bool {
    result["text"]
        .as_str()
        .is_some_and(|text| text.trim().is_empty())
}

fn clear(pieces: &serde_json::Value) -> bool {
    let chunks = pieces["chunks"].as_array().into_iter().flatten();
    let scores: Vec<_> = chunks
        .filter_map(|chunk| chunk["result"]["ys_log_probs"].as_array())
        .filter(|scores| !scores.is_empty())
        .collect();
    let all = scores.iter().copied().flatten();
    let all: Vec<f64> = all
        .filter_map(|score| Some(score.as_f64()?.min(0.0)))
        .collect();
    scores.len() > 1 && all.iter().sum::<f64>() >= CLEAR * all.len() as f64
}

fn sure(result: &serde_json::Value) -> bool {
    let scores = result["ys_log_probs"].as_array().into_iter().flatten();
    let scores: Vec<f64> = scores.filter_map(serde_json::Value::as_f64).collect();
    scores.iter().sum::<f64>() >= SURE * scores.len() as f64
}

struct SpeechRange {
    processed_start: usize,
    processed_end: usize,
    source_start: usize,
}

fn source_seconds(processed: f64, map: &[SpeechRange]) -> f64 {
    let sample = (processed.max(0.0) * SAMPLE_RATE as f64).round() as usize;
    let range = map
        .iter()
        .find(|range| sample < range.processed_end)
        .or_else(|| map.last());
    range.map_or(processed, |range| {
        (range.source_start
            + sample
                .saturating_sub(range.processed_start)
                .min(range.processed_end - range.processed_start)) as f64
            / SAMPLE_RATE as f64
    })
}

fn source_end_seconds(processed: f64, map: &[SpeechRange]) -> f64 {
    let sample = (processed.max(0.0) * SAMPLE_RATE as f64).round() as usize;
    let range = map
        .iter()
        .rev()
        .find(|range| sample > range.processed_start)
        .or_else(|| map.first());
    range.map_or(processed, |range| {
        (range.source_start
            + sample
                .saturating_sub(range.processed_start)
                .min(range.processed_end - range.processed_start)) as f64
            / SAMPLE_RATE as f64
    })
}

fn remap_timestamps(result: &mut serde_json::Value, offset: usize, map: &[SpeechRange]) {
    if map.is_empty() {
        return;
    }
    let Some(times) = result
        .get("timestamps")
        .and_then(serde_json::Value::as_array)
        .cloned()
    else {
        return;
    };
    let original = times
        .iter()
        .filter_map(serde_json::Value::as_f64)
        .collect::<Vec<_>>();
    if original.len() != times.len() {
        return;
    }
    let offset = offset as f64 / SAMPLE_RATE as f64;
    if let Some(durations) = result
        .get_mut("durations")
        .and_then(serde_json::Value::as_array_mut)
    {
        for (index, duration) in durations.iter_mut().enumerate() {
            if let (Some(start), Some(length)) = (original.get(index), duration.as_f64()) {
                *duration = serde_json::json!(
                    (source_end_seconds(start + length + offset, map)
                        - source_seconds(start + offset, map))
                    .max(0.0)
                );
            }
        }
    }
    result["timestamps"] = serde_json::json!(
        original
            .into_iter()
            .map(|time| source_seconds(time + offset, map))
            .collect::<Vec<_>>()
    );
}

fn audible_speech(audio: &[f32]) -> bool {
    let mut run = 0;
    let mut longest = 0;
    let mut speech_samples = 0;
    for window in audio.chunks(SAMPLE_RATE as usize / 50) {
        let rms = (window
            .iter()
            .map(|sample| f64::from(*sample).powi(2))
            .sum::<f64>()
            / window.len().max(1) as f64)
            .sqrt();
        let peak = window.iter().copied().map(f32::abs).fold(0.0_f32, f32::max);
        if rms >= 0.003 && peak >= 0.02 {
            speech_samples += window.len();
            run += 1;
            longest = longest.max(run);
        } else {
            run = 0;
        }
    }
    longest >= 3 && speech_samples >= SAMPLE_RATE as usize / 10
}

fn normalize_gain(audio: &mut [f32]) -> f32 {
    let mut peaks: Vec<f32> = audio
        .chunks(1600)
        .map(|block| block.iter().fold(0.0_f32, |peak, s| peak.max(s.abs())))
        .collect();
    peaks.sort_by(f32::total_cmp);
    let Some(&peak) = peaks.last() else {
        return 1.0;
    };
    if peak < 0.0001 {
        return 1.0;
    }
    let target = std::f32::consts::FRAC_1_SQRT_2;
    let at = |percent: usize| peaks[(peaks.len() - 1) * percent / 100];
    let voice = at(95).max(peaks[peaks.len().saturating_sub(4)]);
    let quiet = voice * MAX_GAIN <= target && at(80) >= 2.5 * at(20).max(0.0001);
    let gain = if quiet {
        MAX_GAIN
    } else {
        (target / peak).clamp(1.0, MAX_GAIN)
    };
    for sample in audio {
        *sample = (*sample * gain).clamp(-1.0, 1.0);
    }
    gain
}

fn split_samples(mut audio: &[f32], maximum: usize) -> Vec<std::ops::Range<usize>> {
    let mut pieces = Vec::new();
    let mut offset = 0;
    while audio.len() > maximum {
        let window = 1600;
        let start = maximum.saturating_sub(4 * SAMPLE_RATE as usize);
        let cut = audio[start..maximum]
            .windows(window)
            .step_by(320)
            .enumerate()
            .min_by(|(_, a), (_, b)| {
                let energy =
                    |values: &[f32]| values.iter().map(|v| f64::from(*v).powi(2)).sum::<f64>();
                energy(a).total_cmp(&energy(b))
            })
            .map_or(maximum, |(offset, _)| start + offset * 320 + window / 2);
        let cut = cut.min(audio.len().saturating_sub(SAMPLE_RATE as usize));
        pieces.push(offset..offset + cut);
        audio = &audio[cut..];
        offset += cut;
    }
    if !audio.is_empty() {
        pieces.push(offset..offset + audio.len());
    }
    pieces
}

fn cpu_list(text: &str) -> Option<Vec<usize>> {
    let mut cpus = Vec::new();
    for part in text.trim().split(',') {
        let (first, last) = part.split_once('-').unwrap_or((part, part));
        cpus.extend(first.parse::<usize>().ok()?..=last.parse().ok()?);
    }
    Some(cpus)
}

/// On hybrid Intel CPUs, one decode thread on an efficiency core slows every step.
fn prefer_fast_cores(threads: usize) {
    let Some(fast) = std::fs::read_to_string("/sys/devices/cpu_core/cpus")
        .ok()
        .and_then(|text| cpu_list(&text))
    else {
        return;
    };
    // SAFETY: both calls receive a valid set and its exact size; pid 0 is this process.
    unsafe {
        let mut allowed: libc::cpu_set_t = std::mem::zeroed();
        let size = size_of::<libc::cpu_set_t>();
        if libc::sched_getaffinity(0, size, &mut allowed) != 0 {
            return;
        }
        let mut chosen: libc::cpu_set_t = std::mem::zeroed();
        for cpu in fast {
            if cpu < libc::CPU_SETSIZE as usize && libc::CPU_ISSET(cpu, &allowed) {
                libc::CPU_SET(cpu, &mut chosen);
            }
        }
        if libc::CPU_COUNT(&chosen) as usize >= threads {
            libc::sched_setaffinity(0, size, &chosen);
        }
    }
}

fn run(options: &Options, input: &mut impl Read, output: &mut impl Write) -> Result<ExitCode> {
    let binary = env::current_exe().context("locate recognizer executable")?;
    let library = binary
        .parent()
        .context("locate recognizer runtime")?
        .join("lib/libsherpa-onnx-c-api.so");
    let api = unsafe { SherpaApi::new(&library) }
        .with_context(|| format!("load {}", library.display()))?;
    prefer_fast_cores(options.threads as usize);
    let grammar = OnceLock::new();
    thread::scope(|scope| {
        if let Some(directory) = &options.grammar {
            scope.spawn(|| {
                match Grammar::load(&library.with_file_name("libonnxruntime.so"), directory) {
                    Ok(model) => drop(grammar.set(model)),
                    Err(error) => eprintln!("grammar model: {error:#}"),
                }
                return_free_memory();
            });
        }
        let decoder = Decoder::new(&api, options)?;
        if options.warmup {
            decoder.decode(vec![0.0; SAMPLE_RATE as usize])?;
        }
        send_result(output, b"{\"ready\":true}").context("write readiness")?;
        serve(&decoder, &grammar, input, output)
    })
}

fn serve(
    decoder: &Decoder,
    grammar: &OnceLock<Grammar>,
    input: &mut impl Read,
    output: &mut impl Write,
) -> Result<ExitCode> {
    let mut known = Known::new();
    let mut heard = Heard::default();
    loop {
        match read_count(input) {
            Ok(None) => return Ok(ExitCode::SUCCESS),
            Ok(Some(count)) if (1..=MAX_SAMPLES).contains(&count) => {
                decoder.process(read_samples(input, count)?, &mut heard, output)?;
            }
            Ok(Some(count)) if (TEXT_REQUEST..=TEXT_REQUEST + MAX_TEXT).contains(&count) => {
                let mut text = vec![0; count - TEXT_REQUEST];
                input.read_exact(&mut text).context("read text payload")?;
                let edits = grammar
                    .get()
                    .context("not ready")
                    .and_then(|grammar| grammar.propose(str::from_utf8(&text)?, &mut known))
                    .inspect_err(|error| eprintln!("grammar model: {error:#}"))
                    .unwrap_or_default();
                let response = serde_json::json!({ "edits": edits });
                send_result(output, &serde_json::to_vec(&response)?).context("write edits")?;
            }
            _ => return Ok(ExitCode::from(USAGE)),
        }
        return_free_memory();
    }
}

fn keep_out_of_cache<T>(encoder: &CString, load: impl FnOnce() -> T) -> T {
    let weights =
        Path::new(OsStr::from_bytes(encoder.as_bytes())).with_file_name("encoder.weights");
    let Ok(weights) = File::open(weights) else {
        return load();
    };
    let loaded = AtomicBool::new(false);
    thread::scope(|scope| {
        let cleaner = scope.spawn(|| {
            while !loaded.load(Ordering::Relaxed) {
                thread::park_timeout(Duration::from_millis(50));
                unsafe {
                    libc::posix_fadvise(weights.as_raw_fd(), 0, 0, libc::POSIX_FADV_DONTNEED)
                };
            }
        });
        let result = load();
        loaded.store(true, Ordering::Relaxed);
        cleaner.thread().unpark();
        result
    })
}

fn return_free_memory() {
    #[cfg(target_env = "gnu")]
    unsafe {
        libc::malloc_trim(0);
    }
}

fn main() -> ExitCode {
    let Some(options) = Options::parse() else {
        return ExitCode::from(USAGE);
    };
    match run(&options, &mut io::stdin().lock(), &mut io::stdout().lock()) {
        Ok(status) => status,
        Err(error) => {
            let _ = writeln!(io::stderr().lock(), "{error:#}");
            ExitCode::FAILURE
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn kernel_cpu_lists_parse_or_are_ignored() {
        assert_eq!(cpu_list("0-3,8\n"), Some(vec![0, 1, 2, 3, 8]));
        assert_eq!(cpu_list("5"), Some(vec![5]));
        assert_eq!(cpu_list(""), None);
        assert_eq!(cpu_list("a-b"), None);
    }

    #[test]
    fn energy_retry_rejects_silence_and_clicks() {
        assert!(!audible_speech(&vec![0.0; 16000]));
        assert!(!audible_speech(&vec![0.0001; 16000]));
        let mut click = vec![0.0; 16000];
        click[100] = 0.5;
        assert!(!audible_speech(&click));
        assert!(audible_speech(&vec![0.03; 1600]));
    }

    #[test]
    fn a_retry_surrounds_the_voice_with_silence_and_needs_sure_words() {
        let (audio, range) = padded(&vec![0.5; 32_000], 1_000..20_000);
        assert_eq!(audio.len(), 21_600 + 2 * VOICE_PAD);
        assert_eq!((audio[VOICE_PAD - 1], audio[VOICE_PAD]), (0.0, 0.5));
        assert_eq!(source_seconds(1.25, &[range]), 1.0);
        assert!(sure(&serde_json::json!({"ys_log_probs": [-0.9, 0.0]})));
        assert!(!sure(&serde_json::json!({"ys_log_probs": [-0.9, -0.2]})));
        assert!(sure(&serde_json::json!({"text": "no scores"})));
    }

    #[test]
    fn short_pieces_count_only_when_two_of_them_have_clear_words() {
        let clear = |pieces: &[&[f64]]| {
            let chunks: Vec<_> = pieces
                .iter()
                .map(|scores| serde_json::json!({"result": {"ys_log_probs": scores}}))
                .collect();
            clear(&serde_json::json!({"chunks": chunks}))
        };
        assert!(clear(&[&[], &[-0.2, -0.1], &[-0.1]]));
        assert!(!clear(&[&[], &[-0.1, -0.1]]));
        assert!(!clear(&[&[-0.2, -0.2], &[-0.1]]));
        assert!(!clear(&[&[], &[]]));
        assert!(!clear(&[&[1.5, -0.5], &[-0.5]]));
    }

    #[test]
    fn a_long_stretch_gets_stops_only_at_pauses_the_model_marks() {
        let marked = |text: &str, pauses: &[(usize, f64)]| {
            let mut time = 0.0;
            let mut times = Vec::new();
            let mut tokens = Vec::new();
            for (index, word) in text.split_whitespace().enumerate() {
                let longer = pauses.iter().find(|pause| pause.0 == index);
                time += longer.map_or(0.2, |pause| pause.1);
                tokens.push(format!("▁{word}"));
                times.push(time);
            }
            let scores = vec![0.0; times.len()];
            let result = serde_json::json!({
                "text": text, "tokens": tokens, "timestamps": times, "ys_log_probs": scores
            });
            stops_inside(&result, |spoken| Some(vec![Some('.'); spoken.len()]))
        };
        let long = "we moved the desk to the big room on the second floor, um so it is \
            quiet there the printer stays here and we share";
        assert_eq!(
            marked(long, &[(12, 0.5), (13, 0.5), (18, 1.6), (22, 1.0)]).unwrap(),
            long.replace("there the", "there. The")
        );
        let long = long.replace("floor,", "floor");
        assert_eq!(
            marked(&long, &[(12, 0.5), (13, 0.5)]).unwrap(),
            long.replace("um so", "um. So")
        );
        let shorter = [(3, 2.0), (4, 2.0), (18, 1.6)];
        for pauses in [&[][..], &[(3, 2.0)], &[(16, 2.0)], &[(24, 2.0)], &shorter] {
            assert_eq!(marked(&long, pauses), None);
        }
        assert_eq!(marked(&long.replace("quiet", "quiet."), &[(18, 2.0)]), None);
        let untimed = serde_json::json!({"text": long});
        assert_eq!(stops_inside(&untimed, |_| None), None);

        assert_eq!(marked(&long, &[(18, 1.4)]), None);
        let short = long.replace("the desk to the big ", "");
        assert_eq!(marked(&short, &[(13, 2.0)]), None);
        let iphone = long.replace("the printer", "iPhone printers");
        assert_eq!(
            marked(&iphone, &[(18, 1.6)]).unwrap(),
            iphone.replace("there iPhone", "there. iPhone")
        );
        for (from, to) in [
            ("there the", "there yeah"),
            ("there the", "there which"),
            ("there the", "there there"),
            ("there the", "isn't the"),
            ("there the", "another the"),
        ] {
            assert_eq!(marked(&long.replace(from, to), &[(18, 1.6)]), None);
        }
    }

    #[test]
    fn a_vocabulary_word_alone_needs_to_be_sure() {
        let guessed = |text, score| {
            let result = serde_json::json!({"text": text, "ys_log_probs": [score]});
            guessed(&result, "Claude\nHype Flow")
        };
        assert!(guessed(" Claude.", -0.6));
        assert!(guessed("hype flow", -0.6));
        assert!(!guessed("Claude.", -0.4));
        assert!(!guessed("Ask Claude.", -0.6));
        assert!(!guessed("", -0.6));
    }

    #[test]
    fn vad_time_mapping_restores_removed_silence_and_chunk_offsets() {
        let ranges = vec![
            SpeechRange {
                processed_start: 0,
                processed_end: 16000,
                source_start: 32000,
            },
            SpeechRange {
                processed_start: 17600,
                processed_end: 33600,
                source_start: 96000,
            },
        ];
        let mut result = serde_json::json!({"timestamps":[0.2,1.2],"durations":[0.2,0.3]});
        remap_timestamps(&mut result, 0, &ranges);
        assert_eq!(result["timestamps"], serde_json::json!([2.2, 6.1]));
        assert!((result["durations"][1].as_f64().unwrap() - 0.3).abs() < 0.0001);
        assert_eq!(source_seconds(1.05, &ranges), 6.0);
        let mut boundary = serde_json::json!({"timestamps":[0.5],"durations":[0.5]});
        remap_timestamps(&mut boundary, 0, &ranges);
        assert_eq!(boundary["durations"], serde_json::json!([0.5]));
        assert_eq!(source_end_seconds(1.1, &ranges), 3.0);
    }

    #[test]
    fn direct_worker_splits_rebalance_short_tails() {
        for extra in [1600, 8000, 8001] {
            let audio = vec![0.5; 15 * 16000 + extra];
            let pieces = split_samples(&audio, 15 * 16000);
            assert!(
                pieces
                    .iter()
                    .all(|piece| piece.len() >= 16000 && piece.len() <= 15 * 16000)
            );
            assert_eq!(
                pieces.iter().map(|piece| piece.len()).sum::<usize>(),
                audio.len()
            );
        }
    }
    #[test]
    fn a_click_does_not_block_the_boost_of_a_quiet_voice() {
        let recording = |voice: f32, voiced: usize| -> Vec<f32> {
            let mut audio = vec![0.001; 80_000];
            audio[..voiced].fill(voice);
            audio[70_000..70_160].fill(0.6);
            audio
        };
        let mut soft = recording(0.01, 48_000);
        assert_eq!(normalize_gain(&mut soft), MAX_GAIN);
        assert_eq!(soft[70_000], 1.0);
        for mut other in [
            recording(0.3, 48_000),
            recording(0.3, 1_600),
            recording(0.001, 0),
        ] {
            assert!(normalize_gain(&mut other) < 1.2);
        }
        let mut cough = recording(0.01, 48_000);
        cough[67_200..72_000].fill(0.6);
        assert_eq!(normalize_gain(&mut cough), MAX_GAIN);
        let mut reply = vec![0.0; 224_000];
        reply[64_000..].fill(0.01);
        reply[192_000..198_400].fill(0.5);
        assert!(normalize_gain(&mut reply) < 1.5);
    }
    #[test]
    fn gain_preserves_silence_caps_boost_and_never_clips() {
        for input in [vec![0.0; 16], vec![0.00001; 16]] {
            let mut output = input.clone();
            normalize_gain(&mut output);
            assert_eq!(input, output);
        }
        let mut quiet = vec![0.001, -0.001];
        assert_eq!(normalize_gain(&mut quiet), MAX_GAIN);
        assert!((quiet[0] - 0.01).abs() < 1e-6);
        let mut normal = vec![0.5, -0.5];
        assert!(normalize_gain(&mut normal) < MAX_GAIN);
        assert!((normal[0] - std::f32::consts::FRAC_1_SQRT_2).abs() < 1e-6);
        let mut loud = vec![1.0, -1.0];
        normalize_gain(&mut loud);
        assert_eq!(loud, [1.0, -1.0]);
    }
}
