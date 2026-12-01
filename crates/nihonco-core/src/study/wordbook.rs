//! Three study pools and local answer grading using the fixed public DTO.
//!
//! Learning is the repair pool. Review and Mastered are the learned pool. New
//! with a nonzero due date represents a skipped word, while New with no due date
//! represents a word that has only been shown. The DTO has no V1 wrong/skip counts
//! or last-answer timestamp, so pool ordering preserves the caller's input order.

use unicode_normalization::UnicodeNormalization;

use crate::dto::{WordProgress, WordStage};

use super::srs::{self, Grade};

#[derive(Debug, Default)]
pub struct WordPools<'a> {
    pub wrong: Vec<&'a WordProgress>,
    pub skip: Vec<&'a WordProgress>,
    pub seen: Vec<&'a WordProgress>,
}

pub fn pools(words: &[WordProgress]) -> WordPools<'_> {
    let mut pools = WordPools::default();
    for word in words {
        match word.stage {
            WordStage::Learning => pools.wrong.push(word),
            WordStage::Review | WordStage::Mastered => pools.seen.push(word),
            WordStage::New if word.due_at_ms != 0 => pools.skip.push(word),
            WordStage::New => {}
        }
    }
    pools
}

/// V1 alternate-management comparison preserves punctuation and kana script.
pub fn normalize_alt(value: &str) -> String {
    value
        .nfkc()
        .filter(|c| !is_space(*c))
        .collect::<String>()
        .to_lowercase()
}

/// NFKC, V1's punctuation/whitespace removal, lowercase, and kana equivalence.
/// Normalizing width first also supports halfwidth katakana and voiced marks.
pub fn normalize_answer(value: &str) -> String {
    value
        .nfkc()
        .filter(|c| !is_space(*c) && !"、。，．,.!！?？「」『』（）()・…".contains(*c))
        .map(|c| match c {
            '\u{30a1}'..='\u{30f6}' => char::from_u32(c as u32 - 0x60).unwrap(),
            _ => c,
        })
        .collect::<String>()
        .to_lowercase()
}

// ECMAScript \s also includes the BOM, which Rust's is_whitespace excludes.
fn is_space(c: char) -> bool {
    c.is_whitespace() || c == '\u{feff}'
}

/// Checks Japanese spelling, reading, confirmed alternatives, or a Chinese
/// gloss component. The request DTO supplies no quiz direction. Empty ordinary
/// answers count as skips.
pub fn check_answer(word: &WordProgress, answer: &str) -> Grade {
    let answer = normalize_answer(answer);
    if answer.is_empty() {
        return Grade::Skip;
    }
    let accepted = [&word.word, &word.reading, &word.gloss_zh]
        .into_iter()
        .chain(word.alts.iter())
        .any(|candidate| {
            let candidate = normalize_answer(candidate);
            !candidate.is_empty() && candidate == answer
        });
    let gloss_component = word
        .gloss_zh
        .split(['、', '，', ',', '；', ';', '/', '／', '|', '｜', '\n'])
        .any(|component| normalize_answer(component) == answer);
    if accepted || gloss_component {
        Grade::Ok
    } else {
        Grade::Wrong
    }
}

/// Records one answer and one SRS transition. A forced nonempty alternative is
/// remembered before grading so subsequent ordinary answers accept it.
pub fn grade_answer(
    word: &mut WordProgress,
    answer: &str,
    force_accept: bool,
    now_ms: i64,
) -> Grade {
    let result = if force_accept {
        let normalized = normalize_answer(answer);
        if !normalized.is_empty()
            && ![&word.word, &word.reading]
                .into_iter()
                .chain(word.alts.iter())
                .any(|candidate| normalize_answer(candidate) == normalized)
        {
            word.alts.push(normalized);
        }
        Grade::Ok
    } else {
        check_answer(word, answer)
    };
    srs::apply_result(word, result, now_ms);
    result
}

/// Returns whether a new spelling was inserted. Existing canonical spellings and
/// normalized duplicates leave the collection intact, matching V1 addAlt.
pub fn add_alt(word: &mut WordProgress, answer: &str) -> bool {
    let answer = answer.trim_matches(is_space);
    let normalized = normalize_alt(answer);
    if normalized.is_empty()
        || [&word.word, &word.reading]
            .into_iter()
            .chain(word.alts.iter())
            .any(|candidate| normalize_alt(candidate) == normalized)
    {
        return false;
    }
    word.alts.push(answer.to_owned());
    true
}

pub fn remove_alt(word: &mut WordProgress, answer: &str) -> bool {
    let normalized = normalize_alt(answer);
    let before = word.alts.len();
    word.alts.retain(|alt| normalize_alt(alt) != normalized);
    word.alts.len() != before
}

