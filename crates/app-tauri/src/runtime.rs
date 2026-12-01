use std::collections::{hash_map::Entry, HashMap};
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use nihonco_audio::asr_whisper::{WhisperConfig, WhisperDynamicEngine};
use nihonco_audio::mic::NativeMicRecorder;
use nihonco_audio::tokenizer::LinderaTokenizer;
use nihonco_audio::tts_http::{ExternalHttpTtsConfig, ExternalHttpTtsEngine};
use nihonco_audio::tts_voicevox::{VoicevoxConfig, VoicevoxCoreEngine};
use nihonco_core::assets::{self, AssetDefinition};
use nihonco_core::config;
use nihonco_core::dto::{
    AppConfig, AppHealth, AsrBackendInfo, AsrBackendPreference, AsrOptions, AsrResult, AssetKind,
    AssetManifestItem, AssetStatus, SpeakerInfo, TtsConfig, TtsProviderMode, TtsRequest,
};
use nihonco_core::service::{MockAsrEngine, MockTokenizer, MockTtsEngine};
use nihonco_core::storage::SqliteStudyStore;
use nihonco_core::traits::{AsrEngine, Tokenizer, TtsEngine};
use nihonco_core::{CoreError, CoreResult, CoreService};
use tauri::{App, Manager};

#[cfg(test)]
mod tests;

const WHISPER_MODEL: &str = "ggml-small-q5_1.bin";
const DEFAULT_AVATAR_FRAME_RATES: [u32; 2] = [60, 30];

pub struct AppState {
    pub core: Arc<CoreService>,
    pub mic: Arc<NativeMicRecorder>,
    config_path: PathBuf,
    config_write: Mutex<()>,
    runtime_root: PathBuf,
    user_data: PathBuf,
    downloads: Arc<Mutex<HashMap<String, Arc<AtomicBool>>>>,
    avatar_frame_rates_path: PathBuf,
    avatar_frame_rates: Mutex<[u32; 2]>,
    tts_idle_secs: Arc<AtomicU32>,
    tokenizer_ready: bool,
}

impl AppState {
    pub fn new(app: &App) -> Result<Self, Box<dyn std::error::Error>> {
        let config_dir = app.path().app_config_dir()?;
        let config_path = config::config_path(&config_dir);
        let avatar_frame_rates_path = config_dir.join("avatar-frame-rates.state");
        let avatar_frame_rates = match load_avatar_frame_rates(&avatar_frame_rates_path) {
            Ok(rates) => rates,
            Err(error) => {
                eprintln!("Warning: could not read Live2D frame rates: {error}");
                DEFAULT_AVATAR_FRAME_RATES
            }
        };
        let cfg = config::load_or_recover(&config_path).map_err(|error| {
            CoreError::Config(format!("loading {}: {error}", config_path.display()))
        })?;
        let db_path = config_dir.join("nihonco.db");
        let store = Arc::new(SqliteStudyStore::open(&db_path).map_err(|error| {
            CoreError::Storage(format!("opening {}: {error}", db_path.display()))
        })?);

        let root = runtime_root(app)?;
        let user_data = app.path().app_data_dir()?;
        let tts_idle_secs = Arc::new(AtomicU32::new(cfg.tts.idle_unload_secs));
        let tts = match open_tts(&root, &user_data, &cfg.tts, tts_idle_secs.clone()) {
            Ok(engine) => engine,
            Err(error) => {
                warn_mock("TTS", &error);
                Arc::new(MockTtsEngine) as Arc<dyn TtsEngine>
            }
        };
        let asr: Arc<dyn AsrEngine> =
            match open_whisper(&root, &user_data, cfg.asr.backend_preference) {
                Ok(engine) => Arc::new(engine),
                Err(error) => {
                    warn_mock("ASR", &error);
                    Arc::new(UnavailableAsr(error.to_string()))
                }
            };
        let (tokenizer, tokenizer_ready): (Arc<dyn Tokenizer>, bool) =
            match LinderaTokenizer::from_dir(root.join("lindera-ipadic")) {
                Ok(engine) => (Arc::new(engine), true),
                Err(error) => {
                    warn_mock("tokenizer", &error);
                    (Arc::new(MockTokenizer), false)
                }
            };

        let mic = Arc::new(NativeMicRecorder::new(cfg.mic.clone()));
        let core = CoreService::new(cfg, tts, asr, tokenizer, store.clone());
        let bundled_data = app.path().resource_dir()?.join("data");
        let workspace_data = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../data");
        let data_dir = if !bundled_data.is_dir() && workspace_data.is_dir() {
            workspace_data
        } else {
            bundled_data
        };
        core.set_data_dir(data_dir)?;
        core.set_lookup_cache(store)?;

        Ok(Self {
            mic,
            core: Arc::new(core),
            config_path,
            config_write: Mutex::new(()),
            runtime_root: root,
            user_data,
            downloads: Arc::default(),
            avatar_frame_rates_path,
            avatar_frame_rates: Mutex::new(avatar_frame_rates),
            tts_idle_secs,
            tokenizer_ready,
        })
    }

