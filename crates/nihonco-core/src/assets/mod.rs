//! Synchronous, platform-independent resource downloads.
//!
//! Call blocking operations from a worker thread. Cancellation is cooperative between
//! I/O operations, with a bounded request timeout. Optional package entries without
//! published checksums support local import only until the catalog is configured.

mod cuda;
mod manifest;
pub use cuda::*;
pub use manifest::{
    asr_asset_definitions, builtin_asset_definitions, builtin_voice_personas, KWS_JA, KWS_ZH,
    KWS_ZH_DIR, REAZON_MODEL_DIR, REAZON_PUNCT_ID, SHERPA_ONNX_VERSION, SHERPA_RUNTIME_DIR, ZH_FILES,
};

use crate::dto::{
    AssetKind, AssetManifestItem, AssetStatus, DownloadProgressEvent, ReazonModelVariant,
    VoiceSampleProgress, VoiceSampleStage,
};
use crate::error::{CoreError, CoreResult};
use reqwest::blocking::{Client, Response};
use reqwest::header::{ACCEPT_ENCODING, CONTENT_RANGE, RANGE};
use sha2::{Digest, Sha256};
use std::fs::{self, File, OpenOptions};
use std::io::{Read, Write};
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

/// Trusted catalog entry. `local_path` is a single destination filename, falling
/// back to `name` for caller-defined entries. Scan results are display DTOs.
#[derive(Debug, Clone)]
pub struct AssetDefinition {
    pub manifest: AssetManifestItem,
    pub sources: Vec<String>,
}

#[derive(Debug, Clone)]
pub struct DownloadOptions {
    pub destination_dir: PathBuf,
    pub managed_root: Option<PathBuf>,
    pub http_proxy: Option<String>,
    /// For example `https://proxy.example/`, followed by the full GitHub URL.
    pub github_proxy_prefix: Option<String>,
    pub use_builtin_github_mirrors: bool,
    pub terms_accepted: bool,
}

impl DownloadOptions {
    fn check_path(&self, path: &Path) -> CoreResult<()> {
        let root = self.managed_root.as_deref().unwrap_or(&self.destination_dir);
        checked_managed_path(root, path).map(drop)
    }

    pub fn new(destination_dir: impl Into<PathBuf>) -> Self {
        Self {
            destination_dir: destination_dir.into(),
            managed_root: None,
            http_proxy: None,
            github_proxy_prefix: None,
            use_builtin_github_mirrors: true,
            terms_accepted: false,
        }
    }
}

fn asset_error(message: impl Into<String>) -> CoreError {
    CoreError::Asset(message.into())
}

/// Check the managed root and each existing path component without following links.
pub fn checked_managed_path(base: &Path, path: &Path) -> CoreResult<bool> {
    let invalid = || asset_error("拒绝访问托管目录之外或经过链接的资源");
    let relative = path.strip_prefix(base).map_err(|_| invalid())?;
    if relative.components().any(|part| !matches!(part, Component::Normal(_))) {
        return Err(invalid());
    }
    let mut current = base.to_path_buf();
    let mut components = relative.components().peekable();
    loop {
        match fs::symlink_metadata(&current) {
            Ok(metadata) if is_link(&metadata) || (components.peek().is_some() && !metadata.is_dir()) => return Err(invalid()),
            Ok(_) => {}
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(false),
            Err(error) => return Err(error.into()),
        }
        match components.next() {
            Some(component) => current.push(component.as_os_str()),
            None => return Ok(true),
        }
    }
}

pub fn is_link(metadata: &fs::Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x400;
        metadata.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0
    }
    #[cfg(not(windows))]
    metadata.file_type().is_symlink()
}

fn target_path(root: &Path, definition: &AssetDefinition) -> CoreResult<PathBuf> {
    let name = definition
        .manifest
        .local_path
        .as_deref()
        .unwrap_or(&definition.manifest.name);
    let mut components = Path::new(name).components();
    if !matches!(components.next(), Some(Component::Normal(_)))
        || components.next().is_some()
        || name.contains(['/', '\\', ':'])
    {
        return Err(asset_error("asset destination must be a single filename"));
    }
    Ok(root.join(name))
}

fn suffixed(path: &Path, suffix: &str) -> PathBuf {
    let mut name = path.as_os_str().to_owned();
    name.push(suffix);
    PathBuf::from(name)
}

/// The OS releases this lock on exit, so interrupted downloads can resume.
struct AssetLock {
    _file: File,
}

impl AssetLock {
    fn acquire(target: &Path) -> CoreResult<Self> {
        let path = suffixed(target, ".lock");
        reject_symlink(&path)?;
        let file = OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(path)?;
        file.try_lock()
            .map_err(|error| asset_error(format!("cannot lock asset: {error}")))?;
        Ok(Self { _file: file })
    }
}

pub fn scan_assets(root: impl AsRef<Path>) -> CoreResult<Vec<AssetManifestItem>> {
    scan_definitions(root, &builtin_asset_definitions())
}

pub const WHISPER_SMALL_MODEL_ID: &str = "ggml-small-q5_1";
pub const WHISPER_LARGE_TURBO_MODEL_ID: &str = "ggml-large-v3-turbo-q5_0";

