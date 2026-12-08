mod assets;
mod backup;
pub(crate) mod conversation;
mod cuda_pack;
mod live2d;
mod preview;
mod voice;
pub(crate) mod wake;

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, Mutex, RwLock};

use nihonco_audio::mic::NativeMicRecorder;
use nihonco_core::config;
use nihonco_core::dto::{
    AppConfig, AppHealth, CharacterProfile, CloudVoiceMode, MicKeepAliveMode, OnboardingProfile, TtsProviderMode,
    TtsSynthesisResponse,
};
use nihonco_core::service::{MockTokenizer, MockTtsEngine};
use nihonco_core::storage::SqliteStudyStore;
use nihonco_core::traits::{AsrEngine, Tokenizer, TtsEngine};
use nihonco_core::{CoreError, CoreResult, CoreService};
use tauri::{App, Emitter, Manager};

use crate::aivis_runtime::AivisRuntime;
use crate::live2d::Live2dLibrary;
use crate::memory_scheduler::MemoryScheduler;

pub use assets::AssetDownload;
pub(crate) use assets::{checked_managed_removal, remove_resource_path};
use assets::{open_selected_tokenizer, AssetOperations};
use live2d::{load_avatar_frame_rates, DEFAULT_AVATAR_FRAME_RATES};
use voice::{open_asr, open_tts, warn_mock, UnavailableAsr};
pub use voice::{
    open_cloud_tts, open_external_tts, ASR_ENGINE_UPDATED, MIC_WARMUP_READY,
};

#[cfg(test)]
pub(crate) mod tests;
#[cfg(test)]
use assets::{install_ipadic_archive, managed_ipadic_dir, open_lindera};
#[cfg(test)]
use nihonco_core::dto::{TtsConfig, TtsRequest};
#[cfg(test)]
use voice::{open_cloud_asr, tts_cache_key};

pub struct AppState {
    app: Option<tauri::AppHandle>,
    pub(crate) avatar_capabilities: Mutex<nihonco_core::dto::AvatarCapabilitiesDto>,
    wake: Mutex<wake::WakeState>,
    wake_changed: std::sync::Condvar,
    wake_resources: RwLock<()>,
    pub(crate) conversation: Mutex<conversation::Conversation>,
    pub core: Arc<CoreService>,
    pub store: Arc<SqliteStudyStore>,
    pub mic: Arc<NativeMicRecorder>,
    pub(crate) recording: Arc<crate::commands::audio::MicSegment>,
    pub(crate) mic_warming_up: Arc<AtomicBool>,
    pub(crate) screen_peek: crate::screen_peek::ScreenPeekState,
    pub(crate) aivis: Arc<AivisRuntime>,
    pub(crate) memory_scheduler: Arc<MemoryScheduler>,
    database_writes: RwLock<()>,
    config_path: PathBuf,
    config_write: Mutex<()>,
    character_switch: Mutex<()>,
    runtime_root: PathBuf,
    user_data: PathBuf,
    pub(crate) live2d: Live2dLibrary,
    downloads: Arc<Mutex<AssetOperations>>,
    avatar_frame_rates_path: PathBuf,
    avatar_frame_rates: Mutex<[u32; 2]>,
    tts_idle_secs: Arc<AtomicU32>,
    previews: preview::Previews,
    tts_generation: std::sync::atomic::AtomicU64,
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
        let asr: Arc<dyn AsrEngine> =
            match open_asr(Some(app.handle()), &root, &user_data, &cfg.asr, &cfg.llm) {
                Ok(engine) => engine,
                Err(error) => {
                    warn_mock("ASR", &error);
                    Arc::new(UnavailableAsr::new(cfg.asr.provider_mode, error))
                }
            };
        let (tokenizer, tokenizer_ready): (Arc<dyn Tokenizer>, bool) = match open_selected_tokenizer(
            &user_data.join("assets"),
            &root,
            cfg.pet_ui.jp_dictionary_engine,
        ) {
            Ok(engine) => (engine, true),
            Err(error) => {
                warn_mock("tokenizer", &error);
                (Arc::new(MockTokenizer), false)
            }
        };