    pub fn health(&self) -> CoreResult<AppHealth> {
        let mut health = self.core.health()?;
        health.tokenizer_ready = self.tokenizer_ready;
        Ok(health)
    }

    pub fn asset_destination(&self, kind: AssetKind) -> PathBuf {
        match kind {
            AssetKind::WhisperModel => self.user_data.join("models"),
            AssetKind::VoicevoxVvm => user_vvm_dir(&self.user_data),
            AssetKind::CudaPack | AssetKind::LinderaDict => self.user_data.join("assets"),
        }
    }

    pub fn scan_asset_manifest(&self) -> CoreResult<Vec<AssetManifestItem>> {
        let archives = assets::scan_assets(self.user_data.join("assets"))?;
        assets::builtin_asset_definitions()
            .into_iter()
            .zip(archives)
            .map(|(definition, archive)| {
                let kind = definition.manifest.kind;
                match kind {
                    AssetKind::CudaPack | AssetKind::LinderaDict => {
                        let mut item = archive;
                        if item.status == AssetStatus::Installed {
                            item.size_bytes = item
                                .local_path
                                .as_deref()
                                .and_then(|path| fs::metadata(path).ok())
                                .map_or(0, |metadata| metadata.len());
                        }
                        Ok(item)
                    }
                    AssetKind::WhisperModel | AssetKind::VoicevoxVvm => {
                        let mut item = scan_asset(self.asset_destination(kind), &definition)?;
                        if item.status == AssetStatus::NotInstalled {
                            let fallback = match kind {
                                AssetKind::VoicevoxVvm => Some(
                                    VoicevoxConfig::from_runtime_root(
                                        self.runtime_root.join("voicevox"),
                                    )
                                    .vvm_dir,
                                ),
                                _ => whisper_dev_model_dir(),
                            };
                            if let Some(dir) = fallback {
                                let existing = scan_asset(dir, &definition)?;
                                if existing.status != AssetStatus::NotInstalled {
                                    item = existing;
                                }
                            }
                        }
                        Ok(item)
                    }
                }
            })
            .collect()
    }

    pub fn begin_download(&self, id: String) -> CoreResult<AssetDownload> {
        let mut downloads = self.downloads.lock().map_err(asset_lock_error)?;
        let Entry::Vacant(entry) = downloads.entry(id.clone()) else {
            return Err(CoreError::Asset(format!("资源正在下载：{id}")));
        };
        let cancelled = Arc::new(AtomicBool::new(false));
        entry.insert(cancelled.clone());
        Ok(AssetDownload {
            id,
            cancelled,
            downloads: self.downloads.clone(),
        })
    }

    pub fn cancel_download(&self, id: &str) -> CoreResult<bool> {
        let downloads = self.downloads.lock().map_err(asset_lock_error)?;
        Ok(downloads.get(id).is_some_and(|token| {
            token.store(true, Ordering::Relaxed);
            true
        }))
    }

