use std::collections::{hash_map::Entry, HashMap};
use std::fs;
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use nihonco_audio::sudachi_tokenizer::{SudachiSplitMode, SudachiTokenizer};
use nihonco_audio::tokenizer::LinderaTokenizer;
use nihonco_audio::tts_voicevox::VoicevoxConfig;
use nihonco_core::assets::{self, AssetDefinition, DownloadOptions};
use nihonco_core::config;
use nihonco_core::dto::{
    AppConfig, AsrProviderMode, AssetKind, AssetManifestItem, AssetPathsDto, AssetStatus,
    DownloadProgressEvent, JpDictionaryEngine, ReazonModelVariant, TtsConfig, TtsProviderMode,
};
use nihonco_core::service::{MockAsrEngine, MockTokenizer, MockTtsEngine};
use nihonco_core::traits::{AsrEngine, Tokenizer, TtsEngine};
use nihonco_core::{CoreError, CoreResult};

use super::voice::{
    available_speaker, open_asr, open_voicevox, open_whisper, reazon_assets_installed, warn_mock,
    whisper_dev_model_dir, UnavailableAsr,
};
use super::{config_lock_error, open_directory_in_explorer, AppState};
use crate::commands::dto::CacheClearSummaryDto;

pub(super) const WHISPER_MODEL: &str = "ggml-small-q5_1.bin";
const WHISPER_MODEL_EXPECTED_BYTES: u64 = 190_085_487;

#[cfg(windows)]
fn roaming_whisper_candidates(roaming: &Path) -> [PathBuf; 3] {
    let root = roaming.join("Nihonco");
    [root.join(".whisper"), root.clone(), root.join("data")]
        .map(|dir| dir.join("models").join(WHISPER_MODEL))
}

#[cfg(all(test, windows))]
#[test]
fn probes_real_v1_roaming_whisper_model() {
    let tmp = tempfile::tempdir().unwrap();
    let model = tmp
        .path()
        .join(r"Nihonco\.whisper\models\ggml-small-q5_1.bin");
    fs::create_dir_all(model.parent().unwrap()).unwrap();
    fs::File::create(&model)
        .unwrap()
        .set_len(WHISPER_MODEL_EXPECTED_BYTES)
        .unwrap();
    assert_eq!(
        roaming_whisper_candidates(tmp.path())
            .into_iter()
            .find(|p| p.is_file()),
        Some(model)
    );
}

pub(super) type AssetOperations = HashMap<String, Option<Arc<AtomicBool>>>;

pub struct AssetDownload {
    id: String,
    pub cancelled: Arc<AtomicBool>,
    downloads: Arc<Mutex<AssetOperations>>,
}

impl Drop for AssetDownload {
    fn drop(&mut self) {
        if let Ok(mut downloads) = self.downloads.lock() {
            downloads.remove(&self.id);
        }
    }
}

