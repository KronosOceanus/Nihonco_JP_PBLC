//! Synchronous, platform-independent resource downloads.
//!
//! Call blocking operations from a worker thread. Cancellation is cooperative between
//! I/O operations, with a bounded request timeout. Optional package entries without
//! published checksums support local import only until the catalog is configured.

mod manifest;
pub use manifest::{
    asr_archive_definitions, builtin_asset_definitions, builtin_voice_personas, REAZON_MODEL_DIR,
    SHERPA_ONNX_VERSION, SHERPA_RUNTIME_DIR,
};

use crate::dto::{
    AssetKind, AssetManifestItem, AssetStatus, DownloadProgressEvent, VoiceSampleProgress,
    VoiceSampleStage,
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
    pub http_proxy: Option<String>,
    /// For example `https://proxy.example/`, followed by the full GitHub URL.
    pub github_proxy_prefix: Option<String>,
    pub terms_accepted: bool,
}

impl DownloadOptions {
    pub fn new(destination_dir: impl Into<PathBuf>) -> Self {
        Self {
            destination_dir: destination_dir.into(),
            http_proxy: None,
            github_proxy_prefix: None,
            terms_accepted: false,
        }
    }
}

fn asset_error(message: impl Into<String>) -> CoreError {
    CoreError::Asset(message.into())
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

/// A create-new lock serializes download/import operations targeting one asset.
struct AssetLock(PathBuf);
impl AssetLock {
    fn acquire(target: &Path) -> CoreResult<Self> {
        let path = suffixed(target, ".lock");
        OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&path)
            .map_err(|error| asset_error(format!("cannot lock asset: {error}")))?;
        Ok(Self(path))
    }
}
impl Drop for AssetLock {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.0);
    }
}

pub fn scan_assets(root: impl AsRef<Path>) -> CoreResult<Vec<AssetManifestItem>> {
    scan_definitions(root, &builtin_asset_definitions())
}

pub fn asr_archive_dir(kind: AssetKind) -> Option<&'static str> {
    match kind {
        AssetKind::ReazonSpeechModel => Some(REAZON_MODEL_DIR),
        AssetKind::SherpaOnnxRuntime => Some(SHERPA_RUNTIME_DIR),
        _ => None,
    }
}

fn regular_nonempty_file(path: &Path) -> bool {
    fs::symlink_metadata(path)
        .is_ok_and(|metadata| metadata.file_type().is_file() && metadata.len() > 0)
}

/// Returns encoder, decoder, joiner and tokens, preferring int8 for each ONNX component.
pub fn reazon_model_files(dir: &Path) -> CoreResult<[PathBuf; 4]> {
    let entries = fs::read_dir(dir)?.collect::<std::io::Result<Vec<_>>>()?;
    let find = |prefix: &str| {
        entries
            .iter()
            .filter_map(|entry| {
                let name = entry.file_name().into_string().ok()?;
                if !name.starts_with(prefix) || !name.ends_with(".onnx") {
                    return None;
                }
                let path = entry.path();
                regular_nonempty_file(&path).then_some((!name.ends_with("int8.onnx"), path))
            })
            .min()
            .map(|(_, path)| path)
            .ok_or_else(|| asset_error(format!("ReazonSpeech 模型缺少 {prefix}*.onnx")))
    };
    let tokens = dir.join("tokens.txt");
    if !regular_nonempty_file(&tokens) {
        return Err(asset_error("ReazonSpeech 模型缺少 tokens.txt"));
    }
    Ok([find("encoder")?, find("decoder")?, find("joiner")?, tokens])
}

pub fn asr_archive_is_installed(kind: AssetKind, dir: &Path) -> bool {
    if !fs::symlink_metadata(dir).is_ok_and(|metadata| metadata.file_type().is_dir()) {
        return false;
    }
    match kind {
        AssetKind::ReazonSpeechModel => reazon_model_files(dir).is_ok(),
        AssetKind::SherpaOnnxRuntime => ["sherpa-onnx-c-api.dll", "onnxruntime.dll"]
            .iter()
            .all(|name| regular_nonempty_file(&dir.join(name))),
        _ => false,
    }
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
            if let Some(dir) = asr_archive_dir(item.kind) {
                let path = root.as_ref().join(dir);
                item.status = match fs::symlink_metadata(&path) {
                    Ok(_) if asr_archive_is_installed(item.kind, &path) => AssetStatus::Installed,
                    Ok(_) => AssetStatus::Error,
                    Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                        AssetStatus::NotInstalled
                    }
                    Err(_) => AssetStatus::Error,
                };
                item.local_path = Some(path.to_string_lossy().into_owned());
                return Ok(item);
            }
            let path = target_path(root.as_ref(), definition)?;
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
        let downloaded = fs::metadata(suffixed(&target, ".part"))
            .map(|m| m.len())
            .unwrap_or(0);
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
    fs::create_dir_all(&options.destination_dir)?;
    let target = target_path(&options.destination_dir, definition)?;
    let _lock = AssetLock::acquire(&target)?;
    if asr_archive_dir(definition.manifest.kind).is_some() {
        reject_symlink(&target)?;
        if validate_file(&target, definition, true, cancelled).is_ok() {
            let size = definition.manifest.size_bytes;
            emit(progress, &definition.manifest.id, size, Some(size), "complete", None);
            return Ok(target);
        }
    }
    let part = suffixed(&target, ".part");
    reject_symlink(&part)?;
    let client = build_client(options, &definition.sources, Duration::from_secs(1800))?;
    let mut last_error = asset_error("asset has no download sources");
    for (index, source) in definition.sources.iter().enumerate() {
        check_cancelled(cancelled)?;
        if index > 0 {
            match fs::remove_file(&part) {
                Ok(()) => {}
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
                Err(error) => return Err(error.into()),
            }
        }
        let attempt =
            apply_github_proxy(source, options.github_proxy_prefix.as_deref()).and_then(|source| {
                download_from_source(
                    &client, &source, definition, &target, &part, cancelled, progress,
                )
            });
        match attempt {
            Ok(()) => return Ok(target),
            Err(error) => {
                check_cancelled(cancelled)?;
                last_error = error;
            }
        }
    }
    Err(last_error)
}

