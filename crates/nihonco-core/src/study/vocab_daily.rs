//! Daily vocabulary selection: due reviews first, then new curriculum words in source order.

use std::collections::{HashMap, HashSet};

use crate::data::{StaticData, WordEntry};
use crate::dto::{VocabAnswerRequest, VocabAnswerResult, VocabDailyBatch, WordProgress, WordStage};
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

/// Per-service batch state (the locked `StudyStore` cannot expose its batch table).
/// Answer/SRS state is durable through `StudyStore`; batch order and completion
/// are kept here for the lifetime of the service. The lock lives in `CoreService`.
#[derive(Default)]
pub(crate) struct VocabDaily {
    active: Option<ActiveBatch>,
}

struct ActiveBatch {
    date: String,
    level: String,
    items: Vec<WordProgress>,
    answered: HashSet<String>,
}

impl VocabDaily {
    pub(crate) fn catalog_changed(&mut self) {
        self.active = None;
    }

    pub(crate) fn get(
        &mut self,
        store: &dyn StudyStore,
        data: &StaticData,
        now_ms: i64,
    ) -> CoreResult<VocabDailyBatch> {
        let active = self.ensure(store, data, now_ms)?;
        Ok(VocabDailyBatch {
            date_key: active.date.clone(),
            total_target: TOTAL_TARGET as u32,
            completed_count: active.answered.len() as u32,
            items: active.items.clone(),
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
        let active = self.ensure(store, data, now_ms)?;
        let index = active.items.iter().position(|item| item.word == key);
        // Use the latest stored progress, including imports after the batch was built.
        let stored = list_words(store)?.into_iter().find(|item| item.word == key);
        let mut updated = stored
            .or_else(|| index.map(|idx| active.items[idx].clone()))
            .or_else(|| {
                data.word_by_ja(key)
                    .map(|entry| fresh(entry, &active.level))
            })
            .ok_or_else(|| CoreError::InvalidInput(format!("找不到单词：{key}")))?;
        if let Some(entry) = data.word_by_ja(key) {
            enrich(&mut updated, entry);
        }
        let grade =
            wordbook::grade_answer(&mut updated, &req.user_answer, req.force_accept, now_ms);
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
        Ok(VocabAnswerResult {
            word: updated.word.clone(),
            correct: grade == Grade::Ok,
            feedback_zh,
            updated,
        })
    }

    fn ensure(
        &mut self,
        store: &dyn StudyStore,
        data: &StaticData,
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
        if self.active.as_ref().is_none_or(|active| {
            active.date != date || active.level != level || active.items.is_empty()
        }) {
            self.active = Some(ActiveBatch {
                items: select_items(data, &level, list_words(store)?, now_ms),
                date,
                level,
                answered: HashSet::new(),
            });
        }
        Ok(self.active.as_mut().expect("daily batch initialized"))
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
                enrich(&mut word, entry);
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
                enrich(&mut word, entry);
                word.jlpt_level = Some(level.into());
                Some(word)
            }
            None => Some(fresh(entry, level)),
        });
    items.extend(fresh_words.take(TOTAL_TARGET - items.len()));
    items
}

fn untouched(word: &WordProgress) -> bool {
    word.stage == WordStage::New
        && word.due_at_ms == 0
        && word.streak == 0
        && word.interval_days == 0.0
}

fn fresh(entry: &WordEntry, level: &str) -> WordProgress {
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
    };
    enrich(&mut word, entry);
    if matches!(level, "N5" | "N4") && entry.level == "N5–N4" {
        word.jlpt_level = Some(level.into());
    }
    word
}

fn enrich(word: &mut WordProgress, entry: &WordEntry) {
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
}
