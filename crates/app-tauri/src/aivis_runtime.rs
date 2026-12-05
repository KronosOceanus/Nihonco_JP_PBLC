//! On-demand AivisSpeech portable installation and process supervision.

use std::collections::VecDeque;
use std::fs;
use std::io::{self, Read, Write};
use std::net::TcpListener;
use std::path::{Component, Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use nihonco_audio::tts_http::{ExternalHttpTtsConfig, ExternalHttpTtsEngine};
use nihonco_core::dto::{AivisConfig, NetworkConfig, TtsConfig, TtsProviderMode};
use nihonco_core::traits::TtsEngine;
use nihonco_core::{CoreError, CoreResult};
use reqwest::{Client, Url};
use serde::{Deserialize, Serialize};
use sevenz_rust2::{ArchiveReader, Password};
use sha2::{Digest, Sha256};
use tauri::async_runtime::spawn_blocking;
use tokio::io::{AsyncSeekExt, AsyncWriteExt};
use tokio::sync::watch;

use crate::runtime::{checked_managed_removal, remove_resource_path};

pub(crate) const WEBSITE: &str = "https://aivis-project.com/";
pub(crate) const RELEASES: &str = "https://github.com/Aivis-Project/AivisSpeech-Engine/releases";
const REPOSITORY: &str = "/Aivis-Project/AivisSpeech-Engine/releases";
const RELEASE_API: &str =
    "https://api.github.com/repos/Aivis-Project/AivisSpeech-Engine/releases/latest";
const PORTABLE_PREFIX: &str = "AivisSpeech-Engine-Windows-x64-";
const PROBE_INTERVAL: Duration = Duration::from_millis(400);
const START_TIMEOUT: Duration = Duration::from_secs(600);
#[cfg(any(windows, test))]
const RECENT_LOG_LINES: usize = 40;
type EngineLogs = Arc<Mutex<VecDeque<String>>>;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, specta::Type)]
#[serde(rename_all = "camelCase")]
pub(crate) enum AivisPhase {
    #[default]
    Stopped,
    Starting,
    Running,
    Failed,
}

#[derive(Clone, Default, PartialEq, Serialize, specta::Type)]
#[serde(rename_all = "camelCase")]
pub(crate) struct AivisStatus {
    phase: AivisPhase,
    endpoint: Option<String>,
    version: Option<String>,
    message: Option<String>,
    recent_logs: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct Launch {
    directory: PathBuf,
    port: u16,
    use_gpu: bool,
    http_proxy: Option<String>,
}

#[cfg(any(windows, test))]
fn capture_logs(mut reader: impl Read, logs: &EngineLogs) {
    let mut chunk = [0; 4096];
    let mut line = Vec::new();
    let push_line = |line: &mut Vec<u8>| {
        let decoded = String::from_utf8_lossy(line);
        let text = decoded.trim();
        if !text.is_empty() {
            let mut logs = logs.lock().unwrap();
            if logs.len() == RECENT_LOG_LINES {
                logs.pop_front();
            }
            logs.push_back(text.to_owned());
        }
        line.clear();
    };
    loop {
        match reader.read(&mut chunk) {
            Ok(0) => break,
            Ok(count) => {
                for &byte in &chunk[..count] {
                    if matches!(byte, b'\r' | b'\n') {
                        push_line(&mut line);
                    } else if line.len() < chunk.len() {
                        line.push(byte);
                    }
                }
            }
            Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
            Err(_) => break,
        }
    }
    push_line(&mut line);
}

impl Launch {
    fn from_config(config: &AivisConfig, http_proxy: Option<String>) -> CoreResult<Self> {
        if config.port == 0 {
            return Err(CoreError::InvalidInput("AivisSpeech 端口须大于 0".into()));
        }
        let directory = config.engine_dir.as_deref().ok_or_else(|| {
            CoreError::InvalidInput("请先下载 AivisSpeech 便携版或选择引擎目录".into())
        })?;
        Ok(Self {
            directory: engine_directory(Path::new(directory))?,
            port: config.port,
            use_gpu: config.use_gpu,
            http_proxy,
        })
    }

    fn args(&self) -> Vec<String> {
        let mut args = vec![
            "--host".into(),
            "127.0.0.1".into(),
            "--port".into(),
            self.port.to_string(),
            "--output_log_utf8".into(),
        ];
        if self.use_gpu {
            args.push("--use_gpu".into());
        }
        args
    }
}

pub(crate) fn preinstall_aivmx(roaming_data: &Path, source: &Path) -> CoreResult<()> {
    if !source
        .extension()
        .is_some_and(|ext| ext.eq_ignore_ascii_case("aivmx"))
    {
        return Err(CoreError::InvalidInput("请选择存在的 .aivmx 文件".into()));
    }
    let mut model = fs::File::open(source)?;
    let metadata = model.metadata()?;
    if !metadata.is_file() || metadata.len() == 0 {
        return Err(CoreError::InvalidInput("请选择非空的 .aivmx 文件".into()));
    }
    // AivisSpeech Engine 1.3.0 run.py uses get_save_dir() / "Models".
    let directory = roaming_data.join("AivisSpeech-Engine").join("Models");
    fs::create_dir_all(&directory)?;
    let destination = directory
        .join(source.file_name().unwrap())
        .with_extension("aivmx");
    if destination
        .canonicalize()
        .is_ok_and(|path| source.canonicalize().is_ok_and(|source| path == source))
    {
        return Ok(());
    }
    // Publish only a complete file, so a concurrent engine scan cannot load a partial model.
    let mut staging = tempfile::NamedTempFile::new_in(directory)?;
    io::copy(&mut model, &mut staging)?;
    staging.as_file().sync_all()?;
    staging.persist_noclobber(&destination).map_err(|error| {
        if error.error.kind() == io::ErrorKind::AlreadyExists {
            CoreError::InvalidInput(format!("已存在同名声线文件：{}", destination.display()))
        } else {
            error.error.into()
        }
    })?;
    Ok(())
}

pub(crate) fn engine_directory(path: &Path) -> CoreResult<PathBuf> {
    for candidate in [
        path.to_path_buf(),
        path.join("Windows-x64"),
        path.join("AivisSpeech-Engine"),
    ] {
        if candidate.join("run.exe").is_file() {
            return Ok(candidate.canonicalize()?);
        }
    }
    Err(CoreError::InvalidInput(format!(
        "所选目录缺少 run.exe：{}",
        path.display()
    )))
}

pub(crate) fn managed_engine_version(root: &Path, directory: &Path) -> CoreResult<Option<PathBuf>> {
    let Some(base) = root.parent() else {
        return Ok(None);
    };
    if !checked_managed_removal(base, root)? {
        return Ok(None);
    }
    let root = root.canonicalize()?;
    let directory = match directory.canonicalize() {
        Ok(path) => path,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error.into()),
    };
    let Some(Component::Normal(version)) = directory
        .strip_prefix(&root)
        .ok()
        .and_then(|path| path.components().next())
    else {
        return Ok(None);
    };
    let version = root.join(version);
    checked_managed_removal(&root, &version)?;
    Ok(Some(version))
}

fn endpoint(port: u16) -> String {
    format!("http://127.0.0.1:{port}")
}

pub(crate) fn local_endpoint_port(value: &str) -> Option<u16> {
    let url = Url::parse(value.trim()).ok()?;
    if url.scheme() == "http"
        && matches!(url.host_str(), Some("127.0.0.1" | "localhost" | "[::1]"))
        && url.username().is_empty()
        && url.password().is_none()
        && url.path() == "/"
        && url.query().is_none()
        && url.fragment().is_none()
    {
        url.port_or_known_default()
    } else {
        None
    }
}

pub(crate) fn auto_start(tts: &TtsConfig) -> bool {
    tts.mode == TtsProviderMode::ExternalHttp
        && tts.aivis.auto_start
        && endpoint_matches(tts, tts.aivis.port)
}

fn endpoint_matches(tts: &TtsConfig, port: u16) -> bool {
    // The supervised executable listens only on IPv4.
    tts.external_url.as_deref().is_some_and(|url| {
        local_endpoint_port(url) == Some(port)
            && Url::parse(url).is_ok_and(|url| url.host_str() != Some("[::1]"))
    })
}

type StatusListener = Box<dyn Fn(AivisStatus) + Send + Sync>;

#[derive(Default)]
pub(crate) struct AivisRuntime {
    process: Mutex<ProcessState>,
    on_status: Option<StatusListener>,
    download: Mutex<Option<watch::Sender<bool>>>,
}

