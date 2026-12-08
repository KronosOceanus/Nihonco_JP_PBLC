//! Plain-text `config.json` loading, default completion, validation, and atomic persistence.
//!
//! Design notes:
//! - The on-disk format is human-readable, pretty-printed JSON so users can inspect and
//!   hand-edit it when troubleshooting.
//! - Missing keys are completed from [`AppConfig::default`] instead of failing, which keeps
//!   older/partial config files loadable after new fields are introduced.
//! - Writes are atomic: a sibling temporary file is fully written + fsynced, then renamed over
//!   the destination, so a crash can never leave a truncated `config.json` behind.

use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use serde_json::Value;

use crate::dto::{AppConfig, AsrProviderMode, AvatarMode, OnboardingStatus, TtsProviderMode};
use crate::error::{CoreError, CoreResult};

/// File name used inside the app data directory.
pub const CONFIG_FILE_NAME: &str = "config.json";

/// Current `config.json` schema version understood by this build.
pub const CONFIG_SCHEMA_VERSION: u32 = 3;

/// Allowed LLM sampling temperature range (OpenAI-compatible endpoints).
pub const LLM_TEMPERATURE_RANGE: (f32, f32) = (0.0, 2.0);
/// Allowed TTS speaking-speed multiplier range.
pub const TTS_SPEED_SCALE_RANGE: (f32, f32) = (0.5, 2.0);
/// VOICEVOX `pitch_scale` range.
pub const TTS_PITCH_SCALE_RANGE: (f32, f32) = (-0.15, 0.15);
/// VOICEVOX `intonation_scale` range.
pub const TTS_INTONATION_SCALE_RANGE: (f32, f32) = (0.0, 2.0);
/// VOICEVOX `volume_scale` range.
pub const TTS_VOLUME_SCALE_RANGE: (f32, f32) = (0.0, 2.0);
/// Avatar render scale range.
pub const AVATAR_SCALE_RANGE: (f32, f32) = (0.25, 4.0);
/// Avatar vertical offset range, as a fraction of the viewport height.
pub const AVATAR_OFFSET_Y_RANGE: (f32, f32) = (-0.5, 0.9);
/// Allowed timed microphone keep-alive release delay in seconds.
pub const MIC_RELEASE_AFTER_SECS_RANGE: (u32, u32) = (5, 3600);
/// Allowed pet speech bubble vertical offset range in logical pixels.
pub const BUBBLE_OFFSET_Y_RANGE: (f32, f32) = (-360.0, 900.0);
/// Allowed pet speech bubble independent scale range.
pub const BUBBLE_SCALE_RANGE: (f32, f32) = (0.55, 2.2);
/// Allowed standalone bubble width range in logical pixels.
pub const BUBBLE_WIDTH_RANGE: (u32, u32) = (200, 1600);
/// Allowed standalone bubble height range in logical pixels.
pub const BUBBLE_HEIGHT_RANGE: (u32, u32) = (90, 1000);
/// Allowed pet speech bubble opacity range.
pub const BUBBLE_OPACITY_RANGE: (f32, f32) = (0.35, 1.0);
/// Allowed pet speech bubble font size range in pixels.
pub const BUBBLE_FONT_SIZE_PX_RANGE: (u32, u32) = (11, 28);
/// Allowed pet speech bubble auto-hide delay range in seconds (`0` disables auto-hide).
pub const BUBBLE_AUTO_HIDE_SECS_RANGE: (u32, u32) = (0, 600);
/// Allowed touch/headpat bubble auto-hide delay range in seconds (`0` disables auto-hide).
pub const BUBBLE_TOUCH_AUTO_HIDE_SECS_RANGE: (u32, u32) = (0, 600);
/// Allowed post-playback touch interaction quiet cooldown range in seconds.
pub const TOUCH_COOLDOWN_SECS_RANGE: (u32, u32) = (0, 30);
/// Allowed pet study card vertical offset range in logical pixels.
pub const STUDY_CARD_OFFSET_Y_RANGE: (f32, f32) = (0.0, 900.0);
/// Allowed pet study card custom width range in logical pixels.
pub const STUDY_CARD_WIDTH_RANGE: (u32, u32) = (220, 640);
/// Allowed pet study card custom height range in logical pixels.
pub const STUDY_CARD_HEIGHT_RANGE: (u32, u32) = (160, 720);

const LLM_TIMEOUT_SECS_RANGE: (u32, u32) = (1, 600);
const TTS_IDLE_UNLOAD_SECS_MAX: u32 = 24 * 60 * 60;
const WINDOW_SIZE_RANGE: (u32, u32) = (160, 8192);
const MAX_SHORTCUT_PARTS: usize = 5;
const MAX_SHORTCUT_PART_CHARS: usize = 32;
const MAX_VOICE_RULES: usize = 32;
const MAX_SCREEN_BLOCKED_KEYWORDS: usize = 64;
const MAX_SCREEN_BLOCKED_KEYWORD_CHARS: usize = 64;
const SCREEN_PEEK_INTERVAL_RANGE: (u32, u32) = (5, 120);
pub const SCREEN_PEEK_MAX_WIDTH_RANGE: (u32, u32) = (512, 1920);

pub const PERSONA_NAME_MAX_CHARS: usize = 24;
pub const PERSONA_READING_MAX_CHARS: usize = 40;
pub const PERSONA_FIRST_PERSON_MAX_CHARS: usize = 12;
pub const PERSONA_STYLE_MAX_CHARS: usize = 300;

pub(crate) fn is_kana(ch: char) -> bool {
    matches!(
        ch,
        '\u{3041}'..='\u{3096}' | '\u{309d}'..='\u{309f}' |
        '\u{30a1}'..='\u{30fa}' | '\u{30fc}'..='\u{30ff}'
    )
}

/// Check a reading for kana letters and the permitted separators.
pub fn is_pure_kana(text: &str) -> bool {
    let text = text.trim();
    text.chars().any(is_kana)
        && text
            .chars()
            .all(|ch| is_kana(ch) || matches!(ch, '・' | ' ' | '\u{3000}'))
}

static TEMP_FILE_SEQ: AtomicU64 = AtomicU64::new(0);

/// Resolves the canonical `config.json` path inside an app data directory.
pub fn config_path(app_data_dir: &Path) -> PathBuf {
    app_data_dir.join(CONFIG_FILE_NAME)
}

/// Returns a fresh default configuration (no I/O).
pub fn default_config() -> AppConfig {
    AppConfig::default()
}

/// Loads `config.json`, completing missing keys and enforcing validation.
///
/// Returns `CoreError::Config` for malformed JSON or invalid values so callers can surface a
/// precise message; use [`load_or_default`] when a missing file should silently yield defaults.
pub fn load(path: &Path) -> CoreResult<AppConfig> {
    let raw = fs::read_to_string(path)?;
    from_json_str(&raw)
}

/// Loads `config.json`, falling back to defaults only when the file does not exist.
pub fn load_or_default(path: &Path) -> CoreResult<AppConfig> {
    match load(path) {
        Ok(cfg) => Ok(cfg),
        Err(CoreError::Io(err)) if err.kind() == std::io::ErrorKind::NotFound => {
            Ok(default_config())
        }
        Err(err) => Err(err),
    }
}

/// Loads `config.json`, quarantining an unreadable/invalid file and returning defaults.
///
/// The broken file is renamed to `config.json.invalid-<unix_ms>` so user data is preserved for
/// post-mortem inspection. I/O failures (permissions, locked file) are still propagated.
pub fn load_or_recover(path: &Path) -> CoreResult<AppConfig> {
    match load(path) {
        Ok(cfg) => Ok(cfg),
        Err(CoreError::Io(err)) if err.kind() == std::io::ErrorKind::NotFound => {
            Ok(default_config())
        }
        Err(CoreError::Config(_)) => {
            quarantine(path)?;
            Ok(default_config())
        }
        Err(err) => Err(err),
    }
}

/// Normalizes and validates `cfg`, then atomically persists it as pretty JSON.
///
/// On validation failure the existing file is left untouched.
pub fn save(path: &Path, cfg: &AppConfig) -> CoreResult<()> {
    let mut normalized = cfg.clone();
    normalize(&mut normalized);
    validate(&normalized)?;

    let mut json = serde_json::to_string_pretty(&normalized)?;
    json.push('\n');
    atomic_write(path, json.as_bytes())
}

/// Parses a JSON document into a complete, normalized and validated [`AppConfig`].
pub fn from_json_str(raw: &str) -> CoreResult<AppConfig> {
    let value: Value = serde_json::from_str(raw)
        .map_err(|err| CoreError::Config(format!("failed to parse config JSON: {err}")))?;
    from_json_value(value)
}