    pub fn reload_asset_engine(&self, kind: AssetKind) -> CoreResult<()> {
        let _write = self.config_write.lock().map_err(config_lock_error)?;
        let cfg = self.core.get_config()?;
        match kind {
            AssetKind::WhisperModel => self.core.set_asr_engine(Arc::new(open_whisper(
                &self.runtime_root,
                &self.user_data,
                cfg.asr.backend_preference,
            )?)),
            AssetKind::VoicevoxVvm if cfg.tts.mode == TtsProviderMode::VoicevoxBuiltin => {
                let engine = open_voicevox(
                    &self.runtime_root,
                    &self.user_data,
                    &cfg.tts.vvm_file,
                    self.tts_idle_secs.clone(),
                )?;
                ensure_speaker(&engine.list_speakers()?, cfg.tts.speaker_id)?;
                self.core.set_tts_engine(engine)
            }
            _ => Ok(()),
        }
    }

    pub fn avatar_frame_rates(&self) -> CoreResult<[u32; 2]> {
        Ok(*self.avatar_frame_rates.lock().map_err(config_lock_error)?)
    }

    pub fn save_avatar_frame_rates(&self, active: u32, idle: u32) -> CoreResult<[u32; 2]> {
        let rates = [active, idle];
        if !supported_avatar_frame_rates(rates) {
            return Err(CoreError::InvalidInput("不支持的 Live2D 帧率".into()));
        }
        let mut current = self.avatar_frame_rates.lock().map_err(config_lock_error)?;
        let path = &self.avatar_frame_rates_path;
        let temp = path.with_extension(format!("{}.tmp", std::process::id()));
        if let Err(error) =
            fs::write(&temp, format!("{active} {idle}\n")).and_then(|()| fs::rename(&temp, path))
        {
            let _ = fs::remove_file(&temp);
            return Err(error.into());
        }
        *current = rates;
        Ok(rates)
    }

    pub fn update_config(&self, next: AppConfig, scope: Option<&str>) -> CoreResult<AppConfig> {
        self.write_config(|current| match scope {
            None => {
                *current = next;
                Ok(())
            }
            Some("avatar") => {
                let offset_y = current.avatar.offset_y;
                current.avatar = next.avatar;
                current.avatar.offset_y = offset_y;
                Ok(())
            }
            Some("avatarOffset") => {
                current.avatar.offset_y = next.avatar.offset_y;
                Ok(())
            }
            Some("voice") => {
                current.tts.mode = next.tts.mode;
                current.tts.external_url = next.tts.external_url;
                current.tts.speaker_id = next.tts.speaker_id;
                current.tts.preload_on_startup = next.tts.preload_on_startup;
                current.tts.startup_greeting = next.tts.startup_greeting;
                current.tts.speed_scale = next.tts.speed_scale;
                current.asr.language = next.asr.language;
                current.mic = next.mic;
                Ok(())
            }
            Some("llm") => {
                current.llm = next.llm;
                Ok(())
            }
            Some("network") => {
                current.network = next.network;
                Ok(())
            }
            Some(scope) => Err(CoreError::InvalidInput(format!(
                "unknown config scope: {scope}"
            ))),
        })
    }

    pub fn reset_avatar_offset(&self) -> CoreResult<AppConfig> {
        self.write_config(|config| {
            config.avatar.offset_y = 0.0;
            Ok(())
        })
    }

    fn write_config(
        &self,
        edit: impl FnOnce(&mut AppConfig) -> CoreResult<()>,
    ) -> CoreResult<AppConfig> {
        // Keep concurrent IPC updates ordered across disk and the live config.
        let _write = self.config_write.lock().map_err(config_lock_error)?;
        let current = self.core.get_config()?;
        let mut next = current.clone();
        edit(&mut next)?;
        if !next.avatar.offset_y.is_finite() {
            return Err(CoreError::InvalidInput(
                "invalid avatar vertical offset".into(),
            ));
        }
        next.avatar.offset_y = next.avatar.offset_y.clamp(-0.30, 0.72);
        config::normalize(&mut next);
        config::validate(&next)?;
        let tts = self.prepare_tts_update(&current.tts, &mut next.tts)?;
        config::save(&self.config_path, &next)?;
        let config = self.core.update_config(next)?;
        if let Some(engine) = tts {
            self.core.set_tts_engine(engine)?;
        }
        self.tts_idle_secs
            .store(config.tts.idle_unload_secs, Ordering::Relaxed);
        self.mic.configure(config.mic.clone())?;
        Ok(config)
    }