        let mic_warming_up = Arc::new(AtomicBool::new(cfg.mic.mode == MicKeepAliveMode::AlwaysOn));
        let mic = Arc::new(NativeMicRecorder::new(cfg.mic.clone()));
        let aivis_handle = app.handle().clone();
        let aivis = Arc::new(
            AivisRuntime::new(
                config_dir.join("aivis-release-proofs"),
                cfg.network.http_proxy.clone(),
                Some(Box::new(move |status| {
                    if status.is_starting() {
                        if let Some(state) = aivis_handle.try_state::<AppState>() {
                            state.invalidate_tts_cache();
                        }
                    }
                    let _ = aivis_handle.emit("aivis-status-changed", &status);
                })),
            )
            .with_cuda_assets(user_data.clone()),
        );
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
            app: Some(app.handle().clone()),
            avatar_capabilities: Default::default(),
            wake: Default::default(),
            wake_changed: Default::default(),
            wake_resources: Default::default(),
            conversation: Default::default(),
            mic,
            recording: Arc::default(),
            mic_warming_up,
            screen_peek: Default::default(),
            aivis,
            core: Arc::new(core),
            store,
            memory_scheduler: Arc::default(),
            database_writes: RwLock::new(()),
            config_path,
            config_write: Mutex::new(()),
            character_switch: Mutex::new(()),
            runtime_root: root,
            live2d: Live2dLibrary::new(user_data.join("live2d")),
            user_data,
            downloads: Arc::default(),
            avatar_frame_rates_path,
            avatar_frame_rates: Mutex::new(avatar_frame_rates),
            tts_idle_secs,
            tts_generation: Default::default(),
            previews: Default::default(),
            tts_cache: Mutex::new(HashMap::new()),
            voice_sample_cache: Mutex::new(()),
            tokenizer_ready: AtomicBool::new(tokenizer_ready),
        })
    }

    pub(crate) fn with_active_character<T>(
        &self,
        expected_character_id: &str,
        work: impl FnOnce() -> CoreResult<T>,
    ) -> CoreResult<T> {
        let _write = self.config_write.lock().map_err(config_lock_error)?;
        if self.core.get_config()?.active_character_id != expected_character_id {
            return Err(CoreError::InvalidInput("当前角色已切换，请重新操作。".into()));
        }
        work()
    }

    pub fn list_characters(&self) -> CoreResult<Vec<CharacterProfile>> {
        Ok(self.core.get_config()?.characters)
    }

    pub fn upsert_character(&self, profile: CharacterProfile) -> CoreResult<CharacterProfile> {
        let saved = self.write_config(|cfg| {
            let valid_id = !profile.id.is_empty()
                && profile.id.len() <= 64
                && profile
                    .id
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-'));
            if !valid_id {
                return Err(CoreError::InvalidInput("无效的角色 ID".into()));
            }
            if let Some(existing) = cfg.characters.iter_mut().find(|item| item.id == profile.id) {
                *existing = profile.clone();
            } else {
                cfg.characters.push(profile.clone());
            }
            if cfg.active_character_id == profile.id {
                apply_character_profile(cfg, &profile);
            }
            Ok(())
        })?;
        self.reconcile_wake_standby()?;
        Ok(saved
            .characters
            .into_iter()
            .find(|item| item.id == profile.id)
            .expect("upserted character"))
    }

    pub fn duplicate_character(&self, id: &str) -> CoreResult<CharacterProfile> {
        let mut profile = self
            .core
            .get_config()?
            .characters
            .into_iter()
            .find(|item| item.id == id)
            .ok_or_else(|| CoreError::InvalidInput("角色不存在".into()))?;
        let stamp = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_millis();
        profile.id = format!("character-{stamp}");
        profile.persona.name = duplicate_character_name(&profile.persona.name);
        if profile.persona.reading_kana.trim().is_empty() {
            profile.persona.reading_kana = "にほんこ".to_owned();
        }
        self.upsert_character(profile)
    }

    pub fn delete_character(&self, id: &str) -> CoreResult<()> {
        self.with_database_write(|| self.write_config(|cfg| {
            if cfg.characters.len() <= 1 {
                return Err(CoreError::InvalidInput("至少保留一个角色".into()));
            }
            if cfg.active_character_id == id {
                return Err(CoreError::InvalidInput("请先切换到其他角色".into()));
            }
            if !cfg.characters.iter().any(|item| item.id == id) {
                return Err(CoreError::InvalidInput("角色不存在".into()));
            }
            self.core.delete_character_data(id)?;
            cfg.characters.retain(|item| item.id != id);
            Ok(())
        }).map(drop))
    }

    pub fn switch_character(&self, id: &str) -> CoreResult<AppConfig> {
        let _switch = self.character_switch.lock().map_err(config_lock_error)?;
        self.write_config(|cfg| {
            if cfg.active_character_id == id {
                return Ok(());
            }
            let index = cfg
                .characters
                .iter()
                .position(|item| item.id == id)
                .ok_or_else(|| CoreError::InvalidInput("角色不存在".into()))?;
            let active_id = cfg.active_character_id.clone();
            let old_snapshot = cfg.clone();
            let mut update_global_theme = false;
            if let Some(old) = cfg.characters.iter_mut().find(|item| item.id == active_id) {
                update_global_theme = old.bubble_theme.is_none();
                sync_character_from_config(old, &old_snapshot);
            }
            if update_global_theme {
                cfg.global_bubble_theme = Some((&old_snapshot.pet_ui.bubble).into());
            }
            let target = cfg.characters[index].clone();
            apply_character_profile(cfg, &target);
            cfg.active_character_id = id.to_owned();
            Ok(())
        })
    }

    pub fn health(&self) -> CoreResult<AppHealth> {
        let mut health = self.core.health()?;
        health.tokenizer_ready = self.tokenizer_ready.load(Ordering::Relaxed);
        Ok(health)
    }

    pub fn update_config(&self, next: AppConfig, scope: Option<&str>) -> CoreResult<AppConfig> {
        let applying_onboarding = scope == Some("onboardingVoice");
        let onboarding_profile = applying_onboarding
            .then_some(next.onboarding.selected_profile)
            .flatten();
        let config =
            self.write_config_with_voice_preparation(onboarding_profile, |current| match scope {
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
                Some("tts" | "voice" | "aivisVoice" | "onboardingVoice")
                    if current.active_character_id != next.active_character_id =>
                {
                    Err(CoreError::InvalidInput("当前角色已切换，请重新保存语音设置。".into()))
                }
                Some("tts") => {
                    current.tts = next.tts;
                    Ok(())
                }
                Some("ttsVoiceLabels") => {
                    current.tts.cloud_voice_labels = next.tts.cloud_voice_labels;
                    Ok(())
                }
                Some("aivisVoice") => {
                    current.tts.mode = next.tts.mode;
                    current.tts.external_url = next.tts.external_url;
                    current.tts.speaker_id = next.tts.speaker_id;
                    Ok(())
                }
                Some("aivisDirectory") => {
                    current.tts.aivis.engine_dir = next.tts.aivis.engine_dir;
                    Ok(())
                }
                Some("voice" | "onboardingVoice") => {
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
                    current.tts.cloud_voice_mode = next.tts.cloud_voice_mode;
                    current.tts.cloud_inactive_voice = next.tts.cloud_inactive_voice;
                    current.tts.cloud_clone_target_model = next.tts.cloud_clone_target_model;
                    current.tts.cloud_split_sentences = next.tts.cloud_split_sentences;
                    current.tts.cloud_steady_pace_enabled = next.tts.cloud_steady_pace_enabled;
                    current.tts.cloud_steady_pace_target_mora_per_sec =
                        next.tts.cloud_steady_pace_target_mora_per_sec;
                    current.tts.cloud_max_speed_scale = next.tts.cloud_max_speed_scale;
                    current.tts.cloud_clone_reference_japanese = next.tts.cloud_clone_reference_japanese;
                    current.asr.provider_mode = next.asr.provider_mode;
                    current.asr.reazon_variant = next.asr.reazon_variant;
                    current.asr.reazon_vad_enabled = next.asr.reazon_vad_enabled;
                    current.asr.reazon_pause_comma = next.asr.reazon_pause_comma;
                    current.asr.backend_preference = next.asr.backend_preference;
                    current.asr.model_id = next.asr.model_id;
                    current.asr.language = next.asr.language;
                    current.asr.cloud_base_url = next.asr.cloud_base_url;
                    current.asr.cloud_api_key = next.asr.cloud_api_key;
                    current.asr.cloud_model = next.asr.cloud_model;
                    current.asr.cloud_reuse_llm = next.asr.cloud_reuse_llm;
                    current.mic = next.mic;
                    if applying_onboarding {
                        // Persist the selection together with its voice settings for interrupted setup.
                        current.onboarding = next.onboarding;
                    }
                    Ok(())
                }
                Some("wakeWord") => {
                    current.wake_word = next.wake_word;
                    Ok(())
                }
                Some("voiceCommands") => {
                    current.voice_commands = next.voice_commands;
                    Ok(())
                }
                Some("voiceSession") => {
                    current.voice_session = next.voice_session;
                    Ok(())
                }
                Some("onboarding") => {
                    current.onboarding = next.onboarding;
                    Ok(())
                }
                Some("llm") => {
                    current.llm = next.llm;
                    Ok(())
                }
                Some("persona") => {
                    current.persona = next.persona;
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
                    sync_global_bubble_theme_if_inherited(current);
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

    pub(crate) fn write_config(
        &self,
        edit: impl FnOnce(&mut AppConfig) -> CoreResult<()>,
    ) -> CoreResult<AppConfig> {
        self.write_config_with_voice_preparation(None, edit)
    }

    pub(crate) fn patch_pet_ui(
        &self,
        patch: serde_json::Map<String, serde_json::Value>,
        auto_font_size_px: Option<u32>,
    ) -> CoreResult<AppConfig> {
        self.write_config(|current| {
            let mut ui = serde_json::to_value(&current.pet_ui)?;
            merge_pet_ui(&mut ui, serde_json::Value::Object(patch));
            current.pet_ui = serde_json::from_value(ui)?;
            if let Some(px) = auto_font_size_px.filter(|_| {
                current.pet_ui.bubble.font_size_mode == nihonco_core::dto::BubbleFontSizeMode::Auto
            }) {
                current.pet_ui.bubble.font_size_px = px;
            }
            sync_global_bubble_theme_if_inherited(current);
            Ok(())
        })
    }

    fn write_config_with_voice_preparation(
        &self,
        onboarding_profile: Option<OnboardingProfile>,
        edit: impl FnOnce(&mut AppConfig) -> CoreResult<()>,
    ) -> CoreResult<AppConfig> {
        // Keep concurrent IPC updates ordered across disk and the live config.
        let mut write_guard = Some(self.config_write.lock().map_err(config_lock_error)?);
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
        let tts_needs_external_probe = next.tts.mode == TtsProviderMode::ExternalHttp
            && (current.tts.mode != next.tts.mode
                || current.tts.external_url != next.tts.external_url);
        let tts = if tts_needs_external_probe {
            // `/speakers` can block for the configured HTTP timeout; never hold the global write lock.
            drop(write_guard.take());
            let prepared =
                self.prepare_tts_update(&current, &mut next.tts, &next.llm, onboarding_profile, false)?;
            let guard = self.config_write.lock().map_err(config_lock_error)?;
            let latest = self.core.get_config()?;
            if serde_json::to_vec(&latest)? != serde_json::to_vec(&current)? {
                return Err(CoreError::Config(
                    "配置在外部 TTS 声线探测期间已更新，请重试".into(),
                ));
            }
            write_guard = Some(guard);
            prepared
        } else {
            let switching_character = current.active_character_id != next.active_character_id;
            self.prepare_tts_update(&current, &mut next.tts, &next.llm, onboarding_profile, switching_character)?
        };
        let asr = self.prepare_asr_update(&current, &next.asr, &next.llm, onboarding_profile)?;
        let tts_changed = serde_json::to_vec(&current.tts)? != serde_json::to_vec(&next.tts)?;
        if tts_changed && current.active_character_id == next.active_character_id {
            let voice = CharacterProfile::from_config(&next).tts;
            if let Some(active) = next.characters.iter_mut().find(|item| item.id == next.active_character_id) {
                let external_override = active.tts.external_url.is_some();
                active.tts = voice;
                if external_override {
                    active.tts.external_url.clone_from(&next.tts.external_url);
                }
            }
        }
        let _write = write_guard.take().expect("config write guard retained");
        let invalidate_tts = tts.is_some()
            || current.persona != next.persona
            || tts_changed;
        let asr_changed = asr.is_some();
        let config = self.core.commit_config(next, asr, tts, |cfg| {
            config::save(&self.config_path, cfg)
        })?;
        if current.active_character_id != config.active_character_id
            || current.auto_extract_memory != config.auto_extract_memory
            || current.llm.base_url != config.llm.base_url
        {
            self.memory_scheduler.notify();
        }
        if invalidate_tts {
            self.invalidate_tts_cache();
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
        if (
            current.wake_word.barge_in_enabled,
            current.wake_word.barge_in_delta_db,
        ) != (
            config.wake_word.barge_in_enabled,
            config.wake_word.barge_in_delta_db,
        ) {
            self.configure_barge_in(
                config.wake_word.barge_in_enabled,
                config.wake_word.barge_in_delta_db,
            )?;
        }
        if asr_changed
            || current.active_character_id != config.active_character_id
            || current.wake_word != config.wake_word
            || current.persona.reading_kana != config.persona.reading_kana
            || current.mic.mode != config.mic.mode
            || current.mic.auto_downgrade_bluetooth != config.mic.auto_downgrade_bluetooth
        {
            self.reconcile_wake_standby()?;
        }
        if current.tts.mode != config.tts.mode
            || current.tts.speaker_id != config.tts.speaker_id
            || current.tts.vvm_file != config.tts.vvm_file
        {
            self.preload_builtin_voice(&config.tts);
        }
        Ok(config)
    }
}

fn merge_pet_ui(current: &mut serde_json::Value, patch: serde_json::Value) {
    match (current, patch) {
        (serde_json::Value::Object(current), serde_json::Value::Object(patch)) => {
            for (key, value) in patch {
                merge_pet_ui(current.entry(key).or_insert(serde_json::Value::Null), value);
            }
        }
        (current, value) => *current = value,
    }
}

fn duplicate_character_name(original: &str) -> String {
    const SUFFIX: &str = " 复制";
    let max_prefix = config::PERSONA_NAME_MAX_CHARS.saturating_sub(SUFFIX.chars().count());
    let prefix: String = original.trim().chars().take(max_prefix).collect();
    format!("{prefix}{SUFFIX}")
}

fn sync_global_bubble_theme_if_inherited(cfg: &mut AppConfig) {
    let active_inherits = cfg
        .characters
        .iter()
        .find(|item| item.id == cfg.active_character_id)
        .is_none_or(|item| item.bubble_theme.is_none());
    if active_inherits {
        cfg.global_bubble_theme = Some((&cfg.pet_ui.bubble).into());
    }
}

fn apply_character_profile(cfg: &mut AppConfig, profile: &CharacterProfile) {
    cfg.persona = profile.persona.clone();
    cfg.tts.mode = profile.tts.mode;
    cfg.tts.speaker_id = profile.tts.speaker_id;
    cfg.tts.vvm_file.clone_from(&profile.tts.vvm_file);
    if let Some(url) = profile
        .tts
        .external_url
        .as_deref()
        .map(str::trim)
        .filter(|url| !url.is_empty())
    {
        cfg.tts.external_url = Some(url.to_owned());
    }
    if profile.tts.mode == TtsProviderMode::CloudAi {
        let mode = profile.tts.cloud_voice_mode.unwrap_or_else(|| {
            CloudVoiceMode::infer(profile.tts.cloud_model.as_deref(), profile.tts.cloud_voice.as_deref())
        });
        cfg.tts.select_cloud_voice_mode(mode);
        cfg.tts.cloud_model.clone_from(&profile.tts.cloud_model);
        cfg.tts.cloud_voice.clone_from(&profile.tts.cloud_voice);
    }
    cfg.tts.speed_scale = profile.tts.speed_scale;
    cfg.tts.pitch_scale = profile.tts.pitch_scale;
    cfg.tts.intonation_scale = profile.tts.intonation_scale;
    cfg.tts.volume_scale = profile.tts.volume_scale;
    cfg.tts.cloud_pitch_scale = profile.tts.cloud_pitch_scale;
    cfg.tts.auto_emotion_style = profile.tts.auto_emotion_style;
    cfg.tts.voice_rules.clone_from(&profile.tts.voice_rules);
    cfg.avatar.mode = profile.avatar.mode;
    cfg.avatar
        .live2d_model_path
        .clone_from(&profile.avatar.live2d_model_path);
    cfg.avatar.scale = profile.avatar.scale;
    cfg.avatar.offset_y = profile.avatar.offset_y;
    let theme = profile
        .bubble_theme
        .clone()
        .or_else(|| cfg.global_bubble_theme.clone())
        .unwrap_or_default();
    let bubble = &mut cfg.pet_ui.bubble;
    bubble.theme_preset = theme.theme_preset;
    bubble.text_contrast = theme.text_contrast;
    bubble.custom_bg_color = theme.custom_bg_color;
    bubble.custom_jp_color = theme.custom_jp_color;
    bubble.custom_example_color = theme.custom_example_color;
    bubble.custom_zh_color = theme.custom_zh_color;
}

fn sync_character_from_config(profile: &mut CharacterProfile, cfg: &AppConfig) {
    profile.persona = cfg.persona.clone();
    profile.tts.mode = cfg.tts.mode;
    profile.tts.speaker_id = cfg.tts.speaker_id;
    profile.tts.vvm_file.clone_from(&cfg.tts.vvm_file);
    if cfg.tts.mode == TtsProviderMode::ExternalHttp || profile.tts.external_url.is_some() {
        profile.tts.external_url = cfg
            .tts
            .external_url
            .as_deref()
            .map(str::trim)
            .filter(|url| !url.is_empty())
            .map(str::to_owned);
    }
    if cfg.tts.mode == TtsProviderMode::CloudAi {
        profile.tts.cloud_voice_mode = Some(cfg.tts.effective_cloud_voice_mode());
        profile.tts.cloud_model.clone_from(&cfg.tts.cloud_model);
        profile.tts.cloud_voice.clone_from(&cfg.tts.cloud_voice);
    }
    profile.tts.speed_scale = cfg.tts.speed_scale;
    profile.tts.pitch_scale = cfg.tts.pitch_scale;
    profile.tts.intonation_scale = cfg.tts.intonation_scale;
    profile.tts.volume_scale = cfg.tts.volume_scale;
    profile.tts.cloud_pitch_scale = cfg.tts.cloud_pitch_scale;
    profile.tts.auto_emotion_style = cfg.tts.auto_emotion_style;
    profile.tts.voice_rules.clone_from(&cfg.tts.voice_rules);
    profile.avatar.mode = cfg.avatar.mode;
    profile
        .avatar
        .live2d_model_path
        .clone_from(&cfg.avatar.live2d_model_path);
    profile.avatar.scale = cfg.avatar.scale;
    profile.avatar.offset_y = cfg.avatar.offset_y;
    if profile.bubble_theme.is_some() {
        profile.bubble_theme = Some((&cfg.pet_ui.bubble).into());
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

#[cfg(test)]
mod external_probe_revision_tests {
    use super::*;
    use std::io::{BufRead, BufReader, Write};
    use std::net::TcpListener;
    use std::sync::{mpsc, Arc};
    use std::time::Duration;

    #[test]
    fn concurrent_config_write_during_speaker_probe_discards_stale_probe() {
        let dir = tempfile::tempdir().unwrap();
        let state = Arc::new(super::tests::app_state(dir.path()));
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}/", listener.local_addr().unwrap());
        let (accepted_tx, accepted_rx) = mpsc::channel();
        let (release_tx, release_rx) = mpsc::channel();
        let server = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let mut reader = BufReader::new(stream.try_clone().unwrap());
            let mut request = String::new();
            loop {
                let mut line = String::new();
                reader.read_line(&mut line).unwrap();
                if line.trim().is_empty() {
                    break;
                }
                request.push_str(&line);
            }
            assert!(request.starts_with("GET /speakers HTTP/"));
            accepted_tx.send(()).unwrap();
            release_rx.recv_timeout(Duration::from_secs(5)).unwrap();
            let body = r#"[{"name":"Test","speaker_uuid":"speaker","styles":[{"id":888,"name":"Normal"}]}]"#;
            write!(
                stream,
                "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            )
            .unwrap();
        });
        let probing = state.clone();
        let probe = std::thread::spawn(move || {
            let mut config = probing.core.get_config().unwrap();
            config.tts.mode = TtsProviderMode::ExternalHttp;
            config.tts.external_url = Some(url);
            probing.write_config(|current| {
                current.tts = config.tts;
                Ok(())
            })
        });
        accepted_rx.recv_timeout(Duration::from_secs(5)).unwrap();
        let mut latest = state.core.get_config().unwrap();
        latest.auto_extract_memory = !latest.auto_extract_memory;
        let memory_setting = latest.auto_extract_memory;
        state
            .write_config(|current| {
                current.auto_extract_memory = memory_setting;
                Ok(())
            })
            .unwrap();
        release_tx.send(()).unwrap();
        server.join().unwrap();
        assert!(probe.join().unwrap().is_err());
        let saved = state.core.get_config().unwrap();
        assert_eq!(saved.auto_extract_memory, memory_setting);
        assert_eq!(saved.tts.mode, TtsProviderMode::VoicevoxBuiltin);
    }
}

#[cfg(test)]
#[test]
fn cloud_cache_isolates_pace_and_uses_quantized_target() {
    let mut cfg = TtsConfig::default();
    let mut req: TtsRequest = serde_json::from_value(serde_json::json!({"text":"日本語", "speakerId":0})).unwrap();
    let key = |cfg: &TtsConfig, req: &TtsRequest| tts_cache_key(cfg, "http://127.0.0.1/v1", "fixture", req);
    let local = key(&cfg, &req);
    cfg.cloud_steady_pace_enabled = true;
    assert_eq!(key(&cfg, &req), local);
    cfg.mode = TtsProviderMode::CloudAi;
    let enabled = key(&cfg, &req);
    cfg.cloud_steady_pace_enabled = false;
    assert_ne!(key(&cfg, &req), enabled);
    cfg.cloud_steady_pace_enabled = true;
    cfg.cloud_steady_pace_target_mora_per_sec = 6.82;
    assert_eq!(key(&cfg, &req), enabled);
    cfg.cloud_steady_pace_target_mora_per_sec = 7.0;
    assert_ne!(key(&cfg, &req), enabled);
    cfg.cloud_steady_pace_target_mora_per_sec = 6.8;
    cfg.cloud_max_speed_scale = Some(0.9);
    assert_ne!(key(&cfg, &req), enabled);
    cfg.cloud_max_speed_scale = None;
    req.expected_ruby = Some(vec![nihonco_core::dto::RubySpan {
        text: "日本語".into(), reading: Some("にほんご".into()),
    }]);
    assert_ne!(key(&cfg, &req), enabled);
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

#[cfg(test)]
#[test]
fn character_switch_preserves_global_theme_background_slots_and_truncates_duplicate_names() {
    use nihonco_core::dto::{BubbleThemePreset, CharacterBubbleThemeOverride};

    let mut cfg = AppConfig::default();
    cfg.pet_ui.bubble.theme_preset = BubbleThemePreset::NightInk;
    cfg.pet_ui.bubble.shared_background.image_id = Some("bg-123-abcdef123456.webp".into());
    cfg.pet_ui.bubble.frosted_glass_blur_px = 14;
    cfg.global_bubble_theme = Some((&cfg.pet_ui.bubble).into());

    let mut char_b = CharacterProfile {
        id: "char_b".into(),
        bubble_theme: Some(CharacterBubbleThemeOverride {
            theme_preset: BubbleThemePreset::MatchaPaper,
            ..Default::default()
        }),
        ..Default::default()
    };
    char_b.persona.name = "ひより".into();
    cfg.characters.push(char_b.clone());

    // Simulate switching default (None) -> char_b (MatchaPaper) -> default (None).
    let old_snapshot = cfg.clone();
    let old = cfg.characters.iter_mut().find(|c| c.id == "default").unwrap();
    let inherited = old.bubble_theme.is_none();
    sync_character_from_config(old, &old_snapshot);
    assert!(old.bubble_theme.is_none(), "inherited character must stay None");
    if inherited {
        cfg.global_bubble_theme = Some((&old_snapshot.pet_ui.bubble).into());
    }
    apply_character_profile(&mut cfg, &char_b);
    assert_eq!(cfg.pet_ui.bubble.theme_preset, BubbleThemePreset::MatchaPaper);
    assert_eq!(
        cfg.pet_ui.bubble.shared_background.image_id.as_deref(),
        Some("bg-123-abcdef123456.webp")
    );
    assert_eq!(cfg.pet_ui.bubble.frosted_glass_blur_px, 14);

    let default_char = cfg.characters[0].clone();
    apply_character_profile(&mut cfg, &default_char);
    assert_eq!(cfg.pet_ui.bubble.theme_preset, BubbleThemePreset::NightInk);
    assert_eq!(
        cfg.pet_ui.bubble.shared_background.image_id.as_deref(),
        Some("bg-123-abcdef123456.webp")
    );

    let long_name = "あ".repeat(config::PERSONA_NAME_MAX_CHARS);
    let duplicated = duplicate_character_name(&long_name);
    assert!(duplicated.chars().count() <= config::PERSONA_NAME_MAX_CHARS);
    assert!(duplicated.ends_with(" 复制"));
}
