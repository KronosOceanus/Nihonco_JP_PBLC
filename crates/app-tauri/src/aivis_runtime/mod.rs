//! On-demand AivisSpeech portable installation and process supervision.

mod compatibility;
mod cuda;
mod download;
mod models;
mod process;
mod provenance;

use std::collections::VecDeque;
use std::fs;
use std::io;
use std::net::TcpListener;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use nihonco_audio::tts_http::{ExternalHttpTtsConfig, ExternalHttpTtsEngine};
use nihonco_core::dto::{AivisConfig, TtsConfig, TtsProviderMode, TtsRequest};
use nihonco_core::traits::TtsEngine;
use nihonco_core::{CoreError, CoreResult};
use reqwest::Url;
use serde::Serialize;
use tauri::async_runtime::spawn_blocking;
use tokio::sync::watch;

use crate::runtime::{checked_managed_removal, remove_resource_path};

use cuda::Backend;
pub(crate) use cuda::CudaStatus;
pub(crate) use models::{managed_engine_version, preinstall_aivmx};
pub(crate) use process::engine_directory;
use process::{EngineLogs, Launch};

pub(crate) const WEBSITE: &str = "https://aivis-project.com/";
pub(crate) const RELEASES: &str = "https://github.com/Aivis-Project/AivisSpeech-Engine/releases";
const PROBE_INTERVAL: Duration = Duration::from_millis(400);
const START_TIMEOUT: Duration = Duration::from_secs(600);
const CUDA_START_TIMEOUT: Duration = Duration::from_secs(120);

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
    fallback_notice: Option<String>,
    active_backend: Option<Backend>,
    recent_logs: Vec<String>,
}

impl AivisStatus {
    pub(crate) fn is_starting(&self) -> bool {
        self.phase == AivisPhase::Starting
    }
}

#[derive(Clone, Copy, Serialize, specta::Type)]
#[serde(rename_all = "camelCase")]
pub(crate) enum AivisDownloadPhase {
    Resolving,
    Downloading,
    Extracting,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Deserialize, Serialize, specta::Type)]
#[serde(rename_all = "camelCase")]
pub(crate) enum AivisDownloadMode {
    Official,
    Compatible,
}

#[derive(Serialize, specta::Type)]
pub(crate) struct AivisInstallation {
    mode: AivisDownloadMode,
    version: String,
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
    proof_directory: Option<PathBuf>,
    cuda_assets: Option<PathBuf>,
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
    restarts: u8,
    running_since: Option<Instant>,
    retry_at: Option<Instant>,
    fallback_reason: Option<String>,
    cuda_pending: bool,
    cuda_failure: Option<String>,
    status: AivisStatus,
    pending_status: Option<VecDeque<AivisStatus>>,
    logs: EngineLogs,
    http_proxy: Option<String>,
    child: Option<(Launch, process::EngineProcess)>,
}

impl ProcessState {
    fn snapshot(&self) -> AivisStatus {
        let mut status = self.status.clone();
        status.recent_logs = self.logs.lock().unwrap().recent.iter().cloned().collect();
        status
    }

    fn stop(&mut self) {
        self.generation = self.generation.wrapping_add(1);
        self.child = None;
        self.started_automatically = false;
        self.restarts = 0;
        self.running_since = None;
        self.retry_at = None;
        self.fallback_reason = None;
        self.cuda_pending = false;
        self.cuda_failure = None;
        self.status = AivisStatus::default();
        self.logs = EngineLogs::default();
    }

    fn fail(&mut self, message: String) {
        self.retry_at = None;
        self.running_since = None;
        self.child = None;
        self.status.phase = AivisPhase::Failed;
        self.status.message = Some(self.with_fallback(message));
        self.status.version = None;
        self.status.active_backend = None;
        self.status.fallback_notice = None;
    }

    fn with_fallback(&self, message: String) -> String {
        match self.fallback_reason.as_deref() {
            Some(reason) => format!("CUDA 加速失败，回退官方 DirectML（{reason}）。{message}"),
            None => message,
        }
    }