pub fn set_alts(word: &mut WordProgress, alternatives: &[String]) {
    word.alts.clear();
    for alternative in alternatives {
        add_alt(word, alternative);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::study::srs::DAY_MS;

    fn word() -> WordProgress {
        WordProgress {
            word: "かわいい".into(),
            reading: "かわいい".into(),
            gloss_zh: "可爱的".into(),
            jlpt_level: Some("N5".into()),
            stage: WordStage::New,
            streak: 0,
            interval_days: 0.0,
            due_at_ms: 0,
            alts: vec![],
        }
    }

    #[test]
    fn japanese_reading_width_script_punctuation_and_chinese_are_accepted() {
        let word = word();
        for answer in [
            "かわいい",
            "カワイイ",
            "ｶﾜｲｲ",
            " 「カワ、イイ！」 ",
            "可爱的",
        ] {
            assert_eq!(check_answer(&word, answer), Grade::Ok, "{answer}");
        }
        assert_eq!(check_answer(&word, "kawaii"), Grade::Wrong);
        assert_eq!(check_answer(&word, "可愛い"), Grade::Wrong);
        assert_eq!(check_answer(&word, "カワイ"), Grade::Wrong);
        assert_eq!(check_answer(&word, "カワイイー"), Grade::Wrong);
        let mut bridge = word.clone();
        bridge.word = "橋".into();
        bridge.reading = "はし".into();
        assert_eq!(check_answer(&bridge, "橋"), Grade::Ok);
        assert_eq!(check_answer(&bridge, "ハシ"), Grade::Ok);
        assert_eq!(check_answer(&bridge, "箸"), Grade::Wrong);
    }

    #[test]
    fn normalization_handles_combining_marks_case_and_v1_punctuation_set() {
        assert_eq!(normalize_answer(" ｶﾞｯﾂ！ "), "がっつ");
        assert_eq!(normalize_answer("カ\u{3099}ッツ"), "がっつ");
        assert_eq!(normalize_answer("\u{feff}ＡＢＣ…（！）"), "abc");
        // NFKC expands the ellipsis before V1 removes periods.
        assert_eq!(normalize_answer("…"), "");
        assert_eq!(normalize_answer("a:b-ー"), "a:b-ー");
        assert_eq!(normalize_alt(" カワ イイ？ "), "カワイイ?");
    }

    #[test]
    fn force_accept_remembers_and_applies_exactly_one_correct_transition() {
        let mut word = word();
        assert_eq!(grade_answer(&mut word, "可愛い", false, 0), Grade::Wrong);
        assert_eq!(grade_answer(&mut word, " 可愛い ", true, 1), Grade::Ok);
        assert_eq!(word.alts, ["可愛い"]);
        assert_eq!(word.streak, 1);
        assert_eq!(word.interval_days, 1.0);
        assert_eq!(word.due_at_ms, 1 + DAY_MS);
        assert_eq!(grade_answer(&mut word, "可愛い", false, 2), Grade::Ok);
        assert_eq!(word.stage, WordStage::Review);
        assert_eq!(grade_answer(&mut word, "可 愛 イ！", true, 3), Grade::Ok);
        assert_eq!(word.alts, ["可愛い"]);
        assert_eq!(word.stage, WordStage::Mastered);
    }

    #[test]
    fn forced_alternatives_store_scoring_normalization_and_deduplicate_variants() {
        let mut word = word();
        word.word = "橋".into();
        word.reading = "はし".into();
        assert_eq!(grade_answer(&mut word, " ｶﾜｲｲ！ ", true, 0), Grade::Ok);
        assert_eq!(word.alts, ["かわいい"]);
        assert_eq!(grade_answer(&mut word, "カワ イイ？", true, 1), Grade::Ok);
        assert_eq!(word.alts, ["かわいい"]);
        assert_eq!(grade_answer(&mut word, "ハシ", true, 2), Grade::Ok);
        assert_eq!(word.alts, ["かわいい"]);
        assert_eq!(check_answer(&word, "ｶﾜｲｲ"), Grade::Ok);
    }

    #[test]
    fn empty_answers_skip_unless_forced_and_never_create_alts() {
        for answer in ["", " \u{feff}\n", "「！…」"] {
            let mut word = word();
            assert_eq!(grade_answer(&mut word, answer, false, 0), Grade::Skip);
            assert_eq!(grade_answer(&mut word, answer, true, 1), Grade::Ok);
            assert!(word.alts.is_empty());
            assert_eq!(word.streak, 1);
            assert_eq!(word.due_at_ms, 1 + DAY_MS);
        }
    }

    #[test]
    fn each_gloss_component_can_be_an_answer_but_a_substring_cannot() {
        let mut word = word();
        word.gloss_zh = "可爱；招人喜欢／讨人喜欢、惹人喜爱，漂亮/好看".into();
        for answer in ["可爱", "招人喜欢", "讨人喜欢", "惹人喜爱", "漂亮", "好看"]
        {
            assert_eq!(check_answer(&word, answer), Grade::Ok);
        }
        assert_eq!(check_answer(&word, "喜欢"), Grade::Wrong);
    }

    #[test]
    fn alternatives_follow_v1_admin_normalization() {
        let mut word = word();
        set_alts(
            &mut word,
            &[
                "  可愛い ".into(),
                "可 愛い".into(),
                "かわいい".into(),
                "カワイイ".into(),
                "  ".into(),
                "ＡＢＣ？".into(),
                "abc?".into(),
            ],
        );
        assert_eq!(word.alts, ["可愛い", "カワイイ", "ＡＢＣ？"]);
        assert!(remove_alt(&mut word, "ｶﾜｲｲ"));
        assert!(!remove_alt(&mut word, "ない"));
        assert_eq!(check_answer(&word, "ABC!"), Grade::Ok);
    }

    #[test]
    fn pools_are_exclusive_and_unanswered_words_stay_out() {
        let mut words = vec![word(); 5];
        words[1].stage = WordStage::Learning;
        words[2].due_at_ms = 1;
        words[3].stage = WordStage::Review;
        words[4].stage = WordStage::Mastered;
        let pools = pools(&words);
        assert_eq!(pools.wrong.len(), 1);
        assert_eq!(pools.skip.len(), 1);
        assert_eq!(pools.seen.len(), 2);
        assert!(std::ptr::eq(pools.wrong[0], &words[1]));
        assert!(std::ptr::eq(pools.skip[0], &words[2]));
        assert!(std::ptr::eq(pools.seen[0], &words[3]));
        assert!(std::ptr::eq(pools.seen[1], &words[4]));
    }
}
