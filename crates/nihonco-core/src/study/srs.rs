//! V1 review intervals adapted to the four public learning stages.
//!
//! Success progresses through Learning, Review at two consecutive correct answers,
//! and Mastered at three. `interval_days == 0` represents the reset SRS level.
//! A skipped word outside Learning uses New with a nonzero due date so the fixed
//! DTO can distinguish the skip pool from unseen words.

use crate::dto::{WordProgress, WordStage};

pub const REVIEW_STEPS: [u32; 6] = [1, 3, 7, 14, 30, 60];
pub const GRADUATE_STREAK: u32 = 2;
pub const DAY_MS: i64 = 86_400_000;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Grade {
    Ok,
    Wrong,
    Skip,
}

/// Applies the V1 pool transition and schedules the next review in UTC milliseconds.
pub fn apply_result(word: &mut WordProgress, result: Grade, now_ms: i64) {
    match result {
        Grade::Ok => {
            word.streak = word.streak.saturating_add(1);
            word.stage = match word.streak {
                0 | 1 => WordStage::Learning,
                GRADUATE_STREAK => WordStage::Review,
                _ => WordStage::Mastered,
            };
        }
        Grade::Wrong => {
            word.streak = 0;
            word.stage = WordStage::Learning;
        }
        Grade::Skip => {
            word.streak = 0;
            if word.stage != WordStage::Learning {
                word.stage = WordStage::New;
            }
        }
    }
    schedule_review(word, result, now_ms);
}

/// Correct answers advance one step. Skips preserve the step and defer one day.
/// Wrong answers reset the step and defer one day.
pub fn schedule_review(word: &mut WordProgress, result: Grade, now_ms: i64) {
    let days = match result {
        Grade::Ok => {
            let next = REVIEW_STEPS
                .iter()
                .copied()
                .find(|&step| step as f32 > word.interval_days)
                .unwrap_or(*REVIEW_STEPS.last().unwrap());
            // Missing or invalid legacy intervals start at the first step.
            let next = if word.interval_days.is_finite() && word.interval_days >= 0.0 {
                next
            } else {
                REVIEW_STEPS[0]
            };
            word.interval_days = next as f32;
            next
        }
        Grade::Skip => 1,
        Grade::Wrong => {
            word.interval_days = 0.0;
            1
        }
    };
    word.due_at_ms = now_ms.saturating_add(i64::from(days) * DAY_MS);
}

/// Zero is the DTO's missing legacy due date and is immediately reviewable.
pub fn is_due(word: &WordProgress, now_ms: i64) -> bool {
    word.due_at_ms == 0 || word.due_at_ms <= now_ms
}

#[cfg(test)]
mod tests {
    use super::*;

    fn word() -> WordProgress {
        WordProgress {
            word: "橋".into(),
            reading: "はし".into(),
            gloss_zh: "桥".into(),
            jlpt_level: Some("N5".into()),
            stage: WordStage::New,
            streak: 0,
            interval_days: 0.0,
            due_at_ms: 0,
            alts: vec![],
            mastery_stage: 0,
            read_ok: 0,
            write_ok: 0,
            listen_ok: 0,
            speak_ok: 0,
            active_skill: crate::dto::VocabSkill::Read,
            pos_hint: None,
            is_consolidation: false,
        }
    }

    #[test]
    fn correct_answers_progress_through_all_four_stages() {
        let mut word = word();
        assert_eq!(word.stage, WordStage::New);
        for (index, stage) in [WordStage::Learning, WordStage::Review, WordStage::Mastered]
            .into_iter()
            .enumerate()
        {
            apply_result(&mut word, Grade::Ok, 100);
            assert_eq!(word.stage, stage);
            assert_eq!(word.streak, index as u32 + 1);
        }
        assert_eq!(word.interval_days, 7.0);
    }

    #[test]
    fn wrong_and_skip_pools_require_consecutive_correct_answers() {
        for initial in [Grade::Wrong, Grade::Skip] {
            let mut word = word();
            apply_result(&mut word, initial, 0);
            apply_result(&mut word, Grade::Ok, 0);
            assert_eq!(word.stage, WordStage::Learning);
            apply_result(&mut word, Grade::Skip, 0);
            assert_eq!(word.streak, 0);
            assert_eq!(word.stage, WordStage::Learning);
            apply_result(&mut word, Grade::Ok, 0);
            assert_eq!(word.stage, WordStage::Learning);
            apply_result(&mut word, Grade::Ok, 0);
            assert_eq!(word.stage, WordStage::Review);
            apply_result(&mut word, Grade::Wrong, 0);
            assert_eq!(word.stage, WordStage::Learning);
            assert_eq!(word.streak, 0);
        }
    }

    #[test]
    fn skip_keeps_wrong_pool_and_demotes_graduated_words() {
        let mut word = word();
        apply_result(&mut word, Grade::Wrong, 0);
        apply_result(&mut word, Grade::Skip, 0);
        assert_eq!(word.stage, WordStage::Learning);
        word.stage = WordStage::Mastered;
        apply_result(&mut word, Grade::Skip, 0);
        assert_eq!(word.stage, WordStage::New);
    }

    #[test]
    fn schedule_advances_caps_preserves_on_skip_and_resets_on_wrong() {
        let mut word = word();
        for days in [1, 3, 7, 14, 30, 60, 60] {
            schedule_review(&mut word, Grade::Ok, 123);
            assert_eq!(word.interval_days, days as f32);
            assert_eq!(word.due_at_ms, 123 + i64::from(days) * DAY_MS);
        }
        schedule_review(&mut word, Grade::Skip, 456);
        assert_eq!(word.interval_days, 60.0);
        assert_eq!(word.due_at_ms, 456 + DAY_MS);
        schedule_review(&mut word, Grade::Wrong, 789);
        assert_eq!(word.interval_days, 0.0);
        assert_eq!(word.due_at_ms, 789 + DAY_MS);
        schedule_review(&mut word, Grade::Ok, 999);
        assert_eq!(word.interval_days, 1.0);
        assert_eq!(word.due_at_ms, 999 + DAY_MS);
    }

    #[test]
    fn legacy_intervals_and_due_dates_are_supported() {
        let mut word = word();
        assert!(is_due(&word, -1));
        for interval in [f32::NAN, f32::INFINITY, -7.0] {
            word.interval_days = interval;
            schedule_review(&mut word, Grade::Ok, 0);
            assert_eq!(word.interval_days, 1.0);
        }
        word.due_at_ms = 100;
        assert!(!is_due(&word, 99));
        assert!(is_due(&word, 100));
        schedule_review(&mut word, Grade::Ok, i64::MAX);
        assert_eq!(word.due_at_ms, i64::MAX);
        word.streak = u32::MAX;
        apply_result(&mut word, Grade::Ok, 0);
        assert_eq!(word.streak, u32::MAX);
    }
}
