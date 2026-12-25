use crate::{
    config::{Config, data_dir, same_path},
    process::run_command,
    rebuild,
    vocabulary::sentencepiece_vocabulary,
};
use anyhow::{Context, Result, bail, ensure};
use bzip2::read::BzDecoder;
use reqwest::{StatusCode, blocking::Client, header};
use sha2::{Digest, Sha256};
use std::{
    env,
    ffi::{CString, OsStr},
    fs::{self, File, OpenOptions},
    io::{self, IsTerminal, Read, Write},
    os::unix::{ffi::OsStrExt, fs::OpenOptionsExt, io::AsRawFd},
    path::{Component, Path, PathBuf},
    process::Command,
    thread,
    time::{Duration, Instant},
};
use tar::Archive;
use tempfile::{Builder, NamedTempFile, TempDir};

const RELEASE: &str = "1.13.8";
const RUNTIME_NAME: &str = "sherpa-onnx-v1.13.8-linux-x64-shared-no-tts";
const RUNTIME_LIBRARIES: [&str; 2] = ["lib/libsherpa-onnx-c-api.so", "lib/libonnxruntime.so"];
const BACKEND_SHA256: &str = "d0f96c8b65c6cd0974fada22737e337de81bc8cd2abbec2e39caf358b1eec5fc";
const MODEL_SHA256: &str = "99f63605b3a85a54c250c0869670a687b7d6598a47bf2421515e1f839a76e150";
const MODEL_NAME: &str = "parakeet-unified-en-int8";
pub const MODEL_FILES: &[&str] = &[
    "encoder.int8.onnx",
    "decoder.int8.onnx",
    "joiner.int8.onnx",
    "tokens.txt",
];
const QUANTIZED_FILES: &[&str] = &[
    rebuild::MODEL,
    rebuild::WEIGHTS,
    "decoder.int8.onnx",
    "joiner.int8.onnx",
    "tokens.txt",
];
const SESSION_FILE: &str = "setup-session.cfg";
const SESSION: &str = "EnableCpuMemArena=0\nEnableMemPattern=0\nSessionConfig.session.intra_op.spin_duration_us=100\n";
const MODEL_BYTES: u64 = 663_043_117;
const PUBLISHED_ENCODER_BYTES: u64 = 654_040_552;
const RUNTIME_ROOM: u64 = 150_000_000;
const STAGE_PREFIX: &str = ".setup-";
const PUBLIC_STAGE_PREFIX: &str = ".parakeet-";
const ACTIVATING: &str = "activating";
const LOW_MEMORY_BYTES: u64 = 136_490_421;
const LOW_MEMORY_NAME: &str = "parakeet-110m-en-int8";
const LOW_MEMORY_SHA256: &str = "f628312e9fdf8686374cb01a69425c41732529d540860311f16f37cbc32cfe9b";
const CTC_NAME: &str = "parakeet-110m-ctc-en-int8";
const CTC_FILES: &[&str] = &["model.int8.onnx", "tokens.txt"];
pub const DEFAULT_MODEL_VARIANT: &str = "unified";

#[derive(Clone, Copy, Debug)]
pub struct ModelSpec {
    pub name: &'static str,
    pub bytes: u64,
    pub feature_dim: u32,
    pub boosting: bool,
    files: &'static [&'static str],
    archive: &'static str,
    sha256: &'static str,
}

impl ModelSpec {
    pub fn installed_bytes(&self) -> u64 {
        self.bytes_on(rebuild::supported())
    }

    fn bytes_on(&self, vnni: bool) -> u64 {
        if vnni && self.name == MODEL_NAME {
            self.with_encoder(rebuild::MODEL_BYTES + rebuild::WEIGHTS_BYTES)
        } else {
            self.bytes
        }
    }

    fn with_encoder(&self, bytes: u64) -> u64 {
        self.bytes - PUBLISHED_ENCODER_BYTES + bytes
    }
}

pub fn model_spec(variant: &str) -> Result<ModelSpec> {
    Ok(match variant {
        "unified" => ModelSpec {
            name: MODEL_NAME,
            bytes: MODEL_BYTES,
            feature_dim: 128,
            boosting: true,
            files: MODEL_FILES,
            archive: "sherpa-onnx-nemo-parakeet-unified-en-0.6b-int8-non-streaming.tar.bz2",
            sha256: MODEL_SHA256,
        },
        "low-memory" => ModelSpec {
            name: LOW_MEMORY_NAME,
            bytes: LOW_MEMORY_BYTES,
            feature_dim: 80,
            boosting: false,
            files: MODEL_FILES,
            archive: "sherpa-onnx-nemo-parakeet_tdt_transducer_110m-en-36000-int8.tar.bz2",
            sha256: LOW_MEMORY_SHA256,
        },
        "parakeet-ctc" => ModelSpec {
            name: CTC_NAME,
            bytes: 131_662_124,
            feature_dim: 80,
            boosting: false,
            files: CTC_FILES,
            archive: "sherpa-onnx-nemo-parakeet_tdt_ctc_110m-en-36000-int8.tar.bz2",
            sha256: "17f945007b52ccd8b7200ffc7c5652e9e8e961dfdf479cefcabd06cf5703630b",
        },
        _ => bail!("Unknown model_variant: {variant}"),
    })
}

pub(crate) fn variant_for_path(model: &Path) -> &'static str {
    match model.file_name().and_then(OsStr::to_str) {
        Some(CTC_NAME) => "parakeet-ctc",
        Some(LOW_MEMORY_NAME) => "low-memory",
        _ if model.join("model.int8.onnx").is_file()
            && !model.join("encoder.int8.onnx").is_file() =>
        {
            "parakeet-ctc"
        }
        _ => "unified",
    }
}

pub fn model_files(model: &Path) -> &'static [&'static str] {
    if variant_for_path(model) == "parakeet-ctc" {
        CTC_FILES
    } else if fs::metadata(model.join(rebuild::MODEL))
        .is_ok_and(|info| info.len() == rebuild::MODEL_BYTES)
    {
        QUANTIZED_FILES
    } else {
        MODEL_FILES
    }
}

pub fn provider(values: &Config) -> String {
    let session = Path::new(&values.model).join(SESSION_FILE);
    let owned = fs::symlink_metadata(&session).is_ok_and(|info| info.is_file());
    if values.provider == "cpu" && owned {
        format!("cpu:{}", session.display())
    } else {
        values.provider.clone()
    }
}

pub const NATIVE_VERSION: &str = "19";
const TOKENIZER_REVISION: &str = "7a16ff98b72e5b0beba6f182a5357c704d977b15";
const TOKENIZER_SHA256: &str = "07d4e5a63840a53ab2d4d106d2874768143fb3fbdd47938b3910d2da05bfb0a9";
const AUDIO_MODELS: &[(&str, &str, &str)] = &[
    (
        "silero_vad.onnx",
        "https://github.com/k2-fsa/sherpa-onnx/releases/download/asr-models/silero_vad.onnx",
        "9e2449e1087496d8d4caba907f23e0bd3f78d91fa552479bb9c23ac09cbb1fd6",
    ),
    (
        "gtcrn_simple.onnx",
        "https://github.com/k2-fsa/sherpa-onnx/releases/download/speech-enhancement-models/gtcrn_simple.onnx",
        "e77603ac0c23dac3227dd2d7135b3a585cbee2679048aecfa886657d3ae1b534",
    ),
];

const PUNCTUATION_NAME: &str = "punct-en-int8";
const PUNCTUATION_ARCHIVE: &str = "sherpa-onnx-online-punct-en-2024-08-06.tar.bz2";
const PUNCTUATION_SHA256: &str = "9f5e5a72c7d2829635bd074fce92b6bbd5b78da8a52e7ad8ed1be933f366b99d";
const PUNCTUATION_FILES: &[&str] = &["model.int8.onnx", "bpe.vocab"];
const PUNCTUATION_BYTES: u64 = 7_639_930;

pub fn punctuation_dir(model: &Path) -> PathBuf {
    model.with_file_name(PUNCTUATION_NAME)
}

pub fn punctuation_ready(directory: &Path) -> bool {
    PUNCTUATION_FILES
        .iter()
        .all(|name| non_empty(&directory.join(name)))
}

