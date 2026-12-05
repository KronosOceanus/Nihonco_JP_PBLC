//! Imports the V1 JSON snapshots without changing their source files.
//!
//! V1 `agent/memory.js` writes `persona.json`. `memory.json` is also accepted for
//! installations that exported the same structure under that name. Word and pattern
//! snapshots are upserted. Profiles merge missing facts. The built-in stores upsert
//! episodes with a reserved V1 ID without changing ordinary append semantics.

use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::Path;

use serde::{de::DeserializeOwned, Deserialize};
use serde_json::Value;

use crate::dto::{
    MemoryEpisode, MemoryProfile, PatternEntry, V1ImportRequest, V1ImportSummary, WordProgress,
    WordStage,
};
use crate::error::{CoreError, CoreResult};
use crate::traits::StudyStore;

pub(crate) const EPISODE_ID_PREFIX: &str = "v1:";

/// Valid rows and the profile revision observed while preparing a V1 import.
pub struct V1ImportPlan {
    pub words: Vec<WordProgress>,
    pub patterns: Vec<PatternEntry>,
    pub episodes: Vec<MemoryEpisode>,
    pub original_profile: MemoryProfile,
    pub profile: MemoryProfile,
    warnings: Vec<String>,
}

impl V1ImportPlan {
    pub(crate) fn changed_episodes(&self, existing: &[MemoryEpisode]) -> Vec<&MemoryEpisode> {
        let by_id: HashMap<_, _> = existing.iter().map(|row| (row.id.as_str(), row)).collect();
        self.episodes
            .iter()
            .filter(|row| {
                by_id.get(row.id.as_str()).is_none_or(|old| {
                    old.summary != row.summary
                        || old.tags != row.tags
                        || old.created_at_ms != row.created_at_ms
                })
            })
            .collect()
    }

    pub(crate) fn apply(
        self,
        store: &dyn StudyStore,
        dry_run: bool,
        on_profile_edit: impl FnOnce(&MemoryProfile, &MemoryProfile),
    ) -> CoreResult<V1ImportSummary> {
        let profile_changed = self.profile != self.original_profile;
        let episode_count = if dry_run {
            self.changed_episodes(&store.list_memory_episodes(u32::MAX)?)
                .len()
        } else {
            let count = store.commit_v1_import(&self)?;
            if profile_changed {
                on_profile_edit(&self.original_profile, &self.profile);
            }
            count
        };
        Ok(V1ImportSummary {
            words_imported: self.words.len() as u32,
            patterns_imported: self.patterns.len() as u32,
            memory_items_imported: episode_count as u32 + u32::from(profile_changed),
            warnings: self.warnings,
        })
    }
}

/// Counts valid word/pattern upserts and changed memory records, including dry runs.
/// Missing/unreadable files and malformed records produce path-qualified warnings.
/// Dry runs call only the store's read methods. The store commits all valid rows together.
pub fn import_v1_data(
    store: &dyn StudyStore,
    request: &V1ImportRequest,
) -> CoreResult<V1ImportSummary> {
    prepare(store, request)?.apply(store, request.dry_run, |_, _| {})
}