fn reject_symlink(path: &Path) -> CoreResult<()> {
    match fs::symlink_metadata(path) {
        Ok(metadata) if !metadata.file_type().is_file() => {
            Err(asset_error("asset temporary path is not a regular file"))
        }
        Ok(_) => Ok(()),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(error.into()),
    }
}

fn apply_github_proxy(source: &str, prefix: Option<&str>) -> CoreResult<String> {
    let parsed = url::Url::parse(source).map_err(|e| asset_error(e.to_string()))?;
    if matches!(
        parsed.host_str(),
        Some("github.com" | "raw.githubusercontent.com")
    ) {
        if let Some(prefix) = prefix.filter(|value| !value.is_empty()) {
            let proxy = url::Url::parse(prefix).map_err(|e| asset_error(e.to_string()))?;
            if !matches!(proxy.scheme(), "http" | "https") {
                return Err(asset_error("GitHub proxy prefix requires HTTP(S)"));
            }
            return Ok(format!("{}/{source}", prefix.trim_end_matches('/')));
        }
    }
    Ok(source.to_owned())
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
            builder.proxy(reqwest::Proxy::all(proxy).map_err(|e| asset_error(e.to_string()))?);
    }
    builder.build().map_err(|e| asset_error(e.to_string()))
}

/// Fetches one official voice sample, verifying it before publishing the cache file.
pub fn fetch_voice_sample(
    speaker: &str,
    mut options: DownloadOptions,
    mut progress: impl FnMut(&VoiceSampleProgress),
) -> CoreResult<(Vec<u8>, bool)> {
    let Some(&(_, key, size, hash)) = manifest::VOICE_SAMPLES
        .iter()
        .find(|entry| entry.0 == speaker)
    else {
        return Err(asset_error("该角色暂无官方试听"));
    };
    let source = format!("https://raw.githubusercontent.com/VOICEVOX/voicevox_blog/{}/src/assets/talk-audios/{key}-normal-001.wav", manifest::VOICE_SAMPLE_REVISION);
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
        let source = apply_github_proxy(&source, options.github_proxy_prefix.take().as_deref())?;
        let client = build_client(
            &options,
            std::slice::from_ref(&source),
            Duration::from_secs(25),
        )?;
        let mut response = client
            .get(source)
            .send()
            .and_then(Response::error_for_status)
            .map_err(|error| {
                asset_error(format!(
                    "无法拉取 VOICEVOX 官方试听：{}",
                    error.without_url()
                ))
            })?;
        let mut bytes = Vec::with_capacity(size as usize);
        let mut chunk = [0u8; 16 * 1024];
        loop {
            let count = response.read(&mut chunk)?;
            if count == 0 {
                break;
            }
            if bytes.len() + count > size as usize {
                return Err(asset_error("官方试听的响应大小不符"));
            }
            bytes.extend_from_slice(&chunk[..count]);
            downloaded = bytes.len() as u32;
            report(VoiceSampleStage::Downloading, downloaded);
        }
        if !valid(&bytes) {
            return Err(asset_error("官方试听的校验值不符"));
        }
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
        .map_err(|e| asset_error(format!("HTTP request failed: {e}")))
}

fn download_from_source<F>(
    client: &Client,
    source: &str,
    definition: &AssetDefinition,
    target: &Path,
    part: &Path,
    cancelled: &AtomicBool,
    progress: &mut F,
) -> CoreResult<()>
where
    F: FnMut(&DownloadProgressEvent),
{
    let mut offset = match fs::metadata(part) {
        Ok(metadata) => metadata.len(),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => 0,
        Err(error) => return Err(error.into()),
    };
    check_cancelled(cancelled)?;
    let mut response = request(client, source, offset)?;
    if response.status().as_u16() == 416 {
        if offset > 0 && validate_file(part, definition, true, cancelled).is_ok() {
            return commit(definition, target, part, cancelled, progress);
        }
        check_cancelled(cancelled)?;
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
            .map_err(|e| asset_error(format!("response interrupted: {e}")))?;
        if count == 0 {
            break;
        }
        check_cancelled(cancelled)?;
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
    emit(
        progress,
        &definition.manifest.id,
        downloaded,
        total,
        "verifying",
        None,
    );
    if let Err(error) = validate_file(part, definition, true, cancelled) {
        if !cancelled.load(Ordering::Relaxed) {
            fs::remove_file(part)?;
        }
        return Err(error);
    }
    commit(definition, target, part, cancelled, progress)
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
    part: &Path,
    cancelled: &AtomicBool,
    progress: &mut F,
) -> CoreResult<()>
where
    F: FnMut(&DownloadProgressEvent),
{
    check_cancelled(cancelled)?;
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
mod tests;