    fn prepare_tts_update(
        &self,
        current: &TtsConfig,
        next: &mut TtsConfig,
    ) -> CoreResult<Option<Arc<dyn TtsEngine>>> {
        let switching_mode = current.mode != next.mode;
        let engine: Arc<dyn TtsEngine> = match next.mode {
            TtsProviderMode::ExternalHttp
                if switching_mode || current.external_url != next.external_url =>
            {
                Arc::new(open_external_tts(
                    next.external_url.as_deref().unwrap_or_default(),
                )?)
            }
            TtsProviderMode::VoicevoxBuiltin
                if switching_mode || current.vvm_file != next.vvm_file =>
            {
                match open_voicevox(
                    &self.runtime_root,
                    &self.user_data,
                    &next.vvm_file,
                    self.tts_idle_secs.clone(),
                ) {
                    Ok(engine) => engine,
                    Err(error) if switching_mode => {
                        warn_mock("TTS", &error);
                        Arc::new(MockTtsEngine)
                    }
                    Err(error) => return Err(error),
                }
            }
            _ => return Ok(None),
        };
        let speakers = engine.list_speakers()?;
        let preferred = if switching_mode && next.mode == TtsProviderMode::VoicevoxBuiltin {
            TtsConfig::default().speaker_id
        } else {
            next.speaker_id
        };
        let mut styles = speakers.iter().flat_map(|speaker| &speaker.styles);
        next.speaker_id = if engine.engine_id() == "mock-tts" {
            preferred
        } else if styles.clone().any(|style| style.id == preferred) {
            preferred
        } else {
            styles
                .next()
                .ok_or_else(|| CoreError::Tts("TTS 服务没有可用说话人".into()))?
                .id
        };
        Ok(Some(engine))
    }
}

pub struct AssetDownload {
    id: String,
    pub cancelled: Arc<AtomicBool>,
    downloads: Arc<Mutex<HashMap<String, Arc<AtomicBool>>>>,
}

impl Drop for AssetDownload {
    fn drop(&mut self) {
        if let Ok(mut downloads) = self.downloads.lock() {
            downloads.remove(&self.id);
        }
    }
}

fn asset_lock_error(error: impl std::fmt::Display) -> CoreError {
    CoreError::Asset(format!("locking asset downloads: {error}"))
}

fn scan_asset(dir: PathBuf, definition: &AssetDefinition) -> CoreResult<AssetManifestItem> {
    assets::scan_definitions(dir, std::slice::from_ref(definition))?
        .pop()
        .ok_or_else(|| CoreError::Asset("asset definition missing from scan".into()))
}

fn supported_avatar_frame_rates(rates: [u32; 2]) -> bool {
    rates
        .into_iter()
        .all(|rate| matches!(rate, 0 | 30 | 60 | 90 | 120 | 144 | 165 | 240))
}

fn load_avatar_frame_rates(path: &Path) -> io::Result<[u32; 2]> {
    let text = match fs::read_to_string(path) {
        Ok(text) => text,
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            return Ok(DEFAULT_AVATAR_FRAME_RATES)
        }
        Err(error) => return Err(error),
    };
    let parse = || {
        let mut values = text.split_whitespace();
        let rates = [values.next()?.parse().ok()?, values.next()?.parse().ok()?];
        (values.next().is_none() && supported_avatar_frame_rates(rates)).then_some(rates)
    };
    parse().ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "invalid Live2D frame rates"))
}