pub(crate) fn prepare(
    store: &dyn StudyStore,
    request: &V1ImportRequest,
) -> CoreResult<V1ImportPlan> {
    let dir = Path::new(&request.v1_data_dir);
    if !dir.is_dir() {
        return Err(CoreError::InvalidInput(format!(
            "V1 data directory does not exist or is not a directory: {}",
            dir.display()
        )));
    }
    let mut warnings = Vec::new();
    let mut words = Vec::new();
    let mut patterns = Vec::new();
    let mut episodes = Vec::new();
    for (key, raw) in book(dir, "wordbook.json", &mut warnings) {
        match record::<V1Word>(raw).and_then(|row| row.convert(&key)) {
            Ok(row) => words.push(row),
            Err(err) => warnings.push(format!("wordbook.json [{key}]: {err}")),
        }
    }
    for (key, raw) in book(dir, "patternbook.json", &mut warnings) {
        match record::<V1Pattern>(raw).and_then(|row| row.convert(&key)) {
            Ok(row) => patterns.push(row),
            Err(err) => warnings.push(format!("patternbook.json [{key}]: {err}")),
        }
    }
    let mut profile = store.get_memory_profile()?;
    let profile_before = profile.clone();
    let mut seen_episodes = HashSet::new();
    for name in ["persona.json", "memory.json"] {
        let Some(raw) = read_json(dir, name, &mut warnings) else {
            continue;
        };
        if !raw.is_object() {
            warnings.push(format!("{name}: expected a memory object"));
            continue;
        }
        if let Some(raw_profile) = raw.get("profile") {
            match record::<V1Profile>(raw_profile.clone()) {
                Ok(source) => {
                    source.merge(&mut profile);
                    // Preserve V1 relationship information in the available notes field.
                    if let Some(relation) = raw.get("relation").filter(|v| v.is_object()) {
                        push_unique(&mut profile.notes, format!("v1.relation={relation}"));
                    }
                }
                Err(err) => warnings.push(format!("{name} [profile]: {err}")),
            }
        }
        if let Some(raw_episodes) = raw.get("episodes") {
            if let Some(rows) = raw_episodes.as_array() {
                for (index, raw) in rows.iter().enumerate() {
                    match record::<V1Episode>(raw.clone()).and_then(V1Episode::convert) {
                        Ok(episode) => {
                            // The primary persona snapshot wins if the optional
                            // memory export contains the same episode ID.
                            if seen_episodes.insert(episode.id.clone()) {
                                episodes.push(episode);
                            }
                        }
                        Err(err) => warnings.push(format!("{name} [episodes/{index}]: {err}")),
                    }
                }
            } else {
                warnings.push(format!("{name}: episodes must be an array"));
            }
        }
        if raw.get("profile").is_none() && raw.get("episodes").is_none() {
            warnings.push(format!("{name}: missing profile and episodes"));
        }
    }
    Ok(V1ImportPlan {
        words,
        patterns,
        episodes,
        original_profile: profile_before,
        profile,
        warnings,
    })
}

fn read_json(dir: &Path, name: &str, warnings: &mut Vec<String>) -> Option<Value> {
    let path = dir.join(name);
    match fs::read(&path) {
        Ok(bytes) => match serde_json::from_slice(&bytes) {
            Ok(value) => Some(value),
            Err(err) => {
                warnings.push(format!("{}: malformed JSON: {err}", path.display()));
                None
            }
        },
        Err(err) => {
            warnings.push(format!("{}: {err}", path.display()));
            None
        }
    }
}

fn book(dir: &Path, name: &str, warnings: &mut Vec<String>) -> serde_json::Map<String, Value> {
    let Some(raw) = read_json(dir, name, warnings) else {
        return Default::default();
    };
    match raw.get("words").and_then(Value::as_object) {
        Some(rows) => rows.clone(),
        None => {
            warnings.push(format!("{name}: expected an object in words"));
            Default::default()
        }
    }
}

fn record<T: DeserializeOwned>(raw: Value) -> serde_json::Result<T> {
    // Serde's struct deserializer also accepts positional arrays; V1 records
    // are named objects, and arrays here indicate a broken entry.
    if !raw.is_object() {
        return Err(invalid("expected a record object"));
    }
    serde_json::from_value(raw)
}

fn invalid(message: &str) -> serde_json::Error {
    <serde_json::Error as serde::de::Error>::custom(message)
}

