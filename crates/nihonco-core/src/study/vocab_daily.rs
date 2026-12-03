//! Daily vocabulary selection & 5-word × 4-skill ("读 / 写 / 听 / 说") SRS loop.
//!
//! Each study day fixes up to 5 target words; all 4 skills share those exact 5 words
//! (5 × 4 = 20 daily slots). Completing a single skill caps at 5/5 without pulling a 6th word
//! or unlocking "advance to next day". Only once all 20/20 slots are completed can the learner
//! explicitly advance to the next day's 5 words.

use std::collections::{HashMap, HashSet};

use crate::data::{StaticData, WordEntry};
use crate::dto::{
    VocabAnswerRequest, VocabAnswerResult, VocabDailyBatch, VocabDailySlot, VocabDrillMode,
    VocabSkill, WordProgress, WordStage,
};
use crate::error::{CoreError, CoreResult};
use crate::traits::StudyStore;

use super::srs::{self, Grade};
use super::wordbook;

const DAILY_WORDS: usize = 5;
const SKILLS_PER_WORD: usize = 4;
const ALL_SKILLS: [VocabSkill; SKILLS_PER_WORD] = [
    VocabSkill::Read,
    VocabSkill::Write,
    VocabSkill::Listen,
    VocabSkill::Speak,
];
const PAGE_SIZE: u32 = 256;
const DEFAULT_LEVEL: &str = "N4";

/// V1 uses the device's local calendar day, not the UTC day. Bundled SQLite
/// exposes local-time conversion without a separate platform or timezone dependency.
pub(super) fn date_key(now_ms: i64) -> CoreResult<String> {
    let local_date = || {
        let conn = rusqlite::Connection::open_in_memory()?;
        conn.query_row(
            "SELECT date(?1, 'unixepoch', 'localtime')",
            [now_ms.div_euclid(1000)],
            |row| row.get(0),
        )
    };
    local_date().map_err(|err| CoreError::Storage(format!("local study date: {err}")))
}

/// Derives canonical 4-step mastery stage (`1..=5`) for any word (including legacy rows where `mastery_stage == 0`).
pub fn effective_mastery_stage(word: &WordProgress) -> u32 {
    if (1..=5).contains(&word.mastery_stage) {
        return word.mastery_stage;
    }
    match word.stage {
        WordStage::New | WordStage::Learning => 1,
        WordStage::Review => 3,
        WordStage::Mastered => 5,
    }
}

/// Selects the active skill for a word given its mastery stage and drill mode.
pub fn resolve_active_skill(
    word: &WordProgress,
    drill_mode: VocabDrillMode,
    _no_speaking_mode: bool,
    seed: u64,
) -> VocabSkill {
    match drill_mode {
        VocabDrillMode::ReadOnly => VocabSkill::Read,
        VocabDrillMode::WriteOnly => VocabSkill::Write,
        VocabDrillMode::ListenOnly => VocabSkill::Listen,
        VocabDrillMode::SpeakOnly => VocabSkill::Speak,
        VocabDrillMode::SmartCycle => match effective_mastery_stage(word) {
            1 => VocabSkill::Read,
            2 => VocabSkill::Write,
            3 => VocabSkill::Listen,
            4 => VocabSkill::Speak,
            _ => {
                if practice_hash(word, seed).is_multiple_of(2) {
                    VocabSkill::Listen
                } else {
                    VocabSkill::Speak
                }
            }
        },
    }
}

fn practice_hash(word: &WordProgress, seed: u64) -> u64 {
    word.word
        .bytes()
        .fold(seed.wrapping_add(u64::from(word.streak)), |acc, byte| {
            acc.wrapping_mul(131).wrapping_add(u64::from(byte))
        })
}

fn sync_legacy_stage(word: &mut WordProgress) {
    word.stage = match word.mastery_stage {
        0 | 1 => {
            if word.due_at_ms == 0
                && word.streak == 0
                && word.read_ok == 0
                && word.write_ok == 0
                && word.listen_ok == 0
                && word.speak_ok == 0
            {
                WordStage::New
            } else {
                WordStage::Learning
            }
        }
        2 | 3 => WordStage::Learning,
        4 => WordStage::Review,
        _ => WordStage::Mastered,
    };
}

fn increment_skill_stat(word: &mut WordProgress, skill: VocabSkill) {
    match skill {
        VocabSkill::Read => word.read_ok = word.read_ok.saturating_add(1),
        VocabSkill::Write => word.write_ok = word.write_ok.saturating_add(1),
        VocabSkill::Listen => word.listen_ok = word.listen_ok.saturating_add(1),
        VocabSkill::Speak => word.speak_ok = word.speak_ok.saturating_add(1),
    }
}

/// Filters out ultra-short pure-kana interjections (`うん`, `あ`, `え`, `お`, etc.)
/// that are not meaningful vocabulary targets for Listening / Speaking drills.
fn is_excluded_study_word(entry: &WordEntry) -> bool {
    let pos = entry.pos.trim();
    let is_interjection = pos == "感" || pos == "感動詞";
    let is_short_kana = entry.ja.chars().count() <= 2
        && entry
            .ja
            .chars()
            .all(|c| matches!(c, '\u{3041}'..='\u{309f}' | '\u{30a1}'..='\u{30ff}'));
    is_interjection && is_short_kana
}

