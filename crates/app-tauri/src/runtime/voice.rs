use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use nihonco_audio::asr_cloud::{CloudAiAsrConfig, CloudAiAsrEngine};
use nihonco_audio::asr_reazon::ReazonSpeechEngine;
use nihonco_audio::asr_whisper::{WhisperConfig, WhisperDynamicEngine};
use nihonco_audio::tts_cloud::{CloudAiTtsConfig, CloudAiTtsEngine};
use nihonco_audio::tts_http::{ExternalHttpTtsConfig, ExternalHttpTtsEngine};
use nihonco_audio::tts_voicevox::{VoicevoxConfig, VoicevoxCoreEngine};
use nihonco_core::assets;
use nihonco_core::dto::{
    AppConfig, AsrBackendInfo, AsrBackendPreference, AsrConfig, AsrOptions, AsrProviderMode,
    AsrResult, AssetKind, AssetStatus, LlmConfig, OnboardingProfile, ReazonModelVariant,
    SpeakerInfo, TtsConfig, TtsProviderMode, TtsRequest, TtsResolveRequest, TtsSynthesisResponse,
};
use nihonco_core::service::{MockAsrEngine, MockTtsEngine};
use nihonco_core::traits::{AsrEngine, TtsEngine};
use nihonco_core::{CoreError, CoreResult};
use tauri::{AppHandle, Emitter};

use super::assets::{open_jtalk_installed, scan_asset, user_vvm_dir, OPEN_JTALK_DIR};
use super::{config_lock_error, AppState};
use crate::aivis_runtime;

pub const MIC_WARMUP_READY: &str = "mic-warmup-ready";
pub const ASR_ENGINE_UPDATED: &str = "asr-engine-updated";
use super::preview::{Preview, VoiceEpoch};

