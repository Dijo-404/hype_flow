#![allow(non_snake_case, unsafe_op_in_unsafe_fn)]

include!("types.rs");

use std::ffi::{CStr, CString, c_char};
use std::ptr;
use std::slice;
use std::sync::atomic::{AtomicUsize, Ordering::Relaxed};

fn mode(name: &str) -> bool {
    std::env::var("FAKE_SHERPA_MODE").as_deref() == Ok(name)
}

fn long() -> bool {
    mode("multi-piece") || mode("empty-long") || mode("empty-long-unsure")
}

const STRETCH: &str = " we| moved| the| desk| to| the| big| room| on| the| sec|ond| floor| and| it| is| quiet| there| the| printer| stays| here";

fn handle<T>() -> *const T {
    Box::into_raw(Box::new(0_u8)).cast()
}

unsafe fn free_handle<T>(pointer: *const T, name: &str) {
    drop(Box::from_raw(pointer.cast_mut().cast::<u8>()));
    eprintln!("drop {name}");
}

#[unsafe(no_mangle)]
unsafe extern "C" fn SherpaOnnxCreateOfflineRecognizer(
    config: *const SherpaOnnxOfflineRecognizerConfig,
) -> *const SherpaOnnxOfflineRecognizer {
    let config = &*config;
    let model = &config.model_config;
    let ctc = !model.nemo_ctc.model.is_null();
    assert_eq!(config.feat_config.sample_rate, 16000);
    assert_eq!(
        config.feat_config.feature_dim,
        if ctc || mode("feature-80") { 80 } else { 128 }
    );
    assert_eq!(model.num_threads, 2);
    assert_eq!(CStr::from_ptr(model.provider), c"cpu");
    if ctc {
        assert_eq!(CStr::from_ptr(model.nemo_ctc.model), c"model/model.int8.onnx");
        assert!(model.transducer.encoder.is_null());
    } else {
        assert_eq!(CStr::from_ptr(model.model_type), c"nemo_transducer");
        assert_eq!(
            CStr::from_ptr(model.transducer.encoder),
            c"model/encoder.int8.onnx"
        );
        assert_eq!(
            CStr::from_ptr(model.transducer.decoder),
            c"model/decoder.int8.onnx"
        );
        assert_eq!(
            CStr::from_ptr(model.transducer.joiner),
            c"model/joiner.int8.onnx"
        );
    }
    assert_eq!(CStr::from_ptr(model.tokens), c"model/tokens.txt");
    if model.bpe_vocab.is_null() {
        assert_eq!(CStr::from_ptr(config.decoding_method), c"greedy_search");
        assert!(config.hotwords_file.is_null());
    } else {
        assert_eq!(
            CStr::from_ptr(config.decoding_method),
            c"modified_beam_search"
        );
        assert_eq!(config.hotwords_file.is_null(), !mode("slash"));
        assert_eq!(CStr::from_ptr(model.modeling_unit), c"bpe");
        assert_eq!(CStr::from_ptr(model.bpe_vocab), c"model/bpe.vocab");
        assert_eq!(config.hotwords_score, 1.5);
        assert_eq!(config.max_active_paths, 4);
    }
    handle()
}

#[unsafe(no_mangle)]
unsafe extern "C" fn SherpaOnnxDestroyOfflineRecognizer(p: *const SherpaOnnxOfflineRecognizer) {
    free_handle(p, "recognizer");
}

#[unsafe(no_mangle)]
unsafe extern "C" fn SherpaOnnxCreateOfflineStream(
    _: *const SherpaOnnxOfflineRecognizer,
) -> *const SherpaOnnxOfflineStream {
    Box::into_raw(Box::new(Vec::<f32>::new())).cast()
}

#[unsafe(no_mangle)]
unsafe extern "C" fn SherpaOnnxCreateOfflineStreamWithHotwords(
    recognizer: *const SherpaOnnxOfflineRecognizer,
    hotwords: *const c_char,
) -> *const SherpaOnnxOfflineStream {
    eprintln!("hotwords {}", CStr::from_ptr(hotwords).to_str().unwrap());
    SherpaOnnxCreateOfflineStream(recognizer)
}

#[unsafe(no_mangle)]
unsafe extern "C" fn SherpaOnnxDestroyOfflineStream(p: *const SherpaOnnxOfflineStream) {
    drop(Box::from_raw(p.cast_mut().cast::<Vec<f32>>()));
    eprintln!("drop stream");
}

#[unsafe(no_mangle)]
unsafe extern "C" fn SherpaOnnxAcceptWaveformOffline(
    p: *const SherpaOnnxOfflineStream,
    rate: i32,
    samples: *const f32,
    n: i32,
) {
    assert_eq!(rate, 16_000);
    *p.cast_mut().cast::<Vec<f32>>() = slice::from_raw_parts(samples, n as usize).to_vec();
}

