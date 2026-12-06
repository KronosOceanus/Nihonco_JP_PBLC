//! Recover model turns, apply conversation rules, and adapt to the locked V2 DTO.

use std::sync::LazyLock;

use regex::Regex;
use serde_json::Value;
use unicode_normalization::UnicodeNormalization;

use crate::dto::{AppMode, ChatTurnResponse, CompanionMode, CorrectionCard, PersonaConfig};
use crate::error::{CoreError, CoreResult};
use crate::jp::lang_guard::allows_japanese;
use crate::jp::reading_assist::{self, ReadingHint};
use crate::jp::speech_text::normalize_speech_text_for_persona;
use crate::traits::Tokenizer;

const REPLY_JP: &[&str] = &["reply_ja", "reply_jp", "replyJp", "replyJa"];
const REPLY_ZH: &[&str] = &["reply_zh", "replyZh"];
const NEXT_JP: &[&str] = &[
    "next_question_ja",
    "next_question_jp",
    "nextQuestionJp",
    "nextQuestionJa",
];
const NEXT_ZH: &[&str] = &["next_question_zh", "nextQuestionZh"];
const EXPLAIN_ZH: &[&str] = &["explain_zh", "explainZh"];
const ECHO_JP: &[&str] = &["echo_jp", "echoJp", "echo_ja", "echoJa"];
const EXPRESSION: &[&str] = &["expression"];
const SPEECH_JA: &[&str] = &["speech_ja", "speechJa", "speech_jp", "speechJp"];
const REPLY_RUBY_JA: &[&str] = &[
    "reply_ruby_ja",
    "replyRubyJa",
    "reply_ruby_jp",
    "replyRubyJp",
];
const NEXT_RUBY_JA: &[&str] = &[
    "next_question_ruby_ja",
    "nextQuestionRubyJa",
    "next_question_ruby_jp",
    "nextQuestionRubyJp",
];
const ECHO_RUBY_JA: &[&str] = &["echo_ruby_ja", "echoRubyJa"];
const ECHO_READING_HINTS: &[&str] = &["echo_reading_hints", "echoReadingHints"];
const READING_HINTS: &[&str] = &["reading_hints", "readingHints"];
const FALLBACK_JP: &str = "ごめん、うまく言えなかった。もう一回いい？";
const FALLBACK_ZH: &str = "抱歉，刚才没说清楚。能再说一次吗？";
const MISSING_EXPLANATION_JP: &str = "ごめん、今うまくまとめられなかった。もう一回聞いてもいい？";
const MISSING_EXPLANATION_ZH: &str = "抱歉，刚才没整理好。可以再问一次吗？";

/// Optional model-provided reading and pronunciation hints extracted from the same JSON turn.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct TurnReadingAssist {
    pub reading_hints: Vec<ReadingHint>,
    pub speech_ja: Option<String>,
    pub inline_ruby_ja: Option<String>,
    pub echo_reading_hints: Vec<ReadingHint>,
    pub echo_ruby_ja: Option<String>,
}

#[derive(Default)]
struct ModelTurn {
    reply_jp: String,
    reply_zh: String,
    next_jp: String,
    next_zh: String,
    echo_jp: String,
    echo_ruby_ja: String,
    echo_reading_hints: Vec<ReadingHint>,
    expression: String,
    motion_hint: String,
    correction: Option<CorrectionCard>,
    explanation_zh: String,
    reading_hints: Vec<ReadingHint>,
    speech_ja: String,
    reply_ruby_ja: String,
    next_ruby_ja: String,
}

/// Build the V2 response from model text. Display and speech use the same deduplicated reply;
/// speech-only transformations never change the display. The caller owns IDs and tokenization.
pub fn build_chat_turn(
    raw: &str,
    mode: AppMode,
    is_japanese_input: bool,
    turn_id: String,
    created_at_ms: i64,
) -> CoreResult<ChatTurnResponse> {
    build_chat_turn_with_assist(raw, mode, is_japanese_input, turn_id, created_at_ms)
        .map(|(response, _)| response)
}

/// Same as [`build_chat_turn`], additionally returning any optional model-provided reading/TTS assist fields.
pub fn build_chat_turn_with_assist(
    raw: &str,
    mode: AppMode,
    is_japanese_input: bool,
    turn_id: String,
    created_at_ms: i64,
) -> CoreResult<(ChatTurnResponse, TurnReadingAssist)> {
    build_chat_turn_for_input(
        raw,
        ChatTurnInput {
            mode,
            companion_mode: CompanionMode::Balanced,
            is_japanese_input,
            user_text: "",
        },
        turn_id,
        created_at_ms,
        None,
        &PersonaConfig::default(),
    )
}

pub(crate) struct ChatTurnInput<'a> {
    pub mode: AppMode,
    pub companion_mode: CompanionMode,
    pub is_japanese_input: bool,
    pub user_text: &'a str,
}

