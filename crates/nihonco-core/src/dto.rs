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

#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[serde(rename_all = "camelCase")]
pub struct AppConfig {
    pub schema_version: u32,
    pub mode: AppMode,
    pub llm: LlmConfig,
    pub tts: TtsConfig,
    pub asr: AsrConfig,
    #[serde(default)]
    pub mic: MicConfig,
    pub avatar: AvatarConfig,
    pub window: WindowConfig,
    pub shortcuts: ShortcutConfig,
    pub network: NetworkConfig,
    #[serde(default)]
    pub screen_peek: ScreenPeekConfig,
}

impl Default for AppConfig {
    fn default() -> Self {
        Self {
            schema_version: 1,
            mode: AppMode::Chat,
            llm: LlmConfig::default(),
            tts: TtsConfig::default(),
            asr: AsrConfig::default(),
            mic: MicConfig::default(),
            avatar: AvatarConfig::default(),
            window: WindowConfig::default(),
            shortcuts: ShortcutConfig::default(),
            network: NetworkConfig::default(),
            screen_peek: ScreenPeekConfig::default(),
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
}

impl Default for LlmConfig {
    fn default() -> Self {
        Self {
            base_url: "https://api.openai.com/v1".to_string(),
            api_key: String::new(),
            model: "gpt-4o-mini".to_string(),
            temperature: 0.7,
            timeout_secs: 30,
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
    pub idle_unload_secs: u32,
    #[serde(default = "default_true")]
    pub preload_on_startup: bool,
    #[serde(default = "default_true")]
    pub startup_greeting: bool,
    pub external_url: Option<String>,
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
            idle_unload_secs: 300,
            preload_on_startup: true,
            startup_greeting: true,
            external_url: None,
            auto_emotion_style: true,
            voice_rules: Vec::new(),
            cloud_base_url: None,
            cloud_api_key: None,
            cloud_model: None,
            cloud_voice: None,
        }
    }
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

#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[serde(rename_all = "camelCase")]
pub struct AsrConfig {
    pub backend_preference: AsrBackendPreference,
    pub model_id: String,
    pub language: String,
    pub hotwords: Vec<String>,
}

impl Default for AsrConfig {
    fn default() -> Self {
        Self {
            backend_preference: AsrBackendPreference::Auto,
            model_id: "ggml-small-q5_1".to_string(),
            language: "ja".to_string(),
            hotwords: Vec::new(),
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

/// Live status of the native OS microphone capture engine.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[serde(rename_all = "camelCase")]
pub struct MicStatusDto {
    pub device_name: Option<String>,
    pub is_bluetooth: bool,
    pub effective_mode: MicKeepAliveMode,
    pub stream_open: bool,
    pub recording: bool,
}

/// Result of stopping native OS microphone capture and running ASR in-process.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[serde(rename_all = "camelCase")]
pub struct MicTranscribeResult {
    pub asr: AsrResult,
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

#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[serde(rename_all = "camelCase")]
pub struct ShortcutConfig {
    pub push_to_talk: String,
    pub toggle_pet: String,
    pub open_settings: String,
}

impl Default for ShortcutConfig {
    fn default() -> Self {
        Self {
            push_to_talk: "Alt+Space".to_string(),
            toggle_pet: "Alt+Shift+P".to_string(),
            open_settings: "Alt+,".to_string(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[serde(rename_all = "camelCase")]
pub struct NetworkConfig {
    pub prefer_hf_mirror: bool,
    pub github_proxy_prefix: Option<String>,
    pub http_proxy: Option<String>,
}

impl Default for NetworkConfig {
    fn default() -> Self {
        Self {
            prefer_hf_mirror: true,
            github_proxy_prefix: None,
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
        "Nihonco",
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
    #[serde(default)]
    pub vision_base_url: Option<String>,
    #[serde(default)]
    pub vision_api_key: Option<String>,
    #[serde(default)]
    pub vision_model: Option<String>,
    #[serde(default = "default_blocked_window_keywords")]
    pub blocked_window_keywords: Vec<String>,
}

impl Default for ScreenPeekConfig {
    fn default() -> Self {
        Self {
            auto_enabled: false,
            auto_interval_mins: default_peek_interval(),
            capture_scope: ScreenCaptureScope::ActiveWindow,
            style: ScreenPeekStyle::PlayfulFriend,
            send_window_title: true,
            vision_base_url: None,
            vision_api_key: None,
            vision_model: None,
            blocked_window_keywords: default_blocked_window_keywords(),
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

#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[serde(rename_all = "camelCase")]
pub struct SpeakerInfo {
    pub name: String,
    pub uuid: String,
    pub styles: Vec<SpeakerStyle>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[serde(rename_all = "camelCase")]
pub struct TtsRequest {
    pub text: String,
    pub speaker_id: u32,
    pub speed_scale: Option<f32>,
    pub pitch_scale: Option<f32>,
    pub intonation_scale: Option<f32>,
    pub volume_scale: Option<f32>,
    #[serde(default)]
    pub emotion_hint: Option<String>,
    #[serde(default)]
    pub voice_override: Option<String>,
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

#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[serde(rename_all = "camelCase")]
pub struct AsrOptions {
    pub language: String,
    pub initial_prompt: Option<String>,
    pub translate: bool,
}

impl Default for AsrOptions {
    fn default() -> Self {
        Self {
            language: "ja".to_string(),
            initial_prompt: None,
            translate: false,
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
pub struct AsrSegment {
    pub start_ms: u32,
    pub end_ms: u32,
    pub text: String,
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
    pub echo_jp: Option<String>,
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
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[serde(rename_all = "camelCase")]
pub struct VocabDailyBatch {
    pub date_key: String,
    pub total_target: u32,
    pub completed_count: u32,
    pub items: Vec<WordProgress>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[serde(rename_all = "camelCase")]
pub struct VocabAnswerRequest {
    pub word: String,
    pub user_answer: String,
    pub force_accept: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[serde(rename_all = "camelCase")]
pub struct VocabAnswerResult {
    pub word: String,
    pub correct: bool,
    pub feedback_zh: String,
    pub updated: WordProgress,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[serde(rename_all = "camelCase")]
pub struct PatternEntry {
    pub id: String,
    pub pattern: String,
    pub jlpt_level: String,
    pub gloss_zh: String,
    pub example_jp: String,
    pub example_zh: String,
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

#[derive(Debug, Clone, Serialize, Deserialize)]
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

// ============================================================================
// Assets & Resource Center
// ============================================================================

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[serde(rename_all = "camelCase")]
pub enum AssetKind {
    WhisperModel,
    VoicevoxVvm,
    CudaPack,
    LinderaDict,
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

#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[serde(rename_all = "camelCase")]
pub struct LlmTestResult {
    pub ok: bool,
    pub latency_ms: u32,
    pub model: String,
    pub message: String,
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