/// Resolves a built-in ID or a custom filename within the Whisper models directory.
pub fn whisper_model_filename(model_id: &str) -> CoreResult<String> {
    let name = model_id.trim();
    let name = match name.strip_prefix("whisper-") {
        Some(WHISPER_SMALL_MODEL_ID) => WHISPER_SMALL_MODEL_ID,
        Some(WHISPER_LARGE_TURBO_MODEL_ID) => WHISPER_LARGE_TURBO_MODEL_ID,
        _ => name,
    };

    // Reject Windows device names and alternate data streams even on other platforms.
    let stem = name.split('.').next().unwrap_or_default().trim_end();
    let device = stem.to_ascii_uppercase();
    let is_device = matches!(
        device.as_str(),
        "CON" | "PRN" | "AUX" | "NUL" | "CONIN$" | "CONOUT$"
    ) || device
        .strip_prefix("COM")
        .or_else(|| device.strip_prefix("LPT"))
        .is_some_and(|n| {
            matches!(
                n,
                "1" | "2" | "3" | "4" | "5" | "6" | "7" | "8" | "9" | "¹" | "²" | "³"
            )
        });
    if name.is_empty()
        || name.ends_with('.')
        || name.contains("..")
        || name.contains(['/', '\\', ':', '*', '?', '"', '<', '>', '|'])
        || name.chars().any(char::is_control)
        || is_device
    {
        return Err(CoreError::InvalidInput(
            "Whisper model ID must be a valid single filename".into(),
        ));
    }
    if name.to_ascii_lowercase().ends_with(".bin") {
        Ok(name.into())
    } else {
        Ok(format!("{name}.bin"))
    }
}

pub fn asr_archive_dir(kind: AssetKind) -> Option<&'static str> {
    match kind {
        AssetKind::KwsModel => Some(KWS_ZH_DIR),
        AssetKind::SherpaOnnxRuntime => Some(SHERPA_RUNTIME_DIR),
        _ => None,
    }
}

fn regular_nonempty_file(path: &Path) -> bool {
    fs::symlink_metadata(path)
        .is_ok_and(|metadata| metadata.file_type().is_file() && metadata.len() > 0)
}

pub fn reazon_punct_filenames() -> [&'static str; 6] {
    manifest::PUNCT_FILES.map(|(name, _, _)| name)
}

pub fn reazon_model_filenames(variant: ReazonModelVariant) -> [&'static str; 4] {
    manifest::reazon_files(variant).map(|(name, _, _)| name)
}

/// Returns exactly the encoder, decoder, joiner, and tokens for the selected precision.
pub fn reazon_model_files(dir: &Path, variant: ReazonModelVariant) -> CoreResult<[PathBuf; 4]> {
    if !fs::symlink_metadata(dir).is_ok_and(|metadata| metadata.is_dir()) {
        return Err(asset_error("请在资源中心下载所选 ReazonSpeech 模型"));
    }
    let paths = reazon_model_filenames(variant).map(|name| dir.join(name));
    if let Some(missing) = paths.iter().find(|path| !regular_nonempty_file(path)) {
        return Err(asset_error(format!(
            "ReazonSpeech 模型缺少 {}",
            missing.display()
        )));
    }
    Ok(paths)
}

/// Older releases installed models under the shared upstream archive name.
pub fn reazon_model_dir(root: &Path, variant: ReazonModelVariant) -> PathBuf {
    let managed = root.join(variant.asset_id());
    if reazon_model_files(&managed, variant).is_err() {
        let legacy = root.join(REAZON_MODEL_DIR);
        if reazon_model_files(&legacy, variant).is_ok() {
            return legacy;
        }
    }
    managed
}

fn reazon_variant(id: &str) -> Option<ReazonModelVariant> {
    [ReazonModelVariant::Int8, ReazonModelVariant::Fp32]
        .into_iter()
        .find(|variant| variant.asset_id() == id)
}

/// Each model is downloaded in isolation until all four files are verified.
pub fn reazon_download_dir(root: &Path, variant: ReazonModelVariant) -> PathBuf {
    root.join(format!("{}.download", variant.asset_id()))
}

pub fn asr_archive_is_installed(kind: AssetKind, dir: &Path) -> bool {
    if !fs::symlink_metadata(dir).is_ok_and(|metadata| metadata.file_type().is_dir()) {
        return false;
    }
    match kind {
        AssetKind::KwsModel => ZH_FILES
            .iter()
            .all(|name| regular_nonempty_file(&dir.join(name))),
        AssetKind::SherpaOnnxRuntime => ["sherpa-onnx-c-api.dll", "onnxruntime.dll"]
            .iter()
            .all(|name| regular_nonempty_file(&dir.join(name))),
        _ => false,
    }
}

pub fn kws_ja_installed(dir: &Path) -> bool {
    fs::symlink_metadata(dir).is_ok_and(|m| m.file_type().is_dir())
        && manifest::JA_FILES.iter().all(|(name, len, _)| {
            fs::symlink_metadata(dir.join(name)).is_ok_and(|m| m.is_file() && m.len() == *len)
        })
}

