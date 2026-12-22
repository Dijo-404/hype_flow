use crate::{
    config::{Config, data_dir},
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
    io::{self, Read, Write},
    os::unix::{ffi::OsStrExt, fs::OpenOptionsExt, io::AsRawFd},
    path::{Component, Path, PathBuf},
    process::Command,
    time::{Duration, Instant},
};
use tar::Archive;
use tempfile::{Builder, NamedTempFile, TempDir};

const RELEASE: &str = "1.13.8";
const RUNTIME_NAME: &str = "sherpa-onnx-v1.13.8-linux-x64-shared-no-tts";
const BACKEND_SHA256: &str = "d0f96c8b65c6cd0974fada22737e337de81bc8cd2abbec2e39caf358b1eec5fc";
const MODEL_SHA256: &str = "99f63605b3a85a54c250c0869670a687b7d6598a47bf2421515e1f839a76e150";
const MODEL_NAME: &str = "parakeet-unified-en-int8";
pub const MODEL_FILES: &[&str] = &[
    "encoder.int8.onnx",
    "decoder.int8.onnx",
    "joiner.int8.onnx",
    "tokens.txt",
];
pub const MODEL_BYTES: u64 = 663_043_117;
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
    pub(crate) label: &'static str,
    archive: &'static str,
    sha256: &'static str,
}