#[derive(Default)]
struct ProcessState {
    generation: u64,
    closed: bool,
    pet_visible: bool,
    started_automatically: bool,
    status: AivisStatus,
    pending_status: Option<VecDeque<AivisStatus>>,
    logs: EngineLogs,
    http_proxy: Option<String>,
    child: Option<(Launch, process::EngineProcess)>,
}

impl ProcessState {
    fn snapshot(&self) -> AivisStatus {
        let mut status = self.status.clone();
        status.recent_logs = self.logs.lock().unwrap().iter().cloned().collect();
        status
    }

    fn stop(&mut self) {
        self.generation = self.generation.wrapping_add(1);
        self.child = None;
        self.started_automatically = false;
        self.status = AivisStatus::default();
        self.logs = EngineLogs::default();
    }

    fn fail(&mut self, message: String) {
        self.child = None;
        self.status.phase = AivisPhase::Failed;
        self.status.message = Some(message);
        self.status.version = None;
    }

    fn check_child(&mut self) {
        if let Some((_, child)) = self.child.as_ref() {
            match child.exit_code() {
                Ok(None) => {}
                Ok(Some(code)) => self.fail(format!("AivisSpeech 已退出（退出码 {code:#x}）")),
                Err(error) => self.fail(format!("无法读取 AivisSpeech 进程状态：{error}")),
            }
        }
    }

    fn is_current_start(&mut self, generation: u64) -> bool {
        self.check_child();
        self.generation == generation && self.status.phase == AivisPhase::Starting
    }

    fn ready(&mut self, version: String) {
        self.status.phase = AivisPhase::Running;
        self.status.version = Some(version);
        self.status.message = None;
    }
}

impl AivisRuntime {
    pub(crate) fn new(http_proxy: Option<String>, on_status: Option<StatusListener>) -> Self {
        Self {
            on_status,
            process: Mutex::new(ProcessState {
                http_proxy,
                ..ProcessState::default()
            }),
            ..Self::default()
        }
    }

    pub(crate) fn set_http_proxy(&self, http_proxy: Option<String>) {
        self.process().http_proxy = http_proxy;
    }

    fn process(&self) -> MutexGuard<'_, ProcessState> {
        self.process
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    fn update_process<T>(&self, update: impl FnOnce(&mut ProcessState) -> T) -> T {
        let mut state = self.process();
        let Some(notify) = &self.on_status else {
            return update(&mut state);
        };
        let previous = state.status.clone();
        let result = update(&mut state);
        if previous == state.status {
            return result;
        }
        let mut status = state.snapshot();
        if let Some(pending) = state.pending_status.as_mut() {
            pending.push_back(status);
            return result;
        }
        // Deliver transitions in order even when the readiness worker and UI update concurrently.
        state.pending_status = Some(VecDeque::new());
        drop(state);
        loop {
            notify(status);
            let mut state = self.process();
            if let Some(next) = state.pending_status.as_mut().and_then(VecDeque::pop_front) {
                status = next;
            } else {
                state.pending_status = None;
                break;
            }
        }
        result
    }

    pub(crate) fn status(&self) -> AivisStatus {
        self.update_process(|state| {
            state.check_child();
            state.snapshot()
        })
    }

    pub(crate) fn is_starting_for_tts(&self, tts: &TtsConfig) -> bool {
        if tts.mode != TtsProviderMode::ExternalHttp {
            return false;
        }
        self.update_process(|state| {
            state.check_child();
            let port = state
                .child
                .as_ref()
                .map_or(tts.aivis.port, |(launch, _)| launch.port);
            state.status.phase == AivisPhase::Starting && endpoint_matches(tts, port)
        })
    }

    pub(crate) fn stop(&self) -> AivisStatus {
        self.update_process(|state| {
            state.stop();
            state.snapshot()
        })
    }

    pub(crate) fn shutdown(&self) {
        self.update_process(|state| {
            state.closed = true;
            state.stop();
        });
        self.cancel_download();
    }

    pub(crate) fn set_pet_visible(self: &Arc<Self>, visible: bool, tts: &TtsConfig) {
        let changed = self.update_process(|state| {
            if state.pet_visible == visible {
                return false;
            }
            state.pet_visible = visible;
            if !visible
                && auto_start(tts)
                && state
                    .child
                    .as_ref()
                    .is_some_and(|(launch, _)| endpoint_matches(tts, launch.port))
            {
                state.stop();
            }
            true
        });
        if changed && visible {
            self.reconcile(None, tts);
        }
    }

    pub(crate) fn reconcile(self: &Arc<Self>, previous: Option<&TtsConfig>, next: &TtsConfig) {
        if auto_start(next) {
            let changed = previous.is_none_or(|old| !auto_start(old) || old.aivis != next.aivis);
            if changed {
                let runtime = self.clone();
                if let Some((generation, port, speaker)) =
                    runtime.begin_start(&next.aivis, Some(next.speaker_id), true)
                {
                    spawn_blocking(move || runtime.wait_ready(generation, port, speaker));
                }
            }
        } else if let Some(previous) = previous {
            self.update_process(|state| {
                if let Some((launch, _)) = state.child.as_ref() {
                    let left_endpoint = previous.mode == TtsProviderMode::ExternalHttp
                        && (next.mode != TtsProviderMode::ExternalHttp
                            || (endpoint_matches(previous, launch.port)
                                && !endpoint_matches(next, launch.port)));
                    if left_endpoint || (auto_start(previous) && state.started_automatically) {
                        state.stop();
                    }
                }
            });
        }
    }

    pub(crate) fn start(
        self: &Arc<Self>,
        config: &AivisConfig,
        warmup_speaker_id: Option<u32>,
    ) -> AivisStatus {
        if let Some((generation, port, speaker)) =
            self.begin_start(config, warmup_speaker_id, false)
        {
            self.wait_ready(generation, port, speaker)
        } else {
            self.status()
        }
    }

    fn begin_start(
        self: &Arc<Self>,
        config: &AivisConfig,
        warmup_speaker_id: Option<u32>,
        automatic: bool,
    ) -> Option<(u64, u16, Option<u32>)> {
        let started = self.update_process(|state| {
            if state.closed || (automatic && !state.pet_visible) {
                return None;
            }
            state.check_child();
            let launch = match Launch::from_config(config, state.http_proxy.clone()) {
                Ok(launch) => launch,
                Err(error) if state.child.is_none() => {
                    state.stop();
                    state.fail(error.to_string());
                    return None;
                }
                // Keep a working engine when a new directory selection is invalid.
                Err(_) => return None,
            };
            if state
                .child
                .as_ref()
                .is_some_and(|(current, _)| current == &launch)
            {
                if !automatic {
                    state.started_automatically = false;
                }
                return None;
            }
            state.stop();
            state.status.endpoint = Some(endpoint(launch.port));
            let process = (|| -> io::Result<_> {
                // A user-managed server on this port belongs to the user, so leave it alone.
                TcpListener::bind(("127.0.0.1", launch.port))?;
                process::EngineProcess::spawn(&launch, state.logs.clone())
            })();
            match process {
                Ok(child) => {
                    let port = launch.port;
                    state.child = Some((launch, child));
                    state.started_automatically = automatic;
                    state.status.phase = AivisPhase::Starting;
                    Some((state.generation, port, warmup_speaker_id))
                }
                Err(error) => {
                    state.fail(format!(
                        "无法启动 AivisSpeech，端口 {}：{error}",
                        launch.port
                    ));
                    None
                }
            }
        });
        if let Some((generation, _, _)) = started {
            self.watch_child(generation);
        }
        started
    }

    fn watch_child(self: &Arc<Self>, generation: u64) {
        let runtime = Arc::downgrade(self);
        tauri::async_runtime::spawn(async move {
            loop {
                tokio::time::sleep(PROBE_INTERVAL).await;
                let Some(runtime) = runtime.upgrade() else {
                    break;
                };
                let alive = runtime.update_process(|state| {
                    if state.generation != generation {
                        return false;
                    }
                    state.check_child();
                    state.child.is_some()
                });
                if !alive {
                    break;
                }
            }
        });
    }

