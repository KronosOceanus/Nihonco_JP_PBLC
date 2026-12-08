//! V1 speech readings and speech-only cleanup. Keep the original text for display.

use regex::{Captures, Regex};
use std::{borrow::Cow, sync::LazyLock};

use crate::config::is_kana;
use crate::dto::PersonaConfig;

/// Version of the ordered normalization rules, for consumers that cache speech.
pub const RULES_VERSION: u32 = 2;

/// Normalize text for speech using the default VOICEVOX rules, without a nickname override.
pub fn normalize_speech_text(text: &str) -> String {
    normalize_speech_text_with_options(text, "voicevox", "", "")
}

/// Apply the configured name reading before the built-in speech rules.
pub fn normalize_speech_text_for_persona(text: &str, persona: &PersonaConfig) -> String {
    normalize_persona_speech(text, persona, false)
}

pub(super) fn normalize_cloud_speech_for_persona(text: &str, persona: &PersonaConfig) -> String {
    normalize_persona_speech(text, persona, true)
}

fn normalize_persona_speech(
    text: &str,
    persona: &PersonaConfig,
    preserve_quotative: bool,
) -> String {
    let cleaned = strip_markdown(text);
    let replaced = if persona_name_pattern(persona).is_some() {
        Cow::Owned(replace_persona_name(&cleaned, persona))
    } else {
        cleaned
    };
    finish_speech_text(&replaced, "voicevox", "", "", preserve_quotative)
}

fn replace_persona_name(text: &str, persona: &PersonaConfig) -> String {
    let name = persona.name.trim();
    let reading = persona.reading_kana.trim();
    let Some(pattern) = persona_name_pattern(persona) else {
        return text.to_owned();
    };
    let mut output = String::with_capacity(text.len());
    let mut cursor = 0;
    for matched in pattern.find_iter(text) {
        if !persona_name_match_has_boundary(text, matched.start(), matched.end(), name) {
            continue;
        }
        output.push_str(&text[cursor..matched.start()]);
        output.push_str(reading);
        cursor = matched.end();
    }
    output.push_str(&text[cursor..]);
    output
}

pub(super) fn persona_name_match_has_boundary(
    text: &str,
    start: usize,
    end: usize,
    name: &str,
) -> bool {
    if name.is_ascii() {
        return true;
    }
    let previous = text[..start].chars().next_back();
    let next = text[end..].chars().next();
    let len = name.chars().count();
    let short = len <= 2;
    let is_word = |ch: char| is_kanji_name(ch) || is_kana(ch);
    let suffixes = [
        "さん",
        "ちゃん",
        "くん",
        "様",
        "は",
        "が",
        "を",
        "に",
        "の",
        "と",
        "も",
        "へ",
        "で",
        "よ",
        "ね",
        "って",
        "だ",
    ];
    if short {
        let prev_blocks = if len == 1 {
            previous.is_some_and(is_word)
        } else {
            previous.is_some_and(|ch| is_kanji_name(ch) || matches!(ch, 'ァ'..='ヺ'))
        };
        if prev_blocks {
            return false;
        }
        if let Some(next) = next {
            let has_suffix = suffixes
                .iter()
                .any(|suffix| text[end..].starts_with(suffix));
            if !has_suffix && (is_kanji_name(next) || is_kana(next)) {
                return false;
            }
        }
        true
    } else {
        true
    }
}

fn is_kanji_name(ch: char) -> bool {
    matches!(ch as u32, 0x3400..=0x4DBF | 0x4E00..=0x9FFF | 0xF900..=0xFAFF)
}

