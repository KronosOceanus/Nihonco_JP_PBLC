//! Deterministic routing from a conversation expression to installed voice styles.

use crate::config::{TTS_INTONATION_SCALE_RANGE, TTS_SPEED_SCALE_RANGE};
use crate::dto::{
    SpeakerInfo, TtsConfig, TtsProviderMode, TtsRequest, TtsResolveRequest, VoiceRouteRule,
};

pub const STEADY_CHAT_INSTRUCTION: &str = "自然な声で、文末まで同じテンポで、はっきり話してください。";

pub(crate) fn best_rule<'a>(
    cfg: &'a TtsConfig,
    req: &TtsResolveRequest,
) -> Option<&'a VoiceRouteRule> {
    // max_by_key keeps the last tie. Iterating in reverse gives it declaration priority.
    cfg.voice_rules
        .iter()
        .rev()
        .filter_map(|rule| rule_match_count(rule, req).map(|count| (rule, count)))
        .max_by_key(|&(_, count)| count)
        .map(|(rule, _)| rule)
}

pub(crate) fn auto_emotion(
    cfg: &TtsConfig,
    req: &TtsResolveRequest,
    rule: Option<&VoiceRouteRule>,
) -> Option<Emotion> {
    if cfg.mode == TtsProviderMode::CloudAi
        || !cfg.auto_emotion_style
        || rule.is_some_and(|rule| rule.speaker_id.is_some())
    {
        return None;
    }
    Emotion::from_expression(req.expression.as_deref())
}

/// Resolve an utterance using the selected route and the installed speaker catalog.
pub(crate) fn resolve_tts_request(
    cfg: &TtsConfig,
    req: &TtsResolveRequest,
    rule: Option<&VoiceRouteRule>,
    speakers: &[SpeakerInfo],
) -> TtsRequest {
    let mut speaker_id = rule
        .and_then(|rule| rule.speaker_id)
        .unwrap_or(cfg.speaker_id);
    let mut speed = cfg.speed_scale;
    let mut intonation = cfg.intonation_scale;
    if let Some(emotion) = auto_emotion(cfg, req, rule) {
        if let Some(style_id) = installed_style(cfg.speaker_id, emotion, speakers) {
            speaker_id = style_id;
        } else {
            let (speed_delta, intonation_delta) = emotion.prosody();
            let (min_speed, max_speed) = TTS_SPEED_SCALE_RANGE;
            let (min_intonation, max_intonation) = TTS_INTONATION_SCALE_RANGE;
            speed = (speed + speed_delta).clamp(min_speed, max_speed);
            intonation = (intonation + intonation_delta).clamp(min_intonation, max_intonation);
        }
    }

    let instruction_override = non_empty(req.instruction_override.as_deref());
    let steady_chat = cfg.mode == TtsProviderMode::CloudAi
        && cfg.cloud_steady_pace_enabled
        && instruction_override.is_none()
        && non_empty(req.mode.as_deref()).is_none_or(|mode| mode.eq_ignore_ascii_case("chat"));
    let base_emotion_hint = if steady_chat {
        Some(STEADY_CHAT_INSTRUCTION.into())
    } else {
        rule.and_then(|rule| non_empty(rule.emotion_hint.as_deref()))
            .map(str::to_owned)
            .or_else(|| {
                if cfg.mode == TtsProviderMode::CloudAi {
                    Some(cloud_instruction(req))
                } else {
                    non_empty(req.expression.as_deref()).map(str::to_owned)
                }
            })
    };
    let emotion_hint = match instruction_override {
        Some(override_inst) => match base_emotion_hint {
            Some(base) if cfg.mode == TtsProviderMode::CloudAi => {
                Some(format!("{base} {override_inst}"))
            }
            _ => Some(override_inst.to_owned()),
        },
        None => base_emotion_hint,
    };
    let voice_override = rule
        .and_then(|rule| non_empty(rule.cloud_voice.as_deref()))
        .or_else(|| non_empty(cfg.cloud_voice.as_deref()))
        .map(str::to_owned);

    TtsRequest {
        text: req.text.clone(),
        speaker_id,
        speed_scale: Some(rule.and_then(|rule| rule.speed_scale).unwrap_or(speed)),
        cloud_pitch_scale: (cfg.mode == TtsProviderMode::CloudAi).then_some(cfg.cloud_pitch_scale),
        pitch_scale: Some(
            rule.and_then(|rule| rule.pitch_scale)
                .unwrap_or(cfg.pitch_scale),
        ),
        intonation_scale: Some(
            rule.and_then(|rule| rule.intonation_scale)
                .unwrap_or(intonation),
        ),
        volume_scale: Some(cfg.volume_scale),
        emotion_hint,
        voice_override,
        expected_ruby: req.expected_ruby.clone(),
        use_cache: req.use_cache,
    }
}