pub(crate) fn build_chat_turn_for_input(
    raw: &str,
    input: ChatTurnInput<'_>,
    turn_id: String,
    created_at_ms: i64,
    tokenizer: Option<&dyn Tokenizer>,
    persona: &PersonaConfig,
) -> CoreResult<(ChatTurnResponse, TurnReadingAssist)> {
    let ChatTurnInput {
        mode,
        companion_mode,
        is_japanese_input,
        user_text,
    } = input;
    if !matches!(mode, AppMode::Chat | AppMode::Explain) {
        return Err(CoreError::InvalidInput(format!(
            "not a conversation mode: {mode:?}"
        )));
    }
    let mut turn = parse_turn(raw)?;
    let chinese_learning = !is_japanese_input && companion_mode != CompanionMode::ChatOnly;
    let explanation_zh = if chinese_learning {
        nonempty(turn.explanation_zh.chars().take(240).collect())
    } else {
        None
    };
    let mut echo_jp = if chinese_learning && explanation_zh.is_none() {
        let (plain, salvaged) = reading_assist::strip_leaked_inline_ruby(&turn.echo_jp);
        if turn.echo_ruby_ja.is_empty() {
            turn.echo_ruby_ja = salvaged.unwrap_or_default();
        }
        nonempty(plain).filter(|echo| echo != user_text && allows_japanese(echo))
    } else {
        None
    };
    if explanation_zh.is_some() {
        clear_follow_up(&mut turn);
    } else if chinese_learning && promises_explanation_card(&turn.reply_jp, user_text) {
        echo_jp = None;
        turn = ModelTurn {
            reply_jp: MISSING_EXPLANATION_JP.into(),
            reply_zh: MISSING_EXPLANATION_ZH.into(),
            ..ModelTurn::default()
        };
    }
    let correction =
        if companion_mode != CompanionMode::ChatOnly && card_allowed(mode, is_japanese_input) {
            turn.correction.take().filter(|card| {
                user_text.trim().is_empty() || correction_matches_user(&card.original, user_text)
            })
        } else {
            None
        };

    // Defensively strip leaked inline ruby markup (`知[し]らない`) if the LLM mistakenly
    // emitted it inside `reply_ja` / `next_question_ja`, salvaging the annotation if needed.
    let (clean_reply, salvaged_reply_ruby) =
        reading_assist::strip_leaked_inline_ruby(&turn.reply_jp);
    turn.reply_jp = normalize_laugh(&clean_reply);
    if turn.reply_ruby_ja.is_empty() {
        if let Some(salvaged) = salvaged_reply_ruby {
            turn.reply_ruby_ja = salvaged;
        }
    }
    let (clean_next, salvaged_next_ruby) = reading_assist::strip_leaked_inline_ruby(&turn.next_jp);
    turn.next_jp = normalize_laugh(&clean_next);
    if turn.next_ruby_ja.is_empty() {
        if let Some(salvaged) = salvaged_next_ruby {
            turn.next_ruby_ja = salvaged;
        }
    }
    normalize_follow_up(&mut turn, tokenizer);
    if explanation_zh.is_some() {
        turn.reading_hints
            .retain(|hint| turn.reply_jp.contains(&hint.surface));
    }
    let reply_jp = join_reply(turn.reply_jp, &turn.next_jp);
    let reply_zh = join_reply(turn.reply_zh, &turn.next_zh);
    let speech_text = normalize_speech_text_for_persona(&reply_jp, persona);
    let inline_ruby_ja = if turn.reply_ruby_ja.is_empty() {
        None
    } else if !turn.next_jp.is_empty() && !turn.next_ruby_ja.is_empty() {
        Some(join_reply(
            normalize_laugh(&turn.reply_ruby_ja),
            &normalize_laugh(&turn.next_ruby_ja),
        ))
    } else {
        Some(normalize_laugh(&turn.reply_ruby_ja))
    };
    let (echo_reading_hints, echo_ruby_ja) = if echo_jp.is_some() {
        (turn.echo_reading_hints, nonempty(turn.echo_ruby_ja))
    } else {
        (Vec::new(), None)
    };
    let assist = TurnReadingAssist {
        echo_reading_hints,
        echo_ruby_ja,
        reading_hints: turn.reading_hints,
        speech_ja: nonempty(turn.speech_ja),
        inline_ruby_ja,
    };
    let response = ChatTurnResponse {
        turn_id,
        reply_jp,
        reply_zh,
        speech_text,
        ruby: Vec::new(),
        correction,
        explanation_zh,
        echo_jp,
        echo_ruby: Vec::new(),
        expression: nonempty(turn.expression),
        motion_hint: nonempty(turn.motion_hint.trim().to_ascii_lowercase()).filter(|hint| {
            hint.len() <= 32
                && hint
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-'))
        }),
        created_at_ms,
    };
    Ok((response, assist))
}

