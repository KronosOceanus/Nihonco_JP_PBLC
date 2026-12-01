use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use nihonco_audio::asr_whisper::{WhisperConfig, WhisperDynamicEngine};
use nihonco_audio::mic::NativeMicRecorder;
use nihonco_audio::tokenizer::LinderaTokenizer;
use nihonco_audio::tts_voicevox::{VoicevoxConfig, VoicevoxCoreEngine};
use nihonco_core::config;
use nihonco_core::dto::{
    AppConfig, AppHealth, AsrBackendInfo, AsrBackendPreference, AsrOptions, AsrResult, SpeakerInfo,
    TtsRequest,
};
use nihonco_core::service::{MockAsrEngine, MockTokenizer, MockTtsEngine};
use nihonco_core::storage::SqliteStudyStore;
use nihonco_core::traits::{AsrEngine, Tokenizer, TtsEngine};
use nihonco_core::{CoreError, CoreResult, CoreService};
use tauri::{App, Manager};

const WHISPER_MODEL: &str = "ggml-small-q5_1.bin";

pub struct AppState {
    pub core: Arc<CoreService>,
    pub mic: Arc<NativeMicRecorder>,
    config_path: PathBuf,
    config_write: Mutex<()>,
    tts_idle_secs: Arc<AtomicU32>,
    tokenizer_ready: bool,
}

impl AppState {
    pub fn new(app: &App) -> Result<Self, Box<dyn std::error::Error>> {
        let config_dir = app.path().app_config_dir()?;
        let config_path = config::config_path(&config_dir);
        let cfg = config::load_or_recover(&config_path).map_err(|error| {
            CoreError::Config(format!("loading {}: {error}", config_path.display()))
        })?;
        let db_path = config_dir.join("nihonco.db");
        let store = Arc::new(SqliteStudyStore::open(&db_path).map_err(|error| {
            CoreError::Storage(format!("opening {}: {error}", db_path.display()))
        })?);

        let root = runtime_root(app)?;
        let data_dir = app.path().app_data_dir()?;
        let tts_idle_secs = Arc::new(AtomicU32::new(cfg.tts.idle_unload_secs));
        let tts: Arc<dyn TtsEngine> = match open_voicevox(&root, &cfg, tts_idle_secs.clone()) {
            Ok(engine) => engine,
            Err(error) => {
                warn_mock("TTS", &error);
                Arc::new(MockTtsEngine)
            }
        };
        let asr: Arc<dyn AsrEngine> =
            match open_whisper(&root, &data_dir, cfg.asr.backend_preference) {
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
            tts_idle_secs,
            tokenizer_ready,
        })
    }

    pub fn health(&self) -> CoreResult<AppHealth> {
        let mut health = self.core.health()?;
        health.tokenizer_ready = self.tokenizer_ready;
        Ok(health)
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
        let mut next = self.core.get_config()?;
        edit(&mut next)?;
        if !next.avatar.offset_y.is_finite() {
            return Err(CoreError::InvalidInput(
                "invalid avatar vertical offset".into(),
            ));
        }
        next.avatar.offset_y = next.avatar.offset_y.clamp(-0.30, 0.72);
        config::normalize(&mut next);
        config::save(&self.config_path, &next)?;
        let config = self.core.update_config(next)?;
        self.tts_idle_secs
            .store(config.tts.idle_unload_secs, Ordering::Relaxed);
        self.mic.configure(config.mic.clone())?;
        Ok(config)
    }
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
    #[cfg(all(debug_assertions, windows))]
    let model_path = {
        let dev = Path::new(r"C:\nihonco\.whisper\models").join(WHISPER_MODEL);
        if !model_path.is_file() && dev.is_file() {
            dev
        } else {
            model_path
        }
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

fn open_voicevox(
    root: &Path,
    app_config: &AppConfig,
    idle_secs: Arc<AtomicU32>,
) -> CoreResult<Arc<IdleVoicevox>> {
    let config = VoicevoxConfig::from_runtime_root(root.join("voicevox"));
    let model = config.vvm_dir.join(&app_config.tts.vvm_file);
    if !model.is_file() {
        return Err(CoreError::Tts(format!(
            "VVM file not found: {}",
            model.display()
        )));
    }
    let engine = VoicevoxCoreEngine::new(config)?;
    if !engine
        .list_speakers()?
        .iter()
        .flat_map(|speaker| &speaker.styles)
        .any(|style| style.id == app_config.tts.speaker_id)
    {
        return Err(CoreError::Tts(format!(
            "VOICEVOX catalog has no style {} (configured VVM: {})",
            app_config.tts.speaker_id,
            model.display()
        )));
    }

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
