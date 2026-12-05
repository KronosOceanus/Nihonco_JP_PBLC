//! V1 grammar composition rules, with injected token boundaries for short suffixes.

use crate::traits::Tokenizer;
use regex::Regex;
use std::sync::LazyLock;
use unicode_normalization::UnicodeNormalization;

static COMMENTS: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"（[^）]*）|\([^)]*\)").unwrap());
static END: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(です|ます|ました|ません|でした|ください|たい|ほしい|だ|た|る|い|か|ね|よ|な|の|ある|いる|く|す|つ|ぬ|ぶ|む|ぐ|う)$").unwrap()
});

pub fn normalize(text: &str) -> String {
    text.nfkc()
        .filter(|ch| !ch.is_whitespace() && !"、。，．,.!！?？「」『』（）()・…".contains(*ch))
        .map(|ch| match ch {
            '\u{30a1}'..='\u{30f6}' => char::from_u32(ch as u32 - 0x60).unwrap_or(ch),
            _ => ch,
        })
        .flat_map(char::to_lowercase)
        .collect()
}

fn negative(text: &str) -> String {
    let mut text = text.to_owned();
    for (from, to) in [
        ("ありませんでした", "なかった"),
        ("ませんでした", "なかった"),
        ("じゃありません", "じゃない"),
        ("ではありません", "じゃない"),
        ("ありません", "ない"),
        ("ません", "ない"),
    ] {
        text = text.replace(from, to);
    }
    text
}

pub fn rule_match(pattern: &str, sentence: &str, id: &str, tokenizer: &dyn Tokenizer) -> bool {
    let raw = normalize(sentence);
    let text = if pattern.contains("ない") {
        negative(&raw)
    } else {
        raw
    };
    if text.is_empty() {
        return false;
    }
    let tokens = tokenizer.tokenize(sentence).unwrap_or_default();
    // Mock/unavailable tokenizers return the complete sentence as one unknown token.
    let has_tokens = tokens
        .iter()
        .any(|token| token.pos != "未知語" && !token.pos.is_empty());
    if id == "na-na-adjective" {
        return if has_tokens {
            tokens
                .windows(2)
                .any(|pair| pair[0].surface == "な" && pair[1].pos.starts_with("名詞"))
        } else {
            text.find('な')
                .is_some_and(|at| at > 0 && at + 'な'.len_utf8() < text.len())
        };
    }
    if id == "na-prohibition" {
        return text.chars().count() > 2 && text.ends_with('な');
    }
    let pattern_clean = COMMENTS.replace_all(pattern, "").replace(['～', '~'], "〜");
    if match_pattern_branches(&pattern_clean, &text, &tokens, has_tokens) {
        return true;
    }
    // Pure-kana voice answers (e.g. "にほんごがじょうずです" for "〜が上手"):
    // if the pattern contains kanji, also check its hiragana reading via the tokenizer.
    if pattern_clean.chars().any(is_kanji_char) {
        if let Ok(kana_pattern) = pattern_to_hiragana(&pattern_clean, tokenizer) {
            if kana_pattern != pattern_clean
                && match_pattern_branches(&kana_pattern, &text, &tokens, has_tokens)
            {
                return true;
            }
        }
    }
    false
}

pub(super) fn same_sentence(first: &str, second: &str, tokenizer: &dyn Tokenizer) -> bool {
    let first_normalized = normalize(first);
    let second_normalized = normalize(second);
    if first_normalized == second_normalized {
        return true;
    }

    // ASR may provide the same sentence in kana. Keep distinct kanji sentences distinct.
    let (written, kana) = match (
        first_normalized.chars().any(is_kanji_char),
        second_normalized.chars().any(is_kanji_char),
    ) {
        (true, false) => (first, second_normalized),
        (false, true) => (second, first_normalized),
        _ => return false,
    };
    pattern_to_hiragana(written, tokenizer).is_ok_and(|reading| normalize(&reading) == kana)
}

fn is_kanji_char(c: char) -> bool {
    let cp = c as u32;
    (0x4E00..=0x9FFF).contains(&cp)
        || (0x3400..=0x4DBF).contains(&cp)
        || (0xF900..=0xFAFF).contains(&cp)
        || c == '々'
}

fn pattern_to_hiragana(pattern: &str, tokenizer: &dyn Tokenizer) -> crate::error::CoreResult<String> {
    let spans = tokenizer.furigana(pattern)?;
    let mut out = String::with_capacity(pattern.len());
    for span in spans {
        if let Some(reading) = span.reading {
            out.push_str(&reading);
        } else {
            out.push_str(&span.text);
        }
    }
    Ok(out)
}