    fn wait_ready(
        &self,
        generation: u64,
        port: u16,
        warmup_speaker_id: Option<u32>,
    ) -> AivisStatus {
        let deadline = Instant::now() + START_TIMEOUT;
        let engine = ExternalHttpTtsEngine::new(ExternalHttpTtsConfig::new(endpoint(port)));
        loop {
            let attempt = Instant::now();
            let finished = self.update_process(|state| {
                state.check_child();
                if state.generation != generation || state.status.phase != AivisPhase::Starting {
                    return Some(state.snapshot());
                }
                if deadline.saturating_duration_since(attempt) < PROBE_INTERVAL {
                    state.fail(
                        "AivisSpeech 在 600 秒内未就绪。请查看引擎日志，确认声线下载进度和网络连接。".into(),
                    );
                    return Some(state.snapshot());
                }
                None
            });
            if let Some(status) = finished {
                return status;
            }
            if let Ok(engine) = &engine {
                if let Ok(version) = engine.probe_version() {
                    return self.finish_start(generation, version, engine, warmup_speaker_id);
                }
            }
            std::thread::sleep(PROBE_INTERVAL.saturating_sub(attempt.elapsed()));
        }
    }

    fn finish_start(
        &self,
        generation: u64,
        version: String,
        engine: &ExternalHttpTtsEngine,
        warmup_speaker_id: Option<u32>,
    ) -> AivisStatus {
        if let Some(speaker) = warmup_speaker_id {
            let finished = self.update_process(|state| {
                if !state.is_current_start(generation) {
                    return Some(state.snapshot());
                }
                state.status.message = Some("引擎已响应，正在预热当前声线…".into());
                None
            });
            if let Some(status) = finished {
                return status;
            }
            let selected = engine.list_speakers().map(|speakers| {
                let styles = || speakers.iter().flat_map(|speaker| &speaker.styles);
                if styles().any(|style| style.id == speaker) {
                    Some(speaker)
                } else {
                    styles().next().map(|style| style.id)
                }
            });
            // The catalog request can outlive this startup attempt.
            if let Some(status) = self.update_process(|state| {
                (!state.is_current_start(generation)).then(|| state.snapshot())
            }) {
                return status;
            }
            match selected {
                Ok(Some(style_id)) => {
                    if let Err(error) = engine.initialize_speaker(style_id) {
                        tracing::warn!(%error, style_id, "AivisSpeech 声线预热失败");
                    }
                }
                Ok(None) => tracing::warn!(speaker, "AivisSpeech 未返回可预热的声线风格"),
                Err(error) => tracing::warn!(%error, speaker, "AivisSpeech 无法查询预热声线"),
            }
        }
        self.update_process(|state| {
            if state.is_current_start(generation) {
                state.ready(version);
            }
            state.snapshot()
        })
    }

    pub(crate) fn uninstall(
        &self,
        root: &Path,
        roaming: &Path,
        directory: Option<&Path>,
        clear_user_cache: bool,
    ) -> CoreResult<()> {
        let download = self.download.lock().unwrap();
        if download.is_some() {
            return Err(CoreError::Asset(
                "AivisSpeech 正在下载，请先取消下载".into(),
            ));
        }
        self.update_process(|state| {
            if let Some((launch, child)) = &state.child {
                child.terminate_and_wait()?;
                #[cfg(windows)]
                process::set_gpu_preference(&launch.directory.join("run.exe"), false);
                #[cfg(not(windows))]
                let _ = launch;
            }
            state.stop();
            if let Some(directory) = directory {
                #[cfg(windows)]
                {
                    let installed =
                        engine_directory(directory).unwrap_or_else(|_| directory.to_path_buf());
                    process::set_gpu_preference(&installed.join("run.exe"), false);
                }
                if let Some(version) = managed_engine_version(root, directory)? {
                    remove_resource_path(&version)?;
                    match fs::remove_dir(root) {
                        Ok(()) => {}
                        Err(error)
                            if matches!(
                                error.kind(),
                                io::ErrorKind::DirectoryNotEmpty | io::ErrorKind::NotFound
                            ) => {}
                        Err(error) => return Err(error.into()),
                    }
                }
            }
            if clear_user_cache {
                let cache = roaming.join("AivisSpeech-Engine");
                let paths = [cache.join("BertModelCaches"), cache.join("Models")];
                for path in &paths {
                    checked_managed_removal(roaming, path)?;
                }
                for path in &paths {
                    remove_resource_path(path)?;
                }
            }
            Ok(())
        })
    }

    pub(crate) fn cancel_download(&self) {
        if let Some(cancel) = self.download.lock().unwrap().as_ref() {
            cancel.send_replace(true);
        }
    }

    pub(crate) async fn download(
        &self,
        root: &Path,
        network: NetworkConfig,
        progress: impl Fn(AivisDownloadProgress) + Send + Sync,
    ) -> CoreResult<PathBuf> {
        if !cfg!(all(windows, target_arch = "x86_64")) {
            return Err(download_error("官方便携包需要 Windows x64"));
        }
        let (sender, mut cancel) = watch::channel(false);
        {
            let mut task = self.download.lock().unwrap();
            if task.is_some() {
                return Err(download_error("AivisSpeech 下载已在进行中"));
            }
            *task = Some(sender);
        }
        let _cleanup = DownloadGuard(&self.download);
        progress(AivisDownloadProgress::new(
            AivisDownloadPhase::Resolving,
            0,
            None,
        ));
        let (release, client) = tokio::select! {
            biased;
            _ = cancel.changed() => return Err(download_error("AivisSpeech 下载已取消")),
            release = latest_release(&network) => release?,
        };

        fs::create_dir_all(root)?;
        let destination = root.join(&release.tag);
        if let Ok(path) = engine_directory(&destination) {
            return Ok(path);
        }
        let stage = tempfile::Builder::new()
            .prefix(".aivis-download-")
            .tempdir_in(root)?;
        let archive_path = stage.path().join("portable.archive");
        let archive = tokio::select! {
            biased;
            _ = cancel.changed() => return Err(download_error("AivisSpeech 下载已取消")),
            archive = download_parts(&client, &network, &release, &archive_path, &progress) => archive?,
        };

        progress(AivisDownloadProgress::new(
            AivisDownloadPhase::Extracting,
            archive,
            Some(archive),
        ));
        spawn_blocking(move || {
            let extract = stage.path().join("engine");
            extract_archive(&archive_path, &extract, release.zip, &cancel)?;
            let directory = engine_directory(&extract)?;
            if *cancel.borrow() {
                return Err(download_error("AivisSpeech 下载已取消"));
            }
            // Publish only a validated portable tree, on the same volume as the staging directory.
            if let Err(error) = fs::rename(directory, &destination) {
                if let Ok(path) = engine_directory(&destination) {
                    return Ok(path);
                }
                return Err(error.into());
            }
            engine_directory(&destination)
        })
        .await
        .map_err(download_error)?
    }
}

struct DownloadGuard<'a>(&'a Mutex<Option<watch::Sender<bool>>>);

impl Drop for DownloadGuard<'_> {
    fn drop(&mut self) {
        self.0.lock().unwrap().take();
    }
}

#[derive(Clone, Copy, Serialize, specta::Type)]
#[serde(rename_all = "camelCase")]
pub(crate) enum AivisDownloadPhase {
    Resolving,
    Downloading,
    Extracting,
}

#[derive(Clone, Serialize, specta::Type)]
#[serde(rename_all = "camelCase")]
pub(crate) struct AivisDownloadProgress {
    phase: AivisDownloadPhase,
    #[specta(type = f64)]
    downloaded_bytes: u64,
    #[specta(type = Option<f64>)]
    total_bytes: Option<u64>,
}

impl AivisDownloadProgress {
    fn new(phase: AivisDownloadPhase, downloaded_bytes: u64, total_bytes: Option<u64>) -> Self {
        Self {
            phase,
            downloaded_bytes,
            total_bytes,
        }
    }
}

#[derive(Deserialize)]
struct ReleaseResponse {
    tag_name: String,
    assets: Vec<ReleaseAsset>,
}

#[derive(Deserialize)]
struct ReleaseAsset {
    name: String,
    size: Option<u64>,
    digest: Option<String>,
}

struct PortableRelease {
    tag: String,
    parts: Vec<ReleaseAsset>,
    zip: bool,
}