/// Per-service batch state (the locked `StudyStore` cannot expose its batch table).
/// Answer/SRS state is durable through `StudyStore`; today's 5-word batch, per-skill slot
/// completion, consolidation queue, and manual day advances are kept here for the session.
#[derive(Default)]
pub(crate) struct VocabDaily {
    active: Option<ActiveBatch>,
}

struct ActiveBatch {
    date: String,
    level: String,
    day_round: u32,
    drill_mode: VocabDrillMode,
    no_speaking_mode: bool,
    /// Fixed set of up to 5 words for the current study day.
    words: Vec<WordProgress>,
    /// Completed `(word, skill_discriminant)` slots among `words`.
    completed_slots: HashSet<(String, u8)>,
    /// Tracks whether the learner has used their 1 free retry on a spoken card.
    speak_failures: HashSet<(String, bool)>,
    /// Queued same-skill consolidation retries `(word, skill)` at the end of the mode's cards.
    consolidations: Vec<(String, VocabSkill)>,
    queued_consolidations: HashSet<(String, u8)>,
    /// Words already completed in earlier day rounds on the same calendar date.
    completed_day_words: HashSet<String>,
}

impl ActiveBatch {
    fn total_target(&self) -> u32 {
        (self.words.len() * SKILLS_PER_WORD) as u32
    }

    fn completed_count(&self) -> u32 {
        self.completed_slots.len() as u32
    }

    fn can_advance_day(&self) -> bool {
        !self.words.is_empty() && self.completed_slots.len() >= self.words.len() * SKILLS_PER_WORD
    }

    fn is_slot_done(&self, word: &str, skill: VocabSkill) -> bool {
        self.completed_slots
            .contains(&(word.to_owned(), skill_discriminant(skill)))
    }

    fn all_four_done(&self, word: &str) -> bool {
        ALL_SKILLS.iter().all(|&skill| self.is_slot_done(word, skill))
    }

    fn daily_slots(&self) -> Vec<VocabDailySlot> {
        self.words
            .iter()
            .map(|word| VocabDailySlot {
                word: word.word.clone(),
                reading: word.reading.clone(),
                gloss_zh: word.gloss_zh.clone(),
                read_done: self.is_slot_done(&word.word, VocabSkill::Read),
                write_done: self.is_slot_done(&word.word, VocabSkill::Write),
                listen_done: self.is_slot_done(&word.word, VocabSkill::Listen),
                speak_done: self.is_slot_done(&word.word, VocabSkill::Speak),
            })
            .collect()
    }

    fn build_batch(&self) -> VocabDailyBatch {
        let mode_skill = drill_mode_skill(self.drill_mode);
        let skills_order: &[VocabSkill] = match mode_skill {
            Some(VocabSkill::Read) => &[VocabSkill::Read],
            Some(VocabSkill::Write) => &[VocabSkill::Write],
            Some(VocabSkill::Listen) => &[VocabSkill::Listen],
            Some(VocabSkill::Speak) => &[VocabSkill::Speak],
            None => &ALL_SKILLS,
        };

        let mut items = Vec::new();
        for &skill in skills_order {
            for word in &self.words {
                if !self.is_slot_done(&word.word, skill) {
                    let mut card = word.clone();
                    card.active_skill = skill;
                    card.is_consolidation = false;
                    items.push(card);
                }
            }
        }
        for (word_key, skill) in &self.consolidations {
            if mode_skill.is_none_or(|target| target == *skill) {
                if let Some(word) = self.words.iter().find(|w| &w.word == word_key) {
                    let mut card = word.clone();
                    card.active_skill = *skill;
                    card.is_consolidation = true;
                    items.push(card);
                }
            }
        }

        let (skill_completed_count, skill_target) = match mode_skill {
            Some(skill) => {
                let done = self
                    .words
                    .iter()
                    .filter(|w| self.is_slot_done(&w.word, skill))
                    .count() as u32;
                (done, self.words.len() as u32)
            }
            None => (self.completed_count(), self.total_target()),
        };

        VocabDailyBatch {
            date_key: self.date.clone(),
            total_target: self.total_target(),
            completed_count: self.completed_count(),
            items,
            daily_slots: self.daily_slots(),
            skill_completed_count,
            skill_target,
            can_advance_day: self.can_advance_day(),
            day_round: self.day_round,
            drill_mode: self.drill_mode,
            no_speaking_mode: self.no_speaking_mode,
        }
    }
}

impl VocabDaily {
    pub(crate) fn catalog_changed(&mut self) {
        self.active = None;
    }

    #[cfg(test)]
    pub(crate) fn get(
        &mut self,
        store: &dyn StudyStore,
        data: &StaticData,
        now_ms: i64,
    ) -> CoreResult<VocabDailyBatch> {
        self.get_with_options(store, data, VocabDrillMode::SmartCycle, false, now_ms)
    }

    pub(crate) fn get_with_options(
        &mut self,
        store: &dyn StudyStore,
        data: &StaticData,
        drill_mode: VocabDrillMode,
        no_speaking_mode: bool,
        now_ms: i64,
    ) -> CoreResult<VocabDailyBatch> {
        let active = self.ensure(store, data, drill_mode, no_speaking_mode, now_ms)?;
        Ok(active.build_batch())
    }