const GRAMMAR_NAME: &str = "gector-bert-en-int8";
const GRAMMAR_MODEL: &str = "model.int8.onnx";
const GRAMMAR_URL: &str = "https://huggingface.co/proofbird/gector-bert-en/resolve/354551555cd94befefccfabe3f77abc3a7641ca6";
const GRAMMAR_FILES: &[(&str, &str)] = &[
    (GRAMMAR_MODEL, rebuild::GRAMMAR_SHA256),
    (
        "NOTICE",
        "b1db6f06881c41881f7defbde425122f6c4c29c1eaec33fea7c43bde4170e7a3",
    ),
    (
        "config.json",
        "ddd9e3b56a65c26ee49340ca866585a378f1396823ba6918870668d2e40683ed",
    ),
    (
        "vocab.txt",
        "eeaa9875b23b04b4c54ef759d03db9d1ba1554838f8fb26c5d96fa551df93d02",
    ),
    (
        "verb-form-vocab.txt",
        "191298bbb8a5bc61efceb753fe092e10c838b0ac06eb1cc883e067d8cbc9deed",
    ),
];
const GRAMMAR_SOURCE: (&str, &str) = (
    "model.onnx",
    "fe80ee10aa344b9aa3ffd8a11e1c8b7bc5fefca79df0e03d1599629b7cb47af3",
);
const GRAMMAR_ROOM: u64 = 550_000_000;
const GRAMMAR_RETRIES: [Duration; 3] = [
    Duration::from_secs(60),
    Duration::from_secs(300),
    Duration::from_secs(900),
];

pub fn grammar_dir(values: &Config) -> PathBuf {
    Path::new(&values.model).with_file_name(GRAMMAR_NAME)
}

pub fn grammar_ready(values: &Config) -> bool {
    let directory = grammar_dir(values);
    GRAMMAR_FILES
        .iter()
        .all(|(name, _)| non_empty(&directory.join(name)))
}

pub fn install_grammar(values: &Config, progress: impl Fn(&str)) -> Result<bool> {
    if !assets_ready(values) {
        return Ok(false);
    }
    retry(&GRAMMAR_RETRIES, || {
        let fetched = if grammar_off() {
            Ok(false)
        } else {
            fetch_grammar(values, &progress)
        };
        if grammar_off() {
            let source = grammar_dir(values).join(GRAMMAR_SOURCE.0);
            let _ = fs::remove_file(partial(&source));
            let _ = fs::remove_file(source);
            return Ok(false);
        }
        fetched.inspect_err(|_| {
            progress("Could not get the grammar model. Check your internet connection and free disk space.");
        })
    })
}

fn grammar_off() -> bool {
    Config::load().is_ok_and(|saved| !saved.fix_grammar)
}

fn retry<T>(waits: &[Duration], mut attempt: impl FnMut() -> Result<T>) -> Result<T> {
    for wait in waits {
        match attempt() {
            Err(error) => eprintln!("Trying again in {} s: {error:#}", wait.as_secs()),
            done => return done,
        }
        thread::sleep(*wait);
    }
    attempt()
}

fn fetch_grammar(values: &Config, progress: &impl Fn(&str)) -> Result<bool> {
    let lock = setup_lock(&data_dir(), "grammar.lock")?;
    if lock.try_lock().is_err() {
        return Ok(false);
    }
    let directory = grammar_dir(values);
    for (name, expected) in GRAMMAR_FILES {
        let path = directory.join(name);
        if path.is_file() && checksum(&path)? != *expected {
            fs::remove_file(path)?;
        }
    }
    if grammar_ready(values) {
        return Ok(false);
    }
    let client = client()?;
    let fetch = |name: &str, expected: &str| {
        download(
            &client,
            &format!("{GRAMMAR_URL}/{name}"),
            &directory.join(name),
            expected,
            &|_| {
                ensure!(!grammar_off(), "Grammar fixes are off");
                Ok(())
            },
        )
    };
    progress("Downloading the grammar model…");
    for (name, expected) in &GRAMMAR_FILES[1..] {
        fetch(name, expected)?;
    }
    if !directory.join(GRAMMAR_MODEL).is_file() {
        let source = directory.join(GRAMMAR_SOURCE.0);
        ensure_space(&directory, GRAMMAR_ROOM.saturating_sub(downloaded(&source)))?;
        fetch(GRAMMAR_SOURCE.0, GRAMMAR_SOURCE.1)?;
        progress("Preparing the grammar model");
        let stage = directory.join(STAGE_PREFIX);
        let _ = fs::remove_dir_all(&stage);
        fs::create_dir(&stage)?;
        rebuild::grammar(&source, &stage)?;
        let _ = fs::remove_file(source);
        fs::rename(stage.join(rebuild::MODEL), directory.join(GRAMMAR_MODEL))?;
        fs::remove_dir(stage)?;
    }
    Ok(true)
}

pub fn assets_ready(values: &Config) -> bool {
    let model = Path::new(&values.model);
    let server = Path::new(&values.server);
    server.is_file()
        && fs::read_to_string(server.with_file_name("recognizer.version"))
            .is_ok_and(|version| version.trim() == NATIVE_VERSION)
        && model_files(model)
            .iter()
            .all(|name| non_empty(&model.join(name)))
        && (!(values.feature_dim == 128 || values.vocabulary_boosting)
            || model.join("bpe.vocab").is_file())
        && model.parent().is_some_and(|parent| {
            AUDIO_MODELS
                .iter()
                .all(|(name, _, _)| non_empty(&parent.join(name)))
        })
}

fn non_empty(path: &Path) -> bool {
    fs::metadata(path).is_ok_and(|metadata| metadata.is_file() && metadata.len() > 0)
}

fn checksum(path: &Path) -> Result<String> {
    let mut digest = Sha256::new();
    io::copy(&mut File::open(path)?, &mut digest)?;
    Ok(format!("{:x}", digest.finalize()))
}

fn partial(path: &Path) -> PathBuf {
    let mut partial = path.as_os_str().to_os_string();
    partial.push(".part");
    partial.into()
}

fn downloaded(path: &Path) -> u64 {
    [path, &partial(path)]
        .into_iter()
        .filter_map(|path| fs::metadata(path).ok())
        .map(|info| info.len())
        .sum()
}

fn download(
    client: &Client,
    url: &str,
    path: &Path,
    expected: &str,
    progress: &impl Fn(&str) -> Result<()>,
) -> Result<()> {
    let name = path
        .file_name()
        .context("Missing asset filename")?
        .to_string_lossy();
    if path.is_file() && checksum(path)? == expected {
        return progress("Download checked");
    }
    fs::create_dir_all(path.parent().context("Missing asset directory")?)?;
    let partial = partial(path);
    let mut offset = match fs::symlink_metadata(&partial) {
        Ok(info) => {
            ensure!(info.is_file(), "Invalid partial download for {name}");
            info.len()
        }
        Err(error) if error.kind() == io::ErrorKind::NotFound => 0,
        Err(error) => return Err(error.into()),
    };
    progress("Downloading…")?;

    let mut response = loop {
        let mut request = client.get(url);
        if offset != 0 {
            request = request.header(header::RANGE, format!("bytes={offset}-"));
        }
        let response = request.send()?;
        if offset != 0 && response.status() == StatusCode::RANGE_NOT_SATISFIABLE {
            if checksum(&partial)? == expected {
                fs::rename(&partial, path)?;
                return progress("Download checked");
            }
            offset = 0;
            continue;
        }
        break response.error_for_status()?;
    };
    let append = response.status() == StatusCode::PARTIAL_CONTENT;
    if append {
        ensure!(
            response
                .headers()
                .get(header::CONTENT_RANGE)
                .and_then(|value| value.to_str().ok())
                .is_some_and(|range| range.starts_with(&format!("bytes {offset}-"))),
            "Download returned an unexpected range for {name}"
        );
    }
    let mut downloaded = if append { offset } else { 0 };
    let total = response.content_length().map(|length| downloaded + length);
    let report = |downloaded: u64| {
        progress(&match total {
            Some(total) => format!("Downloading… {}%", downloaded * 100 / total.max(1)),
            None => format!("Downloading… {} MB", downloaded / 1_000_000),
        })
    };
    report(downloaded)?;
    let mut last_update = Instant::now();
    let mut output = OpenOptions::new()
        .create(true)
        .write(true)
        .append(append)
        .truncate(!append)
        .mode(0o600)
        .custom_flags(libc::O_NOFOLLOW)
        .open(&partial)?;
    let mut block = vec![0u8; 1024 * 1024];
    loop {
        let count = response.read(&mut block)?;
        if count == 0 {
            break;
        }
        output.write_all(&block[..count])?;
        downloaded += count as u64;
        if last_update.elapsed() >= Duration::from_secs(1) {
            report(downloaded)?;
            last_update = Instant::now();
        }
    }
    drop(output);
    if checksum(&partial)? != expected {
        fs::remove_file(partial)?;
        bail!("SHA-256 mismatch for {name}; rejected download");
    }
    fs::rename(partial, path)?;
    progress("Download checked")
}