pub(super) fn persona_name_pattern(persona: &PersonaConfig) -> Option<Regex> {
    let name = persona.name.trim();
    let reading = persona.reading_kana.trim();
    if name.is_empty()
        || reading.is_empty()
        || name == reading
        || (name == "Nihonco" && reading == "にほんこ")
        || (name.chars().count() == 1
            && name
                .chars()
                .any(|ch| is_kana(ch) || ch.is_ascii_alphanumeric()))
    {
        return None;
    }
    let escaped = regex::escape(name);
    let pattern = if name.is_ascii() {
        // The outside of both edges must be non-word, even for a name ending in punctuation.
        let edge = |byte: u8| {
            if byte.is_ascii_alphanumeric() || byte == b'_' {
                r"\b"
            } else {
                r"\B"
            }
        };
        let bytes = name.as_bytes();
        format!(
            "(?i-u:{}{escaped}{})",
            edge(bytes[0]),
            edge(bytes[bytes.len() - 1])
        )
    } else {
        escaped
    };
    Regex::new(&pattern).ok()
}

/// Prepare a JLPT grammar pattern label (e.g. `〜は`, `〜が（subject）`, `〜たり〜たりする`)
/// for accurate Japanese TTS playback, ensuring isolated particles (`は`/`へ`/`を`) are
/// pronounced as `わ`/`え`/`お` on both local VOICEVOX and Cloud AI engines.
pub fn pattern_speech_text(pattern: &str) -> String {
    let without_notes = strip_parentheticals(pattern);
    let mut spoken_branches = Vec::new();
    for branch in without_notes.split(['/', '／']) {
        let mut segments = Vec::new();
        for raw_seg in branch.split(['〜', '～', '~', '…']) {
            let trimmed = raw_seg.trim_matches(is_js_whitespace);
            if trimmed.is_empty() {
                continue;
            }
            let mapped = match trimmed {
                "は" => "わ",
                "へ" => "え",
                "を" => "お",
                "のは" => "のわ",
                "には" => "にわ",
                "では" => "でわ",
                "とは" => "とわ",
                "へは" => "えわ",
                "をは" => "おわ",
                other => other,
            };
            segments.push(mapped);
        }
        if !segments.is_empty() {
            spoken_branches.push(segments.join("、"));
        }
    }
    let joined = spoken_branches.join("、");
    normalize_speech_text(&joined)
}

/// Apply the V1 engine-specific rules and optional nickname reading.
///
/// An empty engine selects VOICEVOX. Other engine names only enable the shared
/// rules. The nickname and reading must both be nonempty after trimming.
pub fn normalize_speech_text_with_options(
    text: &str,
    engine: &str,
    user_name: &str,
    user_reading: &str,
) -> String {
    let cleaned = strip_markdown(text);
    finish_speech_text(&cleaned, engine, user_name, user_reading, false)
}

fn finish_speech_text(
    text: &str,
    engine: &str,
    user_name: &str,
    user_reading: &str,
    preserve_quotative: bool,
) -> String {
    let prepared = prepare_v1(text, engine, user_name, user_reading, preserve_quotative);
    let prepared = strip_parentheticals(&prepared);
    SPACES
        .replace_all(&prepared, " ")
        .trim_matches(is_js_whitespace)
        .to_owned()
}

fn prepare_v1(
    text: &str,
    engine: &str,
    user_name: &str,
    user_reading: &str,
    preserve_quotative: bool,
) -> String {
    let voicevox = engine.is_empty() || engine.eq_ignore_ascii_case("voicevox");
    let mut out = Cow::Borrowed(text);
    for rule in RULES.iter().filter(|rule| voicevox || !rule.voicevox_only) {
        if let Cow::Owned(replaced) = rule.apply(&out, preserve_quotative) {
            out = Cow::Owned(replaced);
        }
    }

    let user_name = user_name.trim_matches(is_js_whitespace);
    let user_reading = user_reading.trim_matches(is_js_whitespace);
    if !user_name.is_empty() && !user_reading.is_empty() {
        out = Cow::Owned(out.replace(user_name, user_reading));
    }

    let out = SYMBOLS.replace_all(&out, "");
    let out = SPACES.replace_all(&out, " ");
    out.trim_matches(is_js_whitespace).to_owned()
}