    pub(crate) fn advance_day(
        &mut self,
        store: &dyn StudyStore,
        data: &StaticData,
        drill_mode: VocabDrillMode,
        no_speaking_mode: bool,
        now_ms: i64,
    ) -> CoreResult<VocabDailyBatch> {
        let active = self.ensure(store, data, drill_mode, no_speaking_mode, now_ms)?;
        if !active.can_advance_day() {
            return Err(CoreError::InvalidInput(format!(
                "请先完成今日全部 {} 题（{} 词 × 听说读写）后再推进到下一天",
                active.total_target(),
                active.words.len()
            )));
        }
        for word in &active.words {
            active.completed_day_words.insert(word.word.clone());
        }
        let excluded = active.completed_day_words.clone();
        let next_round = active.day_round.saturating_add(1);
        let level = active.level.clone();
        let date = active.date.clone();
        let mut next_words =
            select_items_excluding(data, &level, list_words(store)?, now_ms, &excluded);
        if next_words.is_empty() {
            return Err(CoreError::InvalidInput(
                "当前级别词库已全部学完，可在设置中调整目标 JLPT 级别".into(),
            ));
        }
        for item in &mut next_words {
            item.mastery_stage = effective_mastery_stage(item);
            item.active_skill = resolve_active_skill(item, drill_mode, no_speaking_mode, u64::from(next_round));
            item.is_consolidation = false;
        }
        self.active = Some(ActiveBatch {
            date,
            level,
            day_round: next_round,
            drill_mode,
            no_speaking_mode,
            words: next_words,
            completed_slots: HashSet::new(),
            speak_failures: HashSet::new(),
            consolidations: Vec::new(),
            queued_consolidations: HashSet::new(),
            completed_day_words: excluded,
        });
        Ok(self.active.as_ref().expect("advanced batch").build_batch())
    }