impl PortableRelease {
    fn from_assets(tag: String, assets: Vec<ReleaseAsset>) -> CoreResult<Self> {
        if tag.is_empty()
            || tag.starts_with('.')
            || !tag
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b".-_".contains(&b))
        {
            return Err(download_error("无效的 AivisSpeech Release 版本"));
        }
        let prefix = format!("{PORTABLE_PREFIX}{tag}");
        let zip_name = format!("{prefix}.zip");
        let sevenz_name = format!("{prefix}.7z");
        let split_prefix = format!("{sevenz_name}.");
        let mut parts: Vec<_> = assets
            .into_iter()
            .filter(|asset| {
                asset.name == zip_name
                    || asset.name == sevenz_name
                    || asset.name.strip_prefix(&split_prefix).is_some_and(|part| {
                        part.len() == 3 && part.bytes().all(|b| b.is_ascii_digit())
                    })
            })
            .collect();
        parts.sort_by(|left, right| left.name.cmp(&right.name));
        if let Some(index) = parts
            .iter()
            .position(|asset| asset.name == zip_name || asset.name == sevenz_name)
        {
            parts = vec![parts.remove(index)];
        } else if parts
            .iter()
            .enumerate()
            .any(|(index, part)| part.name != format!("{split_prefix}{:03}", index + 1))
        {
            return Err(download_error("AivisSpeech 官方便携包分卷不齐"));
        }
        let first = parts
            .first()
            .ok_or_else(|| download_error("官方 Release 中没有 Windows x64 便携包"))?;
        let zip = first.name == zip_name;
        Ok(Self { tag, parts, zip })
    }
}

enum GithubError {
    Network(reqwest::Error),
    Local(CoreError),
}

impl From<reqwest::Error> for GithubError {
    fn from(error: reqwest::Error) -> Self {
        Self::Network(error)
    }
}

impl From<io::Error> for GithubError {
    fn from(error: io::Error) -> Self {
        Self::Local(error.into())
    }
}

fn github_connection_error(error: reqwest::Error) -> CoreError {
    let reason = if let Some(status) = error.status() {
        format!("HTTP {status}")
    } else if error.is_timeout() {
        "请求超时".into()
    } else if error.is_connect() {
        "网络连接或 TLS 握手失败".into()
    } else {
        "网络响应中断".into()
    };
    CoreError::AssetNetwork(format!(
        "连接 GitHub 失败（{reason}），请检查网络或代理设置后重试。"
    ))
}

const GITHUB_BACKOFF: [Duration; 2] = [Duration::from_secs(1), Duration::from_secs(2)];

async fn retry_github_error(
    error: reqwest::Error,
    delays: &mut std::array::IntoIter<Duration, 2>,
) -> CoreResult<()> {
    let retryable = error.status().map_or_else(
        || error.is_connect() || error.is_timeout() || error.is_body() || error.is_request(),
        |status| status.is_server_error() || matches!(status.as_u16(), 408 | 429),
    );
    if let Some(delay) = delays.next().filter(|_| retryable) {
        // The download supervisor also listens for cancellation during this backoff.
        tokio::time::sleep(delay).await;
        Ok(())
    } else {
        Err(github_connection_error(error))
    }
}

async fn github_bytes(client: &Client, url: &str) -> CoreResult<Vec<u8>> {
    let mut delays = GITHUB_BACKOFF.into_iter();
    loop {
        let attempt: reqwest::Result<_> = async {
            client
                .get(url)
                .send()
                .await?
                .error_for_status()?
                .bytes()
                .await
        }
        .await;
        match attempt {
            Ok(bytes) => return Ok(bytes.to_vec()),
            Err(error) => retry_github_error(error, &mut delays).await?,
        }
    }
}

async fn latest_release(network: &NetworkConfig) -> CoreResult<(PortableRelease, Client)> {
    let mut client = Client::builder()
        .user_agent("Nihonco-AivisSpeech")
        .connect_timeout(Duration::from_secs(15))
        .read_timeout(Duration::from_secs(30));
    if let Some(proxy) = &network.http_proxy {
        client = client.proxy(reqwest::Proxy::all(proxy).map_err(|_| {
            CoreError::AssetNetwork("GitHub 下载代理地址无效，请检查网络或代理设置。".into())
        })?);
    }
    let client = client.build().map_err(github_connection_error)?;
    let api = github_bytes(&client, RELEASE_API).await;
    if let Ok(bytes) = api {
        let data: ReleaseResponse = serde_json::from_slice(&bytes)?;
        return Ok((
            PortableRelease::from_assets(data.tag_name, data.assets)?,
            client,
        ));
    }

    // The public REST API shares an unauthenticated rate limit across a proxy's users.
    let latest = github_page(&client, network, &format!("{RELEASES}/latest")).await?;
    let expanded_prefix = format!("{RELEASES}/expanded_assets/");
    let tag = latest
        .split_once(&format!("src=\"{expanded_prefix}"))
        .and_then(|(_, rest)| rest.split('"').next())
        .filter(|tag| {
            !tag.is_empty()
                && tag
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b".-_".contains(&b))
        })
        .ok_or_else(|| download_error("无法识别 AivisSpeech 最新 Release 版本"))?;
    let expanded = github_page(&client, network, &format!("{expanded_prefix}{tag}")).await?;
    let assets = release_assets_from_html(&expanded, tag);
    Ok((PortableRelease::from_assets(tag.into(), assets)?, client))
}

fn release_assets_from_html(html: &str, tag: &str) -> Vec<ReleaseAsset> {
    let link_prefix = format!("{REPOSITORY}/download/{tag}/");
    html.split("</li>")
        .filter_map(|row| {
            let (_, link) = row.split_once(&format!("href=\"{link_prefix}"))?;
            let name = link.split('"').next()?.to_string();
            let digest = row
                .split_once("sha256:")
                .and_then(|(_, rest)| rest.get(..64))
                .filter(|value| value.bytes().all(|b| b.is_ascii_hexdigit()))
                .map(|value| format!("sha256:{value}"));
            Some(ReleaseAsset {
                name,
                size: None,
                digest,
            })
        })
        .collect()
}

async fn github_page(client: &Client, network: &NetworkConfig, url: &str) -> CoreResult<String> {
    let bytes = match github_bytes(client, url).await {
        Err(_) if network.github_proxy_prefix.is_some() => {
            github_bytes(client, &github_url(network, url)).await?
        }
        result => result?,
    };
    Ok(String::from_utf8_lossy(&bytes).into_owned())
}

fn github_url(network: &NetworkConfig, url: &str) -> String {
    network.github_proxy_prefix.as_ref().map_or_else(
        || url.to_owned(),
        |prefix| format!("{}/{url}", prefix.trim_end_matches('/')),
    )
}

async fn download_parts(
    client: &Client,
    network: &NetworkConfig,
    release: &PortableRelease,
    archive_path: &Path,
    progress: &impl Fn(AivisDownloadProgress),
) -> CoreResult<u64> {
    let mut file = tokio::fs::File::create(archive_path).await?;
    let mut downloaded = 0;
    let mut last_update = Instant::now();
    let total = release
        .parts
        .iter()
        .map(|part| part.size)
        .sum::<Option<u64>>();
    progress(AivisDownloadProgress::new(
        AivisDownloadPhase::Downloading,
        0,
        total,
    ));
    for part in &release.parts {
        let source = format!("{RELEASES}/download/{}/{}", release.tag, part.name);
        let url = github_url(network, &source);
        let mut delays = GITHUB_BACKOFF.into_iter();
        let (received, part_total) = loop {
            let attempt = async {
                let mut response = client.get(&url).send().await?.error_for_status()?;
                // Restart only this part after an interrupted response.
                file.set_len(downloaded).await?;
                file.seek(io::SeekFrom::Start(downloaded)).await?;
                let expected = part.size.or_else(|| response.content_length());
                let part_total =
                    total.or_else(|| (release.parts.len() == 1).then_some(expected).flatten());
                let mut hasher = Sha256::new();
                let mut received = 0;
                while let Some(chunk) = response.chunk().await? {
                    file.write_all(&chunk).await?;
                    hasher.update(&chunk);
                    received += chunk.len() as u64;
                    if last_update.elapsed() >= Duration::from_millis(200) {
                        progress(AivisDownloadProgress::new(
                            AivisDownloadPhase::Downloading,
                            downloaded + received,
                            part_total,
                        ));
                        last_update = Instant::now();
                    }
                }
                let digest = format!("sha256:{}", hex::encode(hasher.finalize()));
                if received == 0
                    || expected.is_some_and(|size| size != received)
                    || part
                        .digest
                        .as_ref()
                        .is_some_and(|expected| !expected.eq_ignore_ascii_case(&digest))
                {
                    return Err(GithubError::Local(download_error(format!(
                        "AivisSpeech 文件校验失败：{}",
                        part.name
                    ))));
                }
                Ok((received, part_total))
            }
            .await;
            match attempt {
                Ok(value) => break value,
                Err(GithubError::Local(error)) => return Err(error),
                Err(GithubError::Network(error)) => retry_github_error(error, &mut delays).await?,
            }
        };
        downloaded += received;
        progress(AivisDownloadProgress::new(
            AivisDownloadPhase::Downloading,
            downloaded,
            part_total,
        ));
    }
    file.flush().await?;
    Ok(downloaded)
}