#[cfg(test)]
#[test]
fn asr_provider_defaults_to_reazon_and_preserves_saved_choices() {
    use crate::dto::{AsrProviderMode, ReazonModelVariant};

    assert_eq!(
        default_config().asr.provider_mode,
        AsrProviderMode::ReazonSpeechLocal
    );
    assert_eq!(
        from_json_str(r#"{"asr":{"language":"ja"}}"#)
            .unwrap()
            .asr
            .provider_mode,
        AsrProviderMode::ReazonSpeechLocal
    );
    let legacy_config = from_json_str(r#"{"asr":{"backendPreference":"cuda"}}"#).unwrap();
    assert_eq!(legacy_config.asr.reazon_variant, ReazonModelVariant::Int8);
    assert!(legacy_config.asr.reazon_vad_enabled);
    let vad_disabled = from_json_str(r#"{"asr":{"reazonVadEnabled":false}}"#).unwrap();
    assert!(!vad_disabled.asr.reazon_vad_enabled);
    assert_eq!(
        serde_json::to_value(legacy_config).unwrap()["asr"]["backendPreference"],
        "cuda"
    );
    let fp32 = from_json_str(r#"{"asr":{"reazonVariant":"fp32"}}"#).unwrap();
    assert_eq!(fp32.asr.reazon_variant, ReazonModelVariant::Fp32);
    assert_eq!(
        serde_json::to_value(fp32).unwrap()["asr"]["reazonVariant"],
        "fp32"
    );
    for (serialized, mode) in [
        ("reazonSpeechLocal", AsrProviderMode::ReazonSpeechLocal),
        ("localWhisper", AsrProviderMode::LocalWhisper),
        ("cloudAi", AsrProviderMode::CloudAi),
    ] {
        let config =
            from_json_value(serde_json::json!({"asr": {"providerMode": serialized}})).unwrap();
        assert_eq!(config.asr.provider_mode, mode);
        assert_eq!(
            serde_json::to_value(config).unwrap()["asr"]["providerMode"],
            serialized
        );
    }
}

#[cfg(test)]
#[test]
fn auto_memory_extraction_defaults_off_and_round_trips() {
    assert!(!default_config().auto_extract_memory);
    assert!(
        !from_json_str(r#"{"schemaVersion": 2}"#)
            .unwrap()
            .auto_extract_memory
    );
    let explicit = from_json_str(r#"{"autoExtractMemory": true}"#).unwrap();
    assert!(explicit.auto_extract_memory);
    assert_eq!(
        serde_json::to_value(explicit).unwrap()["autoExtractMemory"],
        true
    );
}

/// Parses an already-decoded JSON value into a complete, normalized and validated [`AppConfig`].
pub fn from_json_value(value: Value) -> CoreResult<AppConfig> {
    if !value.is_object() {
        return Err(CoreError::Config(
            "config root must be a JSON object".to_string(),
        ));
    }
    let raw_schema_version = value
        .get("schemaVersion")
        .and_then(Value::as_u64)
        .and_then(|v| u32::try_from(v).ok());
    let has_onboarding = value.get("onboarding").is_some();
    let has_characters = value.get("characters").is_some();
    let mut completed = value;
    let mut defaults = serde_json::to_value(AppConfig::default())?;
    // Preserve the distinction between legacy configs and an explicit reuse choice.
    defaults["asr"]["cloudReuseLlm"] = Value::Null;
    defaults["screenPeek"]["visionReuseLlm"] = Value::Null;
    fill_missing(&mut completed, &defaults);
    sanitize_legacy_fields(&mut completed, &defaults);

    let mut cfg: AppConfig = serde_json::from_value(completed)
        .map_err(|err| CoreError::Config(format!("invalid config values: {err}")))?;
    if !has_characters || cfg.characters.is_empty() {
        cfg.characters = vec![crate::dto::CharacterProfile::from_config(&cfg)];
        cfg.active_character_id = crate::dto::DEFAULT_CHARACTER_ID.to_owned();
    }
    if !has_characters && cfg.global_bubble_theme.is_none() {
        let migrated = crate::dto::CharacterBubbleThemeOverride::from(&cfg.pet_ui.bubble);
        if migrated != crate::dto::CharacterBubbleThemeOverride::default() {
            cfg.global_bubble_theme = Some(migrated);
        }
    }
    let saved_voice = crate::dto::CharacterProfile::from_config(&cfg).tts;
    if let Some(active) = cfg.characters.iter_mut().find(|item| item.id == cfg.active_character_id) {
        if active.tts.cloud_voice_mode.is_none() {
            active.tts = saved_voice;
        }
    }
    if !has_onboarding
        && (!cfg.llm.api_key.trim().is_empty()
            || cfg
                .tts
                .aivis
                .engine_dir
                .as_deref()
                .is_some_and(|dir| !dir.trim().is_empty())
            || cfg.tts.mode != TtsProviderMode::VoicevoxBuiltin
            || cfg.asr.provider_mode != AsrProviderMode::ReazonSpeechLocal)
    {
        cfg.onboarding.status = OnboardingStatus::Completed;
    }
    if matches!(raw_schema_version, Some(1)) {
        cfg.pet_ui.menu.show_scene_button = false;
    }
    if raw_schema_version.unwrap_or(0) < 3 {
        if cfg.tts.idle_unload_secs == 300 {
            cfg.tts.idle_unload_secs = 0;
        }
        cfg.tts.preload_on_startup = true;
    }
    normalize(&mut cfg);
    validate(&cfg)?;
    Ok(cfg)
}

/// Trims strings, upgrades the schema version, and de-duplicates list-ish fields.
///
/// This is intentionally forgiving (whitespace/dedup), while range violations stay fatal in
/// [`validate`] so users get an actionable error instead of silent clamping.
pub fn normalize(cfg: &mut AppConfig) {
    let offset = &mut cfg.pet_ui.menu.compact_offset_y;
    *offset = if offset.is_finite() {
        offset.clamp(0.0, 2000.0)
    } else {
        0.0
    };
    normalize_optional_string(&mut cfg.voice_commands.smtc_target_aumid);
    for binding in &mut cfg.voice_commands.bindings {
        trim_in_place(&mut binding.id);
        trim_in_place(&mut binding.label);
        match &mut binding.action {
            crate::commands::VoiceCommandAction::SetExpression { expression } => {
                trim_in_place(expression);
            }
            crate::commands::VoiceCommandAction::PlayMotion { group } => {
                trim_in_place(group);
            }
            _ => {}
        }
        for alias in &mut binding.aliases {
            trim_in_place(alias);
        }
    }
    if cfg.schema_version < CONFIG_SCHEMA_VERSION {
        cfg.schema_version = CONFIG_SCHEMA_VERSION;
    }

    let persona = &mut cfg.persona;
    trim_in_place(&mut persona.name);
    trim_in_place(&mut persona.reading_kana);
    trim_in_place(&mut persona.first_person_ja);
    persona
        .style_prompt
        .retain(|ch| ch == '\n' || !ch.is_control());
    trim_in_place(&mut persona.style_prompt);
    if persona.reading_kana.is_empty() && is_pure_kana(&persona.name) {
        persona.reading_kana.clone_from(&persona.name);
    }
    if persona.first_person_ja.is_empty() {
        persona.first_person_ja = "私".to_owned();
    }

    for character in &mut cfg.characters {
        character.tts.cloud_voice_mode.get_or_insert_with(|| {
            crate::dto::CloudVoiceMode::infer(character.tts.cloud_model.as_deref(), character.tts.cloud_voice.as_deref())
        });
        let persona = &mut character.persona;
        trim_in_place(&mut persona.name);
        trim_in_place(&mut persona.reading_kana);
        trim_in_place(&mut persona.first_person_ja);
        persona
            .style_prompt
            .retain(|ch| ch == '\n' || !ch.is_control());
        trim_in_place(&mut persona.style_prompt);
        if persona.reading_kana.is_empty() && is_pure_kana(&persona.name) {
            persona.reading_kana.clone_from(&persona.name);
        }
        if persona.first_person_ja.is_empty() {
            persona.first_person_ja = "私".to_owned();
        }
        normalize_optional_string(&mut character.greeting_ja);
        normalize_optional_string(&mut character.greeting_zh);
        normalize_optional_string(&mut character.user_nickname_override);
        normalize_optional_string(&mut character.avatar.live2d_model_path);
        normalize_optional_string(&mut character.tts.external_url);
        character.wake.wake_words =
            normalize_list(character.wake.wake_words.iter().map(String::as_str));
        character.wake.wake_replies =
            normalize_list(character.wake.wake_replies.iter().map(String::as_str));
        if let Some(theme) = &mut character.bubble_theme {
            normalize_optional_hex_color(&mut theme.custom_bg_color);
            normalize_optional_hex_color(&mut theme.custom_jp_color);
            normalize_optional_hex_color(&mut theme.custom_example_color);
            normalize_optional_hex_color(&mut theme.custom_zh_color);
        }
    }
    if let Some(theme) = &mut cfg.global_bubble_theme {
        normalize_optional_hex_color(&mut theme.custom_bg_color);
        normalize_optional_hex_color(&mut theme.custom_jp_color);
        normalize_optional_hex_color(&mut theme.custom_example_color);
        normalize_optional_hex_color(&mut theme.custom_zh_color);
    }

    trim_in_place(&mut cfg.llm.base_url);
    trim_in_place(&mut cfg.llm.api_key);
    trim_in_place(&mut cfg.llm.model);

    trim_in_place(&mut cfg.tts.vvm_file);
    normalize_optional_string(&mut cfg.tts.external_url);
    normalize_optional_string(&mut cfg.tts.aivis.engine_dir);
    normalize_optional_string(&mut cfg.tts.aivis.cuda_engine_dir);
    normalize_optional_string(&mut cfg.tts.cloud_base_url);
    normalize_optional_string(&mut cfg.tts.cloud_api_key);
    normalize_optional_string(&mut cfg.tts.cloud_model);
    normalize_optional_string(&mut cfg.tts.cloud_voice);
    normalize_optional_string(&mut cfg.tts.cloud_clone_target_model);
    if let Some(profile) = &mut cfg.tts.cloud_inactive_voice {
        normalize_optional_string(&mut profile.cloud_base_url);
        normalize_optional_string(&mut profile.cloud_api_key);
        normalize_optional_string(&mut profile.cloud_model);
        normalize_optional_string(&mut profile.cloud_voice);
    }
    for rule in &mut cfg.tts.voice_rules {
        normalize_optional_string(&mut rule.mode);
        normalize_optional_string(&mut rule.scene_id);
        normalize_optional_string(&mut rule.emotion);
        normalize_optional_string(&mut rule.cloud_voice);
        normalize_optional_string(&mut rule.emotion_hint);
    }

    trim_in_place(&mut cfg.asr.model_id);
    trim_in_place(&mut cfg.asr.language);
    cfg.asr.language = cfg.asr.language.to_ascii_lowercase();
    normalize_optional_string(&mut cfg.asr.cloud_base_url);
    normalize_optional_string(&mut cfg.asr.cloud_api_key);
    normalize_optional_string(&mut cfg.asr.cloud_model);
    cfg.asr.cloud_reuse_llm = Some(cfg.asr.reuses_llm());

    normalize_optional_string(&mut cfg.avatar.live2d_model_path);
    normalize_optional_string(&mut cfg.avatar.cubism_core_path);

    normalize_optional_hex_color(&mut cfg.pet_ui.bubble.custom_bg_color);
    normalize_optional_hex_color(&mut cfg.pet_ui.bubble.custom_jp_color);
    normalize_optional_hex_color(&mut cfg.pet_ui.bubble.custom_example_color);
    normalize_optional_hex_color(&mut cfg.pet_ui.bubble.custom_zh_color);
    let bubble = &mut cfg.pet_ui.bubble;
    bubble.frosted_glass_blur_px = bubble.frosted_glass_blur_px.min(20);
    let defaults = crate::dto::CardBackgroundSlot::default();
    for slot in bubble.background_slots_mut() {
        slot.focus_x = clamp_background_value(slot.focus_x, 100.0, defaults.focus_x);
        slot.focus_y = clamp_background_value(slot.focus_y, 100.0, defaults.focus_y);
        slot.scrim_opacity = clamp_background_value(slot.scrim_opacity, 0.92, defaults.scrim_opacity);
    }

    trim_in_place(&mut cfg.shortcuts.push_to_talk);
    trim_in_place(&mut cfg.shortcuts.toggle_pet);
    trim_in_place(&mut cfg.shortcuts.open_settings);
    trim_in_place(&mut cfg.shortcuts.toggle_continuous_chat);
    trim_in_place(&mut cfg.shortcuts.toggle_hard_mute);
    trim_in_place(&mut cfg.shortcuts.hover_push_to_talk_key);

    normalize_optional_string(&mut cfg.network.github_proxy_prefix);
    normalize_optional_string(&mut cfg.network.http_proxy);

    normalize_optional_string(&mut cfg.screen_peek.vision_base_url);
    normalize_optional_string(&mut cfg.screen_peek.vision_api_key);
    normalize_optional_string(&mut cfg.screen_peek.vision_model);
    cfg.screen_peek.vision_reuse_llm = Some(cfg.screen_peek.reuses_llm());
    cfg.screen_peek.blocked_window_keywords = normalize_list(
        cfg.screen_peek
            .blocked_window_keywords
            .iter()
            .map(String::as_str),
    );
}

/// Full semantic validation of a configuration value.
pub fn validate(cfg: &AppConfig) -> CoreResult<()> {
    crate::wake::validate_wake_word_config(&cfg.wake_word, &cfg.persona.reading_kana)?;
    crate::commands::validate_voice_commands(&cfg.voice_commands)?;
    if cfg.schema_version == 0 {
        return Err(CoreError::Config("schemaVersion must be >= 1".to_string()));
    }
    if cfg.schema_version > CONFIG_SCHEMA_VERSION {
        return Err(CoreError::Config(format!(
            "schemaVersion {} is newer than the supported version {CONFIG_SCHEMA_VERSION}",
            cfg.schema_version
        )));
    }
    if cfg.characters.is_empty() || cfg.characters.len() > 64 {
        return Err(CoreError::Config(
            "characters must contain between 1 and 64 profiles".into(),
        ));
    }
    let mut ids = std::collections::HashSet::new();
    for character in &cfg.characters {
        if character.id.is_empty()
            || character.id.len() > 64
            || !character
                .id
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'-'))
            || !ids.insert(character.id.as_str())
        {
            return Err(CoreError::Config("角色 ID 无效或重复".into()));
        }
        let persona = &character.persona;
        if !is_pure_kana(&persona.name) && !is_pure_kana(&persona.reading_kana) {
            return Err(CoreError::Config(format!(
                "角色 {} 的名字必须填写纯假名日语读音",
                character.id
            )));
        }
        if !persona.reading_kana.is_empty() && !is_pure_kana(&persona.reading_kana) {
            return Err(CoreError::Config(format!(
                "角色 {} 的日语读音必须是纯假名",
                character.id
            )));
        }
        if persona.style_prompt.chars().count() > PERSONA_STYLE_MAX_CHARS {
            return Err(CoreError::Config(format!(
                "角色 {} 的性格描述最多 {} 字",
                character.id, PERSONA_STYLE_MAX_CHARS
            )));
        }
        if persona.name.trim().is_empty()
            || persona.name.chars().count() > PERSONA_NAME_MAX_CHARS
            || persona.first_person_ja.trim().is_empty()
            || persona.first_person_ja.chars().count() > PERSONA_FIRST_PERSON_MAX_CHARS
        {
            return Err(CoreError::Config(format!(
                "角色 {} 的人设字段无效",
                character.id
            )));
        }
        validate_range_f32(
            "character.avatar.scale",
            character.avatar.scale,
            AVATAR_SCALE_RANGE,
        )?;
        validate_range_f32(
            "character.avatar.offsetY",
            character.avatar.offset_y,
            AVATAR_OFFSET_Y_RANGE,
        )?;
        if character.wake.wake_replies.len() > 16
            || character.wake.wake_words.len() > 32
            || character
                .wake
                .wake_words
                .iter()
                .any(|word| !is_pure_kana(word) || word.chars().count() > 40)
            || character
                .wake
                .wake_replies
                .iter()
                .any(|reply| reply.chars().count() > 16)
        {
            return Err(CoreError::Config(format!(
                "角色 {} 的唤醒词或应答超出长度限制",
                character.id
            )));
        }
    }
    if !ids.contains(cfg.active_character_id.as_str()) {
        return Err(CoreError::Config(
            "activeCharacterId must reference an existing character".into(),
        ));
    }

    let persona = &cfg.persona;
    if persona.name.trim().is_empty() || persona.name.chars().count() > PERSONA_NAME_MAX_CHARS {
        return Err(CoreError::Config(format!(
            "角色名字不能为空，且最多 {PERSONA_NAME_MAX_CHARS} 字"
        )));
    }
    let reading_is_kana = is_pure_kana(&persona.reading_kana);
    if !is_pure_kana(&persona.name) && !reading_is_kana {
        return Err(CoreError::Config(
            "角色名包含非假名字符时，必须填写纯假名日语读音（平假名或片假名）".into(),
        ));
    }
    if !persona.reading_kana.is_empty()
        && (!reading_is_kana || persona.reading_kana.chars().count() > PERSONA_READING_MAX_CHARS)
    {
        return Err(CoreError::Config(format!(
            "日语读音必须是纯假名（平假名或片假名），且最多 {PERSONA_READING_MAX_CHARS} 字"
        )));
    }
    if persona.first_person_ja.trim().is_empty()
        || persona.first_person_ja.chars().count() > PERSONA_FIRST_PERSON_MAX_CHARS
    {
        return Err(CoreError::Config(format!(
            "日语自称不能为空，且最多 {PERSONA_FIRST_PERSON_MAX_CHARS} 字"
        )));
    }
    if persona.style_prompt.chars().count() > PERSONA_STYLE_MAX_CHARS {
        return Err(CoreError::Config(format!(
            "性格与说话风格最多 {PERSONA_STYLE_MAX_CHARS} 字"
        )));
    }

    validate_http_url("llm.baseUrl", &cfg.llm.base_url)?;
    validate_non_empty("llm.model", &cfg.llm.model)?;
    validate_range_f32(
        "llm.temperature",
        cfg.llm.temperature,
        LLM_TEMPERATURE_RANGE,
    )?;
    validate_range_u32(
        "llm.timeoutSecs",
        cfg.llm.timeout_secs,
        LLM_TIMEOUT_SECS_RANGE,
    )?;

    validate_range_f32("tts.speedScale", cfg.tts.speed_scale, TTS_SPEED_SCALE_RANGE)?;
    validate_range_f32("tts.pitchScale", cfg.tts.pitch_scale, TTS_PITCH_SCALE_RANGE)?;
    validate_range_f32("tts.cloudPitchScale", cfg.tts.cloud_pitch_scale, (0.5, 2.0))?;
    validate_range_f32(
        "tts.cloudSteadyPaceTargetMoraPerSec",
        cfg.tts.cloud_steady_pace_target_mora_per_sec,
        (5.0, 8.5),
    )?;
    validate_optional_range_f32("tts.cloudMaxSpeedScale", cfg.tts.cloud_max_speed_scale, (0.5, 1.5))?;
    validate_range_f32(
        "tts.intonationScale",
        cfg.tts.intonation_scale,
        TTS_INTONATION_SCALE_RANGE,
    )?;
    validate_range_f32(
        "tts.volumeScale",
        cfg.tts.volume_scale,
        TTS_VOLUME_SCALE_RANGE,
    )?;
    if cfg.tts.idle_unload_secs > TTS_IDLE_UNLOAD_SECS_MAX {
        return Err(CoreError::Config(format!(
            "tts.idleUnloadSecs must be <= {TTS_IDLE_UNLOAD_SECS_MAX}, got {}",
            cfg.tts.idle_unload_secs
        )));
    }
    if cfg.tts.mode == TtsProviderMode::VoicevoxBuiltin {
        validate_non_empty("tts.vvmFile", &cfg.tts.vvm_file)?;
    }
    if let Some(url) = cfg.tts.cloud_base_url.as_deref() {
        validate_http_url("tts.cloudBaseUrl", url)?;
    }
    if let Some(url) = cfg.tts.cloud_inactive_voice.as_ref().and_then(|profile| profile.cloud_base_url.as_deref()) {
        validate_http_url("tts.cloudInactiveVoice.cloudBaseUrl", url)?;
    }
    if cfg.tts.voice_rules.len() > MAX_VOICE_RULES {
        return Err(CoreError::Config(format!(
            "tts.voiceRules must contain at most {MAX_VOICE_RULES} entries"
        )));
    }
    for (index, rule) in cfg.tts.voice_rules.iter().enumerate() {
        let prefix = format!("tts.voiceRules[{index}]");
        for (field, value) in [
            ("mode", rule.mode.as_deref()),
            ("sceneId", rule.scene_id.as_deref()),
            ("emotion", rule.emotion.as_deref()),
            ("cloudVoice", rule.cloud_voice.as_deref()),
            ("emotionHint", rule.emotion_hint.as_deref()),
        ] {
            if let Some(value) = value {
                validate_non_empty(&format!("{prefix}.{field}"), value)?;
            }
        }
        validate_optional_range_f32(
            &format!("{prefix}.speedScale"),
            rule.speed_scale,
            TTS_SPEED_SCALE_RANGE,
        )?;
        validate_optional_range_f32(
            &format!("{prefix}.pitchScale"),
            rule.pitch_scale,
            TTS_PITCH_SCALE_RANGE,
        )?;
        validate_optional_range_f32(
            &format!("{prefix}.intonationScale"),
            rule.intonation_scale,
            TTS_INTONATION_SCALE_RANGE,
        )?;
    }
    if let Some(url) = cfg.tts.external_url.as_deref() {
        validate_http_url("tts.externalUrl", url)?;
    }
    if cfg.tts.aivis.port == 0 {
        return Err(CoreError::Config(
            "tts.aivis.port must be greater than zero".into(),
        ));
    }
    if cfg.tts.mode == TtsProviderMode::ExternalHttp && cfg.tts.external_url.is_none() {
        return Err(CoreError::Config(
            "tts.externalUrl is required when tts.mode is externalHttp".to_string(),
        ));
    }

    validate_non_empty("asr.modelId", &cfg.asr.model_id)?;
    validate_non_empty("asr.language", &cfg.asr.language)?;
    if cfg.asr.language.chars().count() > 16 {
        return Err(CoreError::Config(
            "asr.language must be at most 16 characters".to_string(),
        ));
    }
    if let Some(url) = cfg.asr.cloud_base_url.as_deref() {
        validate_http_url("asr.cloudBaseUrl", url)?;
    }

    validate_range_u32(
        "mic.releaseAfterSecs",
        cfg.mic.release_after_secs,
        MIC_RELEASE_AFTER_SECS_RANGE,
    )?;

    validate_range_f32("avatar.scale", cfg.avatar.scale, AVATAR_SCALE_RANGE)?;
    validate_range_f32("avatar.offsetY", cfg.avatar.offset_y, AVATAR_OFFSET_Y_RANGE)?;
    if cfg.avatar.mode == AvatarMode::Live2d {
        validate_non_empty(
            "avatar.live2dModelPath",
            cfg.avatar.live2d_model_path.as_deref().unwrap_or_default(),
        )?;
        validate_non_empty(
            "avatar.cubismCorePath",
            cfg.avatar.cubism_core_path.as_deref().unwrap_or_default(),
        )?;
    }

    validate_range_u32("window.petWidth", cfg.window.pet_width, WINDOW_SIZE_RANGE)?;
    validate_range_u32("window.petHeight", cfg.window.pet_height, WINDOW_SIZE_RANGE)?;

    validate_range_f32(
        "petUi.bubble.offsetY",
        cfg.pet_ui.bubble.offset_y,
        BUBBLE_OFFSET_Y_RANGE,
    )?;
    validate_range_f32(
        "petUi.bubble.scale",
        cfg.pet_ui.bubble.scale,
        BUBBLE_SCALE_RANGE,
    )?;
    validate_range_u32(
        "petUi.bubble.width",
        cfg.pet_ui.bubble.width,
        BUBBLE_WIDTH_RANGE,
    )?;
    validate_range_u32(
        "petUi.bubble.height",
        cfg.pet_ui.bubble.height,
        BUBBLE_HEIGHT_RANGE,
    )?;
    validate_range_f32(
        "petUi.bubble.opacity",
        cfg.pet_ui.bubble.opacity,
        BUBBLE_OPACITY_RANGE,
    )?;
    validate_range_u32(
        "petUi.bubble.fontSizePx",
        cfg.pet_ui.bubble.font_size_px,
        BUBBLE_FONT_SIZE_PX_RANGE,
    )?;
    validate_range_u32(
        "petUi.bubble.autoHideSecs",
        cfg.pet_ui.bubble.auto_hide_secs,
        BUBBLE_AUTO_HIDE_SECS_RANGE,
    )?;
    validate_range_u32(
        "petUi.bubble.touchAutoHideSecs",
        cfg.pet_ui.bubble.touch_auto_hide_secs,
        BUBBLE_TOUCH_AUTO_HIDE_SECS_RANGE,
    )?;
    validate_range_u32(
        "petUi.touchCooldownSecs",
        cfg.pet_ui.touch_cooldown_secs,
        TOUCH_COOLDOWN_SECS_RANGE,
    )?;
    validate_range_f32(
        "petUi.studyCardOffsetY",
        cfg.pet_ui.study_card_offset_y,
        STUDY_CARD_OFFSET_Y_RANGE,
    )?;
    if let Some(width) = cfg.pet_ui.study_card_width {
        validate_range_u32("petUi.studyCardWidth", width, STUDY_CARD_WIDTH_RANGE)?;
    }
    if let Some(height) = cfg.pet_ui.study_card_height {
        validate_range_u32("petUi.studyCardHeight", height, STUDY_CARD_HEIGHT_RANGE)?;
    }
    validate_optional_hex_color(
        "petUi.bubble.customBgColor",
        cfg.pet_ui.bubble.custom_bg_color.as_deref(),
    )?;
    validate_optional_hex_color(
        "petUi.bubble.customJpColor",
        cfg.pet_ui.bubble.custom_jp_color.as_deref(),
    )?;
    validate_optional_hex_color(
        "petUi.bubble.customExampleColor",
        cfg.pet_ui.bubble.custom_example_color.as_deref(),
    )?;
    validate_optional_hex_color(
        "petUi.bubble.customZhColor",
        cfg.pet_ui.bubble.custom_zh_color.as_deref(),
    )?;

    validate_range_u32(
        "voiceSession.idleExitSecs",
        cfg.voice_session.idle_exit_secs,
        (15, 600),
    )?;
    validate_range_u32(
        "voiceSession.echoCooldownMs",
        cfg.voice_session.echo_cooldown_ms,
        (320, 600),
    )?;
    validate_shortcut(
        "shortcuts.toggleContinuousChat",
        &cfg.shortcuts.toggle_continuous_chat,
    )?;
    validate_shortcut("shortcuts.toggleHardMute", &cfg.shortcuts.toggle_hard_mute)?;
    validate_shortcut("shortcuts.pushToTalk", &cfg.shortcuts.push_to_talk)?;
    validate_shortcut("shortcuts.togglePet", &cfg.shortcuts.toggle_pet)?;
    validate_shortcut("shortcuts.openSettings", &cfg.shortcuts.open_settings)?;
    validate_shortcut(
        "shortcuts.hoverPushToTalkKey",
        &cfg.shortcuts.hover_push_to_talk_key,
    )?;

    if let Some(prefix) = cfg.network.github_proxy_prefix.as_deref() {
        validate_http_url("network.githubProxyPrefix", prefix)?;
    }
    if let Some(proxy) = cfg.network.http_proxy.as_deref() {
        validate_http_url("network.httpProxy", proxy)?;
    }

    validate_range_u32(
        "screenPeek.autoIntervalMins",
        cfg.screen_peek.auto_interval_mins,
        SCREEN_PEEK_INTERVAL_RANGE,
    )?;
    validate_range_u32(
        "screenPeek.maxImageWidth",
        cfg.screen_peek.max_image_width,
        SCREEN_PEEK_MAX_WIDTH_RANGE,
    )?;
    if let Some(url) = cfg.screen_peek.vision_base_url.as_deref() {
        validate_http_url("screenPeek.visionBaseUrl", url)?;
    }
    if cfg.screen_peek.blocked_window_keywords.len() > MAX_SCREEN_BLOCKED_KEYWORDS {
        return Err(CoreError::Config(format!(
            "screenPeek.blockedWindowKeywords must contain at most {MAX_SCREEN_BLOCKED_KEYWORDS} entries"
        )));
    }
    for keyword in &cfg.screen_peek.blocked_window_keywords {
        validate_non_empty("screenPeek.blockedWindowKeywords[]", keyword)?;
        if keyword.chars().count() > MAX_SCREEN_BLOCKED_KEYWORD_CHARS {
            return Err(CoreError::Config(format!(
                "screenPeek.blockedWindowKeywords entries must be at most {MAX_SCREEN_BLOCKED_KEYWORD_CHARS} characters"
            )));
        }
    }

    Ok(())
}

// ============================================================================
// Internal helpers
// ============================================================================

/// Recursively copies values from `source` into `target`, filling only absent/null slots.
fn fill_missing(target: &mut Value, source: &Value) {
    let (Value::Object(target_map), Value::Object(source_map)) = (target, source) else {
        return;
    };
    for (key, source_value) in source_map {
        match target_map.get_mut(key) {
            None => {
                target_map.insert(key.clone(), source_value.clone());
            }
            Some(target_value) => {
                if target_value.is_null() && !source_value.is_null() {
                    *target_value = source_value.clone();
                } else {
                    fill_missing(target_value, source_value);
                }
            }
        }
    }
}

// These legacy fields remain on disk for compatibility. Repair only their individual values.
fn sanitize_legacy_fields(completed: &mut Value, defaults: &Value) {
    if let Some(model_id) = completed
        .get_mut("asr")
        .and_then(|asr| asr.get_mut("modelId"))
        .filter(|id| id.as_str().is_none_or(|id| id.trim().is_empty()))
    {
        *model_id = defaults["asr"]["modelId"].clone();
    }
    let (min, max) = WINDOW_SIZE_RANGE;
    for key in ["petWidth", "petHeight"] {
        if let Some(size) = completed
            .get_mut("window")
            .and_then(|window| window.get_mut(key))
        {
            *size = match size.as_u64() {
                Some(value) if value > 0 => {
                    Value::from(value.clamp(u64::from(min), u64::from(max)))
                }
                _ => defaults["window"][key].clone(),
            };
        }
    }
}

fn trim_in_place(value: &mut String) {
    if value.trim().len() != value.len() {
        *value = value.trim().to_string();
    }
}

fn clamp_background_value(value: f32, max: f32, default: f32) -> f32 {
    if value.is_nan() {
        default
    } else {
        value.clamp(0.0, max)
    }
}

fn normalize_optional_string(value: &mut Option<String>) {
    if let Some(inner) = value {
        trim_in_place(inner);
        if inner.is_empty() {
            *value = None;
        }
    }
}

fn normalize_optional_hex_color(value: &mut Option<String>) {
    normalize_optional_string(value);
    if let Some(inner) = value {
        *inner = inner.to_ascii_lowercase();
    }
}

fn validate_optional_hex_color(field: &str, value: Option<&str>) -> CoreResult<()> {
    let Some(raw) = value else {
        return Ok(());
    };
    let bytes = raw.as_bytes();
    let valid =
        bytes.len() == 7 && bytes[0] == b'#' && bytes[1..].iter().all(|b| b.is_ascii_hexdigit());
    if !valid {
        return Err(CoreError::Config(format!(
            "{field} must be a 6-digit hex color like #2f2622, got {raw:?}"
        )));
    }
    Ok(())
}

fn normalize_list<'a>(items: impl Iterator<Item = &'a str>) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for item in items {
        let trimmed = item.trim();
        if trimmed.is_empty() || out.iter().any(|existing| existing == trimmed) {
            continue;
        }
        out.push(trimmed.to_string());
    }
    out
}

fn validate_non_empty(field: &str, value: &str) -> CoreResult<()> {
    if value.trim().is_empty() {
        return Err(CoreError::Config(format!("{field} must not be empty")));
    }
    if value.chars().any(char::is_control) {
        return Err(CoreError::Config(format!(
            "{field} must not contain control characters"
        )));
    }
    Ok(())
}

fn validate_range_f32(field: &str, value: f32, (min, max): (f32, f32)) -> CoreResult<()> {
    if !value.is_finite() || !(min..=max).contains(&value) {
        return Err(CoreError::Config(format!(
            "{field} must be a finite number within {min}..={max}, got {value}"
        )));
    }
    Ok(())
}

fn validate_range_u32(field: &str, value: u32, (min, max): (u32, u32)) -> CoreResult<()> {
    if !(min..=max).contains(&value) {
        return Err(CoreError::Config(format!(
            "{field} must be within {min}..={max}, got {value}"
        )));
    }
    Ok(())
}

fn validate_optional_range_f32(
    field: &str,
    value: Option<f32>,
    range: (f32, f32),
) -> CoreResult<()> {
    if let Some(value) = value {
        validate_range_f32(field, value, range)?;
    }
    Ok(())
}

/// Validates an absolute HTTP(S) URL without accepting parser repairs of the authority.
fn validate_http_url(field: &str, raw: &str) -> CoreResult<()> {
    let value = raw.trim();
    let invalid = || CoreError::Config(format!("{field} must be a valid absolute http(s) URL"));
    let (scheme, rest) = value.split_once("://").ok_or_else(invalid)?;
    if !(scheme.eq_ignore_ascii_case("http") || scheme.eq_ignore_ascii_case("https"))
        || value.contains('\\')
        || value.chars().any(|c| c.is_whitespace() || c.is_control())
    {
        return Err(invalid());
    }

    let authority = rest.split(['/', '?', '#']).next().unwrap_or_default();
    let host_port = authority.rsplit('@').next().unwrap_or_default();
    if host_port.is_empty() || host_port.ends_with(':') {
        return Err(invalid());
    }

    // Use the same host/IPv6/port parsing rules as HTTP clients. Do not include raw URLs
    // in validation errors: proxy URLs may contain credentials.
    let parsed = url::Url::parse(value).map_err(|_| invalid())?;
    if !parsed.has_host() || parsed.port() == Some(0) {
        return Err(invalid());
    }
    Ok(())
}

/// Validates a shortcut string such as `Alt+Shift+P`; empty means "disabled".
fn validate_shortcut(field: &str, raw: &str) -> CoreResult<()> {
    let value = raw.trim();
    if value.is_empty() {
        return Ok(());
    }
    let parts: Vec<&str> = value.split('+').map(str::trim).collect();
    if parts.len() > MAX_SHORTCUT_PARTS {
        return Err(CoreError::Config(format!(
            "{field} must contain at most {MAX_SHORTCUT_PARTS} '+'-separated parts, got {value:?}"
        )));
    }
    for part in parts {
        if part.is_empty() {
            return Err(CoreError::Config(format!(
                "{field} contains an empty key segment in {value:?}"
            )));
        }
        if part.chars().count() > MAX_SHORTCUT_PART_CHARS {
            return Err(CoreError::Config(format!(
                "{field} key segment {part:?} is longer than {MAX_SHORTCUT_PART_CHARS} characters"
            )));
        }
        if part.chars().any(|c| c.is_whitespace() || c.is_control()) {
            return Err(CoreError::Config(format!(
                "{field} key segment {part:?} must not contain whitespace"
            )));
        }
    }
    Ok(())
}

fn now_ms() -> i64 {
    use std::time::{SystemTime, UNIX_EPOCH};
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

/// Builds a unique sibling temp path so concurrent writers never collide.
fn temp_path_for(target: &Path) -> PathBuf {
    let file_name = target
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or(CONFIG_FILE_NAME);
    let seq = TEMP_FILE_SEQ.fetch_add(1, Ordering::Relaxed);
    target.with_file_name(format!(".{file_name}.tmp-{}-{seq}", std::process::id()))
}

/// Writes `bytes` to `path` via temp-file + rename with fsync.
fn atomic_write(path: &Path, bytes: &[u8]) -> CoreResult<()> {
    let parent = path
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .map_or_else(|| PathBuf::from("."), Path::to_path_buf);
    fs::create_dir_all(&parent)?;

    let mut temp_path = None;
    for _ in 0..16 {
        let candidate = temp_path_for(path);
        match OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&candidate)
        {
            Ok(mut file) => {
                let write_result = file
                    .write_all(bytes)
                    .and_then(|()| file.flush())
                    .and_then(|()| file.sync_all());
                drop(file);
                if let Err(err) = write_result {
                    let _ = fs::remove_file(&candidate);
                    return Err(CoreError::Io(err));
                }
                temp_path = Some(candidate);
                break;
            }
            Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(err) => return Err(CoreError::Io(err)),
        }
    }

    let temp_path = temp_path.ok_or_else(|| {
        CoreError::Config("could not allocate a temporary config file".to_string())
    })?;

    if let Err(err) = fs::rename(&temp_path, path) {
        let _ = fs::remove_file(&temp_path);
        return Err(CoreError::Io(err));
    }
    sync_parent(&parent)?;
    Ok(())
}

#[cfg(unix)]
fn sync_parent(dir: &Path) -> CoreResult<()> {
    let handle = fs::File::open(dir)?;
    handle.sync_all()?;
    Ok(())
}

#[cfg(not(unix))]
fn sync_parent(_dir: &Path) -> CoreResult<()> {
    // Windows cannot fsync a directory handle through std; the rename itself is atomic.
    Ok(())
}

fn quarantine(path: &Path) -> CoreResult<PathBuf> {
    let file_name = path
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or(CONFIG_FILE_NAME);
    let backup = path.with_file_name(format!("{file_name}.invalid-{}", now_ms()));
    fs::rename(path, &backup)?;
    Ok(backup)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::TempDir;

    fn sample_config() -> AppConfig {
        let mut cfg = AppConfig::default();
        cfg.llm.api_key = "sk-test".to_string();
        cfg.llm.model = "gpt-4o".to_string();
        cfg.tts.speed_scale = 1.25;
        cfg.screen_peek.blocked_window_keywords = vec!["private".into(), "notes".into()];
        cfg.window.pet_width = 500;
        cfg
    }

    fn assert_config_eq(actual: &AppConfig, expected: &AppConfig) {
        assert_eq!(
            serde_json::to_value(actual).unwrap(),
            serde_json::to_value(expected).unwrap()
        );
    }

    #[test]
    fn compact_toolbar_offset_defaults_round_trips_and_is_normalized() -> CoreResult<()> {
        let mut cfg = from_json_str(r#"{"petUi":{"menu":{"collapsed":true}}}"#)?;
        assert!(cfg.pet_ui.menu.collapsed);
        assert_eq!(cfg.pet_ui.menu.compact_offset_y, 0.0);
        cfg.pet_ui.menu.compact_offset_y = 126.5;
        let restored = from_json_str(&serde_json::to_string(&cfg)?)?;
        assert!(restored.pet_ui.menu.collapsed);
        assert_eq!(restored.pet_ui.menu.compact_offset_y, 126.5);
        assert_eq!(
            from_json_str(r#"{"petUi":{"menu":{"compactOffsetY":-5}}}"#)?
                .pet_ui
                .menu
                .compact_offset_y,
            0.0
        );
        for (input, expected) in [(f32::NAN, 0.0), (f32::INFINITY, 0.0), (2500.0, 2000.0)] {
            cfg.pet_ui.menu.compact_offset_y = input;
            normalize(&mut cfg);
            assert_eq!(cfg.pet_ui.menu.compact_offset_y, expected);
        }
        Ok(())
    }

    #[test]
    fn legacy_provider_settings_infer_reuse_and_preserve_explicit_choices() {
        let mut cfg = from_json_str(r#"{
            "llm":{"baseUrl":"https://main.example/v1","apiKey":"fixture-main"},
            "asr":{"cloudBaseUrl":"https://asr.example","cloudApiKey":"fixture-asr","cloudModel":"asr-test"},
            "screenPeek":{"visionBaseUrl":"https://vision.example","visionApiKey":"fixture-vision","visionModel":"vision-test","visionReasoningEffort":"low"}
        }"#).unwrap();
        assert_eq!(cfg.asr.cloud_reuse_llm, Some(false));
        assert_eq!(cfg.screen_peek.vision_reuse_llm, Some(false));
        let blank = from_json_str(r#"{"asr":{"cloudBaseUrl":" "},"screenPeek":{"visionApiKey":" "}}"#).unwrap();
        assert_eq!(blank.asr.cloud_reuse_llm, Some(true));
        assert_eq!(blank.screen_peek.vision_reuse_llm, Some(true));
        for vision in [
            serde_json::json!({"visionModel": "vision-test"}),
            serde_json::json!({"visionReasoningEffort": "low"}),
            serde_json::json!({"visionApiKey": "fixture-vision"}),
        ] {
            let migrated = from_json_value(serde_json::json!({"screenPeek": vision})).unwrap();
            assert_eq!(migrated.screen_peek.vision_reuse_llm, Some(false));
        }

        cfg.asr.cloud_reuse_llm = Some(true);
        cfg.screen_peek.vision_reuse_llm = Some(true);
        let dir = TempDir::new("provider-reuse-roundtrip");
        let path = config_path(dir.path());
        save(&path, &cfg).unwrap();
        let mut restored = load(&path).unwrap();
        let main = ("https://main.example/v1", "fixture-main");
        assert_eq!(restored.asr.cloud_connection(&restored.llm), main);
        assert_eq!(restored.screen_peek.vision_connection(&restored.llm), main);
        assert_eq!(restored.asr.cloud_model.as_deref(), Some("asr-test"));
        assert_eq!(restored.screen_peek.vision_model.as_deref(), Some("vision-test"));
        assert_eq!(restored.screen_peek.vision_reasoning_effort, crate::dto::ReasoningEffort::Low);

        restored.asr.cloud_reuse_llm = Some(false);
        restored.screen_peek.vision_reuse_llm = Some(false);
        assert_eq!(restored.asr.cloud_connection(&restored.llm), ("https://asr.example", "fixture-asr"));
        assert_eq!(restored.screen_peek.vision_connection(&restored.llm), ("https://vision.example", "fixture-vision"));
        restored.asr.cloud_api_key = Some(" ".into());
        restored.screen_peek.vision_api_key = Some(" ".into());
        normalize(&mut restored);
        assert!(restored.asr.cloud_api_key.is_none() && restored.screen_peek.vision_api_key.is_none());
        assert_eq!(restored.asr.cloud_connection(&restored.llm).1, "");
        assert_eq!(restored.screen_peek.vision_connection(&restored.llm).1, "");
        restored.asr.cloud_base_url = None;
        restored.screen_peek.vision_base_url = None;
        assert_eq!(restored.asr.cloud_connection(&restored.llm), main);
        assert_eq!(restored.screen_peek.vision_connection(&restored.llm), main);
    }

    #[test]
    fn cloud_voice_profiles_round_trip_and_clear_independently() {
        let raw = r#"{
            "llm":{"baseUrl":"https://dashscope.aliyuncs.com","apiKey":"fixture-main"},
            "tts":{"cloudVoiceMode":"clone","cloudBaseUrl":"  ","cloudApiKey":"fixture-clone",
                "cloudModel":"qwen-audio-3.1-tts-flash","cloudVoice":"qwen-audio-3.1-tts-flash-name-1",
                "cloudCloneTargetModel":"qwen-audio-3.1-tts-plus",
                "cloudInactiveVoice":{"cloudBaseUrl":"https://preset.example","cloudApiKey":"fixture-preset",
                    "cloudModel":"tts-1","cloudVoice":"nova"}}
        }"#;
        let cfg = from_json_str(raw).unwrap();
        let value = serde_json::to_value(&cfg).unwrap();
        assert_eq!(value["tts"]["cloudBaseUrl"], Value::Null);
        let dir = TempDir::new("cloud-voice-roundtrip");
        let path = config_path(dir.path());
        save(&path, &cfg).unwrap();
        let mut restored = load(&path).unwrap();
        assert_eq!(serde_json::to_value(&restored).unwrap()["tts"], value["tts"]);
        assert!(!restored.tts.cloud_split_sentences && !restored.tts.cloud_steady_pace_enabled);
        restored.tts.cloud_api_key = Some(" ".into());
        normalize(&mut restored);
        let cleared = serde_json::to_value(&restored).unwrap();
        assert_eq!(cleared["tts"]["cloudApiKey"], Value::Null);
        assert_eq!(cleared["tts"]["cloudInactiveVoice"], value["tts"]["cloudInactiveVoice"]);
        assert_eq!(restored.llm.provider_connection(restored.tts.cloud_base_url.as_deref(), restored.tts.cloud_api_key.as_deref()).1, "fixture-main");
    }

    #[test]
    fn legacy_config_migrates_to_default_character_without_losing_character_fields() {
        let raw = serde_json::json!({
            "persona": {"name":"るな","readingKana":"るな","firstPersonJa":"ぼく","stylePrompt":"quiet"},
            "tts": {"speakerId": 17, "speedScale": 1.3},
            "avatar": {"scale": 1.4, "offsetY": 0.2},
            "petUi": {"bubble": {"themePreset":"nightInk", "customBgColor":"#102030"}},
            "wakeWord": {"enabled": true}
        });
        let cfg = from_json_value(raw).unwrap();
        assert_eq!(cfg.active_character_id, "default");
        assert_eq!(cfg.characters.len(), 1);
        let character = &cfg.characters[0];
        assert_eq!(character.id, "default");
        assert_eq!(character.persona.name, "るな");
        assert_eq!(character.persona.first_person_ja, "ぼく");
        assert_eq!(character.tts.speaker_id, 17);
        assert_eq!(character.tts.speed_scale, 1.3);
        assert_eq!(character.avatar.scale, 1.4);
        assert_eq!(character.avatar.offset_y, 0.2);
        assert!(character.bubble_theme.is_none());
        assert_eq!(
            cfg.global_bubble_theme
                .as_ref()
                .unwrap()
                .custom_bg_color
                .as_deref(),
            Some("#102030")
        );
        assert_eq!(cfg.pet_ui.bubble.custom_bg_color.as_deref(), Some("#102030"));
        assert!(cfg.wake_word.enabled);
        assert_eq!(cfg.tts.speaker_id, 17);
        assert_eq!(cfg.avatar.scale, 1.4);
    }

    #[test]
    fn default_config_is_valid() {
        let cfg = default_config();
        assert_eq!(cfg.schema_version, CONFIG_SCHEMA_VERSION);
        validate(&cfg).expect("default config must validate");
    }

    #[test]
    fn legacy_bubbles_get_background_and_glass_defaults() {
        use crate::dto::{BubbleConfig, CardBackgroundSlot};

        let mut bubble: BubbleConfig = serde_json::from_str(r#"{"fontSizePx":17}"#).unwrap();
        assert_eq!(bubble.font_size_px, 17);
        assert!(bubble.share_background_image);
        assert!(bubble.frosted_glass_enabled);
        assert_eq!(bubble.frosted_glass_blur_px, 8);
        assert!(!bubble.system_acrylic_enabled);
        for slot in bubble.background_slots_mut() {
            assert_eq!(*slot, CardBackgroundSlot::default());
            assert_eq!(
                (slot.focus_x, slot.focus_y, slot.scrim_opacity),
                (50.0, 50.0, 0.45)
            );
        }
    }

    #[test]
    fn normalizes_background_ranges_for_every_slot() {
        let mut cfg = default_config();
        cfg.pet_ui.bubble.frosted_glass_blur_px = 26;
        for slot in cfg.pet_ui.bubble.background_slots_mut() {
            (slot.focus_x, slot.focus_y, slot.scrim_opacity) = (-15.0, 115.0, 1.4);
        }
        normalize(&mut cfg);
        assert_eq!(cfg.pet_ui.bubble.frosted_glass_blur_px, 20);
        for slot in cfg.pet_ui.bubble.background_slots_mut() {
            assert_eq!(
                (slot.focus_x, slot.focus_y, slot.scrim_opacity),
                (0.0, 100.0, 0.92)
            );
            (slot.focus_x, slot.focus_y, slot.scrim_opacity) = (f32::NAN, 60.0, -0.5);
        }
        cfg.pet_ui.bubble.frosted_glass_blur_px = 0;
        normalize(&mut cfg);
        assert_eq!(cfg.pet_ui.bubble.frosted_glass_blur_px, 0);
        for slot in cfg.pet_ui.bubble.background_slots_mut() {
            assert_eq!(
                (slot.focus_x, slot.focus_y, slot.scrim_opacity),
                (50.0, 60.0, 0.0)
            );
        }
    }

    #[test]
    fn aivis_config_defaults_and_round_trips() {
        let legacy = from_json_str(
            r#"{"tts":{"mode":"externalHttp","externalUrl":"http://localhost:10101"}}"#,
        )
        .unwrap();
        assert_eq!(legacy.tts.aivis, crate::dto::AivisConfig::default());
        let configured = from_json_str(
            r#"{"tts":{"aivis":{"engineDir":" C:/AivisSpeech-Engine ","autoStart":true,"port":10102,"useGpu":true}}}"#,
        ).unwrap();
        assert_eq!(
            configured.tts.aivis.engine_dir.as_deref(),
            Some("C:/AivisSpeech-Engine")
        );
        assert!(configured.tts.aivis.auto_start);
        assert_eq!(configured.tts.aivis.port, 10102);
        assert!(configured.tts.aivis.use_gpu);
        assert!(!configured.tts.aivis.prefer_cuda);
        assert!(configured.tts.aivis.cuda_engine_dir.is_none());
        let cuda = from_json_str(
            r#"{"tts":{"aivis":{"preferCuda":true,"cudaEngineDir":" C:/Independent/CUDA "}}}"#,
        )
        .unwrap();
        assert!(cuda.tts.aivis.prefer_cuda);
        assert_eq!(
            cuda.tts.aivis.cuda_engine_dir.as_deref(),
            Some("C:/Independent/CUDA")
        );
        assert_eq!(
            from_json_str(&serde_json::to_string(&configured).unwrap())
                .unwrap()
                .tts
                .aivis,
            configured.tts.aivis
        );
        assert!(from_json_str(r#"{"tts":{"aivis":{"port":0}}}"#).is_err());
    }

    #[test]
    fn missing_fields_are_completed_from_defaults() {
        let cfg = from_json_str(r#"{"llm":{"apiKey":"sk-abc"}}"#).unwrap();
        let defaults = AppConfig::default();
        assert_eq!(cfg.schema_version, defaults.schema_version);
        assert_eq!(cfg.llm.api_key, "sk-abc");
        assert_eq!(cfg.llm.base_url, defaults.llm.base_url);
        assert_eq!(cfg.tts.speed_scale, defaults.tts.speed_scale);
        assert_eq!(cfg.window.pet_width, defaults.window.pet_width);
        assert_eq!(
            cfg.network.prefer_hf_mirror,
            defaults.network.prefer_hf_mirror
        );
    }

    #[test]
    fn null_placeholder_is_filled_with_default() {
        let cfg = from_json_str(r#"{"llm":{"apiKey":null,"temperature":null}}"#).unwrap();
        assert_eq!(cfg.llm.api_key, "");
        assert_eq!(cfg.llm.temperature, AppConfig::default().llm.temperature);
    }

    #[test]
    fn nested_partial_objects_keep_defaults() {
        let cfg = from_json_str(r#"{"tts":{"speedScale":1.5}}"#).unwrap();
        let defaults = AppConfig::default();
        assert_eq!(cfg.tts.speed_scale, 1.5);
        assert_eq!(cfg.tts.speaker_id, defaults.tts.speaker_id);
        assert_eq!(cfg.tts.mode, defaults.tts.mode);
    }

    #[test]
    fn old_config_gets_voice_and_screen_defaults() {
        let dir = TempDir::new("config-m4-legacy");
        let path = config_path(dir.path());
        fs::write(&path, r#"{"tts":{"speakerId":3,"speedScale":1.25}}"#).unwrap();
        let cfg = load(&path).unwrap();
        assert_eq!(cfg.tts.speaker_id, 3);
        assert_eq!(cfg.tts.speed_scale, 1.25);
        assert!(cfg.tts.auto_emotion_style);
        assert!(!cfg.tts.cloud_split_sentences);
        assert!(!cfg.tts.cloud_steady_pace_enabled);
        assert_eq!(cfg.tts.cloud_steady_pace_target_mora_per_sec, 6.8);
        assert_eq!(cfg.tts.cloud_max_speed_scale, None);
        assert!(cfg.tts.cloud_clone_reference_japanese);
        assert!(cfg.tts.voice_rules.is_empty());
        assert!(cfg.tts.cloud_base_url.is_none() && cfg.tts.cloud_model.is_none());
        assert!(cfg.tts.cloud_api_key.is_none() && cfg.tts.cloud_voice.is_none());
        assert_eq!(
            serde_json::to_value(cfg.screen_peek).unwrap(),
            serde_json::to_value(AppConfig::default().screen_peek).unwrap()
        );
    }

    #[test]
    fn normalizes_voice_routes_and_vision_settings() {
        let cfg = from_json_str(r#"{
            "tts": {
                "cloudBaseUrl":" https://speech.example/v1 ", "cloudModel":" model ",
                "cloudApiKey":"   ", "cloudVoice":" nova ",
                "voiceRules":[{"mode":" screenPeek ","emotion":" ","emotionHint":" Say it softly. "}]
            },
            "screenPeek": {
                "visionBaseUrl":" http://localhost:8080/v1 ", "visionModel":" vision ",
                "visionApiKey":" ", "blockedWindowKeywords":[" Password ","Password"," ","銀行"]
            }
        }"#).unwrap();
        assert_eq!(
            cfg.tts.cloud_base_url.as_deref(),
            Some("https://speech.example/v1")
        );
        assert_eq!(cfg.tts.cloud_model.as_deref(), Some("model"));
        assert_eq!(cfg.tts.cloud_api_key, None);
        assert_eq!(cfg.tts.cloud_voice.as_deref(), Some("nova"));
        let rule = &cfg.tts.voice_rules[0];
        assert_eq!(rule.mode.as_deref(), Some("screenPeek"));
        assert_eq!(rule.emotion, None);
        assert_eq!(rule.emotion_hint.as_deref(), Some("Say it softly."));
        assert_eq!(
            cfg.screen_peek.vision_base_url.as_deref(),
            Some("http://localhost:8080/v1")
        );
        assert_eq!(cfg.screen_peek.vision_model.as_deref(), Some("vision"));
        assert_eq!(cfg.screen_peek.vision_api_key, None);
        assert_eq!(
            cfg.screen_peek.blocked_window_keywords,
            ["Password", "銀行"]
        );
    }

    #[test]
    fn validates_screen_interval_keyword_limits_and_provider_urls() {
        use serde_json::json;
        for interval in [4, 5, 120, 121] {
            assert_eq!(
                from_json_value(json!({"screenPeek":{"autoIntervalMins":interval}})).is_ok(),
                (5..=120).contains(&interval)
            );
        }
        let keywords: Vec<_> = (0..64).map(|i| format!("keyword-{i}")).collect();
        let cases = [
            (
                json!({"tts":{"cloudBaseUrl":"ftp://secret.example"}}),
                "tts.cloudBaseUrl",
            ),
            (
                json!({"screenPeek":{"visionBaseUrl":"https://secret@"}}),
                "screenPeek.visionBaseUrl",
            ),
            (
                json!({"screenPeek":{"blockedWindowKeywords":["画".repeat(65)]}}),
                "screenPeek.blockedWindowKeywords",
            ),
            (
                json!({"screenPeek":{"blockedWindowKeywords":keywords.iter().chain([&String::from("extra")]).collect::<Vec<_>>()}}),
                "screenPeek.blockedWindowKeywords",
            ),
        ];
        for (value, field) in cases {
            let error = from_json_value(value).unwrap_err().to_string();
            assert!(error.contains(field), "{error}");
            assert!(!error.contains("secret"));
        }
        from_json_value(json!({"screenPeek":{"blockedWindowKeywords":keywords}})).unwrap();
        from_json_value(json!({"screenPeek":{"blockedWindowKeywords":["画".repeat(64)]}})).unwrap();
    }

    #[test]
    fn validates_voice_rule_count_and_finite_prosody() {
        use crate::dto::VoiceRouteRule;
        let mut cfg = AppConfig::default();
        let boundaries = VoiceRouteRule {
            speed_scale: Some(2.0),
            pitch_scale: Some(-0.15),
            intonation_scale: Some(0.0),
            ..Default::default()
        };
        cfg.tts.voice_rules = vec![boundaries.clone(); 32];
        validate(&cfg).unwrap();
        cfg.tts.voice_rules.push(boundaries);
        assert!(validate(&cfg)
            .unwrap_err()
            .to_string()
            .contains("tts.voiceRules"));
        for (rule, field) in [
            (
                VoiceRouteRule {
                    speed_scale: Some(f32::NAN),
                    ..Default::default()
                },
                "speedScale",
            ),
            (
                VoiceRouteRule {
                    pitch_scale: Some(f32::INFINITY),
                    ..Default::default()
                },
                "pitchScale",
            ),
            (
                VoiceRouteRule {
                    intonation_scale: Some(2.01),
                    ..Default::default()
                },
                "intonationScale",
            ),
        ] {
            cfg.tts.voice_rules = vec![rule];
            assert!(validate(&cfg).unwrap_err().to_string().contains(field));
        }
    }

    #[test]
    fn normalize_trims_and_dedupes() {
        let raw = r#"{
            "llm": {"apiKey": "  sk-trim  ", "model": "  gpt-4o-mini  "},
            "screenPeek": {"blockedWindowKeywords": [" private ", "private", "", "notes"]},
            "asrExtraIgnored": true,
            "shortcuts": {"pushToTalk": "  Alt+Space  "},
            "network": {"githubProxyPrefix": "  ", "httpProxy": null}
        }"#;
        let cfg = from_json_str(raw).unwrap();
        assert_eq!(cfg.llm.api_key, "sk-trim");
        assert_eq!(cfg.llm.model, "gpt-4o-mini");
        assert_eq!(
            cfg.screen_peek.blocked_window_keywords,
            vec!["private", "notes"]
        );
        assert_eq!(cfg.shortcuts.push_to_talk, "Alt+Space");
        assert_eq!(cfg.network.github_proxy_prefix, None);
        assert_eq!(cfg.network.http_proxy, None);
    }

    #[test]
    fn schema_version_zero_is_upgraded_but_newer_is_rejected() {
        let cfg = from_json_str(r#"{"schemaVersion":0}"#).unwrap();
        assert_eq!(cfg.schema_version, CONFIG_SCHEMA_VERSION);

        let err = from_json_str(r#"{"schemaVersion":99}"#).unwrap_err();
        assert!(err.to_string().contains("newer than"), "got: {err}");
    }

    #[test]
    fn rejects_invalid_values() {
        let cases: &[(&str, &str)] = &[
            (r#"{"llm":{"temperature":-0.1}}"#, "llm.temperature"),
            (r#"{"llm":{"temperature":3.0}}"#, "llm.temperature"),
            (r#"{"llm":{"timeoutSecs":0}}"#, "llm.timeoutSecs"),
            (r#"{"llm":{"timeoutSecs":601}}"#, "llm.timeoutSecs"),
            (r#"{"llm":{"model":"   "}}"#, "llm.model"),
            (r#"{"llm":{"baseUrl":"ftp://example.com"}}"#, "llm.baseUrl"),
            (r#"{"llm":{"baseUrl":"not-a-url"}}"#, "llm.baseUrl"),
            (
                r#"{"llm":{"baseUrl":"http://example.com:99999"}}"#,
                "llm.baseUrl",
            ),
            (
                r#"{"llm":{"baseUrl":"http://example.com:0"}}"#,
                "llm.baseUrl",
            ),
            (r#"{"llm":{"baseUrl":"http://"}}"#, "llm.baseUrl"),
            (
                r#"{"llm":{"baseUrl":"http://exa mple.com"}}"#,
                "llm.baseUrl",
            ),
            (r#"{"llm":{"baseUrl":"http://[::1"}}"#, "llm.baseUrl"),
            (r#"{"tts":{"speedScale":0.1}}"#, "tts.speedScale"),
            (r#"{"tts":{"speedScale":2.5}}"#, "tts.speedScale"),
            (r#"{"tts":{"pitchScale":0.5}}"#, "tts.pitchScale"),
            (r#"{"tts":{"intonationScale":-0.1}}"#, "tts.intonationScale"),
            (r#"{"tts":{"volumeScale":3.0}}"#, "tts.volumeScale"),
            (r#"{"tts":{"idleUnloadSecs":86401}}"#, "tts.idleUnloadSecs"),
            (r#"{"tts":{"vvmFile":"  "}}"#, "tts.vvmFile"),
            (r#"{"tts":{"mode":"externalHttp"}}"#, "tts.externalUrl"),
            (
                r#"{"tts":{"mode":"externalHttp","externalUrl":"nope"}}"#,
                "tts.externalUrl",
            ),
            (r#"{"asr":{"language":""}}"#, "asr.language"),
            (r#"{"avatar":{"scale":0.1}}"#, "avatar.scale"),
            (
                r#"{"avatar":{"mode":"live2d","live2dModelPath":"  "}}"#,
                "avatar.live2dModelPath",
            ),
            (
                r#"{"shortcuts":{"pushToTalk":"Alt++P"}}"#,
                "shortcuts.pushToTalk",
            ),
            (
                r#"{"shortcuts":{"togglePet":"Alt+Sh ift+P"}}"#,
                "shortcuts.togglePet",
            ),
            (
                r#"{"network":{"httpProxy":"socks5://127.0.0.1:1080"}}"#,
                "network.httpProxy",
            ),
            (
                r#"{"network":{"githubProxyPrefix":"example.com/"}}"#,
                "network.githubProxyPrefix",
            ),
        ];
        for (raw, field) in cases {
            let err = from_json_str(raw)
                .err()
                .unwrap_or_else(|| panic!("expected {raw} to be rejected"));
            assert!(
                err.to_string().contains(field),
                "expected error for {field}, got: {err}"
            );
        }
    }

    #[test]
    fn avatar_offset_y_requires_a_finite_value_in_range() {
        let mut cfg = default_config();
        for value in [-0.5, 0.0, 0.9] {
            cfg.avatar.offset_y = value;
            validate(&cfg).unwrap();
        }
        for value in [-0.51, 0.91, f32::NAN, f32::INFINITY, f32::NEG_INFINITY] {
            cfg.avatar.offset_y = value;
            assert!(validate(&cfg)
                .unwrap_err()
                .to_string()
                .contains("avatar.offsetY"));
        }
        assert!(from_json_str(r#"{"avatar":{"offsetY":9000}}"#).is_err());
    }

    #[test]
    fn voice_session_legacy_defaults_and_bounds() {
        let mut cfg = AppConfig::default();
        let mut json = serde_json::to_value(&cfg).unwrap();
        json.as_object_mut().unwrap().remove("voiceSession");
        assert_eq!(
            serde_json::from_value::<AppConfig>(json)
                .unwrap()
                .voice_session,
            cfg.voice_session
        );
        cfg.shortcuts.toggle_hard_mute = " F8 ".into();
        normalize(&mut cfg);
        assert_eq!(cfg.shortcuts.toggle_hard_mute, "F8");
        for (idle, cool, valid) in [
            (15, 320, true),
            (600, 600, true),
            (14, 450, false),
            (601, 450, false),
            (90, 319, false),
            (90, 601, false),
        ] {
            cfg.voice_session.idle_exit_secs = idle;
            cfg.voice_session.echo_cooldown_ms = cool;
            assert_eq!(validate(&cfg).is_ok(), valid);
        }
    }

    #[test]
    fn mic_release_after_secs_accepts_only_inclusive_range() {
        for secs in [4, 5, 3600, 3601] {
            let raw = format!(r#"{{"mic":{{"mode":"timed","releaseAfterSecs":{secs}}}}}"#);
            let result = from_json_str(&raw);
            if (5..=3600).contains(&secs) {
                assert_eq!(result.unwrap().mic.release_after_secs, secs);
            } else {
                assert!(result
                    .unwrap_err()
                    .to_string()
                    .contains("mic.releaseAfterSecs"));
            }
        }
    }

    #[test]
    fn accepts_valid_url_forms() {
        for url in [
            "https://api.openai.com/v1",
            "http://localhost:11434/v1",
            "http://127.0.0.1:8080",
            "https://user:pass@example.com:443/path?q=1#frag",
            "http://[::1]:8080/v1",
            "https://渚嬪瓙.娴嬭瘯/v1",
        ] {
            let raw = format!(r#"{{"llm":{{"baseUrl":"{url}"}}}}"#);
            let cfg = from_json_str(&raw).unwrap_or_else(|err| panic!("{url} rejected: {err}"));
            assert_eq!(cfg.llm.base_url, url);
        }
    }

    #[test]
    fn save_and_load_roundtrip() {
        let dir = TempDir::new("config-roundtrip");
        let path = config_path(dir.path());
        let cfg = sample_config();
        save(&path, &cfg).unwrap();
        assert!(path.exists());

        let loaded = load(&path).unwrap();
        assert_config_eq(&loaded, &cfg);
        let raw = fs::read_to_string(&path).unwrap();
        assert!(raw.contains("\"apiKey\": \"sk-test\""));
        assert!(raw.ends_with('\n'));
    }

    #[test]
    fn save_rejects_invalid_and_keeps_previous_file() {
        let dir = TempDir::new("config-invalid-save");
        let path = dir.join(CONFIG_FILE_NAME);
        save(&path, &sample_config()).unwrap();
        let before = fs::read_to_string(&path).unwrap();

        let mut broken = sample_config();
        broken.tts.speed_scale = 9.0;
        let err = save(&path, &broken).unwrap_err();
        assert!(err.to_string().contains("tts.speedScale"), "got: {err}");

        assert_eq!(fs::read_to_string(&path).unwrap(), before);
    }

    #[test]
    fn save_creates_parent_directories() {
        let dir = TempDir::new("config-parents");
        let path = dir.join("nested").join("deeper").join(CONFIG_FILE_NAME);
        save(&path, &default_config()).unwrap();
        assert!(path.exists());
    }

    #[test]
    fn atomic_write_leaves_no_temp_files_and_overwrites() {
        let dir = TempDir::new("config-atomic");
        let path = dir.join(CONFIG_FILE_NAME);

        for index in 0..10 {
            let mut cfg = default_config();
            cfg.llm.model = format!("model-{index}");
            save(&path, &cfg).unwrap();
        }

        let entries: Vec<String> = fs::read_dir(dir.path())
            .unwrap()
            .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        assert_eq!(entries, vec![CONFIG_FILE_NAME.to_string()]);

        let loaded = load(&path).unwrap();
        assert_eq!(loaded.llm.model, "model-9");
    }

    #[test]
    fn concurrent_writers_replace_the_same_config() {
        use std::sync::Barrier;
        use std::thread;

        let dir = TempDir::new("config-concurrent");
        let path = dir.join(CONFIG_FILE_NAME);
        save(&path, &default_config()).unwrap();
        let start = Barrier::new(4);
        thread::scope(|scope| {
            for worker in 0..4 {
                let (path, start) = (&path, &start);
                scope.spawn(move || {
                    start.wait();
                    for index in 0..10 {
                        let marker = format!("worker-{worker}-{index}");
                        let mut cfg = default_config();
                        cfg.llm.model.clone_from(&marker);
                        cfg.asr.model_id = marker;
                        save(path, &cfg).unwrap();
                    }
                });
            }
        });
        let loaded = load(&path).unwrap();
        assert!((0..4).any(|worker| loaded.llm.model == format!("worker-{worker}-9")));
        assert_eq!(loaded.llm.model, loaded.asr.model_id);
        assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 1);
    }

    #[test]
    fn rejects_malformed_url_authorities_without_exposing_credentials() {
        for raw in [
            "http://[not-ipv6]:80",
            "http://%zz",
            "http://[::1]:+80",
            "http://localhost:",
            "http:///localhost",
            "http://user:secret@[not-ipv6]",
        ] {
            let result = from_json_value(serde_json::json!({"llm": {"baseUrl": raw}}));
            let error = result.unwrap_err().to_string();
            assert!(error.contains("llm.baseUrl"), "{raw}: {error}");
            assert!(!error.contains("secret"));
        }
    }

    #[test]
    fn load_or_default_handles_missing_and_present_files() {
        let dir = TempDir::new("config-load-default");
        let path = dir.join(CONFIG_FILE_NAME);
        assert_config_eq(&load_or_default(&path).unwrap(), &default_config());

        save(&path, &sample_config()).unwrap();
        assert_config_eq(&load_or_default(&path).unwrap(), &sample_config());
    }

    #[test]
    fn load_rejects_malformed_json_and_non_object_roots() {
        let dir = TempDir::new("config-malformed");
        let path = dir.join(CONFIG_FILE_NAME);

        fs::write(&path, "{not json").unwrap();
        let err = load(&path).unwrap_err();
        assert!(matches!(err, CoreError::Config(_)), "got: {err}");

        fs::write(&path, "[1,2,3]").unwrap();
        let err = load(&path).unwrap_err();
        assert!(err.to_string().contains("JSON object"), "got: {err}");
    }

    #[test]
    fn load_or_recover_repairs_legacy_fields_without_quarantining_settings() {
        let dir = TempDir::new("config-legacy-fields");
        let path = dir.join(CONFIG_FILE_NAME);
        let raw = r#"{"window":{"petWidth":-1,"petHeight":"bad"},"asr":{"modelId":""},"llm":{"apiKey":"test-placeholder-key"}}"#;
        fs::write(&path, raw).unwrap();

        let cfg = load_or_recover(&path).unwrap();
        let defaults = default_config();
        assert_eq!(cfg.llm.api_key, "test-placeholder-key");
        assert_eq!(cfg.asr.model_id, defaults.asr.model_id);
        assert_eq!(cfg.window.pet_width, defaults.window.pet_width);
        assert_eq!(cfg.window.pet_height, defaults.window.pet_height);
        assert_eq!(fs::read_to_string(&path).unwrap(), raw);
        assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 1);
    }

    #[test]
    fn load_or_recover_ignores_retired_hotwords_and_edge_peek() {
        let cases = [
            (
                "hotword-count",
                "asr",
                "hotwords",
                serde_json::json!((0..129)
                    .map(|index| format!("word-{index}"))
                    .collect::<Vec<_>>()),
            ),
            (
                "hotword-length",
                "asr",
                "hotwords",
                serde_json::json!(["語".repeat(65)]),
            ),
            ("hotword-type", "asr", "hotwords", serde_json::json!(42)),
            (
                "edge-peek-bool",
                "petUi",
                "edgePeekEnabled",
                serde_json::json!(true),
            ),
            (
                "edge-peek-type",
                "petUi",
                "edgePeekEnabled",
                serde_json::json!("bad"),
            ),
        ];
        for (case, section, field, value) in cases {
            let dir = TempDir::new(case);
            let path = dir.join(CONFIG_FILE_NAME);
            let baseline = serde_json::json!({
                "asr": { "modelId": "", "language": "zh" },
                "window": { "petWidth": -1, "petHeight": "bad" },
                "petUi": { "touchInteractionEnabled": false },
                "llm": { "apiKey": "test-placeholder-key" },
                "screenPeek": { "blockedWindowKeywords": ["private"] }
            });
            let expected = from_json_value(baseline.clone()).unwrap();
            let mut legacy = baseline;
            legacy[section][field] = value;
            let raw = legacy.to_string();
            fs::write(&path, &raw).unwrap();

            let loaded = load_or_recover(&path).unwrap();
            assert_config_eq(&loaded, &expected);
            assert_eq!(fs::read_to_string(&path).unwrap(), raw, "{case}");
            assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 1, "{case}");

            save(&path, &loaded).unwrap();
            let saved: Value = serde_json::from_str(&fs::read_to_string(&path).unwrap()).unwrap();
            assert!(saved[section].get(field).is_none(), "{case}");
            assert_config_eq(&load_or_recover(&path).unwrap(), &expected);
            assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 1, "{case}");
        }
    }

    #[test]
    fn legacy_field_cleanup_handles_types_and_bounds_individually() {
        let cfg = from_json_str(
            r#"{"asr":{"modelId":false,"language":"zh"},"window":{"petWidth":1,"petHeight":18446744073709551615}}"#,
        ).unwrap();
        assert_eq!(cfg.asr.model_id, default_config().asr.model_id);
        assert_eq!(cfg.asr.language, "zh");
        assert_eq!(cfg.window.pet_width, WINDOW_SIZE_RANGE.0);
        assert_eq!(cfg.window.pet_height, WINDOW_SIZE_RANGE.1);

        let cfg = from_json_str(
            r#"{"asr":{"modelId":" custom "},"window":{"petWidth":0,"petHeight":320.5}}"#,
        )
        .unwrap();
        assert_eq!(cfg.asr.model_id, "custom");
        assert_eq!(cfg.window.pet_width, default_config().window.pet_width);
        assert_eq!(cfg.window.pet_height, default_config().window.pet_height);

        assert!(from_json_str(r#"{"asr":{"modelId":"","language":17}}"#).is_err());
    }

    #[test]
    fn load_or_recover_quarantines_broken_config() {
        let dir = TempDir::new("config-recover");
        let path = dir.join(CONFIG_FILE_NAME);
        fs::write(&path, "{ definitely broken").unwrap();

        let cfg = load_or_recover(&path).unwrap();
        assert_config_eq(&cfg, &default_config());
        assert!(!path.exists());

        let backups: Vec<String> = fs::read_dir(dir.path())
            .unwrap()
            .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
            .filter(|name| name.contains(".invalid-"))
            .collect();
        assert_eq!(
            backups.len(),
            1,
            "expected one quarantine backup: {backups:?}"
        );
    }

    #[test]
    fn save_then_load_uses_validated_normalized_values() {
        let dir = TempDir::new("config-normalized");
        let path = dir.join(CONFIG_FILE_NAME);

        let mut cfg = default_config();
        cfg.llm.api_key = "  sk-spaces  ".to_string();
        cfg.screen_peek.blocked_window_keywords = vec![" private ".into(), "private".into()];
        save(&path, &cfg).unwrap();

        let loaded = load(&path).unwrap();
        assert_eq!(loaded.llm.api_key, "sk-spaces");
        assert_eq!(loaded.screen_peek.blocked_window_keywords, vec!["private"]);
    }

    #[test]
    fn m45_fields_default_on_legacy_json_and_validate_ranges() {
        let cfg = from_json_str(r#"{"schemaVersion":1}"#).unwrap();
        assert_eq!(cfg.companion_mode, crate::dto::CompanionMode::Balanced);
        assert_eq!(cfg.llm.reasoning_effort, crate::dto::ReasoningEffort::Auto);
        assert_eq!(
            cfg.screen_peek.vision_reasoning_effort,
            crate::dto::ReasoningEffort::Auto
        );
        assert!(!cfg.pet_ui.menu.collapsed);
        assert!(cfg.pet_ui.menu.show_vocab_button);
        let legacy =
            serde_json::from_str::<crate::dto::PetMenuConfig>(r#"{"showVocabButton":false}"#)
                .unwrap();
        assert!(!legacy.show_vocab_button);
        assert!(legacy.show_continuous_button);
        assert!(!legacy.show_hard_mute_button);
        assert!(cfg.pet_ui.menu.show_continuous_button);
        assert!(!cfg.pet_ui.menu.show_hard_mute_button);
        assert!(cfg.pet_ui.bubble.allow_text_select);
        assert_eq!(cfg.shortcuts.hover_push_to_talk_key, "F2");
        assert!(!cfg.shortcuts.hover_push_to_talk_enabled);

        let mut bad = cfg.clone();
        bad.pet_ui.bubble.opacity = 0.1;
        assert!(validate(&bad).is_err());

        let mut bad_scale = cfg.clone();
        bad_scale.pet_ui.bubble.scale = 5.0;
        assert!(validate(&bad_scale).is_err());

        let mut bad_font = cfg;
        bad_font.pet_ui.bubble.font_size_px = 60;
        assert!(validate(&bad_font).is_err());
    }

    #[test]
    fn schema_v1_preserves_explicit_window_keywords_and_hides_scene_button_once() {
        let v1 = from_json_str(
            r#"{
                "schemaVersion": 1,
                "petUi": { "menu": { "showSceneButton": true } },
                "screenPeek": { "blockedWindowKeywords": ["Password", "Nihonco", "NIHONCO", "微信"] }
            }"#,
        )
        .unwrap();
        assert_eq!(v1.schema_version, CONFIG_SCHEMA_VERSION);
        assert!(!v1.pet_ui.menu.show_scene_button);
        assert_eq!(
            v1.screen_peek.blocked_window_keywords,
            vec!["Password", "Nihonco", "NIHONCO", "微信"]
        );
        assert_eq!(v1.pet_ui.bubble.auto_hide_secs, 30);
        assert_eq!(v1.pet_ui.bubble.touch_auto_hide_secs, 2);
        assert_eq!(v1.pet_ui.touch_cooldown_secs, 2);
        assert_eq!(
            v1.pet_ui.jp_reading_assist_mode,
            crate::dto::JpReadingAssistMode::Light
        );

        // Once saved at schemaVersion 2, user choices are respected without re-migrating.
        let v2 = from_json_str(
            r#"{
                "schemaVersion": 2,
                "petUi": {
                    "menu": { "showSceneButton": true },
                    "bubble": { "autoHideSecs": 0, "touchAutoHideSecs": 15 },
                    "touchCooldownSecs": 5,
                    "jpReadingAssistMode": "full"
                },
                "screenPeek": { "blockedWindowKeywords": ["Nihonco", "微信"] }
            }"#,
        )
        .unwrap();
        assert!(v2.pet_ui.menu.show_scene_button);
        assert_eq!(
            v2.screen_peek.blocked_window_keywords,
            vec!["Nihonco", "微信"]
        );
        assert_eq!(v2.pet_ui.bubble.auto_hide_secs, 0);
        assert_eq!(v2.pet_ui.bubble.touch_auto_hide_secs, 15);
        assert_eq!(v2.pet_ui.touch_cooldown_secs, 5);
        assert_eq!(
            v2.pet_ui.jp_reading_assist_mode,
            crate::dto::JpReadingAssistMode::Full
        );

        assert!(from_json_str(r#"{"petUi":{"bubble":{"autoHideSecs":601}}}"#).is_err());
        assert!(from_json_str(r#"{"petUi":{"bubble":{"touchAutoHideSecs":601}}}"#).is_err());
        assert!(from_json_str(r#"{"petUi":{"touchCooldownSecs":31}}"#).is_err());
    }
}

#[cfg(test)]
mod onboarding_tests {
    use super::*;
    use crate::dto::{OnboardingConfig, OnboardingProfile};
    use serde_json::json;

    #[test]
    fn onboarding_defaults_to_pending_for_fresh_configs() {
        assert_eq!(default_config().onboarding, OnboardingConfig::default());
        for input in [
            json!({}),
            json!({"llm": {"apiKey": " "}, "tts": {"aivis": {"engineDir": " "}}}),
        ] {
            let onboarding = from_json_value(input).unwrap().onboarding;
            assert_eq!(onboarding.status, OnboardingStatus::Pending);
            assert_eq!(onboarding.selected_profile, None);
        }
    }

    #[test]
    fn onboarding_quietly_completes_for_configured_legacy_users() {
        for input in [
            json!({"llm": {"apiKey": " configured "}}),
            json!({"tts": {"aivis": {"engineDir": " C:/AivisSpeech "}}}),
            json!({"tts": {"mode": "cloudAi"}}),
            json!({"asr": {"providerMode": "localWhisper"}}),
        ] {
            assert_eq!(
                from_json_value(input.clone()).unwrap().onboarding.status,
                OnboardingStatus::Completed,
                "{input}"
            );
        }
    }

    #[test]
    fn onboarding_respects_explicit_status_and_round_trips_profile() {
        for (status, expected) in [
            ("pending", OnboardingStatus::Pending),
            ("completed", OnboardingStatus::Completed),
            ("skipped", OnboardingStatus::Skipped),
        ] {
            let onboarding = json!({"status": status, "selectedProfile": "lightweight"});
            let cfg = from_json_value(json!({
                "llm": {"apiKey": "configured"},
                "onboarding": onboarding,
            }))
            .unwrap();
            assert_eq!(cfg.onboarding.status, expected);
            assert_eq!(
                cfg.onboarding.selected_profile,
                Some(OnboardingProfile::Lightweight)
            );
            let saved = serde_json::to_value(&cfg).unwrap();
            assert_eq!(saved["onboarding"], onboarding);
            assert_eq!(from_json_value(saved).unwrap().onboarding, cfg.onboarding);
        }
    }
}

#[cfg(test)]
mod persona_tests {
    use super::*;
    use crate::dto::PersonaConfig;
    use serde_json::json;

    #[test]
    fn legacy_configs_default_to_nihonco() {
        let mut legacy = serde_json::to_value(AppConfig::default()).unwrap();
        legacy.as_object_mut().unwrap().remove("persona");
        let deserialized: AppConfig = serde_json::from_value(legacy.clone()).unwrap();
        assert_eq!(deserialized.persona, PersonaConfig::default());
        assert_eq!(
            from_json_value(legacy).unwrap().persona,
            PersonaConfig::default()
        );
    }

    #[test]
    fn normalizes_kana_name_and_optional_fields() {
        let cfg = from_json_value(json!({"persona": {
            "name": "　るな  ", "readingKana": " ", "firstPersonJa": "",
            "stylePrompt": " \rやさしい\r\n穏やか\t\u{007f}  "
        }}))
        .unwrap();
        assert_eq!(cfg.persona.name, "るな");
        assert_eq!(cfg.persona.reading_kana, "るな");
        assert_eq!(cfg.persona.first_person_ja, "私");
        assert_eq!(cfg.persona.style_prompt, "やさしい\n穏やか");
    }

    #[test]
    fn strict_kana_accepts_only_letters_and_allowed_separators() {
        for reading in [" ルナ・さくら　さん ", "ゝヾ", "エー アイ"] {
            assert!(is_pure_kana(reading), "{reading:?}");
        }
        for reading in [
            "",
            "・　",
            "さくらA",
            "桜",
            "あ1",
            "ハ!",
            "あ😊",
            "さ\tく",
            "ｻｸﾗ",
        ] {
            assert!(!is_pure_kana(reading), "{reading:?}");
        }
    }

    #[test]
    fn rejects_missing_or_invalid_readings_and_overlong_style() {
        for (name, reading) in [("桜", ""), ("Luna", ""), ("るな", "ルナA"), ("Luna", "月")] {
            assert!(matches!(
                from_json_value(json!({"persona": {"name": name, "readingKana": reading}})),
                Err(CoreError::Config(message)) if message.contains("纯假名")
            ));
        }
        assert!(matches!(
            from_json_value(json!({"persona": {"stylePrompt": "優".repeat(301)}})),
            Err(CoreError::Config(message)) if message.contains("300")
        ));
    }
}
