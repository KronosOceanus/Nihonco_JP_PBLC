use std::collections::{hash_map::Entry, HashMap};
use std::fs;
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, RwLock};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use nihonco_audio::asr_cloud::{CloudAiAsrConfig, CloudAiAsrEngine};
use nihonco_audio::asr_reazon::ReazonSpeechEngine;
use nihonco_audio::asr_whisper::{WhisperConfig, WhisperDynamicEngine};
use nihonco_audio::mic::NativeMicRecorder;
use nihonco_audio::tokenizer::LinderaTokenizer;
use nihonco_audio::tts_cloud::{CloudAiTtsConfig, CloudAiTtsEngine};
use nihonco_audio::tts_http::{ExternalHttpTtsConfig, ExternalHttpTtsEngine};
use nihonco_audio::tts_voicevox::{VoicevoxConfig, VoicevoxCoreEngine};
use nihonco_core::assets::{self, AssetDefinition};
use nihonco_core::config;
use nihonco_core::dto::{
    AppConfig, AppHealth, AsrBackendInfo, AsrBackendPreference, AsrConfig, AsrOptions,
    AsrProviderMode, AsrResult, AssetKind, AssetManifestItem, AssetPathsDto, AssetStatus,
    AvatarConfig, LlmConfig, MicKeepAliveMode, ReazonModelVariant, SpeakerInfo, TtsConfig,
    TtsProviderMode, TtsRequest, TtsSynthesisResponse,
};
use nihonco_core::service::{MockAsrEngine, MockTokenizer, MockTtsEngine};
use nihonco_core::storage::SqliteStudyStore;
use nihonco_core::traits::{AsrEngine, StudyStore, Tokenizer, TtsEngine};
use nihonco_core::{CoreError, CoreResult, CoreService};
use tauri::{App, AppHandle, Emitter, Manager};

use crate::aivis_runtime::{self, AivisRuntime};
use crate::commands::dto::{CacheClearSummaryDto, WordbookPageDto};
use crate::live2d::Live2dLibrary;
use crate::memory_scheduler::MemoryScheduler;

#[cfg(test)]
mod tests;

const WHISPER_MODEL: &str = "ggml-small-q5_1.bin";
const WHISPER_MODEL_EXPECTED_BYTES: u64 = 190_085_487;
const DEFAULT_AVATAR_FRAME_RATES: [u32; 2] = [60, 60];
pub const MIC_WARMUP_READY: &str = "mic-warmup-ready";
pub const ASR_ENGINE_UPDATED: &str = "asr-engine-updated";
// The desktop process owns one live AppState.
static TTS_CACHE_GENERATION: AtomicU64 = AtomicU64::new(0);

pub struct AppState {
    pub core: Arc<CoreService>,
    pub store: Arc<SqliteStudyStore>,
    pub mic: Arc<NativeMicRecorder>,
    pub(crate) mic_warming_up: Arc<AtomicBool>,
    pub(crate) screen_peek: crate::screen_peek::ScreenPeekState,
    pub(crate) aivis: Arc<AivisRuntime>,
    pub(crate) memory_scheduler: Arc<MemoryScheduler>,
    database_writes: RwLock<()>,
    config_path: PathBuf,
    config_write: Mutex<()>,
    runtime_root: PathBuf,
    user_data: PathBuf,
    pub(crate) live2d: Live2dLibrary,
    downloads: Arc<Mutex<AssetOperations>>,
    avatar_frame_rates_path: PathBuf,
    avatar_frame_rates: Mutex<[u32; 2]>,
    tts_idle_secs: Arc<AtomicU32>,
    tts_cache: Mutex<HashMap<String, TtsSynthesisResponse>>,
    voice_sample_cache: Mutex<()>,
    tokenizer_ready: AtomicBool,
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
        let mut cfg = config::load_or_recover(&config_path).map_err(|error| {
            CoreError::Config(format!("loading {}: {error}", config_path.display()))
        })?;
        let db_path = config_dir.join("nihonco.db");
        let store = Arc::new(SqliteStudyStore::open(&db_path).map_err(|error| {
            CoreError::Storage(format!("opening {}: {error}", db_path.display()))
        })?);

        let root = runtime_root(app)?;
        let user_data = app.path().app_data_dir()?;
        let tts_idle_secs = Arc::new(AtomicU32::new(cfg.tts.idle_unload_secs));
        let previous_speaker = cfg.tts.speaker_id;
        let tts = match open_tts(
            &root,
            &user_data,
            &mut cfg.tts,
            &cfg.llm,
            tts_idle_secs.clone(),
        ) {
            Ok(engine) => {
                if cfg.tts.speaker_id != previous_speaker {
                    config::save(&config_path, &cfg)?;
                }
                engine
            }
            Err(error) => {
                warn_mock("TTS", &error);
                Arc::new(MockTtsEngine) as Arc<dyn TtsEngine>
            }
        };
        let asr: Arc<dyn AsrEngine> = match open_asr(&root, &user_data, &cfg.asr, &cfg.llm) {
            Ok(engine) => engine,
            Err(error) => {
                warn_mock("ASR", &error);
                Arc::new(UnavailableAsr::new(cfg.asr.provider_mode, error))
            }
        };
        let (tokenizer, tokenizer_ready): (Arc<dyn Tokenizer>, bool) =
            match open_lindera(&user_data.join("assets"), &root) {
                Ok(engine) => (Arc::new(engine), true),
                Err(error) => {
                    warn_mock("tokenizer", &error);
                    (Arc::new(MockTokenizer), false)
                }
            };

        let mic_warming_up = Arc::new(AtomicBool::new(cfg.mic.mode == MicKeepAliveMode::AlwaysOn));
        let mic = Arc::new(NativeMicRecorder::new(cfg.mic.clone()));
        let aivis_handle = app.handle().clone();
        let aivis = Arc::new(AivisRuntime::new(
            cfg.network.http_proxy.clone(),
            Some(Box::new(move |status| {
                let _ = aivis_handle.emit("aivis-status-changed", &status);
            })),
        ));
        let core = CoreService::new(cfg, tts, asr, tokenizer, store.clone());
        let bundled_data = app.path().resource_dir()?.join("data");
        #[cfg(debug_assertions)]
        let bundled_data = if !bundled_data.is_dir() {
            Path::new(env!("CARGO_MANIFEST_DIR")).join("../../data")
        } else {
            bundled_data
        };
        core.set_data_dir(bundled_data)?;
        core.set_lookup_cache(store.clone())?;