#[derive(Clone, Copy)]
enum Replacement {
    Literal(&'static str),
    Haha,
    WStart,
    WAfter,
    Year,
}

struct Rule {
    #[cfg(test)]
    id: &'static str,
    #[cfg(test)]
    kind: &'static str,
    #[cfg(test)]
    note: &'static str,
    voicevox_only: bool,
    pattern: Regex,
    replacement: Replacement,
}

impl Rule {
    fn apply<'a>(&self, text: &'a str, preserve_quotative: bool) -> Cow<'a, str> {
        use Replacement::*;
        match self.replacement {
            Literal(replacement) => self.pattern.replace_all(text, replacement),
            Haha => self.replace_where(text, "あはは", |before, after| {
                before.is_none_or(is_haha_prefix)
                    && after != Some('っ')
                    && (!preserve_quotative || after != Some('と'))
            }),
            WStart => self.replace_where(text, "あはは", |before, after| {
                before.is_none() && after.is_none_or(is_w_suffix)
            }),
            WAfter => self.replace_where(text, "あはは", |before, after| {
                before.is_some_and(is_w_prefix) && after.is_none_or(is_w_suffix)
            }),
            Year => self.pattern.replace_all(text, |caps: &Captures<'_>| {
                let year = caps[1]
                    .parse()
                    .expect("year pattern only captures ASCII digits");
                match year_to_kanji(year) {
                    Some(kanji) => kanji + "ねん",
                    None => caps[0].to_owned(),
                }
            }),
        }
    }

    // Rust regex has no lookaround. Test the neighbors without consuming them
    // so, e.g., a space between two runs of `w` can delimit both.
    fn replace_where<'a>(
        &self,
        text: &'a str,
        replacement: &str,
        allowed: impl Fn(Option<char>, Option<char>) -> bool,
    ) -> Cow<'a, str> {
        let mut out = None;
        let mut end = 0;
        for m in self.pattern.find_iter(text) {
            let before = text[..m.start()].chars().next_back();
            let after = text[m.end()..].chars().next();
            if allowed(before, after) {
                let out = out.get_or_insert_with(|| String::with_capacity(text.len()));
                out.push_str(&text[end..m.start()]);
                out.push_str(replacement);
                end = m.end();
            }
        }
        match out {
            Some(mut out) => {
                out.push_str(&text[end..]);
                Cow::Owned(out)
            }
            None => Cow::Borrowed(text),
        }
    }
}

macro_rules! rule {
    ($id:literal, $kind:literal, $voicevox_only:literal, $pattern:literal, $replace:expr, $note:literal) => {
        Rule {
            #[cfg(test)]
            id: $id,
            #[cfg(test)]
            kind: $kind,
            #[cfg(test)]
            note: $note,
            voicevox_only: $voicevox_only,
            pattern: Regex::new($pattern).expect(concat!("valid speech rule: ", $id)),
            replacement: $replace,
        }
    };
}