    fn fail_start(&mut self, message: String) {
        if self.cuda_pending {
            let log_error = self.logs.lock().unwrap().cuda_error.clone();
            self.cuda_failure = Some(log_error.unwrap_or(message));
            self.child = None;
        } else {
            self.fail(message);
        }
    }

    fn child_exited(&mut self, code: u32, now: Instant) {
        let running = self.running_since.take();
        self.fail_start(format!("AivisSpeech 已退出（退出码 {code:#x}）"));
        let Some(since) = running else { return };
        if now.duration_since(since) >= Duration::from_secs(60) {
            self.restarts = 0;
        }
        if self.restarts < 2 && !self.closed {
            self.restarts += 1;
            self.retry_at = Some(now + Duration::from_secs(u64::from(self.restarts)));
            self.status.phase = AivisPhase::Starting;
            self.status.message = Some(format!(
                "配音引擎意外退出，正在自动重启（{}/2）…",
                self.restarts
            ));
        }
    }

    fn managed_port(&self) -> Option<u16> {
        self.child
            .as_ref()
            .map(|(launch, _)| launch.port)
            .or_else(|| {
                if self.status.phase != AivisPhase::Starting {
                    return None;
                }
                local_endpoint_port(self.status.endpoint.as_deref()?)
            })
    }

    fn check_child(&mut self) {
        if let Some((_, child)) = self.child.as_ref() {
            match child.exit_code() {
                Ok(None) => {}
                Ok(Some(code)) => self.child_exited(code, Instant::now()),
                Err(error) => self.fail_start(format!("无法读取 AivisSpeech 进程状态：{error}")),
            }
        }
        if self.cuda_pending && self.cuda_failure.is_none() {
            let error = self.logs.lock().unwrap().cuda_error.clone();
            if let Some(error) = error {
                self.fail_start(error);
            }
        }
    }

    fn is_current_start(&mut self, generation: u64) -> bool {
        self.check_child();
        self.generation == generation
            && self.status.phase == AivisPhase::Starting
            && self.cuda_failure.is_none()
    }

    fn ready(&mut self, version: String) {
        self.cuda_pending = false;
        self.running_since = Some(Instant::now());
        self.status.phase = AivisPhase::Running;
        self.status.version = Some(version);
        self.status.active_backend = self.logs.lock().unwrap().backend;
        self.status.message = None;
        self.status.fallback_notice = self
            .fallback_reason
            .as_ref()
            .map(|reason| format!("CUDA 加速失败，已回退官方 DirectML（{reason}）"));
    }
}

impl AivisRuntime {
    pub(crate) fn new(
        proof_directory: PathBuf,
        http_proxy: Option<String>,
        on_status: Option<StatusListener>,
    ) -> Self {
        Self {
            proof_directory: Some(proof_directory),
            on_status,
            process: Mutex::new(ProcessState {
                http_proxy,
                ..ProcessState::default()
            }),
            ..Self::default()
        }
    }

    pub(crate) fn with_cuda_assets(mut self, user_data: PathBuf) -> Self {
        self.cuda_assets = Some(user_data);
        self
    }

    pub(crate) fn inspect_cuda(&self, config: &AivisConfig) -> CudaStatus {
        CudaStatus::inspect(
            self.cuda_assets.as_deref(),
            config,
            self.status().active_backend,
        )
    }

    pub(crate) fn select_cuda_directory(&self, config: &AivisConfig) -> CoreResult<PathBuf> {
        cuda::engine_directory(self.cuda_assets.as_deref(), config)
    }