fn extract_runtime(archive: &Path, runtime: &Path) -> Result<()> {
    let mut bundle = Archive::new(BzDecoder::new(File::open(archive)?));
    for entry in bundle.entries()? {
        let mut entry = entry?;
        let source = entry.path()?.into_owned();
        let Ok(path) = source.strip_prefix(RUNTIME_NAME) else {
            continue;
        };
        if !path.starts_with("lib") || entry.header().entry_type().is_dir() {
            continue;
        }
        ensure!(
            entry.header().entry_type().is_file()
                && path
                    .components()
                    .all(|component| matches!(component, Component::Normal(_))),
            "Unsafe speech runtime archive entry"
        );
        if !RUNTIME_LIBRARIES.iter().any(|name| path == Path::new(name)) {
            continue;
        }
        let target = runtime.join(path);
        fs::create_dir_all(target.parent().context("Missing runtime directory")?)?;
        io::copy(&mut entry, &mut File::create_new(target)?)?;
    }
    Ok(())
}

fn stage_worker(runtime: &Path, source: &Path) -> Result<()> {
    let mut input = File::open(source).context("Rust speech worker is missing. Build and install the complete Cargo workspace, then retry.")?;
    let mut header = [0u8; 4];
    input
        .read_exact(&mut header)
        .context("Invalid Rust speech worker")?;
    ensure!(
        &header == b"\x7fELF",
        "Invalid Rust speech worker executable"
    );
    let mut staged = NamedTempFile::new_in(runtime)?;
    staged.write_all(&header)?;
    io::copy(&mut input, &mut staged)?;
    staged.as_file().sync_all()?;
    use std::os::unix::fs::PermissionsExt;
    staged
        .as_file()
        .set_permissions(fs::Permissions::from_mode(0o700))?;
    let staged = staged.into_temp_path();
    // A fork in another thread can briefly hold our write descriptor, so exec may report ETXTBSY.
    let mut attempts = 0;
    let probe = loop {
        match run_command(&mut Command::new(&staged), None, Duration::from_secs(3)) {
            Err(error)
                if attempts < 20
                    && error.chain().any(|cause| {
                        cause
                            .downcast_ref::<io::Error>()
                            .is_some_and(|cause| cause.raw_os_error() == Some(libc::ETXTBSY))
                    }) =>
            {
                attempts += 1;
                std::thread::sleep(Duration::from_millis(50));
            }
            result => break result.context("Shipped Rust speech worker could not execute")?,
        }
    };
    ensure!(
        probe.status.code() == Some(64),
        "Shipped Rust speech worker failed its executable check"
    );
    staged.persist(runtime.join("recognizer"))?;
    fs::write(
        runtime.join("recognizer.version"),
        format!("{NATIVE_VERSION}\n"),
    )?;
    Ok(())
}

fn extract_model(archive: &Path, model: &Path, files: &[&str], expected_bytes: u64) -> Result<()> {
    let mut bundle = Archive::new(BzDecoder::new(File::open(archive)?));
    fs::create_dir(model)?;
    let mut size = 0u64;
    for entry in bundle.entries()? {
        let mut entry = entry?;
        let path = entry.path()?.into_owned();
        let Some(name) = path.file_name().and_then(OsStr::to_str) else {
            continue;
        };
        if !files.contains(&name) || !entry.header().entry_type().is_file() {
            continue;
        }
        ensure!(
            entry.size() <= expected_bytes.saturating_sub(size),
            "Unexpected model size; installation rejected"
        );
        size += io::copy(&mut entry, &mut File::create_new(model.join(name))?)?;
    }
    ensure!(
        files.iter().all(|name| model.join(name).is_file()),
        "Incomplete model archive; installation rejected"
    );
    ensure!(
        size == expected_bytes,
        "Unexpected model size; installation rejected"
    );
    Ok(())
}

fn model_installed(model: &Path, specification: &ModelSpec) -> bool {
    model_has_bytes(model, specification, specification.installed_bytes())
}

fn worker_differs(shipped: &Path, installed: &Path) -> bool {
    matches!((fs::read(shipped), fs::read(installed)), (Ok(shipped), Ok(installed)) if shipped != installed)
}

fn wrong_encoder_for_cpu(model: &Path, specification: &ModelSpec, vnni: bool) -> bool {
    specification.name == MODEL_NAME
        && [
            specification.bytes,
            specification.with_encoder(rebuild::SIGNED_BYTES),
            specification.bytes_on(true),
        ]
        .into_iter()
        .any(|bytes| {
            bytes != specification.bytes_on(vnni) && model_has_bytes(model, specification, bytes)
        })
}

fn model_has_bytes(model: &Path, specification: &ModelSpec, bytes: u64) -> bool {
    model_files(model)
        .iter()
        .map(|name| {
            fs::metadata(model.join(name))
                .ok()
                .filter(|info| info.is_file())
                .map(|info| info.len())
        })
        .sum::<Option<u64>>()
        == Some(bytes)
        && (!specification.boosting
            || fs::metadata(model.join("bpe.vocab"))
                .is_ok_and(|info| info.is_file() && info.len() > 0))
}

fn fresh_install_room(specification: &ModelSpec, vnni: bool, cached: u64) -> u64 {
    let unpacked = if vnni && specification.name == MODEL_NAME {
        specification.bytes
    } else {
        0
    };
    let archive = specification.bytes / 5 * 4;
    specification.bytes_on(vnni) + unpacked + archive.saturating_sub(cached)
}

fn remove_interrupted_setups(root: &Path, prefix: &str) -> Result<()> {
    for entry in fs::read_dir(root)? {
        let entry = entry?;
        if entry.file_name().as_bytes().starts_with(prefix.as_bytes())
            && !exists(&entry.path().join(ACTIVATING))?
        {
            let _ = fs::remove_dir_all(entry.path());
        }
    }
    Ok(())
}

fn write_session(folder: &Path) -> Result<()> {
    let mut staged = NamedTempFile::new_in(folder)?;
    staged.write_all(SESSION.as_bytes())?;
    staged.persist(folder.join(SESSION_FILE))?;
    Ok(())
}

fn ensure_space(root: &Path, needed: u64) -> Result<()> {
    let path = CString::new(root.as_os_str().as_bytes())?;
    let mut disk = std::mem::MaybeUninit::<libc::statvfs>::uninit();
    // SAFETY: path is NUL-terminated, and statvfs fills disk before it returns zero.
    let disk = unsafe {
        if libc::statvfs(path.as_ptr(), disk.as_mut_ptr()) != 0 {
            return Err(io::Error::last_os_error()).context("Could not check free disk space");
        }
        disk.assume_init()
    };
    let free = disk.f_bavail * disk.f_frsize;
    ensure!(
        free >= needed,
        "Speech setup needs {} MB of free disk space, but only {} MB is free",
        needed / 1_000_000,
        free / 1_000_000
    );
    Ok(())
}

fn exists(path: &Path) -> Result<bool> {
    match fs::symlink_metadata(path) {
        Ok(_) => Ok(true),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(error) => Err(error.into()),
    }
}

enum Rename {
    Move(PathBuf, PathBuf),
    Exchange(PathBuf, PathBuf),
}

