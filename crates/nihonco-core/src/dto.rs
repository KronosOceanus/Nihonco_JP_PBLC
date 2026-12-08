use serde::{Deserialize, Serialize};

// ============================================================================
// App & Runtime Health
// ============================================================================

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[serde(rename_all = "camelCase")]
pub enum AppMode {
    #[default]
    Chat,
    Explain,
    Vocab,
    Pattern,
}

/// High-level companion interaction stance that couples pet menu emphasis and LLM prompt rules.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[serde(rename_all = "camelCase")]
pub enum CompanionMode {
    /// Balanced chat + study experience (default).
    #[default]
    Balanced,
    /// Pure companion chat: natural conversation without unsolicited grammar lecturing or cards.
    ChatOnly,
    /// Pure Japanese study: proactive coaching and correction feedback.
    StudyOnly,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[serde(rename_all = "camelCase")]
pub struct AppHealth {
    pub version: String,
    pub asr: AsrBackendInfo,
    pub tts_engine_id: String,
    pub tokenizer_ready: bool,
    pub db_ready: bool,
    pub llm_configured: bool,
}

// ============================================================================
// Configuration (config.json)
// ============================================================================

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[serde(rename_all = "camelCase")]
pub enum OnboardingStatus {
    #[default]
    Pending,
    Completed,
    Skipped,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[serde(rename_all = "camelCase")]
pub enum OnboardingProfile {
    Cloud,
    Lightweight,
    Heavy,
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[serde(default, rename_all = "camelCase")]
pub struct OnboardingConfig {
    pub status: OnboardingStatus,
    pub selected_profile: Option<OnboardingProfile>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[serde(rename_all = "camelCase")]
pub struct AppConfig {
    pub schema_version: u32,
    pub mode: AppMode,
    #[serde(default)]
    pub companion_mode: CompanionMode,
    /// Allow background extraction of long-term memory from new conversation turns.
    #[serde(default)]
    pub auto_extract_memory: bool,
    pub llm: LlmConfig,
    pub tts: TtsConfig,
    pub asr: AsrConfig,
    #[serde(default)]
    pub mic: MicConfig,
    #[serde(default)]
    pub voice_session: VoiceSessionConfig,
    #[serde(default)]
    pub wake_word: crate::wake::WakeWordConfig,
    #[serde(default)]
    pub voice_commands: crate::commands::VoiceCommandsConfig,
    pub avatar: AvatarConfig,
    pub window: WindowConfig,
    #[serde(default)]
    pub pet_ui: PetUiConfig,
    pub shortcuts: ShortcutConfig,
    pub network: NetworkConfig,
    #[serde(default)]
    pub screen_peek: ScreenPeekConfig,
    #[serde(default)]
    pub persona: PersonaConfig,
    #[serde(default)]
    pub onboarding: OnboardingConfig,
    #[serde(default = "default_active_character_id")]
    pub active_character_id: String,
    #[serde(default)]
    pub characters: Vec<CharacterProfile>,
    /// Global default bubble color palette restored when switching to a character without an override.
    #[serde(default)]
    pub global_bubble_theme: Option<CharacterBubbleThemeOverride>,
}

impl Default for AppConfig {
    fn default() -> Self {
        Self {
            schema_version: crate::config::CONFIG_SCHEMA_VERSION,
            mode: AppMode::Chat,
            companion_mode: CompanionMode::default(),
            auto_extract_memory: false,
            llm: LlmConfig::default(),
            tts: TtsConfig::default(),
            asr: AsrConfig::default(),
            mic: MicConfig::default(),
            voice_session: VoiceSessionConfig::default(),
            wake_word: Default::default(),
            voice_commands: Default::default(),
            avatar: AvatarConfig::default(),
            window: WindowConfig::default(),
            pet_ui: PetUiConfig::default(),
            shortcuts: ShortcutConfig::default(),
            network: NetworkConfig::default(),
            screen_peek: ScreenPeekConfig::default(),
            persona: PersonaConfig::default(),
            onboarding: OnboardingConfig::default(),
            active_character_id: DEFAULT_CHARACTER_ID.to_owned(),
            characters: vec![CharacterProfile::default()],
            global_bubble_theme: None,
        }
    }
}

fn default_active_character_id() -> String {
    DEFAULT_CHARACTER_ID.to_owned()
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[serde(default, rename_all = "camelCase")]
pub struct CharacterProfile {
    pub id: String,
    pub persona: PersonaConfig,
    pub greeting_ja: Option<String>,
    pub greeting_zh: Option<String>,
    pub user_nickname_override: Option<String>,
    pub use_global_user_profile: bool,
    pub tts: CharacterTtsBinding,
    pub avatar: CharacterAvatarBinding,
    pub bubble_theme: Option<CharacterBubbleThemeOverride>,
    pub wake: CharacterWakeBinding,
}

impl Default for CharacterProfile {
    fn default() -> Self {
        Self {
            id: DEFAULT_CHARACTER_ID.to_owned(),
            persona: PersonaConfig::default(),
            greeting_ja: None,
            greeting_zh: None,
            user_nickname_override: None,
            use_global_user_profile: true,
            tts: CharacterTtsBinding::default(),
            avatar: CharacterAvatarBinding::default(),
            bubble_theme: None,
            wake: CharacterWakeBinding::default(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[serde(default, rename_all = "camelCase")]
pub struct CharacterTtsBinding {
    pub mode: TtsProviderMode,
    pub speaker_id: u32,
    pub vvm_file: String,
    pub external_url: Option<String>,
    pub cloud_model: Option<String>,
    pub cloud_voice: Option<String>,
    #[serde(default)]
    pub cloud_voice_mode: Option<CloudVoiceMode>,
    pub speed_scale: f32,
    pub pitch_scale: f32,
    pub intonation_scale: f32,
    pub volume_scale: f32,
    pub cloud_pitch_scale: f32,
    pub auto_emotion_style: bool,
    pub voice_rules: Vec<VoiceRouteRule>,
}

impl Default for CharacterTtsBinding {
    fn default() -> Self {
        let tts = TtsConfig::default();
        Self {
            mode: tts.mode,
            speaker_id: tts.speaker_id,
            vvm_file: tts.vvm_file,
            external_url: None,
            cloud_model: tts.cloud_model,
            cloud_voice: tts.cloud_voice,
            cloud_voice_mode: Some(CloudVoiceMode::Preset),
            speed_scale: tts.speed_scale,
            pitch_scale: tts.pitch_scale,
            intonation_scale: tts.intonation_scale,
            volume_scale: tts.volume_scale,
            cloud_pitch_scale: tts.cloud_pitch_scale,
            auto_emotion_style: tts.auto_emotion_style,
            voice_rules: tts.voice_rules,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[serde(default, rename_all = "camelCase")]
pub struct CharacterAvatarBinding {
    pub mode: AvatarMode,
    pub live2d_model_path: Option<String>,
    pub scale: f32,
    pub offset_y: f32,
}

impl Default for CharacterAvatarBinding {
    fn default() -> Self {
        Self {
            mode: AvatarMode::default(),
            live2d_model_path: None,
            scale: 1.0,
            offset_y: 0.0,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[serde(default, rename_all = "camelCase")]
pub struct CharacterBubbleThemeOverride {
    pub theme_preset: BubbleThemePreset,
    pub text_contrast: BubbleTextContrast,
    pub custom_bg_color: Option<String>,
    pub custom_jp_color: Option<String>,
    pub custom_example_color: Option<String>,
    pub custom_zh_color: Option<String>,
}

impl Default for CharacterBubbleThemeOverride {
    fn default() -> Self {
        let bubble = BubbleConfig::default();
        Self {
            theme_preset: bubble.theme_preset,
            text_contrast: bubble.text_contrast,
            custom_bg_color: bubble.custom_bg_color,
            custom_jp_color: bubble.custom_jp_color,
            custom_example_color: bubble.custom_example_color,
            custom_zh_color: bubble.custom_zh_color,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[serde(default, rename_all = "camelCase")]
pub struct CharacterWakeBinding {
    pub wake_words: Vec<String>,
    pub wake_replies: Vec<String>,
}

impl CharacterProfile {
    pub fn from_config(cfg: &AppConfig) -> Self {
        Self {
            id: DEFAULT_CHARACTER_ID.to_owned(),
            persona: cfg.persona.clone(),
            tts: CharacterTtsBinding {
                mode: cfg.tts.mode,
                speaker_id: cfg.tts.speaker_id,
                vvm_file: cfg.tts.vvm_file.clone(),
                external_url: (cfg.tts.mode == TtsProviderMode::ExternalHttp)
                    .then(|| cfg.tts.external_url.clone())
                    .flatten(),
                cloud_model: cfg.tts.cloud_model.clone(),
                cloud_voice: cfg.tts.cloud_voice.clone(),
                cloud_voice_mode: Some(cfg.tts.effective_cloud_voice_mode()),
                speed_scale: cfg.tts.speed_scale,
                pitch_scale: cfg.tts.pitch_scale,
                intonation_scale: cfg.tts.intonation_scale,
                volume_scale: cfg.tts.volume_scale,
                cloud_pitch_scale: cfg.tts.cloud_pitch_scale,
                auto_emotion_style: cfg.tts.auto_emotion_style,
                voice_rules: cfg.tts.voice_rules.clone(),
            },
            avatar: CharacterAvatarBinding {
                mode: cfg.avatar.mode,
                live2d_model_path: cfg.avatar.live2d_model_path.clone(),
                scale: cfg.avatar.scale,
                offset_y: cfg.avatar.offset_y,
            },
            bubble_theme: None,
            ..Self::default()
        }
    }
}

impl From<&BubbleConfig> for CharacterBubbleThemeOverride {
    fn from(b: &BubbleConfig) -> Self {
        Self {
            theme_preset: b.theme_preset,
            text_contrast: b.text_contrast,
            custom_bg_color: b.custom_bg_color.clone(),
            custom_jp_color: b.custom_jp_color.clone(),
            custom_example_color: b.custom_example_color.clone(),
            custom_zh_color: b.custom_zh_color.clone(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[serde(default, rename_all = "camelCase")]
pub struct PersonaConfig {
    pub name: String,
    pub reading_kana: String,
    pub first_person_ja: String,
    pub style_prompt: String,
}

impl Default for PersonaConfig {
    fn default() -> Self {
        Self {
            name: "Nihonco".to_owned(),
            reading_kana: "にほんこ".to_owned(),
            first_person_ja: "私".to_owned(),
            style_prompt: String::new(),
        }
    }
}

/// Optional OpenAI-compatible reasoning effort level.
/// `Auto` omits `reasoning_effort` from request JSON for universal provider compatibility.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[serde(rename_all = "camelCase")]
pub enum ReasoningEffort {
    #[default]
    Auto,
    None,
    Low,
    Medium,
    High,
}

impl ReasoningEffort {
    pub fn as_api_value(self) -> Option<&'static str> {
        match self {
            Self::Auto => None,
            Self::None => Some("none"),
            Self::Low => Some("low"),
            Self::Medium => Some("medium"),
            Self::High => Some("high"),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[serde(rename_all = "camelCase")]
pub struct LlmConfig {
    pub base_url: String,
    pub api_key: String,
    pub model: String,
    pub temperature: f32,
    pub timeout_secs: u32,
    #[serde(default)]
    pub reasoning_effort: ReasoningEffort,
}

impl Default for LlmConfig {
    fn default() -> Self {
        Self {
            base_url: "https://api.openai.com/v1".to_string(),
            api_key: String::new(),
            model: "gpt-4o-mini".to_string(),
            temperature: 0.7,
            timeout_secs: 30,
            reasoning_effort: ReasoningEffort::Auto,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[serde(rename_all = "camelCase")]
pub enum TtsProviderMode {
    #[default]
    VoicevoxBuiltin,
    ExternalHttp,
    CloudAi,
}

fn default_true() -> bool {
    true
}

/// Optional user-defined rule that selects a voice/style/prosody override for a given
/// mode, conversation scene, or LLM expression/emotion tag.
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[serde(rename_all = "camelCase")]
pub struct VoiceRouteRule {
    #[serde(default)]
    pub mode: Option<String>,
    #[serde(default)]
    pub scene_id: Option<String>,
    #[serde(default)]
    pub emotion: Option<String>,
    #[serde(default)]
    pub speaker_id: Option<u32>,
    #[serde(default)]
    pub cloud_voice: Option<String>,
    #[serde(default)]
    pub emotion_hint: Option<String>,
    #[serde(default)]
    pub speed_scale: Option<f32>,
    #[serde(default)]
    pub pitch_scale: Option<f32>,
    #[serde(default)]
    pub intonation_scale: Option<f32>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[serde(rename_all = "camelCase")]
pub enum CloudVoiceMode {
    Preset,
    Clone,
}

impl CloudVoiceMode {
    pub fn infer(model: Option<&str>, voice: Option<&str>) -> Self {
        let model = model.unwrap_or_default().trim().to_ascii_lowercase();
        let voice = voice.unwrap_or_default().trim().to_ascii_lowercase();
        let model_prefixed_voice = !model.is_empty()
            && voice.strip_prefix(&model)
                .and_then(|suffix| suffix.strip_prefix('-'))
                .and_then(|suffix| suffix.split_once('-'))
                .is_some_and(|(prefix, suffix)| !prefix.is_empty() && !suffix.is_empty());
        if model.starts_with("qwen3-tts-vc-") || voice.starts_with("qwen-tts-vc-")
            || voice.starts_with("qwen3-tts-vc-") || model_prefixed_voice {
            Self::Clone
        } else {
            Self::Preset
        }
    }
}

impl TtsConfig {
    pub fn effective_cloud_voice_mode(&self) -> CloudVoiceMode {
        self.cloud_voice_mode.unwrap_or_else(|| {
            CloudVoiceMode::infer(self.cloud_model.as_deref(), self.cloud_voice.as_deref())
        })
    }

    pub fn select_cloud_voice_mode(&mut self, mode: CloudVoiceMode) {
        if self.effective_cloud_voice_mode() != mode {
            let inactive = self.cloud_inactive_voice.take().unwrap_or_default();
            self.cloud_inactive_voice = Some(CloudVoiceProfile {
                cloud_base_url: std::mem::replace(&mut self.cloud_base_url, inactive.cloud_base_url),
                cloud_api_key: std::mem::replace(&mut self.cloud_api_key, inactive.cloud_api_key),
                cloud_model: std::mem::replace(&mut self.cloud_model, inactive.cloud_model),
                cloud_voice: std::mem::replace(&mut self.cloud_voice, inactive.cloud_voice),
            });
        }
        self.cloud_voice_mode = Some(mode);
    }
}

/// Saved inputs for the inactive cloud voice mode. The active inputs live on TtsConfig.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[serde(default, rename_all = "camelCase")]
pub struct CloudVoiceProfile {
    pub cloud_base_url: Option<String>,
    pub cloud_api_key: Option<String>,
    pub cloud_model: Option<String>,
    pub cloud_voice: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[serde(rename_all = "camelCase")]
pub struct TtsConfig {
    pub mode: TtsProviderMode,
    pub speaker_id: u32,
    pub vvm_file: String,
    pub speed_scale: f32,
    pub pitch_scale: f32,
    pub intonation_scale: f32,
    pub volume_scale: f32,
    #[serde(default = "default_one_f32")]
    pub cloud_pitch_scale: f32,
    pub idle_unload_secs: u32,
    #[serde(default = "default_true")]
    pub preload_on_startup: bool,
    #[serde(default = "default_true")]
    pub startup_greeting: bool,
    pub external_url: Option<String>,
    #[serde(default)]
    pub aivis: AivisConfig,
    #[serde(default = "default_true")]
    pub auto_emotion_style: bool,
    #[serde(default)]
    pub voice_rules: Vec<VoiceRouteRule>,
    #[serde(default)]
    pub cloud_base_url: Option<String>,
    #[serde(default)]
    pub cloud_api_key: Option<String>,
    #[serde(default)]
    pub cloud_model: Option<String>,
    #[serde(default)]
    pub cloud_voice: Option<String>,
    #[serde(default)]
    pub cloud_voice_mode: Option<CloudVoiceMode>,
    #[serde(default)]
    pub cloud_inactive_voice: Option<CloudVoiceProfile>,
    #[serde(default)]
    pub cloud_clone_target_model: Option<String>,
    #[serde(default)]
    pub cloud_voice_labels: std::collections::BTreeMap<String, String>,
    #[serde(default)]
    pub cloud_split_sentences: bool,
    #[serde(default)]
    pub cloud_steady_pace_enabled: bool,
    #[serde(default = "default_cloud_steady_pace_target")]
    pub cloud_steady_pace_target_mora_per_sec: f32,
    #[serde(default)]
    pub cloud_max_speed_scale: Option<f32>,
    #[serde(default = "default_true")]
    pub cloud_clone_reference_japanese: bool,
}

fn default_cloud_steady_pace_target() -> f32 {
    6.8
}

impl Default for TtsConfig {
    fn default() -> Self {
        Self {
            mode: TtsProviderMode::VoicevoxBuiltin,
            // 小夜/SAYO (normal) in 15.vvm
            speaker_id: 46,
            vvm_file: "15.vvm".to_string(),
            speed_scale: 1.0,
            pitch_scale: 0.0,
            intonation_scale: 1.0,
            volume_scale: 1.0,
            cloud_pitch_scale: 1.0,
            idle_unload_secs: 0,
            preload_on_startup: true,
            startup_greeting: true,
            external_url: None,
            aivis: AivisConfig::default(),
            auto_emotion_style: true,
            voice_rules: Vec::new(),
            cloud_base_url: None,
            cloud_api_key: None,
            cloud_model: None,
            cloud_voice: None,
            cloud_voice_mode: None,
            cloud_inactive_voice: None,
            cloud_clone_target_model: None,
            cloud_voice_labels: std::collections::BTreeMap::new(),
            cloud_split_sentences: false,
            cloud_steady_pace_enabled: false,
            cloud_steady_pace_target_mora_per_sec: default_cloud_steady_pace_target(),
            cloud_max_speed_scale: None,
            cloud_clone_reference_japanese: true,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[serde(default, rename_all = "camelCase")]
pub struct AivisConfig {
    pub engine_dir: Option<String>,
    pub auto_start: bool,
    pub port: u16,
    pub use_gpu: bool,
    #[serde(default)]
    pub prefer_cuda: bool,
    #[serde(default)]
    pub cuda_engine_dir: Option<String>,
}

impl Default for AivisConfig {
    fn default() -> Self {
        Self {
            engine_dir: None,
            auto_start: false,
            port: 10101,
            use_gpu: false,
            prefer_cuda: false,
            cuda_engine_dir: None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[serde(rename_all = "camelCase")]
pub enum AsrProviderMode {
    #[default]
    ReazonSpeechLocal,
    LocalWhisper,
    CloudAi,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[serde(rename_all = "camelCase")]
pub enum AsrBackendPreference {
    #[default]
    Auto,
    Vulkan,
    Cuda,
    Cpu,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[serde(rename_all = "camelCase")]
pub enum ReazonModelVariant {
    #[default]
    Int8,
    Fp32,
}

impl ReazonModelVariant {
    pub fn asset_id(self) -> &'static str {
        match self {
            Self::Int8 => "reazonspeech-ja-int8",
            Self::Fp32 => "reazonspeech-ja-fp32",
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[serde(rename_all = "camelCase")]
pub struct AsrConfig {
    #[serde(default)]
    pub provider_mode: AsrProviderMode,
    #[serde(default)]
    pub reazon_variant: ReazonModelVariant,
    #[serde(default = "default_true")]
    pub reazon_vad_enabled: bool,
    #[serde(default)]
    pub reazon_pause_comma: bool,
    pub backend_preference: AsrBackendPreference,
    pub model_id: String,
    pub language: String,
    #[serde(default)]
    pub cloud_base_url: Option<String>,
    #[serde(default)]
    pub cloud_api_key: Option<String>,
    #[serde(default)]
    pub cloud_model: Option<String>,
    /// Missing on legacy configs, where credentials determine whether to reuse the main connection.
    #[serde(default)]
    pub cloud_reuse_llm: Option<bool>,
}

impl AsrConfig {
    pub fn reuses_llm(&self) -> bool {
        self.cloud_reuse_llm.unwrap_or_else(|| {
            !has_provider_value(&self.cloud_base_url) && !has_provider_value(&self.cloud_api_key)
        })
    }

    pub fn cloud_connection<'a>(&'a self, llm: &'a LlmConfig) -> (&'a str, &'a str) {
        if self.reuses_llm() {
            llm.provider_connection(None, None)
        } else {
            llm.provider_connection(self.cloud_base_url.as_deref(), self.cloud_api_key.as_deref())
        }
    }
}

fn has_provider_value(value: &Option<String>) -> bool {
    value.as_deref().is_some_and(|value| !value.trim().is_empty())
}

impl Default for AsrConfig {
    fn default() -> Self {
        Self {
            provider_mode: AsrProviderMode::default(),
            reazon_variant: ReazonModelVariant::default(),
            reazon_vad_enabled: true,
            reazon_pause_comma: false,
            backend_preference: AsrBackendPreference::Auto,
            model_id: crate::assets::WHISPER_SMALL_MODEL_ID.into(),
            language: "ja".to_string(),
            cloud_base_url: None,
            cloud_api_key: None,
            cloud_model: None,
            cloud_reuse_llm: Some(true),
        }
    }
}

/// Microphone capture keep-alive strategy.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[serde(rename_all = "camelCase")]
pub enum MicKeepAliveMode {
    /// Keep the mic stream warm while the app is open (<10ms capture start; desktop default for non-Bluetooth mics).
    #[default]
    AlwaysOn,
    /// Keep the mic warm after speaking and release it after `release_after_secs` of idle time (timer resets on every recording).
    Timed,
    /// Open the mic only when recording starts and release it immediately on stop.
    OnDemand,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[serde(rename_all = "camelCase")]
pub struct MicConfig {
    pub mode: MicKeepAliveMode,
    pub release_after_secs: u32,
    pub auto_downgrade_bluetooth: bool,
}

impl Default for MicConfig {
    fn default() -> Self {
        Self {
            mode: MicKeepAliveMode::AlwaysOn,
            release_after_secs: 60,
            auto_downgrade_bluetooth: true,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[serde(rename_all = "camelCase")]
pub enum EndpointProfile {
    #[default]
    Steady,
    Responsive,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[serde(default, rename_all = "camelCase")]
pub struct VoiceSessionConfig {
    pub endpoint_profile: EndpointProfile,
    pub idle_exit_secs: u32,
    pub echo_cooldown_ms: u32,
}

impl Default for VoiceSessionConfig {
    fn default() -> Self {
        Self {
            endpoint_profile: EndpointProfile::Steady,
            idle_exit_secs: 90,
            echo_cooldown_ms: 450,
        }
    }
}

/// Live status of the native OS microphone capture engine.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[serde(rename_all = "camelCase")]
pub struct MicStatusDto {
    #[serde(default)]
    #[cfg_attr(feature = "specta", specta(type = u32))]
    pub mute_seq: u64,
    #[serde(default)]
    pub hard_muted: bool,
    #[serde(default)]
    pub continuous_active: bool,
    pub device_name: Option<String>,
    pub is_bluetooth: bool,
    pub effective_mode: MicKeepAliveMode,
    pub stream_open: bool,
    pub recording: bool,
    #[serde(default)]
    pub warming_up: bool,
}

/// Result of stopping native OS microphone capture and running ASR in-process.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[serde(rename_all = "camelCase")]
pub struct MicTranscribeResult {
    pub asr: AsrResult,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub chat_text: Option<String>,
    pub duration_ms: u32,
    pub mic_status: MicStatusDto,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[serde(rename_all = "camelCase")]
pub enum AvatarMode {
    #[default]
    Sprite,
    Live2d,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[serde(rename_all = "camelCase")]
pub struct AvatarConfig {
    pub mode: AvatarMode,
    pub live2d_model_path: Option<String>,
    pub cubism_core_path: Option<String>,
    pub scale: f32,
    /// Vertical offset inside the pet viewport as a fraction of viewport height
    /// (0.0 = default bottom-aligned full body; positive shifts the avatar downward to frame upper body).
    #[serde(default)]
    pub offset_y: f32,
}

impl Default for AvatarConfig {
    fn default() -> Self {
        Self {
            mode: AvatarMode::Sprite,
            live2d_model_path: None,
            cubism_core_path: None,
            scale: 1.0,
            offset_y: 0.0,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[serde(rename_all = "camelCase")]
pub struct WindowConfig {
    pub pet_x: Option<i32>,
    pub pet_y: Option<i32>,
    pub pet_width: u32,
    pub pet_height: u32,
    pub always_on_top: bool,
    pub click_through: bool,
}

impl Default for WindowConfig {
    fn default() -> Self {
        Self {
            pet_x: None,
            pet_y: None,
            pet_width: 420,
            pet_height: 540,
            always_on_top: true,
            click_through: true,
        }
    }
}

fn default_one_f32() -> f32 {
    1.0
}

fn default_bubble_opacity() -> f32 {
    0.94
}

fn default_bubble_font_size_px() -> u32 {
    14
}

fn default_bubble_width() -> u32 {
    360
}

fn default_bubble_height() -> u32 {
    220
}

fn default_bubble_auto_hide_secs() -> u32 {
    30
}

fn default_bubble_touch_auto_hide_secs() -> u32 {
    2
}

fn default_touch_cooldown_secs() -> u32 {
    2
}

fn default_hover_push_to_talk_key() -> String {
    "F2".to_string()
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[serde(rename_all = "camelCase")]
pub enum BubbleFontSizeMode {
    #[default]
    Auto,
    Manual,
}

/// Curated visual theme presets shared by the standalone bubble and study cards.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[serde(rename_all = "camelCase")]
pub enum BubbleThemePreset {
    /// Warm paper palette (existing default).
    #[default]
    WarmPaper,
    /// Clean snow-white high-clarity surface.
    SnowWhite,
    /// Gentle eye-care matcha paper tint.
    MatchaPaper,
    /// Low-glare twilight dark palette for night study.
    NightInk,
    /// Custom colors controlled by the 4 color pickers.
    Custom,
}

/// Text contrast/ink depth level for bubble and study card typography.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[serde(rename_all = "camelCase")]
pub enum BubbleTextContrast {
    Soft,
    #[default]
    Standard,
    High,
}

/// Optional AI-assisted furigana and TTS reading/pausing accuracy mode.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[serde(rename_all = "camelCase")]
pub enum JpReadingAssistMode {
    /// Local Lindera IPADIC dictionary only (zero extra LLM tokens/latency).
    Off,
    /// Same-turn lightweight disambiguation hints + optional TTS pause punctuation (recommended).
    #[default]
    Light,
    /// Same-turn full inline ruby annotation with strict Rust verification and Lindera fallback.
    Full,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[serde(rename_all = "camelCase")]
pub struct PetMenuConfig {
    #[serde(default)]
    pub collapsed: bool,
    #[serde(default)]
    pub compact_offset_y: f32,
    #[serde(default = "default_true")]
    pub show_mode_toggle: bool,
    #[serde(default)]
    pub show_scene_button: bool,
    #[serde(default = "default_true")]
    pub show_vocab_button: bool,
    #[serde(default = "default_true")]
    pub show_pattern_button: bool,
    #[serde(default = "default_true")]
    pub show_screen_peek_button: bool,
    #[serde(default = "default_true")]
    pub show_text_input_button: bool,
    #[serde(default = "default_true")]
    pub show_settings_button: bool,
    #[serde(default = "default_true")]
    pub show_continuous_button: bool,
    #[serde(default)]
    pub show_hard_mute_button: bool,
}

impl Default for PetMenuConfig {
    fn default() -> Self {
        Self {
            collapsed: false,
            compact_offset_y: 0.0,
            show_mode_toggle: true,
            show_scene_button: false,
            show_vocab_button: true,
            show_pattern_button: true,
            show_screen_peek_button: true,
            show_text_input_button: true,
            show_settings_button: true,
            show_continuous_button: true,
            show_hard_mute_button: false,
        }
    }
}

fn default_fifty_f32() -> f32 {
    50.0
}

fn default_scrim_opacity() -> f32 {
    0.45
}

fn default_frosted_glass_blur_px() -> u32 {
    8
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[serde(rename_all = "camelCase")]
pub struct CardBackgroundSlot {
    /// Filename of a managed image in the app's bubble-backgrounds directory.
    #[serde(default)]
    pub image_id: Option<String>,
    #[serde(default = "default_fifty_f32")]
    pub focus_x: f32,
    #[serde(default = "default_fifty_f32")]
    pub focus_y: f32,
    #[serde(default = "default_scrim_opacity")]
    pub scrim_opacity: f32,
}

impl Default for CardBackgroundSlot {
    fn default() -> Self {
        Self {
            image_id: None,
            focus_x: default_fifty_f32(),
            focus_y: default_fifty_f32(),
            scrim_opacity: default_scrim_opacity(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[serde(rename_all = "camelCase")]
pub struct ManagedBubbleBackground {
    pub id: String,
    pub path: String,
    pub size_bytes: u32,
    #[cfg_attr(feature = "specta", specta(type = f64))]
    pub created_at_ms: i64,
}

#[derive(Debug, Default, Deserialize)]
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[serde(default, rename_all = "camelCase")]
pub struct BubbleConfigPatch {
    pub share_background_image: Option<bool>,
    pub shared_background: Option<CardBackgroundSlot>,
    pub chat_background: Option<CardBackgroundSlot>,
    pub vocab_background: Option<CardBackgroundSlot>,
    pub pattern_background: Option<CardBackgroundSlot>,
    pub frosted_glass_enabled: Option<bool>,
    pub frosted_glass_blur_px: Option<u32>,
    pub system_acrylic_enabled: Option<bool>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[serde(rename_all = "camelCase")]
pub struct BubbleConfig {
    /// Vertical offset in logical pixels relative to the default head-anchored position.
    #[serde(default)]
    pub offset_y: f32,
    /// Independent bubble size multiplier (Ctrl+wheel zoom over bubble; range 0.55..=2.2).
    #[serde(default = "default_one_f32")]
    pub scale: f32,
    /// Standalone bubble width in logical pixels (range 200..=1600; further clamped to <= 1/8 monitor work area).
    #[serde(default = "default_bubble_width")]
    pub width: u32,
    /// Standalone bubble height in logical pixels (range 90..=1000; further clamped to <= 1/8 monitor work area).
    #[serde(default = "default_bubble_height")]
    pub height: u32,
    /// Bubble surface opacity (range 0.35..=1.0; text remains 100% opaque).
    #[serde(default = "default_bubble_opacity")]
    pub opacity: f32,
    /// Font size behavior: `Auto` updates `font_size_px` on bubble resize while still allowing manual overrides in between.
    #[serde(default)]
    pub font_size_mode: BubbleFontSizeMode,
    /// Active bubble font size in CSS pixels (range 11..=28).
    #[serde(default = "default_bubble_font_size_px")]
    pub font_size_px: u32,
    /// Allow left-drag text selection & copy inside the speech bubble.
    #[serde(default = "default_true")]
    pub allow_text_select: bool,
    /// Auto-hide delay in seconds for normal chat / screen-peek bubbles (0 = never auto-hide).
    #[serde(default = "default_bubble_auto_hide_secs")]
    pub auto_hide_secs: u32,
    /// Auto-hide delay in seconds for touch / headpat bubbles (0 = never auto-hide).
    #[serde(default = "default_bubble_touch_auto_hide_secs")]
    pub touch_auto_hide_secs: u32,
    /// Shared color palette preset for bubble and study cards (defaults to warm paper).
    #[serde(default)]
    pub theme_preset: BubbleThemePreset,
    /// Text ink contrast/depth level (Soft / Standard / High).
    #[serde(default)]
    pub text_contrast: BubbleTextContrast,
    /// Optional custom surface background hex color (`#RRGGBB`).
    #[serde(default)]
    pub custom_bg_color: Option<String>,
    /// Optional custom Japanese body text hex color (`#RRGGBB`).
    #[serde(default)]
    pub custom_jp_color: Option<String>,
    /// Optional custom example sentence hex color (`#RRGGBB`).
    #[serde(default)]
    pub custom_example_color: Option<String>,
    /// Optional custom Chinese translation hex color (`#RRGGBB`).
    #[serde(default)]
    pub custom_zh_color: Option<String>,
    #[serde(default = "default_true")]
    pub share_background_image: bool,
    #[serde(default)]
    pub shared_background: CardBackgroundSlot,
    #[serde(default)]
    pub chat_background: CardBackgroundSlot,
    #[serde(default)]
    pub vocab_background: CardBackgroundSlot,
    #[serde(default)]
    pub pattern_background: CardBackgroundSlot,
    #[serde(default = "default_true")]
    pub frosted_glass_enabled: bool,
    #[serde(default = "default_frosted_glass_blur_px")]
    pub frosted_glass_blur_px: u32,
    #[serde(default)]
    pub system_acrylic_enabled: bool,
}

impl BubbleConfig {
    pub fn background_slots_mut(&mut self) -> [&mut CardBackgroundSlot; 4] {
        [
            &mut self.shared_background,
            &mut self.chat_background,
            &mut self.vocab_background,
            &mut self.pattern_background,
        ]
    }
}

impl Default for BubbleConfig {
    fn default() -> Self {
        Self {
            offset_y: 0.0,
            scale: default_one_f32(),
            width: default_bubble_width(),
            height: default_bubble_height(),
            opacity: default_bubble_opacity(),
            font_size_mode: BubbleFontSizeMode::Auto,
            font_size_px: default_bubble_font_size_px(),
            allow_text_select: true,
            auto_hide_secs: default_bubble_auto_hide_secs(),
            touch_auto_hide_secs: default_bubble_touch_auto_hide_secs(),
            theme_preset: BubbleThemePreset::default(),
            text_contrast: BubbleTextContrast::default(),
            custom_bg_color: None,
            custom_jp_color: None,
            custom_example_color: None,
            custom_zh_color: None,
            share_background_image: true,
            shared_background: CardBackgroundSlot::default(),
            chat_background: CardBackgroundSlot::default(),
            vocab_background: CardBackgroundSlot::default(),
            pattern_background: CardBackgroundSlot::default(),
            frosted_glass_enabled: true,
            frosted_glass_blur_px: default_frosted_glass_blur_px(),
            system_acrylic_enabled: false,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[serde(rename_all = "camelCase")]
pub enum JpDictionaryEngine {
    #[default]
    Ipadic,
    SudachiCore,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[serde(rename_all = "camelCase")]
pub enum BubbleDisplayLangMode {
    #[default]
    Both,
    Jp,
    Zh,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[serde(rename_all = "camelCase")]
pub struct PetUiConfig {
    #[serde(default)]
    pub menu: PetMenuConfig,
    #[serde(default)]
    pub bubble: BubbleConfig,
    /// Global dark mode covering Settings UI, standalone speech bubble, and study cards.
    #[serde(default)]
    pub dark_mode: bool,
    /// Persisted speech bubble language display mode (`both` / `jp` / `zh`).
    #[serde(default)]
    pub bubble_lang_mode: BubbleDisplayLangMode,
    /// Persisted furigana toggle on the speech bubble & study cards.
    #[serde(default = "default_true")]
    pub bubble_show_furigana: bool,
    /// Persisted middle-click clean mode on the speech bubble (hides top-left lang & furigana controls).
    #[serde(default)]
    pub bubble_clean_mode: bool,
    #[serde(default = "default_true")]
    pub touch_interaction_enabled: bool,
    /// Short quiet cooldown in seconds after a touch voice line finishes playing (0..=30).
    #[serde(default = "default_touch_cooldown_secs")]
    pub touch_cooldown_secs: u32,
    /// AI-assisted furigana and TTS reading disambiguation mode.
    #[serde(default)]
    pub jp_reading_assist_mode: JpReadingAssistMode,
    #[serde(default)]
    pub jp_dictionary_engine: JpDictionaryEngine,
    /// Vocab 「免开口模式」: downgrades Read/Speak tasks to non-speaking equivalents while sharing SRS progress.
    #[serde(default)]
    pub vocab_no_speaking_mode: bool,
    /// Persisted vocab study drill mode (`smartCycle`, `readOnly`, `writeOnly`, `listenOnly`, `speakOnly`).
    #[serde(default)]
    pub vocab_drill_mode: VocabDrillMode,
    /// Saved vertical offset (logical px) for the pet study card (vocab / pattern).
    #[serde(default)]
    pub study_card_offset_y: f32,
    /// Saved custom width (logical px) for the pet study card; `None` uses default responsive width.
    #[serde(default)]
    pub study_card_width: Option<u32>,
    /// Saved custom height (logical px) for the pet study card; `None` fits content automatically.
    #[serde(default)]
    pub study_card_height: Option<u32>,
}

impl Default for PetUiConfig {
    fn default() -> Self {
        Self {
            menu: PetMenuConfig::default(),
            bubble: BubbleConfig::default(),
            dark_mode: false,
            bubble_lang_mode: BubbleDisplayLangMode::default(),
            bubble_show_furigana: true,
            bubble_clean_mode: false,
            touch_interaction_enabled: true,
            touch_cooldown_secs: default_touch_cooldown_secs(),
            jp_reading_assist_mode: JpReadingAssistMode::default(),
            jp_dictionary_engine: JpDictionaryEngine::default(),
            vocab_no_speaking_mode: false,
            vocab_drill_mode: VocabDrillMode::default(),
            study_card_offset_y: 0.0,
            study_card_width: None,
            study_card_height: None,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[serde(rename_all = "camelCase")]
pub struct ShortcutConfig {
    #[serde(default)]
    pub toggle_continuous_chat: String,
    #[serde(default)]
    pub toggle_hard_mute: String,
    pub push_to_talk: String,
    pub toggle_pet: String,
    pub open_settings: String,
    #[serde(default)]
    pub hover_push_to_talk_enabled: bool,
    #[serde(default = "default_hover_push_to_talk_key")]
    pub hover_push_to_talk_key: String,
}

impl Default for ShortcutConfig {
    fn default() -> Self {
        Self {
            toggle_continuous_chat: String::new(),
            toggle_hard_mute: String::new(),
            push_to_talk: "Alt+Space".to_string(),
            toggle_pet: "Alt+Shift+P".to_string(),
            open_settings: "Alt+,".to_string(),
            hover_push_to_talk_enabled: false,
            hover_push_to_talk_key: default_hover_push_to_talk_key(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[serde(rename_all = "camelCase")]
pub struct NetworkConfig {
    pub prefer_hf_mirror: bool,
    pub github_proxy_prefix: Option<String>,
    #[serde(default = "default_true")]
    pub use_builtin_github_mirrors: bool,
    pub http_proxy: Option<String>,
}

impl Default for NetworkConfig {
    fn default() -> Self {
        Self {
            prefer_hf_mirror: true,
            github_proxy_prefix: None,
            use_builtin_github_mirrors: true,
            http_proxy: None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[serde(rename_all = "camelCase")]
pub enum ScreenCaptureScope {
    #[default]
    ActiveWindow,
    PrimaryScreen,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[serde(rename_all = "camelCase")]
pub enum ScreenPeekStyle {
    #[default]
    PlayfulFriend,
    StudyTutor,
}

fn default_peek_interval() -> u32 {
    15
}

fn default_screen_peek_max_width() -> u32 {
    1024
}

fn default_blocked_window_keywords() -> Vec<String> {
    [
        "1Password",
        "Bitwarden",
        "KeePass",
        "Keychain",
        "Password",
        "密码",
        "支付宝",
        "网银",
        "银行",
        "InPrivate",
        "Incognito",
        "无痕",
        "隐私",
    ]
    .into_iter()
    .map(String::from)
    .collect()
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[serde(rename_all = "camelCase")]
pub struct ScreenPeekConfig {
    #[serde(default)]
    pub auto_enabled: bool,
    #[serde(default = "default_peek_interval")]
    pub auto_interval_mins: u32,
    #[serde(default)]
    pub capture_scope: ScreenCaptureScope,
    #[serde(default)]
    pub style: ScreenPeekStyle,
    #[serde(default = "default_true")]
    pub send_window_title: bool,
    /// Missing on legacy configs, where the independent vision fields determine reuse.
    #[serde(default)]
    pub vision_reuse_llm: Option<bool>,
    #[serde(default)]
    pub vision_base_url: Option<String>,
    #[serde(default)]
    pub vision_api_key: Option<String>,
    #[serde(default)]
    pub vision_model: Option<String>,
    #[serde(default)]
    pub vision_reasoning_effort: ReasoningEffort,
    #[serde(default = "default_blocked_window_keywords")]
    pub blocked_window_keywords: Vec<String>,
    /// Maximum encoded JPEG width in pixels (`768` data-saver or `1024` standard).
    #[serde(default = "default_screen_peek_max_width")]
    pub max_image_width: u32,
}

impl ScreenPeekConfig {
    pub fn reuses_llm(&self) -> bool {
        self.vision_reuse_llm.unwrap_or_else(|| {
            !has_provider_value(&self.vision_base_url)
                && !has_provider_value(&self.vision_api_key)
                && !has_provider_value(&self.vision_model)
                && self.vision_reasoning_effort == ReasoningEffort::Auto
        })
    }

    pub fn vision_connection<'a>(&'a self, llm: &'a LlmConfig) -> (&'a str, &'a str) {
        if self.reuses_llm() {
            llm.provider_connection(None, None)
        } else {
            llm.provider_connection(self.vision_base_url.as_deref(), self.vision_api_key.as_deref())
        }
    }
}

impl Default for ScreenPeekConfig {
    fn default() -> Self {
        Self {
            auto_enabled: false,
            auto_interval_mins: default_peek_interval(),
            capture_scope: ScreenCaptureScope::ActiveWindow,
            style: ScreenPeekStyle::PlayfulFriend,
            send_window_title: true,
            vision_reuse_llm: Some(true),
            vision_base_url: None,
            vision_api_key: None,
            vision_model: None,
            vision_reasoning_effort: ReasoningEffort::Auto,
            blocked_window_keywords: default_blocked_window_keywords(),
            max_image_width: default_screen_peek_max_width(),
        }
    }
}

// ============================================================================
// Audio / TTS / ASR / Tokenizer DTOs
// ============================================================================

#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[serde(rename_all = "camelCase")]
pub struct SpeakerStyle {
    pub id: u32,
    pub name: String,
}

/// A voice enrolled with DashScope, including the model it was created for.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[serde(rename_all = "camelCase")]
pub struct ClonedVoiceDto {
    pub voice_id: String,
    pub target_model: Option<String>,
    pub created_at: Option<String>,
    pub preferred_name: Option<String>,
    pub status: Option<String>,
}

/// Metadata for a validated local reference recording.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[serde(rename_all = "camelCase")]
pub struct VoiceCloneSampleDto {
    pub path: String,
    pub file_name: String,
    pub size_bytes: u32,
    pub duration_secs: Option<f32>,
    pub preview_data_uri: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[serde(rename_all = "camelCase")]
pub struct SpeakerInfo {
    pub name: String,
    pub uuid: String,
    pub styles: Vec<SpeakerStyle>,
}

/// Chinese label mapping for a VOICEVOX speaker style name.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[serde(rename_all = "camelCase")]
pub struct VoiceStyleLabel {
    pub style_jp: String,
    pub style_zh: String,
}

/// Curated Chinese persona metadata linking a VOICEVOX speaker to its official `.vvm` asset pack.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[serde(rename_all = "camelCase")]
pub struct VoicePersonaInfo {
    pub speaker_name: String,
    pub persona_zh: String,
    pub description_zh: String,
    pub asset_id: String,
    pub vvm_file: String,
    pub featured: bool,
    #[serde(default)]
    pub style_names_zh: Vec<VoiceStyleLabel>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[serde(rename_all = "camelCase")]
pub struct VoiceSampleProgress {
    pub speaker_name: String,
    pub downloaded_bytes: u32,
    pub total_bytes: u32,
    pub stage: VoiceSampleStage,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[serde(rename_all = "camelCase")]
pub enum VoiceSampleStage {
    Connecting,
    Downloading,
    Ready,
    Error,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[serde(rename_all = "camelCase")]
pub struct VoiceSampleResponse {
    pub mime: String,
    pub data_base64: String,
    pub cached: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[serde(rename_all = "camelCase")]
pub struct TtsRequest {
    pub text: String,
    pub speaker_id: u32,
    pub speed_scale: Option<f32>,
    pub cloud_pitch_scale: Option<f32>,
    pub pitch_scale: Option<f32>,
    pub intonation_scale: Option<f32>,
    pub volume_scale: Option<f32>,
    #[serde(default)]
    pub emotion_hint: Option<String>,
    #[serde(default)]
    pub voice_override: Option<String>,
    /// Authoritative furigana spans (Lindera + AI reading assist) used by local VOICEVOX
    /// to auto-align misread OpenJTalk spans without flattening pitch accent.
    #[serde(default)]
    pub expected_ruby: Option<Vec<RubySpan>>,
    /// When true, the desktop host caches the synthesized WAV keyed by TTS signature + text + parameters
    /// (used for fixed touch reaction phrases so subsequent plays are 0ms and incur zero cloud cost).
    #[serde(default)]
    pub use_cache: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[serde(rename_all = "camelCase")]
pub struct TtsResolveRequest {
    pub text: String,
    #[serde(default)]
    pub mode: Option<String>,
    #[serde(default)]
    pub scene_id: Option<String>,
    #[serde(default)]
    pub expression: Option<String>,
    /// Optional explicit TTS pronunciation / delivery instruction (e.g. pattern study context for Cloud AI TTS).
    #[serde(default)]
    pub instruction_override: Option<String>,
    /// Optional authoritative furigana spans forwarded to the resolved `TtsRequest`.
    #[serde(default)]
    pub expected_ruby: Option<Vec<RubySpan>>,
    /// Forwarded to `TtsRequest.use_cache` for fixed short phrases such as touch reactions.
    #[serde(default)]
    pub use_cache: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[serde(rename_all = "camelCase")]
pub struct TtsSynthesisResponse {
    pub wav_base64: String,
    pub sample_rate: u32,
    pub duration_ms: u32,
    pub engine_id: String,
    pub elapsed_ms: u32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[serde(rename_all = "camelCase")]
pub enum AsrBackendKind {
    Vulkan,
    Cuda,
    Cpu,
    Cloud,
    Mock,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[serde(rename_all = "camelCase")]
pub struct AsrBackendInfo {
    pub kind: AsrBackendKind,
    pub device_name: String,
    pub is_discrete_gpu: bool,
    pub fallback_reason: Option<String>,
}

/// Study-specific ASR post-processing and language-locking mode.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[serde(rename_all = "camelCase")]
pub enum AsrStudyMode {
    /// Normal chat / explain input: keep kanji + kana mixed output.
    #[default]
    None,
    /// Vocab (Read/Speak) & Pattern voice answer: force Japanese (`ja`), reject Hangul/Chinese drift,
    /// and convert output into pure kana (preserving katakana loanwords).
    JpKana,
    /// Vocab Listen (JP -> ZH) voice answer: force Chinese (`zh`).
    ZhMeaning,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[serde(rename_all = "camelCase")]
pub struct AsrOptions {
    pub language: String,
    pub initial_prompt: Option<String>,
    pub translate: bool,
    #[serde(default)]
    pub study_mode: AsrStudyMode,
}

impl Default for AsrOptions {
    fn default() -> Self {
        Self {
            language: "ja".to_string(),
            initial_prompt: None,
            translate: false,
            study_mode: AsrStudyMode::None,
        }
    }
}

/// IPC request for transcribing recorded audio.
/// Frontend sends 16kHz mono WAV or little-endian PCM16 encoded as Base64.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[serde(rename_all = "camelCase")]
pub struct AsrTranscribeRequest {
    pub wav_base64: String,
    pub options: AsrOptions,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[serde(rename_all = "camelCase")]
pub enum AsrIntonationHint {
    Rising,
    Emphatic,
    VeryEmphatic,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[serde(rename_all = "camelCase")]
pub struct AsrSegment {
    pub start_ms: u32,
    pub end_ms: u32,
    pub text: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub intonation: Option<AsrIntonationHint>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[serde(rename_all = "camelCase")]
pub struct AsrResult {
    pub text: String,
    pub segments: Vec<AsrSegment>,
    pub backend: AsrBackendInfo,
    pub elapsed_ms: u32,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[serde(rename_all = "camelCase")]
pub struct Token {
    pub surface: String,
    pub base_form: String,
    pub reading_kana: String,
    pub pos: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[serde(rename_all = "camelCase")]
pub struct RubySpan {
    pub text: String,
    pub reading: Option<String>,
}

// ============================================================================
// Conversation, Turn, Correction & Lookup
// ============================================================================

#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[serde(rename_all = "camelCase")]
pub struct ChatTurnRequest {
    pub mode: AppMode,
    pub user_text: String,
    pub audio_duration_ms: Option<u32>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[serde(rename_all = "camelCase")]
pub struct CorrectionCard {
    pub original: String,
    pub corrected: String,
    pub explanation_zh: String,
    pub ruby: Vec<RubySpan>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[serde(rename_all = "camelCase")]
pub struct ChatTurnResponse {
    pub turn_id: String,
    pub reply_jp: String,
    pub reply_zh: String,
    pub speech_text: String,
    pub ruby: Vec<RubySpan>,
    pub correction: Option<CorrectionCard>,
    #[serde(default)]
    pub explanation_zh: Option<String>,
    pub echo_jp: Option<String>,
    #[serde(default)]
    pub echo_ruby: Vec<RubySpan>,
    #[serde(default)]
    pub motion_hint: Option<String>,
    pub expression: Option<String>,
    #[cfg_attr(feature = "specta", specta(type = f64))]
    pub created_at_ms: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[serde(rename_all = "camelCase")]
pub struct LookupExample {
    pub jp: String,
    pub zh: String,
    pub ruby: Vec<RubySpan>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[serde(rename_all = "camelCase")]
pub struct LookupResult {
    pub query: String,
    pub base_form: String,
    pub reading_kana: String,
    pub jlpt_level: Option<String>,
    pub gloss_zh: Vec<String>,
    pub examples: Vec<LookupExample>,
    pub in_wordbook: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[serde(rename_all = "camelCase")]
pub struct ScreenPeekRequest {
    pub image_base64_jpeg: String,
    #[serde(default)]
    pub window_title: Option<String>,
    #[serde(default)]
    pub user_hint: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[serde(rename_all = "camelCase")]
pub struct ScreenVocabPick {
    pub jp: String,
    pub reading: String,
    pub zh: String,
    pub note_zh: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[serde(rename_all = "camelCase")]
pub struct ScreenPeekResponse {
    pub turn_id: String,
    pub reply_jp: String,
    pub reply_zh: String,
    pub speech_text: String,
    pub ruby: Vec<RubySpan>,
    pub vocab_picks: Vec<ScreenVocabPick>,
    pub expression: Option<String>,
    #[cfg_attr(feature = "specta", specta(type = f64))]
    pub created_at_ms: i64,
}

// ============================================================================
// Study: Vocab SRS & Pattern Drill
// ============================================================================

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[serde(rename_all = "camelCase")]
pub enum WordStage {
    New,
    Learning,
    Review,
    Mastered,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[serde(rename_all = "camelCase")]
pub enum VocabSkill {
    /// Stage 1: follow-along reading with kanji + kana + Chinese + audio.
    #[default]
    Read,
    /// Stage 2: see kanji, type kana reading.
    Write,
    /// Stage 3: listen to audio only (hide Japanese), type Chinese meaning.
    Listen,
    /// Stage 4: see Chinese meaning, speak/type Japanese.
    Speak,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[serde(rename_all = "camelCase")]
pub enum VocabDrillMode {
    /// Recommended smart 4-step SRS loop (Read -> Write -> Listen -> Speak -> Long-term Listen/Speak).
    #[default]
    SmartCycle,
    ReadOnly,
    WriteOnly,
    ListenOnly,
    SpeakOnly,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[serde(rename_all = "camelCase")]
pub struct WordProgress {
    pub word: String,
    pub reading: String,
    pub gloss_zh: String,
    pub jlpt_level: Option<String>,
    pub stage: WordStage,
    pub streak: u32,
    pub interval_days: f32,
    #[cfg_attr(feature = "specta", specta(type = f64))]
    pub due_at_ms: i64,
    pub alts: Vec<String>,
    /// 4-step mastery stage: 1=Read, 2=Write, 3=Listen, 4=Speak, 5=Long-term Review (random Listen/Speak).
    /// `0` in legacy rows is derived automatically from `stage`.
    #[serde(default)]
    pub mastery_stage: u32,
    #[serde(default)]
    pub read_ok: u32,
    #[serde(default)]
    pub write_ok: u32,
    #[serde(default)]
    pub listen_ok: u32,
    #[serde(default)]
    pub speak_ok: u32,
    /// Computed skill to quiz for this card in the current batch.
    #[serde(default)]
    pub active_skill: VocabSkill,
    /// Optional disambiguation hint (e.g. part-of-speech / homophone clue) for pure-audio Listen cards.
    #[serde(default)]
    pub pos_hint: Option<String>,
    /// True when this card is an end-of-session consolidation retry (consolidates without promoting).
    #[serde(default)]
    pub is_consolidation: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[serde(rename_all = "camelCase")]
pub struct VocabDailySlot {
    pub word: String,
    pub reading: String,
    pub gloss_zh: String,
    #[serde(default)]
    pub read_done: bool,
    #[serde(default)]
    pub write_done: bool,
    #[serde(default)]
    pub listen_done: bool,
    #[serde(default)]
    pub speak_done: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[serde(rename_all = "camelCase")]
pub struct VocabDailyBatch {
    pub date_key: String,
    pub total_target: u32,
    pub completed_count: u32,
    pub items: Vec<WordProgress>,
    #[serde(default)]
    pub daily_slots: Vec<VocabDailySlot>,
    #[serde(default)]
    pub skill_completed_count: u32,
    #[serde(default)]
    pub skill_target: u32,
    #[serde(default)]
    pub can_advance_day: bool,
    #[serde(default = "default_one_u32")]
    pub day_round: u32,
    #[serde(default)]
    pub drill_mode: VocabDrillMode,
    #[serde(default)]
    pub no_speaking_mode: bool,
}

fn default_one_u32() -> u32 {
    1
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[serde(rename_all = "camelCase")]
pub struct VocabAnswerRequest {
    pub word: String,
    pub user_answer: String,
    pub force_accept: bool,
    /// Active skill for this card (`None` falls back to word's current stage / legacy check).
    #[serde(default)]
    pub skill: Option<VocabSkill>,
    /// Drill mode active when submitting (dedicated drills never skip stages).
    #[serde(default)]
    pub drill_mode: VocabDrillMode,
    /// True if the learner revealed a hint before answering (holds stage & shortens next interval).
    #[serde(default)]
    pub used_hint: bool,
    /// True if the learner gave up / skipped to view the full review card.
    #[serde(default)]
    pub give_up: bool,
    /// True when answering an end-of-session consolidation card (never promotes stage).
    #[serde(default)]
    pub is_consolidation: bool,
    /// True when 「免开口模式」 is enabled.
    #[serde(default)]
    pub no_speaking_mode: bool,
    /// True when the answer originated from voice ASR (enables mild 1-mora tolerance on >=4-mora words).
    #[serde(default)]
    pub from_voice: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[serde(rename_all = "camelCase")]
pub struct VocabAnswerResult {
    pub word: String,
    pub correct: bool,
    pub feedback_zh: String,
    pub updated: WordProgress,
    /// Whether this submission settled SRS/stage progression.
    #[serde(default)]
    pub srs_settled: bool,
    #[serde(default)]
    pub allow_retry: bool,
    #[serde(default)]
    pub previous_stage: u32,
    #[serde(default)]
    pub next_stage: u32,
    /// Whether the UI should display the full review card (kanji + kana + zh).
    #[serde(default)]
    pub show_review_card: bool,
    /// Whether a same-skill consolidation retry was queued at the end of the active batch.
    #[serde(default)]
    pub queued_consolidation: bool,
    /// Whether ASR near-match tolerance accepted the spoken answer.
    #[serde(default)]
    pub fuzzy_accepted: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[serde(rename_all = "camelCase")]
pub struct PatternEntry {
    pub id: String,
    pub pattern: String,
    #[serde(default)]
    pub pattern_speech_text: String,
    pub jlpt_level: String,
    pub gloss_zh: String,
    pub example_jp: String,
    pub example_zh: String,
    /// Pre-aligned furigana spans for `example_jp` (bundled readings + Lindera fallback).
    #[serde(default)]
    pub example_ruby: Vec<RubySpan>,
    #[cfg_attr(feature = "specta", specta(type = f64))]
    pub due_at_ms: i64,
    pub streak: u32,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[serde(rename_all = "camelCase")]
pub struct PatternDailyBatch {
    pub date_key: String,
    pub total_target: u32,
    pub completed_count: u32,
    pub items: Vec<PatternEntry>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[serde(rename_all = "camelCase")]
pub struct PatternAnswerRequest {
    pub pattern_id: String,
    pub user_sentence_jp: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[serde(rename_all = "camelCase")]
pub struct PatternAnswerResult {
    pub pattern_id: String,
    pub passed: bool,
    pub corrected_jp: Option<String>,
    pub feedback_zh: String,
}

// ============================================================================
// Memory & Persona
// ============================================================================

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[serde(rename_all = "camelCase")]
pub struct MemoryProfile {
    pub user_name: Option<String>,
    pub jlpt_target: Option<String>,
    pub interests: Vec<String>,
    pub notes: Vec<String>,
    #[cfg_attr(feature = "specta", specta(type = f64))]
    pub updated_at_ms: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[serde(rename_all = "camelCase")]
pub struct MemoryEpisode {
    pub id: String,
    pub summary: String,
    pub tags: Vec<String>,
    #[cfg_attr(feature = "specta", specta(type = f64))]
    pub created_at_ms: i64,
}

pub const DEFAULT_CHARACTER_ID: &str = "default";
pub const RECENT_CHAT_CAPACITY: u32 = 50;
pub const MAX_AUTO_EPISODES: u32 = 200;

/// A character's editable World Info card. MemoryEpisode is also used by the V1 importer.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[serde(rename_all = "camelCase")]
pub struct MemoryCard {
    #[serde(flatten)]
    pub episode: MemoryEpisode,
    pub character_id: String,
    pub pinned: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[serde(rename_all = "camelCase")]
pub struct MemoryCardInput {
    pub id: Option<String>,
    pub summary: String,
    pub tags: Vec<String>,
    pub pinned: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[serde(rename_all = "snake_case")]
pub enum RecentChatSource {
    Chat,
    Practice,
    ScreenPeek,
    Private,
}

impl RecentChatSource {
    pub(crate) fn as_str(self) -> &'static str {
        match self {
            Self::Chat => "chat",
            Self::Practice => "practice",
            Self::ScreenPeek => "screen_peek",
            Self::Private => "private",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[serde(rename_all = "camelCase")]
pub struct RecentChatTurn {
    pub id: String,
    pub character_id: String,
    #[cfg_attr(feature = "specta", specta(type = f64))]
    pub turn_seq: u64,
    pub source: RecentChatSource,
    pub scene_title: Option<String>,
    pub user_text: String,
    pub reply_ja: String,
    pub reply_zh: String,
    #[cfg_attr(feature = "specta", specta(type = f64))]
    pub created_at_ms: i64,
    // Raw turns are only eligible for context at the receiver that saw them originally.
    #[serde(skip)]
    pub(crate) receiver_origin: Option<String>,
    #[serde(skip)]
    pub(crate) screen_context: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[serde(rename_all = "camelCase")]
pub struct MemoryEpisodePage {
    pub items: Vec<MemoryCard>,
    pub total: u32,
    pub capacity_limit: u32,
    pub at_capacity: bool,
}

impl MemoryEpisodePage {
    pub(crate) fn new(items: Vec<MemoryCard>, total: u32) -> Self {
        Self {
            items,
            total,
            capacity_limit: MAX_AUTO_EPISODES,
            at_capacity: total >= MAX_AUTO_EPISODES,
        }
    }
}

/// Compressed context for the current continuous conversation.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[serde(rename_all = "camelCase")]
pub struct ChatSessionSummary {
    pub session_id: String,
    pub summary_text: String,
    #[cfg_attr(feature = "specta", specta(type = f64))]
    pub covered_turn_seq: u64,
    #[cfg_attr(feature = "specta", specta(type = f64))]
    pub updated_at_ms: i64,
}

// ============================================================================
// Assets & Resource Center
// ============================================================================

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[serde(rename_all = "camelCase")]
pub enum AssetKind {
    KwsModel,
    WhisperModel,
    ReazonSpeechModel,
    ReazonPunctModel,
    SherpaOnnxRuntime,
    SileroVadModel,
    VoicevoxVvm,
    CudaPack,
    LinderaDict,
    SudachiDict,
    OpenJtalkDict,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[serde(rename_all = "camelCase")]
pub enum AssetStatus {
    NotInstalled,
    Downloading,
    Installed,
    Error,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[serde(rename_all = "camelCase")]
pub struct AssetManifestItem {
    pub id: String,
    pub kind: AssetKind,
    pub name: String,
    pub version: String,
    #[cfg_attr(feature = "specta", specta(type = f64))]
    pub size_bytes: u64,
    pub sha256: String,
    pub terms_url: Option<String>,
    pub requires_terms_accept: bool,
    pub status: AssetStatus,
    pub local_path: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[serde(rename_all = "camelCase")]
pub struct DownloadProgressEvent {
    pub asset_id: String,
    #[cfg_attr(feature = "specta", specta(type = f64))]
    pub downloaded_bytes: u64,
    #[cfg_attr(feature = "specta", specta(type = Option<f64>))]
    pub total_bytes: Option<u64>,
    #[cfg_attr(feature = "specta", specta(type = Option<f64>))]
    pub speed_bps: Option<u64>,
    pub stage: String,
    pub error: Option<String>,
}

// ============================================================================
// V1 Migration & Diagnostics
// ============================================================================

#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[serde(rename_all = "camelCase")]
pub struct V1ImportRequest {
    pub v1_data_dir: String,
    pub dry_run: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[serde(rename_all = "camelCase")]
pub struct V1ImportSummary {
    pub words_imported: u32,
    pub patterns_imported: u32,
    pub memory_items_imported: u32,
    pub warnings: Vec<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[serde(rename_all = "camelCase")]
pub enum ProviderModelKind {
    #[default]
    Chat,
    Vision,
    Tts,
    Asr,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[serde(rename_all = "camelCase")]
pub struct AssetPathsDto {
    pub data_dir: String,
    pub models_dir: String,
    pub vvms_dir: String,
    pub assets_dir: String,
    #[serde(default)]
    pub v1_whisper_candidate: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[serde(rename_all = "camelCase")]
pub struct BubbleGeometryDto {
    pub width: u32,
    pub height: u32,
    pub offset_y: f32,
    pub scale: f32,
    pub max_width: u32,
    pub max_height: u32,
    pub max_area: u32,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[serde(rename_all = "camelCase")]
pub struct ListModelsRequest {
    pub base_url: String,
    pub api_key: String,
    #[serde(default)]
    pub kind: ProviderModelKind,
    #[serde(default)]
    pub timeout_secs: Option<u32>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[serde(rename_all = "camelCase")]
pub struct ProviderModelItem {
    pub id: String,
    #[serde(default)]
    pub owned_by: Option<String>,
    #[serde(default)]
    pub recommended: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[serde(rename_all = "camelCase")]
pub struct ListModelsResponse {
    pub models: Vec<ProviderModelItem>,
    pub resolved_base_url: String,
    pub url_normalized: bool,
    pub latency_ms: u32,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[serde(rename_all = "camelCase")]
pub struct LlmTestResult {
    pub ok: bool,
    pub latency_ms: u32,
    pub model: String,
    pub message: String,
    #[serde(default)]
    pub resolved_base_url: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[serde(rename_all = "camelCase")]
pub enum DroppedResourceKind {
    Live2dCore,
    Live2dModel,
    WhisperModel,
    VoicevoxVvm,
    AuthoringFile,
    Unknown,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[serde(rename_all = "camelCase")]
pub struct DroppedImportItem {
    pub source_path: String,
    pub kind: DroppedResourceKind,
    pub label: String,
    #[serde(default)]
    pub target_path: Option<String>,
    pub ok: bool,
    #[serde(default)]
    pub skipped: bool,
    pub message: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[serde(rename_all = "camelCase")]
pub struct DroppedImportReport {
    pub items: Vec<DroppedImportItem>,
    pub imported_count: u32,
    pub failed_count: u32,
    #[serde(default)]
    pub skipped_count: u32,
    pub reloaded_tts: bool,
    pub reloaded_asr: bool,
    pub updated_live2d: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[serde(rename_all = "camelCase")]
pub struct LogEntry {
    pub id: String,
    pub level: String,
    pub category: String,
    pub message: String,
    #[cfg_attr(feature = "specta", specta(type = f64))]
    pub created_at_ms: i64,
}

#[derive(Debug, Default, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[serde(rename_all = "camelCase")]
pub struct SmtcSessionInfo {
    pub aumid: String,
    pub title: String,
    pub artist: String,
    pub playback_status: String,
    pub is_current: bool,
}

#[derive(Debug, Default, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[serde(rename_all = "camelCase")]
pub struct SmtcCommandResult {
    pub ok: bool,
    pub target_aumid: Option<String>,
    pub title: Option<String>,
    pub artist: Option<String>,
    pub message: String,
}

#[derive(Debug, Default, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[serde(rename_all = "camelCase")]
pub struct AvatarCapabilitiesDto {
    pub mode: String,
    pub motion_groups: Vec<String>,
    pub expression_names: Vec<String>,
}

#[derive(Debug, Default, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[serde(default, rename_all = "camelCase")]
pub struct WakeStatusDto {
    pub enabled: bool,
    pub standby_active: bool,
    pub ja_ready: bool,
    pub zh_ready: bool,
    pub pause_reason: Option<String>,
    pub active_ja_count: u32,
    pub active_zh_count: u32,
    pub barge_in_enabled: bool,
}
#[derive(Debug, Default, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[serde(default, rename_all = "camelCase")]
pub struct WakeG2pPreviewDto {
    pub ok: bool,
    pub tokens: Vec<String>,
    pub formatted_line: String,
    pub error: Option<String>,
}