fn promises_explanation_card(reply: &str, user: &str) -> bool {
    // Ordinary conversations can refer to a real card, e.g. while playing a game.
    let asks_for_explanation = [
        "意思",
        "用法",
        "语法",
        "語法",
        "区别",
        "區別",
        "差别",
        "差別",
        "不同",
        "解释",
        "解釋",
        "讲解",
        "講解",
        "讲讲",
        "講講",
        "说明",
        "說明",
        "为什么",
        "為什麼",
        "怎么用",
        "怎麼用",
        "如何用",
        "含义",
        "含義",
        "举例",
        "舉例",
    ]
    .iter()
    .any(|cue| user.contains(cue))
        || (crate::jp::lang_guard::kana_ratio(user) > 0.0
            && user.contains(['?', '？', '吗', '嗎']));
    if !asks_for_explanation {
        return false;
    }
    [
        "下のカード",
        "カードにまとめ",
        "カードを見て",
        "カードで確認",
    ]
    .iter()
    .any(|phrase| reply.contains(phrase))
}

fn correction_matches_user(original: &str, user_text: &str) -> bool {
    let original = normalized(original);
    let user = normalized(user_text);
    if original.is_empty() || user.is_empty() {
        return false;
    }
    if user.contains(&original) {
        return true;
    }
    let mut remaining: Vec<char> = user.chars().collect();
    let mut matched = 0usize;
    let total = original.chars().count();
    for ch in original.chars() {
        if let Some(pos) = remaining.iter().position(|&c| c == ch) {
            remaining.swap_remove(pos);
            matched += 1;
        }
    }
    matched >= 4 && matched * 100 / total >= 75
}

fn nonempty(value: String) -> Option<String> {
    if value.is_empty() { None } else { Some(value) }
}

fn card_allowed(mode: AppMode, is_japanese_input: bool) -> bool {
    mode == AppMode::Explain && is_japanese_input
}

fn join_reply(mut reply: String, follow_up: &str) -> String {
    if !follow_up.is_empty() {
        if !reply.is_empty() {
            reply.push(' ');
        }
        reply.push_str(follow_up);
    }
    reply
}

fn str_field<'a>(value: &'a Value, keys: &[&str]) -> &'a str {
    keys.iter()
        .filter_map(|key| value.get(*key).and_then(Value::as_str))
        .map(str::trim)
        .find(|s| !s.is_empty())
        .unwrap_or_default()
}

fn correction_card(value: &Value) -> Option<CorrectionCard> {
    // V1 caps the correction list at one; V2 callers can send a single correction object.
    let card = value
        .get("corrections")
        .and_then(Value::as_array)
        .and_then(|cards| cards.first())
        .filter(|card| card.is_object())
        .or_else(|| value.get("correction"))?;
    let original = str_field(card, &["wrong", "original"]);
    let corrected = str_field(card, &["right", "corrected"]);
    if original.is_empty() || corrected.is_empty() {
        return None;
    }
    let reason = str_field(
        card,
        &["why_zh", "whyZh", "explanation_zh", "explanationZh"],
    );
    let explanation = str_field(value, EXPLAIN_ZH);
    // V2 has only one explanation slot: omit a redundant reason, otherwise keep both.
    let explanation_zh = match (reason, explanation) {
        ("", text) | (text, "") => text.to_owned(),
        (reason, explanation)
            if normalized_contains(explanation, reason)
                || normalized_contains(reason, explanation) =>
        {
            explanation.to_owned()
        }
        (reason, explanation) => format!("{reason}\n{explanation}"),
    };
    Some(CorrectionCard {
        original: original.to_owned(),
        corrected: corrected.to_owned(),
        explanation_zh,
        ruby: Vec::new(),
    })
}

fn parse_reading_hints(value: &Value, keys: &[&str]) -> Vec<ReadingHint> {
    let Some(arr) = keys
        .iter()
        .find_map(|key| value.get(*key).and_then(Value::as_array))
    else {
        return Vec::new();
    };
    // Only the first 16 entries can supply hints. A later entry may still reveal
    // that an accepted surface is ambiguous. Keep that decision for this field.
    let mut candidates: Vec<(ReadingHint, bool)> = Vec::new();
    for (index, item) in arr.iter().enumerate() {
        let surface = str_field(item, &["surface", "word", "kanji", "text"]);
        let existing = candidates
            .iter_mut()
            .find(|(hint, _)| hint.surface == surface);
        if index >= 16 && existing.is_none() {
            continue;
        }
        let reading = str_field(item, &["reading", "kana", "yomi", "furigana"]);
        if let Some(hint) = ReadingHint::new(surface, reading) {
            if let Some((first, ambiguous)) = existing {
                *ambiguous |= first.reading != hint.reading;
            } else {
                candidates.push((hint, false));
            }
        }
    }
    candidates
        .into_iter()
        .filter_map(|(hint, ambiguous)| (!ambiguous).then_some(hint))
        .collect()
}

