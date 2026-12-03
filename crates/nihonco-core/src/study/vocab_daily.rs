//! Daily vocabulary selection & 4-step SRS loop ("读 → 写 → 听 → 说 → 长期复习").

use std::collections::{HashMap, HashSet};

use crate::data::{StaticData, WordEntry};
use crate::dto::{
    VocabAnswerRequest, VocabAnswerResult, VocabDailyBatch, VocabDrillMode, VocabSkill,
    WordProgress, WordStage,
};
use crate::error::{CoreError, CoreResult};
use crate::traits::StudyStore;

use super::srs::{self, Grade};
use super::wordbook;

const TOTAL_TARGET: usize = 20;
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

/// Selects the active skill for a word given its mastery stage, drill mode, and deterministic tie-breaker.
pub fn resolve_active_skill(
    word: &WordProgress,
    drill_mode: VocabDrillMode,
    no_speaking_mode: bool,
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
            4 if no_speaking_mode => {
                if practice_hash(word, seed).is_multiple_of(2) {
                    VocabSkill::Listen
                } else {
                    VocabSkill::Write
                }
            }
            4 => VocabSkill::Speak,
            _ if no_speaking_mode => VocabSkill::Listen,
            _ => {
                // Stage 5 long-term review alternates randomly/deterministically between Listen and Speak.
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

fn skill_matches_stage(mastery_stage: u32, skill: VocabSkill) -> bool {
    match mastery_stage {
        1 => skill == VocabSkill::Read,
        2 => skill == VocabSkill::Write,
        3 => skill == VocabSkill::Listen,
        4 => skill == VocabSkill::Speak,
        5 => matches!(skill, VocabSkill::Listen | VocabSkill::Speak),
        _ => false,
    }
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

/// Per-service batch state (the locked `StudyStore` cannot expose its batch table).
/// Answer/SRS state is durable through `StudyStore`; batch order, consolidation queue, and completion
/// are kept here for the lifetime of the service. The lock lives in `CoreService`.
#[derive(Default)]
pub(crate) struct VocabDaily {
    active: Option<ActiveBatch>,
}

struct ActiveBatch {
    date: String,
    level: String,
    drill_mode: VocabDrillMode,
    no_speaking_mode: bool,
    items: Vec<WordProgress>,
    answered: HashSet<String>,
    /// Tracks words whose SRS progression has already been settled once in this batch.
    settled: HashSet<String>,
    speak_failures: HashSet<(String, bool)>,
    /// Tracks `(word, skill)` consolidation cards already queued at the tail of this batch.
    queued_consolidations: HashSet<(String, u8)>,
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
        if no_speaking_mode && drill_mode == VocabDrillMode::SpeakOnly {
            return Ok(VocabDailyBatch {
                date_key: date_key(now_ms)?,
                total_target: 0,
                completed_count: 0,
                items: Vec::new(),
                drill_mode,
                no_speaking_mode,
            });
        }
        let active = self.ensure(store, data, drill_mode, no_speaking_mode, now_ms)?;
        Ok(VocabDailyBatch {
            date_key: active.date.clone(),
            total_target: TOTAL_TARGET as u32,
            completed_count: active.answered.len() as u32,
            items: active
                .items
                .iter()
                .filter(|item| !no_speaking_mode || item.active_skill != VocabSkill::Speak)
                .cloned()
                .collect(),
            drill_mode: active.drill_mode,
            no_speaking_mode: active.no_speaking_mode,
        })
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
        if req.no_speaking_mode && req.skill == Some(VocabSkill::Speak) {
            return Err(CoreError::InvalidInput(
                "免开口模式下无法使用「说」练习".into(),
            ));
        }
        let active = self.ensure(store, data, req.drill_mode, req.no_speaking_mode, now_ms)?;

        // Legacy compatibility path when caller does not specify a 4-step skill.
        if req.skill.is_none() {
            return self.submit_legacy(store, data, req, now_ms);
        }

        let skill = req.skill.unwrap();
        let index = active
            .items
            .iter()
            .position(|item| item.word == key && item.is_consolidation == req.is_consolidation)
            .or_else(|| active.items.iter().position(|item| item.word == key));
        let stored = list_words(store)?.into_iter().find(|item| item.word == key);
        let mut updated = stored
            .or_else(|| index.map(|idx| active.items[idx].clone()))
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

        // Evaluate answer accuracy for the current skill.
        let (is_correct, fuzzy_accepted) = if req.give_up {
            (false, false)
        } else if req.force_accept {
            // Remember user-confirmed Chinese synonym / alternate answer for Listen/Speak.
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

        let card = (updated.word.clone(), req.is_consolidation);
        if skill == VocabSkill::Speak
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

        if req.no_speaking_mode && req.drill_mode == VocabDrillMode::SmartCycle && prev_stage == 4 {
            if is_correct {
                increment_skill_stat(&mut updated, skill);
                store.upsert_word(&updated)?;
            }
            if let Some(idx) = index {
                active.items[idx] = updated.clone();
            }
            active.answered.insert(updated.word.clone());
            return Ok(VocabAnswerResult {
                word: updated.word.clone(),
                correct: is_correct,
                feedback_zh: "免开口模式下暂留第 4 阶，开启语音完成“说”后即可进入长期复习".into(),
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

        // Case 1: End-of-session consolidation retry (pure consolidation — never promotes or re-demotes).
        if req.is_consolidation {
            if is_correct {
                increment_skill_stat(&mut updated, skill);
                store.upsert_word(&updated)?;
                if let Some(idx) = index {
                    active.items[idx] = updated.clone();
                }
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

        // Determine whether this answer is eligible to settle SRS progression:
        // - Must not have already settled once in this batch (one answer settles at most once).
        // - In SmartCycle: always eligible.
        // - In dedicated drills (ReadOnly/WriteOnly/ListenOnly/SpeakOnly): ONLY eligible if the word
        //   is due (or untouched) AND the drill skill matches the word's current stage (no skipping).
        let already_settled = active.settled.contains(&updated.word);
        let is_due_or_new = untouched(&updated) || srs::is_due(&updated, now_ms);
        let srs_eligible = !already_settled
            && match req.drill_mode {
                VocabDrillMode::SmartCycle => true,
                VocabDrillMode::ReadOnly
                | VocabDrillMode::WriteOnly
                | VocabDrillMode::ListenOnly
                | VocabDrillMode::SpeakOnly => {
                    is_due_or_new && skill_matches_stage(prev_stage, skill)
                }
            };

        // Case 2: Off-stage dedicated drill (or already settled once) -> record practice stats only.
        if !srs_eligible {
            if is_correct {
                increment_skill_stat(&mut updated, skill);
                store.upsert_word(&updated)?;
                if let Some(idx) = index {
                    active.items[idx] = updated.clone();
                }
                active.answered.insert(updated.word.clone());
            }
            let feedback_zh = if is_correct {
                if already_settled {
                    "本词本轮已结算过进度，本次仅计练习巩固".into()
                } else {
                    format!(
                        "专项练习通过（当前阶段为第 {} 阶，专项不跳级、不影响原复习计划）",
                        prev_stage
                    )
                }
            } else {
                format!(
                    "专项练习未答对，参考答案：{}（{}）— {}",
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

        // Case 3: SRS-eligible settlement!
        // Stage 1 (Read) wrong without give_up: allow unlimited retries without recording wrong/settling.
        if !is_correct && !req.give_up && prev_stage == 1 && skill == VocabSkill::Read {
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

        let mut queued_consolidation = false;
        let show_review_card: bool;
        let next_stage: u32;
        let feedback_zh: String;

        if is_correct {
            increment_skill_stat(&mut updated, skill);
            show_review_card = false;
            if req.used_hint {
                // Used hint -> hold current stage and schedule sooner (1 day).
                next_stage = prev_stage;
                updated.mastery_stage = next_stage;
                updated.interval_days = 1.0;
                updated.due_at_ms = now_ms.saturating_add(srs::DAY_MS);
                sync_legacy_stage(&mut updated);
                feedback_zh = format!("借助提示答对，保留第 {next_stage} 阶并提前安排复习");
            } else if prev_stage < 5 {
                // Unassisted correct -> promote 1 stage (4 -> 5 graduates into long-term review).
                next_stage = prev_stage + 1;
                updated.mastery_stage = next_stage;
                updated.streak = updated.streak.saturating_add(1);
                if next_stage >= 5 {
                    srs::schedule_review(&mut updated, Grade::Ok, now_ms);
                    feedback_zh = if fuzzy_accepted {
                        "近音容错通过！四步全部独立通关，正式进入长期复习池".into()
                    } else {
                        "四步全部独立通关！正式进入长期复习池".into()
                    };
                } else {
                    updated.interval_days = 1.0;
                    updated.due_at_ms = now_ms.saturating_add(srs::DAY_MS);
                    feedback_zh = if fuzzy_accepted {
                        format!(
                            "近音容错通过！升至第 {next_stage} 阶（{}）",
                            stage_label(next_stage)
                        )
                    } else {
                        format!(
                            "独立答对！升至第 {next_stage} 阶（{}）",
                            stage_label(next_stage)
                        )
                    };
                }
                sync_legacy_stage(&mut updated);
            } else {
                // Already in Stage 5 long-term review -> advance SRS interval.
                next_stage = 5;
                updated.mastery_stage = 5;
                updated.streak = updated.streak.saturating_add(1);
                srs::schedule_review(&mut updated, Grade::Ok, now_ms);
                sync_legacy_stage(&mut updated);
                feedback_zh = if fuzzy_accepted {
                    format!(
                        "长期复习近音通过！下次复习间隔 {} 天",
                        updated.interval_days.round() as u32
                    )
                } else {
                    format!(
                        "长期复习通过！下次复习间隔 {} 天",
                        updated.interval_days.round() as u32
                    )
                };
            }
        } else {
            // Wrong or give-up -> demote 1 stage (floor 1), show full review card, queue same-skill consolidation at end of session.
            next_stage = prev_stage.saturating_sub(1).max(1);
            updated.mastery_stage = next_stage;
            updated.streak = 0;
            updated.interval_days = 0.0;
            updated.due_at_ms = now_ms.saturating_add(srs::DAY_MS);
            sync_legacy_stage(&mut updated);
            show_review_card = true;

            let skill_tag = skill_discriminant(skill);
            if active
                .queued_consolidations
                .insert((updated.word.clone(), skill_tag))
            {
                let mut retry_card = updated.clone();
                retry_card.active_skill = skill;
                retry_card.is_consolidation = true;
                active.items.push(retry_card);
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
        active.settled.insert(updated.word.clone());
        active.answered.insert(updated.word.clone());
        if let Some(idx) = index {
            active.items[idx] = updated.clone();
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
        let index = active.items.iter().position(|item| item.word == key);
        let stored = list_words(store)?.into_iter().find(|item| item.word == key);
        let mut updated = stored
            .or_else(|| index.map(|idx| active.items[idx].clone()))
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
            active.items[idx] = updated.clone();
            active.answered.insert(updated.word.clone());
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
        if no_speaking_mode && drill_mode == VocabDrillMode::SpeakOnly {
            return Err(CoreError::InvalidInput(
                "免开口模式下无法使用「说」练习".into(),
            ));
        }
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
            active.date != date || active.level != level || active.items.is_empty()
        }) {
            let mut items = select_items(data, &level, list_words(store)?, now_ms);
            for item in &mut items {
                item.mastery_stage = effective_mastery_stage(item);
                item.active_skill = resolve_active_skill(item, drill_mode, no_speaking_mode, seed);
                item.is_consolidation = false;
            }
            self.active = Some(ActiveBatch {
                items,
                date,
                level,
                drill_mode,
                no_speaking_mode,
                answered: HashSet::new(),
                settled: HashSet::new(),
                speak_failures: HashSet::new(),
                queued_consolidations: HashSet::new(),
            });
        } else if let Some(active) = self.active.as_mut() {
            if active.drill_mode != drill_mode || active.no_speaking_mode != no_speaking_mode {
                active.no_speaking_mode = no_speaking_mode;
                active.drill_mode = drill_mode;
                for item in &mut active.items {
                    if !item.is_consolidation {
                        item.mastery_stage = effective_mastery_stage(item);
                        item.active_skill =
                            resolve_active_skill(item, drill_mode, no_speaking_mode, seed);
                    }
                }
            }
        }
        Ok(self.active.as_mut().expect("daily batch initialized"))
    }
}

fn stage_label(stage: u32) -> &'static str {
    match stage {
        1 => "读",
        2 => "写",
        3 => "听",
        4 => "说",
        _ => "长期复习",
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

fn select_items(
    data: &StaticData,
    level: &str,
    words: Vec<WordProgress>,
    now_ms: i64,
) -> Vec<WordProgress> {
    let known: HashMap<_, _> = words
        .into_iter()
        .map(|word| (word.word.clone(), word))
        .collect();
    let curriculum: HashMap<_, _> = data
        .study_words(level)
        .map(|entry| (entry.ja.as_str(), entry))
        .collect();
    let mut due: Vec<_> = known
        .values()
        .filter(|word| {
            !untouched(word)
                && srs::is_due(word, now_ms)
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
        .take(TOTAL_TARGET)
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
    items.extend(fresh_words.take(TOTAL_TARGET - items.len()));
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
        let first = &data.study_words("N4").next().unwrap().ja;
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
        assert_eq!(items.len(), TOTAL_TARGET);
        assert_eq!(items[0].word, "legacy");
        assert_eq!(items[1].word, "overdue");
        assert!(items[2..].iter().map(|item| &item.word).eq(data
            .study_words("N4")
            .skip(1)
            .take(18)
            .map(|entry| &entry.ja)));
    }

    #[test]
    fn completion_counts_distinct_attempts_and_resets_on_a_new_date_or_level() {
        let data = StaticData::bundled_vocab().unwrap();
        let store = InMemoryStudyStore::default();
        let mut daily = VocabDaily::default();
        let first = daily.get(&store, &data, TODAY).unwrap();
        assert_eq!(
            first.items.first().unwrap().jlpt_level.as_deref(),
            Some("N4")
        );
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
        assert_eq!(n3.items[0].word, data.study_words("N3").next().unwrap().ja);
    }

    #[test]
    fn four_step_cycle_promotes_gradually_and_demotes_with_non_promoting_consolidation() {
        let data = StaticData::bundled_vocab().unwrap();
        let store = InMemoryStudyStore::default();
        let mut daily = VocabDaily::default();
        let batch = daily.get(&store, &data, TODAY).unwrap();
        let item = batch.items[0].clone();
        assert_eq!(item.mastery_stage, 1);
        assert_eq!(item.active_skill, VocabSkill::Read);

        // Stage 1 (Read): empty voice never counts as wrong.
        let empty = daily
            .submit(
                &store,
                &data,
                &skill_req(&item.word, "", VocabSkill::Read),
                TODAY,
            )
            .unwrap();
        assert!(!empty.correct && !empty.srs_settled);

        // Stage 1 -> 2 on unassisted Read.
        let r1 = daily
            .submit(
                &store,
                &data,
                &skill_req(&item.word, &item.reading, VocabSkill::Read),
                TODAY,
            )
            .unwrap();
        assert!(r1.correct && r1.srs_settled && r1.next_stage == 2);

        // Duplicate submit in same batch does NOT double-promote.
        let dup = daily
            .submit(
                &store,
                &data,
                &skill_req(&item.word, &item.reading, VocabSkill::Write),
                TODAY,
            )
            .unwrap();
        assert!(dup.correct && !dup.srs_settled && dup.next_stage == 2);

        // Day 2: Stage 2 (Write) with hint holds at Stage 2.
        let day2 = TODAY + srs::DAY_MS;
        let mut hinted = skill_req(&item.word, &item.reading, VocabSkill::Write);
        hinted.used_hint = true;
        let r2_hint = daily.submit(&store, &data, &hinted, day2).unwrap();
        assert!(r2_hint.correct && r2_hint.srs_settled && r2_hint.next_stage == 2);

        // Day 3: Stage 2 -> 3 unassisted.
        let day3 = day2 + srs::DAY_MS;
        let r2 = daily
            .submit(
                &store,
                &data,
                &skill_req(&item.word, &item.reading, VocabSkill::Write),
                day3,
            )
            .unwrap();
        assert!(r2.correct && r2.next_stage == 3);

        // Day 4: Stage 3 (Listen) -> 4 unassisted (not graduated yet!).
        let day4 = day3 + srs::DAY_MS;
        let r3 = daily
            .submit(
                &store,
                &data,
                &skill_req(&item.word, &item.gloss_zh, VocabSkill::Listen),
                day4,
            )
            .unwrap();
        assert!(r3.correct && r3.next_stage == 4);
        assert_ne!(r3.updated.stage, WordStage::Mastered);

        // The first spoken miss leaves the card open. The second one settles SRS.
        let day5 = day4 + srs::DAY_MS;
        let first_miss = daily
            .submit(
                &store,
                &data,
                &skill_req(&item.word, "まちがい", VocabSkill::Speak),
                day5,
            )
            .unwrap();
        assert!(first_miss.allow_retry && !first_miss.srs_settled && !first_miss.show_review_card);
        assert_eq!(first_miss.next_stage, 4);
        let r4_fail = daily
            .submit(
                &store,
                &data,
                &skill_req(&item.word, "まちがい", VocabSkill::Speak),
                day5,
            )
            .unwrap();
        assert!(!r4_fail.correct && r4_fail.srs_settled);
        assert_eq!(r4_fail.previous_stage, 4);
        assert_eq!(r4_fail.next_stage, 3);
        assert!(r4_fail.show_review_card && r4_fail.queued_consolidation);

        // End-of-session consolidation passes Speak, but MUST NOT promote stage back to 4!
        let mut consol = skill_req(&item.word, &item.reading, VocabSkill::Speak);
        consol.is_consolidation = true;
        consol.user_answer = "まちがい".into();
        assert!(
            daily
                .submit(&store, &data, &consol, day5)
                .unwrap()
                .allow_retry
        );
        consol.user_answer.clone_from(&item.reading);
        let rc = daily.submit(&store, &data, &consol, day5).unwrap();
        assert!(rc.correct && !rc.srs_settled && rc.next_stage == 3);
        assert_eq!(store.list_words(10, 0).unwrap()[0].mastery_stage, 3);
    }

    #[test]
    fn dedicated_drill_never_skips_stages_and_only_settles_matching_due_stage() {
        let data = StaticData::bundled_vocab().unwrap();
        let store = InMemoryStudyStore::default();
        let mut daily = VocabDaily::default();
        let batch = daily
            .get_with_options(&store, &data, VocabDrillMode::ListenOnly, false, TODAY)
            .unwrap();
        let item = batch.items[0].clone();
        assert_eq!(item.mastery_stage, 1);
        assert_eq!(item.active_skill, VocabSkill::Listen);

        // Word is Stage 1, practicing ListenOnly -> records listen_ok but MUST NOT skip to Stage 2/4!
        let mut req = skill_req(&item.word, &item.gloss_zh, VocabSkill::Listen);
        req.drill_mode = VocabDrillMode::ListenOnly;
        let res = daily.submit(&store, &data, &req, TODAY).unwrap();
        assert!(res.correct && !res.srs_settled);
        assert_eq!(res.next_stage, 1);
        assert_eq!(res.updated.listen_ok, 1);
        assert_eq!(res.updated.due_at_ms, 0);

        // Now practice ReadOnly on the same Stage 1 due word -> DOES settle SRS to Stage 2!
        let mut req_read = skill_req(&item.word, &item.reading, VocabSkill::Read);
        req_read.drill_mode = VocabDrillMode::ReadOnly;
        let res_read = daily.submit(&store, &data, &req_read, TODAY).unwrap();
        assert!(res_read.correct && res_read.srs_settled);
        assert_eq!(res_read.next_stage, 2);
    }

    #[test]
    fn silent_smart_cycle_shares_progress_and_holds_at_stage_four() {
        let data = StaticData::bundled_vocab().unwrap();
        let store = InMemoryStudyStore::default();
        let mut daily = VocabDaily::default();
        let item = daily.get(&store, &data, TODAY).unwrap().items[0].clone();
        assert!(daily
            .get_with_options(&store, &data, VocabDrillMode::SpeakOnly, true, TODAY)
            .unwrap()
            .items
            .is_empty());

        for (day, skill, answer, next) in [
            (0, VocabSkill::Read, item.reading.as_str(), 2),
            (1, VocabSkill::Write, item.reading.as_str(), 3),
            (2, VocabSkill::Listen, item.gloss_zh.as_str(), 4),
        ] {
            let mut req = skill_req(&item.word, answer, skill);
            req.no_speaking_mode = true;
            let result = daily
                .submit(&store, &data, &req, TODAY + day * srs::DAY_MS)
                .unwrap();
            assert!(result.correct && result.srs_settled);
            assert_eq!(result.next_stage, next);
        }

        let day = TODAY + 3 * srs::DAY_MS;
        let silent = daily
            .get_with_options(&store, &data, VocabDrillMode::SmartCycle, true, day)
            .unwrap();
        let card = silent
            .items
            .iter()
            .find(|card| card.word == item.word)
            .unwrap();
        assert!(matches!(
            card.active_skill,
            VocabSkill::Write | VocabSkill::Listen
        ));
        let mut req = skill_req(
            &item.word,
            if card.active_skill == VocabSkill::Listen {
                &item.gloss_zh
            } else {
                &item.reading
            },
            card.active_skill,
        );
        req.no_speaking_mode = true;
        let hold = daily.submit(&store, &data, &req, day).unwrap();
        assert!(hold.correct && !hold.srs_settled);
        assert_eq!(hold.next_stage, 4);

        let voiced = daily
            .get_with_options(&store, &data, VocabDrillMode::SmartCycle, false, day)
            .unwrap();
        assert_eq!(
            voiced
                .items
                .iter()
                .find(|card| card.word == item.word)
                .unwrap()
                .active_skill,
            VocabSkill::Speak
        );
        let spoken = daily
            .submit(
                &store,
                &data,
                &skill_req(&item.word, &item.reading, VocabSkill::Speak),
                day,
            )
            .unwrap();
        assert!(spoken.correct && spoken.srs_settled);
        assert_eq!(spoken.next_stage, 5);
        assert_eq!(
            resolve_active_skill(&spoken.updated, VocabDrillMode::SmartCycle, true, 7),
            VocabSkill::Listen
        );
    }

    #[test]
    fn spoken_skip_settles_without_using_retry() {
        let data = StaticData::bundled_vocab().unwrap();
        let store = InMemoryStudyStore::default();
        let mut daily = VocabDaily::default();
        let mut item = daily.get(&store, &data, TODAY).unwrap().items[0].clone();
        item.mastery_stage = 4;
        store.upsert_word(&item).unwrap();
        let mut req = skill_req(&item.word, "", VocabSkill::Speak);
        req.give_up = true;
        let result = daily.submit(&store, &data, &req, TODAY).unwrap();
        assert!(result.srs_settled && result.show_review_card && result.queued_consolidation);
        assert!(!result.allow_retry);
        assert_eq!(result.next_stage, 3);
    }
}