    pub(crate) fn submit(
        &mut self,
        store: &dyn StudyStore,
        data: &StaticData,
        req: &VocabAnswerRequest,
        now_ms: i64,
    ) -> CoreResult<VocabAnswerResult> {
        let key = req.word.trim();
        if key.is_empty() {
            return Err(CoreError::InvalidInput("单词不能为空".into()));
        }
        let active = self.ensure(store, data, req.drill_mode, req.no_speaking_mode, now_ms)?;

        if req.skill.is_none() {
            return self.submit_legacy(store, data, req, now_ms);
        }

        let skill = req.skill.unwrap();
        let word_idx = active.words.iter().position(|item| item.word == key);
        let stored = list_words(store)?.into_iter().find(|item| item.word == key);
        let mut updated = stored
            .or_else(|| word_idx.map(|idx| active.words[idx].clone()))
            .or_else(|| {
                data.word_by_ja(key)
                    .map(|entry| fresh(entry, &active.level, data))
            })
            .ok_or_else(|| CoreError::InvalidInput(format!("找不到单词：{key}")))?;
        if let Some(entry) = data.word_by_ja(key) {
            enrich(&mut updated, entry, data);
        }
        let prev_stage = effective_mastery_stage(&updated);
        updated.mastery_stage = prev_stage;
        updated.active_skill = skill;
        updated.is_consolidation = req.is_consolidation;

        // Empty recording / empty input without explicit give_up never penalizes the learner.
        if !req.give_up && !req.force_accept && req.user_answer.trim().is_empty() {
            return Ok(VocabAnswerResult {
                word: updated.word.clone(),
                correct: false,
                feedback_zh: "未检测到有效输入，请再试一次（本次不计答错）".into(),
                updated,
                srs_settled: false,
                allow_retry: false,
                previous_stage: prev_stage,
                next_stage: prev_stage,
                show_review_card: false,
                queued_consolidation: false,
                fuzzy_accepted: false,
            });
        }

        let (is_correct, fuzzy_accepted) = if req.give_up {
            (false, false)
        } else if req.force_accept {
            let normalized = wordbook::normalize_answer(&req.user_answer);
            if !normalized.is_empty()
                && ![&updated.word, &updated.reading, &updated.gloss_zh]
                    .into_iter()
                    .chain(updated.alts.iter())
                    .any(|cand| wordbook::normalize_answer(cand) == normalized)
            {
                updated.alts.push(normalized);
            }
            (true, false)
        } else {
            let check = wordbook::check_skill_answer(
                &updated,
                skill,
                &req.user_answer,
                req.from_voice,
                req.no_speaking_mode,
            );
            (check.grade == Grade::Ok, check.fuzzy_accepted)
        };

        // Spoken Speak mode (not in no-speaking typing mode) allows 1 free retry on the 1st miss.
        let card = (updated.word.clone(), req.is_consolidation);
        if skill == VocabSkill::Speak
            && !req.no_speaking_mode
            && !is_correct
            && !req.give_up
            && active.speak_failures.insert(card)
        {
            return Ok(VocabAnswerResult {
                word: updated.word.clone(),
                correct: false,
                feedback_zh: format!(
                    "刚才识别为「{}」，还差一点，再试一次（剩余 1 次重试机会）",
                    req.user_answer.trim()
                ),
                updated,
                srs_settled: false,
                allow_retry: true,
                previous_stage: prev_stage,
                next_stage: prev_stage,
                show_review_card: false,
                queued_consolidation: false,
                fuzzy_accepted: false,
            });
        }

        // Case 1: End-of-session consolidation retry (pure consolidation — never promotes or re-demotes).
        if req.is_consolidation {
            if is_correct {
                increment_skill_stat(&mut updated, skill);
                store.upsert_word(&updated)?;
                if let Some(idx) = word_idx {
                    active.words[idx] = updated.clone();
                }
                active
                    .consolidations
                    .retain(|(w, s)| !(w == &updated.word && *s == skill));
            }
            let feedback_zh = if is_correct {
                if fuzzy_accepted {
                    "轮末巩固通过（已按近音容错通过，本次仅巩固不升阶）".into()
                } else {
                    "轮末巩固完成！本次仅巩固记忆，不抵消之前的回退".into()
                }
            } else {
                format!(
                    "轮末巩固未通过，再看一眼复盘卡：{}（{}）",
                    updated.word, updated.reading
                )
            };
            return Ok(VocabAnswerResult {
                word: updated.word.clone(),
                correct: is_correct,
                feedback_zh,
                updated,
                srs_settled: false,
                allow_retry: false,
                previous_stage: prev_stage,
                next_stage: prev_stage,
                show_review_card: !is_correct,
                queued_consolidation: false,
                fuzzy_accepted,
            });
        }

        // Read wrong without give_up: allow unlimited retries without recording wrong/settling.
        if !is_correct && !req.give_up && skill == VocabSkill::Read {
            return Ok(VocabAnswerResult {
                word: updated.word.clone(),
                correct: false,
                feedback_zh: format!(
                    "读音还差一点，再跟着读一次「{}（{}）」（可重试或点击跳过）",
                    updated.word, updated.reading
                ),
                updated,
                srs_settled: false,
                allow_retry: false,
                previous_stage: prev_stage,
                next_stage: prev_stage,
                show_review_card: false,
                queued_consolidation: false,
                fuzzy_accepted: false,
            });
        }

        let slot_key = (updated.word.clone(), skill_discriminant(skill));
        let in_today_batch = word_idx.is_some();
        let already_done_today = active.completed_slots.contains(&slot_key);

        // Re-practicing an already-completed slot from today's 5-word list (e.g. Read word picker):
        // allow freely practicing without double-counting progress or mutating SRS again.
        if already_done_today {
            if is_correct {
                increment_skill_stat(&mut updated, skill);
                store.upsert_word(&updated)?;
                if let Some(idx) = word_idx {
                    active.words[idx] = updated.clone();
                }
            }
            let feedback_zh = if is_correct {
                format!("「{}」今日「{}」已打卡，本次记作巩固复习！", updated.word, skill_label(skill))
            } else {
                format!(
                    "复习未答对，参考答案：{}（{}）— {}",
                    updated.word, updated.reading, updated.gloss_zh
                )
            };
            return Ok(VocabAnswerResult {
                word: updated.word.clone(),
                correct: is_correct,
                feedback_zh,
                updated,
                srs_settled: false,
                allow_retry: false,
                previous_stage: prev_stage,
                next_stage: prev_stage,
                show_review_card: !is_correct,
                queued_consolidation: false,
                fuzzy_accepted,
            });
        }

        let mut queued_consolidation = false;
        let show_review_card: bool;
        let next_stage: u32;
        let feedback_zh: String;

        if in_today_batch {
            active.completed_slots.insert(slot_key);
        }

        if is_correct {
            increment_skill_stat(&mut updated, skill);
            show_review_card = false;
            let completed_all_four = in_today_batch && active.all_four_done(&updated.word);
            if req.used_hint {
                next_stage = prev_stage;
                updated.mastery_stage = next_stage;
                updated.interval_days = 1.0;
                updated.due_at_ms = now_ms.saturating_add(srs::DAY_MS);
                sync_legacy_stage(&mut updated);
                feedback_zh = format!("借助提示答对，本项已记录并保留第 {next_stage} 阶");
            } else if completed_all_four {
                // Completing all 4 skills of a word today promotes/graduates its SRS review schedule.
                next_stage = (prev_stage + 1).min(5);
                updated.mastery_stage = next_stage;
                updated.streak = updated.streak.saturating_add(1);
                if next_stage >= 5 {
                    srs::schedule_review(&mut updated, Grade::Ok, now_ms);
                    feedback_zh = if fuzzy_accepted {
                        "近音容错通过！本词今日听说读写 4 项全部通关，进入长期复习池".into()
                    } else {
                        "本词今日听说读写 4 项全部通关，正式进入长期复习池！".into()
                    };
                } else {
                    updated.interval_days = 1.0;
                    updated.due_at_ms = now_ms.saturating_add(srs::DAY_MS);
                    feedback_zh = if fuzzy_accepted {
                        format!("近音容错通过！本词今日 4 项全部完成，升至第 {next_stage} 阶")
                    } else {
                        format!("本词今日听说读写 4 项全部完成，升至第 {next_stage} 阶！")
                    };
                }
                sync_legacy_stage(&mut updated);
            } else {
                // Single skill passed; advance stage smoothly up to 4 as skills accumulate,
                // while keeping the word in today's 5-word batch for the remaining skills.
                let min_stage = skill_discriminant(skill) as u32;
                next_stage = prev_stage.max(min_stage).min(4);
                updated.mastery_stage = next_stage;
                updated.due_at_ms = now_ms.saturating_add(srs::DAY_MS);
                sync_legacy_stage(&mut updated);
                feedback_zh = if fuzzy_accepted {
                    format!("近音容错通过！「{}」已完成", skill_label(skill))
                } else {
                    format!("答对了！本词「{}」已完成", skill_label(skill))
                };
            }
        } else {
            // Wrong or give-up -> demote 1 stage (floor 1), show full review card, queue same-skill consolidation.
            next_stage = prev_stage.saturating_sub(1).max(1);
            updated.mastery_stage = next_stage;
            updated.streak = 0;
            updated.interval_days = 0.0;
            updated.due_at_ms = now_ms.saturating_add(srs::DAY_MS);
            sync_legacy_stage(&mut updated);
            show_review_card = true;

            let skill_tag = skill_discriminant(skill);
            if in_today_batch
                && active
                    .queued_consolidations
                    .insert((updated.word.clone(), skill_tag))
            {
                active.consolidations.push((updated.word.clone(), skill));
                queued_consolidation = true;
            }
            feedback_zh = if req.give_up {
                if next_stage < prev_stage {
                    format!("已展示复盘卡，回退至第 {next_stage} 阶，本轮末尾再巩固一次")
                } else {
                    "已展示复盘卡，本轮末尾再用本题型巩固一次".into()
                }
            } else if next_stage < prev_stage {
                format!("答错了，回退至第 {next_stage} 阶；本轮末尾再巩固一次")
            } else {
                "答错了，请看复盘卡；本轮末尾再巩固一次".into()
            };
        }

        store.upsert_word(&updated)?;
        if let Some(idx) = word_idx {
            active.words[idx] = updated.clone();
        }

        Ok(VocabAnswerResult {
            word: updated.word.clone(),
            correct: is_correct,
            feedback_zh,
            updated,
            srs_settled: true,
            allow_retry: false,
            previous_stage: prev_stage,
            next_stage,
            show_review_card,
            queued_consolidation,
            fuzzy_accepted,
        })
    }