impl Rename {
    fn apply(&self) -> Result<()> {
        let (source, target) = match self {
            Self::Move(source, target) => {
                fs::rename(source, target).with_context(|| {
                    format!(
                        "Could not move {} to {}",
                        source.display(),
                        target.display()
                    )
                })?;
                return Ok(());
            }
            Self::Exchange(source, target) => (source, target),
        };
        let source_c = CString::new(source.as_os_str().as_bytes())?;
        let target_c = CString::new(target.as_os_str().as_bytes())?;
        if unsafe {
            libc::renameat2(
                libc::AT_FDCWD,
                source_c.as_ptr(),
                libc::AT_FDCWD,
                target_c.as_ptr(),
                libc::RENAME_EXCHANGE,
            )
        } != 0
        {
            return Err(io::Error::last_os_error())
                .with_context(|| format!("Could not replace {}", target.display()));
        }
        Ok(())
    }

    fn reverse(self) -> Self {
        match self {
            Self::Move(source, target) => Self::Move(target, source),
            exchange @ Self::Exchange(..) => exchange,
        }
    }
}

fn activate(stage: TempDir, targets: &[(PathBuf, PathBuf)]) -> Result<()> {
    let mut rollback = Vec::new();
    let result: Result<()> = (|| {
        let mut apply = |operation: Rename| -> Result<()> {
            operation.apply()?;
            rollback.push(operation.reverse());
            Ok(())
        };
        for (index, (prepared, target)) in targets.iter().enumerate() {
            if !exists(target)? {
                apply(Rename::Move(prepared.clone(), target.clone()))?;
                continue;
            }
            apply(Rename::Exchange(prepared.clone(), target.clone()))?;
            let mut previous = target.as_os_str().to_os_string();
            previous.push(".previous");
            let previous = PathBuf::from(previous);
            if exists(&previous)? {
                apply(Rename::Move(
                    previous.clone(),
                    stage.path().join(format!("older-{index}")),
                ))?;
            }
            apply(Rename::Move(prepared.clone(), previous))?;
        }
        Ok(())
    })();
    if let Err(error) = result {
        for operation in rollback.into_iter().rev() {
            if let Err(restore) = operation.apply() {
                let location = stage.keep();
                bail!(
                    "{error:#}. Rollback failed: {restore:#}. Staged files saved in {}",
                    location.display()
                );
            }
        }
        return Err(error);
    }
    Ok(())
}

pub fn managed(values: &Config) -> bool {
    let root = data_dir();
    model_spec(&values.model_variant).is_ok_and(|spec| {
        same_path(
            Path::new(&values.model),
            &root.join("models").join(spec.name),
        )
    }) && same_path(
        Path::new(&values.server),
        &root.join("backend/parakeet/recognizer"),
    )
}

pub fn ensure_installed(values: &Config) -> Result<()> {
    let spec = model_spec(&values.model_variant)?;
    let model = data_dir().join("models").join(spec.name);
    let managed = managed(values);
    let shipped = env::current_exe()?.with_file_name("hype-flow-recognizer");
    if assets_ready(values)
        && !(managed
            && (wrong_encoder_for_cpu(&model, &spec, rebuild::supported())
                || worker_differs(&shipped, Path::new(&values.server))))
    {
        if managed {
            write_session(&model)?;
        }
        println!("Speech model already installed");
        return Ok(());
    }
    ensure!(
        managed,
        "The configured speech model or worker uses a custom path. Repair it or choose a managed model in Hype Flow settings."
    );
    let terminal = io::stdout().is_terminal();
    let clear = if terminal { "\x1b[K" } else { "" };
    install_variant(&values.model_variant, false, |message| {
        if !message.starts_with("Downloading… ") {
            println!("{clear}{message}");
        } else if terminal {
            print!("{clear}{message}\r");
            let _ = io::stdout().flush();
        }
    })?;
    Ok(())
}

fn setup_lock(root: &Path, name: &str) -> Result<File> {
    fs::create_dir_all(root)?;
    Ok(OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(false)
        .mode(0o600)
        .custom_flags(libc::O_NOFOLLOW)
        .open(root.join(name))?)
}

fn client() -> Result<Client> {
    Ok(Client::builder()
        .user_agent("hype-flow-setup/0.1")
        .timeout(Duration::from_secs(60))
        .build()?)
}

pub fn install_variant(
    variant: &str,
    again: bool,
    progress: impl Fn(&str),
) -> Result<(String, String)> {
    let specification = model_spec(variant)?;
    ensure!(
        cfg!(all(target_arch = "x86_64", target_os = "linux")),
        "The bundled speech runtime supports Linux x86_64"
    );
    let shipped_worker = env::current_exe()?.with_file_name("hype-flow-recognizer");
    ensure!(
        shipped_worker.is_file(),
        "Rust speech worker is missing. Build and install the complete Cargo workspace, then retry."
    );
    let root = data_dir();
    let lock = setup_lock(&root, "setup.lock")?;
    lock.try_lock().context("Speech setup is already running")?;
    let client = client()?;
    let report = |message: &str| {
        progress(message);
        Ok(())
    };
    install_from(
        &root,
        &specification,
        &shipped_worker,
        again,
        |url, path, expected| download(&client, url, path, expected, &report),
        &progress,
    )
}