fn from_object(value: &Value) -> ModelTurn {
    ModelTurn {
        reply_jp: str_field(value, REPLY_JP).to_owned(),
        reply_zh: str_field(value, REPLY_ZH).to_owned(),
        next_jp: str_field(value, NEXT_JP).to_owned(),
        next_zh: str_field(value, NEXT_ZH).to_owned(),
        echo_jp: str_field(value, ECHO_JP).to_owned(),
        motion_hint: str_field(value, &["motion_hint", "motionHint"]).to_owned(),
        expression: str_field(value, EXPRESSION).to_owned(),
        correction: correction_card(value),
        explanation_zh: str_field(value, EXPLAIN_ZH).to_owned(),
        reading_hints: parse_reading_hints(value, READING_HINTS),
        echo_reading_hints: parse_reading_hints(value, ECHO_READING_HINTS),
        echo_ruby_ja: str_field(value, ECHO_RUBY_JA).to_owned(),
        speech_ja: str_field(value, SPEECH_JA).to_owned(),
        reply_ruby_ja: str_field(value, REPLY_RUBY_JA).to_owned(),
        next_ruby_ja: str_field(value, NEXT_RUBY_JA).to_owned(),
    }
}

pub(super) fn strip_fence(raw: &str) -> &str {
    let text = raw.trim_matches(space);
    let text = if let Some(inner) = text.strip_prefix("```") {
        if inner
            .get(..4)
            .is_some_and(|tag| tag.eq_ignore_ascii_case("json"))
        {
            &inner[4..]
        } else {
            inner
        }
    } else {
        text
    };
    text.trim_end_matches(space)
        .strip_suffix("```")
        .unwrap_or(text)
        .trim_matches(space)
}

fn parse_json(text: &str) -> Option<Value> {
    serde_json::from_str(text).ok().or_else(|| {
        // V1 replaces bare control characters with spaces only after a strict parse fails.
        let cleaned: String = text
            .chars()
            .map(|c| if c <= '\u{1f}' { ' ' } else { c })
            .collect();
        serde_json::from_str(&cleaned).ok()
    })
}

pub(super) fn has_recoverable_json_reply(raw: &str) -> bool {
    let text = strip_fence(raw);
    let parsed = parse_json(text).or_else(|| {
        let start = text.find('{')?;
        let end = text.rfind('}')?;
        (start < end)
            .then(|| parse_json(&text[start..=end]))
            .flatten()
    });
    parsed.is_some_and(|value| {
        !str_field(&value, REPLY_JP).is_empty() || !str_field(&value, NEXT_JP).is_empty()
    })
}

fn parse_turn(raw: &str) -> CoreResult<ModelTurn> {
    let text = strip_fence(raw);
    if text.is_empty() {
        return Err(CoreError::Llm(
            "model returned empty reply content".to_owned(),
        ));
    }
    let parsed = parse_json(text).or_else(|| {
        // Some models prefix or append commentary. Try the object between the outer braces.
        let start = text.find('{')?;
        let end = text.rfind('}')?;
        (start < end)
            .then(|| parse_json(&text[start..=end]))
            .flatten()
    });
    if let Some(value) = parsed {
        let turn = from_object(&value);
        return Ok(if !turn.reply_jp.is_empty() || !turn.next_jp.is_empty() {
            turn
        } else {
            fallback()
        });
    }

    // A truncated output can still contain complete string fields. Match quoted
    // tokens (including escaped quotes) before falling back; never echo the structured fragment.
    let recovered = recover_turn(text);
    if !recovered.reply_jp.is_empty() {
        return Ok(recovered);
    }
    if text.starts_with(['{', '['])
        || text
            .find('{')
            .is_some_and(|start| text[start + 1..].trim_start_matches(space).starts_with('"'))
        || REPLY_JP
            .iter()
            .any(|key| text.contains(&format!("\"{key}\"")))
    {
        return Ok(fallback());
    }
    Ok(ModelTurn {
        reply_jp: text.chars().take(200).collect(),
        ..ModelTurn::default()
    })
}

fn fallback() -> ModelTurn {
    ModelTurn {
        reply_jp: FALLBACK_JP.to_owned(),
        reply_zh: FALLBACK_ZH.to_owned(),
        ..ModelTurn::default()
    }
}

fn recover_turn(text: &str) -> ModelTurn {
    static FIELD: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r#""([a-zA-Z_]+)"\s*:\s*("(?:[^"\\]|\\.)*")"#).expect("quoted JSON field regex")
    });
    let mut turn = ModelTurn::default();
    for captures in FIELD.captures_iter(text) {
        // Explicitly ignore teaching content: a truncated correction isn't trustworthy.
        let slot = match &captures[1] {
            key if REPLY_JP.contains(&key) => &mut turn.reply_jp,
            key if REPLY_ZH.contains(&key) => &mut turn.reply_zh,
            key if NEXT_JP.contains(&key) => &mut turn.next_jp,
            key if NEXT_ZH.contains(&key) => &mut turn.next_zh,
            key if ECHO_JP.contains(&key) => &mut turn.echo_jp,
            "motion_hint" | "motionHint" => &mut turn.motion_hint,
            key if EXPRESSION.contains(&key) => &mut turn.expression,
            _ => continue,
        };
        if slot.is_empty() {
            if let Some(Value::String(decoded)) = parse_json(&captures[2]) {
                *slot = decoded.trim().to_owned();
            }
        }
    }
    turn
}