fn match_pattern_branches(
    pattern: &str,
    text: &str,
    tokens: &[crate::dto::Token],
    has_tokens: bool,
) -> bool {
    for branch in pattern.split('/') {
        let branch = branch.trim();
        let parts: Vec<_> = branch
            .split('〜')
            .map(normalize)
            .filter(|part| !part.is_empty())
            .collect();
        let literal_len: usize = parts.iter().map(|part| part.chars().count()).sum();
        if parts.is_empty() || text.chars().count() < literal_len + 2 {
            continue;
        }
        if parts.len() > 1 || (!branch.starts_with('〜') && !branch.ends_with('〜')) {
            let mut rest = text;
            if branch.starts_with('〜') {
                rest = &rest[text.chars().next().unwrap().len_utf8()..];
            }
            let found = parts.iter().all(|part| {
                if let Some(at) = rest.find(part) {
                    rest = &rest[at + part.len()..];
                    true
                } else {
                    false
                }
            });
            if found && (!branch.ends_with('〜') || !rest.is_empty()) {
                return true;
            }
            continue;
        }
        let literal = &parts[0];
        if branch.starts_with('〜') {
            let Some(at) = text.rfind(literal) else {
                continue;
            };
            if at == 0 {
                continue;
            }
            if parts.len() == 1
                && [
                    "は", "が", "を", "に", "で", "へ", "と", "も", "の", "や", "ね", "よ", "か",
                ]
                .contains(&literal.as_str())
            {
                if at + literal.len() < text.len() && END.is_match(text) {
                    return true;
                }
                continue;
            }
            if parts.len() == 1 && literal.chars().count() <= 2 {
                let suffix = if has_tokens {
                    tokens.iter().any(|token| {
                        token.surface == *literal
                            && ["助詞", "助動詞", "接尾", "名詞"]
                                .iter()
                                .any(|pos| token.pos.starts_with(pos))
                    })
                } else {
                    text.ends_with(literal)
                        || ["よ", "ね", "わ", "ぞ", "か"]
                            .iter()
                            .any(|end| text.ends_with(&format!("{literal}{end}")))
                };
                if suffix && END.is_match(text) {
                    return true;
                }
                continue;
            }
            return true;
        }
        if text
            .find(literal)
            .is_some_and(|at| at + literal.len() < text.len())
        {
            return true;
        }
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::service::MockTokenizer;
    struct GrammarTokens;
    impl Tokenizer for GrammarTokens {
        fn tokenize(&self, text: &str) -> crate::error::CoreResult<Vec<crate::dto::Token>> {
            let (surface, pos) = if text.contains("食べた") {
                ("た", "助動詞")
            } else if text.contains("降れば") {
                ("ば", "助詞")
            } else if text.contains("美しさ") {
                ("さ", "接尾")
            } else {
                ("たたみ", "動詞")
            };
            Ok(vec![crate::dto::Token {
                surface: surface.into(),
                base_form: surface.into(),
                reading_kana: surface.into(),
                pos: pos.into(),
            }])
        }
        fn furigana(&self, _: &str) -> crate::error::CoreResult<Vec<crate::dto::RubySpan>> {
            Ok(vec![])
        }
    }
    #[test]
    fn multiple_fragments_require_every_literal_in_order() {
        for (pattern, sentence, expected) in [
            ("〜たり〜たりする", "映画を見たり音楽を聞いたりする", true),
            ("〜たり〜たりする", "本を読んだり映画を見るだけです", false),
            ("〜より〜ほうが", "電車よりバスのほうが安いです", true),
            ("〜より〜ほうが", "バスのほうが電車より安いです", false),
            ("〜より〜ほうが", "ほうが安いです", false),
            ("〜より〜ほうが", "よりバスのほうが安いです", false),
            ("〜から〜まで〜", "家から駅まで歩きます", true),
            ("〜から〜まで〜", "家から駅まで", false),
        ] {
            assert_eq!(
                rule_match(pattern, sentence, "", &MockTokenizer),
                expected,
                "{pattern} {sentence}"
            );
        }
    }

    #[test]
    fn short_suffixes_use_token_boundaries_inside_sentences() {
        assert!(rule_match("〜た", "食べたから行く", "", &GrammarTokens));
        assert!(rule_match(
            "〜ば",
            "雨が降れば、行きません。",
            "",
            &GrammarTokens
        ));
        assert!(rule_match(
            "〜さ",
            "この町の美しさに感動した。",
            "",
            &GrammarTokens
        ));
        assert!(!rule_match("〜た", "たたみます", "", &GrammarTokens));
    }
    #[test]
    fn v1_composition_rules_reject_fragments_and_match_alternatives_and_negative_forms() {
        for (pattern, sentence, expected) in [
            ("〜が上手 / 〜が下手", "私は日本語が上手です", true),
            ("全然〜ない", "この問題は全然わかりません。", true),
            ("全然〜ない", "この問題は全然わかります。", false),
            ("〜た", "食べた", true),
            ("〜た", "食べたよ", true),
            ("〜た", "たたみます", false),
            ("〜は", "はです", false),
            ("〜は", "これはペン", false),
            ("〜は", "私は学生です", true),
            ("〜がほしい", "がほしい", false),
            ("〜がほしい", "車がほしいです", true),
        ] {
            assert_eq!(
                rule_match(pattern, sentence, "", &MockTokenizer),
                expected,
                "{pattern} {sentence}"
            );
        }
        assert!(rule_match(
            "〜な",
            "京都は有名な町です",
            "na-na-adjective",
            &MockTokenizer
        ));
        assert!(!rule_match(
            "〜な",
            "京都は有名な町です",
            "na-prohibition",
            &MockTokenizer
        ));
    }
}