impl AppState {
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
                candidates.extend(roaming_whisper_candidates(&roaming));
            }
            if let Some(local) = std::env::var_os("LOCALAPPDATA").map(PathBuf::from) {
                candidates.push(local.join("Nihonco").join("models").join(WHISPER_MODEL));
            }
            if let Some(dev_dir) = whisper_dev_model_dir() {
                candidates.push(dev_dir.join(WHISPER_MODEL));
            }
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

    pub(crate) fn clear_app_cache(&self) -> CoreResult<CacheClearSummaryDto> {
        let enrich_entries = self.store.clear_enrich_cache()?;
        let downloads = self.downloads.lock().map_err(asset_lock_error)?;
        let mut summary = CacheClearSummaryDto {
            enrichEntries: enrich_entries as f64,
            ..Default::default()
        };
        let mut remove = |path: PathBuf| -> CoreResult<()> {
            if checked_managed_removal(&self.user_data, &path)? {
                let meta = fs::symlink_metadata(&path)?;
                if meta.is_file() {
                    fs::remove_file(path)?;
                    summary.partialFiles += 1.0;
                    summary.freedBytes += meta.len() as f64;
                }
            }
            Ok(())
        };
        for definition in assets::builtin_asset_definitions()
            .into_iter()
            .chain(assets::asr_asset_definitions())
        {
            let asset = definition.manifest;
            if downloads.contains_key(&asset.id) {
                continue;
            }
            let dir = self.asset_destination(asset.kind);
            if asset.kind == AssetKind::CudaPack {
                let staging = dir.join(assets::CUDA_PACK_DOWNLOAD_DIR).join("wheels");
                for wheel in assets::CUDA_WHEELS {
                    remove(staging.join(format!("{}.part", wheel.filename)))?;
                }
            } else if asset.id == assets::KWS_JA || asset.kind == AssetKind::ReazonPunctModel {
                let files = dir.join(format!("{}.download", asset.id)).join("files");
                if checked_managed_removal(&self.user_data, &files)? {
                    for entry in fs::read_dir(files)? {
                        let path = entry?.path();
                        if path.extension().is_some_and(|ext| ext == "part") {
                            remove(path)?;
                        }
                    }
                }
            } else if asset.kind == AssetKind::ReazonSpeechModel {
                let variant = if asset.id == ReazonModelVariant::Int8.asset_id() {
                    ReazonModelVariant::Int8
                } else {
                    ReazonModelVariant::Fp32
                };
                let staging = assets::reazon_download_dir(&dir, variant).join("files");
                for name in assets::reazon_model_filenames(variant) {
                    remove(staging.join(format!("{name}.part")))?;
                }
            } else if let Some(name) = asset.local_path {
                remove(dir.join(format!("{name}.part")))?;
                remove(dir.join(format!("{name}.import.part")))?;
                if asset.kind == AssetKind::LinderaDict {
                    remove(dir.join("lindera-ipadic.tar.gz.import.part"))?;
                }
            }
        }
        if let Ok(mut cache) = self.tts_cache.lock() {
            cache.clear();
        }
        let _samples = self.voice_sample_cache.lock().map_err(asset_lock_error)?;
        let cache = self.user_data.join("tts-cache");
        if checked_managed_removal(&self.user_data, &cache)? {
            for entry in fs::read_dir(&cache)? {
                let entry = entry?;
                if entry
                    .file_name()
                    .to_str()
                    .and_then(|n| n.strip_suffix(".tts"))
                    .is_some_and(|key| {
                        key.len() == 64 && key.bytes().all(|b| b.is_ascii_hexdigit())
                    })
                {
                    remove(entry.path())?;
                }
            }
            for key in assets::voice_sample_cache_keys() {
                let dir = cache.join("samples");
                remove(dir.join(format!("{key}.wav")))?;
                remove(dir.join(format!("{key}.wav.part")))?;
            }
        }
        Ok(summary)
    }

    pub(crate) fn user_data_dir(&self) -> &Path {
        &self.user_data
    }

    pub fn asset_destination(&self, kind: AssetKind) -> PathBuf {
        match kind {
            AssetKind::KwsModel
            | AssetKind::WhisperModel
            | AssetKind::ReazonSpeechModel
            | AssetKind::ReazonPunctModel
            | AssetKind::SherpaOnnxRuntime
            | AssetKind::SileroVadModel => self.user_data.join("models"),
            AssetKind::VoicevoxVvm => user_vvm_dir(&self.user_data),
            AssetKind::CudaPack
            | AssetKind::LinderaDict
            | AssetKind::SudachiDict
            | AssetKind::OpenJtalkDict => self.user_data.join("assets"),
        }
    }

    pub fn scan_asset_manifest(&self) -> CoreResult<Vec<AssetManifestItem>> {
        let models = self.user_data.join("models");
        assets::checked_managed_path(&self.user_data, &models)?;
        let mut items = assets::scan_definitions(
            models,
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
            if kind == AssetKind::SudachiDict {
                let mut item = definition.manifest;
                let installed = managed_sudachi_dir(&dir);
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

    pub(crate) fn install_cuda_pack(
        &self,
        options: &DownloadOptions,
        cancelled: &AtomicBool,
        prefer_mirrors: bool,
        progress: impl FnMut(&DownloadProgressEvent),
    ) -> CoreResult<()> {
        super::cuda_pack::install(
            &self.user_data,
            options,
            cancelled,
            prefer_mirrors,
            progress,
        )
    }

    pub(crate) fn install_ipadic(&self, archive: &Path, cancelled: &AtomicBool) -> CoreResult<()> {
        let root = self.asset_destination(AssetKind::LinderaDict);
        let _write = self.config_write.lock().map_err(config_lock_error)?;
        let previous = managed_ipadic_dir(&root);
        let _ = install_ipadic_archive(archive, &root, cancelled)?;
        let config = self.core.get_config()?;
        let selected = open_selected_tokenizer(
            &root,
            &self.runtime_root,
            config.pet_ui.jp_dictionary_engine,
        )?;
        self.core.set_tokenizer(selected)?;
        self.tokenizer_ready.store(true, Ordering::Relaxed);
        if let Some(previous) = previous {
            // An in-flight tokenizer can still have files mapped on Windows.
            let _ = fs::remove_dir_all(previous);
        }
        Ok(())
    }

    pub(crate) fn install_sudachi(&self, archive: &Path, cancelled: &AtomicBool) -> CoreResult<()> {
        let root = self.asset_destination(AssetKind::SudachiDict);
        let _write = self.config_write.lock().map_err(config_lock_error)?;
        let tokenizer = install_sudachi_archive(archive, &root, cancelled)?;
        if self.core.get_config()?.pet_ui.jp_dictionary_engine == JpDictionaryEngine::SudachiCore {
            self.core.set_tokenizer(Arc::new(tokenizer))?;
            self.tokenizer_ready.store(true, Ordering::Relaxed);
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

    pub fn begin_download(&self, id: String) -> CoreResult<super::AssetDownload> {
        self.begin_asset_operation(id, true)
    }

    pub(crate) fn begin_asset_import(&self, id: String) -> CoreResult<AssetDownload> {
        self.begin_asset_operation(id, false)
    }

    pub(super) fn begin_asset_operation(
        &self,
        id: String,
        cancellable: bool,
    ) -> CoreResult<AssetDownload> {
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
                managed_root: None,
                http_proxy: network.http_proxy,
                github_proxy_prefix: network.github_proxy_prefix,
                use_builtin_github_mirrors: network.use_builtin_github_mirrors,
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
        let _wake_resources = if matches!(
            asset.kind,
            AssetKind::KwsModel | AssetKind::SherpaOnnxRuntime | AssetKind::ReazonSpeechModel
        ) {
            Some(self.suspend_wake_resources()?)
        } else {
            None
        };
        let managed_file = |path: &Path| checked_managed_removal(&self.user_data, path);
        match asset.kind {
            AssetKind::CudaPack => {
                self.invalidate_tts_cache();
                self.aivis.release_cuda_pack(&cfg.tts, || {
                    super::cuda_pack::remove(&self.user_data, &root)
                })?;
            }
            AssetKind::ReazonPunctModel => {
                for path in [root.join(name), root.join(format!("{name}.download"))] {
                    if managed_file(&path)? {
                        remove_resource_path(&path)?;
                    }
                }
            }
            AssetKind::KwsModel => {
                let path = root.join(if asset.id == assets::KWS_JA {
                    assets::KWS_JA
                } else {
                    assets::KWS_ZH_DIR
                });
                if managed_file(&path)? {
                    remove_resource_path(&path)?;
                }
            }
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
            AssetKind::SudachiDict => {
                let archive = root.join(name);
                let directory = root.join(SUDACHI_DIR);
                let mut exists = false;
                if managed_file(&archive)? {
                    exists = true;
                }
                if managed_file(&directory)? {
                    exists = true;
                }
                if !exists {
                    return Err(CoreError::NotFound(
                        "Nihonco 托管目录内没有 SudachiDict".into(),
                    ));
                }
                if cfg.pet_ui.jp_dictionary_engine == JpDictionaryEngine::SudachiCore {
                    let previous = self.core.replace_tokenizer(Arc::new(MockTokenizer))?;
                    let deadline = Instant::now() + Duration::from_secs(2);
                    while Arc::strong_count(&previous) > 1 {
                        if Instant::now() >= deadline {
                            self.core.set_tokenizer(previous)?;
                            return Err(CoreError::Asset(
                                "Sudachi 词典仍在使用中，请稍后重试删除".into(),
                            ));
                        }
                        std::thread::sleep(Duration::from_millis(20));
                    }
                    drop(previous);
                    self.tokenizer_ready.store(false, Ordering::Relaxed);
                }
                if managed_file(&directory)? {
                    remove_resource_path(&directory)?;
                }
                if managed_file(&archive)? {
                    remove_resource_path(&archive)?;
                }
                if cfg.pet_ui.jp_dictionary_engine == JpDictionaryEngine::SudachiCore {
                    if let Ok(tokenizer) = open_selected_tokenizer(
                        &root,
                        &self.runtime_root,
                        cfg.pet_ui.jp_dictionary_engine,
                    ) {
                        self.core.set_tokenizer(tokenizer)?;
                        self.tokenizer_ready.store(true, Ordering::Relaxed);
                    }
                }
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
                let removing_whisper = asset.kind == AssetKind::WhisperModel;
                if removing_whisper
                    && (cfg.asr.provider_mode != AsrProviderMode::LocalWhisper
                        || !assets::whisper_model_filename(&cfg.asr.model_id)
                            .is_ok_and(|selected| selected.eq_ignore_ascii_case(name)))
                {
                    remove_resource_path(&paths[0])?;
                    return Ok(cfg);
                }

                self.core.set_asr_engine(Arc::new(MockAsrEngine))?;
                let removal = paths.iter().try_for_each(|path| remove_resource_path(path));
                let reload =
                    self.reload_asr_after_removal(&mut cfg, removing_whisper && removal.is_ok());
                removal?;
                reload?;
            }
            _ => return Err(CoreError::InvalidInput("此资源无法从资源中心删除".into())),
        }
        if matches!(
            asset.kind,
            AssetKind::SherpaOnnxRuntime | AssetKind::KwsModel
        ) {
            self.reconcile_wake_standby()?;
        }
        Ok(cfg)
    }

    fn reload_asr_after_removal(
        &self,
        cfg: &mut AppConfig,
        removed_selected_whisper: bool,
    ) -> CoreResult<()> {
        let mut next = cfg.asr.clone();
        if removed_selected_whisper {
            let filename = assets::whisper_model_filename(&next.model_id)?;
            let small = assets::WHISPER_SMALL_MODEL_ID;
            let large = assets::WHISPER_LARGE_TURBO_MODEL_ID;
            for (removed, other) in [(small, large), (large, small)] {
                if filename.eq_ignore_ascii_case(&assets::whisper_model_filename(removed)?)
                    && self
                        .user_data
                        .join("models")
                        .join(assets::whisper_model_filename(other)?)
                        .is_file()
                {
                    next.model_id = other.into();
                    break;
                }
            }
        }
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
        let opened = open_asr(
            self.app.as_ref(),
            &self.runtime_root,
            &self.user_data,
            &next,
            &cfg.llm,
        );
        let config_changed = next.model_id != cfg.asr.model_id
            || (opened.is_ok() && next.reazon_variant != cfg.asr.reazon_variant);
        let engine: Arc<dyn AsrEngine> = match opened {
            Ok(engine) => engine,
            Err(error) => {
                warn_mock("ASR", &error);
                Arc::new(UnavailableAsr::new(next.provider_mode, error))
            }
        };
        if config_changed {
            cfg.asr = next;
            config::save(&self.config_path, cfg)?;
            self.core
                .update_config_with_asr(cfg.clone(), Some(engine))?;
            Ok(())
        } else {
            self.core.set_asr_engine(engine)
        }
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

    pub fn reload_asset_engine(&self, kind: AssetKind) -> CoreResult<bool> {
        if matches!(kind, AssetKind::SherpaOnnxRuntime | AssetKind::KwsModel) {
            self.reconcile_wake_standby()?;
        }
        let _write = self.config_write.lock().map_err(config_lock_error)?;
        let mut cfg = self.core.get_config()?;
        match kind {
            AssetKind::LinderaDict | AssetKind::SudachiDict => {
                let tokenizer = open_selected_tokenizer(
                    &self.asset_destination(AssetKind::SudachiDict),
                    &self.runtime_root,
                    cfg.pet_ui.jp_dictionary_engine,
                );
                match tokenizer {
                    Ok(tokenizer) => {
                        self.core.set_tokenizer(tokenizer)?;
                        self.tokenizer_ready.store(true, Ordering::Relaxed);
                        Ok(())
                    }
                    Err(error) => {
                        let _ = self.core.set_tokenizer(Arc::new(MockTokenizer));
                        self.tokenizer_ready.store(false, Ordering::Relaxed);
                        Err(error)
                    }
                }
            }
            AssetKind::ReazonSpeechModel
            | AssetKind::SherpaOnnxRuntime
            | AssetKind::SileroVadModel
                if cfg.asr.provider_mode == AsrProviderMode::ReazonSpeechLocal =>
            {
                match open_asr(
                    self.app.as_ref(),
                    &self.runtime_root,
                    &self.user_data,
                    &cfg.asr,
                    &cfg.llm,
                ) {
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
                match open_whisper(
                    self.app.as_ref(),
                    &self.runtime_root,
                    &self.user_data,
                    &cfg.asr.model_id,
                    cfg.asr.backend_preference,
                ) {
                    Ok(engine) => self.core.set_asr_engine(engine),
                    Err(error @ CoreError::NotFound(_)) => {
                        self.core.set_asr_engine(Arc::new(UnavailableAsr::new(
                            cfg.asr.provider_mode,
                            error,
                        )))?;
                        return Ok(false);
                    }
                    Err(error) => Err(error),
                }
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
            _ => return Ok(false),
        }?;
        Ok(true)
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

fn asset_lock_error(error: impl std::fmt::Display) -> CoreError {
    CoreError::Asset(format!("locking asset downloads: {error}"))
}

pub(super) const OPEN_JTALK_DIR: &str = "open_jtalk_dic_utf_8-1.11";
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

pub(super) fn open_jtalk_installed(path: &Path) -> bool {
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
const SUDACHI_DIR: &str = "sudachidict-core-20261015";
const SUDACHI_MEMBER: &str = "sudachi-dictionary-20261015/system_core.dic";
const SUDACHI_SYSTEM_DIC_BYTES: u64 = 202_236_003;

pub(super) fn managed_sudachi_dir(root: &Path) -> Option<PathBuf> {
    let path = root.join(SUDACHI_DIR);
    fs::symlink_metadata(path.join("system_core.dic"))
        .is_ok_and(|meta| meta.is_file() && meta.len() == SUDACHI_SYSTEM_DIC_BYTES)
        .then_some(path)
}

pub(super) fn open_selected_tokenizer(
    managed: &Path,
    runtime: &Path,
    selected: JpDictionaryEngine,
) -> CoreResult<Arc<dyn Tokenizer>> {
    if selected == JpDictionaryEngine::SudachiCore {
        if let Some(directory) = managed_sudachi_dir(managed) {
            match SudachiTokenizer::from_dir(directory, SudachiSplitMode::default()) {
                Ok(tokenizer) => return Ok(Arc::new(tokenizer)),
                Err(error) => warn_mock("Sudachi tokenizer", &error),
            }
        } else {
            tracing::warn!(
                "Sudachi Core was selected but is not installed; falling back to IPADIC"
            );
        }
    }
    open_lindera(managed, runtime).map(|tokenizer| Arc::new(tokenizer) as Arc<dyn Tokenizer>)
}

pub(super) fn managed_ipadic_dir(root: &Path) -> Option<PathBuf> {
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

pub(super) fn open_lindera(managed: &Path, runtime: &Path) -> CoreResult<LinderaTokenizer> {
    if let Some(dir) = managed_ipadic_dir(managed) {
        match LinderaTokenizer::from_dir(dir) {
            Ok(tokenizer) => return Ok(tokenizer),
            Err(error) => warn_mock("managed tokenizer", &error),
        }
    }
    LinderaTokenizer::from_dir(runtime.join("lindera-ipadic"))
}

pub(super) fn install_ipadic_archive(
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

pub(super) fn install_sudachi_archive(
    archive: &Path,
    root: &Path,
    cancelled: &AtomicBool,
) -> CoreResult<SudachiTokenizer> {
    check_ipadic_cancelled(cancelled)?;
    fs::create_dir_all(root)?;
    let target = root.join(SUDACHI_DIR);
    if managed_sudachi_dir(root).is_some() {
        return SudachiTokenizer::from_dir(target, SudachiSplitMode::default());
    }
    let staging = tempfile::Builder::new()
        .prefix(".sudachi-core-")
        .tempdir_in(root)?;
    let mut zip = zip::ZipArchive::new(fs::File::open(archive)?).map_err(ipadic_zip_error)?;
    let mut found = false;
    for index in 0..zip.len() {
        check_ipadic_cancelled(cancelled)?;
        let mut entry = zip.by_index(index).map_err(ipadic_zip_error)?;
        if entry.name() != SUDACHI_MEMBER {
            continue;
        }
        if !entry.is_file()
            || entry.is_symlink()
            || entry.size() != SUDACHI_SYSTEM_DIC_BYTES
            || found
        {
            return Err(CoreError::Asset("Sudachi archive entry is invalid".into()));
        }
        found = true;
        let output = staging.path().join("system_core.dic");
        let mut file = fs::File::options()
            .create_new(true)
            .write(true)
            .open(&output)?;
        let copied = io::copy(&mut entry, &mut file)?;
        file.sync_all()?;
        if copied != SUDACHI_SYSTEM_DIC_BYTES {
            return Err(CoreError::Asset(
                "Sudachi system dictionary size mismatch".into(),
            ));
        }
    }
    if !found {
        return Err(CoreError::Asset(
            "Sudachi archive is missing system_core.dic".into(),
        ));
    }
    let tokenizer = SudachiTokenizer::from_dir(staging.path(), SudachiSplitMode::default())?;
    tokenizer.tokenize("日本語を勉強します。")?;
    check_ipadic_cancelled(cancelled)?;
    if fs::symlink_metadata(&target).is_ok() {
        remove_resource_path(&target)?;
    }
    let staged = staging.keep();
    fs::rename(staged, &target)?;
    SudachiTokenizer::from_dir(target, SudachiSplitMode::default())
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

pub(super) fn scan_asset(
    dir: PathBuf,
    definition: &AssetDefinition,
) -> CoreResult<AssetManifestItem> {
    assets::scan_definitions(dir, std::slice::from_ref(definition))?
        .pop()
        .ok_or_else(|| CoreError::Asset("asset definition missing from scan".into()))
}

pub(super) fn user_vvm_dir(user_data: &Path) -> PathBuf {
    user_data.join("models").join("vvms")
}