#[unsafe(no_mangle)]
unsafe extern "C" fn SherpaOnnxDecodeOfflineStream(
    _: *const SherpaOnnxOfflineRecognizer,
    _: *const SherpaOnnxOfflineStream,
) {
    assert_eq!(PENDING_AUDIO.load(Relaxed), 0);
}

#[unsafe(no_mangle)]
unsafe extern "C" fn SherpaOnnxGetOfflineStreamResult(
    p: *const SherpaOnnxOfflineStream,
) -> *const SherpaOnnxOfflineRecognizerResult {
    let samples = &*p.cast::<Vec<f32>>();
    static RESULTS: AtomicUsize = AtomicUsize::new(0);
    const JOINS: [&str; 12] = [
        "We went home",
        "The house, was dark",
        "and cold",
        "And quiet",
        "I'm sure.",
        "Then we left",
        "",
        "Did it rain",
        "Nobody",
        "",
        "Nobody knows",
        "Odd words",
    ];
    let json = if mode("ctc-pause") {
        assert_eq!(samples.len(), 19_200);
        assert_eq!(samples[12_000 - 800], 12_000.0 / 65536.0);
        "{\"text\":\"paused\",\"timestamps\":[0.7]}".to_owned()
    } else if mode("empty-first") || mode("empty-unsure") {
        if RESULTS.fetch_add(1, Relaxed) == 0 {
            "{\"text\":\"\"}".to_owned()
        } else {
            assert_eq!(samples.len(), 14_900);
            assert_eq!((samples[3_999], samples[10_900]), (0.0, 0.0));
            assert_eq!(samples[4_000], 8_400.0 / 65536.0);
            let score = if mode("empty-first") { -0.1 } else { -0.9 };
            format!("{{\"text\":\"recovered\",\"timestamps\":[0.5],\"ys_log_probs\":[{score}]}}")
        }
    } else if mode("empty-long") || mode("empty-long-unsure") {
        let whole = samples.len() > 96_320;
        if whole || RESULTS.load(Relaxed) == 0 {
            RESULTS.store(whole.into(), Relaxed);
            "{\"text\":\"\"}".to_owned()
        } else {
            let score = if mode("empty-long") { -0.1 } else { -0.2 };
            format!("{{\"text\":\"part\",\"timestamps\":[0.5],\"ys_log_probs\":[{score},{score},{score}]}}")
        }
    } else if mode("joins") {
        format!("{{\"text\":\"{}\"}}", JOINS[RESULTS.fetch_add(1, Relaxed)])
    } else if mode("stretch") {
        let tokens: Vec<_> = STRETCH.split('|').collect();
        let mut time = 0.0;
        let times: Vec<_> = tokens
            .iter()
            .enumerate()
            .map(|(at, token)| {
                let slow = *token == "ond" || at > 0 && tokens[at - 1] == " there";
                time += if slow { 1.6 } else { 0.1 };
                time
            })
            .collect();
        format!(
            "{{\"text\":{:?},\"tokens\":{tokens:?},\"timestamps\":{times:?},\"ys_log_probs\":{times:?}}}",
            tokens.concat().trim()
        )
    } else if mode("doubt") || mode("slash") {
        let (word, score) = [("Claude", -8.0), ("Cloud", -0.1)][RESULTS.fetch_add(1, Relaxed) % 2];
        format!(
            "{{\"text\":\"{word}\",\"tokens\":[\" {word}\"],\"timestamps\":[0.4],\"ys_log_probs\":[{score}]}}"
        )
    } else if mode("guess") {
        "{\"text\":\"Claude.\",\"ys_log_probs\":[-0.6]}".to_owned()
    } else if long() {
        format!("{{\"text\":\"{}\",\"timestamps\":[0.5]}}", samples.len())
    } else if mode("oversize-result") {
        "x".repeat(1_048_577)
    } else if samples.len() > 323 {
        format!(
            "{{\"count\":{},\"first\":{:?},\"last\":{:?}}}",
            samples.len(),
            samples[0],
            samples[samples.len() - 1]
        )
    } else {
        format!("{{\"samples\":{:?}}}", &samples[..samples.len().min(3)])
    };
    Box::into_raw(Box::new(SherpaOnnxOfflineRecognizerResult {
        json: CString::new(json).unwrap().into_raw(),
        ..Default::default()
    }))
}

#[unsafe(no_mangle)]
unsafe extern "C" fn SherpaOnnxDestroyOfflineRecognizerResult(
    p: *const SherpaOnnxOfflineRecognizerResult,
) {
    let result = Box::from_raw(p.cast_mut());
    drop(CString::from_raw(result.json.cast_mut()));
    eprintln!("drop result");
}

