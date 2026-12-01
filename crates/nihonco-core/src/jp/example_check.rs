//! Local example validation using target spelling, reading and tokenizer base forms.

use regex::Regex;
use std::sync::LazyLock;
use unicode_normalization::UnicodeNormalization;

use crate::traits::Tokenizer;

static ANNOTATION: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\[[^\]]*\]").unwrap());

fn normalized(text: &str) -> String {
    text.nfkc()
        .map(|ch| match ch {
            '\u{30a1}'..='\u{30f6}' => char::from_u32(ch as u32 - 0x60).unwrap(),
            _ => ch,
        })
        .collect::<String>()
        .trim()
        .to_owned()
}

fn clean(text: &str) -> String {
    ANNOTATION
        .replace_all(text, "")
        .chars()
        .filter(|ch| !ch.is_whitespace() && !matches!(ch, '〜' | '～' | '~'))
        .collect()
}

pub fn example_matches(
    word: &str,
    reading: &str,
    example: &str,
    tokenizer: &dyn Tokenizer,
) -> bool {
    let token_text: String = example.nfkc().collect();
    let example = normalized(example);
    if example.is_empty() {
        return false;
    }
    let word = normalized(word);
    let reading = normalized(reading);
    let loose = word.chars().any(|ch| matches!(ch, '〜' | '～' | '~' | '['));
    let targets = [
        (word.clone(), loose),
        (clean(&word), loose),
        (reading.clone(), false),
        (clean(&reading), false),
    ];
    if targets.iter().any(|(value, loose)| {
        !value.is_empty() && (*loose || value.chars().count() >= 2) && example.contains(value)
    }) {
        return true;
    }
    tokenizer
        .tokenize(&token_text)
        .unwrap_or_default()
        .iter()
        .any(|token| {
            targets.iter().any(|(target, _)| {
                !target.is_empty()
                    && [&token.surface, &token.base_form, &token.reading_kana]
                        .iter()
                        .any(|value| normalized(value) == *target)
            })
        })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        dto::{RubySpan, Token},
        error::CoreResult,
    };
    struct Tokens;
    impl Tokenizer for Tokens {
        fn tokenize(&self, text: &str) -> CoreResult<Vec<Token>> {
            let (surface, base, reading) = if text.contains("終わります") {
                ("終わります", "終わる", "オワリマス")
            } else if text.starts_with('手') {
                ("手", "手", "テ")
            } else {
                ("上手", "上手", "ジョウズ")
            };
            Ok(vec![Token {
                surface: surface.into(),
                base_form: base.into(),
                reading_kana: reading.into(),
                pos: "名詞".into(),
            }])
        }
        fn furigana(&self, _: &str) -> CoreResult<Vec<RubySpan>> {
            Ok(vec![])
        }
    }
    #[test]
    fn validates_annotations_compounds_inflections_and_single_token_boundaries() {
        for (word, reading, example) in [
            ("終わる", "おわる", "授業は終わります。"),
            ("燭[しょく]台", "しょくだい", "燭台を置いた。"),
            ("〜人", "じん", "彼は日本人です。"),
            ("手", "て", "手を洗う。"),
            ("映画館", "えいがかん", "映画館へ行く。"),
        ] {
            assert!(example_matches(word, reading, example, &Tokens), "{word}");
        }
        assert!(!example_matches("手", "て", "上手ですね。", &Tokens));
        assert!(!example_matches("猫", "ねこ", "犬が好きです。", &Tokens));
        assert!(!example_matches("〜", "", "何でも", &Tokens));
    }
}