fn space(c: char) -> bool {
    // ECMAScript \s includes the byte-order mark, but not U+0085.
    (c.is_whitespace() && c != '\u{85}') || c == '\u{feff}'
}

fn normalized(text: &str) -> String {
    let folded: String = text
        .nfkc()
        .filter(|c| {
            !c.is_whitespace() && !space(*c) && !"。、,.!?「」『』()・…:;“”‘’【】《》".contains(*c)
        })
        .collect();
    reading_assist::katakana_to_hiragana(&folded)
}

fn normalized_contains(text: &str, query: &str) -> bool {
    let query = normalized(query);
    !query.is_empty() && normalized(text).contains(&query)
}

fn clear_follow_up(turn: &mut ModelTurn) {
    turn.next_jp.clear();
    turn.next_zh.clear();
    turn.next_ruby_ja.clear();
    // Model-provided speech can still contain the removed question.
    turn.speech_ja.clear();
}

fn normalize_follow_up(turn: &mut ModelTurn, tokenizer: Option<&dyn Tokenizer>) {
    if normalized_contains(&turn.reply_jp, &turn.next_jp)
        || normalized_contains(&turn.reply_zh, &turn.next_zh)
        || tokenizer.is_some_and(|tokenizer| {
            !turn.next_jp.is_empty() && reading_contains(tokenizer, &turn.reply_jp, &turn.next_jp)
        })
    {
        clear_follow_up(turn);
    }
}

fn reading_contains(tokenizer: &dyn Tokenizer, reply: &str, next: &str) -> bool {
    let reading = |text| {
        let spans = tokenizer.furigana(text).ok()?;
        let kana: String = spans
            .iter()
            .map(|span| span.reading.as_deref().unwrap_or(&span.text))
            .collect();
        Some(normalized(&kana).replace("なんか", "なにか"))
    };
    let Some(query) = reading(next).filter(|query| !query.is_empty()) else {
        return false;
    };
    reading(reply).is_some_and(|text| text.contains(&query))
}

fn is_w(c: char) -> bool {
    matches!(c, 'w' | 'W' | 'ｗ' | 'Ｗ')
}

fn laugh_left(c: char) -> bool {
    matches!(c, '\u{3040}'..='\u{30ff}' | '\u{4e00}'..='\u{9fff}')
        || "」』）)。、！？!?…".contains(c)
        || space(c)
}

fn laugh_right(c: char) -> bool {
    "。、！？!?…」』（ (".contains(c) || space(c)
}