/// Existing files are streamed through the same size/hash validation as imports.
pub fn scan_definitions(
    root: impl AsRef<Path>,
    definitions: &[AssetDefinition],
) -> CoreResult<Vec<AssetManifestItem>> {
    definitions
        .iter()
        .map(|definition| {
            let mut item = definition.manifest.clone();
            let root = root.as_ref();
            let folder = if item.id == CUDA_PACK_ID {
                let path = root.join(CUDA_PACK_DIR);
                let installed = cuda_missing_files(&path).is_empty();
                Some((path, installed))
            } else if item.id == KWS_JA {
                let path = root.join(KWS_JA);
                let installed = kws_ja_installed(&path);
                Some((path, installed))
            } else if item.kind == AssetKind::ReazonPunctModel {
                let path = root.join(REAZON_PUNCT_ID);
                let installed = validate_reazon_punct(&path, &AtomicBool::new(false)).is_ok();
                Some((path, installed))
            } else if item.kind == AssetKind::ReazonSpeechModel {
                reazon_variant(&item.id).map(|variant| {
                    let path = reazon_model_dir(root, variant);
                    let installed = reazon_model_files(&path, variant).is_ok();
                    (path, installed)
                })
            } else {
                asr_archive_dir(item.kind).map(|dir| {
                    let path = root.join(dir);
                    let installed = asr_archive_is_installed(item.kind, &path);
                    (path, installed)
                })
            };
            if let Some((path, installed)) = folder {
                item.status = match fs::symlink_metadata(&path) {
                    Ok(_) if installed => AssetStatus::Installed,
                    Ok(_) => AssetStatus::Error,
                    Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                        if item.id == CUDA_PACK_ID && root.join(CUDA_PACK_DOWNLOAD_DIR).exists() {
                            AssetStatus::Error
                        } else {
                            AssetStatus::NotInstalled
                        }
                    }
                    Err(_) => AssetStatus::Error,
                };
                item.local_path = Some(path.to_string_lossy().into_owned());
                return Ok(item);
            }
            let path = target_path(root, definition)?;
            item.local_path = Some(path.to_string_lossy().into_owned());
            item.status = match fs::symlink_metadata(&path) {
                Ok(metadata) if metadata.file_type().is_file() => {
                    if validate_file(&path, definition, false, &AtomicBool::new(false)).is_ok() {
                        AssetStatus::Installed
                    } else {
                        AssetStatus::Error
                    }
                }
                Ok(_) => AssetStatus::Error,
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                    AssetStatus::NotInstalled
                }
                Err(_) => AssetStatus::Error,
            };
            Ok(item)
        })
        .collect()
}

/// Download with ordered fallback. HTTP transport failures retain `.part` for a
/// later invocation. Hash mismatches delete it. Publication requires SHA-256.
pub fn download_asset<F>(
    definition: &AssetDefinition,
    options: &DownloadOptions,
    cancelled: &AtomicBool,
    mut progress: F,
) -> CoreResult<PathBuf>
where
    F: FnMut(&DownloadProgressEvent),
{
    let result = download_inner(definition, options, cancelled, &mut progress);
    if let Err(error) = &result {
        let stage = if cancelled.load(Ordering::Relaxed) {
            "cancelled"
        } else {
            "error"
        };
        let target = target_path(&options.destination_dir, definition)?;
        let part = suffixed(&target, ".part");
        let downloaded = options.check_path(&part).ok()
            .and_then(|_| fs::symlink_metadata(part).ok()).map_or(0, |m| m.len());
        emit(
            &mut progress,
            &definition.manifest.id,
            downloaded,
            expected_size(definition),
            stage,
            Some(error.to_string()),
        );
    }
    result
}

pub use download_multifile_model as download_reazon_model;

fn bundle_member(
    definition: &AssetDefinition,
    (name, bytes, digest): (&str, u64, &str),
    prefer_hf_mirror: bool,
) -> AssetDefinition {
    let mut member = definition.clone();
    member.manifest.local_path = Some(name.into());
    member.manifest.size_bytes = bytes;
    member.manifest.sha256 = digest.into();
    let path = match definition.manifest.id.as_str() {
        KWS_JA => {
            let prefix = if matches!(name, "LICENSE" | "THIRD_PARTY_NOTICES.md") {
                ""
            } else {
                "sherpa-onnx/"
            };
            format!("mitsu-h/icefall-ja-phoneme-kws-cv25/resolve/{}/{prefix}{name}", manifest::KWS_JA_REV)
        }
        REAZON_PUNCT_ID if name == "LICENSE" => {
            format!("sbintuitions/modernbert-ja-30m/resolve/{}/LICENSE", manifest::PUNCT_BASE_REV)
        }
        REAZON_PUNCT_ID => {
            let prefix = match name {
                "punct_4class.int8.onnx" => "quantized_ort/",
                "README.md" => "",
                _ => "hf/",
            };
            format!("oboroge0/hayamimi-punct-ja-4class/resolve/{}/{prefix}{name}", manifest::PUNCT_REV)
        }
        _ => format!("{}/resolve/main/{name}", manifest::REAZON_HF_REPO),
    };
    member.sources = ["https://hf-mirror.com", "https://huggingface.co"]
        .map(|host| format!("{host}/{path}"))
        .to_vec();
    if !prefer_hf_mirror {
        member.sources.reverse();
    }
    member
}

pub fn validate_reazon_punct(dir: &Path, cancelled: &AtomicBool) -> CoreResult<()> {
    if !fs::symlink_metadata(dir).is_ok_and(|meta| meta.is_dir() && !is_link(&meta)) {
        return Err(asset_error("标点增强模型未安装"));
    }
    let definition = manifest::reazon_punct_definition();
    for file in manifest::PUNCT_FILES {
        let member = bundle_member(&definition, file, true);
        let path = dir.join(file.0);
        reject_symlink(&path)?;
        validate_file(&path, &member, true, cancelled)?;
    }
    Ok(())
}