    fn submit_legacy(
        &mut self,
        store: &dyn StudyStore,
        data: &StaticData,
        req: &VocabAnswerRequest,
        now_ms: i64,
    ) -> CoreResult<VocabAnswerResult> {
        let key = req.word.trim();
        let active = self.active.as_mut().expect("daily batch initialized");
        let index = active.words.iter().position(|item| item.word == key);
        let stored = list_words(store)?.into_iter().find(|item| item.word == key);
        let mut updated = stored
            .or_else(|| index.map(|idx| active.words[idx].clone()))
            .or_else(|| {
                data.word_by_ja(key)
                    .map(|entry| fresh(entry, &active.level, data))
            })
            .ok_or_else(|| CoreError::InvalidInput(format!("找不到单词：{key}")))?;
        if let Some(entry) = data.word_by_ja(key) {
            enrich(&mut updated, entry, data);
        }
        let prev_stage = effective_mastery_stage(&updated);
        let grade =
            wordbook::grade_answer(&mut updated, &req.user_answer, req.force_accept, now_ms);
        updated.mastery_stage = effective_mastery_stage(&updated);
        store.upsert_word(&updated)?;
        if let Some(idx) = index {
            active.words[idx] = updated.clone();
            active
                .completed_slots
                .insert((updated.word.clone(), skill_discriminant(VocabSkill::Read)));
        }
        let feedback_zh = match grade {
            Grade::Ok => "回答正确".into(),
            Grade::Wrong => format!("请再试一次：{}", updated.word),
            Grade::Skip => format!("已跳过：{}", updated.word),
        };
        let next_stage = effective_mastery_stage(&updated);
        Ok(VocabAnswerResult {
            word: updated.word.clone(),
            correct: grade == Grade::Ok,
            feedback_zh,
            updated,
            srs_settled: true,
            allow_retry: false,
            previous_stage: prev_stage,
            next_stage,
            show_review_card: grade != Grade::Ok,
            queued_consolidation: false,
            fuzzy_accepted: false,
        })
    }

    fn ensure(
        &mut self,
        store: &dyn StudyStore,
        data: &StaticData,
        drill_mode: VocabDrillMode,
        no_speaking_mode: bool,
        now_ms: i64,
    ) -> CoreResult<&mut ActiveBatch> {
        let date = date_key(now_ms)?;
        let profile = store.get_memory_profile()?;
        let level = match profile.jlpt_target.as_deref().map(str::trim) {
            Some(level)
                if ["N5", "N4", "N3", "N2", "N1"]
                    .iter()
                    .any(|lv| level.eq_ignore_ascii_case(lv)) =>
            {
                level.to_ascii_uppercase()
            }
            _ => DEFAULT_LEVEL.into(),
        };
        let seed = (now_ms.div_euclid(srs::DAY_MS)) as u64;
        if self.active.as_ref().is_none_or(|active| {
            active.date != date || active.level != level || active.words.is_empty()
        }) {
            let empty = HashSet::new();
            let mut words = select_items_excluding(data, &level, list_words(store)?, now_ms, &empty);
            for item in &mut words {
                item.mastery_stage = effective_mastery_stage(item);
                item.active_skill = resolve_active_skill(item, drill_mode, no_speaking_mode, seed);
                item.is_consolidation = false;
            }
            self.active = Some(ActiveBatch {
                words,
                date,
                level,
                day_round: 1,
                drill_mode,
                no_speaking_mode,
                completed_slots: HashSet::new(),
                speak_failures: HashSet::new(),
                consolidations: Vec::new(),
                queued_consolidations: HashSet::new(),
                completed_day_words: HashSet::new(),
            });
        } else if let Some(active) = self.active.as_mut() {
            active.no_speaking_mode = no_speaking_mode;
            active.drill_mode = drill_mode;
        }
        Ok(self.active.as_mut().expect("daily batch initialized"))
    }
}