#[derive(Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
struct V1Word {
    ja: String,
    kana: String,
    zh: String,
    level: String,
    stage: String,
    streak: u32,
    srs_level: usize,
    due_at: String,
    alts: Vec<String>,
}
impl V1Word {
    fn convert(self, key: &str) -> serde_json::Result<WordProgress> {
        if key.trim().is_empty() || (!self.ja.is_empty() && self.ja != key) {
            return Err(invalid("invalid or mismatched word key"));
        }
        let stage = match self.stage.as_str() {
            "" | "new" => WordStage::New,
            "skip" => WordStage::New,
            "wrong" => WordStage::Learning,
            "ok" => WordStage::Mastered,
            _ => return Err(invalid("unknown V1 stage")),
        };
        let interval_days = match self.srs_level {
            0 => 0.0,
            1..=6 => [1.0, 3.0, 7.0, 14.0, 30.0, 60.0][self.srs_level - 1],
            _ => return Err(invalid("srsLevel must be between 0 and 6")),
        };
        let mut alts = Vec::new();
        let normalize = crate::study::wordbook::normalize_answer;
        for alt in self.alts {
            let alt = normalize(&alt);
            if alt != normalize(key) && alt != normalize(&self.kana) {
                push_unique(&mut alts, alt);
            }
        }
        let mut due_at_ms = timestamp(&self.due_at)?;
        if self.stage == "skip" && due_at_ms == 0 {
            due_at_ms = 1;
        }
        Ok(WordProgress {
            word: key.into(),
            reading: self.kana,
            gloss_zh: self.zh,
            jlpt_level: (!self.level.is_empty()).then_some(self.level),
            stage,
            streak: self.streak,
            interval_days,
            due_at_ms,
            alts,
            mastery_stage: 0,
            read_ok: 0,
            write_ok: 0,
            listen_ok: 0,
            speak_ok: 0,
            active_skill: crate::dto::VocabSkill::Read,
            pos_hint: None,
            is_consolidation: false,
        })
    }
}