pub fn download_multifile_model(
    definition: &AssetDefinition,
    options: &DownloadOptions,
    cancelled: &AtomicBool,
    prefer_hf_mirror: bool,
    mut progress: impl FnMut(&DownloadProgressEvent),
) -> CoreResult<PathBuf> {
    let id = &definition.manifest.id;
    let variant = reazon_variant(id);
    let members = match variant {
        Some(v) => manifest::reazon_files(v).to_vec(),
        None if id == KWS_JA => manifest::JA_FILES.to_vec(),
        None if id == REAZON_PUNCT_ID => manifest::PUNCT_FILES.to_vec(),
        None => return Err(asset_error("未知多文件模型")),
    };
    let root = &options.destination_dir;
    let total = Some(definition.manifest.size_bytes);
    let mut downloaded = vec![0; members.len()];
    let result: CoreResult<PathBuf> = (|| {
        check_cancelled(cancelled)?;
        let target = root.join(id);
        let check_members = |dir: &Path| -> CoreResult<()> {
            options.check_path(dir)?;
            for (name, _, _) in &members {
                options.check_path(&dir.join(name))?;
            }
            Ok(())
        };
        check_members(&target)?;
        if variant.map_or_else(
            || if id == REAZON_PUNCT_ID {
                validate_reazon_punct(&target, cancelled).is_ok()
            } else {
                kws_ja_installed(&target)
            },
            |v| reazon_model_files(&target, v).is_ok(),
        ) {
            return Ok(target);
        }
        if let Some(variant) = variant {
            let legacy = root.join(REAZON_MODEL_DIR);
            check_members(&legacy)?;
            if reazon_model_files(&legacy, variant).is_ok() {
                return Ok(legacy);
            }
        }
        fs::create_dir_all(root)?;
        options.check_path(&suffixed(&target, ".lock"))?;
        let _lock = AssetLock::acquire(&target)?;
        let staging = root.join(format!("{id}.download"));
        let files = staging.join("files");
        options.check_path(&files)?;
        for dir in [&staging, &files] {
            match fs::create_dir(dir) {
                Ok(()) => {}
                Err(error)
                    if error.kind() == std::io::ErrorKind::AlreadyExists
                        && fs::symlink_metadata(dir)?.is_dir() => {}
                Err(error) => return Err(error.into()),
            }
        }
        let options = DownloadOptions {
            destination_dir: files.clone(),
            managed_root: Some(options.managed_root.clone().unwrap_or_else(|| root.clone())),
            ..options.clone()
        };
        let definitions: Vec<_> = members
            .into_iter()
            .map(|file| bundle_member(definition, file, prefer_hf_mirror))
            .collect();
        for (index, member) in definitions.iter().enumerate() {
            let path = target_path(&files, member)?;
            options.check_path(&path)?;
            options.check_path(&suffixed(&path, ".part"))?;
            downloaded[index] = [&path, &suffixed(&path, ".part")]
                .into_iter()
                .find_map(|path| fs::symlink_metadata(path).ok().filter(|m| m.is_file()))
                .map_or(0, |meta| meta.len().min(member.manifest.size_bytes));
        }
        emit(
            &mut progress,
            id,
            downloaded.iter().sum(),
            total,
            "downloading",
            None,
        );
        for (index, member) in definitions.iter().enumerate() {
            check_cancelled(cancelled)?;
            let path = target_path(&files, member)?;
            reject_symlink(&path)?;
            emit(
                &mut progress,
                id,
                downloaded.iter().sum(),
                total,
                "verifying",
                None,
            );
            if validate_file(&path, member, true, cancelled).is_ok() {
                downloaded[index] = member.manifest.size_bytes;
                let part = suffixed(&path, ".part");
                if regular_nonempty_file(&part) {
                    fs::remove_file(part)?;
                }
                continue;
            }
            check_cancelled(cancelled)?;
            download_asset(member, &options, cancelled, |event| {
                downloaded[index] = event.downloaded_bytes;
                if event.stage != "complete" && event.stage != "error" && event.stage != "cancelled"
                {
                    progress(&DownloadProgressEvent {
                        downloaded_bytes: downloaded.iter().sum(),
                        total_bytes: total,
                        ..event.clone()
                    });
                }
            })?;
        }
        check_cancelled(cancelled)?;
        for member in &definitions {
            let lock = suffixed(&target_path(&files, member)?, ".lock");
            options.check_path(&lock)?;
            match fs::remove_file(lock) {
                Ok(()) => {}
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
                Err(error) => return Err(error.into()),
            }
        }
        let previous = staging.join("previous");
        for path in [&files, &target, &previous] {
            options.check_path(path)?;
        }
        publish_reazon_model(&files, &target, &previous)?;
        let _ = fs::remove_dir(&staging);
        Ok(target)
    })();
    match &result {
        Ok(_) => emit(
            &mut progress,
            id,
            definition.manifest.size_bytes,
            total,
            "complete",
            None,
        ),
        Err(error) => {
            let stage = if cancelled.load(Ordering::Relaxed) {
                "cancelled"
            } else {
                "error"
            };
            emit(
                &mut progress,
                id,
                downloaded.iter().sum(),
                total,
                stage,
                Some(error.to_string()),
            );
        }
    }
    result
}

fn publish_reazon_model(files: &Path, target: &Path, previous: &Path) -> CoreResult<()> {
    let replacing = match fs::symlink_metadata(target) {
        Ok(meta) if meta.is_dir() => {
            fs::rename(target, previous)?;
            true
        }
        Ok(_) => return Err(asset_error("ReazonSpeech 安装路径不是普通目录")),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => false,
        Err(error) => return Err(error.into()),
    };
    if let Err(error) = fs::rename(files, target) {
        if replacing {
            fs::rename(previous, target).map_err(|restore| {
                asset_error(format!(
                    "ReazonSpeech 安装失败：{error}，恢复失败：{restore}，旧文件位于 {}",
                    previous.display()
                ))
            })?;
        }
        return Err(error.into());
    }
    if replacing {
        let _ = fs::remove_dir_all(previous);
    }
    Ok(())
}