    pub(crate) fn release_cuda_pack(
        self: &Arc<Self>,
        tts: &TtsConfig,
        remove: impl FnOnce() -> CoreResult<()>,
    ) -> CoreResult<()> {
        let started = self.update_process(|state| -> CoreResult<_> {
            let automatic = state.started_automatically;
            let mut resume = false;
            if let Some((launch, child)) = &state.child {
                if launch.cuda_root.is_some() {
                    resume = !state.closed
                        && tts.mode == TtsProviderMode::ExternalHttp
                        && tts.aivis.port == launch.port
                        && endpoint_matches(tts, launch.port);
                    state.generation = state.generation.wrapping_add(1);
                    state.retry_at = None;
                    state.running_since = None;
                    child.terminate_and_wait()?;
                    state.stop();
                }
            }
            let removed = remove();
            let started = if resume {
                let reason = if removed.is_ok() {
                    "CUDA 加速包已卸载"
                } else {
                    "无法卸载 CUDA 加速包"
                };
                self.start_directml(state, &tts.aivis, automatic, 0, Some(reason.into()))
            } else {
                None
            };
            Ok((started, removed))
        })?;
        if let Some((generation, port)) = started.0 {
            let speaker = Some(tts.speaker_id);
            self.watch_child(generation, tts.aivis.clone(), speaker);
            let runtime = self.clone();
            spawn_blocking(move || runtime.wait_ready(generation, port, speaker));
        }
        started.1
    }

    fn proof_store(&self) -> CoreResult<&Path> {
        self.proof_directory
            .as_deref()
            .ok_or_else(provenance::pending)
    }

    pub(crate) fn installation(&self, directory: &Path) -> CoreResult<AivisInstallation> {
        let directory = engine_directory(directory)?;
        self.installation_at(&directory)
    }

    pub(crate) fn select_local_directory(&self, path: &Path) -> CoreResult<PathBuf> {
        let directory = engine_directory(path)?;
        compatibility::remember_local(self.proof_store()?, &directory)?;
        Ok(directory)
    }