fn drill_mode_skill(drill_mode: VocabDrillMode) -> Option<VocabSkill> {
    match drill_mode {
        VocabDrillMode::SmartCycle => None,
        VocabDrillMode::ReadOnly => Some(VocabSkill::Read),
        VocabDrillMode::WriteOnly => Some(VocabSkill::Write),
        VocabDrillMode::ListenOnly => Some(VocabSkill::Listen),
        VocabDrillMode::SpeakOnly => Some(VocabSkill::Speak),
    }
}

fn skill_label(skill: VocabSkill) -> &'static str {
    match skill {
        VocabSkill::Read => "读",
        VocabSkill::Write => "写",
        VocabSkill::Listen => "听",
        VocabSkill::Speak => "说",
    }
}

fn skill_discriminant(skill: VocabSkill) -> u8 {
    match skill {
        VocabSkill::Read => 1,
        VocabSkill::Write => 2,
        VocabSkill::Listen => 3,
        VocabSkill::Speak => 4,
    }
}

fn list_words(store: &dyn StudyStore) -> CoreResult<Vec<WordProgress>> {
    let mut words = Vec::new();
    let mut offset = 0u32;
    loop {
        let page = store.list_words(PAGE_SIZE, offset)?;
        let count = page.len();
        words.extend(page);
        if count < PAGE_SIZE as usize {
            return Ok(words);
        }
        offset = offset
            .checked_add(PAGE_SIZE)
            .ok_or_else(|| CoreError::Storage("too many words to read".into()))?;
    }
}

#[cfg(test)]
fn select_items(
    data: &StaticData,
    level: &str,
    words: Vec<WordProgress>,
    now_ms: i64,
) -> Vec<WordProgress> {
    select_items_excluding(data, level, words, now_ms, &HashSet::new())
}

fn select_items_excluding(
    data: &StaticData,
    level: &str,
    words: Vec<WordProgress>,
    now_ms: i64,
    excluded: &HashSet<String>,
) -> Vec<WordProgress> {
    let known: HashMap<_, _> = words
        .into_iter()
        .map(|word| (word.word.clone(), word))
        .collect();
    let curriculum: HashMap<_, _> = data
        .study_words(level)
        .filter(|entry| !is_excluded_study_word(entry))
        .map(|entry| (entry.ja.as_str(), entry))
        .collect();
    let mut due: Vec<_> = known
        .values()
        .filter(|word| {
            !excluded.contains(&word.word)
                && !untouched(word)
                && srs::is_due(word, now_ms)
                && data
                    .word_by_ja(&word.word)
                    .is_none_or(|entry| !is_excluded_study_word(entry))
                && (curriculum.contains_key(word.word.as_str())
                    || word
                        .jlpt_level
                        .as_deref()
                        .map(str::trim)
                        .filter(|lv| !lv.is_empty())
                        .map_or_else(
                            || data.word_by_ja(&word.word).is_none(),
                            |lv| lv.eq_ignore_ascii_case(level),
                        ))
        })
        .collect();
    due.sort_unstable_by(|a, b| {
        a.due_at_ms
            .cmp(&b.due_at_ms)
            .then_with(|| a.word.cmp(&b.word))
    });
    let mut items: Vec<_> = due
        .into_iter()
        .take(DAILY_WORDS)
        .map(|word| {
            let mut word = word.clone();
            if let Some(entry) = curriculum
                .get(word.word.as_str())
                .copied()
                .or_else(|| data.word_by_ja(&word.word))
            {
                enrich(&mut word, entry, data);
            }
            word
        })
        .collect();
    let fresh_words = data
        .study_words(level)
        .filter(|entry| !is_excluded_study_word(entry) && !excluded.contains(&entry.ja))
        .filter_map(|entry| match known.get(&entry.ja) {
            Some(word) if !untouched(word) => None,
            Some(word) => {
                let mut word = word.clone();
                enrich(&mut word, entry, data);
                word.jlpt_level = Some(level.into());
                Some(word)
            }
            None => Some(fresh(entry, level, data)),
        });
    items.extend(fresh_words.take(DAILY_WORDS - items.len()));
    items
}

fn untouched(word: &WordProgress) -> bool {
    word.stage == WordStage::New
        && word.due_at_ms == 0
        && word.streak == 0
        && word.interval_days == 0.0
        && word.mastery_stage <= 1
        && word.read_ok == 0
        && word.write_ok == 0
        && word.listen_ok == 0
        && word.speak_ok == 0
}

fn fresh(entry: &WordEntry, level: &str, data: &StaticData) -> WordProgress {
    let mut word = WordProgress {
        word: entry.ja.clone(),
        reading: String::new(),
        gloss_zh: String::new(),
        jlpt_level: None,
        stage: WordStage::New,
        streak: 0,
        interval_days: 0.0,
        due_at_ms: 0,
        alts: Vec::new(),
        mastery_stage: 1,
        read_ok: 0,
        write_ok: 0,
        listen_ok: 0,
        speak_ok: 0,
        active_skill: VocabSkill::Read,
        pos_hint: None,
        is_consolidation: false,
    };
    enrich(&mut word, entry, data);
    if matches!(level, "N5" | "N4") && entry.level == "N5–N4" {
        word.jlpt_level = Some(level.into());
    }
    word
}