pub(crate) fn normalize_laugh(text: &str) -> String {
    // Test the original characters on both sides of each run. This reproduces the V1
    // lookarounds without consuming a shared separator between two laughs.
    let mut output = String::with_capacity(text.len());
    let mut chars = text.char_indices().peekable();
    let mut previous = None;
    while let Some((start, c)) = chars.next() {
        if !is_w(c) {
            output.push(c);
            previous = Some(c);
            continue;
        }
        while chars.peek().is_some_and(|&(_, next)| is_w(next)) {
            chars.next();
        }
        let next = chars.peek().copied();
        if previous.is_none_or(laugh_left) && next.is_none_or(|(_, c)| laugh_right(c)) {
            output.push_str("（笑）");
        } else {
            output.push_str(&text[start..next.map_or(text.len(), |(index, _)| index)]);
        }
        previous = Some(c);
    }
    output
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn build(raw: &str, mode: AppMode, is_japanese: bool) -> ChatTurnResponse {
        build_chat_turn(raw, mode, is_japanese, "turn-1".to_owned(), 1234).unwrap()
    }

    #[test]
    fn light_conflicting_surfaces_keep_local_ruby_and_contextual_hints() {
        let text = "人気の店も夜は人気がない。";
        let baseline = reading_assist::parse_inline_ruby(
            "人気[にんき]の店[みせ]も夜[よる]は人気[ひとけ]がない。",
            text,
        )
        .unwrap();
        let bare = json!([
            {"surface":"人気", "reading":"にんき"},
            {"surface":"人気", "reading":"ひとけ"},
            {"surface":"人気", "reading":"ニンキ"}
        ]);
        let mut contextual = bare.clone();
        contextual
            .as_array_mut()
            .unwrap()
            .push(json!({"surface":"人気がない", "reading":"ひとけがない"}));
        for (body, card) in [(&bare, &contextual), (&contextual, &bare)] {
            let raw = json!({
                "reply_ja": text, "echo_jp": text, "reading_hints": body, "echo_reading_hints": card
            });
            let (_, assist) =
                build_chat_turn_with_assist(&raw.to_string(), AppMode::Chat, false, "1".into(), 0)
                    .unwrap();
            for (input, hints) in [
                (body, &assist.reading_hints),
                (card, &assist.echo_reading_hints),
            ] {
                assert_eq!(hints.len(), usize::from(input == &contextual));
                let ruby = reading_assist::apply_reading_hints_to_ruby(baseline.clone(), hints);
                let readings: Vec<_> = ruby
                    .iter()
                    .filter(|s| s.text == "人気")
                    .map(|s| s.reading.as_deref())
                    .collect();
                assert_eq!(readings, [Some("にんき"), Some("ひとけ")]);
            }
            let speech =
                reading_assist::build_assisted_speech_text(text, &assist.reading_hints, None);
            assert_eq!(
                speech,
                if body == &bare {
                    text
                } else {
                    "人気の店も夜はひとけがない。"
                }
            );
        }
    }

    #[test]
    fn light_hint_limit_rejects_new_surfaces_but_not_evidence_of_ambiguity() {
        let hint = |surface: &str, reading: &str| json!({"surface":surface, "reading":reading});
        let mut items = vec![
            hint("今日", "きょう"),
            hint("今日", "キョウ"),
            hint("今日", "invalid"),
        ];
        items.resize(15, Value::Null);
        items.extend([
            hint("人気", "にんき"),
            hint("店", "みせ"),
            hint("人気", "ひとけ"),
        ]);
        for key in ["readingHints", "echoReadingHints"] {
            let value = json!({(key): items});
            assert_eq!(
                parse_reading_hints(&value, &[key]),
                [ReadingHint::new("今日", "きょう").unwrap()]
            );
        }
    }

    #[test]
    fn parses_regular_fenced_prose_wrapped_and_bare_control_json() {
        for raw in [
            r#"{"reply_ja":"はい","reply_zh":"好"}"#,
            "```JSON\n{\"reply_ja\":\"はい\",\"reply_zh\":\"好\"}\n```",
            "```\n{\"reply_ja\":\"はい\",\"reply_zh\":\"好\"}\n```",
            "结果：\n{\"reply_ja\":\"はい\",\"reply_zh\":\"好\"}\n完成。",
        ] {
            let turn = build(raw, AppMode::Chat, true);
            assert_eq!(turn.reply_jp, "はい");
            assert_eq!(turn.reply_zh, "好");
        }
        let turn = build(
            "{\"reply_ja\":\"はい\n\t元気？\",\"reply_zh\":\"好\"}",
            AppMode::Chat,
            true,
        );
        assert_eq!(turn.reply_jp, "はい  元気？");
        assert_eq!(turn.reply_zh, "好");
    }

    #[test]
    fn recovers_complete_fields_from_truncated_json_and_decodes_escapes() {
        let turn = build(
            r#"{"reply_ja":"こんにちは\uFF01","reply_zh":"你好，\"朋友\"","next_question_ja":"元気？","words":[{"ja":"x","zh"#,
            AppMode::Explain,
            true,
        );
        assert_eq!(turn.reply_jp, "こんにちは！ 元気？");
        assert_eq!(turn.reply_zh, "你好，\"朋友\"");
        assert!(turn.correction.is_none());
    }

    #[test]
    fn falls_back_for_unrecoverable_json_without_showing_its_source() {
        for raw in [
            r#"{"reply_ja": "#,
            "```json\n{\"replyJp\":\n```",
            "{}",
            "[\"broken",
            "前置说明：{\"reply_zh\":",
        ] {
            let turn = build(raw, AppMode::Chat, true);
            assert_eq!(turn.reply_jp, FALLBACK_JP);
            assert_eq!(turn.reply_zh, FALLBACK_ZH);
        }
    }

    #[test]
    fn preserves_plain_text_with_a_unicode_safe_limit_and_rejects_empty_model_content() {
        assert_eq!(
            build("こんにちは！", AppMode::Chat, true).reply_jp,
            "こんにちは！"
        );
        assert_eq!(
            build(&"🐈".repeat(201), AppMode::Chat, true).reply_jp,
            "🐈".repeat(200)
        );
        assert!(matches!(
            build_chat_turn(" \n", AppMode::Chat, true, String::new(), 0),
            Err(CoreError::Llm(_))
        ));
    }

    fn bilingual_reply(ja: &str, zh: &str, next_ja: &str, next_zh: &str) -> ChatTurnResponse {
        let raw = json!({
            "reply_ja": ja, "reply_zh": zh,
            "next_question_ja": next_ja, "next_question_zh": next_zh,
        });
        build(&raw.to_string(), AppMode::Chat, true)
    }

    #[test]
    fn japanese_duplicate_removes_both_follow_ups_even_with_spaces_or_punctuation() {
        let turn = bilingual_reply(
            "うん、解説モードね。映画は何の話だった？",
            "嗯，讲解模式啊。",
            "映画は何の話だった？",
            "电影是什么故事？",
        );
        assert_eq!(turn.reply_jp, "うん、解説モードね。映画は何の話だった？");
        assert_eq!(turn.reply_zh, "嗯，讲解模式啊。");
        let turn = bilingual_reply(
            "そうだね。週末は 何する？",
            "是呢。周末做什么？",
            "週末は何する",
            "周末做什么",
        );
        assert_eq!(turn.reply_jp, "そうだね。週末は 何する？");
        assert_eq!(turn.reply_zh, "是呢。周末做什么？");
    }

    #[test]
    fn unique_follow_ups_are_joined() {
        let turn = bilingual_reply(
            "またか。",
            "又来了。",
            "今日は間に合った？",
            "今天赶上了吗？",
        );
        assert_eq!(turn.reply_jp, "またか。 今日は間に合った？");
        assert_eq!(turn.reply_zh, "又来了。 今天赶上了吗？");
        assert_eq!(turn.speech_text, "またか。 今日は間に合った？");
    }

    #[test]
    fn japanese_duplicate_folds_width_and_kana_script() {
        let turn = bilingual_reply("ライトをつける？", "", "らいと を つける?", "开灯吗？");
        assert_eq!(turn.reply_jp, "ライトをつける？");
        assert!(turn.reply_zh.is_empty());
        assert!(normalized_contains("ｿｳﾀﾞﾈ、ライト？", "そうだね・らいと"));
    }

    #[test]
    fn chinese_and_reading_duplicates_drop_the_question_and_its_speech() {
        use crate::dto::{RubySpan, Token};

        struct QuestionTokenizer;
        impl Tokenizer for QuestionTokenizer {
            fn tokenize(&self, _: &str) -> CoreResult<Vec<Token>> {
                unreachable!("deduplication only uses furigana")
            }

            fn furigana(&self, text: &str) -> CoreResult<Vec<RubySpan>> {
                Ok(vec![RubySpan {
                    text: text.into(),
                    reading: (text == "何かあるの？").then(|| "ナニカアルノ？".into()),
                }])
            }
        }

        for (reply, translation, next_translation, tokenizer) in [
            (
                "どうしたの？なんかあるの？",
                "怎么了？有什么事吗？",
                "有什么事吗？",
                None,
            ),
            (
                "どうしたの？なにかあるの？",
                "怎么了？有事吗？",
                "发生什么事了吗？",
                Some(&QuestionTokenizer as &dyn Tokenizer),
            ),
            (
                "どうしたの？なんかあるの？",
                "怎么了？有事吗？",
                "发生什么事了吗？",
                Some(&QuestionTokenizer as &dyn Tokenizer),
            ),
        ] {
            let raw = json!({
                "reply_ja": reply, "reply_zh": translation,
                "next_question_ja": "何かあるの？", "next_question_zh": next_translation,
                "reply_ruby_ja": reply, "next_question_ruby_ja": "何[なに]かあるの？",
                "speech_ja": format!("{reply}なにかあるの？"),
            });
            let (turn, assist) = build_chat_turn_for_input(
                &raw.to_string(),
                ChatTurnInput {
                    mode: AppMode::Chat,
                    companion_mode: CompanionMode::Balanced,
                    is_japanese_input: true,
                    user_text: "",
                },
                "test".into(),
                0,
                tokenizer,
                &PersonaConfig::default(),
            )
            .unwrap();
            assert_eq!(turn.reply_jp, reply);
            assert_eq!(turn.reply_zh, translation);
            assert_eq!(turn.speech_text, reply);
            assert_eq!(assist.inline_ruby_ja.as_deref(), Some(reply));
            assert!(assist.speech_ja.is_none());
        }
    }

    #[test]
    fn turns_normalize_standalone_laughs_before_deduplication_and_speech() {
        for (input, expected) in [
            ("天才さんｗ で", "天才さん（笑） で"),
            ("天才さんw で", "天才さん（笑） で"),
            ("www すごい", "（笑） すごい"),
            ("Webを開く", "Webを開く"),
            ("https://www.example.com", "https://www.example.com"),
            ("ｗ Ｗ W", "（笑） （笑） （笑）"),
        ] {
            assert_eq!(normalize_laugh(input), expected);
        }
        let turn = bilingual_reply("はいはいｗ", "", "で、何するｗ", "");
        assert_eq!(turn.reply_jp, "はいはい（笑） で、何する（笑）");
        assert_eq!(
            turn.speech_text,
            crate::jp::speech_text::normalize_speech_text(&turn.reply_jp)
        );
        assert_eq!(turn.speech_text.matches("あはは").count(), 2);
        let turn = bilingual_reply("で、何する（笑）", "", "で、何するｗ", "然后做什么？");
        assert_eq!(turn.reply_jp, "で、何する（笑）");
        assert_eq!(turn.reply_zh, "");
    }

    #[test]
    fn yellow_card_is_only_for_explain_in_japanese_and_keeps_one_correction() {
        let raw = r#"{"reply_ja":"うん。映画は何の話だった？","next_question_ja":"映画は何の話だった？","corrections":[{"wrong":"a","right":"b","why_zh":"c"},{"wrong":"x","right":"y","why_zh":"z"}],"explain_zh":"d","words":[{"ja":"e"}]}"#;
        for (mode, is_japanese) in [
            (AppMode::Explain, true),
            (AppMode::Explain, false),
            (AppMode::Chat, true),
            (AppMode::Chat, false),
        ] {
            let turn = build(raw, mode, is_japanese);
            assert_eq!(turn.reply_jp, "うん。映画は何の話だった？");
            assert_eq!(
                turn.correction.is_some(),
                mode == AppMode::Explain && is_japanese
            );
            if let Some(card) = turn.correction {
                assert_eq!(card.original, "a");
                assert_eq!(card.corrected, "b");
                assert_eq!(card.explanation_zh, "c\nd");
                assert!(card.ruby.is_empty());
            }
        }
        let turn = build(
            r#"{"reply_ja":"はい","corrections":[{"wrong":"a"}],"explain_zh":"d"}"#,
            AppMode::Explain,
            true,
        );
        assert!(turn.correction.is_none());
    }

    #[test]
    fn supports_v2_aliases_and_preserves_response_metadata() {
        let turn = build(
            r#"{"replyJp":"Nihoncoだよ","replyZh":"我是 Nihonco","nextQuestionJp":"元気？","nextQuestionZh":"你好吗？","correction":{"original":"原文","corrected":"訂正","explanationZh":"修正原因。"},"explainZh":"修正原因，举例。","echoJp":" こんにちは ","expression":" happy "}"#,
            AppMode::Explain,
            true,
        );
        assert_eq!(turn.turn_id, "turn-1");
        assert_eq!(turn.created_at_ms, 1234);
        assert_eq!(turn.reply_jp, "Nihoncoだよ 元気？");
        assert_eq!(turn.reply_zh, "我是 Nihonco 你好吗？");
        assert!(turn.speech_text.contains("にほんこ"));
        assert!(turn.echo_jp.is_none());
        assert_eq!(turn.expression.as_deref(), Some("happy"));
        assert_eq!(turn.correction.unwrap().explanation_zh, "修正原因，举例。");
        assert!(turn.ruby.is_empty());
        let turn = build(
            r#"{"reply_ja":"はい","echo_jp":"  ","expression":null}"#,
            AppMode::Chat,
            true,
        );
        assert!(turn.echo_jp.is_none() && turn.expression.is_none());
    }

    #[test]
    fn validates_motion_hint() {
        for key in ["motion_hint", "motionHint"] {
            for (value, expected) in [
                (" WaVe ", Some("wave")),
                ("", None),
                ("a.b", None),
                ("abcdefghijklmnopqrstuvwxyz1234567", None),
            ] {
                let raw = serde_json::json!({"reply_ja":"はい",key:value});
                assert_eq!(
                    build(&raw.to_string(), AppMode::Chat, true)
                        .motion_hint
                        .as_deref(),
                    expected
                );
            }
        }
    }

    #[test]
    fn correction_cards_must_match_this_turn_but_chat_reply_survives() {
        let input = ChatTurnInput {
            mode: AppMode::Explain,
            companion_mode: CompanionMode::Balanced,
            is_japanese_input: true,
            user_text: "昨日は学校へ行きました。",
        };
        let hallucinated = json!({"reply_ja":"そうなんだ。", "correction":{"wrong":"今日は映画を見ます","right":"今日は映画を見ました"}});
        let (turn, _) = build_chat_turn_for_input(
            &hallucinated.to_string(),
            input,
            "1".into(),
            0,
            None,
            &PersonaConfig::default(),
        )
        .unwrap();
        assert_eq!(turn.reply_jp, "そうなんだ。");
        assert!(turn.correction.is_none());

        let input = ChatTurnInput {
            mode: AppMode::Explain,
            companion_mode: CompanionMode::Balanced,
            is_japanese_input: true,
            user_text: "昨日は、学校へ行きました！",
        };
        let valid = json!({"reply_ja":"いいね。", "correction":{"wrong":"昨日は学校へ行きました","right":"昨日学校へ行きました"}});
        let (turn, _) = build_chat_turn_for_input(
            &valid.to_string(),
            input,
            "2".into(),
            0,
            None,
            &PersonaConfig::default(),
        )
        .unwrap();
        assert_eq!(turn.correction.unwrap().original, "昨日は学校へ行きました");
    }

    #[test]
    fn rejects_study_modes() {
        for mode in [AppMode::Vocab, AppMode::Pattern] {
            assert!(matches!(
                build_chat_turn("はい", mode, true, String::new(), 0),
                Err(CoreError::InvalidInput(_))
            ));
        }
    }
}