fn extract_archive(
    archive: &Path,
    root: &Path,
    zip: bool,
    cancel: &watch::Receiver<bool>,
) -> CoreResult<()> {
    fs::create_dir_all(root)?;
    if zip {
        let mut archive = zip::ZipArchive::new(fs::File::open(archive)?).map_err(download_error)?;
        for index in 0..archive.len() {
            let mut entry = archive.by_index(index).map_err(download_error)?;
            let name = entry.name().to_owned();
            let directory = entry.is_dir();
            extract_entry(root, &name, directory, &mut entry, cancel)?;
        }
    } else {
        let mut reader = ArchiveReader::open(archive, Password::empty()).map_err(download_error)?;
        reader.set_thread_count(2);
        reader
            .for_each_entries(|entry, data| {
                extract_entry(root, &entry.name, entry.is_directory, data, cancel)?;
                Ok(true)
            })
            .map_err(download_error)?;
    }
    Ok(())
}

fn extract_entry(
    root: &Path,
    name: &str,
    directory: bool,
    data: &mut dyn Read,
    cancel: &watch::Receiver<bool>,
) -> io::Result<()> {
    if *cancel.borrow() {
        return Err(io::Error::other("AivisSpeech 下载已取消"));
    }
    let name = name.replace('\\', "/");
    let path = Path::new(&name);
    if name.is_empty()
        || name.contains(':')
        || path.components().any(|part| match part {
            Component::Normal(part) => part.to_string_lossy().ends_with(['.', ' ']),
            _ => true,
        })
    {
        return Err(io::Error::other(format!("无效的便携包路径：{name}")));
    }
    let target = root.join(path);
    if directory {
        return fs::create_dir_all(target);
    }
    if let Some(parent) = target.parent() {
        fs::create_dir_all(parent)?;
    }
    let mut output = fs::OpenOptions::new()
        .create_new(true)
        .write(true)
        .open(target)?;
    let mut buffer = [0; 64 * 1024];
    loop {
        if *cancel.borrow() {
            return Err(io::Error::other("AivisSpeech 下载已取消"));
        }
        let len = data.read(&mut buffer)?;
        if len == 0 {
            return Ok(());
        }
        output.write_all(&buffer[..len])?;
    }
}

fn download_error(error: impl std::fmt::Display) -> CoreError {
    CoreError::Asset(error.to_string())
}

#[cfg(windows)]
mod process {
    use std::ffi::OsString;
    use std::io;
    use std::mem::{size_of, size_of_val};
    use std::os::windows::ffi::OsStrExt;
    use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
    use std::path::Path;
    use std::ptr::{null, null_mut};

    use windows_sys::Win32::Foundation::{
        DuplicateHandle, DUPLICATE_SAME_ACCESS, ERROR_FILE_NOT_FOUND, ERROR_SUCCESS, HANDLE,
        WAIT_OBJECT_0, WAIT_TIMEOUT,
    };
    use windows_sys::Win32::System::JobObjects::{
        CreateJobObjectW, JobObjectBasicAccountingInformation, JobObjectExtendedLimitInformation,
        QueryInformationJobObject, SetInformationJobObject, TerminateJobObject,
        JOBOBJECT_BASIC_ACCOUNTING_INFORMATION, JOBOBJECT_EXTENDED_LIMIT_INFORMATION,
        JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
    };
    use windows_sys::Win32::System::Registry::{
        RegDeleteKeyValueW, RegSetKeyValueW, HKEY_CURRENT_USER, REG_SZ,
    };
    use windows_sys::Win32::System::Threading::{
        CreateProcessW, DeleteProcThreadAttributeList, GetCurrentProcess, GetExitCodeProcess,
        InitializeProcThreadAttributeList, UpdateProcThreadAttribute, WaitForSingleObject,
        CREATE_NO_WINDOW, CREATE_UNICODE_ENVIRONMENT, EXTENDED_STARTUPINFO_PRESENT,
        LPPROC_THREAD_ATTRIBUTE_LIST, PROCESS_INFORMATION, PROC_THREAD_ATTRIBUTE_HANDLE_LIST,
        PROC_THREAD_ATTRIBUTE_JOB_LIST, STARTF_USESTDHANDLES, STARTUPINFOEXW,
    };

    use super::{capture_logs, EngineLogs, Launch};

    fn standard_win32_path(path: &Path) -> Option<Vec<u16>> {
        const SEPARATOR: u16 = b'\\' as u16;
        const VERBATIM: &[u16] = &[b'\\' as u16, b'\\' as u16, b'?' as u16, SEPARATOR];
        let wide: Vec<_> = path.as_os_str().encode_wide().collect();
        let verbatim_unc: Vec<_> = r"\\?\UNC\".encode_utf16().collect();
        let ordinary = if let Some(tail) = wide.strip_prefix(verbatim_unc.as_slice()) {
            [SEPARATOR, SEPARATOR]
                .into_iter()
                .chain(tail.iter().copied())
                .collect()
        } else if let Some(tail) = wide.strip_prefix(VERBATIM) {
            tail.to_vec()
        } else {
            wide
        };
        if ordinary.len() >= 260 {
            return None;
        }
        let (tail, unc) = match ordinary.as_slice() {
            [SEPARATOR, SEPARATOR, tail @ ..] => (tail, true),
            [drive, colon, SEPARATOR, tail @ ..]
                if u8::try_from(*drive).is_ok_and(|drive| drive.is_ascii_alphabetic())
                    && *colon == b':' as u16 =>
            {
                (tail, false)
            }
            _ => return None,
        };
        let mut segments = tail.split(|unit| *unit == SEPARATOR);
        if unc && segments.clone().nth(2).is_none() {
            return None;
        }
        if !segments.all(standard_win32_segment) {
            return None;
        }
        Some(ordinary)
    }

    fn standard_win32_segment(segment: &[u16]) -> bool {
        let Some(&last) = segment.last() else {
            return false;
        };
        if last == b'.' as u16 || last == b' ' as u16 {
            return false;
        }
        if segment
            .iter()
            .any(|&unit| unit < 32 || (unit < 128 && b"\"*/:<>?|".contains(&(unit as u8))))
        {
            return false;
        }
        // Ordinary Win32 paths interpret reserved DOS names as devices, even with an extension.
        let stem = segment
            .split(|unit| *unit == b'.' as u16)
            .next()
            .unwrap_or_default();
        let name = String::from_utf16_lossy(stem)
            .trim_end_matches(' ')
            .to_ascii_uppercase();
        if matches!(
            name.as_str(),
            "CON" | "PRN" | "AUX" | "NUL" | "CONIN$" | "CONOUT$"
        ) {
            return false;
        }
        !name
            .strip_prefix("COM")
            .or_else(|| name.strip_prefix("LPT"))
            .is_some_and(|number| {
                matches!(
                    number,
                    "1" | "2" | "3" | "4" | "5" | "6" | "7" | "8" | "9" | "¹" | "²" | "³"
                )
            })
    }

    // This same NUL-terminated path is used for DXGI's registry lookup and CreateProcessW.
    fn executable_path(executable: &Path) -> Vec<u16> {
        let executable = executable
            .canonicalize()
            .unwrap_or_else(|_| executable.to_path_buf());
        let mut path = standard_win32_path(&executable)
            .unwrap_or_else(|| executable.as_os_str().encode_wide().collect());
        path.push(0);
        path
    }

    pub(super) fn set_gpu_preference(executable: &Path, high_performance: bool) {
        write_gpu_preference(&executable_path(executable), high_performance);
    }

    fn write_gpu_preference(name: &[u16], high_performance: bool) {
        let key: Vec<_> = r"Software\Microsoft\DirectX\UserGpuPreferences"
            .encode_utf16()
            .chain([0])
            .collect();
        let preference: Vec<_> = "GpuPreference=2;".encode_utf16().chain([0]).collect();
        // SAFETY: All strings include the terminating NUL and the data size is in bytes.
        let status = unsafe {
            if high_performance {
                RegSetKeyValueW(
                    HKEY_CURRENT_USER,
                    key.as_ptr(),
                    name.as_ptr(),
                    REG_SZ,
                    preference.as_ptr().cast(),
                    (preference.len() * size_of::<u16>()) as u32,
                )
            } else {
                RegDeleteKeyValueW(HKEY_CURRENT_USER, key.as_ptr(), name.as_ptr())
            }
        };
        if status != ERROR_SUCCESS && (high_performance || status != ERROR_FILE_NOT_FOUND) {
            tracing::warn!(status, path = %String::from_utf16_lossy(&name[..name.len() - 1]), "无法更新 AivisSpeech GPU 首选项");
        }
    }