fn rule_match_count(rule: &VoiceRouteRule, req: &TtsResolveRequest) -> Option<usize> {
    let mut count = 0;
    for (expected, actual) in [
        (rule.mode.as_deref(), req.mode.as_deref()),
        (rule.scene_id.as_deref(), req.scene_id.as_deref()),
        (rule.emotion.as_deref(), req.expression.as_deref()),
    ] {
        if let Some(expected) = non_empty(expected) {
            let actual = non_empty(actual)?;
            if expected.to_lowercase() != actual.to_lowercase() {
                return None;
            }
            count += 1;
        }
    }
    Some(count)
}

fn non_empty(value: Option<&str>) -> Option<&str> {
    value.map(str::trim).filter(|value| !value.is_empty())
}

fn installed_style(default_id: u32, emotion: Emotion, speakers: &[SpeakerInfo]) -> Option<u32> {
    let speaker = speakers
        .iter()
        .find(|speaker| speaker.styles.iter().any(|s| s.id == default_id))?;
    if speaker.styles.len() <= 1 {
        return None;
    }
    emotion.styles().iter().find_map(|name| {
        speaker
            .styles
            .iter()
            .find(|style| style.name.trim().eq_ignore_ascii_case(name))
            .map(|style| style.id)
    })
}

#[derive(Clone, Copy)]
pub(crate) enum Emotion {
    Happy,
    Excited,
    Playful,
    Angry,
    Sad,
    Despair,
    Whisper,
    Gentle,
    Surprised,
    Fear,
    Calm,
}

impl Emotion {
    fn from_expression(expression: Option<&str>) -> Option<Self> {
        use Emotion::*;
        Some(match non_empty(expression)?.to_ascii_lowercase().as_str() {
            "happy" | "joy" | "smile" | "glad" | "cheerful" | "warm" | "bright" => Happy,
            "excited" | "enthusiastic" | "upbeat" | "lively" | "energetic" => Excited,
            "tease" | "teasing" | "playful" | "smug" | "shy" | "embarrassed" => Playful,
            "angry" | "scold" | "annoyed" => Angry,
            "sad" | "sorrow" | "sadness" => Sad,
            "despair" => Despair,
            "whisper" | "whispering" => Whisper,
            "gentle" | "soft" => Gentle,
            "surprised" | "surprise" | "shocked" | "shock" => Surprised,
            "fear" | "afraid" | "scared" => Fear,
            "calm" | "explain" | "thinking" => Calm,
            _ => return None,
        })
    }

    fn styles(self) -> &'static [&'static str] {
        use Emotion::*;
        match self {
            Happy => &["喜び", "あまあま", "楽々", "ルンルン", "楽しい", "happy"],
            Excited => &["熱血", "喜び", "ルンルン", "楽々", "あまあま", "excited"],
            Playful => &[
                "ツンツン",
                "あまあま",
                "楽々",
                "喜び",
                "ルンルン",
                "playful",
            ],
            Angry => &["怒り", "不機嫌", "ツンツン", "angry"],
            Sad => &["かなしみ", "哀しみ", "悲しみ", "絶望と敗北", "sad"],
            Despair => &["絶望と敗北", "かなしみ", "哀しみ", "悲しみ"],
            Whisper => &["囁き", "内緒話", "ヒソヒソ", "ささやき", "whisper"],
            Gentle => &[
                "しっとり",
                "あまあま",
                "ささやき",
                "内緒話",
                "ヒソヒソ",
                "囁き",
                "gentle",
            ],
            Surprised | Fear => &["驚き", "恐怖", "おどおど", "surprised"],
            Calm => &["しっとり", "落ち着き", "ノーマル", "calm", "normal"],
        }
    }

    fn prosody(self) -> (f32, f32) {
        use Emotion::*;
        match self {
            Happy | Playful => (0.03, 0.06),
            Excited | Surprised => (0.05, 0.08),
            Angry | Fear => (0.02, 0.04),
            Sad | Despair => (-0.05, -0.08),
            Whisper | Gentle | Calm => (-0.04, -0.05),
        }
    }

    fn instruction(self) -> &'static str {
        use Emotion::*;
        match self {
            Happy => "Sound cheerful and warm.",
            Excited => "Sound upbeat and energetic, with clear articulation.",
            Playful => "Use a light, teasing tone.",
            Angry => "Sound firm and mildly irritated, without shouting.",
            Sad | Despair => "Sound subdued and sad, with a slightly slower pace.",
            Whisper => "Speak quietly, as if sharing a secret.",
            Gentle => "Use a gentle, reassuring tone.",
            Surprised => "Give a brief note of surprise, then settle into a natural pace.",
            Fear => "Sound slightly uneasy, with restrained emphasis.",
            Calm => "Keep the tone calm and even.",
        }
    }
}