static RULES: LazyLock<[Rule; 11]> = LazyLock::new(|| {
    use Replacement::*;
    // Order matters. The Latin rules use ASCII word boundaries, like the V1
    // JavaScript regexes, so e.g. `AIと` is still recognized.
    [
        rule!(
            "name-nihonco",
            "proper",
            false,
            r"(?i-u:Nihonco)",
            Literal("にほんこ"),
            "Character name"
        ),
        rule!(
            "laugh-haha",
            "laugh",
            true,
            "はは",
            Haha,
            "Avoid reading は as a particle"
        ),
        rule!(
            "laugh-kakko",
            "laugh",
            false,
            r"[（(]笑[）)]",
            Literal("あはは"),
            "Read the parenthetical as laughter"
        ),
        rule!(
            "laugh-w-start",
            "laugh",
            true,
            r"(?i)^[wｗ]+",
            WStart,
            "Leading w is laughter"
        ),
        rule!(
            "laugh-w-after",
            "laugh",
            true,
            r"(?i)[wｗ]+",
            WAfter,
            "w after Japanese text or a separator is laughter"
        ),
        rule!(
            "latin-ai",
            "latin",
            true,
            r"(?i-u:\bAI\b)",
            Literal("エーアイ"),
            "Avoid エエアイ"
        ),
        rule!(
            "latin-ok",
            "latin",
            true,
            r"(?i-u:\bOK\b)",
            Literal("オーケー"),
            "Avoid オオケイ"
        ),
        rule!(
            "latin-live2d",
            "latin",
            true,
            r"(?i-u:\bLive2D\b)",
            Literal("ライブツーディー"),
            "Avoid splitting Live2D"
        ),
        rule!(
            "latin-pc",
            "latin",
            true,
            r"(?i-u:\bPC\b)",
            Literal("ピーシー"),
            ""
        ),
        rule!(
            "num-year",
            "number",
            true,
            r"([0-9]{4})年",
            Year,
            "Avoid splitting the year into three parts"
        ),
        rule!(
            "sym-ellipsis",
            "symbol",
            true,
            r"…{2,}|\.{3,}",
            Literal("、"),
            "Preserve a short pause"
        ),
    ]
});

// LLM replies can contain formatting despite the JSON prompt. Strip markup before
// applying the V1 readings so an emphasized AI or a linked name is still spoken.
fn strip_markdown(text: &str) -> Cow<'_, str> {
    static RULES: LazyLock<[(Regex, &str); 5]> = LazyLock::new(|| {
        [
            (
                r"(?ms)^[ \t]*(?:```|~~~)[^\n]*\n.*?^[ \t]*(?:```|~~~)[ \t]*(?:\r?$)",
                "",
            ),
            (r"!?\[([^\[\]\r\n]+)\]\([^\r\n)]*\)", "$1"),
            (
                r"(?m)^[ \t]*(?:#{1,6}[ \t]+|>[ \t]*|[-+*][ \t]+|[0-9]+\.[ \t]+)",
                "",
            ),
            (
                r"\*\*([^*\r\n]+)\*\*|__([^_\r\n]+)__|~~([^~\r\n]+)~~",
                "$1$2$3",
            ),
            (
                r"\*([^*\r\n]+)\*|`+([^`\r\n]+)`+|(?-u:\b)_([^_\s](?:[^_\r\n]*[^_\s])?)_(?-u:\b)",
                "$1$2$3",
            ),
        ]
        .map(|(pattern, replacement)| {
            (
                Regex::new(pattern).expect("valid Markdown pattern"),
                replacement,
            )
        })
    });
    let mut out = Cow::Borrowed(text);
    for (regex, replacement) in RULES.iter() {
        if let Cow::Owned(cleaned) = regex.replace_all(&out, *replacement) {
            out = Cow::Owned(cleaned);
        }
    }
    out
}

fn strip_parentheticals(text: &str) -> Cow<'_, str> {
    if !text.contains(['(', '（']) {
        return Cow::Borrowed(text);
    }
    let mut out = String::with_capacity(text.len());
    let mut stack = Vec::new();
    for c in text.chars() {
        match c {
            '(' | '（' => stack.push(out.len()),
            ')' | '）' if !stack.is_empty() => {
                if let Some(start) = stack.pop() {
                    out.truncate(start);
                }
                continue;
            }
            _ => {}
        }
        out.push(c);
    }
    Cow::Owned(out)
}

static SYMBOLS: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"[0-9#*]\u{FE0F}?\u{20E3}|[\p{Extended_Pictographic}\p{Regional_Indicator}\p{Emoji_Modifier}\u{FE0E}\u{FE0F}\u{200D}\u{E0020}-\u{E007F}]")
        .expect("valid speech symbol pattern")
});
static SPACES: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"[ \t]{2,}").expect("valid speech space pattern"));

fn is_haha_prefix(c: char) -> bool {
    "、。！？!?…「」『』".contains(c) || is_js_whitespace(c)
}