    fn environment(http_proxy: Option<&str>) -> Vec<u16> {
        let mut variables: Vec<_> = std::env::vars_os().collect();
        let mut set = |name: &str, value: &str| {
            variables.retain(|(key, _)| !key.eq_ignore_ascii_case(name));
            variables.push((OsString::from(name), OsString::from(value)));
        };
        set("HF_ENDPOINT", "https://hf-mirror.com");
        set("HF_HUB_DISABLE_SYMLINKS_WARNING", "1");
        set("NO_PROXY", "127.0.0.1,localhost,::1");
        set("PYTHONUNBUFFERED", "1");
        set("PYTHONIOENCODING", "utf-8");
        if let Some(proxy) = http_proxy
            .map(str::trim)
            .filter(|proxy| !proxy.is_empty() && !proxy.contains('\0'))
        {
            set("HTTP_PROXY", proxy);
            set("HTTPS_PROXY", proxy);
        }
        variables.sort_by_cached_key(|(key, _)| key.to_string_lossy().to_uppercase());
        let mut block = Vec::new();
        for (name, value) in variables {
            block.extend(
                name.encode_wide()
                    .chain([b'=' as u16])
                    .chain(value.encode_wide())
                    .chain([0]),
            );
        }
        block.push(0);
        block
    }

    fn inheritable(handle: &impl AsRawHandle) -> io::Result<OwnedHandle> {
        let mut duplicate = null_mut();
        // SAFETY: The handle is live and DuplicateHandle writes one owned handle on success.
        unsafe {
            let current = GetCurrentProcess();
            if DuplicateHandle(
                current,
                handle.as_raw_handle(),
                current,
                &mut duplicate,
                0,
                1,
                DUPLICATE_SAME_ACCESS,
            ) == 0
            {
                return Err(io::Error::last_os_error());
            }
            Ok(OwnedHandle::from_raw_handle(duplicate))
        }
    }

    struct Attributes {
        list: LPPROC_THREAD_ATTRIBUTE_LIST,
        // Aligned storage owned by this attribute list.
        _storage: Vec<usize>,
    }

    impl Attributes {
        fn new() -> io::Result<Self> {
            let mut bytes = 0;
            // SAFETY: The null first call only queries the required buffer size.
            unsafe { InitializeProcThreadAttributeList(null_mut(), 2, 0, &mut bytes) };
            let mut storage = vec![0usize; bytes.div_ceil(size_of::<usize>())];
            let list = storage.as_mut_ptr().cast();
            // SAFETY: Storage is aligned, writable and sized by the preceding query.
            if unsafe { InitializeProcThreadAttributeList(list, 2, 0, &mut bytes) } == 0 {
                return Err(io::Error::last_os_error());
            }
            Ok(Self {
                list,
                _storage: storage,
            })
        }

        // Attribute data and its handles must outlive the list.
        unsafe fn set(&self, attribute: u32, handles: &[HANDLE]) -> io::Result<()> {
            if unsafe {
                UpdateProcThreadAttribute(
                    self.list,
                    0,
                    attribute as usize,
                    handles.as_ptr().cast(),
                    size_of_val(handles),
                    null_mut(),
                    null(),
                )
            } == 0
            {
                return Err(io::Error::last_os_error());
            }
            Ok(())
        }
    }

    impl Drop for Attributes {
        fn drop(&mut self) {
            // SAFETY: The list is initialized and the backing storage is still live.
            unsafe { DeleteProcThreadAttributeList(self.list) };
        }
    }

    pub(super) struct EngineProcess {
        job: Option<OwnedHandle>,
        process: OwnedHandle,
    }

    impl EngineProcess {
        pub(super) fn spawn(launch: &Launch, logs: EngineLogs) -> io::Result<Self> {
            let application = executable_path(&launch.directory.join("run.exe"));
            write_gpu_preference(&application, launch.use_gpu);
            Self::spawn_exe(
                &application,
                &launch.directory,
                &launch.args().join(" "),
                launch.http_proxy.as_deref(),
                logs,
            )
        }

        fn spawn_exe(
            application: &[u16],
            directory: &Path,
            args: &str,
            http_proxy: Option<&str>,
            logs: EngineLogs,
        ) -> io::Result<Self> {
            // SAFETY: Null security attributes create a non-inheritable handle.
            let handle = unsafe { CreateJobObjectW(null(), null()) };
            if handle.is_null() {
                return Err(io::Error::last_os_error());
            }
            // SAFETY: CreateJobObjectW returned a new non-null handle that we own.
            let job = unsafe { OwnedHandle::from_raw_handle(handle) };
            let mut limits = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
            limits.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
            // SAFETY: limits has the layout required by JobObjectExtendedLimitInformation.
            if unsafe {
                SetInformationJobObject(
                    handle,
                    JobObjectExtendedLimitInformation,
                    (&limits as *const JOBOBJECT_EXTENDED_LIMIT_INFORMATION).cast(),
                    size_of_val(&limits) as u32,
                )
            } == 0
            {
                return Err(io::Error::last_os_error());
            }
            let (reader, writer) = io::pipe()?;
            let output = inheritable(&writer)?;
            drop(writer);
            let input = inheritable(&std::fs::File::open("NUL")?)?;
            let jobs = [handle];
            let stdio = [input.as_raw_handle(), output.as_raw_handle()];
            let attributes = Attributes::new()?;
            // SAFETY: The arrays and their handles outlive the attribute list.
            unsafe {
                attributes.set(PROC_THREAD_ATTRIBUTE_JOB_LIST, &jobs)?;
                attributes.set(PROC_THREAD_ATTRIBUTE_HANDLE_LIST, &stdio)?;
            }

            // Build argv[0] from the same UTF-16 path as lpApplicationName. The remaining arguments are generated
            // from the TCP port and fixed flags above, and contain no user-provided text.
            let mut command = vec![b'"' as u16];
            command.extend_from_slice(&application[..application.len() - 1]);
            command.extend("\" ".encode_utf16().chain(args.encode_utf16()).chain([0]));
            let directory: Vec<u16> = directory.as_os_str().encode_wide().chain([0]).collect();
            let mut info = PROCESS_INFORMATION::default();
            let mut startup = STARTUPINFOEXW::default();
            startup.StartupInfo.cb = size_of::<STARTUPINFOEXW>() as u32;
            startup.StartupInfo.dwFlags = STARTF_USESTDHANDLES;
            startup.StartupInfo.hStdInput = stdio[0];
            startup.StartupInfo.hStdOutput = stdio[1];
            startup.StartupInfo.hStdError = stdio[1];
            startup.lpAttributeList = attributes.list;
            let env = environment(http_proxy);
            // SAFETY: All input buffers are NUL-terminated, the command buffer is writable, and
            // the attribute list and output structure remain valid for the call.
            if unsafe {
                CreateProcessW(
                    application.as_ptr(),
                    command.as_mut_ptr(),
                    null(),
                    null(),
                    1,
                    CREATE_NO_WINDOW | CREATE_UNICODE_ENVIRONMENT | EXTENDED_STARTUPINFO_PRESENT,
                    env.as_ptr().cast(),
                    directory.as_ptr(),
                    &startup.StartupInfo,
                    &mut info,
                )
            } == 0
            {
                return Err(io::Error::last_os_error());
            }
            // SAFETY: Both handles are returned to the caller by a successful CreateProcessW.
            let engine = unsafe {
                drop(OwnedHandle::from_raw_handle(info.hThread));
                Self {
                    job: Some(job),
                    process: OwnedHandle::from_raw_handle(info.hProcess),
                }
            };
            drop(attributes);
            drop(output);
            std::thread::Builder::new()
                .name("aivis-engine-logs".into())
                .spawn(move || capture_logs(reader, &logs))?;
            Ok(engine)
        }

        pub(super) fn terminate_and_wait(&self) -> io::Result<()> {
            let Some(job) = self.job.as_ref() else {
                return Ok(());
            };
            let job = job.as_raw_handle();
            // SAFETY: The job is still owned and terminating it includes all descendants.
            if unsafe { TerminateJobObject(job, 1) } == 0 {
                return Err(io::Error::last_os_error());
            }
            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
            loop {
                let mut accounting = JOBOBJECT_BASIC_ACCOUNTING_INFORMATION::default();
                // SAFETY: The output buffer has the layout and length for this information class.
                if unsafe {
                    QueryInformationJobObject(
                        job,
                        JobObjectBasicAccountingInformation,
                        (&mut accounting as *mut JOBOBJECT_BASIC_ACCOUNTING_INFORMATION).cast(),
                        size_of_val(&accounting) as u32,
                        null_mut(),
                    )
                } == 0
                {
                    return Err(io::Error::last_os_error());
                }
                if accounting.ActiveProcesses == 0 {
                    return Ok(());
                }
                if std::time::Instant::now() >= deadline {
                    return Err(io::Error::new(
                        io::ErrorKind::TimedOut,
                        "AivisSpeech 进程仍未退出",
                    ));
                }
                std::thread::sleep(std::time::Duration::from_millis(20));
            }
        }