static WINDOWS: AtomicUsize = AtomicUsize::new(0);
static SEGMENTS: AtomicUsize = AtomicUsize::new(0);

#[unsafe(no_mangle)]
unsafe extern "C" fn SherpaOnnxCreateVoiceActivityDetector(
    config: *const SherpaOnnxVadModelConfig,
    buffer_seconds: f32,
) -> *const SherpaOnnxVoiceActivityDetector {
    let config = &*config;
    let silero = &config.silero_vad;
    assert_eq!(CStr::from_ptr(silero.model), c"vad");
    assert_eq!(CStr::from_ptr(config.provider), c"cpu");
    assert_eq!(config.sample_rate, 16000);
    assert_eq!(config.num_threads, 1);
    assert_eq!(silero.min_silence_duration, 0.45);
    assert_eq!(silero.min_speech_duration, 0.06);
    assert_eq!(silero.window_size, 512);
    let piece = if long() { 5.0 } else { 20.0 };
    assert_eq!(silero.max_speech_duration, piece);
    assert_eq!(buffer_seconds, piece + 5.0);
    Box::into_raw(Box::new(silero.threshold)).cast()
}

#[unsafe(no_mangle)]
unsafe extern "C" fn SherpaOnnxDestroyVoiceActivityDetector(
    p: *const SherpaOnnxVoiceActivityDetector,
) {
    drop(Box::from_raw(p.cast_mut().cast::<f32>()));
    eprintln!("drop vad");
}

#[unsafe(no_mangle)]
unsafe extern "C" fn SherpaOnnxVoiceActivityDetectorAcceptWaveform(
    _: *const SherpaOnnxVoiceActivityDetector,
    samples: *const f32,
    n: i32,
) {
    let offset = WINDOWS.fetch_add(1, Relaxed);
    if mode("energy-retry") {
        assert_eq!(n, 512.min(1600 - offset * 512) as i32);
        assert!(*samples > 0.02);
    } else if mode("fallback") {
        assert_eq!(n, 3);
        assert_eq!(*samples, -1.0);
    } else if long() {
        assert_eq!(n, 512);
    } else {
        assert_eq!(n, if offset == 39 { 32 } else { 512 });
        assert_eq!(*samples, (offset * 512) as f32 / 65536.0);
    }
}

#[unsafe(no_mangle)]
unsafe extern "C" fn SherpaOnnxVoiceActivityDetectorEmpty(
    _: *const SherpaOnnxVoiceActivityDetector,
) -> i32 {
    i32::from(SEGMENTS.load(Relaxed) == 0)
}

#[unsafe(no_mangle)]
unsafe extern "C" fn SherpaOnnxVoiceActivityDetectorPop(_: *const SherpaOnnxVoiceActivityDetector) {
    SEGMENTS.fetch_sub(1, Relaxed);
}

#[unsafe(no_mangle)]
unsafe extern "C" fn SherpaOnnxVoiceActivityDetectorFront(
    _: *const SherpaOnnxVoiceActivityDetector,
) -> *const SherpaOnnxSpeechSegment {
    let first = SEGMENTS.load(Relaxed) == 2;
    let (start, n) = if mode("ctc-pause") {
        if first { (8_000, 500) } else { (19_800, 100) }
    } else if mode("short-gap") {
        if first { (8_000, 500) } else { (19_380, 100) }
    } else if long() {
        if first { (16_000, 47_200) } else { (80_000, 40_000) }
    } else if first {
        (10_000, 500)
    } else {
        (13_000, 700)
    };
    Box::into_raw(Box::new(SherpaOnnxSpeechSegment {
        start,
        n,
        samples: ptr::null_mut(),
    }))
}

#[unsafe(no_mangle)]
unsafe extern "C" fn SherpaOnnxDestroySpeechSegment(p: *const SherpaOnnxSpeechSegment) {
    drop(Box::from_raw(p.cast_mut()));
    eprintln!("drop segment");
}

#[unsafe(no_mangle)]
unsafe extern "C" fn SherpaOnnxVoiceActivityDetectorReset(
    p: *const SherpaOnnxVoiceActivityDetector,
) {
    eprintln!("threshold {}", *p.cast::<f32>());
    WINDOWS.store(0, Relaxed);
    SEGMENTS.store(0, Relaxed);
}