    fn installation_at(&self, directory: &Path) -> CoreResult<AivisInstallation> {
        let store = self.proof_store()?;
        if let Some(version) = compatibility::version(store, directory)? {
            return Ok(AivisInstallation {
                mode: AivisDownloadMode::Compatible,
                version,
            });
        }
        Ok(AivisInstallation {
            mode: AivisDownloadMode::Official,
            version: provenance::verified(store, directory, || false)?.tag,
        })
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
            let port = state.managed_port().unwrap_or(tts.aivis.port);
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
                    .managed_port()
                    .is_some_and(|port| endpoint_matches(tts, port))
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
                let config = next.aivis.clone();
                let speaker = Some(next.speaker_id);
                if let Some((generation, port)) = runtime.begin_start(&config, speaker, true, None)
                {
                    spawn_blocking(move || runtime.wait_start(generation, port, speaker, &config));
                }
            }
        } else if let Some(previous) = previous {
            self.update_process(|state| {
                if let Some(port) = state.managed_port() {
                    let left_endpoint = previous.mode == TtsProviderMode::ExternalHttp
                        && (next.mode != TtsProviderMode::ExternalHttp
                            || (endpoint_matches(previous, port) && !endpoint_matches(next, port)));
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
        if let Some((generation, port)) = self.begin_start(config, warmup_speaker_id, false, None) {
            self.wait_start(generation, port, warmup_speaker_id, config)
        } else {
            self.status()
        }
    }

    fn begin_start(
        self: &Arc<Self>,
        config: &AivisConfig,
        speaker: Option<u32>,
        automatic: bool,
        retry_generation: Option<u64>,
    ) -> Option<(u64, u16)> {
        let started = self.update_process(|state| {
            if state.closed
                || (automatic && !state.pet_visible)
                || retry_generation
                    .is_some_and(|g| g != state.generation || state.retry_at.is_none())
            {
                return None;
            }
            state.check_child();
            let restarts = retry_generation.map_or(0, |_| state.restarts);
            let mut fallback = retry_generation.and(state.fallback_reason.clone());
            if config.prefer_cuda && fallback.is_none() {
                let user_data = self.cuda_assets.as_deref();
                let candidate = CudaStatus::inspect(user_data, config, None)
                    .check()
                    .and_then(|()| Launch::for_cuda(config, state.http_proxy.clone(), user_data));
                match candidate
                    .and_then(|launch| self.start_attempt(state, launch, automatic, restarts, None))
                {
                    Ok(started) => return started,
                    Err(error) => fallback = Some(error.to_string()),
                }
            }
            self.start_directml(state, config, automatic, restarts, fallback)
        });
        if let Some((generation, _)) = started {
            self.watch_child(generation, config.clone(), speaker);
        }
        started
    }

    fn start_directml(
        &self,
        state: &mut ProcessState,
        config: &AivisConfig,
        automatic: bool,
        restarts: u8,
        fallback: Option<String>,
    ) -> Option<(u64, u16)> {
        let mut config = config.clone();
        if fallback.is_some() {
            config.use_gpu = true;
        }
        let result = Launch::from_config(&config, state.http_proxy.clone()).and_then(|launch| {
            self.start_attempt(state, launch, automatic, restarts, fallback.clone())
        });
        match result {
            Ok(started) => started,
            Err(error) => {
                if state.child.is_some() {
                    state.fallback_reason = fallback;
                    state.status.message = Some(state.with_fallback(error.to_string()));
                } else {
                    state.stop();
                    state.fallback_reason = fallback;
                    state.status.endpoint = Some(endpoint(config.port));
                    state.fail(error.to_string());
                }
                None
            }
        }
    }

    fn start_attempt(
        &self,
        state: &mut ProcessState,
        launch: Launch,
        automatic: bool,
        restarts: u8,
        fallback: Option<String>,
    ) -> CoreResult<Option<(u64, u16)>> {
        if state
            .child
            .as_ref()
            .is_some_and(|(current, _)| current == &launch)
        {
            if !automatic {
                state.started_automatically = false;
            }
            state.fallback_reason = fallback;
            if state.status.phase == AivisPhase::Running {
                state.status.message = None;
                state.status.fallback_notice = state
                    .fallback_reason
                    .as_ref()
                    .map(|reason| format!("CUDA 加速失败，已回退官方 DirectML（{reason}）"));
            }
            return Ok(None);
        }
        if launch.cuda_root.is_none() {
            self.installation_at(&launch.directory)?;
        }
        // A different port can launch while the current engine is still live.
        if state
            .child
            .as_ref()
            .is_some_and(|(current, _)| current.port == launch.port)
        {
            state.stop();
        }
        let logs = EngineLogs::default();
        let port = launch.port;
        let child = (|| -> io::Result<_> {
            // Leave user-managed servers on this port alone.
            TcpListener::bind(("127.0.0.1", port))?;
            process::EngineProcess::spawn(&launch, logs.clone())
        })()
        .map_err(|error| CoreError::Tts(format!("无法启动 AivisSpeech，端口 {port}：{error}")))?;
        state.stop();
        state.restarts = restarts;
        state.status.endpoint = Some(endpoint(port));
        state.logs = logs;
        state.cuda_pending = launch.cuda_root.is_some();
        state.child = Some((launch, child));
        state.started_automatically = automatic;
        state.status.phase = AivisPhase::Starting;
        state.fallback_reason = fallback;
        if state.fallback_reason.is_some() {
            state.status.message = Some(state.with_fallback("正在启动配音引擎…".into()));
        }
        Ok(Some((state.generation, port)))
    }

    fn wait_start(
        self: &Arc<Self>,
        generation: u64,
        port: u16,
        speaker: Option<u32>,
        config: &AivisConfig,
    ) -> AivisStatus {
        let status = self.wait_ready(generation, port, speaker);
        if status.phase != AivisPhase::Starting {
            return status;
        }
        let fallback = self.update_process(|state| {
            if generation != state.generation {
                return None;
            }
            let reason = state.cuda_failure.take()?;
            state.cuda_pending = false;
            self.start_directml(
                state,
                config,
                state.started_automatically,
                state.restarts,
                Some(reason),
            )
        });
        if let Some((next, port)) = fallback {
            self.watch_child(next, config.clone(), speaker);
            self.wait_ready(next, port, speaker)
        } else {
            self.status()
        }
    }

    fn watch_child(self: &Arc<Self>, generation: u64, config: AivisConfig, speaker: Option<u32>) {
        let runtime = Arc::downgrade(self);
        tauri::async_runtime::spawn(async move {
            loop {
                tokio::time::sleep(PROBE_INTERVAL).await;
                let Some(runtime) = runtime.upgrade() else {
                    break;
                };
                let (alive, retry) = runtime.update_process(|state| {
                    if state.generation != generation {
                        return (false, None);
                    }
                    state.check_child();
                    (
                        state.child.is_some(),
                        state.retry_at.map(|at| (at, state.started_automatically)),
                    )
                });
                if alive {
                    continue;
                }
                if let Some((at, automatic)) = retry {
                    tokio::time::sleep_until(at.into()).await;
                    spawn_blocking(move || {
                        if let Some((next, port)) =
                            runtime.begin_start(&config, speaker, automatic, Some(generation))
                        {
                            runtime.wait_start(next, port, speaker, &config);
                        }
                    });
                }
                break;
            }
        });
    }

    fn wait_ready(
        &self,
        generation: u64,
        port: u16,
        warmup_speaker_id: Option<u32>,
    ) -> AivisStatus {
        let timeout = if self.process().cuda_pending {
            CUDA_START_TIMEOUT
        } else {
            START_TIMEOUT
        };
        let deadline = Instant::now() + timeout;
        let engine = ExternalHttpTtsEngine::new(ExternalHttpTtsConfig::new(endpoint(port)));
        loop {
            let attempt = Instant::now();
            let finished = self.update_process(|state| {
                if !state.is_current_start(generation) {
                    return Some(state.snapshot());
                }
                if deadline.saturating_duration_since(attempt) < PROBE_INTERVAL {
                    state.fail_start(format!(
                        "AivisSpeech 在 {} 秒内未就绪。请查看引擎日志，确认声线下载进度和网络连接。",
                        timeout.as_secs(),
                    ));
                    return Some(state.snapshot());
                }
                None
            });
            if let Some(status) = finished {
                return status;
            }
            if let Ok(engine) = &engine {
                if let Ok(version) = engine.probe_version() {
                    return self.finish_start(
                        generation,
                        version,
                        engine,
                        warmup_speaker_id,
                        deadline,
                    );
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
        deadline: Instant,
    ) -> AivisStatus {
        let cuda = self.process().cuda_pending;
        if let Some(speaker) = warmup_speaker_id.or(cuda.then_some(0)) {
            let finished = self.update_process(|state| {
                if !state.is_current_start(generation) {
                    return Some(state.snapshot());
                }
                state.status.message =
                    Some(state.with_fallback("引擎已响应，正在预热当前声线…".into()));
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
            let warmed = selected.and_then(|style_id| {
                let style_id = style_id
                    .ok_or_else(|| CoreError::Tts("AivisSpeech 未返回可预热的声线风格".into()))?;
                engine.initialize_speaker(style_id)?;
                if cuda {
                    // Some ORT/cuDNN failures surface only on the first inference.
                    engine.synthesize(&TtsRequest {
                        text: "こんにちは。".into(),
                        speaker_id: style_id,
                        speed_scale: None,
                        cloud_pitch_scale: None,
                        pitch_scale: None,
                        intonation_scale: None,
                        volume_scale: None,
                        emotion_hint: None,
                        voice_override: None,
                        expected_ruby: None,
                        use_cache: false,
                    })?;
                }
                Ok(())
            });
            if let Err(error) = warmed {
                tracing::warn!(%error, speaker, "AivisSpeech 声线预热失败");
                if cuda {
                    return self.update_process(|state| {
                        if state.is_current_start(generation) {
                            state.fail_start(format!("CUDA 声线预热失败：{error}"));
                        }
                        state.snapshot()
                    });
                }
            }
        }
        if cuda && self.process().logs.lock().unwrap().backend.is_none() {
            let wait_deadline = Instant::now()
                + Duration::from_secs(2).min(deadline.saturating_duration_since(Instant::now()));
            loop {
                if !self.update_process(|state| state.is_current_start(generation)) {
                    return self.status();
                }
                let remaining = wait_deadline.saturating_duration_since(Instant::now());
                if remaining.is_zero() {
                    break;
                }
                let logs = self.process().logs.clone();
                let _ = logs.wait_for_backend(remaining.min(Duration::from_millis(100)));
                let observed = logs.lock().unwrap().clone();
                if observed.backend.is_some() || observed.cuda_error.is_some() || observed.eof {
                    break;
                }
            }
        }
        self.update_process(|state| {
            if state.is_current_start(generation) {
                let backend = state.logs.lock().unwrap().backend;
                if cuda && backend != Some(Backend::Cuda) {
                    state.fail_start("独立引擎未确认使用 NVIDIA CUDA 执行推理".into());
                } else {
                    state.ready(version);
                }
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
                let installed = engine_directory(directory).ok();
                #[cfg(windows)]
                {
                    let gpu_dir = installed.as_deref().unwrap_or(directory);
                    process::set_gpu_preference(&gpu_dir.join("run.exe"), false);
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
                if let Some(store) = &self.proof_directory {
                    compatibility::forget(store, installed.as_deref().unwrap_or(directory));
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
}

#[cfg(test)]
mod tests {
    use std::io::Write;

    use super::process::capture_logs;
    use super::*;

    #[test]
    fn only_running_exits_retry_twice_and_stability_resets_budget() {
        let mut state = ProcessState::default();
        let now = Instant::now();
        state.child_exited(1, now);
        assert_eq!(state.status.phase, AivisPhase::Failed);
        assert!(state.retry_at.is_none());
        for attempt in 1..=3 {
            state.retry_at = None;
            state.ready("1".into());
            state.child_exited(1, Instant::now());
            if attempt <= 2 {
                assert_eq!(state.status.phase, AivisPhase::Starting);
                assert!(state.retry_at.unwrap() >= now + Duration::from_secs(attempt));
            } else {
                assert_eq!(state.status.phase, AivisPhase::Failed);
                assert!(state.retry_at.is_none());
            }
        }
        state.ready("1".into());
        state.child_exited(1, Instant::now() + Duration::from_secs(61));
        assert_eq!(state.restarts, 1);
        let generation = state.generation;
        state.stop();
        assert_ne!(state.generation, generation);
        assert!(state.retry_at.is_none());
        assert_eq!(state.restarts, 0);
    }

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
    fn explicitly_selected_local_engine_is_accepted_after_restart() {
        let root = tempfile::tempdir().unwrap();
        let store = root.path().join("proofs");
        let legacy = root.path().join("1.3.1");
        let other = root.path().join("1.3.2");
        for directory in [&legacy, &other] {
            fs::create_dir(directory).unwrap();
            fs::write(directory.join("run.exe"), b"fixture").unwrap();
        }
        let runtime = Arc::new(AivisRuntime::new(store.clone(), None, None));
        assert!(runtime.installation(&legacy).is_err());
        assert!(runtime.select_local_directory(root.path()).is_err());

        // Hold the port to detect that both startup paths passed the directory check.
        let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let port = listener.local_addr().unwrap().port();
        let mut tts = TtsConfig {
            mode: TtsProviderMode::ExternalHttp,
            external_url: Some(endpoint(port)),
            aivis: AivisConfig {
                engine_dir: Some(legacy.to_string_lossy().into_owned()),
                auto_start: true,
                port,
                ..AivisConfig::default()
            },
            ..TtsConfig::default()
        };
        let before = runtime.start(&tts.aivis, None);
        assert!(before.message.unwrap().contains("来源待核"));
        let selected = runtime.select_local_directory(&legacy).unwrap();
        tts.aivis.engine_dir = Some(selected.to_string_lossy().into_owned());
        assert_eq!(runtime.select_local_directory(&legacy).unwrap(), selected);
        let manual = runtime.start(&tts.aivis, None);
        assert_eq!(manual.endpoint, tts.external_url);
        assert!(manual.message.unwrap().contains("无法启动 AivisSpeech"));
        drop(runtime);

        let reopened = Arc::new(AivisRuntime::new(store, None, None));
        let installation = reopened.installation(&selected).unwrap();
        assert_eq!(installation.mode, AivisDownloadMode::Compatible);
        assert!(installation.version.is_empty());
        assert!(reopened.installation(&other).is_err());
        reopened.set_pet_visible(true, &tts);
        let automatic = reopened.status();
        assert_eq!(automatic.endpoint, tts.external_url);
        assert!(automatic.message.unwrap().contains("无法启动 AivisSpeech"));

        assert!(reopened.select_local_directory(&other).is_ok());
        for directory in [&legacy, &other] {
            let installation = reopened.installation(directory).unwrap();
            assert_eq!(installation.mode, AivisDownloadMode::Compatible);
        }
    }

    #[test]
    fn uninstalling_external_local_engine_forgets_compatibility_selection() {
        let root = tempfile::tempdir().unwrap();
        let store = root.path().join("proofs");
        let managed = root.path().join("managed");
        let roaming = root.path().join("roaming");
        let external = root.path().join("external");
        fs::create_dir(&external).unwrap();
        fs::write(external.join("run.exe"), b"fixture").unwrap();

        let runtime = AivisRuntime::new(store, None, None);
        let selected = runtime.select_local_directory(&external).unwrap();
        assert_eq!(
            runtime.installation(&selected).unwrap().mode,
            AivisDownloadMode::Compatible
        );

        runtime
            .uninstall(&managed, &roaming, Some(&selected), false)
            .unwrap();
        assert!(external.join("run.exe").is_file());
        assert!(runtime.installation(&selected).is_err());

        // Re-selecting restores trust; unlinking after manual removal still forgets the record.
        let selected_again = runtime.select_local_directory(&external).unwrap();
        fs::remove_dir_all(&external).unwrap();
        runtime
            .uninstall(&managed, &roaming, Some(&selected_again), false)
            .unwrap();
        fs::create_dir(&external).unwrap();
        fs::write(external.join("run.exe"), b"replacement").unwrap();
        assert!(runtime.installation(&external).is_err());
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
                PathBuf::new(),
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
            let status = runtime.finish_start(
                0,
                "1.3.0".into(),
                &engine,
                Some(configured),
                Instant::now() + Duration::from_secs(10),
            );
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
    fn failed_cuda_preflight_reports_the_missing_dependencies_and_fallback_directory() {
        let runtime = Arc::new(AivisRuntime::default());
        let status = runtime.start(
            &AivisConfig {
                prefer_cuda: true,
                ..Default::default()
            },
            None,
        );
        assert!(status.phase == AivisPhase::Failed);
        assert!(status.active_backend.is_none());
        let message = status.message.unwrap();
        assert!(message.contains("回退官方 DirectML"));
        assert!(message.contains("NVRTC 未就绪"));
        assert!(message.contains("选择引擎目录"));
    }

    #[test]
    fn cuda_startup_exit_stays_starting_until_fallback_and_never_spends_a_restart() {
        let runtime = Arc::new(AivisRuntime::default());
        {
            let mut state = runtime.process();
            state.cuda_pending = true;
            state.status.phase = AivisPhase::Starting;
            state.child_exited(7, Instant::now());
            assert_eq!(state.restarts, 0);
            assert!(state.status.phase == AivisPhase::Starting);
        }
        let status = runtime.wait_start(0, 10101, None, &AivisConfig::default());
        assert!(status.phase == AivisPhase::Failed);
        let message = status.message.unwrap();
        assert!(message.contains("回退官方 DirectML"));
        assert!(message.contains("退出码 0x7"));
        assert!(message.contains("选择引擎目录"));
    }
}