fn download_inner<F>(
    definition: &AssetDefinition,
    options: &DownloadOptions,
    cancelled: &AtomicBool,
    progress: &mut F,
) -> CoreResult<PathBuf>
where
    F: FnMut(&DownloadProgressEvent),
{
    check_cancelled(cancelled)?;
    if definition.manifest.requires_terms_accept && !options.terms_accepted {
        return Err(asset_error(
            "asset terms must be accepted before downloading",
        ));
    }
    validate_hash(&definition.manifest.sha256, true)?;
    let target = target_path(&options.destination_dir, definition)?;
    for path in [&target, &suffixed(&target, ".lock"), &suffixed(&target, ".part")] {
        options.check_path(path)?;
    }
    fs::create_dir_all(&options.destination_dir)?;
    let _lock = AssetLock::acquire(&target)?;
    if asr_archive_dir(definition.manifest.kind).is_some()
        || matches!(
            definition.manifest.kind,
            AssetKind::LinderaDict | AssetKind::SudachiDict | AssetKind::CudaPack
        )
    {
        reject_symlink(&target)?;
        if validate_file(&target, definition, true, cancelled).is_ok() {
            let size = definition.manifest.size_bytes;
            emit(
                progress,
                &definition.manifest.id,
                size,
                Some(size),
                "complete",
                None,
            );
            return Ok(target);
        }
    }
    let part = suffixed(&target, ".part");
    reject_symlink(&part)?;
    let client = build_client(options, &definition.sources, Duration::from_secs(30))?;
    let mut last_error = asset_error("asset has no download sources");
    for source in &definition.sources {
        check_cancelled(cancelled)?;
        for candidate in github_candidates(
            source,
            options.github_proxy_prefix.as_deref(),
            options.use_builtin_github_mirrors,
        )? {
            let attempt = download_from_source(
                &client, &candidate, definition, &target, options, cancelled, progress,
            );
            match attempt {
                Ok(()) => return Ok(target),
                Err(error) => {
                    check_cancelled(cancelled)?;
                    last_error = error;
                }
            }
        }
    }
    Err(last_error)
}

fn reject_symlink(path: &Path) -> CoreResult<()> {
    match fs::symlink_metadata(path) {
        Ok(metadata) if !metadata.is_file() || is_link(&metadata) => {
            Err(asset_error("asset temporary path is not a regular file"))
        }
        Ok(_) => Ok(()),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(error.into()),
    }
}

/// Live-verified public GitHub release mirrors (all downloads are strictly SHA-256 verified).
pub const BUILTIN_GITHUB_MIRRORS: &[&str] = &[
    "https://gh-proxy.org/",
    "https://gh-proxy.com/",
    "https://wget.la/",
];

pub fn github_candidates(
    source: &str,
    custom: Option<&str>,
    builtins: bool,
) -> CoreResult<Vec<String>> {
    let parsed = url::Url::parse(source).map_err(|e| asset_error(e.to_string()))?;
    if !matches!(
        parsed.host_str(),
        Some("github.com" | "raw.githubusercontent.com")
    ) {
        return Ok(vec![source.to_owned()]);
    }
    let mut candidates = Vec::new();
    let mut prefixes = Vec::new();
    if let Some(prefix) = custom.filter(|v| !v.trim().is_empty()) {
        prefixes.push(prefix.trim());
    }
    if builtins {
        prefixes.extend_from_slice(BUILTIN_GITHUB_MIRRORS);
    }
    for prefix in prefixes {
        let proxy = url::Url::parse(prefix).map_err(|e| asset_error(e.to_string()))?;
        if !matches!(proxy.scheme(), "http" | "https") {
            return Err(asset_error("GitHub proxy prefix requires HTTP(S)"));
        }
        let candidate = format!("{}/{source}", prefix.trim_end_matches('/'));
        if !candidates.contains(&candidate) {
            candidates.push(candidate);
        }
    }
    if !candidates.iter().any(|c| c == source) {
        candidates.push(source.to_owned());
    }
    Ok(candidates)
}

fn build_client(
    options: &DownloadOptions,
    sources: &[String],
    timeout: Duration,
) -> CoreResult<Client> {
    let mut builder = Client::builder()
        .connect_timeout(Duration::from_secs(15))
        .timeout(timeout)
        .redirect(reqwest::redirect::Policy::limited(10));
    // Loopback mocks and local servers must not travel through environment proxies.
    if sources.iter().all(|source| {
        url::Url::parse(source)
            .is_ok_and(|url| matches!(url.host_str(), Some("127.0.0.1" | "localhost" | "[::1]")))
    }) {
        builder = builder.no_proxy();
    } else if let Some(proxy) = &options.http_proxy {
        builder =
            builder.proxy(reqwest::Proxy::all(proxy).map_err(|_| asset_error("代理地址格式无效"))?);
    }
    builder
        .build()
        .map_err(|e| asset_error(e.without_url().to_string()))
}

pub fn voice_sample_cache_keys() -> impl Iterator<Item = &'static str> {
    manifest::VOICE_SAMPLES.iter().map(|entry| entry.1)
}