        Ok(Self {
            mic,
            mic_warming_up,
            screen_peek: Default::default(),
            aivis,
            core: Arc::new(core),
            store,
            memory_scheduler: Arc::default(),
            database_writes: RwLock::new(()),
            config_path,
            config_write: Mutex::new(()),
            runtime_root: root,
            live2d: Live2dLibrary::new(user_data.join("live2d")),
            user_data,
            downloads: Arc::default(),
            avatar_frame_rates_path,
            avatar_frame_rates: Mutex::new(avatar_frame_rates),
            tts_idle_secs,
            tts_cache: Mutex::new(HashMap::new()),
            voice_sample_cache: Mutex::new(()),
            tokenizer_ready: AtomicBool::new(tokenizer_ready),
        })
    }

    pub fn is_mic_warming_up(&self) -> bool {
        self.mic_warming_up.load(Ordering::Acquire)
    }

    /// Waits on a background thread for `AlwaysOn` cold-start mic initialization to finish,
    /// then unlocks voice input and notifies the pet window.
    pub fn start_mic_warmup(&self, app: AppHandle) {
        if !self.is_mic_warming_up() {
            return;
        }
        let mic = self.mic.clone();
        let flag = self.mic_warming_up.clone();
        let _ = std::thread::Builder::new()
            .name("mic-startup-warmup".into())
            .spawn(move || {
                let _ = mic.status();
                flag.store(false, Ordering::Release);
                let _ = app.emit_to("pet", MIC_WARMUP_READY, ());
            });
    }

    pub fn asset_paths(&self) -> AssetPathsDto {
        let data_dir = self
            .config_path
            .parent()
            .unwrap_or(&self.user_data)
            .to_path_buf();
        let models_dir = self.user_data.join("models");
        let vvms_dir = user_vvm_dir(&self.user_data);
        let assets_dir = self.user_data.join("assets");
        let v1_whisper_candidate = self
            .detect_v1_whisper_candidate()
            .map(|p| p.to_string_lossy().into_owned());
        AssetPathsDto {
            data_dir: data_dir.to_string_lossy().into_owned(),
            models_dir: models_dir.to_string_lossy().into_owned(),
            vvms_dir: vvms_dir.to_string_lossy().into_owned(),
            assets_dir: assets_dir.to_string_lossy().into_owned(),
            v1_whisper_candidate,
        }
    }

    fn detect_v1_whisper_candidate(&self) -> Option<PathBuf> {
        let target = self.user_data.join("models").join(WHISPER_MODEL);
        if target.is_file() {
            return None;
        }
        let mut candidates = Vec::new();
        #[cfg(windows)]
        {
            if let Some(roaming) = std::env::var_os("APPDATA").map(PathBuf::from) {
                candidates.push(roaming.join("Nihonco").join("models").join(WHISPER_MODEL));
                candidates.push(
                    roaming
                        .join("Nihonco")
                        .join("data")
                        .join("models")
                        .join(WHISPER_MODEL),
                );
            }
            if let Some(local) = std::env::var_os("LOCALAPPDATA").map(PathBuf::from) {
                candidates.push(local.join("Nihonco").join("models").join(WHISPER_MODEL));
            }
            candidates.push(PathBuf::from(r"C:\nihonco\.whisper\models").join(WHISPER_MODEL));
        }
        candidates.into_iter().find(|path| {
            fs::metadata(path)
                .map(|m| m.is_file() && m.len() == WHISPER_MODEL_EXPECTED_BYTES)
                .unwrap_or(false)
        })
    }

    pub(crate) fn open_models_dir(&self, subdir: Option<&str>) -> CoreResult<()> {
        let dir = match subdir.map(str::trim) {
            Some("vvms") => user_vvm_dir(&self.user_data),
            Some("assets") => self.user_data.join("assets"),
            Some("data") => self
                .config_path
                .parent()
                .unwrap_or(&self.user_data)
                .to_path_buf(),
            _ => self.user_data.join("models"),
        };
        fs::create_dir_all(&dir)?;
        open_directory_in_explorer(&dir)
    }

    pub fn health(&self) -> CoreResult<AppHealth> {
        let mut health = self.core.health()?;
        health.tokenizer_ready = self.tokenizer_ready.load(Ordering::Relaxed);
        Ok(health)
    }

    // Persistent commands may run concurrently. A backup excludes writers while it
    // checkpoints SQLite and copies the main database file.
    pub(crate) fn with_database_write<T>(
        &self,
        work: impl FnOnce() -> CoreResult<T>,
    ) -> CoreResult<T> {
        let _write = self.database_writes.read().map_err(database_lock_error)?;
        work()
    }

    pub(crate) fn wordbook_page(&self, limit: u32, offset: u32) -> CoreResult<WordbookPageDto> {
        Ok(WordbookPageDto {
            total: self.store.count_words()? as f64,
            items: self.store.list_words(limit, offset)?,
        })
    }

    pub(crate) fn open_data_dir(&self) -> CoreResult<()> {
        let dir = self
            .config_path
            .parent()
            .filter(|dir| dir.is_dir())
            .ok_or_else(|| CoreError::NotFound("应用数据目录不存在".into()))?;
        open_directory_in_explorer(dir)
    }

    pub(crate) fn clear_app_cache(&self) -> CoreResult<CacheClearSummaryDto> {
        let enrich_entries = self.store.clear_enrich_cache()?;
        let downloads = self.downloads.lock().map_err(asset_lock_error)?;
        let mut protected = Vec::new();
        for definition in assets::builtin_asset_definitions()
            .into_iter()
            .chain(assets::asr_asset_definitions())
        {
            let asset = definition.manifest;
            if downloads.contains_key(&asset.id) && asset.kind == AssetKind::ReazonSpeechModel {
                let variant = if asset.id == ReazonModelVariant::Int8.asset_id() {
                    ReazonModelVariant::Int8
                } else {
                    ReazonModelVariant::Fp32
                };
                protected.push(assets::reazon_download_dir(
                    &self.asset_destination(asset.kind),
                    variant,
                ));
                continue;
            }
            if let Some(name) = asset
                .local_path
                .filter(|_| downloads.contains_key(&asset.id))
            {
                let dir = self.asset_destination(asset.kind);
                if asset.kind == AssetKind::LinderaDict {
                    protected.push(dir.join("lindera-ipadic.tar.gz.import.part"));
                }
                protected.extend([
                    dir.join(format!("{name}.part")),
                    dir.join(format!("{name}.import.part")),
                    dir.join(format!("{name}.delete.part")),
                ]);
            }
        }

        let mut summary = CacheClearSummaryDto {
            enrichEntries: enrich_entries as f64,
            ..Default::default()
        };
        if let Ok(mut cache) = self.tts_cache.lock() {
            cache.clear();
        }
        let _samples = self.voice_sample_cache.lock().map_err(asset_lock_error)?;
        let tts_cache_dir = self.user_data.join("tts-cache");
        if tts_cache_dir.is_dir() {
            if let Ok(entries) = fs::read_dir(&tts_cache_dir) {
                for entry in entries.flatten() {
                    let path = entry.path();
                    if path.is_file() && fs::remove_file(&path).is_ok() {
                        summary.partialFiles += 1.0;
                    }
                }
            }
        }
        let sample_dir = tts_cache_dir.join("samples");
        if let Ok(entries) = fs::read_dir(sample_dir) {
            for entry in entries.flatten() {
                if entry.file_type().is_ok_and(|kind| kind.is_file())
                    && fs::remove_file(entry.path()).is_ok()
                {
                    summary.partialFiles += 1.0;
                }
            }
        }
        clear_partial_files(&self.user_data, &protected, &mut summary)?;
        Ok(summary)
    }

    pub(crate) fn set_pet_visible(&self, visible: bool) -> CoreResult<()> {
        let _write = self.config_write.lock().map_err(config_lock_error)?;
        self.aivis
            .set_pet_visible(visible, &self.core.get_config()?.tts);
        Ok(())
    }

    pub(crate) fn check_tts_ready(&self, tts: &TtsConfig) -> CoreResult<()> {
        if self.aivis.is_starting_for_tts(tts) {
            return Err(CoreError::TtsStarting);
        }
        Ok(())
    }

    /// Synthesizes TTS audio, transparently serving fixed phrases (such as the 13 touch reactions)
    /// from an in-memory + on-disk cache keyed by TTS engine configuration signature + text + parameters.
    pub(crate) fn synthesize_tts_cached(
        &self,
        req: &TtsRequest,
    ) -> CoreResult<TtsSynthesisResponse> {
        // Config and engine are published together under config_write.
        let config_guard = self.config_write.lock().map_err(config_lock_error)?;
        let cfg = self.core.get_config()?;
        self.check_tts_ready(&cfg.tts)?;
        if !req.use_cache {
            drop(config_guard);
            return self.core.synthesize_tts(req);
        }
        let engine_id = self.core.health()?.tts_engine_id;
        let generation = TTS_CACHE_GENERATION.load(Ordering::Relaxed);
        let cache_key = tts_cache_key(&cfg.tts, &cfg.llm.base_url, &engine_id, req);

        if let Ok(cache) = self.tts_cache.lock() {
            if let Some(hit) = cache.get(&cache_key) {
                let mut cloned = hit.clone();
                cloned.elapsed_ms = 0;
                return Ok(cloned);
            }
        }

        let cache_dir = self.user_data.join("tts-cache");
        let cache_path = cache_dir.join(format!("{cache_key}.tts"));
        if let Ok(raw) = fs::read_to_string(&cache_path) {
            if let Some(parsed) =
                decode_tts_cache_entry(&raw).filter(|entry| entry.engine_id == engine_id)
            {
                if let Ok(mut cache) = self.tts_cache.lock() {
                    if cache.len() >= 64 {
                        cache.clear();
                    }
                    cache.insert(cache_key, parsed.clone());
                }
                return Ok(parsed);
            }
        }

        drop(config_guard);
        let synthesized = self.core.synthesize_tts(req)?;
        let _config_guard = self.config_write.lock().map_err(config_lock_error)?;
        if generation != TTS_CACHE_GENERATION.load(Ordering::Relaxed)
            || synthesized.engine_id != engine_id
        {
            return Err(CoreError::Tts("声线已切换，请重试语音合成".into()));
        }
        if let Ok(mut cache) = self.tts_cache.lock() {
            if cache.len() >= 64 {
                cache.clear();
            }
            cache.insert(cache_key.clone(), synthesized.clone());
        }
        if fs::create_dir_all(&cache_dir).is_ok() {
            let encoded = encode_tts_cache_entry(&synthesized);
            let _ = fs::write(&cache_path, encoded);
        }
        Ok(synthesized)
    }

    pub(crate) fn export_data_backup(&self, target_dir: &Path) -> CoreResult<PathBuf> {
        if target_dir.as_os_str().is_empty() {
            return Err(CoreError::InvalidInput("请输入备份目标目录".into()));
        }
        let target = std::path::absolute(target_dir)?;
        fs::create_dir_all(&target)?;
        let _database = self.database_writes.write().map_err(database_lock_error)?;
        let _config = self.config_write.lock().map_err(config_lock_error)?;
        let database = self
            .store
            .path()
            .ok_or_else(|| CoreError::Storage("没有可备份的数据库文件".into()))?;
        self.store.checkpoint()?;
        let mut wal = database.as_os_str().to_os_string();
        wal.push("-wal");
        let wal = Path::new(&wal);
        verify_empty_wal(wal)?;

        let timestamp = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_err(io::Error::other)?
            .as_nanos();
        let name = format!("nihonco-backup-{timestamp}");
        let pending = target.join(format!("{name}.incomplete"));
        let backup = target.join(name);
        fs::create_dir(&pending)?;
        let result = (|| -> CoreResult<()> {
            match fs::copy(&self.config_path, pending.join("config.json")) {
                Ok(_) => {}
                Err(error) if error.kind() == io::ErrorKind::NotFound => {
                    config::save(&pending.join("config.json"), &self.core.get_config()?)?;
                }
                Err(error) => return Err(error.into()),
            }
            fs::copy(database, pending.join("nihonco.db"))?;
            verify_empty_wal(wal)?;
            fs::rename(&pending, &backup)?;
            Ok(())
        })();
        if result.is_err() {
            let _ = fs::remove_file(pending.join("config.json"));
            let _ = fs::remove_file(pending.join("nihonco.db"));
            let _ = fs::remove_dir(&pending);
        }
        result?;
        Ok(backup)
    }

    pub fn asset_destination(&self, kind: AssetKind) -> PathBuf {
        match kind {
            AssetKind::WhisperModel
            | AssetKind::ReazonSpeechModel
            | AssetKind::SherpaOnnxRuntime
            | AssetKind::SileroVadModel => self.user_data.join("models"),
            AssetKind::VoicevoxVvm => user_vvm_dir(&self.user_data),
            AssetKind::CudaPack | AssetKind::LinderaDict | AssetKind::OpenJtalkDict => {
                self.user_data.join("assets")
            }
        }
    }

    pub fn scan_asset_manifest(&self) -> CoreResult<Vec<AssetManifestItem>> {
        let mut items = assets::scan_definitions(
            self.user_data.join("models"),
            &assets::asr_asset_definitions(),
        )?;
        for definition in assets::builtin_asset_definitions() {
            let kind = definition.manifest.kind;
            let dir = self.asset_destination(kind);
            if kind == AssetKind::LinderaDict {
                let mut item = definition.manifest;
                let installed = managed_ipadic_dir(&dir).or_else(|| {
                    let fallback = self.runtime_root.join("lindera-ipadic");
                    (self.tokenizer_ready.load(Ordering::Relaxed) && fallback.is_dir())
                        .then_some(fallback)
                });
                item.status = if installed.is_some() {
                    AssetStatus::Installed
                } else {
                    AssetStatus::NotInstalled
                };
                item.local_path = installed.map(|path| path.to_string_lossy().into_owned());
                items.push(item);
                continue;
            }
            if kind == AssetKind::OpenJtalkDict {
                let mut item = definition.manifest;
                let path = dir.join(OPEN_JTALK_DIR);
                item.status = if open_jtalk_installed(&path) {
                    AssetStatus::Installed
                } else if path.exists() {
                    AssetStatus::Error
                } else {
                    AssetStatus::NotInstalled
                };
                item.local_path = Some(path.to_string_lossy().into_owned());
                items.push(item);
                continue;
            }
            let mut item = scan_asset(dir, &definition)?;
            if item.status == AssetStatus::NotInstalled {
                let fallback = match kind {
                    AssetKind::VoicevoxVvm => Some(
                        VoicevoxConfig::from_runtime_root(self.runtime_root.join("voicevox"))
                            .vvm_dir,
                    ),
                    AssetKind::WhisperModel => whisper_dev_model_dir(),
                    _ => None,
                };
                if let Some(dir) = fallback {
                    let existing = scan_asset(dir, &definition)?;
                    if existing.status != AssetStatus::NotInstalled {
                        item = existing;
                    }
                }
            }
            items.push(item);
        }
        Ok(items)
    }

    pub(crate) fn install_ipadic(&self, archive: &Path, cancelled: &AtomicBool) -> CoreResult<()> {
        let root = self.asset_destination(AssetKind::LinderaDict);
        let _write = self.config_write.lock().map_err(config_lock_error)?;
        let previous = managed_ipadic_dir(&root);
        let tokenizer = install_ipadic_archive(archive, &root, cancelled)?;
        self.core.set_tokenizer(Arc::new(tokenizer))?;
        self.tokenizer_ready.store(true, Ordering::Relaxed);
        if let Some(previous) = previous {
            // An in-flight tokenizer can still have files mapped on Windows.
            let _ = fs::remove_dir_all(previous);
        }
        Ok(())
    }

    pub(crate) fn install_open_jtalk(
        &self,
        archive: &Path,
        cancelled: &AtomicBool,
    ) -> CoreResult<()> {
        let _write = self.config_write.lock().map_err(config_lock_error)?;
        let directory = self.asset_destination(AssetKind::OpenJtalkDict);
        let target = directory.join(OPEN_JTALK_DIR);
        if open_jtalk_installed(&target) {
            return Ok(());
        }
        checked_managed_removal(&self.user_data, &target)?;
        let stage = tempfile::Builder::new()
            .prefix(".open-jtalk-")
            .tempdir_in(directory)?;
        let files = stage.path().join(OPEN_JTALK_DIR);
        fs::create_dir(&files)?;
        for name in OPEN_JTALK_FILES {
            let member = format!("{OPEN_JTALK_DIR}/{name}");
            stream_dictionary_tar(archive, Some(&member), |output| {
                write_dictionary_file(output, &files.join(name), cancelled)
            })?;
        }
        check_ipadic_cancelled(cancelled)?;
        let previous = stage.path().join("previous");
        let replacing = target.exists();
        if replacing {
            fs::rename(&target, &previous)?;
        }
        if let Err(error) = fs::rename(files, &target) {
            if replacing {
                if let Err(restore) = fs::rename(&previous, &target) {
                    let backup = stage.keep();
                    return Err(CoreError::Asset(format!(
                        "词典安装失败：{error}，恢复失败：{restore}。旧文件保留在 {}",
                        backup.display()
                    )));
                }
            }
            return Err(error.into());
        }
        Ok(())
    }

    pub fn begin_download(&self, id: String) -> CoreResult<AssetDownload> {
        self.begin_asset_operation(id, true)
    }

    pub(crate) fn begin_asset_import(&self, id: String) -> CoreResult<AssetDownload> {
        self.begin_asset_operation(id, false)
    }

    fn begin_asset_operation(&self, id: String, cancellable: bool) -> CoreResult<AssetDownload> {
        let mut downloads = self.downloads.lock().map_err(asset_lock_error)?;
        let Entry::Vacant(entry) = downloads.entry(id.clone()) else {
            return Err(CoreError::Asset("该资源正在下载或导入中，请先取消".into()));
        };
        let cancelled = Arc::new(AtomicBool::new(false));
        entry.insert(cancellable.then(|| cancelled.clone()));
        Ok(AssetDownload {
            id,
            cancelled,
            downloads: self.downloads.clone(),
        })
    }

    pub fn cancel_download(&self, id: &str) -> CoreResult<bool> {
        let downloads = self.downloads.lock().map_err(asset_lock_error)?;
        Ok(downloads
            .get(id)
            .and_then(Option::as_ref)
            .is_some_and(|token| {
                token.store(true, Ordering::Relaxed);
                true
            }))
    }

    pub(crate) fn fetch_voice_sample(
        &self,
        speaker: &str,
        progress: impl FnMut(&nihonco_core::dto::VoiceSampleProgress),
    ) -> CoreResult<(Vec<u8>, bool)> {
        let _samples = self.voice_sample_cache.lock().map_err(asset_lock_error)?;
        let network = self.core.get_config()?.network;
        assets::fetch_voice_sample(
            speaker,
            assets::DownloadOptions {
                destination_dir: self.user_data.join("tts-cache").join("samples"),
                http_proxy: network.http_proxy,
                github_proxy_prefix: network.github_proxy_prefix,
                terms_accepted: false,
            },
            progress,
        )
    }

    pub(crate) fn delete_asset(&self, definition: &AssetDefinition) -> CoreResult<AppConfig> {
        let asset = &definition.manifest;
        if asset.kind == AssetKind::VoicevoxVvm {
            return self.delete_voicevox_pack(definition);
        }
        let _operation = self.begin_asset_operation(asset.id.clone(), false)?;
        let _write = self.config_write.lock().map_err(config_lock_error)?;
        let mut cfg = self.core.get_config()?;
        let root = self.asset_destination(asset.kind);
        let name = asset
            .local_path
            .as_deref()
            .ok_or_else(|| CoreError::Asset("资源缺少托管文件名".into()))?;
        let managed_file = |path: &Path| checked_managed_removal(&self.user_data, path);
        match asset.kind {
            AssetKind::OpenJtalkDict => {
                let directory = root.join(OPEN_JTALK_DIR);
                if !managed_file(&directory)? {
                    return Err(CoreError::NotFound("Nihonco 托管目录内没有此词典".into()));
                }
                if cfg.tts.mode == TtsProviderMode::VoicevoxBuiltin {
                    self.core.set_tts_engine(Arc::new(MockTtsEngine))?;
                    self.invalidate_tts_cache();
                }
                let removal = remove_resource_path(&directory);
                if cfg.tts.mode == TtsProviderMode::VoicevoxBuiltin {
                    if let Ok(engine) = self.open_builtin_tts_engine() {
                        self.core.set_tts_engine(engine)?;
                    }
                }
                removal?;
            }
            AssetKind::LinderaDict => {
                let marker = root.join(IPADIC_ACTIVE);
                managed_file(&marker)?;
                let directory = managed_ipadic_dir(&root).ok_or_else(|| {
                    CoreError::NotFound("Nihonco 托管目录内没有已安装的 IPADIC 词典".into())
                })?;
                managed_file(&directory)?;
                let previous = self.core.replace_tokenizer(Arc::new(MockTokenizer))?;
                // Older tasks can still have an Arc to the mmap-backed tokenizer.
                let deadline = Instant::now() + Duration::from_secs(2);
                while Arc::strong_count(&previous) > 1 {
                    if Instant::now() >= deadline {
                        self.core.set_tokenizer(previous)?;
                        return Err(CoreError::Asset("词典仍在使用中，请稍后重试删除".into()));
                    }
                    std::thread::sleep(Duration::from_millis(20));
                }
                drop(previous);
                self.tokenizer_ready.store(false, Ordering::Relaxed);
                if let Err(error) = remove_resource_path(&directory) {
                    if let Ok(tokenizer) = open_lindera(&root, &self.runtime_root) {
                        self.core.set_tokenizer(Arc::new(tokenizer))?;
                        self.tokenizer_ready.store(true, Ordering::Relaxed);
                    }
                    return Err(error);
                }
                remove_if_present(&marker)?;
            }
            AssetKind::ReazonSpeechModel
            | AssetKind::SherpaOnnxRuntime
            | AssetKind::SileroVadModel
            | AssetKind::WhisperModel => {
                let mut paths = vec![root.join(name)];
                if let Some(directory) = assets::asr_archive_dir(asset.kind) {
                    paths.push(root.join(directory));
                }
                if asset.kind == AssetKind::ReazonSpeechModel {
                    let (variant, other) = if asset.id == ReazonModelVariant::Int8.asset_id() {
                        (ReazonModelVariant::Int8, ReazonModelVariant::Fp32)
                    } else {
                        (ReazonModelVariant::Fp32, ReazonModelVariant::Int8)
                    };
                    let legacy = root.join(assets::REAZON_MODEL_DIR);
                    let [encoder, decoder, joiner, tokens] =
                        assets::reazon_model_filenames(variant);
                    let model_files = [encoder, decoder, joiner].map(|name| legacy.join(name));
                    if model_files
                        .iter()
                        .any(|file| fs::symlink_metadata(file).is_ok())
                    {
                        paths.extend(model_files);
                        let [encoder, decoder, joiner, _] = assets::reazon_model_filenames(other);
                        if ![encoder, decoder, joiner]
                            .iter()
                            .any(|name| fs::symlink_metadata(legacy.join(name)).is_ok())
                        {
                            paths.push(legacy.join(tokens));
                        }
                    }
                }
                let mut exists = false;
                for path in &paths {
                    exists |= managed_file(path)?;
                }
                if !exists {
                    return Err(CoreError::NotFound("Nihonco 托管目录内没有此资源".into()));
                }
                self.core.set_asr_engine(Arc::new(MockAsrEngine))?;
                let removal = paths.iter().try_for_each(|path| remove_resource_path(path));
                let reload = self.reload_asr_after_removal(&mut cfg);
                removal?;
                reload?;
            }
            _ => return Err(CoreError::InvalidInput("此资源无法从资源中心删除".into())),
        }
        Ok(cfg)
    }

    fn reload_asr_after_removal(&self, cfg: &mut AppConfig) -> CoreResult<()> {
        let mut next = cfg.asr.clone();
        if next.provider_mode == AsrProviderMode::ReazonSpeechLocal
            && !reazon_assets_installed(&self.user_data, next.reazon_variant)
        {
            let other = match next.reazon_variant {
                ReazonModelVariant::Int8 => ReazonModelVariant::Fp32,
                ReazonModelVariant::Fp32 => ReazonModelVariant::Int8,
            };
            if reazon_assets_installed(&self.user_data, other) {
                next.reazon_variant = other;
            }
        }
        match open_asr(&self.runtime_root, &self.user_data, &next, &cfg.llm) {
            Ok(engine) => {
                self.core.set_asr_engine(engine)?;
                if next.reazon_variant != cfg.asr.reazon_variant {
                    cfg.asr = next;
                    config::save(&self.config_path, cfg)?;
                    self.core.update_config(cfg.clone())?;
                }
            }
            Err(error) => {
                warn_mock("ASR", &error);
                self.core
                    .set_asr_engine(Arc::new(UnavailableAsr::new(next.provider_mode, error)))?;
            }
        }
        Ok(())
    }

    pub(crate) fn delete_voicevox_pack(
        &self,
        definition: &AssetDefinition,
    ) -> CoreResult<AppConfig> {
        let asset = &definition.manifest;
        if asset.kind != AssetKind::VoicevoxVvm {
            return Err(CoreError::InvalidInput(
                "只能删除内置目录中的 VOICEVOX 语音包".into(),
            ));
        }
        let name = asset
            .local_path
            .as_deref()
            .ok_or_else(|| CoreError::Asset("语音包缺少文件名".into()))?;
        let _operation = self.begin_asset_operation(asset.id.clone(), false)?;
        let _write = self.config_write.lock().map_err(config_lock_error)?;
        let mut cfg = self.core.get_config()?;
        let local_voice = cfg.tts.mode == TtsProviderMode::VoicevoxBuiltin;
        if local_voice {
            self.core.unload_idle_tts()?;
        }
        let dir = self.asset_destination(AssetKind::VoicevoxVvm);
        let pack = dir.join(name);
        let staged = dir.join(format!("{name}.delete.part"));
        checked_managed_removal(&self.user_data, &pack)?;
        checked_managed_removal(&self.user_data, &staged)?;
        for path in [
            dir.join(format!("{name}.part")),
            dir.join(format!("{name}.import.part")),
        ] {
            checked_managed_removal(&self.user_data, &path)?;
            remove_if_present(&path)?;
        }
        if !pack.is_file() {
            return Err(CoreError::NotFound(format!("语音包 {name} 尚未下载")));
        }
        if staged.exists() {
            return Err(CoreError::Asset(format!(
                "语音包 {name} 有未完成的删除操作"
            )));
        }
        fs::rename(&pack, &staged)?;
        let refresh = (|| {
            if !local_voice {
                return Ok(());
            }
            let opened = self.open_builtin_tts_engine();
            let engine = match opened {
                Ok(engine) => {
                    let speakers = engine.list_speakers()?;
                    cfg.tts.speaker_id = available_speaker(&speakers, cfg.tts.speaker_id)?;
                    if let Some(persona) =
                        assets::builtin_voice_personas()
                            .into_iter()
                            .find(|persona| {
                                speakers.iter().any(|speaker| {
                                    speaker.name == persona.speaker_name
                                        && speaker
                                            .styles
                                            .iter()
                                            .any(|style| style.id == cfg.tts.speaker_id)
                                })
                            })
                    {
                        cfg.tts.vvm_file = persona.vvm_file;
                    }
                    engine
                }
                Err(error) => {
                    warn_mock("TTS", &error);
                    cfg.tts.speaker_id = TtsConfig::default().speaker_id;
                    cfg.tts.vvm_file = TtsConfig::default().vvm_file;
                    Arc::new(MockTtsEngine) as Arc<dyn TtsEngine>
                }
            };
            config::save(&self.config_path, &cfg)?;
            self.core.update_config(cfg.clone())?;
            self.core.set_tts_engine(engine)?;
            self.invalidate_tts_cache();
            Ok(())
        })();
        if let Err(error) = refresh {
            fs::rename(&staged, &pack)?;
            return Err(error);
        }
        fs::remove_file(staged)?;
        if local_voice {
            self.preload_builtin_voice(&cfg.tts);
        }
        Ok(cfg)
    }

    pub(crate) fn preload_builtin_voice(&self, tts: &TtsConfig) {
        if tts.mode != TtsProviderMode::VoicevoxBuiltin {
            return;
        }
        let core = self.core.clone();
        let speaker_id = tts.speaker_id;
        let _ = std::thread::Builder::new()
            .name("voicevox-preload".into())
            .spawn(move || {
                if core.get_config().is_ok_and(|config| {
                    config.tts.mode == TtsProviderMode::VoicevoxBuiltin
                        && config.tts.speaker_id == speaker_id
                }) {
                    let _ = core.preload_tts(speaker_id);
                }
            });
    }

    pub fn reload_asset_engine(&self, kind: AssetKind) -> CoreResult<()> {
        let _write = self.config_write.lock().map_err(config_lock_error)?;
        let mut cfg = self.core.get_config()?;
        match kind {
            AssetKind::ReazonSpeechModel
            | AssetKind::SherpaOnnxRuntime
            | AssetKind::SileroVadModel
                if cfg.asr.provider_mode == AsrProviderMode::ReazonSpeechLocal =>
            {
                match open_asr(&self.runtime_root, &self.user_data, &cfg.asr, &cfg.llm) {
                    Ok(engine) => self.core.set_asr_engine(engine),
                    Err(error)
                        if !reazon_assets_installed(&self.user_data, cfg.asr.reazon_variant) =>
                    {
                        self.core.set_asr_engine(Arc::new(UnavailableAsr::new(
                            cfg.asr.provider_mode,
                            error,
                        )))
                    }
                    Err(error) => Err(error),
                }
            }
            AssetKind::WhisperModel if cfg.asr.provider_mode == AsrProviderMode::LocalWhisper => {
                self.core.set_asr_engine(Arc::new(open_whisper(
                    &self.runtime_root,
                    &self.user_data,
                    cfg.asr.backend_preference,
                )?))
            }
            AssetKind::VoicevoxVvm | AssetKind::OpenJtalkDict
                if cfg.tts.mode == TtsProviderMode::VoicevoxBuiltin =>
            {
                let engine = open_voicevox(
                    &self.runtime_root,
                    &self.user_data,
                    self.tts_idle_secs.clone(),
                )?;
                let speaker = available_speaker(&engine.list_speakers()?, cfg.tts.speaker_id)?;
                if speaker != cfg.tts.speaker_id {
                    cfg.tts.speaker_id = speaker;
                    config::save(&self.config_path, &cfg)?;
                    self.core.update_config(cfg)?;
                }
                self.core.set_tts_engine(engine)?;
                self.invalidate_tts_cache();
                self.preload_builtin_voice(&self.core.get_config()?.tts);
                Ok(())
            }
            _ => Ok(()),
        }
    }

    pub(crate) fn open_builtin_tts_engine(&self) -> CoreResult<Arc<dyn TtsEngine>> {
        let engine = open_voicevox(
            &self.runtime_root,
            &self.user_data,
            self.tts_idle_secs.clone(),
        )?;
        Ok(engine)
    }

    pub(crate) fn list_builtin_tts_speakers(&self) -> CoreResult<Vec<SpeakerInfo>> {
        let _write = self.config_write.lock().map_err(config_lock_error)?;
        let cfg = self.core.get_config()?;
        if cfg.tts.mode == TtsProviderMode::VoicevoxBuiltin {
            return self.core.list_tts_speakers();
        }
        open_voicevox(
            &self.runtime_root,
            &self.user_data,
            self.tts_idle_secs.clone(),
        )?
        .list_speakers()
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

    pub(crate) fn delete_aivis_engine(
        &self,
        roaming: &Path,
        clear_user_cache: bool,
    ) -> CoreResult<AppConfig> {
        let _write = self.config_write.lock().map_err(config_lock_error)?;
        let mut cfg = self.core.get_config()?;
        self.aivis.uninstall(
            &self.user_data.join("aivis-engine"),
            roaming,
            cfg.tts.aivis.engine_dir.as_deref().map(Path::new),
            clear_user_cache,
        )?;
        cfg.tts.aivis.engine_dir = None;
        cfg.tts.aivis.auto_start = false;
        config::save(&self.config_path, &cfg)?;
        self.invalidate_tts_cache();
        self.core.update_config(cfg)
    }

    pub fn update_config(&self, next: AppConfig, scope: Option<&str>) -> CoreResult<AppConfig> {
        let config = self.write_config(|current| match scope {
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
            Some("tts") => {
                current.tts = next.tts;
                Ok(())
            }
            Some("aivisDirectory") => {
                current.tts.aivis.engine_dir = next.tts.aivis.engine_dir;
                Ok(())
            }
            Some("voice") => {
                current.tts.mode = next.tts.mode;
                current.tts.external_url = next.tts.external_url;
                current.tts.aivis = next.tts.aivis;
                current.tts.speaker_id = next.tts.speaker_id;
                current.tts.vvm_file = next.tts.vvm_file;
                current.tts.preload_on_startup = next.tts.preload_on_startup;
                current.tts.startup_greeting = next.tts.startup_greeting;
                current.tts.speed_scale = next.tts.speed_scale;
                current.tts.pitch_scale = next.tts.pitch_scale;
                current.tts.cloud_pitch_scale = next.tts.cloud_pitch_scale;
                current.tts.intonation_scale = next.tts.intonation_scale;
                current.tts.volume_scale = next.tts.volume_scale;
                current.tts.auto_emotion_style = next.tts.auto_emotion_style;
                current.tts.voice_rules = next.tts.voice_rules;
                current.tts.cloud_base_url = next.tts.cloud_base_url;
                current.tts.cloud_api_key = next.tts.cloud_api_key;
                current.tts.cloud_model = next.tts.cloud_model;
                current.tts.cloud_voice = next.tts.cloud_voice;
                current.asr.provider_mode = next.asr.provider_mode;
                current.asr.reazon_variant = next.asr.reazon_variant;
                current.asr.reazon_vad_enabled = next.asr.reazon_vad_enabled;
                current.asr.backend_preference = next.asr.backend_preference;
                current.asr.language = next.asr.language;
                current.asr.hotwords = next.asr.hotwords;
                current.asr.cloud_base_url = next.asr.cloud_base_url;
                current.asr.cloud_api_key = next.asr.cloud_api_key;
                current.asr.cloud_model = next.asr.cloud_model;
                current.mic = next.mic;
                Ok(())
            }
            Some("llm") => {
                current.llm = next.llm;
                Ok(())
            }
            Some("screenPeek") => {
                current.screen_peek = next.screen_peek;
                Ok(())
            }
            Some("network") => {
                current.network = next.network;
                Ok(())
            }
            Some("shortcuts") => {
                current.shortcuts = next.shortcuts;
                Ok(())
            }
            Some("companionMode") => {
                current.companion_mode = next.companion_mode;
                Ok(())
            }
            Some("memory") => {
                current.auto_extract_memory = next.auto_extract_memory;
                Ok(())
            }
            Some("petUi") => {
                current.pet_ui = next.pet_ui;
                Ok(())
            }
            Some(scope) => Err(CoreError::InvalidInput(format!(
                "unknown config scope: {scope}"
            ))),
        })?;
        if scope == Some("tts") {
            self.preload_builtin_voice(&config.tts);
        }
        Ok(config)
    }

    pub(crate) fn edit_avatar(
        &self,
        edit: impl FnOnce(&mut AvatarConfig),
    ) -> CoreResult<AppConfig> {
        self.write_config(|config| {
            edit(&mut config.avatar);
            Ok(())
        })
    }

    pub fn reset_avatar_offset(&self) -> CoreResult<AppConfig> {
        self.write_config(|config| {
            config.avatar.offset_y = 0.0;
            Ok(())
        })
    }

    pub(crate) fn write_config(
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
        if !(5..=120).contains(&next.screen_peek.auto_interval_mins) {
            return Err(CoreError::Config("定时窥屏间隔须为 5–120 分钟".into()));
        }
        let tts = self.prepare_tts_update(&current, &mut next.tts, &next.llm)?;
        let asr = self.prepare_asr_update(&current, &next.asr, &next.llm)?;
        let invalidate_tts =
            tts.is_some() || serde_json::to_vec(&current.tts)? != serde_json::to_vec(&next.tts)?;
        config::save(&self.config_path, &next)?;
        let config = self.core.update_config(next)?;
        if current.auto_extract_memory != config.auto_extract_memory {
            self.memory_scheduler.notify();
        }
        if let Some(engine) = tts {
            self.core.set_tts_engine(engine)?;
        }
        if invalidate_tts {
            self.invalidate_tts_cache();
        }
        if let Some(engine) = asr {
            self.core.set_asr_engine(engine)?;
        }
        if current.network.http_proxy != config.network.http_proxy {
            self.aivis.set_http_proxy(config.network.http_proxy.clone());
        }
        self.aivis.reconcile(Some(&current.tts), &config.tts);
        self.tts_idle_secs
            .store(config.tts.idle_unload_secs, Ordering::Relaxed);
        if (
            current.mic.mode,
            current.mic.release_after_secs,
            current.mic.auto_downgrade_bluetooth,
        ) != (
            config.mic.mode,
            config.mic.release_after_secs,
            config.mic.auto_downgrade_bluetooth,
        ) {
            self.mic.configure(config.mic.clone())?;
        }
        if current.tts.mode != config.tts.mode
            || current.tts.speaker_id != config.tts.speaker_id
            || current.tts.vvm_file != config.tts.vvm_file
        {
            self.preload_builtin_voice(&config.tts);
        }
        Ok(config)
    }

    fn invalidate_tts_cache(&self) {
        TTS_CACHE_GENERATION.fetch_add(1, Ordering::Relaxed);
        if let Ok(mut cache) = self.tts_cache.lock() {
            cache.clear();
        }
    }

    fn prepare_tts_update(
        &self,
        previous: &AppConfig,
        next: &mut TtsConfig,
        llm: &LlmConfig,
    ) -> CoreResult<Option<Arc<dyn TtsEngine>>> {
        let current = &previous.tts;
        let switching_mode = current.mode != next.mode;
        let engine: Arc<dyn TtsEngine> = match next.mode {
            TtsProviderMode::ExternalHttp
                if switching_mode || current.external_url != next.external_url =>
            {
                Arc::new(open_external_tts(
                    next.external_url.as_deref().unwrap_or_default(),
                )?)
            }
            TtsProviderMode::CloudAi
                if switching_mode
                    || current.cloud_base_url != next.cloud_base_url
                    || current.cloud_api_key != next.cloud_api_key
                    || current.cloud_model != next.cloud_model
                    || current.cloud_voice != next.cloud_voice
                    || (uses_llm_setting(&next.cloud_base_url)
                        && previous.llm.base_url != llm.base_url)
                    || (uses_llm_setting(&next.cloud_api_key)
                        && previous.llm.api_key != llm.api_key) =>
            {
                Arc::new(open_cloud_tts(next, llm)?)
            }
            TtsProviderMode::VoicevoxBuiltin if switching_mode => {
                match open_voicevox(
                    &self.runtime_root,
                    &self.user_data,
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
            TtsProviderMode::VoicevoxBuiltin if current.speaker_id != next.speaker_id => {
                next.speaker_id =
                    available_speaker(&self.core.list_tts_speakers()?, next.speaker_id)?;
                return Ok(None);
            }
            _ => return Ok(None),
        };
        next.speaker_id = match (next.mode, engine.engine_id()) {
            (TtsProviderMode::VoicevoxBuiltin, "mock-tts") => TtsConfig::default().speaker_id,
            (TtsProviderMode::CloudAi, _) => 0,
            (TtsProviderMode::ExternalHttp, _) if aivis_runtime::auto_start(next) => {
                // The supervised engine may still be starting when its configuration is saved.
                next.speaker_id
            }
            _ => available_speaker(&engine.list_speakers()?, next.speaker_id)?,
        };
        Ok(Some(engine))
    }

    fn prepare_asr_update(
        &self,
        previous: &AppConfig,
        next: &AsrConfig,
        llm: &LlmConfig,
    ) -> CoreResult<Option<Arc<dyn AsrEngine>>> {
        let current = &previous.asr;
        let switching_mode = current.provider_mode != next.provider_mode;
        let engine: Arc<dyn AsrEngine> = match next.provider_mode {
            AsrProviderMode::CloudAi
                if switching_mode
                    || current.cloud_base_url != next.cloud_base_url
                    || current.cloud_api_key != next.cloud_api_key
                    || current.cloud_model != next.cloud_model
                    || (uses_llm_setting(&next.cloud_base_url)
                        && previous.llm.base_url != llm.base_url)
                    || (uses_llm_setting(&next.cloud_api_key)
                        && previous.llm.api_key != llm.api_key) =>
            {
                Arc::new(open_cloud_asr(next, llm)?)
            }
            AsrProviderMode::LocalWhisper
                if switching_mode || current.backend_preference != next.backend_preference =>
            {
                match open_whisper(&self.runtime_root, &self.user_data, next.backend_preference) {
                    Ok(engine) => Arc::new(engine),
                    Err(error) if switching_mode => {
                        warn_mock("ASR", &error);
                        Arc::new(UnavailableAsr::new(next.provider_mode, error))
                    }
                    Err(error) => return Err(error),
                }
            }
            AsrProviderMode::ReazonSpeechLocal
                if switching_mode
                    || current.reazon_variant != next.reazon_variant
                    || current.reazon_vad_enabled != next.reazon_vad_enabled =>
            {
                match open_asr(&self.runtime_root, &self.user_data, next, llm) {
                    Ok(engine) => engine,
                    Err(error)
                        if !reazon_assets_installed(&self.user_data, next.reazon_variant) =>
                    {
                        Arc::new(UnavailableAsr::new(next.provider_mode, error))
                    }
                    Err(error) => return Err(error),
                }
            }
            _ => return Ok(None),
        };
        Ok(Some(engine))
    }
}

fn open_directory_in_explorer(dir: &Path) -> CoreResult<()> {
    #[cfg(windows)]
    {
        std::process::Command::new("explorer.exe")
            .arg(dir)
            .spawn()?;
        Ok(())
    }
    #[cfg(not(windows))]
    {
        let _ = dir;
        Err(CoreError::NotImplemented(
            "打开本地目录暂仅支持 Windows".into(),
        ))
    }
}

fn uses_llm_setting(value: &Option<String>) -> bool {
    value.as_deref().is_none_or(|value| value.trim().is_empty())
}

type AssetOperations = HashMap<String, Option<Arc<AtomicBool>>>;

pub struct AssetDownload {
    id: String,
    pub cancelled: Arc<AtomicBool>,
    downloads: Arc<Mutex<AssetOperations>>,
}

fn verify_empty_wal(path: &Path) -> CoreResult<()> {
    match fs::metadata(path) {
        Ok(metadata) if metadata.len() > 0 => Err(CoreError::Storage(
            "数据库仍有待落盘数据，请关闭其他访问数据库的程序后重试备份".into(),
        )),
        Ok(_) => Ok(()),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(error.into()),
    }
}

fn clear_partial_files(
    dir: &Path,
    protected: &[PathBuf],
    summary: &mut CacheClearSummaryDto,
) -> io::Result<()> {
    let metadata = match fs::symlink_metadata(dir) {
        Ok(metadata) => metadata,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(()),
        Err(error) => return Err(error),
    };
    if !metadata.is_dir() || is_link(&metadata) {
        return Ok(());
    }
    for entry in fs::read_dir(dir)? {
        let path = entry?.path();
        let metadata = match fs::symlink_metadata(&path) {
            Ok(metadata) => metadata,
            Err(error) if error.kind() == io::ErrorKind::NotFound => continue,
            Err(error) => return Err(error),
        };
        if is_link(&metadata) {
            continue;
        }
        if protected
            .iter()
            .any(|active| same_asset_path(active, &path))
        {
            continue;
        }
        if metadata.is_dir() {
            clear_partial_files(&path, protected, summary)?;
        } else if metadata.is_file()
            && path
                .extension()
                .is_some_and(|ext| ext.eq_ignore_ascii_case("part"))
        {
            fs::remove_file(path)?;
            summary.partialFiles += 1.0;
            summary.freedBytes += metadata.len() as f64;
        }
    }
    Ok(())
}

pub(crate) fn checked_managed_removal(base: &Path, path: &Path) -> CoreResult<bool> {
    let invalid = || CoreError::Asset("拒绝删除托管目录之外或经过链接的资源".into());
    let relative = path.strip_prefix(base).map_err(|_| invalid())?;
    if relative.as_os_str().is_empty()
        || relative
            .components()
            .any(|part| !matches!(part, std::path::Component::Normal(_)))
    {
        return Err(invalid());
    }
    let mut current = base.to_path_buf();
    let mut components = relative.components().peekable();
    loop {
        match fs::symlink_metadata(&current) {
            Ok(metadata)
                if is_link(&metadata) || (components.peek().is_some() && !metadata.is_dir()) =>
            {
                return Err(invalid())
            }
            Ok(_) => {}
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(false),
            Err(error) => return Err(error.into()),
        }
        match components.next() {
            Some(std::path::Component::Normal(name)) => current.push(name),
            Some(_) => return Err(invalid()),
            None => return Ok(true),
        }
    }
}

pub(crate) fn remove_resource_path(path: &Path) -> CoreResult<()> {
    match fs::symlink_metadata(path) {
        Ok(metadata) if is_link(&metadata) => {
            Err(CoreError::Asset("拒绝删除已被替换为链接的资源".into()))
        }
        Ok(metadata) if metadata.is_dir() => Ok(fs::remove_dir_all(path)?),
        Ok(_) => Ok(fs::remove_file(path)?),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(error.into()),
    }
}

fn remove_if_present(path: &Path) -> CoreResult<()> {
    match fs::remove_file(path) {
        Ok(()) => Ok(()),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(error.into()),
    }
}

fn same_asset_path(left: &Path, right: &Path) -> bool {
    #[cfg(windows)]
    return left.as_os_str().eq_ignore_ascii_case(right.as_os_str());
    #[cfg(not(windows))]
    return left == right;
}

fn is_link(metadata: &fs::Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x400;
        metadata.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0
    }
    #[cfg(not(windows))]
    metadata.file_type().is_symlink()
}

fn database_lock_error<T>(error: std::sync::PoisonError<T>) -> CoreError {
    CoreError::Storage(format!("locking database writes: {error}"))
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

const OPEN_JTALK_DIR: &str = "open_jtalk_dic_utf_8-1.11";
const OPEN_JTALK_FILES: [&str; 9] = [
    "char.bin",
    "COPYING",
    "left-id.def",
    "matrix.bin",
    "pos-id.def",
    "rewrite.def",
    "right-id.def",
    "sys.dic",
    "unk.dic",
];

fn open_jtalk_installed(path: &Path) -> bool {
    fs::symlink_metadata(path).is_ok_and(|metadata| metadata.is_dir() && !is_link(&metadata))
        && OPEN_JTALK_FILES.iter().all(|name| {
            fs::symlink_metadata(path.join(name)).is_ok_and(|metadata| {
                metadata.is_file() && !is_link(&metadata) && metadata.len() > 0
            })
        })
}

const IPADIC_FILES: [&str; 9] = [
    "char_def.bin",
    "matrix.mtx",
    "dict.trie",
    "dict.valsidx",
    "dict.vals",
    "dict.wordsidx",
    "dict.words",
    "unk.bin",
    "metadata.json",
];
const IPADIC_ACTIVE: &str = "lindera-ipadic.active";

fn managed_ipadic_dir(root: &Path) -> Option<PathBuf> {
    let name = fs::read_to_string(root.join(IPADIC_ACTIVE)).ok()?;
    let name = name.trim();
    if !name.starts_with("lindera-ipadic-")
        || !name
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-')
    {
        return None;
    }
    let path = root.join(name);
    (fs::symlink_metadata(&path).is_ok_and(|meta| meta.is_dir())
        && IPADIC_FILES.iter().all(|file| {
            fs::symlink_metadata(path.join(file))
                .is_ok_and(|meta| meta.is_file() && meta.len() != 0)
        }))
    .then_some(path)
}

fn open_lindera(managed: &Path, runtime: &Path) -> CoreResult<LinderaTokenizer> {
    if let Some(dir) = managed_ipadic_dir(managed) {
        match LinderaTokenizer::from_dir(dir) {
            Ok(tokenizer) => return Ok(tokenizer),
            Err(error) => warn_mock("managed tokenizer", &error),
        }
    }
    LinderaTokenizer::from_dir(runtime.join("lindera-ipadic"))
}

fn install_ipadic_archive(
    archive: &Path,
    root: &Path,
    cancelled: &AtomicBool,
) -> CoreResult<LinderaTokenizer> {
    check_ipadic_cancelled(cancelled)?;
    fs::create_dir_all(root)?;
    let staging = tempfile::Builder::new()
        .prefix("lindera-ipadic-")
        .tempdir_in(root)?;
    let mut magic = [0; 2];
    fs::File::open(archive)?.read_exact(&mut magic)?;
    if magic == [0x1f, 0x8b] {
        extract_ipadic_tar(archive, staging.path(), cancelled)?;
    } else {
        let mut zip = zip::ZipArchive::new(fs::File::open(archive)?).map_err(ipadic_zip_error)?;
        let entries = (0..zip.len())
            .filter_map(|index| {
                let entry = zip.by_index(index).ok()?;
                if !entry.is_file() || entry.is_symlink() {
                    return None;
                }
                Some((index, entry.enclosed_name()?))
            })
            .collect::<Vec<_>>();
        for (index, name) in ipadic_members(&entries)? {
            let entry = zip.by_index(*index).map_err(ipadic_zip_error)?;
            write_dictionary_file(entry, &staging.path().join(name), cancelled)?;
        }
    }

    let tokenizer = LinderaTokenizer::from_dir(staging.path())?;
    tokenizer.tokenize("日本語を勉強します。")?;
    check_ipadic_cancelled(cancelled)?;
    let mut marker = tempfile::NamedTempFile::new_in(root)?;
    let stage = staging
        .path()
        .file_name()
        .ok_or_else(|| CoreError::Asset("IPADIC 安装目录无效".into()))?;
    writeln!(marker, "{}", stage.to_string_lossy())?;
    marker.as_file().sync_all()?;
    marker
        .persist(root.join(IPADIC_ACTIVE))
        .map_err(|error| error.error)?;
    let _ = staging.keep();
    Ok(tokenizer)
}

fn ipadic_members<T>(entries: &[(T, PathBuf)]) -> CoreResult<Vec<(&T, &'static str)>> {
    let mut candidates = entries.iter().filter_map(|(_, path)| {
        (path.file_name()? == "metadata.json")
            .then(|| path.parent())
            .flatten()
    });
    let parent = candidates
        .find(|parent| {
            IPADIC_FILES.iter().all(|name| {
                let target = parent.join(name);
                entries.iter().any(|(_, path)| path == &target)
            })
        })
        .ok_or_else(|| CoreError::Asset("压缩包缺少完整的 Lindera IPADIC 二进制词典".into()))?;
    let mut members = Vec::new();
    for name in IPADIC_FILES.into_iter().chain(["NOTICE.txt"]) {
        let expected = parent.join(name);
        let mut matching = entries.iter().filter(|(_, path)| path == &expected);
        if let Some((entry, _)) = matching.next() {
            if matching.next().is_some() {
                return Err(CoreError::Asset(format!("IPADIC 压缩包含重复文件：{name}")));
            }
            members.push((entry, name));
        }
    }
    Ok(members)
}

fn ipadic_zip_error(error: zip::result::ZipError) -> CoreError {
    CoreError::Asset(format!("无法读取 IPADIC ZIP：{error}"))
}

fn check_ipadic_cancelled(cancelled: &AtomicBool) -> CoreResult<()> {
    if cancelled.load(Ordering::Relaxed) {
        return Err(CoreError::Asset("download cancelled".into()));
    }
    Ok(())
}

fn write_dictionary_file(
    mut input: impl Read,
    path: &Path,
    cancelled: &AtomicBool,
) -> CoreResult<()> {
    const MAX_FILE_BYTES: u64 = 128 * 1024 * 1024;
    let mut output = fs::File::options()
        .create_new(true)
        .write(true)
        .open(path)?;
    let mut buffer = [0; 64 * 1024];
    let mut written = 0;
    loop {
        check_ipadic_cancelled(cancelled)?;
        let count = input.read(&mut buffer)?;
        if count == 0 {
            break;
        }
        written += count as u64;
        if written > MAX_FILE_BYTES {
            return Err(CoreError::Asset("词典文件过大".into()));
        }
        output.write_all(&buffer[..count])?;
    }
    if written == 0 {
        return Err(CoreError::Asset("词典文件为空".into()));
    }
    output.sync_all()?;
    Ok(())
}

fn extract_ipadic_tar(
    archive: &Path,
    destination: &Path,
    cancelled: &AtomicBool,
) -> CoreResult<()> {
    // Only stream explicitly selected members. The system tar never writes file paths.
    let listing = stream_dictionary_tar(archive, None, |output| {
        const LIMIT: u64 = 1024 * 1024;
        let mut listing = String::new();
        output.take(LIMIT + 1).read_to_string(&mut listing)?;
        if listing.len() as u64 > LIMIT {
            return Err(CoreError::Asset("IPADIC 压缩包文件列表过大".into()));
        }
        Ok(listing)
    })?;
    let entries = listing
        .lines()
        .filter_map(|name| {
            let path = Path::new(name);
            if name.contains(['\\', ':'])
                || path.components().any(|part| {
                    !matches!(
                        part,
                        std::path::Component::Normal(_) | std::path::Component::CurDir
                    )
                })
            {
                return None;
            }
            Some((name, path.to_path_buf()))
        })
        .collect::<Vec<_>>();
    for (member, name) in ipadic_members(&entries)? {
        check_ipadic_cancelled(cancelled)?;
        stream_dictionary_tar(archive, Some(member), |output| {
            write_dictionary_file(output, &destination.join(name), cancelled)
        })?;
    }
    Ok(())
}

fn stream_dictionary_tar<T>(
    archive: &Path,
    member: Option<&str>,
    consume: impl FnOnce(std::process::ChildStdout) -> CoreResult<T>,
) -> CoreResult<T> {
    use std::process::{Command, Stdio};
    #[cfg(windows)]
    let mut command = {
        use std::os::windows::process::CommandExt;
        let windows = std::env::var_os("SystemRoot")
            .ok_or_else(|| CoreError::Asset("未找到 Windows tar.exe".into()))?;
        let mut command = Command::new(PathBuf::from(windows).join("System32").join("tar.exe"));
        command.creation_flags(windows_sys::Win32::System::Threading::CREATE_NO_WINDOW);
        command
    };
    #[cfg(not(windows))]
    let mut command = Command::new("tar");
    if let Some(member) = member {
        command.arg("-xOf").arg(archive).arg("--").arg(member);
    } else {
        command.arg("-tf").arg(archive);
    }
    let mut child = command
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|error| CoreError::Asset(format!("无法启动系统 tar 来导入词典：{error}")))?;
    let output = child.stdout.take().expect("stdout configured as a pipe");
    let result = consume(output);
    if result.is_err() {
        let _ = child.kill();
    }
    let status = child.wait()?;
    let value = result?;
    if !status.success() {
        return Err(CoreError::Asset(format!("无法读取词典 .tar.gz：{status}")));
    }
    Ok(value)
}

#[cfg(test)]
#[test]
#[ignore = "requires an upstream IPADIC archive"]
fn official_ipadic_archive_smoke() {
    let archive = PathBuf::from(std::env::var_os("NIHONCO_IPADIC_SMOKE_ARCHIVE").unwrap());
    let root = tempfile::tempdir().unwrap();
    let engine = install_ipadic_archive(&archive, root.path(), &AtomicBool::new(false)).unwrap();
    let tokens = engine.tokenize("日本語を勉強します。").unwrap();
    println!("{tokens:?}");
    assert!(tokens
        .iter()
        .any(|token| token.surface == "日本語" && token.reading_kana == "にほんご"));
    assert!(managed_ipadic_dir(root.path()).is_some());
    assert_eq!(
        open_lindera(root.path(), root.path())
            .unwrap()
            .tokenize("日本語を勉強します。")
            .unwrap()
            .len(),
        tokens.len()
    );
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

struct UnavailableAsr {
    reason: String,
    mode: AsrProviderMode,
}

impl UnavailableAsr {
    fn new(mode: AsrProviderMode, error: CoreError) -> Self {
        let reason = match error {
            CoreError::Asr(reason) => reason,
            error => error.to_string(),
        };
        Self { reason, mode }
    }
}

impl AsrEngine for UnavailableAsr {
    fn active_backend(&self) -> AsrBackendInfo {
        let mut backend = MockAsrEngine.active_backend();
        backend.fallback_reason = Some(self.reason.clone());
        backend
    }

    fn transcribe(&self, pcm_16k: &[f32], options: &AsrOptions) -> CoreResult<AsrResult> {
        if self.mode == AsrProviderMode::ReazonSpeechLocal {
            return Err(CoreError::Asr(self.reason.clone()));
        }
        let mut result = MockAsrEngine.transcribe(pcm_16k, options)?;
        result.backend = self.active_backend();
        Ok(result)
    }
}

fn user_vvm_dir(user_data: &Path) -> PathBuf {
    user_data.join("models").join("vvms")
}

pub fn open_cloud_asr(asr: &AsrConfig, llm: &LlmConfig) -> CoreResult<CloudAiAsrEngine> {
    let base_url = asr
        .cloud_base_url
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(&llm.base_url);
    let api_key = asr
        .cloud_api_key
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(&llm.api_key);
    CloudAiAsrEngine::new(CloudAiAsrConfig::new(
        base_url,
        api_key,
        asr.cloud_model.clone(),
    ))
}

fn open_asr(
    root: &Path,
    data_dir: &Path,
    asr: &AsrConfig,
    llm: &LlmConfig,
) -> CoreResult<Arc<dyn AsrEngine>> {
    match asr.provider_mode {
        AsrProviderMode::ReazonSpeechLocal => {
            if !cfg!(all(windows, target_arch = "x86_64")) {
                return Err(CoreError::Asr(
                    "ReazonSpeech 本地运行库适用于 Windows x64。".into(),
                ));
            }
            let (model, runtime) = reazon_dirs(data_dir, asr.reazon_variant);
            let vad = if asr.reazon_vad_enabled {
                let definitions = assets::asr_asset_definitions();
                let definition = definitions
                    .iter()
                    .find(|entry| entry.manifest.kind == AssetKind::SileroVadModel);
                definition
                    .and_then(|entry| scan_asset(data_dir.join("models"), entry).ok())
                    .filter(|asset| asset.status == AssetStatus::Installed)
                    .and_then(|asset| asset.local_path.map(PathBuf::from))
            } else {
                None
            };
            Ok(Arc::new(ReazonSpeechEngine::new(
                &model,
                &runtime,
                asr.reazon_variant,
                vad.as_deref(),
            )?))
        }
        AsrProviderMode::CloudAi => Ok(Arc::new(open_cloud_asr(asr, llm)?)),
        AsrProviderMode::LocalWhisper => Ok(Arc::new(open_whisper(
            root,
            data_dir,
            asr.backend_preference,
        )?)),
    }
}

fn reazon_dirs(data_dir: &Path, variant: ReazonModelVariant) -> (PathBuf, PathBuf) {
    let models = data_dir.join("models");
    (
        assets::reazon_model_dir(&models, variant),
        models.join(assets::SHERPA_RUNTIME_DIR),
    )
}

fn reazon_assets_installed(data_dir: &Path, variant: ReazonModelVariant) -> bool {
    let (model, runtime) = reazon_dirs(data_dir, variant);
    assets::reazon_model_files(&model, variant).is_ok()
        && assets::asr_archive_is_installed(AssetKind::SherpaOnnxRuntime, &runtime)
}

pub fn open_external_tts(url: &str) -> CoreResult<ExternalHttpTtsEngine> {
    ExternalHttpTtsEngine::new(ExternalHttpTtsConfig::new(url))
}

pub fn open_cloud_tts(tts: &TtsConfig, llm: &LlmConfig) -> CoreResult<CloudAiTtsEngine> {
    let base_url = tts
        .cloud_base_url
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(&llm.base_url);
    let api_key = tts
        .cloud_api_key
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(&llm.api_key);
    CloudAiTtsEngine::new(CloudAiTtsConfig::new(
        base_url,
        api_key,
        tts.cloud_model.clone(),
        tts.cloud_voice.clone(),
    ))
}

fn open_tts(
    root: &Path,
    user_data: &Path,
    tts: &mut TtsConfig,
    llm: &LlmConfig,
    idle_secs: Arc<AtomicU32>,
) -> CoreResult<Arc<dyn TtsEngine>> {
    let engine: Arc<dyn TtsEngine> = match tts.mode {
        TtsProviderMode::ExternalHttp => Arc::new(open_external_tts(
            tts.external_url.as_deref().unwrap_or_default(),
        )?),
        TtsProviderMode::CloudAi => Arc::new(open_cloud_tts(tts, llm)?),
        TtsProviderMode::VoicevoxBuiltin => open_voicevox(root, user_data, idle_secs)?,
    };
    if tts.mode == TtsProviderMode::VoicevoxBuiltin {
        tts.speaker_id = available_speaker(&engine.list_speakers()?, tts.speaker_id)?;
    }
    Ok(engine)
}

fn available_speaker(speakers: &[SpeakerInfo], preferred: u32) -> CoreResult<u32> {
    let mut styles = speakers.iter().flat_map(|speaker| &speaker.styles);
    styles
        .clone()
        .find(|style| style.id == preferred)
        .or_else(|| styles.next())
        .map(|style| style.id)
        .ok_or_else(|| CoreError::Tts("TTS 服务没有可用说话人风格".into()))
}

fn select_vvm_dir(bundled: PathBuf, user: PathBuf) -> io::Result<PathBuf> {
    let entries = match fs::read_dir(&user) {
        Ok(entries) => entries,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(bundled),
        Err(error) => return Err(error),
    };
    for entry in entries {
        let path = entry?.path();
        if path
            .extension()
            .is_some_and(|ext| ext.eq_ignore_ascii_case("vvm"))
            && path.is_file()
        {
            return Ok(user);
        }
    }
    Ok(bundled)
}

fn open_voicevox(
    root: &Path,
    user_data: &Path,
    idle_secs: Arc<AtomicU32>,
) -> CoreResult<Arc<IdleVoicevox>> {
    let mut config = VoicevoxConfig::from_runtime_root(root.join("voicevox"));
    config.vvm_dir = select_vvm_dir(config.vvm_dir, user_vvm_dir(user_data))?;
    let managed_dict = user_data.join("assets").join(OPEN_JTALK_DIR);
    if open_jtalk_installed(&managed_dict) {
        config.open_jtalk_dict_dir = managed_dict;
    } else if !config.open_jtalk_dict_dir.is_dir() {
        return Err(CoreError::Tts(
            "请在资源中心安装 VOICEVOX 日语读音词典（Open JTalk）。".into(),
        ));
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

fn tts_cache_key(cfg: &TtsConfig, llm_base_url: &str, engine_id: &str, req: &TtsRequest) -> String {
    use sha2::{Digest, Sha256};

    let mut hash = Sha256::new();
    let mut feed = |bytes: &[u8]| {
        hash.update((bytes.len() as u64).to_le_bytes());
        hash.update(bytes);
    };
    let mode_tag = match cfg.mode {
        TtsProviderMode::VoicevoxBuiltin => "voicevox",
        TtsProviderMode::ExternalHttp => "http",
        TtsProviderMode::CloudAi => "cloud",
    };
    let cloud_base_url = cfg
        .cloud_base_url
        .as_deref()
        .map(str::trim)
        .filter(|url| !url.is_empty())
        .unwrap_or(llm_base_url);
    feed(b"v2-tts-cache-3");
    feed(mode_tag.as_bytes());
    feed(engine_id.as_bytes());
    feed(cfg.vvm_file.as_bytes());
    feed(&cfg.speaker_id.to_le_bytes());
    feed(cloud_base_url.as_bytes());
    feed(cfg.cloud_model.as_deref().unwrap_or("").as_bytes());
    feed(cfg.cloud_voice.as_deref().unwrap_or("").as_bytes());
    feed(cfg.external_url.as_deref().unwrap_or("").as_bytes());
    feed(&req.speaker_id.to_le_bytes());
    feed(
        &req.speed_scale
            .unwrap_or(cfg.speed_scale)
            .to_bits()
            .to_le_bytes(),
    );
    feed(
        &req.pitch_scale
            .unwrap_or(cfg.pitch_scale)
            .to_bits()
            .to_le_bytes(),
    );
    if cfg.mode == TtsProviderMode::CloudAi {
        feed(
            &req.cloud_pitch_scale
                .unwrap_or(cfg.cloud_pitch_scale)
                .to_bits()
                .to_le_bytes(),
        );
    }
    feed(
        &req.intonation_scale
            .unwrap_or(cfg.intonation_scale)
            .to_bits()
            .to_le_bytes(),
    );
    feed(
        &req.volume_scale
            .unwrap_or(cfg.volume_scale)
            .to_bits()
            .to_le_bytes(),
    );
    feed(req.emotion_hint.as_deref().unwrap_or("").as_bytes());
    feed(req.voice_override.as_deref().unwrap_or("").as_bytes());
    feed(req.text.trim().as_bytes());
    hex::encode(hash.finalize())
}

#[cfg(test)]
#[test]
fn touch_cache_keys_distinguish_voices_and_live_engines() {
    let cfg = TtsConfig::default();
    let request = TtsRequest {
        text: "くすぐったいよ！".into(),
        speaker_id: cfg.speaker_id,
        speed_scale: None,
        cloud_pitch_scale: None,
        pitch_scale: None,
        intonation_scale: None,
        volume_scale: None,
        emotion_hint: None,
        voice_override: None,
        expected_ruby: None,
        use_cache: true,
    };
    let base = "https://example.com/v1";
    let engine = "voicevox-core";
    let key = |config: &TtsConfig| tts_cache_key(config, base, engine, &request);
    let keys = [
        key(&cfg),
        key(&TtsConfig {
            vvm_file: "1.vvm".into(),
            ..cfg.clone()
        }),
        key(&TtsConfig {
            speaker_id: cfg.speaker_id + 1,
            ..cfg.clone()
        }),
        key(&TtsConfig {
            cloud_voice: Some("different".into()),
            ..cfg.clone()
        }),
        key(&TtsConfig {
            mode: TtsProviderMode::CloudAi,
            ..cfg.clone()
        }),
        key(&TtsConfig {
            external_url: Some("http://localhost:10101".into()),
            ..cfg.clone()
        }),
        key(&TtsConfig {
            cloud_model: Some("model".into()),
            ..cfg.clone()
        }),
        tts_cache_key(&cfg, base, "mock-tts", &request),
        tts_cache_key(&cfg, "https://example.org/v1", engine, &request),
    ];
    assert_eq!(
        keys.iter().collect::<std::collections::HashSet<_>>().len(),
        keys.len()
    );
    assert_eq!(
        keys[0],
        key(&TtsConfig {
            cloud_base_url: Some("  ".into()),
            ..cfg.clone()
        })
    );
    assert_eq!(
        keys[0],
        key(&TtsConfig {
            cloud_base_url: Some(base.into()),
            ..cfg
        })
    );
}

fn encode_tts_cache_entry(resp: &TtsSynthesisResponse) -> String {
    format!(
        "{}\n{}\n{}\n{}",
        resp.sample_rate, resp.duration_ms, resp.engine_id, resp.wav_base64
    )
}

fn decode_tts_cache_entry(raw: &str) -> Option<TtsSynthesisResponse> {
    let mut lines = raw.lines();
    let sample_rate = lines.next()?.trim().parse::<u32>().ok()?;
    let duration_ms = lines.next()?.trim().parse::<u32>().ok()?;
    let engine_id = lines.next()?.trim().to_string();
    let wav_base64 = lines.next()?.trim().to_string();
    if wav_base64.is_empty() {
        return None;
    }
    Some(TtsSynthesisResponse {
        wav_base64,
        sample_rate,
        duration_ms,
        engine_id,
        elapsed_ms: 0,
    })
}