fn config_lock_error(error: impl std::fmt::Display) -> CoreError {
    CoreError::Config(format!("locking config update: {error}"))
}

fn runtime_root(app: &App) -> tauri::Result<PathBuf> {
    if let Some(path) = std::env::var_os("NIHONCO_RUNTIME_DIR").map(PathBuf::from) {
        if path.is_dir() {
            return Ok(std::path::absolute(path)?);
        }
        eprintln!(
            "Warning: NIHONCO_RUNTIME_DIR is not a directory: {}",
            path.display()
        );
    }
    #[cfg(debug_assertions)]
    {
        let dev = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../.dev-runtime");
        if dev.is_dir() {
            return Ok(dev);
        }
    }
    Ok(app.path().resource_dir()?.join("runtime"))
}

fn open_whisper(
    root: &Path,
    data_dir: &Path,
    preference: AsrBackendPreference,
) -> CoreResult<WhisperDynamicEngine> {
    let model_path = data_dir.join("models").join(WHISPER_MODEL);
    let model_path = if model_path.is_file() {
        model_path
    } else {
        whisper_dev_model_dir()
            .map(|dir| dir.join(WHISPER_MODEL))
            .filter(|path| path.is_file())
            .unwrap_or(model_path)
    };

    let (backend, preference) = match preference {
        AsrBackendPreference::Cuda => ("cuda", preference),
        AsrBackendPreference::Auto => ("vulkan", AsrBackendPreference::Vulkan),
        _ => ("vulkan", preference),
    };
    let runtime_dir = root.join("whisper").join(backend);
    if preference != AsrBackendPreference::Cpu
        && ![
            format!("ggml-{backend}-whisper.dll"),
            format!("ggml-{backend}.dll"),
        ]
        .iter()
        .any(|name| runtime_dir.join(name).is_file())
    {
        return Err(CoreError::Asr(format!(
            "missing {backend} backend DLL in {}",
            runtime_dir.display()
        )));
    }

    let engine = WhisperDynamicEngine::new(WhisperConfig {
        runtime_dir,
        model_path,
        backend_preference: preference,
        n_threads: 0,
        flash_attn: true,
    })?;
    let active = engine.active_backend();
    if let Some(reason) = active.fallback_reason {
        eprintln!(
            "Whisper {:?} / {}: {reason}",
            active.kind, active.device_name
        );
    }
    Ok(engine)
}

fn whisper_dev_model_dir() -> Option<PathBuf> {
    #[cfg(all(debug_assertions, windows))]
    return Some(PathBuf::from(r"C:\nihonco\.whisper\models"));
    #[cfg(not(all(debug_assertions, windows)))]
    None
}

fn warn_mock(engine: &str, error: &CoreError) {
    eprintln!("Warning: {engine} initialization failed; using Mock {engine}: {error}");
}

struct UnavailableAsr(String);

impl AsrEngine for UnavailableAsr {
    fn active_backend(&self) -> AsrBackendInfo {
        let mut backend = MockAsrEngine.active_backend();
        backend.fallback_reason = Some(self.0.clone());
        backend
    }

    fn transcribe(&self, pcm_16k: &[f32], options: &AsrOptions) -> CoreResult<AsrResult> {
        let mut result = MockAsrEngine.transcribe(pcm_16k, options)?;
        result.backend = self.active_backend();
        Ok(result)
    }
}

fn user_vvm_dir(user_data: &Path) -> PathBuf {
    user_data.join("models").join("vvms")
}

pub fn open_external_tts(url: &str) -> CoreResult<ExternalHttpTtsEngine> {
    ExternalHttpTtsEngine::new(ExternalHttpTtsConfig::new(url))
}

fn open_tts(
    root: &Path,
    user_data: &Path,
    tts: &TtsConfig,
    idle_secs: Arc<AtomicU32>,
) -> CoreResult<Arc<dyn TtsEngine>> {
    match tts.mode {
        TtsProviderMode::ExternalHttp => Ok(Arc::new(open_external_tts(
            tts.external_url.as_deref().unwrap_or_default(),
        )?)),
        TtsProviderMode::VoicevoxBuiltin => {
            let engine = open_voicevox(root, user_data, &tts.vvm_file, idle_secs)?;
            ensure_speaker(&engine.list_speakers()?, tts.speaker_id)?;
            Ok(engine)
        }
    }
}