/// Fetches one official voice sample, verifying it before publishing the cache file.
pub fn fetch_voice_sample(
    speaker: &str,
    options: DownloadOptions,
    mut progress: impl FnMut(&VoiceSampleProgress),
) -> CoreResult<(Vec<u8>, bool)> {
    let Some(&(_, key, size, hash)) = manifest::VOICE_SAMPLES
        .iter()
        .find(|entry| entry.0 == speaker)
    else {
        return Err(asset_error("该角色暂无官方试听"));
    };
    let source = format!(
        "https://raw.githubusercontent.com/VOICEVOX/voicevox_blog/{}/src/assets/talk-audios/{key}-normal-001.wav",
        manifest::VOICE_SAMPLE_REVISION
    );
    let target = options.destination_dir.join(format!("{key}.wav"));
    let valid =
        |bytes: &[u8]| bytes.len() == size as usize && hex::encode(Sha256::digest(bytes)) == hash;
    let mut report = |stage, downloaded_bytes| {
        progress(&VoiceSampleProgress {
            speaker_name: speaker.into(),
            downloaded_bytes,
            total_bytes: size,
            stage,
        })
    };
    let mut downloaded = 0;
    let fetch = (|| {
        fs::create_dir_all(&options.destination_dir)?;
        let _lock = AssetLock::acquire(&target)?;
        reject_symlink(&target)?;
        if let Ok(file) = File::open(&target) {
            let mut bytes = Vec::new();
            file.take(u64::from(size) + 1).read_to_end(&mut bytes)?;
            if valid(&bytes) {
                report(VoiceSampleStage::Ready, size);
                return Ok((bytes, true));
            }
        }
        report(VoiceSampleStage::Connecting, 0);
        let candidates = github_candidates(
            &source,
            options.github_proxy_prefix.as_deref(),
            options.use_builtin_github_mirrors,
        )?;
        let client = build_client(&options, &candidates, Duration::from_secs(25))?;
        let mut last_error = asset_error("无法拉取 VOICEVOX 官方试听");
        let mut verified = None;
        for candidate in candidates {
            downloaded = 0;
            report(VoiceSampleStage::Connecting, downloaded);
            let attempt = (|| -> CoreResult<Vec<u8>> {
                let mut response = client
                    .get(&candidate)
                    .send()
                    .and_then(Response::error_for_status)
                    .map_err(|error| asset_error(format!("无法拉取 VOICEVOX 官方试听：{}", error.without_url())))?;
                let mut bytes = Vec::with_capacity(size as usize);
                let mut chunk = [0u8; 16 * 1024];
                loop {
                    let count = response.read(&mut chunk)?;
                    if count == 0 { break; }
                    if bytes.len() + count > size as usize {
                        return Err(asset_error("官方试听的响应大小不符"));
                    }
                    bytes.extend_from_slice(&chunk[..count]);
                    downloaded = bytes.len() as u32;
                    report(VoiceSampleStage::Downloading, downloaded);
                }
                if !valid(&bytes) { return Err(asset_error("官方试听的校验值不符")); }
                Ok(bytes)
            })();
            match attempt {
                Ok(bytes) => { verified = Some(bytes); break; }
                Err(error) => last_error = error,
            }
        }
        let bytes = verified.ok_or(last_error)?;
        let part = suffixed(&target, ".part");
        reject_symlink(&part)?;
        fs::write(&part, &bytes)?;
        if let Err(error) = fs::rename(&part, &target) {
            let _ = fs::remove_file(&part);
            return Err(error.into());
        }
        report(VoiceSampleStage::Ready, size);
        Ok((bytes, false))
    })();
    if fetch.is_err() {
        report(VoiceSampleStage::Error, downloaded);
    }
    fetch
}

fn expected_size(definition: &AssetDefinition) -> Option<u64> {
    (definition.manifest.size_bytes > 0).then_some(definition.manifest.size_bytes)
}

fn check_cancelled(cancelled: &AtomicBool) -> CoreResult<()> {
    if cancelled.load(Ordering::Relaxed) {
        return Err(asset_error("download cancelled"));
    }
    Ok(())
}

fn request(client: &Client, source: &str, offset: u64) -> CoreResult<Response> {
    let mut request = client.get(source).header(ACCEPT_ENCODING, "identity");
    if offset > 0 {
        request = request.header(RANGE, format!("bytes={offset}-"));
    }
    request
        .send()
        .map_err(|e| asset_error(format!("HTTP request failed: {}", e.without_url())))
}