fn enrich(word: &mut WordProgress, entry: &WordEntry, data: &StaticData) {
    let has_kana = |s: &str| {
        s.contains(|c: char| matches!(c, '\u{3041}'..='\u{309f}' | '\u{30a1}'..='\u{30ff}'))
    };
    if !has_kana(&word.reading) {
        if has_kana(&entry.kana) {
            word.reading.clone_from(&entry.kana);
        } else if has_kana(&entry.ja) {
            word.reading = wordbook::normalize_answer(&entry.ja);
        } else if word.reading.is_empty() {
            word.reading.clone_from(&entry.kana);
        }
    }
    if word.gloss_zh.trim().is_empty() {
        word.gloss_zh.clone_from(&entry.zh);
    }
    if word.jlpt_level.is_none() {
        word.jlpt_level = Some(entry.level.clone());
    }
    if word.pos_hint.is_none() {
        let pos = entry.pos.trim();
        let homophone_count = data.words_by_kana(&word.reading).len();
        if homophone_count > 1 && !pos.is_empty() {
            word.pos_hint = Some(format!("同音词提示 · 词性：{pos}"));
        } else if !pos.is_empty() {
            word.pos_hint = Some(format!("词性：{pos}"));
        } else if homophone_count > 1 {
            word.pos_hint = Some("注意：存在同音词，可按释义近义自评".into());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::service::InMemoryStudyStore;

    const TODAY: i64 = 1_705_316_400_000;

    fn progress(key: &str, stage: WordStage, due_at_ms: i64, level: &str) -> WordProgress {
        WordProgress {
            word: key.into(),
            reading: "かな".into(),
            gloss_zh: String::new(),
            jlpt_level: Some(level.into()),
            stage,
            streak: 0,
            interval_days: 0.0,
            due_at_ms,
            alts: Vec::new(),
            mastery_stage: 0,
            read_ok: 0,
            write_ok: 0,
            listen_ok: 0,
            speak_ok: 0,
            active_skill: VocabSkill::Read,
            pos_hint: None,
            is_consolidation: false,
        }
    }

    fn skill_req(word: &str, answer: &str, skill: VocabSkill) -> VocabAnswerRequest {
        VocabAnswerRequest {
            word: word.into(),
            user_answer: answer.into(),
            force_accept: false,
            skill: Some(skill),
            drill_mode: VocabDrillMode::SmartCycle,
            used_hint: false,
            give_up: false,
            is_consolidation: false,
            no_speaking_mode: false,
            from_voice: false,
        }
    }

    #[test]
    fn overdue_and_legacy_reviews_are_followed_by_new_words_in_curriculum_order() {
        let data = StaticData::bundled_vocab().unwrap();
        let first = &data
            .study_words("N4")
            .find(|e| !is_excluded_study_word(e))
            .unwrap()
            .ja;
        let items = select_items(
            &data,
            "N4",
            vec![
                progress(first, WordStage::Learning, TODAY + 1, "N4"),
                progress("overdue", WordStage::Mastered, TODAY - 1, "N4"),
                progress("legacy", WordStage::Review, 0, "N4"),
                progress("other level", WordStage::Review, TODAY - 2, "N5"),
            ],
            TODAY,
        );
        assert_eq!(items.len(), DAILY_WORDS);
        assert_eq!(items[0].word, "legacy");
        assert_eq!(items[1].word, "overdue");
        assert!(items[2..].iter().map(|item| &item.word).eq(data
            .study_words("N4")
            .filter(|e| !is_excluded_study_word(e))
            .skip(1)
            .take(DAILY_WORDS - 2)
            .map(|entry| &entry.ja)));
    }

    #[test]
    fn filters_out_short_interjections_like_un() {
        let data = StaticData::bundled_vocab().unwrap();
        let un = data.word_by_ja("うん").expect("うん exists in jlpt.json");
        assert!(is_excluded_study_word(un));
        let luck = data.word_by_ja("運").expect("運 exists in jlpt.json");
        assert!(!is_excluded_study_word(luck));
    }

    #[test]
    fn five_words_shared_across_four_skills_and_advance_requires_all_twenty() {
        let data = StaticData::bundled_vocab().unwrap();
        let store = InMemoryStudyStore::default();
        let mut daily = VocabDaily::default();

        let read_batch = daily
            .get_with_options(&store, &data, VocabDrillMode::ReadOnly, false, TODAY)
            .unwrap();
        assert_eq!(read_batch.daily_slots.len(), 5);
        assert_eq!(read_batch.total_target, 20);
        assert_eq!(read_batch.skill_target, 5);
        assert_eq!(read_batch.items.len(), 5);
        assert!(!read_batch.can_advance_day);

        let first_word = read_batch.items[0].clone();
        // Complete all 5 Read cards.
        for card in &read_batch.items {
            let mut req = skill_req(&card.word, &card.reading, VocabSkill::Read);
            req.drill_mode = VocabDrillMode::ReadOnly;
            let res = daily.submit(&store, &data, &req, TODAY).unwrap();
            assert!(res.correct);
        }

        // Read is now capped at 5/5 (0 unfinished read cards), and advancing day is STILL forbidden!
        let read_after = daily
            .get_with_options(&store, &data, VocabDrillMode::ReadOnly, false, TODAY)
            .unwrap();
        assert_eq!(read_after.skill_completed_count, 5);
        assert_eq!(read_after.completed_count, 5);
        assert!(read_after.items.is_empty());
        assert!(!read_after.can_advance_day);
        assert!(daily
            .advance_day(&store, &data, VocabDrillMode::ReadOnly, false, TODAY)
            .is_err());

        // Switching to Write shows the EXACT SAME 5 words (starting with `first_word`)!
        let write_batch = daily
            .get_with_options(&store, &data, VocabDrillMode::WriteOnly, false, TODAY)
            .unwrap();
        assert_eq!(write_batch.items.len(), 5);
        assert_eq!(write_batch.items[0].word, first_word.word);

        // Complete Write, Listen, and Speak for all 5 words (using no_speaking_mode typing for Speak!).
        for card in &write_batch.items {
            let mut req = skill_req(&card.word, &card.reading, VocabSkill::Write);
            req.drill_mode = VocabDrillMode::WriteOnly;
            assert!(daily.submit(&store, &data, &req, TODAY).unwrap().correct);
        }
        let listen_batch = daily
            .get_with_options(&store, &data, VocabDrillMode::ListenOnly, false, TODAY)
            .unwrap();
        for card in &listen_batch.items {
            let mut req = skill_req(&card.word, &card.gloss_zh, VocabSkill::Listen);
            req.drill_mode = VocabDrillMode::ListenOnly;
            assert!(daily.submit(&store, &data, &req, TODAY).unwrap().correct);
        }
        let speak_batch = daily
            .get_with_options(&store, &data, VocabDrillMode::SpeakOnly, true, TODAY)
            .unwrap();
        assert_eq!(speak_batch.items.len(), 5);
        for card in &speak_batch.items {
            let mut req = skill_req(&card.word, &card.reading, VocabSkill::Speak);
            req.drill_mode = VocabDrillMode::SpeakOnly;
            req.no_speaking_mode = true;
            assert!(daily.submit(&store, &data, &req, TODAY).unwrap().correct);
        }

        // Now all 20/20 are done -> can_advance_day becomes true!
        let done_batch = daily
            .get_with_options(&store, &data, VocabDrillMode::SmartCycle, true, TODAY)
            .unwrap();
        assert_eq!(done_batch.completed_count, 20);
        assert!(done_batch.can_advance_day);

        let next_day = daily
            .advance_day(&store, &data, VocabDrillMode::SmartCycle, true, TODAY)
            .unwrap();
        assert_eq!(next_day.day_round, 2);
        assert_eq!(next_day.completed_count, 0);
        assert_eq!(next_day.daily_slots.len(), 5);
        assert!(!next_day.can_advance_day);
        assert!(next_day
            .daily_slots
            .iter()
            .all(|slot| slot.word != first_word.word));
    }

    #[test]
    fn spoken_mode_allows_one_retry_and_skip_settles_immediately() {
        let data = StaticData::bundled_vocab().unwrap();
        let store = InMemoryStudyStore::default();
        let mut daily = VocabDaily::default();
        let batch = daily
            .get_with_options(&store, &data, VocabDrillMode::SpeakOnly, false, TODAY)
            .unwrap();
        let item = batch.items[0].clone();

        // 1st spoken miss grants 1 free retry.
        let first_miss = daily
            .submit(
                &store,
                &data,
                &skill_req(&item.word, "まちがい", VocabSkill::Speak),
                TODAY,
            )
            .unwrap();
        assert!(first_miss.allow_retry && !first_miss.srs_settled && !first_miss.show_review_card);

        // 2nd miss settles with review card + consolidation.
        let second_miss = daily
            .submit(
                &store,
                &data,
                &skill_req(&item.word, "まちがい", VocabSkill::Speak),
                TODAY,
            )
            .unwrap();
        assert!(!second_miss.allow_retry && second_miss.srs_settled);
        assert!(second_miss.show_review_card && second_miss.queued_consolidation);

        // Skip on a different word settles immediately without retry.
        let item2 = batch.items[1].clone();
        let mut skip = skill_req(&item2.word, "", VocabSkill::Speak);
        skip.give_up = true;
        let res = daily.submit(&store, &data, &skip, TODAY).unwrap();
        assert!(res.srs_settled && res.show_review_card && res.queued_consolidation);
        assert!(!res.allow_retry);
    }

    #[test]
    fn completion_resets_on_new_date_or_level() {
        let data = StaticData::bundled_vocab().unwrap();
        let store = InMemoryStudyStore::default();
        let mut daily = VocabDaily::default();
        let first = daily.get(&store, &data, TODAY).unwrap();
        assert_eq!(first.daily_slots.len(), 5);
        let req = VocabAnswerRequest {
            word: first.items[0].word.clone(),
            user_answer: String::new(),
            force_accept: false,
            skill: None,
            drill_mode: VocabDrillMode::SmartCycle,
            used_hint: false,
            give_up: false,
            is_consolidation: false,
            no_speaking_mode: false,
            from_voice: false,
        };
        assert!(!daily.submit(&store, &data, &req, TODAY).unwrap().correct);
        assert!(!daily.submit(&store, &data, &req, TODAY).unwrap().correct);
        assert_eq!(daily.get(&store, &data, TODAY).unwrap().completed_count, 1);
        let tomorrow = daily.get(&store, &data, TODAY + srs::DAY_MS).unwrap();
        assert_ne!(first.date_key, tomorrow.date_key);
        assert_eq!(tomorrow.completed_count, 0);
        let mut profile = store.get_memory_profile().unwrap();
        profile.jlpt_target = Some(" n3 ".into());
        store.save_memory_profile(&profile).unwrap();
        let n3 = daily.get(&store, &data, TODAY + srs::DAY_MS).unwrap();
        assert_eq!(
            n3.daily_slots[0].word,
            data.study_words("N3")
                .find(|e| !is_excluded_study_word(e))
                .unwrap()
                .ja
        );
    }
}