impl AppState {
    pub fn is_mic_warming_up(&self) -> bool {
        self.mic_warming_up.load(Ordering::Acquire)
    }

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
                let _ = app.emit_to("pet", super::MIC_WARMUP_READY, ());
            });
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

    pub(crate) fn synthesize_wake_reply(&self, text: String) -> CoreResult<TtsSynthesisResponse> {
        let (req, epoch) = {
            let _guard = self.config_write.lock().map_err(config_lock_error)?;
            let req = self.core.resolve_tts_request(&TtsResolveRequest {
                text,
                mode: None,
                scene_id: None,
                expression: None,
                instruction_override: None,
                expected_ruby: None,
                use_cache: true,
            })?;
            (req, self.voice_epoch())
        };
        self.synthesize_shared(&req, None, epoch)
    }

    /// Synthesizes TTS audio, transparently serving fixed phrases (such as the 13 touch reactions)
    /// from an in-memory + on-disk cache keyed by TTS engine configuration signature + text + parameters.
    pub(super) fn synthesize_shared(
        &self, req: &TtsRequest, preview: Option<&Preview>, admitted: VoiceEpoch,
    ) -> CoreResult<TtsSynthesisResponse> {
        // Config and engine are published together under config_write.
        let config_guard = self.config_write.lock().map_err(config_lock_error)?;
        let cfg = self.core.get_config()?;
        self.check_tts_ready(&cfg.tts)?;
        let epoch = self.voice_epoch();
        if epoch != admitted {
            return Err(CoreError::Tts("朗读请求已失效".into()));
        }
        if let Some(preview) = preview {
            preview.check(epoch)?;
        }
        let engine = self.core.tts_engine()?;
        let engine_id = engine.engine_id();
        let persist = req.use_cache || frequent_reply(req.text.trim());
        if !persist && preview.is_none() {
            drop(config_guard);
            return self.core.synthesize_on(engine.as_ref(), req);
        }
        let cache_key = voice_key(&cfg, engine_id, req, epoch);
        if let Some(preview) = preview {
            preview.publish_key(cache_key.clone());
        }
        if !persist {
            drop(config_guard);
            let result = self.core.synthesize_on(engine.as_ref(), req)?;
            if let Some(preview) = preview {
                preview.check(self.voice_epoch())?;
            }
            return Ok(result);
        }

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
        let synthesized = self.core.synthesize_on(engine.as_ref(), req)?;
        let _config_guard = self.config_write.lock().map_err(config_lock_error)?;
        if let Some(preview) = preview {
            preview.check(self.voice_epoch())?;
        }
        if epoch.voice != self.voice_epoch().voice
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

    pub(super) fn invalidate_tts_cache(&self) {
        self.tts_generation.fetch_add(1, Ordering::Release);
        self.previews.clear();
        if let Ok(mut cache) = self.tts_cache.lock() {
            cache.clear();
        }
    }

    pub(super) fn prepare_tts_update(
        &self,
        previous: &AppConfig,
        next: &mut TtsConfig,
        llm: &LlmConfig,
        onboarding_profile: Option<OnboardingProfile>,
        switching_character: bool,
    ) -> CoreResult<Option<Arc<dyn TtsEngine>>> {
        let current = &previous.tts;
        let switching_mode = current.mode != next.mode;
        let cloud_connection_changed = switching_mode
            || current.cloud_base_url != next.cloud_base_url
            || current.cloud_api_key != next.cloud_api_key
            || current.cloud_model != next.cloud_model
            || current.cloud_voice != next.cloud_voice
            || previous.llm.provider_connection(next.cloud_base_url.as_deref(), next.cloud_api_key.as_deref())
                != llm.provider_connection(next.cloud_base_url.as_deref(), next.cloud_api_key.as_deref());
        let cloud_pace_changed = current.cloud_steady_pace_enabled != next.cloud_steady_pace_enabled
            || (next.cloud_steady_pace_enabled
                && (quantized_pace_target(current) != quantized_pace_target(next)
                    || current.cloud_max_speed_scale != next.cloud_max_speed_scale));
        let engine: Arc<dyn TtsEngine> = match next.mode {
            TtsProviderMode::ExternalHttp
                if switching_mode || current.external_url != next.external_url =>
            {
                Arc::new(open_external_tts(
                    next.external_url.as_deref().unwrap_or_default(),
                )?)
            }
            TtsProviderMode::CloudAi if cloud_connection_changed || cloud_pace_changed => {
                let previous_key = previous.llm.provider_connection(
                    current.cloud_base_url.as_deref(), current.cloud_api_key.as_deref(),
                ).1;
                let independent_key_cleared = current.cloud_api_key.is_some() && next.cloud_api_key.is_none();
                let previously_unavailable = !switching_mode && previous_key.is_empty();
                if switching_character || previously_unavailable || (!switching_mode && independent_key_cleared)
                    || onboarding_profile == Some(OnboardingProfile::Cloud)
                {
                    open_cloud_tts_route(next, llm)?
                } else {
                    Arc::new(open_cloud_tts(next, llm)?)
                }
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
            (TtsProviderMode::CloudAi, _) => if cloud_connection_changed { 0 } else { next.speaker_id },
            (TtsProviderMode::ExternalHttp, _)
                if aivis_runtime::auto_start(next)
                    || (onboarding_profile == Some(OnboardingProfile::Heavy)
                        && next.external_url.as_deref().and_then(aivis_runtime::local_endpoint_port)
                            == Some(next.aivis.port)) =>
            {
                // Aivis may still be starting, or onboarding may be preparing its installation.
                next.speaker_id
            }
            _ => available_speaker(&engine.list_speakers()?, next.speaker_id)?,
        };
        Ok(Some(engine))
    }

    pub(super) fn prepare_asr_update(
        &self,
        previous: &AppConfig,
        next: &AsrConfig,
        llm: &LlmConfig,
        onboarding_profile: Option<OnboardingProfile>,
    ) -> CoreResult<Option<Arc<dyn AsrEngine>>> {
        let current = &previous.asr;
        let switching_mode = current.provider_mode != next.provider_mode;
        let engine: Arc<dyn AsrEngine> = match next.provider_mode {
            AsrProviderMode::CloudAi
                if switching_mode
                    || current.cloud_model != next.cloud_model
                    || current.cloud_connection(&previous.llm) != next.cloud_connection(llm) =>
            {
                let independent_key_cleared = !next.reuses_llm()
                    && current.cloud_api_key.is_some() && next.cloud_api_key.is_none();
                let previously_unavailable = current.cloud_connection(&previous.llm).1.is_empty();
                if (!switching_mode && (independent_key_cleared || previously_unavailable))
                    || onboarding_profile == Some(OnboardingProfile::Cloud)
                {
                    open_cloud_asr_route(next, llm)?
                } else {
                    Arc::new(open_cloud_asr(next, llm)?)
                }
            }
            AsrProviderMode::LocalWhisper
                if switching_mode
                    || current.backend_preference != next.backend_preference
                    || current.model_id != next.model_id =>
            {
                match open_asr(
                    self.app.as_ref(),
                    &self.runtime_root,
                    &self.user_data,
                    next,
                    llm,
                ) {
                    Ok(engine) => engine,
                    Err(error @ CoreError::NotFound(_)) => {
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
                match open_asr(
                    self.app.as_ref(),
                    &self.runtime_root,
                    &self.user_data,
                    next,
                    llm,
                ) {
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

pub(super) fn open_whisper(
    app: Option<&AppHandle>,
    root: &Path,
    data_dir: &Path,
    model_id: &str,
    preference: AsrBackendPreference,
) -> CoreResult<Arc<WhisperDynamicEngine>> {
    let filename = assets::whisper_model_filename(model_id)?;
    let model_path = data_dir.join("models").join(&filename);
    let model_path = if model_path.is_file() {
        model_path
    } else {
        whisper_dev_model_dir()
            .map(|dir| dir.join(&filename))
            .filter(|path| path.is_file())
            .ok_or_else(|| CoreError::NotFound(format!("请在资源中心安装 Whisper 模型 {filename}")))?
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
    let engine = Arc::new(engine);
    if matches!(active.kind, nihonco_core::dto::AsrBackendKind::Vulkan) {
        let worker = engine.clone();
        let app = app.cloned();
        std::thread::Builder::new()
            .name("whisper-vulkan-warmup".into())
            .spawn(move || match worker.warmup() {
                Ok(ms) => {
                    if let Some(app) = app {
                        let _ = app.emit_to("pet", "whisper-warmup-ready", ms);
                    }
                }
                Err(error) => tracing::warn!(%error,"Whisper warmup failed"),
            })
            .map_err(|e| CoreError::Asr(e.to_string()))?;
    }
    Ok(engine)
}

pub(super) fn whisper_dev_model_dir() -> Option<PathBuf> {
    #[cfg(all(debug_assertions, windows))]
    return Some(PathBuf::from(r"C:\nihonco\.whisper\models"));
    #[cfg(not(all(debug_assertions, windows)))]
    None
}

pub(super) fn warn_mock(engine: &str, error: &CoreError) {
    eprintln!("Warning: {engine} initialization failed; using Mock {engine}: {error}");
}

pub(super) struct UnavailableAsr {
    reason: String,
    mode: AsrProviderMode,
}

impl UnavailableAsr {
    pub(super) fn new(mode: AsrProviderMode, error: CoreError) -> Self {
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
        if self.mode != AsrProviderMode::LocalWhisper {
            return Err(CoreError::Asr(self.reason.clone()));
        }
        let mut result = MockAsrEngine.transcribe(pcm_16k, options)?;
        result.backend = self.active_backend();
        Ok(result)
    }
}

pub fn open_cloud_asr(asr: &AsrConfig, llm: &LlmConfig) -> CoreResult<CloudAiAsrEngine> {
    let (base_url, api_key) = asr.cloud_connection(llm);
    CloudAiAsrEngine::new(CloudAiAsrConfig::new(
        base_url,
        api_key,
        asr.cloud_model.clone(),
    ))
}

fn open_cloud_asr_route(asr: &AsrConfig, llm: &LlmConfig) -> CoreResult<Arc<dyn AsrEngine>> {
    if asr.cloud_connection(llm).1.is_empty() {
        return Ok(Arc::new(UnavailableAsr::new(asr.provider_mode,
            CoreError::Asr("云端 AI 语音识别 API Key 未配置".into()))));
    }
    Ok(Arc::new(open_cloud_asr(asr, llm)?))
}

pub(super) fn open_asr(
    app: Option<&AppHandle>,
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
            let engine = ReazonSpeechEngine::new(
                &model, &runtime, asr.reazon_variant, vad.as_deref(),
            )?.with_punctuation(&data_dir.join("models").join(assets::REAZON_PUNCT_ID), &runtime);
            Ok(Arc::new(engine))
        }
        AsrProviderMode::CloudAi => open_cloud_asr_route(asr, llm),
        AsrProviderMode::LocalWhisper => Ok(open_whisper(
            app,
            root,
            data_dir,
            &asr.model_id,
            asr.backend_preference,
        )?),
    }
}

fn reazon_dirs(data_dir: &Path, variant: ReazonModelVariant) -> (PathBuf, PathBuf) {
    let models = data_dir.join("models");
    (
        assets::reazon_model_dir(&models, variant),
        models.join(assets::SHERPA_RUNTIME_DIR),
    )
}

pub(super) fn reazon_assets_installed(data_dir: &Path, variant: ReazonModelVariant) -> bool {
    let (model, runtime) = reazon_dirs(data_dir, variant);
    assets::reazon_model_files(&model, variant).is_ok()
        && assets::asr_archive_is_installed(AssetKind::SherpaOnnxRuntime, &runtime)
}

pub fn open_external_tts(url: &str) -> CoreResult<ExternalHttpTtsEngine> {
    ExternalHttpTtsEngine::new(ExternalHttpTtsConfig::new(url))
}

pub fn open_cloud_tts(tts: &TtsConfig, llm: &LlmConfig) -> CoreResult<CloudAiTtsEngine> {
    let (base_url, api_key) = llm.provider_connection(
        tts.cloud_base_url.as_deref(), tts.cloud_api_key.as_deref(),
    );
    let mut cloud = CloudAiTtsConfig::new(base_url, api_key, tts.cloud_model.clone(), tts.cloud_voice.clone());
    if tts.cloud_steady_pace_enabled {
        cloud.steady_pace_target = Some(quantized_pace_target(tts) / 10.0);
        cloud.max_speed_scale = tts.cloud_max_speed_scale;
    }
    CloudAiTtsEngine::new(cloud)
}

struct UnavailableCloudTts;

impl TtsEngine for UnavailableCloudTts {
    fn engine_id(&self) -> &str {
        "cloud-tts-unavailable"
    }

    fn list_speakers(&self) -> CoreResult<Vec<SpeakerInfo>> {
        Ok(Vec::new())
    }

    fn synthesize(&self, _req: &TtsRequest) -> CoreResult<Vec<u8>> {
        Err(CoreError::Tts("云端 AI 语音 API Key 未配置".into()))
    }

    fn unload_idle(&self) -> CoreResult<()> {
        Ok(())
    }
}

fn open_cloud_tts_route(tts: &TtsConfig, llm: &LlmConfig) -> CoreResult<Arc<dyn TtsEngine>> {
    let (_, key) = llm.provider_connection(tts.cloud_base_url.as_deref(), tts.cloud_api_key.as_deref());
    if key.is_empty() {
        return Ok(Arc::new(UnavailableCloudTts));
    }
    Ok(Arc::new(open_cloud_tts(tts, llm)?))
}

fn quantized_pace_target(tts: &TtsConfig) -> f32 {
    (tts.cloud_steady_pace_target_mora_per_sec * 10.0).round()
}

pub(super) fn open_tts(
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
        TtsProviderMode::CloudAi => open_cloud_tts_route(tts, llm)?,
        TtsProviderMode::VoicevoxBuiltin => open_voicevox(root, user_data, idle_secs)?,
    };
    if tts.mode == TtsProviderMode::VoicevoxBuiltin {
        tts.speaker_id = available_speaker(&engine.list_speakers()?, tts.speaker_id)?;
    }
    Ok(engine)
}

pub(super) fn available_speaker(speakers: &[SpeakerInfo], preferred: u32) -> CoreResult<u32> {
    let mut styles = speakers.iter().flat_map(|speaker| &speaker.styles);
    styles
        .clone()
        .find(|style| style.id == preferred)
        .or_else(|| styles.next())
        .map(|style| style.id)
        .ok_or_else(|| CoreError::Tts("TTS 服务没有可用说话人风格".into()))
}

pub(super) fn select_vvm_dir(bundled: PathBuf, user: PathBuf) -> io::Result<PathBuf> {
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

pub(super) fn open_voicevox(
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

pub(super) struct IdleVoicevox {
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

fn frequent_reply(text: &str) -> bool {
    matches!(text, "うん。" | "そっか。" | "なるほど。" | "わかった。" | "いいよ。" | "そうなんだ。")
}

pub(super) fn voice_key(cfg: &AppConfig, engine: &str, req: &TtsRequest, epoch: VoiceEpoch) -> String {
    use sha2::{Digest, Sha256};
    let base = tts_cache_key(&cfg.tts, &cfg.llm.base_url, engine, req);
    if req.use_cache { return base; } // Preserve existing touch cache files.
    let mut hash = Sha256::new();
    hash.update(base);
    hash.update(epoch.voice.to_le_bytes());
    let ruby = req.expected_ruby.as_ref().filter(|spans|
        cfg.tts.mode != TtsProviderMode::ExternalHttp && spans.iter().any(|s| s.reading.is_some()));
    hash.update(serde_json::to_vec(&(&cfg.persona.name, &cfg.persona.reading_kana, ruby)).expect("serializable voice identity"));
    hex::encode(hash.finalize())
}

pub(super) fn tts_cache_key(
    cfg: &TtsConfig,
    llm_base_url: &str,
    engine_id: &str,
    req: &TtsRequest,
) -> String {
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
        feed(b"cloud-steady-pace-1");
        feed(&[u8::from(cfg.cloud_steady_pace_enabled)]);
        feed(&quantized_pace_target(cfg).to_bits().to_le_bytes());
        if let Some(cap) = cfg.cloud_max_speed_scale {
            feed(&cap.to_bits().to_le_bytes());
        } else {
            feed(&[]);
        }
        if cfg.cloud_steady_pace_enabled {
            feed(&serde_json::to_vec(&req.expected_ruby).expect("serializable ruby identity"));
        }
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