fn download_from_source<F>(
    client: &Client,
    source: &str,
    definition: &AssetDefinition,
    target: &Path,
    options: &DownloadOptions,
    cancelled: &AtomicBool,
    progress: &mut F,
) -> CoreResult<()>
where
    F: FnMut(&DownloadProgressEvent),
{
    let part = &suffixed(target, ".part");
    options.check_path(part)?;
    let mut offset = match fs::metadata(part) {
        Ok(metadata) => metadata.len(),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => 0,
        Err(error) => return Err(error.into()),
    };
    check_cancelled(cancelled)?;
    let mut response = request(client, source, offset)?;
    if response.status().as_u16() == 416 {
        if offset > 0 && validate_file(part, definition, true, cancelled).is_ok() {
            return commit(definition, target, options, cancelled, progress);
        }
        check_cancelled(cancelled)?;
        options.check_path(part)?;
        fs::remove_file(part).or_else(|e| {
            if e.kind() == std::io::ErrorKind::NotFound {
                Ok(())
            } else {
                Err(e)
            }
        })?;
        offset = 0;
        response = request(client, source, 0)?;
    }
    check_cancelled(cancelled)?;
    let status = response.status().as_u16();
    if status != 200 && status != 206 {
        return Err(asset_error(format!("unexpected HTTP {status}")));
    }
    if status == 200 {
        offset = 0;
    }
    let total = response_total(&response, status, offset, expected_size(definition))?;
    options.check_path(part)?;
    let mut file = if offset > 0 {
        OpenOptions::new().append(true).open(part)?
    } else {
        File::create(part)?
    };
    let start = Instant::now();
    let mut downloaded = offset;
    let mut buffer = [0_u8; 32 * 1024];
    loop {
        check_cancelled(cancelled)?;
        let count = response
            .read(&mut buffer)
            .map_err(|_| asset_error("asset response interrupted"))?;
        if count == 0 {
            break;
        }
        check_cancelled(cancelled)?;
        if total.is_some_and(|total| downloaded + count as u64 > total) {
            drop(file);
            options.check_path(part)?;
            fs::remove_file(part)?;
            return Err(asset_error("asset response exceeds expected size"));
        }
        file.write_all(&buffer[..count])?;
        downloaded += count as u64;
        let mut event = progress_event(
            &definition.manifest.id,
            downloaded,
            total,
            "downloading",
            None,
        );
        event.speed_bps =
            Some(((downloaded - offset) as f64 / start.elapsed().as_secs_f64().max(0.001)) as u64);
        progress(&event);
    }
    file.sync_all()?;
    drop(file);
    check_cancelled(cancelled)?;
    if total.is_some_and(|total| downloaded < total) {
        return Err(asset_error("asset response ended before the expected size"));
    }
    emit(
        progress,
        &definition.manifest.id,
        downloaded,
        total,
        "verifying",
        None,
    );
    options.check_path(part)?;
    if let Err(error) = validate_file(part, definition, true, cancelled) {
        if !cancelled.load(Ordering::Relaxed) {
            fs::remove_file(part)?;
        }
        return Err(error);
    }
    commit(definition, target, options, cancelled, progress)
}

fn response_total(
    response: &Response,
    status: u16,
    offset: u64,
    expected: Option<u64>,
) -> CoreResult<Option<u64>> {
    if status == 200 {
        if let (Some(actual), Some(expected)) = (response.content_length(), expected) {
            if actual != expected {
                return Err(asset_error("HTTP Content-Length differs from manifest"));
            }
        }
        return Ok(expected.or(response.content_length()));
    }
    let value = response
        .headers()
        .get(CONTENT_RANGE)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.strip_prefix("bytes "))
        .ok_or_else(|| asset_error("missing or malformed Content-Range"))?;
    let (range, total) = value
        .split_once('/')
        .ok_or_else(|| asset_error("malformed Content-Range"))?;
    let (start, end) = range
        .split_once('-')
        .ok_or_else(|| asset_error("malformed Content-Range"))?;
    let parse = |value: &str| {
        value
            .parse::<u64>()
            .map_err(|_| asset_error("malformed Content-Range"))
    };
    let (start, end, total) = (parse(start)?, parse(end)?, parse(total)?);
    if start != offset
        || end < start
        || end >= total
        || end.checked_add(1) != Some(total)
        || expected.is_some_and(|expected| total != expected)
        || response
            .content_length()
            .is_some_and(|length| length != end - start + 1)
    {
        return Err(asset_error(
            "Content-Range does not match requested resource",
        ));
    }
    Ok(Some(total))
}

fn commit<F>(
    definition: &AssetDefinition,
    target: &Path,
    options: &DownloadOptions,
    cancelled: &AtomicBool,
    progress: &mut F,
) -> CoreResult<()>
where
    F: FnMut(&DownloadProgressEvent),
{
    check_cancelled(cancelled)?;
    let part = &suffixed(target, ".part");
    options.check_path(part)?;
    options.check_path(target)?;
    let size = fs::metadata(part)?.len();
    fs::rename(part, target)?;
    emit(
        progress,
        &definition.manifest.id,
        size,
        Some(size),
        "complete",
        None,
    );
    Ok(())
}

fn validate_hash(hash: &str, required: bool) -> CoreResult<()> {
    if hash.is_empty() && !required {
        return Ok(());
    }
    let mut bytes = [0_u8; 32];
    hex::decode_to_slice(hash, &mut bytes)
        .map_err(|_| asset_error("asset requires a valid expected SHA-256"))
}

fn validate_file(
    path: &Path,
    definition: &AssetDefinition,
    require_hash: bool,
    cancelled: &AtomicBool,
) -> CoreResult<()> {
    validate_hash(&definition.manifest.sha256, require_hash)?;
    let mut file = File::open(path)?;
    let metadata = file.metadata()?;
    if !metadata.is_file() || expected_size(definition).is_some_and(|size| metadata.len() != size) {
        return Err(asset_error("asset size mismatch"));
    }
    if definition.manifest.sha256.is_empty() {
        return Ok(());
    }
    let mut hasher = Sha256::new();
    let mut buffer = [0_u8; 64 * 1024];
    loop {
        check_cancelled(cancelled)?;
        let count = file.read(&mut buffer)?;
        if count == 0 {
            break;
        }
        hasher.update(&buffer[..count]);
    }
    let actual = hex::encode(hasher.finalize());
    if !actual.eq_ignore_ascii_case(&definition.manifest.sha256) {
        return Err(asset_error("asset SHA-256 mismatch"));
    }
    Ok(())
}

fn progress_event(
    asset_id: &str,
    downloaded: u64,
    total: Option<u64>,
    stage: &str,
    error: Option<String>,
) -> DownloadProgressEvent {
    DownloadProgressEvent {
        asset_id: asset_id.into(),
        downloaded_bytes: downloaded,
        total_bytes: total,
        speed_bps: None,
        stage: stage.into(),
        error,
    }
}

fn emit<F: FnMut(&DownloadProgressEvent)>(
    callback: &mut F,
    asset_id: &str,
    downloaded: u64,
    total: Option<u64>,
    stage: &str,
    error: Option<String>,
) {
    callback(&progress_event(asset_id, downloaded, total, stage, error));
}