fn install_from(
    root: &Path,
    specification: &ModelSpec,
    shipped_worker: &Path,
    again: bool,
    fetch: impl Fn(&str, &Path, &str) -> Result<()>,
    progress: &impl Fn(&str),
) -> Result<(String, String)> {
    remove_interrupted_setups(root, STAGE_PREFIX)?;
    let models = root.join("models");
    let downloads = root.join("downloads");
    let model_archive = downloads.join(format!("{}.tar.bz2", specification.name));
    let model_target = models.join(specification.name);
    let rebuilds = specification.name == MODEL_NAME && rebuild::supported();
    let stage = Builder::new().prefix(STAGE_PREFIX).tempdir_in(root)?;
    if rebuilds && !model_installed(&model_target, specification) {
        let _ = rebuild::renew_graph(&model_target, stage.path());
    }
    let reuse_model = !again && model_installed(&model_target, specification);
    let outdated = wrong_encoder_for_cpu(&model_target, specification, rebuild::supported());
    let upgrades = !again && rebuilds && outdated;
    let room = if reuse_model {
        0
    } else if upgrades {
        specification.installed_bytes()
    } else {
        fresh_install_room(
            specification,
            rebuild::supported(),
            downloaded(&model_archive),
        )
    };
    ensure_space(root, RUNTIME_ROOM + room)?;
    let archive = downloads.join(format!("sherpa-onnx-{RELEASE}.tar.bz2"));
    fetch(
        &format!(
            "https://github.com/k2-fsa/sherpa-onnx/releases/download/v{RELEASE}/{RUNTIME_NAME}.tar.bz2"
        ),
        &archive,
        BACKEND_SHA256,
    )?;
    let backend = root.join("backend");
    let model = stage.path().join("model");
    let rebuild_from = |source: &Path| {
        progress("Preparing the model for this computer");
        fs::create_dir_all(&model)?;
        rebuild::encoder(source, &model)
    };
    let upgraded = upgrades && rebuild_from(&model_target.join(rebuild::MODEL)).is_ok();
    if !reuse_model && !upgraded {
        fetch(
            &format!(
                "https://github.com/k2-fsa/sherpa-onnx/releases/download/asr-models/{}",
                specification.archive
            ),
            &model_archive,
            specification.sha256,
        )?;
    }
    fs::create_dir_all(&backend)?;
    fs::create_dir_all(&models)?;
    for (name, url, expected) in AUDIO_MODELS {
        fetch(url, &models.join(name), expected)?;
    }

    let punctuation = models.join(PUNCTUATION_NAME);
    let punctuation_archive = downloads.join(PUNCTUATION_ARCHIVE);
    let mut targets = Vec::new();
    if again || !punctuation_ready(&punctuation) {
        fetch(
            &format!(
                "https://github.com/k2-fsa/sherpa-onnx/releases/download/punctuation-models/{PUNCTUATION_ARCHIVE}"
            ),
            &punctuation_archive,
            PUNCTUATION_SHA256,
        )?;
        let staged = stage.path().join("punctuation");
        extract_model(
            &punctuation_archive,
            &staged,
            PUNCTUATION_FILES,
            PUNCTUATION_BYTES,
        )?;
        targets.push((staged, punctuation));
    }

    let runtime = stage.path().join("runtime");
    progress("Setting up…");
    extract_runtime(&archive, &runtime)?;
    stage_worker(&runtime, shipped_worker)?;
    if !reuse_model {
        if !upgraded {
            if exists(&model)? {
                fs::remove_dir_all(&model)?;
            }
            extract_model(
                &model_archive,
                &model,
                specification.files,
                specification.bytes,
            )?;
            if rebuilds {
                let published = stage.path().join("published.onnx");
                fs::rename(model.join(rebuild::MODEL), &published)?;
                rebuild_from(&published)?;
            }
        }
        if specification.boosting && !upgraded {
            let tokenizer = downloads.join("parakeet-unified-tokenizer.model");
            fetch(
                &format!(
                    "https://huggingface.co/eschmidbauer/parakeet-unified-en-0.6b-onnx/resolve/{TOKENIZER_REVISION}/onnx_int8/tokenizer.model"
                ),
                &tokenizer,
                TOKENIZER_SHA256,
            )?;
            let vocabulary =
                sentencepiece_vocabulary(&fs::read(tokenizer)?, &model.join("tokens.txt"))?;
            fs::write(model.join("bpe.vocab"), vocabulary)?;
        }
        if model_target.is_dir() {
            for entry in fs::read_dir(&model_target)? {
                let entry = entry?;
                let staged = model.join(entry.file_name());
                let replaced = [rebuild::WEIGHTS, SESSION_FILE].map(OsStr::new);
                if entry.path().is_file()
                    && !replaced.contains(&entry.file_name().as_os_str())
                    && !exists(&staged)?
                {
                    fs::copy(entry.path(), staged)?;
                }
            }
        }
    }
    write_session(if reuse_model { &model_target } else { &model })?;

    let runtime_target = backend.join("parakeet");
    let server_target = runtime_target.join("recognizer");
    let model_path = model_target
        .to_str()
        .context("Model path is not UTF-8")?
        .to_owned();
    let server_path = server_target
        .to_str()
        .context("Speech runtime path is not UTF-8")?
        .to_owned();
    targets.push((runtime, runtime_target));
    if !reuse_model {
        targets.push((model, model_target));
    }
    let staged = File::open(stage.path())?;
    // Flush staged files first so a power loss cannot leave empty files active.
    if unsafe { libc::syncfs(staged.as_raw_fd()) } != 0 {
        return Err(io::Error::last_os_error()).context("Could not flush staged speech files");
    }
    File::create_new(stage.path().join(ACTIVATING))?;
    activate(stage, &targets)?;
    let _ = remove_interrupted_setups(root, PUBLIC_STAGE_PREFIX);
    let previous = models.join(format!("{}.previous", specification.name));
    if (again || outdated || previous.join(rebuild::WEIGHTS).is_file()) && !previous.is_symlink() {
        for name in [rebuild::MODEL, rebuild::WEIGHTS] {
            let _ = fs::remove_file(previous.join(name));
        }
    }
    let _ = fs::remove_file(&model_archive);
    let _ = fs::remove_file(&punctuation_archive);
    progress("Speech model ready");
    Ok((model_path, server_path))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{
        io::{BufRead, BufReader},
        net::TcpListener,
        os::unix::fs::{MetadataExt, PermissionsExt},
        thread,
    };

    #[test]
    fn low_memory_catalog_and_greedy_readiness_do_not_require_fake_bpe() {
        let low = model_spec("low-memory").unwrap();
        assert_eq!(low.feature_dim, 80);
        assert!(!low.boosting);
        assert!(low.bytes < model_spec("unified").unwrap().bytes / 4);
        assert_eq!(
            low.sha256,
            "f628312e9fdf8686374cb01a69425c41732529d540860311f16f37cbc32cfe9b"
        );
        assert!(model_spec("unrecognized").is_err());
        let root = tempfile::tempdir().unwrap();
        let model = root.path().join(low.name);
        fs::create_dir(&model).unwrap();
        for name in MODEL_FILES {
            fs::write(model.join(name), b"fixture").unwrap();
        }
        for (name, _, _) in AUDIO_MODELS {
            fs::write(root.path().join(name), b"fixture").unwrap();
        }
        let server = root.path().join("recognizer");
        fs::write(&server, b"fixture").unwrap();
        fs::write(server.with_file_name("recognizer.version"), NATIVE_VERSION).unwrap();
        let mut values = Config {
            model: model.to_string_lossy().into_owned(),
            server: server.to_string_lossy().into_owned(),
            feature_dim: 80,
            ..Config::default()
        };
        assert!(assets_ready(&values));
        fs::write(server.with_file_name("recognizer.version"), "8\n").unwrap();
        assert!(!assets_ready(&values));
        fs::write(server.with_file_name("recognizer.version"), NATIVE_VERSION).unwrap();
        fs::write(model.join(MODEL_FILES[0]), b"").unwrap();
        assert!(!assets_ready(&values));
        fs::write(model.join(MODEL_FILES[0]), b"fixture").unwrap();
        values.vocabulary_boosting = true;
        assert!(!assets_ready(&values));
        fs::write(model.join("bpe.vocab"), b"fixture").unwrap();
        assert!(assets_ready(&values));

        let model = root.path().join(CTC_NAME);
        fs::create_dir(&model).unwrap();
        for name in CTC_FILES {
            fs::write(model.join(name), b"fixture").unwrap();
        }
        values.model = model.to_string_lossy().into_owned();
        values.vocabulary_boosting = false;
        fs::write(server.with_file_name("recognizer.version"), "7\n").unwrap();
        assert!(!assets_ready(&values));
        fs::write(server.with_file_name("recognizer.version"), NATIVE_VERSION).unwrap();
        assert!(assets_ready(&values));
    }

    #[test]
    fn each_model_archive_obeys_its_own_exact_size_limit() {
        let root = tempfile::tempdir().unwrap();
        let archive = root.path().join("fixture.tar.bz2");
        let compressed = bzip2::write::BzEncoder::new(
            File::create(&archive).unwrap(),
            bzip2::Compression::default(),
        );
        let mut builder = tar::Builder::new(compressed);
        for name in MODEL_FILES {
            let mut header = tar::Header::new_gnu();
            header.set_size(1);
            header.set_mode(0o600);
            header.set_cksum();
            builder
                .append_data(&mut header, format!("export/{name}"), &b"x"[..])
                .unwrap();
        }
        builder.into_inner().unwrap().finish().unwrap();
        let valid = root.path().join("valid");
        extract_model(&archive, &valid, MODEL_FILES, 4).unwrap();
        assert!(!valid.join("bpe.vocab").exists());
        let mut installed = ModelSpec {
            bytes: 4,
            ..model_spec("low-memory").unwrap()
        };
        assert!(model_installed(&valid, &installed));
        installed.boosting = true;
        assert!(!model_installed(&valid, &installed));
        fs::write(valid.join("bpe.vocab"), b"").unwrap();
        assert!(!model_installed(&valid, &installed));
        fs::write(valid.join("bpe.vocab"), b"fixture").unwrap();
        assert!(model_installed(&valid, &installed));
        installed.boosting = false;
        fs::write(valid.join("tokens.txt"), b"").unwrap();
        assert!(!model_installed(&valid, &installed));
        assert!(extract_model(&archive, &root.path().join("too-small"), MODEL_FILES, 3).is_err());
        assert!(extract_model(&archive, &root.path().join("too-large"), MODEL_FILES, 5).is_err());
    }

    #[test]
    fn runtime_archive_rejects_parent_directory_entries() {
        let root = tempfile::tempdir().unwrap();
        let archive = root.path().join("runtime.tar.bz2");
        let compressed = bzip2::write::BzEncoder::new(
            File::create(&archive).unwrap(),
            bzip2::Compression::default(),
        );
        let mut builder = tar::Builder::new(compressed);
        let mut header = tar::Header::new_gnu();
        let name = format!("{RUNTIME_NAME}/lib/../../escaped");
        header.as_old_mut().name[..name.len()].copy_from_slice(name.as_bytes());
        header.set_size(1);
        header.set_mode(0o600);
        header.set_cksum();
        builder.append(&header, &b"x"[..]).unwrap();
        builder.into_inner().unwrap().finish().unwrap();
        let runtime = root.path().join("stage/runtime");
        let error = extract_runtime(&archive, &runtime).unwrap_err();
        assert!(error.to_string().contains("Unsafe"), "{error:#}");
        assert!(!root.path().join("stage/escaped").exists());
        assert!(!root.path().join("escaped").exists());
    }

    fn build_probe_worker(source: &Path) {
        let stub = source.with_file_name("worker_probe.rs");
        fs::write(&stub, "fn main() { std::process::exit(64); }").unwrap();
        assert!(
            Command::new(option_env!("RUSTC").unwrap_or("rustc"))
                .arg(&stub)
                .arg("-o")
                .arg(source)
                .status()
                .unwrap()
                .success()
        );
    }

    fn write_archive(path: &Path, names: &[String]) {
        let compressed = bzip2::write::BzEncoder::new(
            File::create(path).unwrap(),
            bzip2::Compression::default(),
        );
        let mut builder = tar::Builder::new(compressed);
        for name in names {
            let mut header = tar::Header::new_gnu();
            header.set_size(1);
            header.set_mode(0o600);
            header.set_cksum();
            builder.append_data(&mut header, name, &b"x"[..]).unwrap();
        }
        builder.into_inner().unwrap().finish().unwrap();
    }

    fn write_punctuation_archive(downloads: &Path) {
        let compressed = bzip2::write::BzEncoder::new(
            File::create(downloads.join(PUNCTUATION_ARCHIVE)).unwrap(),
            bzip2::Compression::fast(),
        );
        let mut builder = tar::Builder::new(compressed);
        for (name, size) in PUNCTUATION_FILES.iter().zip([PUNCTUATION_BYTES - 1, 1]) {
            let mut header = tar::Header::new_gnu();
            header.set_size(size);
            header.set_mode(0o600);
            header.set_cksum();
            let content = io::repeat(1).take(size);
            builder
                .append_data(&mut header, format!("export/{name}"), content)
                .unwrap();
        }
        builder.into_inner().unwrap().finish().unwrap();
    }

    #[test]
    fn model_reinstall_keeps_files_the_user_added() {
        let root = tempfile::tempdir().unwrap();
        let downloads = root.path().join("downloads");
        fs::create_dir(&downloads).unwrap();
        write_punctuation_archive(&downloads);
        write_archive(
            &downloads.join(format!("sherpa-onnx-{RELEASE}.tar.bz2")),
            &[format!("{RUNTIME_NAME}/lib/libonnxruntime.so")],
        );
        let specification = ModelSpec {
            bytes: 4,
            ..model_spec("low-memory").unwrap()
        };
        write_archive(
            &downloads.join(format!("{}.tar.bz2", specification.name)),
            &specification
                .files
                .iter()
                .map(|name| format!("model/{name}"))
                .collect::<Vec<_>>(),
        );
        let model = root.path().join("models").join(specification.name);
        fs::create_dir_all(&model).unwrap();
        fs::write(model.join(specification.files[0]), b"").unwrap();
        fs::write(model.join("session.cfg"), b"EnableCpuMemArena=0\n").unwrap();
        let worker = root.path().join("shipped-worker");
        build_probe_worker(&worker);
        install_from(
            root.path(),
            &specification,
            &worker,
            false,
            |_, _, _| Ok(()),
            &|_| {},
        )
        .unwrap();
        assert!(model_installed(&model, &specification));
        assert!(punctuation_ready(&punctuation_dir(&model)));
        assert!(!downloads.join(PUNCTUATION_ARCHIVE).exists());
        assert_eq!(
            fs::read(model.join("session.cfg")).unwrap(),
            b"EnableCpuMemArena=0\n"
        );
    }

    #[test]
    fn setup_replaces_only_a_different_worker() {
        let root = tempfile::tempdir().unwrap();
        let (shipped, installed) = (root.path().join("new"), root.path().join("old"));
        assert!(!worker_differs(&shipped, &installed));
        fs::write(&installed, b"a").unwrap();
        assert!(!worker_differs(&shipped, &installed));
        fs::write(&shipped, b"b").unwrap();
        assert!(worker_differs(&shipped, &installed));
        fs::write(&shipped, b"a").unwrap();
        assert!(!worker_differs(&shipped, &installed));
    }

    #[test]
    fn encoder_form_must_match_the_cpu() {
        let root = tempfile::tempdir().unwrap();
        let specification = model_spec("unified").unwrap();
        let sized = |name: &str, bytes| {
            File::create(root.path().join(name))
                .unwrap()
                .set_len(bytes)
                .unwrap();
        };
        let rest = MODEL_BYTES - PUBLISHED_ENCODER_BYTES;
        for (name, bytes) in [
            ("decoder.int8.onnx", rest - 2),
            ("joiner.int8.onnx", 1),
            ("tokens.txt", 1),
            ("bpe.vocab", 1),
        ] {
            sized(name, bytes);
        }
        let wrong = |vnni| wrong_encoder_for_cpu(root.path(), &specification, vnni);
        sized(rebuild::MODEL, PUBLISHED_ENCODER_BYTES);
        assert!(wrong(true) && !wrong(false));
        sized(rebuild::MODEL, rebuild::SIGNED_BYTES);
        assert!(wrong(true) && wrong(false));
        sized(rebuild::MODEL, 9);
        assert!(!wrong(true) && !wrong(false));
        sized(rebuild::MODEL, rebuild::MODEL_BYTES);
        assert!(!wrong(true) && !wrong(false));
        assert!(!model_installed(root.path(), &specification));
        sized(rebuild::WEIGHTS, rebuild::WEIGHTS_BYTES);
        assert!(!wrong(true) && wrong(false));
        assert_eq!(model_files(root.path()), QUANTIZED_FILES);
        assert_eq!(
            model_installed(root.path(), &specification),
            rebuild::supported()
        );
    }

    #[test]
    fn setup_settings_apply_only_to_the_default_provider() {
        let root = tempfile::tempdir().unwrap();
        let mut values = Config {
            model: root.path().to_string_lossy().into_owned(),
            ..Config::default()
        };
        assert_eq!(provider(&values), "cpu");
        let session = root.path().join(SESSION_FILE);
        fs::write(&session, SESSION).unwrap();
        assert_eq!(provider(&values), format!("cpu:{}", session.display()));
        values.provider = "cpu:/own.cfg".into();
        assert_eq!(provider(&values), "cpu:/own.cfg");
        values.provider = "cpu".into();
        fs::remove_file(&session).unwrap();
        std::os::unix::fs::symlink("/dev/null", &session).unwrap();
        assert_eq!(provider(&values), "cpu");
    }

    #[test]
    fn a_full_disk_is_reported_before_any_work() {
        let root = tempfile::tempdir().unwrap();
        let specification = ModelSpec {
            bytes: 1 << 60,
            ..model_spec("low-memory").unwrap()
        };
        let error = install_from(
            root.path(),
            &specification,
            Path::new("unused"),
            false,
            |_, _, _| bail!("Download started"),
            &|_| {},
        )
        .unwrap_err();
        assert!(error.to_string().contains("free disk space"), "{error:#}");
    }

    #[test]
    fn grammar_waits_for_the_speech_model() {
        let root = tempfile::tempdir().unwrap();
        let values = Config {
            model: root.path().join("model").to_string_lossy().into_owned(),
            ..Config::default()
        };
        assert!(!install_grammar(&values, |message| panic!("{message}")).unwrap());
    }

    #[test]
    fn a_failed_download_is_tried_again_a_limited_number_of_times() {
        let waits = [Duration::ZERO; 3];
        for (working, attempts) in [(1, 1), (3, 3), (9, 4)] {
            let mut tried = 0;
            let result = retry(&waits, || {
                tried += 1;
                ensure!(tried == working, "offline");
                Ok(())
            });
            assert_eq!((result.is_ok(), tried), (working < 9, attempts));
        }
    }

    #[test]
    fn disk_check_counts_only_what_a_fresh_install_writes() {
        let root = tempfile::tempdir().unwrap();
        let asset = root.path().join("model.onnx");
        assert_eq!(downloaded(&asset), 0);
        fs::write(root.path().join("model.onnx.part"), "part").unwrap();
        assert_eq!(downloaded(&asset), 4);
        fs::write(&asset, "whole").unwrap();
        assert_eq!(downloaded(&asset), 9);
        let unified = model_spec("unified").unwrap();
        let megabytes =
            |vnni, cached| (RUNTIME_ROOM + fresh_install_room(&unified, vnni, cached)) / 1_000_000;
        assert_eq!(megabytes(true, 0), 2_006);
        assert_eq!(megabytes(true, 501_000_000), 1_505);
        assert_eq!(megabytes(false, 0), 1_343);
        assert_eq!(megabytes(false, 600_000_000), 813);
    }

    #[test]
    fn setup_repairs_the_settings_file_and_clears_interrupted_runs() {
        let root = tempfile::tempdir().unwrap();
        let downloads = root.path().join("downloads");
        fs::create_dir(&downloads).unwrap();
        write_punctuation_archive(&downloads);
        write_archive(
            &downloads.join(format!("sherpa-onnx-{RELEASE}.tar.bz2")),
            &[format!("{RUNTIME_NAME}/lib/libonnxruntime.so")],
        );
        let specification = model_spec("unified").unwrap();
        let model = root.path().join("models").join(specification.name);
        fs::create_dir_all(&model).unwrap();
        let encoder = if rebuild::supported() {
            File::create(model.join(rebuild::WEIGHTS))
                .unwrap()
                .set_len(rebuild::WEIGHTS_BYTES)
                .unwrap();
            rebuild::MODEL_BYTES
        } else {
            PUBLISHED_ENCODER_BYTES
        };
        for (name, bytes) in [
            (rebuild::MODEL, encoder),
            (
                "decoder.int8.onnx",
                MODEL_BYTES - PUBLISHED_ENCODER_BYTES - 2,
            ),
            ("joiner.int8.onnx", 1),
            ("tokens.txt", 1),
            ("bpe.vocab", 1),
        ] {
            let file = File::create(model.join(name)).unwrap();
            file.set_len(bytes).unwrap();
        }
        assert!(model_installed(&model, &specification));
        let own = root.path().join("own.cfg");
        fs::write(&own, "own").unwrap();
        let session = model.join(SESSION_FILE);
        std::os::unix::fs::symlink(&own, &session).unwrap();
        let interrupted = root.path().join(".setup-interrupted");
        let saved = root.path().join(".setup-saved");
        fs::create_dir_all(interrupted.join("model")).unwrap();
        fs::create_dir(&saved).unwrap();
        fs::write(saved.join(ACTIVATING), "").unwrap();
        let public = root.path().join(".parakeet-interrupted");
        fs::create_dir(&public).unwrap();
        let previous = model.with_file_name(format!("{}.previous", specification.name));
        fs::create_dir(&previous).unwrap();
        for name in [rebuild::MODEL, rebuild::WEIGHTS, "tokens.txt"] {
            fs::write(previous.join(name), "old").unwrap();
        }
        let worker = root.path().join("shipped-worker");
        build_probe_worker(&worker);
        install_from(
            root.path(),
            &specification,
            &worker,
            false,
            |_, _, _| Ok(()),
            &|_| {},
        )
        .unwrap();
        assert_eq!(fs::read_to_string(&own).unwrap(), "own");
        assert!(!session.is_symlink());
        assert_eq!(fs::read_to_string(&session).unwrap(), SESSION);
        assert!(!interrupted.exists() && saved.exists() && !public.exists());
        assert!(!previous.join(rebuild::MODEL).exists());
        assert!(!previous.join(rebuild::WEIGHTS).exists());
        assert!(previous.join("tokens.txt").exists());
        let stages = fs::read_dir(root.path())
            .unwrap()
            .flatten()
            .filter(|entry| {
                entry
                    .file_name()
                    .to_string_lossy()
                    .starts_with(STAGE_PREFIX)
            });
        assert_eq!(stages.count(), 1);
    }

    #[test]
    fn stale_runtime_reinstall_keeps_the_installed_model() {
        let root = tempfile::tempdir().unwrap();
        let downloads = root.path().join("downloads");
        fs::create_dir(&downloads).unwrap();
        write_archive(
            &downloads.join(format!("sherpa-onnx-{RELEASE}.tar.bz2")),
            &[
                "lib/libonnxruntime.so",
                "lib/libsherpa-onnx-cxx-api.so",
                "include/sherpa-onnx/c-api/c-api.h",
            ]
            .map(|name| format!("{RUNTIME_NAME}/{name}")),
        );
        let specification = ModelSpec {
            bytes: 4,
            ..model_spec("low-memory").unwrap()
        };
        let model = root.path().join("models").join(specification.name);
        fs::create_dir_all(&model).unwrap();
        for name in specification.files {
            fs::write(model.join(name), b"x").unwrap();
        }
        let punctuation = punctuation_dir(&model);
        fs::create_dir(&punctuation).unwrap();
        for name in PUNCTUATION_FILES {
            fs::write(punctuation.join(name), b"x").unwrap();
        }
        let model_archive = downloads.join(format!("{}.tar.bz2", specification.name));
        fs::write(&model_archive, b"cached").unwrap();
        let runtime = root.path().join("backend/parakeet");
        fs::create_dir_all(&runtime).unwrap();
        fs::write(runtime.join("recognizer.version"), "6\n").unwrap();
        let worker = root.path().join("shipped-worker");
        build_probe_worker(&worker);
        let inode = fs::metadata(&model).unwrap().ino();
        let (model_path, server_path) = install_from(
            root.path(),
            &specification,
            &worker,
            false,
            |url, _, _| {
                ensure!(
                    !url.ends_with(specification.archive) && !url.ends_with(PUNCTUATION_ARCHIVE),
                    "Model archive fetched again"
                );
                Ok(())
            },
            &|_| {},
        )
        .unwrap();
        assert_eq!(model_path, model.to_str().unwrap());
        assert_eq!(server_path, runtime.join("recognizer").to_str().unwrap());
        assert_eq!(fs::metadata(&model).unwrap().ino(), inode);
        assert!(
            !root
                .path()
                .join(format!("models/{}.previous", specification.name))
                .exists()
        );
        assert_eq!(
            fs::read_to_string(
                root.path()
                    .join("backend/parakeet.previous/recognizer.version")
            )
            .unwrap(),
            "6\n"
        );
        assert_eq!(
            fs::read_to_string(runtime.join("recognizer.version")).unwrap(),
            format!("{NATIVE_VERSION}\n")
        );
        assert!(runtime.join("lib/libonnxruntime.so").is_file());
        assert_eq!(fs::read_dir(runtime.join("lib")).unwrap().count(), 1);
        assert!(!runtime.join("include").exists());
        assert!(!model_archive.exists());
    }

    #[test]
    fn a_repair_replaces_damaged_files_of_the_right_size() {
        let root = tempfile::tempdir().unwrap();
        let downloads = root.path().join("downloads");
        fs::create_dir(&downloads).unwrap();
        write_archive(
            &downloads.join(format!("sherpa-onnx-{RELEASE}.tar.bz2")),
            &[format!("{RUNTIME_NAME}/lib/libonnxruntime.so")],
        );
        let specification = ModelSpec {
            bytes: 4,
            ..model_spec("low-memory").unwrap()
        };
        let model = root.path().join("models").join(specification.name);
        let punctuation = punctuation_dir(&model);
        let damaged = [
            (&model, specification.files),
            (&punctuation, PUNCTUATION_FILES),
        ];
        for (folder, names) in damaged {
            fs::create_dir_all(folder).unwrap();
            for name in names {
                fs::write(folder.join(name), b"?").unwrap();
            }
        }
        let worker = root.path().join("shipped-worker");
        build_probe_worker(&worker);
        let install = |again| {
            write_punctuation_archive(&downloads);
            let names = specification.files.iter();
            write_archive(
                &downloads.join(format!("{}.tar.bz2", specification.name)),
                &names
                    .map(|name| format!("model/{name}"))
                    .collect::<Vec<_>>(),
            );
            let fetch = |_: &str, _: &Path, _: &str| Ok(());
            install_from(root.path(), &specification, &worker, again, fetch, &|_| {}).unwrap();
            damaged.map(|(folder, names)| {
                let mut files = names
                    .iter()
                    .map(|name| fs::read(folder.join(name)).unwrap());
                files.any(|content| content == b"?")
            })
        };
        assert_eq!(install(false), [true, true]);
        assert_eq!(install(true), [false, false]);
        let previous = model.with_file_name(format!("{}.previous", specification.name));
        assert!(!previous.join(rebuild::MODEL).exists());
    }

    #[test]
    fn failed_upgrade_keeps_the_working_model() {
        let root = tempfile::tempdir().unwrap();
        let downloads = root.path().join("downloads");
        fs::create_dir(&downloads).unwrap();
        write_punctuation_archive(&downloads);
        write_archive(
            &downloads.join(format!("sherpa-onnx-{RELEASE}.tar.bz2")),
            &[format!("{RUNTIME_NAME}/lib/libonnxruntime.so")],
        );
        let specification = model_spec("unified").unwrap();
        let model = root.path().join("models").join(specification.name);
        fs::create_dir_all(&model).unwrap();
        for (name, bytes) in [
            (rebuild::MODEL, PUBLISHED_ENCODER_BYTES),
            (
                "decoder.int8.onnx",
                MODEL_BYTES - PUBLISHED_ENCODER_BYTES - 2,
            ),
            ("joiner.int8.onnx", 1),
            ("tokens.txt", 1),
            ("bpe.vocab", 1),
        ] {
            let file = File::create(model.join(name)).unwrap();
            file.set_len(bytes).unwrap();
        }
        let encoder = model.join(rebuild::MODEL);
        fs::set_permissions(encoder, fs::Permissions::from_mode(0o000)).unwrap();
        let worker = root.path().join("shipped-worker");
        build_probe_worker(&worker);
        let result = install_from(
            root.path(),
            &specification,
            &worker,
            false,
            |url, _, _| {
                ensure!(!url.ends_with(specification.archive), "offline");
                Ok(())
            },
            &|_| {},
        );
        assert_eq!(result.is_err(), rebuild::supported());
        assert!(model_has_bytes(&model, &specification, MODEL_BYTES));
    }

    #[test]
    #[ignore = "needs an installed INT8 Unified model folder in HYPE_FLOW_INT8_MODEL"]
    fn upgrades_an_installed_model_without_a_download() {
        let root = tempfile::tempdir_in(".").unwrap();
        let downloads = root.path().join("downloads");
        fs::create_dir(&downloads).unwrap();
        write_punctuation_archive(&downloads);
        write_archive(
            &downloads.join(format!("sherpa-onnx-{RELEASE}.tar.bz2")),
            &[format!("{RUNTIME_NAME}/lib/libonnxruntime.so")],
        );
        let specification = model_spec("unified").unwrap();
        let model = root.path().join("models").join(specification.name);
        fs::create_dir_all(&model).unwrap();
        let source = env::var_os("HYPE_FLOW_INT8_MODEL").unwrap();
        for entry in fs::read_dir(source).unwrap() {
            let entry = entry.unwrap();
            fs::copy(entry.path(), model.join(entry.file_name())).unwrap();
        }
        let worker = root.path().join("shipped-worker");
        build_probe_worker(&worker);
        assert!(!model_installed(&model, &specification));
        install_from(
            root.path(),
            &specification,
            &worker,
            false,
            |url, _, _| {
                ensure!(!url.ends_with(specification.archive), "Download");
                Ok(())
            },
            &|_| {},
        )
        .unwrap();
        assert!(model_installed(&model, &specification));
        assert_eq!(
            fs::read_to_string(model.join(SESSION_FILE)).unwrap(),
            SESSION
        );
        let previous = model.with_file_name(format!("{}.previous", specification.name));
        assert!(!previous.join(rebuild::MODEL).exists());
    }

    #[test]
    fn stages_shipped_worker_without_a_compiler_and_rejects_bad_sources() {
        let root = tempfile::tempdir().unwrap();
        let runtime = root.path().join("runtime");
        fs::create_dir(&runtime).unwrap();
        fs::write(runtime.join("recognizer"), b"previous worker").unwrap();
        assert!(stage_worker(&runtime, &root.path().join("missing")).is_err());
        let source = root.path().join("shipped-worker");
        fs::write(&source, b"not an ELF worker").unwrap();
        assert!(stage_worker(&runtime, &source).is_err());
        assert_eq!(
            fs::read(runtime.join("recognizer")).unwrap(),
            b"previous worker"
        );
        fs::write(&source, b"\x7fELFtest worker bytes").unwrap();
        assert!(stage_worker(&runtime, &source).is_err());
        assert_eq!(
            fs::read(runtime.join("recognizer")).unwrap(),
            b"previous worker"
        );
        build_probe_worker(&source);
        stage_worker(&runtime, &source).unwrap();
        assert_eq!(
            fs::read(runtime.join("recognizer")).unwrap(),
            fs::read(&source).unwrap()
        );
        assert_eq!(
            fs::metadata(runtime.join("recognizer"))
                .unwrap()
                .permissions()
                .mode()
                & 0o777,
            0o700
        );
        assert_eq!(
            fs::read_to_string(runtime.join("recognizer.version")).unwrap(),
            format!("{NATIVE_VERSION}\n")
        );
    }

    #[test]
    fn second_failed_activation_restores_both_active_and_older_paths() {
        let root = tempfile::tempdir().unwrap();
        let stage = tempfile::tempdir_in(root.path()).unwrap();
        let runtime = root.path().join("parakeet");
        let model = root.path().join("model");
        let rollback = root.path().join("parakeet.previous");
        let prepared = stage.path().join("runtime");
        let missing = stage.path().join("missing-model");
        for (path, content) in [
            (&runtime, "active"),
            (&model, "model"),
            (&rollback, "old"),
            (&prepared, "new"),
        ] {
            fs::create_dir(path).unwrap();
            fs::write(path.join("marker"), content).unwrap();
        }
        assert!(
            activate(
                stage,
                &[(prepared, runtime.clone()), (missing, model.clone())]
            )
            .is_err()
        );
        assert_eq!(
            fs::read_to_string(runtime.join("marker")).unwrap(),
            "active"
        );
        assert_eq!(fs::read_to_string(model.join("marker")).unwrap(), "model");
        assert_eq!(fs::read_to_string(rollback.join("marker")).unwrap(), "old");
    }

    #[test]
    fn resumes_partial_download_and_verifies_complete_checksum() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("asset");
        fs::write(root.path().join("asset.part"), b"hello ").unwrap();
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let source = thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            stream
                .set_read_timeout(Some(Duration::from_secs(5)))
                .unwrap();
            let mut reader = BufReader::new(&stream);
            let mut range_correct = false;
            loop {
                let mut line = String::new();
                if reader.read_line(&mut line).unwrap() == 0 || line == "\r\n" {
                    break;
                }
                range_correct |= line.eq_ignore_ascii_case("range: bytes=6-\r\n");
            }
            assert!(range_correct);
            write!(stream, "HTTP/1.1 206 Partial Content\r\nContent-Length: 5\r\nContent-Range: bytes 6-10/11\r\nConnection: close\r\n\r\nworld").unwrap();
        });
        let reports = std::cell::RefCell::new(Vec::new());
        download(
            &Client::builder()
                .no_proxy()
                .timeout(Duration::from_secs(5))
                .build()
                .unwrap(),
            &url,
            &path,
            "b94d27b9934d3e08a52e52d7da7dabfac484efe37a5380ee9088f7ace2efcde9",
            &|report| {
                reports.borrow_mut().push(report.to_owned());
                Ok(())
            },
        )
        .unwrap();
        source.join().unwrap();
        assert_eq!(
            reports.into_inner(),
            ["Downloading…", "Downloading… 54%", "Download checked"]
        );
        assert_eq!(fs::read(path).unwrap(), b"hello world");
        assert!(!root.path().join("asset.part").exists());
    }

    #[test]
    fn a_download_stops_when_it_is_no_longer_wanted() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("asset");
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let source = thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let mut reader = BufReader::new(&stream);
            let mut line = String::new();
            while reader.read_line(&mut line).unwrap() > 2 {
                line.clear();
            }
            write!(stream, "HTTP/1.1 200 OK\r\nContent-Length: 9\r\n\r\nhello").unwrap();
            thread::sleep(Duration::from_millis(1200));
            let _ = write!(stream, " you");
            let _ = stream.read(&mut [0]);
        });
        let calls = std::cell::Cell::new(0);
        let error = download(
            &Client::builder().no_proxy().build().unwrap(),
            &url,
            &path,
            "unused",
            &|_| {
                calls.set(calls.get() + 1);
                ensure!(calls.get() < 3, "Not wanted");
                Ok(())
            },
        )
        .unwrap_err();
        source.join().unwrap();
        assert_eq!(error.to_string(), "Not wanted");
        assert!(!path.exists() && partial(&path).exists());
    }
}
