use std::collections::{HashMap, HashSet};

use serde::{Deserialize, Serialize};
use unicode_normalization::UnicodeNormalization;

use crate::{CoreError, CoreResult};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum VoiceCommandAction {
    MediaNext,
    MediaPrev,
    MediaPause,
    MediaPlay,
    MediaNowPlaying,
    OpenVocab,
    OpenPattern,
    OpenSettings,
    PeekScreen,
    HideBubble,
    ZoomIn,
    ZoomOut,
    ResetZoom,
    SetExpression { expression: String },
    PlayMotion { group: String },
    StopContinuous,
    HardMute,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[serde(default, rename_all = "camelCase")]
pub struct VoiceCommandBinding {
    pub id: String,
    pub label: String,
    pub action: VoiceCommandAction,
    pub aliases: Vec<String>,
    pub fast_path: bool,
    pub enabled: bool,
}

impl Default for VoiceCommandBinding {
    fn default() -> Self {
        Self {
            id: String::new(),
            label: String::new(),
            action: VoiceCommandAction::HideBubble,
            aliases: Vec::new(),
            fast_path: false,
            enabled: true,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[serde(default, rename_all = "camelCase")]
pub struct VoiceCommandsConfig {
    pub enabled: bool,
    pub smtc_target_aumid: Option<String>,
    pub bindings: Vec<VoiceCommandBinding>,
}

impl Default for VoiceCommandsConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            smtc_target_aumid: None,
            bindings: default_voice_command_bindings(),
        }
    }
}

pub fn default_voice_command_bindings() -> Vec<VoiceCommandBinding> {
    use VoiceCommandAction::*;
    let defaults: &[(&str, &str, VoiceCommandAction, &[&str])] = &[
        (
            "media-next",
            "下一首",
            MediaNext,
            &["下一首", "切歌", "换一首歌", "次の曲"],
        ),
        ("media-prev", "上一首", MediaPrev, &["上一首", "前の曲"]),
        (
            "media-pause",
            "暂停",
            MediaPause,
            &["暂停", "暂停播放", "止めて", "一時停止"],
        ),
        (
            "media-play",
            "继续播放",
            MediaPlay,
            &["继续播放", "播放音乐", "再生して"],
        ),
        (
            "media-now-playing",
            "查询当前曲目",
            MediaNowPlaying,
            &["现在放的什么歌", "这是什么歌", "今何の曲"],
        ),
        (
            "open-vocab",
            "打开单词模式",
            OpenVocab,
            &["打开单词模式", "背单词", "単語練習"],
        ),
        (
            "open-pattern",
            "打开句型模式",
            OpenPattern,
            &["打开句型模式", "练句型", "文型練習"],
        ),
        (
            "open-settings",
            "打开设置",
            OpenSettings,
            &["打开设置", "設定を開いて"],
        ),
        (
            "peek-screen",
            "看看屏幕",
            PeekScreen,
            &["看看屏幕", "看一下屏幕", "画面を見て"],
        ),
        (
            "hide-bubble",
            "隐藏气泡",
            HideBubble,
            &["隐藏气泡", "关掉气泡", "吹き出しを消して"],
        ),
        (
            "zoom-in",
            "放大桌宠",
            ZoomIn,
            &["变大一点", "放大一点", "もう少し大きく"],
        ),
        (
            "zoom-out",
            "缩小桌宠",
            ZoomOut,
            &["变小一点", "缩小一点", "もう少し小さく"],
        ),
        (
            "reset-zoom",
            "恢复大小",
            ResetZoom,
            &["恢复默认大小", "恢复大小", "元のサイズに戻して"],
        ),
        (
            "expr-happy",
            "开心表情",
            SetExpression {
                expression: "happy".into(),
            },
            &["笑一个", "开心一点", "笑って"],
        ),
        (
            "motion-greet",
            "播放招呼动作",
            PlayMotion {
                group: "greet".into(),
            },
            &["播放招呼动作", "挨拶モーション"],
        ),
        (
            "stop-continuous",
            "结束连续对话",
            StopContinuous,
            &["先聊到这", "结束连续对话", "ここまで"],
        ),
        (
            "hard-mute",
            "彻底闭麦",
            HardMute,
            &["闭麦", "彻底闭麦", "マイクオフ"],
        ),
    ];
    defaults
        .iter()
        .map(|(id, label, action, aliases)| VoiceCommandBinding {
            id: (*id).into(),
            label: (*label).into(),
            action: action.clone(),
            aliases: aliases.iter().map(|alias| (*alias).into()).collect(),
            ..Default::default()
        })
        .collect()
}

pub fn normalize_command_phrase(raw: &str) -> String {
    let normalized = raw.nfkc().collect::<String>().to_ascii_lowercase();
    normalized
        .trim_end_matches(|c: char| c.is_whitespace() || "。!?、,.…~〜".contains(c))
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}

pub fn is_blocked_by_safety_guard(raw: &str) -> bool {
    let phrase = raw.nfkc().collect::<String>();
    phrase.contains(['「', '」', '『', '』', '"', '“', '”'])
        || [
            "怎么说",
            "什么意思",
            "是什么意思",
            "用日语",
            "日语怎么",
            "どういう意味",
            "日本語で",
            "なんて言う",
            "とは",
            "别",
            "不要",
            "不用",
            "ないで",
            "なくていい",
        ]
        .iter()
        .any(|word| phrase.contains(word))
}

pub fn match_voice_command<'a>(
    config: &'a VoiceCommandsConfig,
    raw_text: &str,
    fast_path_only: bool,
) -> Option<&'a VoiceCommandBinding> {
    if !config.enabled || is_blocked_by_safety_guard(raw_text) {
        return None;
    }
    let question = raw_text
        .trim_end_matches(|c: char| c.is_whitespace() || "。！!、,.…~〜".contains(c))
        .ends_with(['?', '？']);
    let needle = normalize_command_phrase(raw_text);
    if needle.is_empty() {
        return None;
    }
    config.bindings.iter().find(|b| {
        b.enabled
            && (!question || b.action == VoiceCommandAction::MediaNowPlaying)
            && (!fast_path_only || b.fast_path)
            && b.aliases
                .iter()
                .any(|alias| normalize_command_phrase(alias) == needle)
    })
}