#[derive(Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
struct V1Pattern {
    id: String,
    pattern: String,
    level: String,
    zh: String,
    example_jp: String,
    example_zh: String,
    due_at: String,
    streak: u32,
}
impl V1Pattern {
    fn convert(self, key: &str) -> serde_json::Result<PatternEntry> {
        if key.trim().is_empty()
            || (!self.id.is_empty() && self.id != key)
            || self.pattern.trim().is_empty()
        {
            return Err(invalid("invalid pattern id or empty pattern"));
        }
        let pattern_speech_text = crate::jp::speech_text::pattern_speech_text(&self.pattern);
        Ok(PatternEntry {
            id: key.into(),
            pattern: self.pattern,
            pattern_speech_text,
            jlpt_level: self.level,
            gloss_zh: self.zh,
            example_jp: self.example_jp,
            example_zh: self.example_zh,
            example_ruby: Vec::new(),
            due_at_ms: timestamp(&self.due_at)?,
            streak: self.streak,
        })
    }
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct V1Profile {
    nickname: String,
    nickname_reading: String,
    level: String,
    interests: Vec<String>,
    goals: Vec<String>,
    preferences: Vec<String>,
    boundaries: Vec<String>,
}
impl V1Profile {
    fn merge(self, target: &mut MemoryProfile) {
        if target.user_name.as_deref().unwrap_or("").is_empty() && !self.nickname.is_empty() {
            target.user_name = Some(self.nickname);
        }
        if target.jlpt_target.as_deref().unwrap_or("").is_empty() && !self.level.is_empty() {
            target.jlpt_target = Some(self.level);
        }
        for item in self.interests {
            push_unique(&mut target.interests, item);
        }
        for (key, items) in [
            ("goals", self.goals),
            ("preferences", self.preferences),
            ("boundaries", self.boundaries),
        ] {
            for item in items {
                if !item.trim().is_empty() {
                    push_unique(&mut target.notes, format!("{key}: {item}"));
                }
            }
        }
        if !self.nickname_reading.is_empty() {
            push_unique(
                &mut target.notes,
                format!("nickname_reading: {}", self.nickname_reading),
            );
        }
    }
}

fn push_unique(items: &mut Vec<String>, value: String) {
    if !value.trim().is_empty() && !items.contains(&value) {
        items.push(value);
    }
}

#[derive(Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
struct V1Episode {
    id: String,
    summary: String,
    tags: Vec<String>,
    created_at: String,
    at: String,
}
impl V1Episode {
    fn convert(self) -> serde_json::Result<MemoryEpisode> {
        if self.id.trim().is_empty() || self.summary.trim().is_empty() {
            return Err(invalid("episode needs id and summary"));
        }
        let date = if self.created_at.is_empty() {
            &self.at
        } else {
            &self.created_at
        };
        Ok(MemoryEpisode {
            id: format!("{EPISODE_ID_PREFIX}{}", self.id.trim()),
            summary: self.summary,
            tags: self.tags,
            created_at_ms: timestamp(date)?,
        })
    }
}

/// V1 writes ISO UTC timestamps and episode dates. Also accepts explicit offsets.
fn timestamp(raw: &str) -> serde_json::Result<i64> {
    if raw.is_empty() {
        return Ok(0);
    }
    let bytes = raw.as_bytes();
    let number = |start: usize, end: usize| -> Option<i64> {
        let part = raw.get(start..end)?;
        if !part.bytes().all(|byte| byte.is_ascii_digit()) {
            return None;
        }
        part.parse().ok()
    };
    let parse = || -> Option<i64> {
        if bytes.get(4) != Some(&b'-') || bytes.get(7) != Some(&b'-') {
            return None;
        }
        let year = number(0, 4)?;
        let month = number(5, 7)?;
        let day = number(8, 10)?;
        let leap = year % 4 == 0 && (year % 100 != 0 || year % 400 == 0);
        let max_day = match month {
            1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
            4 | 6 | 9 | 11 => 30,
            2 => {
                if leap {
                    29
                } else {
                    28
                }
            }
            _ => return None,
        };
        if !(1..=max_day).contains(&day) {
            return None;
        }
        let adjusted_year = year - i64::from(month <= 2);
        let era = adjusted_year.div_euclid(400);
        let yoe = adjusted_year - era * 400;
        let shifted_month = month + if month > 2 { -3 } else { 9 };
        let days =
            era * 146097 + yoe * 365 + yoe / 4 - yoe / 100 + (153 * shifted_month + 2) / 5 + day
                - 1
                - 719468;
        if raw.len() == 10 {
            return Some(days * 86_400_000);
        }
        if bytes.get(10) != Some(&b'T')
            || bytes.get(13) != Some(&b':')
            || bytes.get(16) != Some(&b':')
        {
            return None;
        }
        let hour = number(11, 13)?;
        let minute = number(14, 16)?;
        let second = number(17, 19)?;
        if hour > 23 || minute > 59 || second > 59 {
            return None;
        }
        let mut pos = 19;
        let mut millis = 0;
        if bytes.get(pos) == Some(&b'.') {
            pos += 1;
            let start = pos;
            while bytes.get(pos).is_some_and(u8::is_ascii_digit) {
                if pos - start < 3 {
                    millis = millis * 10 + i64::from(bytes[pos] - b'0');
                }
                pos += 1;
            }
            if pos == start {
                return None;
            }
            for _ in (pos - start)..3 {
                millis *= 10;
            }
        }
        let offset = match bytes.get(pos) {
            Some(b'Z') if pos + 1 == bytes.len() => 0,
            Some(sign @ (b'+' | b'-'))
                if pos + 6 == bytes.len() && bytes.get(pos + 3) == Some(&b':') =>
            {
                let h = number(pos + 1, pos + 3)?;
                let m = number(pos + 4, pos + 6)?;
                if h > 23 || m > 59 {
                    return None;
                }
                (h * 60 + m) * if *sign == b'+' { 1 } else { -1 }
            }
            _ => return None,
        };
        Some(days * 86_400_000 + (hour * 3600 + minute * 60 + second - offset * 60) * 1000 + millis)
    };
    parse().ok_or_else(|| invalid(&format!("invalid ISO timestamp {raw:?}")))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::storage::SqliteStudyStore;
    use crate::test_support::TempDir;

    fn fixture() -> (TempDir, V1ImportRequest) {
        let dir = TempDir::new("v1-import");
        fs::write(dir.join("wordbook.json"), r#"{"version":1,"words":{"猫":{"ja":"猫","kana":"ねこ","zh":"猫","stage":"ok","streak":2,"srsLevel":3,"dueAt":"2024-02-29T12:34:56.123Z","alts":["ネコ"]},"犬":{"stage":"wrong"},"鳥":{"stage":"skip"},"魚":{"stage":"new"}}}"#).unwrap();
        fs::write(
            dir.join("patternbook.json"),
            r#"{"words":{"n5-1":{"id":"n5-1","pattern":"〜です","level":"N5","streak":2}}}"#,
        )
        .unwrap();
        fs::write(dir.join("persona.json"), r#"{"version":1,"profile":{"nickname":"小明","nickname_reading":"しょうめい","level":"N4","interests":["映画"],"goals":["N3"],"boundaries":["政治"]},"relation":{"familiarity":3,"note":"友人"},"episodes":[{"id":"e1","summary":"映画を見た","tags":["映画"],"createdAt":"2024-01-01T00:00:00.000Z"}]}"#).unwrap();
        let request = V1ImportRequest {
            v1_data_dir: dir.path().to_string_lossy().into(),
            dry_run: false,
        };
        (dir, request)
    }

    #[test]
    fn imports_baseline_shapes_and_retries_with_idempotent_upserts() {
        let (_dir, request) = fixture();
        let store = SqliteStudyStore::open_in_memory().unwrap();
        let result = import_v1_data(&store, &request).unwrap();
        assert_eq!(
            (
                result.words_imported,
                result.patterns_imported,
                result.memory_items_imported
            ),
            (4, 1, 2)
        );
        let mut cat = store.get_word("猫").unwrap().unwrap();
        assert_eq!(cat.stage, WordStage::Mastered);
        assert_eq!(cat.interval_days, 7.0);
        assert_eq!(cat.due_at_ms, 1709210096123);
        assert!(cat.alts.is_empty());
        assert_eq!(store.get_word("鳥").unwrap().unwrap().stage, WordStage::New);
        assert_eq!(store.get_word("鳥").unwrap().unwrap().due_at_ms, 1);
        let profile = store.get_memory_profile().unwrap();
        assert_eq!(profile.user_name.as_deref(), Some("小明"));
        assert!(profile.notes.iter().any(|v| v.contains("友人")));
        cat.streak = 42;
        store.upsert_word(&cat).unwrap();
        let retry = import_v1_data(&store, &request).unwrap();
        assert_eq!(
            (
                retry.words_imported,
                retry.patterns_imported,
                retry.memory_items_imported
            ),
            (4, 1, 0)
        );
        assert_eq!(store.get_word("猫").unwrap().unwrap().streak, 2);
        assert_eq!(store.list_memory_episodes(10).unwrap().len(), 1);
    }

    #[test]
    fn optional_memory_export_updates_episodes_by_id_without_creating_duplicates() {
        let (dir, mut request) = fixture();
        let store = SqliteStudyStore::open_in_memory().unwrap();
        import_v1_data(&store, &request).unwrap();
        fs::rename(dir.join("persona.json"), dir.join("memory.json")).unwrap();
        fs::write(
            dir.join("memory.json"),
            r#"{"episodes":[{"id":"e1","summary":"映画の感想を話した","at":"2024-01-01"}]}"#,
        )
        .unwrap();
        request.dry_run = true;
        assert_eq!(
            import_v1_data(&store, &request)
                .unwrap()
                .memory_items_imported,
            1
        );
        assert_eq!(
            store.list_memory_episodes(10).unwrap()[0].summary,
            "映画を見た"
        );
        request.dry_run = false;
        assert_eq!(
            import_v1_data(&store, &request)
                .unwrap()
                .memory_items_imported,
            1
        );
        let episodes = store.list_memory_episodes(10).unwrap();
        assert_eq!(episodes.len(), 1);
        assert_eq!(episodes[0].summary, "映画の感想を話した");
        assert_eq!(
            import_v1_data(&store, &request)
                .unwrap()
                .memory_items_imported,
            0
        );
    }

    #[test]
    fn dry_run_leaves_database_and_sources_untouched() {
        let (dir, mut request) = fixture();
        let source = fs::read(dir.join("persona.json")).unwrap();
        let store = SqliteStudyStore::open_in_memory().unwrap();
        request.dry_run = true;
        for _ in 0..2 {
            let result = import_v1_data(&store, &request).unwrap();
            assert_eq!(result.words_imported, 4);
            assert_eq!(result.memory_items_imported, 2);
        }
        assert_eq!(store.count_words().unwrap(), 0);
        assert!(store.list_patterns(10, 0).unwrap().is_empty());
        assert!(store.list_memory_episodes(10).unwrap().is_empty());
        assert!(store.get_memory_profile().unwrap().user_name.is_none());
        assert_eq!(fs::read(dir.join("persona.json")).unwrap(), source);
    }

    #[test]
    fn missing_malformed_files_and_records_warn_and_keep_valid_rows() {
        let dir = TempDir::new("v1-malformed");
        fs::write(dir.join("wordbook.json"), r#"{"words":{"猫":{"stage":"new"},"bad":null,"badStage":{"stage":"garbage"},"badDate":{"dueAt":"2024-02-30T00:00:00Z"},"badStreak":{"streak":-1}}}"#).unwrap();
        fs::write(dir.join("patternbook.json"), "{").unwrap();
        let request = V1ImportRequest {
            v1_data_dir: dir.path().to_string_lossy().into(),
            dry_run: false,
        };
        let result =
            import_v1_data(&SqliteStudyStore::open_in_memory().unwrap(), &request).unwrap();
        assert_eq!(result.words_imported, 1);
        assert_eq!(result.warnings.len(), 7);
        assert!(result.warnings.iter().any(|v| v.contains("malformed JSON")));
        assert!(result.warnings.iter().any(|v| v.contains("persona.json")));
    }

    fn business_rows(path: &Path) -> Vec<Vec<Vec<rusqlite::types::Value>>> {
        let conn = rusqlite::Connection::open(path).unwrap();
        [
            "word_progress",
            "pattern_progress",
            "memory_episodes",
            "memory_profile",
        ]
        .iter()
        .map(|table| {
            let mut stmt = conn
                .prepare(&format!("SELECT * FROM {table} ORDER BY 1"))
                .unwrap();
            let columns = stmt.column_count();
            stmt.query_map([], |row| {
                (0..columns).map(|column| row.get(column)).collect()
            })
            .unwrap()
            .collect::<rusqlite::Result<Vec<_>>>()
            .unwrap()
        })
        .collect()
    }

    #[test]
    fn failed_v1_stages_reopen_with_all_four_tables_unchanged() {
        use crate::service::{CoreService, MockAsrEngine, MockTokenizer, MockTtsEngine};
        use std::sync::Arc;
        for (stage, table, condition) in [
            ("word", "word_progress", "WHEN NEW.word='猫'"),
            ("pattern", "pattern_progress", ""),
            ("episode", "memory_episodes", ""),
            ("profile", "memory_profile", ""),
            ("commit", "memory_profile", ""),
            ("stale-profile", "", ""),
        ] {
            let (dir, request) = fixture();
            let path = dir.join("progress.db");
            let store = Arc::new(SqliteStudyStore::open(&path).unwrap());
            import_v1_data(store.as_ref(), &request).unwrap();
            let conn = rusqlite::Connection::open(&path).unwrap();
            conn.execute_batch(
                "UPDATE word_progress SET streak=42, read_ok=8;
                UPDATE pattern_progress SET streak=43;
                UPDATE memory_episodes SET summary='prior episode';
                UPDATE memory_profile SET interests_json='[]', updated_at_ms=123;",
            )
            .unwrap();
            let core = CoreService::new(
                Default::default(),
                Arc::new(MockTtsEngine),
                Arc::new(MockAsrEngine),
                Arc::new(MockTokenizer),
                store.clone(),
            );
            let revision = core.memory_revision();
            let stale = prepare(store.as_ref(), &request).unwrap();
            if stage == "stale-profile" {
                conn.execute_batch(
                    "UPDATE memory_profile SET user_name='new edit', updated_at_ms=124",
                )
                .unwrap();
            } else if stage == "commit" {
                conn.execute_batch("CREATE TABLE parent(id INTEGER PRIMARY KEY);
                    CREATE TABLE child(id INTEGER REFERENCES parent(id) DEFERRABLE INITIALLY DEFERRED);
                    CREATE TRIGGER fail_stage AFTER UPDATE ON memory_profile BEGIN INSERT INTO child VALUES (1); END;").unwrap();
            } else {
                conn.execute_batch(&format!(
                    "CREATE TRIGGER fail_stage BEFORE UPDATE ON {table} {condition}
                    BEGIN SELECT RAISE(ABORT, 'injected {stage} failure'); END;"
                ))
                .unwrap();
            }
            let before = business_rows(&path);
            assert_eq!(
                before.iter().map(Vec::len).collect::<Vec<_>>(),
                [4, 1, 1, 1]
            );
            let error = if stage == "stale-profile" {
                let result = stale.apply(store.as_ref(), false, |_, _| {
                    panic!("published stale revision")
                });
                assert!(matches!(result, Err(CoreError::MemoryProfileConflict)));
                result.unwrap_err()
            } else {
                core.import_v1_data(&request).unwrap_err()
            };
            if stage == "commit" {
                assert!(error.to_string().contains("FOREIGN KEY"));
            } else if stage != "stale-profile" {
                assert!(error.to_string().contains(&format!("injected {stage}")));
            }
            assert_eq!(core.memory_revision(), revision);
            drop(core);
            drop(store);
            drop(conn);
            let reopened = SqliteStudyStore::open(&path).unwrap();
            reopened.integrity_check().unwrap();
            assert_eq!(business_rows(&path), before);
            assert_eq!(reopened.get_word("猫").unwrap().unwrap().streak, 42);
            rusqlite::Connection::open(&path)
                .unwrap()
                .execute_batch("DROP TRIGGER IF EXISTS fail_stage")
                .unwrap();
            let retry = import_v1_data(&reopened, &request).unwrap();
            assert_eq!(
                (
                    retry.words_imported,
                    retry.patterns_imported,
                    retry.memory_items_imported
                ),
                (4, 1, 2)
            );
            println!("stage={stage}: error, published=0 revision delta=0; reopen quick_check=ok all columns equal rows=[4,1,1,1] streak=42; retry=4/1/2");
        }
    }

    #[test]
    fn timestamp_handles_leap_days_offsets_and_fractional_seconds() {
        assert_eq!(timestamp("1970-01-01").unwrap(), 0);
        assert_eq!(timestamp("1970-01-01T09:00:00+09:00").unwrap(), 0);
        assert_eq!(timestamp("1969-12-31T23:59:59.9Z").unwrap(), -100);
        assert_eq!(timestamp("2000-02-29T00:00:00Z").unwrap(), 951782400000);
        for bad in [
            "1900-02-29",
            "2024-13-01",
            "2024-01-01T24:00:00Z",
            "hello",
            "2024-01-01T00:00:00",
        ] {
            assert!(timestamp(bad).is_err(), "{bad}");
        }
    }
}