fn ensure_speaker(speakers: &[SpeakerInfo], id: u32) -> CoreResult<()> {
    if speakers
        .iter()
        .flat_map(|speaker| &speaker.styles)
        .any(|style| style.id == id)
    {
        Ok(())
    } else {
        Err(CoreError::Tts(format!("VOICEVOX 没有说话人风格 {id}")))
    }
}

fn open_voicevox(
    root: &Path,
    user_data: &Path,
    vvm_file: &str,
    idle_secs: Arc<AtomicU32>,
) -> CoreResult<Arc<IdleVoicevox>> {
    let mut config = VoicevoxConfig::from_runtime_root(root.join("voicevox"));
    let user_vvms = user_vvm_dir(user_data);
    if user_vvms.join(vvm_file).is_file() {
        config.vvm_dir = user_vvms;
    }
    let model = config.vvm_dir.join(vvm_file);
    if !model.is_file() {
        return Err(CoreError::Tts(format!(
            "VVM file not found: {}",
            model.display()
        )));
    }
    let engine = VoicevoxCoreEngine::new(config)?;

    let tts = Arc::new(IdleVoicevox {
        engine,
        last_use: Mutex::new(None),
    });
    let weak = Arc::downgrade(&tts);
    std::thread::Builder::new()
        .name("voicevox-idle".into())
        .spawn(move || {
            std::thread::park_timeout(Duration::from_secs(1));
            while let Some(tts) = weak.upgrade() {
                if let Err(error) = tts.reclaim_if_idle(&idle_secs) {
                    eprintln!("Warning: VOICEVOX idle unload failed: {error}");
                }
                drop(tts);
                std::thread::park_timeout(Duration::from_secs(1));
            }
        })?;
    Ok(tts)
}

struct IdleVoicevox {
    engine: VoicevoxCoreEngine,
    // Holding this lock across native calls keeps unloading ordered with synthesis.
    last_use: Mutex<Option<Instant>>,
}

impl IdleVoicevox {
    fn lock_activity(&self) -> CoreResult<std::sync::MutexGuard<'_, Option<Instant>>> {
        self.last_use
            .lock()
            .map_err(|error| CoreError::Tts(format!("locking VOICEVOX activity: {error}")))
    }

    fn reclaim_if_idle(&self, idle_secs: &AtomicU32) -> CoreResult<()> {
        let mut last_use = self.lock_activity()?;
        let seconds = idle_secs.load(Ordering::Relaxed);
        if seconds > 0
            && last_use.is_some_and(|end| end.elapsed() >= Duration::from_secs(seconds.into()))
        {
            if let Err(error) = self.engine.unload_idle() {
                *last_use = Some(Instant::now());
                return Err(error);
            }
            *last_use = None;
        }
        Ok(())
    }
}

impl TtsEngine for IdleVoicevox {
    fn engine_id(&self) -> &str {
        self.engine.engine_id()
    }

    fn list_speakers(&self) -> CoreResult<Vec<SpeakerInfo>> {
        self.engine.list_speakers()
    }

    fn preload(&self, speaker_id: u32) -> CoreResult<()> {
        let mut last_use = self.lock_activity()?;
        self.engine.preload(speaker_id)?;
        *last_use = Some(Instant::now());
        Ok(())
    }

    fn synthesize(&self, req: &TtsRequest) -> CoreResult<Vec<u8>> {
        let mut last_use = self.lock_activity()?;
        let result = self.engine.synthesize(req);
        *last_use = Some(Instant::now());
        result
    }

    fn unload_idle(&self) -> CoreResult<()> {
        let mut last_use = self.lock_activity()?;
        self.engine.unload_idle()?;
        *last_use = None;
        Ok(())
    }
}