        pub(super) fn exit_code(&self) -> io::Result<Option<u32>> {
            // SAFETY: The owned process handle has SYNCHRONIZE and query rights.
            match unsafe { WaitForSingleObject(self.process.as_raw_handle(), 0) } {
                WAIT_TIMEOUT => Ok(None),
                WAIT_OBJECT_0 => {
                    let mut code = 0;
                    // SAFETY: The returned exit code is stored in a valid u32.
                    if unsafe { GetExitCodeProcess(self.process.as_raw_handle(), &mut code) } == 0 {
                        return Err(io::Error::last_os_error());
                    }
                    Ok(Some(code))
                }
                _ => Err(io::Error::last_os_error()),
            }
        }
    }

    impl Drop for EngineProcess {
        fn drop(&mut self) {
            // Wait for descendants as well as the root process before releasing the job.
            let _ = self.terminate_and_wait();
            drop(self.job.take());
            // SAFETY: The process handle remains owned throughout the bounded wait.
            unsafe { WaitForSingleObject(self.process.as_raw_handle(), 2000) };
        }
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        #[test]
        fn gpu_registry_and_create_process_share_standard_windows_paths() {
            for (input, expected) in [
                (
                    r"\\?\C:\Users\test\aivis-engine\1.3.1\run.exe",
                    r"C:\Users\test\aivis-engine\1.3.1\run.exe",
                ),
                (r"\\?\UNC\server\share\run.exe", r"\\server\share\run.exe"),
            ] {
                let value = executable_path(Path::new(input));
                assert_eq!(value.last(), Some(&0));
                assert_eq!(
                    String::from_utf16(&value[..value.len() - 1]).unwrap(),
                    expected
                );
            }
        }

        #[test]
        fn executable_path_keeps_verbatim_paths_that_win32_would_change() {
            let long = format!(r"\\?\C:\{}\run.exe", "x".repeat(249));
            for input in [
                long.as_str(),
                r"\\?\C:\aivis \run.exe",
                r"\\?\C:\aivis\run.exe.",
                r"\\?\C:\aivis\run.exe ",
                r"\\?\C:\aivis\.\run.exe",
                r"\\?\C:\aivis\..\run.exe",
                r"\\?\C:\aivis\NUL.exe",
            ] {
                let path = Path::new(input);
                assert!(standard_win32_path(path).is_none(), "{input}");
                assert_eq!(
                    executable_path(path),
                    input.encode_utf16().chain([0]).collect::<Vec<_>>()
                );
            }
        }

        #[test]
        fn closing_the_job_terminates_a_live_windows_process() {
            let directory = std::env::current_exe().unwrap();
            let logs = EngineLogs::default();
            let child = EngineProcess::spawn_exe(
                &executable_path(&directory),
                directory.parent().unwrap(),
                "--nocapture --ignored --exact aivis_runtime::process::tests::job_child",
                Some("http://127.0.0.1:3128"),
                logs.clone(),
            )
            .unwrap();
            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
            loop {
                let lines = logs.lock().unwrap();
                if lines.iter().any(|line| line == "stderr: 启动中") {
                    assert!(lines.iter().any(|line| line == "stdout: 代理已设置"));
                    break;
                }
                assert!(
                    std::time::Instant::now() < deadline,
                    "child logs: {lines:?}"
                );
                drop(lines);
                std::thread::sleep(std::time::Duration::from_millis(20));
            }
            assert_eq!(child.exit_code().unwrap(), None);
            let process = child.process.try_clone().unwrap();
            drop(child);
            // SAFETY: process is an owned duplicate, valid after EngineProcess is dropped.
            assert_eq!(
                unsafe { WaitForSingleObject(process.as_raw_handle(), 1000) },
                WAIT_OBJECT_0
            );
        }

        #[test]
        #[ignore = "subprocess fixture for closing_the_job_terminates_a_live_windows_process"]
        fn job_child() {
            assert_eq!(
                std::env::var("HF_ENDPOINT").unwrap(),
                "https://hf-mirror.com"
            );
            assert_eq!(
                std::env::var("HF_HUB_DISABLE_SYMLINKS_WARNING").unwrap(),
                "1"
            );
            assert_eq!(
                std::env::var("NO_PROXY").unwrap(),
                "127.0.0.1,localhost,::1"
            );
            for key in ["HTTP_PROXY", "HTTPS_PROXY"] {
                assert_eq!(std::env::var(key).unwrap(), "http://127.0.0.1:3128");
            }
            println!("stdout: 代理已设置");
            eprintln!("stderr: 启动中");
            std::thread::sleep(std::time::Duration::from_secs(30));
        }
    }
}

#[cfg(not(windows))]
mod process {
    use std::io;

    use super::{EngineLogs, Launch};

    pub(super) struct EngineProcess;

    impl EngineProcess {
        pub(super) fn spawn(launch: &Launch, _logs: EngineLogs) -> io::Result<Self> {
            let _ = launch.args();
            Err(io::Error::new(
                io::ErrorKind::Unsupported,
                "AivisSpeech 便携版托管需要 Windows",
            ))
        }

        pub(super) fn exit_code(&self) -> io::Result<Option<u32>> {
            Ok(None)
        }