pub fn model_spec(variant: &str) -> Result<ModelSpec> {
    Ok(match variant {
        "unified" => ModelSpec {
            name: MODEL_NAME,
            bytes: MODEL_BYTES,
            feature_dim: 128,
            boosting: true,
            files: MODEL_FILES,
            label: "Parakeet Unified English INT8",
            archive: "sherpa-onnx-nemo-parakeet-unified-en-0.6b-int8-non-streaming.tar.bz2",
            sha256: MODEL_SHA256,
        },
        "low-memory" => ModelSpec {
            name: LOW_MEMORY_NAME,
            bytes: LOW_MEMORY_BYTES,
            feature_dim: 80,
            boosting: false,
            files: MODEL_FILES,
            label: "Parakeet 110M TDT English INT8",
            archive: "sherpa-onnx-nemo-parakeet_tdt_transducer_110m-en-36000-int8.tar.bz2",
            sha256: LOW_MEMORY_SHA256,
        },
        "parakeet-ctc" => ModelSpec {
            name: CTC_NAME,
            bytes: 131_662_124,
            feature_dim: 80,
            boosting: false,
            files: CTC_FILES,
            label: "Parakeet 110M CTC English INT8",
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
    } else {
        MODEL_FILES
    }
}

pub const NATIVE_VERSION: &str = "9";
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

// An interrupted extraction can leave zero-length files that setup must repair.
fn non_empty(path: &Path) -> bool {
    fs::metadata(path).is_ok_and(|metadata| metadata.is_file() && metadata.len() > 0)
}

fn checksum(path: &Path) -> Result<String> {
    let mut digest = Sha256::new();
    io::copy(&mut File::open(path)?, &mut digest)?;
    Ok(format!("{:x}", digest.finalize()))
}

fn download(
    client: &Client,
    url: &str,
    path: &Path,
    expected: &str,
    progress: &impl Fn(&str),
) -> Result<()> {
    let name = path
        .file_name()
        .context("Missing asset filename")?
        .to_string_lossy();
    let verified = format!("Verified {name}");
    if path.is_file() && checksum(path)? == expected {
        progress(&verified);
        return Ok(());
    }
    fs::create_dir_all(path.parent().context("Missing asset directory")?)?;
    let mut suffix = path.as_os_str().to_os_string();
    suffix.push(".part");
    let partial = PathBuf::from(suffix);
    let mut offset = match fs::symlink_metadata(&partial) {
        Ok(info) => {
            ensure!(info.is_file(), "Invalid partial download for {name}");
            info.len()
        }
        Err(error) if error.kind() == io::ErrorKind::NotFound => 0,
        Err(error) => return Err(error.into()),
    };
    progress(&format!(
        "Downloading {name} (resuming at {} MiB)",
        offset / 1_048_576
    ));

    let mut response = loop {
        let mut request = client.get(url);
        if offset != 0 {
            request = request.header(header::RANGE, format!("bytes={offset}-"));
        }
        let response = request.send()?;
        if offset != 0 && response.status() == StatusCode::RANGE_NOT_SATISFIABLE {
            if checksum(&partial)? == expected {
                fs::rename(&partial, path)?;
                progress(&verified);
                return Ok(());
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
        if last_update.elapsed() >= Duration::from_secs(5) {
            progress(&format!("Downloaded {} MiB", downloaded / 1_048_576));
            last_update = Instant::now();
        }
    }
    drop(output);
    if checksum(&partial)? != expected {
        fs::remove_file(partial)?;
        bail!("SHA-256 mismatch for {name}; rejected download");
    }
    fs::rename(partial, path)?;
    progress(&verified);
    Ok(())
}

fn extract_runtime(archive: &Path, runtime: &Path) -> Result<()> {
    let mut bundle = Archive::new(BzDecoder::new(File::open(archive)?));
    for entry in bundle.entries()? {
        let mut entry = entry?;
        let source = entry.path()?.into_owned();
        let Ok(path) = source.strip_prefix(RUNTIME_NAME) else {
            continue;
        };
        if !(path.starts_with("lib") || path == Path::new("include/sherpa-onnx/c-api/c-api.h"))
            || entry.header().entry_type().is_dir()
        {
            continue;
        }
        ensure!(
            entry.header().entry_type().is_file()
                && path
                    .components()
                    .all(|component| matches!(component, Component::Normal(_))),
            "Unsafe speech runtime archive entry"
        );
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

// Extraction wrote these exact sizes from a verified archive, so matching sizes avoid rehashing it.
fn model_installed(model: &Path, specification: &ModelSpec) -> bool {
    let extra = if rebuilds_encoder(specification) {
        rebuild::EXTRA_BYTES
    } else {
        0
    };
    model_has_bytes(model, specification, specification.bytes + extra)
}

/// An older worker still runs, so only setup replaces it.
fn worker_differs(shipped: &Path, installed: &Path) -> bool {
    matches!((fs::read(shipped), fs::read(installed)), (Ok(shipped), Ok(installed)) if shipped != installed)
}

/// The published encoder is slower with VNNI, and the rebuilt one is less accurate without it.
fn wrong_encoder_for_cpu(model: &Path, specification: &ModelSpec, vnni: bool) -> bool {
    let extra = if vnni { 0 } else { rebuild::EXTRA_BYTES };
    specification.name == MODEL_NAME
        && model_has_bytes(model, specification, specification.bytes + extra)
}

fn rebuilds_encoder(specification: &ModelSpec) -> bool {
    specification.name == MODEL_NAME && rebuild::supported()
}

fn model_has_bytes(model: &Path, specification: &ModelSpec, bytes: u64) -> bool {
    specification
        .files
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
        // Keep the active pathname available throughout replacement.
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

pub fn ensure_installed(values: &Config) -> Result<()> {
    let root = data_dir();
    let spec = model_spec(&values.model_variant)?;
    let model = root.join("models").join(spec.name);
    let managed = Path::new(&values.model) == model
        && Path::new(&values.server) == root.join("backend/parakeet/recognizer");
    let shipped = env::current_exe()?.with_file_name("hype-flow-recognizer");
    if assets_ready(values)
        && !(managed
            && (wrong_encoder_for_cpu(&model, &spec, rebuild::supported())
                || worker_differs(&shipped, Path::new(&values.server))))
    {
        println!("Speech model already installed");
        return Ok(());
    }
    ensure!(
        managed,
        "The configured speech model or worker uses a custom path. Repair it or choose a managed model in Hype Flow settings."
    );
    install_variant(&values.model_variant, |message| println!("{message}"))?;
    Ok(())
}

pub fn install_variant(variant: &str, progress: impl Fn(&str)) -> Result<(String, String)> {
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
    fs::create_dir_all(&root)?;
    let lock = OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(false)
        .mode(0o600)
        .custom_flags(libc::O_NOFOLLOW)
        .open(root.join("setup.lock"))?;
    lock.try_lock().context("Speech setup is already running")?;

    let client = Client::builder()
        .user_agent("hype-flow-setup/0.1")
        .timeout(Duration::from_secs(60))
        .build()?;
    install_from(
        &root,
        &specification,
        &shipped_worker,
        |url, path, expected| download(&client, url, path, expected, &progress),
        &progress,
    )
}

fn install_from(
    root: &Path,
    specification: &ModelSpec,
    shipped_worker: &Path,
    fetch: impl Fn(&str, &Path, &str) -> Result<()>,
    progress: &impl Fn(&str),
) -> Result<(String, String)> {
    let downloads = root.join("downloads");
    let archive = downloads.join(format!("sherpa-onnx-{RELEASE}.tar.bz2"));
    fetch(
        &format!(
            "https://github.com/k2-fsa/sherpa-onnx/releases/download/v{RELEASE}/{RUNTIME_NAME}.tar.bz2"
        ),
        &archive,
        BACKEND_SHA256,
    )?;
    let backend = root.join("backend");
    let models = root.join("models");
    let model_target = models.join(specification.name);
    // A stale worker or audio model alone must not unpack the speech model again.
    let reuse_model = model_installed(&model_target, specification);
    let stage = Builder::new().prefix(".parakeet-").tempdir_in(root)?;
    let rebuilt = stage.path().join("encoder.rebuilt");
    let rebuild_from = |source: &Path| {
        progress("Optimizing the speech model for this CPU");
        rebuild::encoder(&source.join(MODEL_FILES[0]), &rebuilt)
    };
    // An intact published model needs no download. A damaged one falls back to the archive.
    let published = !reuse_model
        && rebuilds_encoder(specification)
        && model_has_bytes(&model_target, specification, specification.bytes)
        && rebuild_from(&model_target).is_ok();
    let model_archive = downloads.join(format!("{}.tar.bz2", specification.name));
    if !reuse_model && !published {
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

    let runtime = stage.path().join("runtime");
    let model = stage.path().join("model");
    progress("Installing speech runtime");
    extract_runtime(&archive, &runtime)?;
    stage_worker(&runtime, shipped_worker)?;
    if !reuse_model {
        progress(&format!("Installing {}", specification.label));
        if published {
            fs::create_dir(&model)?;
        } else {
            extract_model(
                &model_archive,
                &model,
                specification.files,
                specification.bytes,
            )?;
        }
        if rebuilds_encoder(specification) {
            if !published {
                if exists(&rebuilt)? {
                    fs::remove_file(&rebuilt)?;
                }
                rebuild_from(&model)?;
            }
            fs::rename(&rebuilt, model.join(MODEL_FILES[0]))?;
        }
        if specification.boosting && !published {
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
                if entry.path().is_file() && !exists(&staged)? {
                    fs::copy(entry.path(), staged)?;
                }
            }
        }
    }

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
    let mut targets = vec![(runtime, runtime_target)];
    if !reuse_model {
        targets.push((model, model_target));
    }
    let staged = File::open(stage.path())?;
    // Flush staged files first so a power loss cannot leave empty files active.
    if unsafe { libc::syncfs(staged.as_raw_fd()) } != 0 {
        return Err(io::Error::last_os_error()).context("Could not flush staged speech files");
    }
    activate(stage, &targets)?;
    if published {
        // The published encoder can be downloaded again, so do not keep a second copy.
        let previous = models.join(format!("{}.previous", specification.name));
        if !previous.is_symlink() {
            let _ = fs::remove_file(previous.join(MODEL_FILES[0]));
        }
    }
    // The verified archive is fully extracted; keeping it would double the model's disk use.
    let _ = fs::remove_file(&model_archive);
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
        // Older workers lack revision 9's memory savings, so setup must replace them.
        fs::write(server.with_file_name("recognizer.version"), "8\n").unwrap();
        assert!(!assets_ready(&values));
        fs::write(server.with_file_name("recognizer.version"), NATIVE_VERSION).unwrap();
        // A zero-length file left by an interrupted extraction is not ready.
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
        // A reinstall for a stale worker reuses an intact model instead of unpacking it again.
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
        // Header::set_path refuses "..", so write the raw name a hostile archive would carry.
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

    #[test]
    fn model_reinstall_keeps_files_the_user_added() {
        let root = tempfile::tempdir().unwrap();
        let downloads = root.path().join("downloads");
        fs::create_dir(&downloads).unwrap();
        write_archive(
            &downloads.join(format!("sherpa-onnx-{RELEASE}.tar.bz2")),
            &[format!("{RUNTIME_NAME}/lib/libfixture.so")],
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
            |_, _, _| Ok(()),
            &|_| {},
        )
        .unwrap();
        assert!(model_installed(&model, &specification));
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
        let specification = ModelSpec {
            bytes: 4,
            boosting: false,
            ..model_spec("unified").unwrap()
        };
        for name in MODEL_FILES {
            fs::write(root.path().join(name), b"x").unwrap();
        }
        let wrong = |vnni| wrong_encoder_for_cpu(root.path(), &specification, vnni);
        assert!(wrong(true) && !wrong(false));
        let encoder = File::create(root.path().join(MODEL_FILES[0])).unwrap();
        encoder.set_len(1 + rebuild::EXTRA_BYTES).unwrap();
        assert!(!wrong(true) && wrong(false));
        // A user's own encoder in the managed folder is never replaced.
        encoder.set_len(9).unwrap();
        assert!(!wrong(true) && !wrong(false));
    }

    #[test]
    fn stale_runtime_reinstall_keeps_the_installed_model() {
        let root = tempfile::tempdir().unwrap();
        let downloads = root.path().join("downloads");
        fs::create_dir(&downloads).unwrap();
        write_archive(
            &downloads.join(format!("sherpa-onnx-{RELEASE}.tar.bz2")),
            &[format!("{RUNTIME_NAME}/lib/libfixture.so")],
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
            |url, _, _| {
                ensure!(
                    !url.ends_with(specification.archive),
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
        assert!(runtime.join("lib/libfixture.so").is_file());
        assert!(!model_archive.exists());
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
        download(
            &Client::builder()
                .no_proxy()
                .timeout(Duration::from_secs(5))
                .build()
                .unwrap(),
            &url,
            &path,
            "b94d27b9934d3e08a52e52d7da7dabfac484efe37a5380ee9088f7ace2efcde9",
            &|_| {},
        )
        .unwrap();
        source.join().unwrap();
        assert_eq!(fs::read(path).unwrap(), b"hello world");
        assert!(!root.path().join("asset.part").exists());
    }
}