fn cloud_instruction(req: &TtsResolveRequest) -> String {
    let delivery = match non_empty(req.mode.as_deref())
        .unwrap_or_default()
        .to_ascii_lowercase()
        .as_str()
    {
        "explain" => "Speak clear Japanese at a measured pace.",
        "vocab" | "pattern" => "Pronounce the Japanese clearly at a learner-friendly pace.",
        _ => "Speak conversational Japanese.",
    };
    match Emotion::from_expression(req.expression.as_deref()) {
        Some(emotion) => format!("{delivery} {}", emotion.instruction()),
        None => delivery.into(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dto::{SpeakerStyle, TtsProviderMode};

    fn resolve(cfg: &TtsConfig, req: &TtsResolveRequest, speakers: &[SpeakerInfo]) -> TtsRequest {
        resolve_tts_request(cfg, req, best_rule(cfg, req), speakers)
    }

    #[test]
    fn steady_chat_replaces_excited_direction_and_respects_instruction_override() {
        let mut req = request(Some("excited"));
        req.mode = Some("chat".into());
        let mut cfg = TtsConfig { mode: TtsProviderMode::CloudAi, ..TtsConfig::default() };
        let ordinary = resolve(&cfg, &req, &[]).emotion_hint.unwrap();
        assert!(ordinary.contains("energetic"));
        cfg.cloud_steady_pace_enabled = true;
        assert_eq!(resolve(&cfg, &req, &[]).emotion_hint.as_deref(), Some(STEADY_CHAT_INSTRUCTION));
        req.instruction_override = Some("Use a storyteller voice.".into());
        assert_eq!(resolve(&cfg, &req, &[]).emotion_hint, Some(format!("{ordinary} Use a storyteller voice.")));
    }

    fn speakers() -> Vec<SpeakerInfo> {
        vec![SpeakerInfo {
            name: "Sayo".into(),
            uuid: "sayo".into(),
            styles: vec![
                SpeakerStyle {
                    id: 46,
                    name: "ノーマル".into(),
                },
                SpeakerStyle {
                    id: 47,
                    name: "あまあま".into(),
                },
                SpeakerStyle {
                    id: 48,
                    name: "悲しみ".into(),
                },
            ],
        }]
    }

    fn request(expression: Option<&str>) -> TtsResolveRequest {
        TtsResolveRequest {
            text: "こんにちは".into(),
            mode: Some("chat".into()),
            scene_id: Some("free".into()),
            expression: expression.map(str::to_string),
            instruction_override: None,
            expected_ruby: None,
            use_cache: false,
        }
    }

    #[test]
    fn maps_official_styles_only_within_the_default_character() {
        type StyleCase = (&'static str, &'static str, u32);
        let characters: &[(u32, &[StyleCase])] = &[
            (3, &[("tease", "ツンツン", 7), ("happy", "あまあま", 1)]),
            (
                13,
                &[
                    ("excited", "熱血", 81),
                    ("scold", "不機嫌", 82),
                    ("happy", "喜び", 83),
                    ("explain", "しっとり", 84),
                    ("sad", "かなしみ", 85),
                    ("whisper", "囁き", 86),
                ],
            ),
            (
                47,
                &[
                    ("happy", "楽々", 48),
                    ("shocked", "恐怖", 49),
                    ("gentle", "内緒話", 50),
                ],
            ),
            (
                94,
                &[
                    ("angry", "怒り", 95),
                    ("whisper", "ヒソヒソ", 96),
                    ("surprised", "おどおど", 97),
                    ("despair", "絶望と敗北", 98),
                ],
            ),
            (
                122,
                &[
                    ("angry", "怒り", 123),
                    ("sad", "哀しみ", 124),
                    ("whisper", "ささやき", 125),
                ],
            ),
        ];
        let catalog: Vec<_> = characters
            .iter()
            .map(|&(id, cases)| SpeakerInfo {
                name: format!("speaker-{id}"),
                uuid: id.to_string(),
                styles: std::iter::once(SpeakerStyle {
                    id,
                    name: "ノーマル".into(),
                })
                .chain(cases.iter().map(|&(_, name, id)| SpeakerStyle {
                    id,
                    name: name.into(),
                }))
                .collect(),
            })
            .collect();
        for &(speaker_id, cases) in characters {
            let cfg = TtsConfig {
                speaker_id,
                mode: TtsProviderMode::ExternalHttp,
                ..Default::default()
            };
            for &(expression, _, expected_id) in cases {
                let result = resolve(&cfg, &request(Some(expression)), &catalog);
                assert_eq!(
                    result.speaker_id, expected_id,
                    "speaker {speaker_id}, {expression}"
                );
                assert_eq!(result.speed_scale, Some(cfg.speed_scale));
                assert_eq!(result.intonation_scale, Some(cfg.intonation_scale));
            }
        }
    }

    #[test]
    fn recommended_expressions_apply_prosody_when_no_style_is_installed() {
        use crate::llm::prompt::EXPRESSION_TAGS;

        let config = TtsConfig::default();
        let expected = [
            ("happy", (0.03, 0.06)),
            ("excited", (0.05, 0.08)),
            ("playful", (0.03, 0.06)),
            ("angry", (0.02, 0.04)),
            ("sad", (-0.05, -0.08)),
            ("whisper", (-0.04, -0.05)),
            ("gentle", (-0.04, -0.05)),
            ("surprised", (0.05, 0.08)),
            ("calm", (-0.04, -0.05)),
        ];
        assert_eq!(EXPRESSION_TAGS.split('、').count(), expected.len());
        for (tag, (speed_delta, intonation_delta)) in expected {
            assert!(EXPRESSION_TAGS.split('、').any(|label| label == tag));
            let result = resolve(&config, &request(Some(tag)), &[]);
            assert_eq!(result.speaker_id, config.speaker_id, "{tag}");
            assert_eq!(
                result.speed_scale,
                Some(config.speed_scale + speed_delta),
                "{tag}"
            );
            assert_eq!(
                result.intonation_scale,
                Some(config.intonation_scale + intonation_delta),
                "{tag}"
            );
        }
    }

    #[test]
    fn leaves_default_style_when_emotion_has_no_installed_match() {
        let config = TtsConfig::default();
        let result = resolve(&config, &request(Some("angry")), &speakers());
        assert_eq!(result.speaker_id, 46);
    }

    #[test]
    fn one_style_character_is_safe_fallback() {
        let config = TtsConfig::default();
        let catalog = vec![SpeakerInfo {
            name: "Sayo".into(),
            uuid: "sayo".into(),
            styles: vec![SpeakerStyle {
                id: 46,
                name: "ノーマル".into(),
            }],
        }];
        let result = resolve(&config, &request(Some("happy")), &catalog);
        assert_eq!(result.speaker_id, 46);
        assert_eq!(result.speed_scale, Some(1.03));
        assert_eq!(result.intonation_scale, Some(1.06));
        assert_eq!(result.pitch_scale, Some(0.0));

        let at_limits = TtsConfig {
            speed_scale: 2.0,
            intonation_scale: 2.0,
            ..config
        };
        let result = resolve(&at_limits, &request(Some("excited")), &catalog);
        assert_eq!(result.speed_scale, Some(2.0));
        assert_eq!(result.intonation_scale, Some(2.0));
    }

    #[test]
    fn first_matching_custom_rule_overrides_automatic_routing() {
        let config = TtsConfig {
            voice_rules: vec![VoiceRouteRule {
                mode: Some("chat".into()),
                scene_id: Some("free".into()),
                emotion: Some("happy".into()),
                speaker_id: Some(48),
                cloud_voice: Some("alloy".into()),
                emotion_hint: Some("speak warmly".into()),
                speed_scale: Some(0.9),
                pitch_scale: Some(0.02),
                intonation_scale: Some(1.2),
            }],
            ..Default::default()
        };
        let result = resolve(&config, &request(Some("happy")), &speakers());
        assert_eq!(result.speaker_id, 48);
        assert_eq!(result.voice_override.as_deref(), Some("alloy"));
        assert_eq!(result.emotion_hint.as_deref(), Some("speak warmly"));
        assert_eq!(result.speed_scale, Some(0.9));
        assert_eq!(result.pitch_scale, Some(0.02));
        assert_eq!(result.intonation_scale, Some(1.2));
    }

    #[test]
    fn most_specific_rule_wins_and_equal_matches_keep_definition_order() {
        let config = TtsConfig {
            voice_rules: vec![
                VoiceRouteRule {
                    mode: Some("chat".into()),
                    ..VoiceRouteRule::default()
                },
                VoiceRouteRule {
                    mode: Some(" CHAT ".into()),
                    scene_id: Some(" FREE ".into()),
                    speaker_id: Some(48),
                    ..VoiceRouteRule::default()
                },
                VoiceRouteRule {
                    mode: Some("chat".into()),
                    scene_id: Some("free".into()),
                    speaker_id: Some(47),
                    ..VoiceRouteRule::default()
                },
            ],
            ..Default::default()
        };
        let result = resolve(&config, &request(Some("happy")), &speakers());
        assert_eq!(result.speaker_id, 48);
    }

    #[test]
    fn unmatched_rule_does_not_override_request_expression() {
        let config = TtsConfig {
            voice_rules: vec![VoiceRouteRule {
                mode: Some("explain".into()),
                ..VoiceRouteRule::default()
            }],
            ..Default::default()
        };
        let result = resolve(&config, &request(Some("happy")), &speakers());
        assert_eq!(result.speaker_id, 47);
        assert_eq!(result.emotion_hint.as_deref(), Some("happy"));
    }

    #[test]
    fn cloud_ai_preserves_emotion_and_voice_parameters() {
        let mut config = TtsConfig {
            mode: TtsProviderMode::CloudAi,
            cloud_voice: Some("nova".into()),
            ..Default::default()
        };
        let result = resolve(&config, &request(Some("gentle")), &[]);
        assert_eq!(result.voice_override.as_deref(), Some("nova"));
        assert_eq!(
            result.emotion_hint.as_deref(),
            Some("Speak conversational Japanese. Use a gentle, reassuring tone.")
        );
        let explain = TtsResolveRequest {
            mode: Some("EXPLAIN".into()),
            ..request(Some("gentle"))
        };
        assert_eq!(
            resolve(&config, &explain, &[]).emotion_hint.as_deref(),
            Some("Speak clear Japanese at a measured pace. Use a gentle, reassuring tone.")
        );
        config.voice_rules.push(VoiceRouteRule {
            emotion: Some(" GENTLE ".into()),
            cloud_voice: Some("alloy".into()),
            emotion_hint: Some("Whisper softly.".into()),
            ..Default::default()
        });
        let routed = resolve(&config, &explain, &[]);
        assert_eq!(routed.voice_override.as_deref(), Some("alloy"));
        assert_eq!(routed.emotion_hint.as_deref(), Some("Whisper softly."));

        let pattern_req = TtsResolveRequest {
            text: "わ".into(),
            mode: Some("pattern".into()),
            scene_id: None,
            expression: None,
            instruction_override: Some("Pattern 〜は (example: 私は学生です。)".into()),
            expected_ruby: None,
            use_cache: false,
        };
        let pattern_resolved = resolve(&config, &pattern_req, &[]);
        let hint = pattern_resolved.emotion_hint.unwrap();
        assert!(hint.contains("learner-friendly pace"));
        assert!(hint.contains("Pattern 〜は"));
    }
}