        pub(super) fn terminate_and_wait(&self) -> io::Result<()> {
            Ok(())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn recent_logs_keep_the_latest_forty_lines_in_failure_status() {
        let runtime = AivisRuntime::default();
        let input = (0..45)
            .map(|index| format!("日志 {index}"))
            .collect::<Vec<_>>()
            .join("\r");
        {
            let mut state = runtime.process();
            capture_logs(input.as_bytes(), &state.logs);
            state.fail("startup failed".into());
        }
        let logs = runtime.status().recent_logs;
        assert_eq!(logs.len(), 40);
        assert_eq!(logs.first().map(String::as_str), Some("日志 5"));
        assert_eq!(logs.last().map(String::as_str), Some("日志 44"));
        assert!(runtime.stop().recent_logs.is_empty());
    }

    #[test]
    fn preinstalls_models_in_roaming_directory_without_overwriting() {
        let source = tempfile::tempdir().unwrap();
        let roaming = tempfile::tempdir().unwrap();
        let file = source.path().join("Voice.AIVMX");
        fs::write(&file, b"model file").unwrap();
        preinstall_aivmx(roaming.path(), &file).unwrap();
        let installed = roaming.path().join("AivisSpeech-Engine/Models/Voice.aivmx");
        assert_eq!(fs::read(&installed).unwrap(), b"model file");
        preinstall_aivmx(roaming.path(), &installed).unwrap();
        fs::write(&file, b"different model").unwrap();
        assert!(preinstall_aivmx(roaming.path(), &file).is_err());
        assert_eq!(fs::read(&installed).unwrap(), b"model file");
        assert_eq!(
            fs::read_dir(installed.parent().unwrap()).unwrap().count(),
            1
        );
    }

    #[test]
    fn detects_run_exe_in_the_selected_directory_or_its_engine_folder() {
        let root = tempfile::tempdir().unwrap();
        assert!(engine_directory(root.path()).is_err());
        for name in ["Windows-x64", "AivisSpeech-Engine"] {
            let parent = root.path().join(format!("parent-{name}"));
            let nested = parent.join(name);
            fs::create_dir_all(&nested).unwrap();
            fs::write(nested.join("run.exe"), []).unwrap();
            let expected = nested.canonicalize().unwrap();
            assert_eq!(engine_directory(&parent).unwrap(), expected);
            assert_eq!(engine_directory(&nested).unwrap(), expected);
        }
    }

    #[test]
    fn constructs_loopback_launch_arguments_with_optional_gpu() {
        let mut launch = Launch {
            directory: PathBuf::new(),
            port: 10103,
            use_gpu: false,
            http_proxy: None,
        };
        assert_eq!(
            launch.args(),
            [
                "--host",
                "127.0.0.1",
                "--port",
                "10103",
                "--output_log_utf8"
            ]
        );
        launch.use_gpu = true;
        assert_eq!(
            launch.args(),
            [
                "--host",
                "127.0.0.1",
                "--port",
                "10103",
                "--output_log_utf8",
                "--use_gpu"
            ]
        );
    }

    #[test]
    fn auto_start_only_applies_to_the_configured_external_endpoint() {
        let mut tts = TtsConfig {
            external_url: Some("http://localhost:10101/".into()),
            ..TtsConfig::default()
        };
        tts.aivis.auto_start = true;
        assert!(!auto_start(&tts));
        tts.mode = TtsProviderMode::ExternalHttp;
        assert!(auto_start(&tts));
        tts.external_url = Some("http://127.0.0.1:50021".into());
        assert!(!auto_start(&tts));
        tts.external_url = Some("http://[::1]:10101".into());
        assert!(!auto_start(&tts));
        tts.external_url = Some(endpoint(tts.aivis.port));
        tts.aivis.auto_start = false;
        assert!(!auto_start(&tts));
    }

    #[test]
    fn startup_guard_only_matches_external_tts_at_the_managed_endpoint() {
        let runtime = AivisRuntime::default();
        let mut tts = TtsConfig {
            external_url: Some(endpoint(10101)),
            ..TtsConfig::default()
        };
        runtime.process().status.phase = AivisPhase::Starting;
        assert!(!runtime.is_starting_for_tts(&tts));
        tts.mode = TtsProviderMode::ExternalHttp;
        assert!(runtime.is_starting_for_tts(&tts));
        for url in [
            "http://127.0.0.1:50021",
            "https://example.com:10101",
            "http://[::1]:10101",
        ] {
            tts.external_url = Some(url.into());
            assert!(!runtime.is_starting_for_tts(&tts));
        }
        tts.external_url = Some(endpoint(10101));
        runtime.process().ready("1.3.1".into());
        assert!(!runtime.is_starting_for_tts(&tts));
    }

    #[test]
    fn tracks_failure_and_ignores_start_after_shutdown() {
        let runtime = Arc::new(AivisRuntime::default());
        assert_eq!(runtime.status().phase, AivisPhase::Stopped);
        assert_eq!(
            runtime.start(&AivisConfig::default(), None).phase,
            AivisPhase::Failed
        );
        assert_eq!(runtime.stop().phase, AivisPhase::Stopped);
        runtime.shutdown();
        assert_eq!(
            runtime.start(&AivisConfig::default(), None).phase,
            AivisPhase::Stopped
        );
    }

    #[test]
    fn status_listener_runs_unlocked_and_delivers_transitions_in_order() {
        let events = Arc::new(Mutex::new(Vec::new()));
        let collected = events.clone();
        let runtime = Arc::new_cyclic(|runtime: &std::sync::Weak<AivisRuntime>| {
            let runtime = runtime.clone();
            AivisRuntime::new(
                None,
                Some(Box::new(move |status| {
                    let runtime = runtime.upgrade().unwrap();
                    assert!(runtime.process.try_lock().is_ok());
                    collected.lock().unwrap().push(status.phase);
                    if status.phase == AivisPhase::Failed {
                        runtime.stop();
                    }
                })),
            )
        });

        runtime.start(&AivisConfig::default(), None);
        assert_eq!(
            *events.lock().unwrap(),
            [AivisPhase::Failed, AivisPhase::Stopped]
        );
    }

    #[test]
    fn warmup_uses_a_style_id_and_catalog_or_init_failure_still_allows_startup() {
        use std::io::{BufRead, BufReader};

        let catalog = r#"[
            {"name":"Empty","speaker_uuid":"ignored","styles":[]},
            {"name":"First","speaker_uuid":"00000000-0000-0000-0000-000000000001",
             "styles":[{"id":888,"name":"Normal"},{"id":999,"name":"Soft"}]}
        ]"#;
        for (configured, catalog_status, expected, init_status) in [
            (2, 200, Some(888), 200),
            (999, 200, Some(999), 200),
            (2, 200, Some(888), 500),
            (2, 500, None, 200),
        ] {
            let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
            let port = listener.local_addr().unwrap().port();
            listener.set_nonblocking(true).unwrap();
            let server = std::thread::spawn(move || {
                let deadline = Instant::now() + Duration::from_secs(5);
                let mut replies = vec![("GET /speakers".into(), catalog_status, catalog)];
                if let Some(style) = expected {
                    replies.push((
                        format!("POST /initialize_speaker?speaker={style}"),
                        init_status,
                        "",
                    ));
                }
                for (request, status, body) in replies {
                    let mut stream = loop {
                        match listener.accept() {
                            Ok((stream, _)) => break stream,
                            Err(error) if error.kind() == io::ErrorKind::WouldBlock => {
                                assert!(Instant::now() < deadline, "missing {request}");
                                std::thread::sleep(Duration::from_millis(5));
                            }
                            Err(error) => panic!("accept failed: {error}"),
                        }
                    };
                    stream.set_nonblocking(false).unwrap();
                    stream
                        .set_read_timeout(Some(Duration::from_secs(3)))
                        .unwrap();
                    let mut reader = BufReader::new(&mut stream);
                    let mut line = String::new();
                    reader.read_line(&mut line).unwrap();
                    assert_eq!(line.trim_end(), format!("{request} HTTP/1.1"));
                    while line != "\r\n" {
                        line.clear();
                        assert_ne!(reader.read_line(&mut line).unwrap(), 0);
                    }
                    write!(stream, "HTTP/1.1 {status} Mock\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len()).unwrap();
                }
            });
            let runtime = AivisRuntime::default();
            runtime.process().status.phase = AivisPhase::Starting;
            let mut config = ExternalHttpTtsConfig::new(endpoint(port));
            config.timeout_secs = 3;
            let engine = ExternalHttpTtsEngine::new(config).unwrap();
            let status = runtime.finish_start(0, "1.3.0".into(), &engine, Some(configured));
            server.join().unwrap();
            assert_eq!(status.phase, AivisPhase::Running);
            assert_eq!(status.version.as_deref(), Some("1.3.0"));
        }
    }

    #[test]
    fn stop_invalidates_readiness_from_a_previous_generation() {
        let runtime = AivisRuntime::default();
        {
            let mut state = runtime.process();
            state.status.phase = AivisPhase::Starting;
            state.ready("1.3.0".into());
            assert_eq!(state.status.phase, AivisPhase::Running);
        }
        let previous_generation = runtime.process().generation;
        runtime.stop();
        assert_eq!(
            runtime.wait_ready(previous_generation, 10101, None).phase,
            AivisPhase::Stopped
        );
        assert!(runtime.status().version.is_none());
    }

    #[test]
    fn selects_and_orders_official_portable_archive_parts() {
        let tag = "1.3.0";
        let prefix = format!("{PORTABLE_PREFIX}{tag}.7z");
        let html = format!(
            "<li><a href=\"{REPOSITORY}/download/{tag}/{prefix}.002\"></a></li>\
             <li><a href=\"{REPOSITORY}/download/{tag}/{prefix}.txt\"></a></li>\
             <li><a href=\"{REPOSITORY}/download/{tag}/{prefix}.001\"></a>sha256:{}</li>",
            "ab".repeat(32),
        );
        let release =
            PortableRelease::from_assets(tag.into(), release_assets_from_html(&html, tag)).unwrap();
        assert!(!release.zip);
        assert_eq!(release.parts.len(), 2);
        assert_eq!(release.parts[0].name, format!("{prefix}.001"));
        assert_eq!(
            release.parts[0].digest.as_deref(),
            Some(&*format!("sha256:{}", "ab".repeat(32)))
        );
        assert!(PortableRelease::from_assets(
            tag.into(),
            release_assets_from_html(&html[..html.find("</li>").unwrap()], tag)
        )
        .is_err());
    }

    #[test]
    fn extraction_keeps_paths_inside_staging_and_observes_cancellation() {
        let root = tempfile::tempdir().unwrap();
        let (sender, cancel) = watch::channel(false);
        assert!(extract_entry(root.path(), "../run.exe", false, &mut &b"x"[..], &cancel).is_err());
        assert!(extract_entry(
            root.path(),
            "run.exe:stream",
            false,
            &mut &b"x"[..],
            &cancel
        )
        .is_err());
        extract_entry(
            root.path(),
            "AivisSpeech-Engine/run.exe",
            false,
            &mut &b"x"[..],
            &cancel,
        )
        .unwrap();
        assert!(engine_directory(root.path()).is_ok());
        sender.send_replace(true);
        assert!(extract_entry(root.path(), "another.exe", false, &mut &b"x"[..], &cancel).is_err());
    }
}