#[unsafe(no_mangle)]
unsafe extern "C" fn SherpaOnnxVoiceActivityDetectorFlush(
    _: *const SherpaOnnxVoiceActivityDetector,
) {
    if mode("energy-retry") {
        assert_eq!(WINDOWS.load(Relaxed), 4);
    } else if mode("fallback") {
        assert_eq!(WINDOWS.load(Relaxed), 1);
    } else if long() {
        assert_eq!(WINDOWS.load(Relaxed), 250);
        SEGMENTS.store(2, Relaxed);
    } else {
        assert_eq!(WINDOWS.load(Relaxed), 40);
        SEGMENTS.store(2, Relaxed);
    }
}

#[unsafe(no_mangle)]
unsafe extern "C" fn SherpaOnnxCreateOfflineSpeechDenoiser(
    config: *const SherpaOnnxOfflineSpeechDenoiserConfig,
) -> *const SherpaOnnxOfflineSpeechDenoiser {
    let config = &*config;
    assert_eq!(CStr::from_ptr(config.model.gtcrn.model), c"denoise");
    assert_eq!(CStr::from_ptr(config.model.provider), c"cpu");
    assert_eq!(config.model.num_threads, 2);
    if mode("denoiser-fails") {
        ptr::null()
    } else {
        handle()
    }
}

#[unsafe(no_mangle)]
unsafe extern "C" fn SherpaOnnxDestroyOfflineSpeechDenoiser(
    p: *const SherpaOnnxOfflineSpeechDenoiser,
) {
    free_handle(p, "denoiser");
}

static PENDING_AUDIO: AtomicUsize = AtomicUsize::new(0);

#[unsafe(no_mangle)]
unsafe extern "C" fn SherpaOnnxOfflineSpeechDenoiserRun(
    _: *const SherpaOnnxOfflineSpeechDenoiser,
    samples: *const f32,
    n: i32,
    sample_rate: i32,
) -> *const SherpaOnnxDenoisedAudio {
    assert_eq!(sample_rate, 16000);
    let clean: Box<[f32]> = slice::from_raw_parts(samples, n as usize)
        .iter()
        .map(|sample| sample / 2.0)
        .collect();
    PENDING_AUDIO.fetch_add(1, Relaxed);
    Box::into_raw(Box::new(SherpaOnnxDenoisedAudio {
        samples: Box::into_raw(clean).cast(),
        n,
        sample_rate: if mode("fallback") { 8000 } else { sample_rate },
    }))
}

#[unsafe(no_mangle)]
unsafe extern "C" fn SherpaOnnxDestroyDenoisedAudio(p: *const SherpaOnnxDenoisedAudio) {
    let clean = Box::from_raw(p.cast_mut());
    let samples = ptr::slice_from_raw_parts_mut(clean.samples.cast_mut(), clean.n as usize);
    drop(Box::from_raw(samples));
    PENDING_AUDIO.fetch_sub(1, Relaxed);
    eprintln!("drop audio");
}

#[unsafe(no_mangle)]
unsafe extern "C" fn SherpaOnnxCreateOnlinePunctuation(
    config: *const SherpaOnnxOnlinePunctuationConfig,
) -> *const SherpaOnnxOnlinePunctuation {
    let model = &(*config).model;
    assert_eq!(CStr::from_ptr(model.cnn_bilstm), c"punct/model.int8.onnx");
    assert_eq!(CStr::from_ptr(model.bpe_vocab), c"punct/bpe.vocab");
    assert_eq!(CStr::from_ptr(model.provider), c"cpu");
    assert_eq!(model.num_threads, 1);
    handle()
}

#[unsafe(no_mangle)]
unsafe extern "C" fn SherpaOnnxDestroyOnlinePunctuation(p: *const SherpaOnnxOnlinePunctuation) {
    free_handle(p, "punctuation");
}

#[unsafe(no_mangle)]
unsafe extern "C" fn SherpaOnnxOnlinePunctuationAddPunct(
    _: *const SherpaOnnxOnlinePunctuation,
    text: *const c_char,
) -> *const c_char {
    let marked = match CStr::from_ptr(text).to_str().unwrap() {
        "we went home the house was dark" => "We went home. The house was dark.",
        "then we left did it rain" => "Then we left, did it rain?",
        "did it rain nobody" => "Did it rain? Nobody.",
        "did it rain nobody knows" => "Did it rain? Nobody knows.",
        "nobody knows odd words" => "Nobody knows. Odd.",
        text if mode("stretch") => {
            assert_eq!(text, STRETCH.replace('|', "").trim());
            "we moved the desk to the big room on the second. Floor and it is quiet there. The printer stays here."
        }
        text => panic!("unexpected {text}"),
    };
    CString::new(marked).unwrap().into_raw()
}

#[unsafe(no_mangle)]
unsafe extern "C" fn SherpaOnnxOnlinePunctuationFreeText(text: *const c_char) {
    drop(CString::from_raw(text.cast_mut()));
    eprintln!("drop text");
}