pub fn has_fast_path_commands(config: &VoiceCommandsConfig) -> bool {
    config.enabled
        && config
            .bindings
            .iter()
            .any(|b| b.enabled && b.fast_path && !b.aliases.is_empty())
}

pub fn validate_voice_commands(config: &VoiceCommandsConfig) -> CoreResult<()> {
    if config.bindings.len() > 64 {
        return Err(CoreError::Config("最多可配置 64 条口令".into()));
    }
    let mut ids = HashSet::new();
    let mut aliases = HashMap::new();
    for binding in &config.bindings {
        let label = binding.label.trim();
        if binding.id.trim().is_empty() || !ids.insert(binding.id.trim()) || label.is_empty() {
            return Err(CoreError::Config(format!(
                "口令「{label}」需要唯一且非空的 ID 和非空名称"
            )));
        }
        if binding.aliases.len() > 16 {
            return Err(CoreError::Config(format!(
                "「{label}」最多可设置 16 个别名"
            )));
        }
        if let VoiceCommandAction::SetExpression { expression: name }
        | VoiceCommandAction::PlayMotion { group: name } = &binding.action
        {
            if name.trim().is_empty() || name.chars().count() > 64 {
                return Err(CoreError::Config(format!(
                    "「{label}」的动作或表情名须为 1 至 64 个字符"
                )));
            }
        }
        for alias in &binding.aliases {
            let key = normalize_command_phrase(alias);
            if key.is_empty() || is_blocked_by_safety_guard(alias) {
                return Err(CoreError::Config(format!(
                    "「{label}」的别名「{alias}」为空或含否定、引用、教学用语"
                )));
            }
            if binding.enabled {
                if let Some(previous) = aliases.insert(key, label) {
                    return Err(CoreError::Config(format!(
                        "别名「{alias}」在「{previous}」与「{label}」中重复"
                    )));
                }
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defaults_match_whole_phrases_and_backfill_legacy_configs() {
        let mut json = serde_json::to_value(crate::dto::AppConfig::default()).unwrap();
        json.as_object_mut().unwrap().remove("voiceCommands");
        let config = serde_json::from_value::<crate::dto::AppConfig>(json)
            .unwrap()
            .voice_commands;
        assert_eq!(config, VoiceCommandsConfig::default());
        validate_voice_commands(&config).unwrap();
        for b in &config.bindings {
            for alias in &b.aliases {
                assert_eq!(
                    match_voice_command(&config, &format!(" {alias}！ "), false),
                    Some(b)
                );
                assert_eq!(match_voice_command(&config, alias, false), Some(b));
                assert!(match_voice_command(&config, alias, true).is_none());
            }
        }
        for binding in &config.bindings {
            for alias in &binding.aliases {
                let query = matches!(binding.action, VoiceCommandAction::MediaNowPlaying);
                assert_eq!(
                    match_voice_command(&config, &format!("{alias}？"), false).is_some(),
                    query
                );
            }
        }
        assert_eq!(normalize_command_phrase(" ＦＯＯ　 Bar …！"), "foo bar");
        assert_eq!(normalize_command_phrase("「次、の」！"), "「次、の」");
        assert!(match_voice_command(&config, "请给我放下一首", false).is_none());
    }

    #[test]
    fn guard_applies_even_to_exact_alias_and_opt_in() {
        let mut cfg = VoiceCommandsConfig::default();
        cfg.bindings[0].fast_path = true;
        assert!(has_fast_path_commands(&cfg));
        assert!(match_voice_command(&cfg, "下一首", true).is_some());
        for text in [
            "别放下一首",
            "下一首用日语怎么说",
            "『止めて』ってどういう意味？",
            "再生しないで",
            "不要暂停",
            "「暂停」是什么意思",
        ] {
            cfg.bindings[0].aliases = vec![text.into()];
            assert!(validate_voice_commands(&cfg).is_err());
            assert!(match_voice_command(&cfg, text, false).is_none());
        }
        cfg.bindings[0].enabled = false;
        assert!(!has_fast_path_commands(&cfg));
    }

    #[test]
    fn enabled_alias_conflict_identifies_both_commands() {
        let mut cfg = VoiceCommandsConfig::default();
        cfg.bindings[1].aliases.push("下一首！".into());
        let error = validate_voice_commands(&cfg).unwrap_err().to_string();
        assert!(
            error.contains("下一首！") && error.contains("「下一首」") && error.contains("上一首")
        );
        cfg.bindings[1].enabled = false;
        validate_voice_commands(&cfg).unwrap();
    }
}