/// Local fallback. Size and an optional catalog SHA-256 are checked on the staged
/// copy, so source mutations during copying cannot bypass verification.
pub fn import_local_asset(
    source: impl AsRef<Path>,
    definition: &AssetDefinition,
    destination_dir: impl AsRef<Path>,
) -> CoreResult<PathBuf> {
    fs::create_dir_all(destination_dir.as_ref())?;
    let target = target_path(destination_dir.as_ref(), definition)?;
    let _lock = AssetLock::acquire(&target)?;
    let temp = suffixed(&target, ".import.part");
    let mut input = File::open(source.as_ref())?;
    if !input.metadata()?.is_file() {
        return Err(asset_error("import source must be a regular file"));
    }
    let mut output = OpenOptions::new()
        .create_new(true)
        .write(true)
        .open(&temp)?;
    let result = (|| {
        std::io::copy(&mut input, &mut output)?;
        output.sync_all()?;
        drop(output);
        validate_file(&temp, definition, false, &AtomicBool::new(false))?;
        fs::rename(&temp, &target)?;
        Ok(target)
    })();
    if result.is_err() {
        let _ = fs::remove_file(&temp);
    }
    result
}

#[cfg(test)]
#[test]
#[ignore = "requires verified upstream model files and access to Hugging Face"]
fn resume_reazon_model_and_publish_only_after_verification() {
    let source = PathBuf::from(std::env::var_os("NIHONCO_REAZON_SMOKE_ROOT").unwrap());
    let root = crate::test_support::TempDir::new("reazon-resume");
    let variant = ReazonModelVariant::Int8;
    let definition = manifest::reazon_definition(variant);
    let options = DownloadOptions::new(root.path());
    let staging = reazon_download_dir(root.path(), variant).join("files");
    fs::create_dir_all(&staging).unwrap();
    let [encoder, decoder, joiner, tokens] = manifest::reazon_files(variant);
    for (name, _, _) in [encoder, decoder, joiner] {
        fs::copy(source.join(name), staging.join(name)).unwrap();
    }
    let partial_path = staging.join("tokens.txt.part");
    fs::write(
        &partial_path,
        &fs::read(source.join(tokens.0)).unwrap()[..1024],
    )
    .unwrap();
    let target = root.path().join(variant.asset_id());
    let partial_bytes = encoder.1 + decoder.1 + joiner.1 + 1024;
    let cancelled = AtomicBool::new(false);
    assert!(
        download_reazon_model(&definition, &options, &cancelled, false, |event| {
            assert_eq!(event.total_bytes, Some(definition.manifest.size_bytes));
            if event.stage == "downloading" {
                assert_eq!(event.downloaded_bytes, partial_bytes);
                cancelled.store(true, Ordering::Relaxed);
            }
        })
        .is_err()
    );
    assert!(!target.exists());
    assert_eq!(fs::metadata(partial_path).unwrap().len(), 1024);

    cancelled.store(false, Ordering::Relaxed);
    let mut completed = false;
    assert_eq!(
        download_reazon_model(&definition, &options, &cancelled, false, |event| {
            assert_eq!(event.total_bytes, Some(definition.manifest.size_bytes));
            assert!(event.downloaded_bytes >= partial_bytes);
            if event.stage == "complete" {
                assert_eq!(event.downloaded_bytes, definition.manifest.size_bytes);
                assert!(target.is_dir());
                completed = true;
            } else {
                assert!(!target.exists());
            }
        })
        .unwrap(),
        target
    );
    assert!(completed);
    assert_eq!(fs::read_dir(&target).unwrap().count(), 4);
    assert!(!staging.exists());
}

#[cfg(test)]
mod sanitization_tests {
    use super::*;

    #[test]
    fn github_candidates_order_deduplicates_and_preserves_non_github() {
        let got = github_candidates(
            "https://github.com/a/b/archive.zip",
            Some("https://custom/"),
            true,
        )
        .unwrap();
        assert_eq!(got[0], "https://custom/https://github.com/a/b/archive.zip");
        assert!(got.iter().any(|v| v.starts_with("https://gh-proxy.com/")));
        assert_eq!(got.last().unwrap(), "https://github.com/a/b/archive.zip");
        assert_eq!(
            github_candidates("https://huggingface.co/x", None, true).unwrap(),
            vec!["https://huggingface.co/x"]
        );
    }

    #[test]
    fn github_candidates_support_raw_source_and_disabled_mirrors() {
        let got =
            github_candidates("https://raw.githubusercontent.com/a/b/main/x", None, false).unwrap();
        assert_eq!(got, vec!["https://raw.githubusercontent.com/a/b/main/x"]);
    }

    #[test]
    fn invalid_proxy_error_does_not_echo_credentials() {
        let mut options = DownloadOptions::new(".");
        options.http_proxy = Some("http://user:secret@".into());
        let error = build_client(
            &options,
            &["https://example.invalid/model".into()],
            Duration::from_secs(1),
        )
        .unwrap_err();
        let message = error.to_string();
        assert!(message.contains("代理地址格式无效"));
        assert!(!message.contains("secret"));
    }

    #[test]
    fn request_error_does_not_echo_credentials_in_download_url() {
        let client = Client::builder().no_proxy().build().unwrap();
        let error =
            request(&client, "http://user:download-secret@127.0.0.1:1/model", 0).unwrap_err();
        assert!(!error.to_string().contains("download-secret"));
    }
}

#[cfg(test)]
mod tests;