fn is_w_prefix(c: char) -> bool {
    matches!(c, '\u{3040}'..='\u{30ff}' | '\u{4e00}'..='\u{9fff}')
        || "」』）)。、！？!?…".contains(c)
        || is_js_whitespace(c)
}

fn is_w_suffix(c: char) -> bool {
    "。、！？!?…」』（(".contains(c) || is_js_whitespace(c)
}

// JavaScript \s and trim include BOM but not e.g. U+0085 NEXT LINE.
fn is_js_whitespace(c: char) -> bool {
    matches!(
        c,
        '\t'..='\r' | ' ' | '\u{00A0}' | '\u{1680}' | '\u{2000}'..='\u{200A}'
            | '\u{2028}' | '\u{2029}' | '\u{202F}' | '\u{205F}' | '\u{3000}' | '\u{FEFF}'
    )
}

fn year_to_kanji(n: u16) -> Option<String> {
    const DIGITS: [char; 10] = ['〇', '一', '二', '三', '四', '五', '六', '七', '八', '九'];
    if !(1000..=2999).contains(&n) {
        return None;
    }
    let mut out = String::new();
    for (d, unit) in [(n / 1000, '千'), (n / 100 % 10, '百'), (n / 10 % 10, '十')] {
        if d > 0 {
            if d != 1 {
                out.push(DIGITS[usize::from(d)]);
            }
            out.push(unit);
        }
    }
    if !n.is_multiple_of(10) {
        out.push(DIGITS[usize::from(n % 10)]);
    }
    Some(out)
}

#[cfg(test)]
mod tests;

#[cfg(test)]
mod persona_tests {
    use super::*;

    #[test]
    fn short_cjk_persona_names_match_only_japanese_word_boundaries() {
        let persona = PersonaConfig {
            name: "星".into(),
            reading_kana: "せい".into(),
            ..PersonaConfig::default()
        };
        for (input, expected) in [
            ("星空がきれい", "星空がきれい"),
            ("星、おはよう", "せい、おはよう"),
            ("星ちゃん", "せいちゃん"),
            ("星様", "せい様"),
            ("星は元気？", "せいは元気？"),
        ] {
            assert_eq!(normalize_speech_text_for_persona(input, &persona), expected);
        }
        let hiyori = PersonaConfig {
            name: "日和".into(),
            reading_kana: "ひより".into(),
            ..PersonaConfig::default()
        };
        for (input, expected) in [
            ("小春日和だね", "小春日和だね"),
            ("わたしは日和だよ", "わたしはひよりだよ"),
            ("日和としおり", "ひよりとしおり"),
        ] {
            assert_eq!(normalize_speech_text_for_persona(input, &hiyori), expected);
        }
    }

    #[test]
    fn applies_default_and_custom_readings_safely() {
        assert_eq!(
            normalize_speech_text_for_persona("Nihoncoだよ。", &PersonaConfig::default()),
            "にほんこだよ。"
        );
        for (name, reading, input, expected) in [
            ("Nihonco", "ニホンコ", "NIHONCOだよ。", "ニホンコだよ。"),
            ("桜", "さくら", "桜だよ。", "さくらだよ。"),
            ("Luna", "ルナ", "lunaだよ。", "ルナだよ。"),
            ("A.I.+", "エーアイ", "A.I.+だよ。", "エーアイだよ。"),
            ("A.I.+", "エーアイ", "AxIiiだよ。", "AxIiiだよ。"),
            ("Mi", "ミ", "smileとMI。", "smileとミ。"),
            ("あ", "ア", "あ、ありがとう。", "あ、ありがとう。"),
            ("A", "エー", "AとA。", "AとA。"),
            ("Luna", "$0", "Lunaだよ。", "$0だよ。"),
        ] {
            let persona = PersonaConfig {
                name: name.into(),
                reading_kana: reading.into(),
                ..PersonaConfig::default()
            };
            assert_eq!(normalize_speech_text_for_persona(input, &persona), expected);
        }
    }
}
