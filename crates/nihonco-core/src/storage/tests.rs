use std::sync::{Arc, Barrier};
use std::thread;

use rusqlite::Connection;

use super::schema::MIGRATIONS;
use super::{latest_schema_version, AsrLogEntry, BatchKind, DailyBatchRecord, SqliteStudyStore};
use crate::dto::{
    ChatSessionSummary, LogEntry, MemoryEpisode, MemoryProfile, PatternEntry, WordProgress,
    WordStage,
};
use crate::error::CoreError;
use crate::test_support::TempDir;
use crate::traits::StudyStore;

fn word(name: &str, due_at_ms: i64) -> WordProgress {
    WordProgress {
        word: name.to_string(),
        reading: name.to_string(),
        gloss_zh: format!("{name}-zh"),
        jlpt_level: Some("N3".to_string()),
        stage: WordStage::New,
        streak: 0,
        interval_days: 0.0,
        due_at_ms,
        alts: Vec::new(),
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

fn pattern(id: &str, due_at_ms: i64) -> PatternEntry {
    let pattern = format!("{id}-pattern");
    PatternEntry {
        id: id.to_string(),
        pattern_speech_text: crate::jp::speech_text::pattern_speech_text(&pattern),
        pattern,
        jlpt_level: "N4".to_string(),
        gloss_zh: format!("{id}-zh"),
        example_jp: format!("{id}-jp"),
        example_zh: format!("{id}-example-zh"),
        example_ruby: Vec::new(),
        due_at_ms,
        streak: 0,
    }
}

fn log_entry(id: &str, category: &str, created_at_ms: i64) -> LogEntry {
    LogEntry {
        id: id.to_string(),
        level: "info".to_string(),
        category: category.to_string(),
        message: format!("message-{id}"),
        created_at_ms,
    }
}

fn log_to_json(entry: &LogEntry) -> serde_json::Value {
    serde_json::to_value(entry).expect("log entry serializes")
}

fn assert_word_eq(actual: &WordProgress, expected: &WordProgress) {
    assert_eq!(
        serde_json::to_value(actual).expect("actual word serializes"),
        serde_json::to_value(expected).expect("expected word serializes")
    );
}

#[test]
fn schema_is_created_with_wal_and_foreign_keys() {
    let dir = TempDir::new("storage-schema");
    let store = SqliteStudyStore::open(dir.join("nihonco.db")).expect("store opens");

    assert_eq!(
        store.schema_version().expect("schema version"),
        latest_schema_version()
    );
    assert_eq!(store.supported_schema_version(), latest_schema_version());
    assert_eq!(
        store
            .journal_mode()
            .expect("journal mode")
            .to_ascii_lowercase(),
        "wal"
    );
    assert!(store.foreign_keys_enabled().expect("foreign keys pragma"));
    assert_eq!(
        store.applied_migration_versions().expect("migrations"),
        vec![1, 2, 3, 4]
    );

    let tables = store.table_names().expect("table names");
    for expected in [
        "word_progress",
        "daily_batches",
        "pattern_progress",
        "memory_profile",
        "memory_episodes",
        "chat_session_summary",
        "recent_chat_turns",
        "enrich_cache",
        "conv_logs",
        "asr_logs",
        "schema_migrations",
    ] {
        assert!(
            tables.iter().any(|table| table == expected),
            "missing table {expected}, got {tables:?}"
        );
    }

    store.integrity_check().expect("integrity check");
    store.checkpoint().expect("wal checkpoint");
}

#[test]
fn migrations_are_idempotent_and_preserve_data() {
    let dir = TempDir::new("storage-migrate");
    let path = dir.join("nihonco.db");

    {
        let store = SqliteStudyStore::open(&path).expect("store opens");
        store.upsert_word(&word("猫", 100)).expect("insert word");
        assert_eq!(store.count_words().expect("count"), 1);
    }

    for _ in 0..2 {
        let store = SqliteStudyStore::open(&path).expect("reopen store");
        assert_eq!(
            store.schema_version().expect("schema version"),
            latest_schema_version()
        );
        assert_eq!(
            store.applied_migration_versions().expect("migrations"),
            vec![1, 2, 3, 4]
        );
        assert_eq!(store.count_words().expect("count"), 1);
        assert_eq!(
            store
                .get_word("猫")
                .expect("get")
                .expect("word exists")
                .reading,
            "猫"
        );
    }
}

#[test]
fn v3_database_migrates_to_v4_without_losing_memory_or_study_progress() {
    let dir = TempDir::new("storage-v3-v4-backup");
    let path = dir.join("nihonco.db");
    {
        let conn = Connection::open(&path).unwrap();
        for migration in MIGRATIONS.iter().filter(|migration| migration.version <= 3) {
            conn.execute_batch(migration.sql).unwrap();
        }
        // Freeze the v3 history markers so this fixture detects modifications to all three migrations.
        conn.execute_batch(
            r#"
            CREATE TABLE schema_migrations (
                version       INTEGER NOT NULL PRIMARY KEY,
                name          TEXT    NOT NULL,
                checksum      TEXT    NOT NULL,
                applied_at_ms INTEGER NOT NULL DEFAULT 0
            ) STRICT;
            INSERT INTO schema_migrations (version, name, checksum) VALUES
                (1, 'initial_schema', 'cb52dd7217151e4e'),
                (2, 'vocab_four_step_progress', 'df3671b5314910da'),
                (3, 'chat_session_summary', 'ca1f01a19fa6bc1a');
            PRAGMA user_version = 3;
            INSERT INTO memory_profile
                (id, user_name, jlpt_target, interests_json, notes_json, updated_at_ms)
            VALUES (1, 'Kai', 'N2', '["料理"]', '["Likes cats"]', 100);
            INSERT INTO memory_episodes (id, summary, tags_json, created_at_ms)
            VALUES ('e1', 'Visited Kyoto', '["travel"]', 200);
            INSERT INTO chat_session_summary VALUES (1, 'session-1', 'Agreed to meet at Kyoto Station', 14, 300);
            INSERT INTO word_progress (word, reading, stage, streak, mastery_stage, read_ok, write_ok, listen_ok, speak_ok)
            VALUES ('猫', 'ねこ', 'review', 8, 3, 11, 12, 13, 14);
            INSERT INTO pattern_progress (id, pattern, example_jp, example_zh, streak, due_at_ms)
            VALUES ('p1', '〜ながら', '歩きながら話す', '边走边聊', 7, 456);
            "#,
        )
        .unwrap();
    }

    let migrated = SqliteStudyStore::open(&path).expect("upgrade to v4");
    let summary = ChatSessionSummary {
        session_id: "session-1".into(),
        summary_text: "Agreed to meet at Kyoto Station".into(),
        covered_turn_seq: 14,
        updated_at_ms: 300,
    };
    assert_eq!(
        migrated.get_chat_session_summary().unwrap(),
        Some(summary.clone())
    );

    // The desktop backup checkpoints the live store and copies only the main database file.
    let backup = dir.join("backup.db");
    migrated.checkpoint().expect("checkpoint for backup");
    std::fs::copy(&path, &backup).expect("copy database to backup");
    migrated.clear_chat_session_summary().unwrap();
    let restored = dir.join("restored.db");
    std::fs::copy(backup, &restored).expect("restore database from backup");
    let restored = SqliteStudyStore::open(restored).expect("open restored database");
    restored.integrity_check().unwrap();
    assert_eq!(restored.get_chat_session_summary().unwrap(), Some(summary));

    for store in [&migrated, &restored] {
        assert_eq!(store.schema_version().unwrap(), 4);
        assert_eq!(store.applied_migration_versions().unwrap(), [1, 2, 3, 4]);
        let profile = store.get_memory_profile().unwrap();
        assert_eq!(profile.user_name.as_deref(), Some("Kai"));
        assert_eq!(profile.jlpt_target.as_deref(), Some("N2"));
        assert_eq!(profile.interests, ["料理"]);
        assert_eq!(profile.notes, ["Likes cats"]);
        assert_eq!(profile.updated_at_ms, 100);
        let episodes = store.list_memory_episodes(10).unwrap();
        assert_eq!(episodes.len(), 1);
        assert_eq!(episodes[0].id, "e1");
        assert_eq!(episodes[0].summary, "Visited Kyoto");
        assert_eq!(episodes[0].tags, ["travel"]);
        assert_eq!(episodes[0].created_at_ms, 200);
        let cards = store.list_memory_episodes_page(10, 0).unwrap();
        assert_eq!(cards.items[0].character_id, "default");
        assert!(!cards.items[0].pinned);
        assert!(store
            .list_character_memory_cards("char_a", 10, 0)
            .unwrap()
            .items
            .is_empty());
        assert!(store.get_character_summary("char_a").unwrap().is_none());
        assert!(store
            .list_recent_chat_turns("default", 50)
            .unwrap()
            .is_empty());
        let words = store.list_words(10, 0).unwrap();
        assert_eq!(words[0].word, "猫");
        assert_eq!(words[0].reading, "ねこ");
        assert_eq!(words[0].streak, 8);
        assert_eq!(words[0].mastery_stage, 3);
        assert_eq!(
            (
                words[0].read_ok,
                words[0].write_ok,
                words[0].listen_ok,
                words[0].speak_ok
            ),
            (11, 12, 13, 14)
        );
        let patterns = store.list_patterns(10, 0).unwrap();
        assert_eq!(patterns[0].pattern, "〜ながら");
        assert_eq!(patterns[0].example_jp, "歩きながら話す");
        assert_eq!(patterns[0].example_zh, "边走边聊");
        assert_eq!((patterns[0].streak, patterns[0].due_at_ms), (7, 456));
    }
}

#[test]
fn migration_checksum_tampering_is_detected() {
    let dir = TempDir::new("storage-checksum");
    let path = dir.join("nihonco.db");
    {
        let store = SqliteStudyStore::open(&path).expect("store opens");
        assert_eq!(
            store.schema_version().expect("schema version"),
            latest_schema_version()
        );
    }

    {
        let conn = Connection::open(&path).expect("raw connection");
        conn.execute(
            "UPDATE schema_migrations SET checksum = '0000000000000000' WHERE version = 1",
            [],
        )
        .expect("tamper checksum");
    }

    match SqliteStudyStore::open(&path) {
        Ok(_) => panic!("tampered migration checksum must be rejected"),
        Err(err) => assert!(
            err.to_string().contains("checksum"),
            "expected checksum error, got: {err}"
        ),
    }
}

#[test]
fn newer_schema_version_is_rejected() {
    let dir = TempDir::new("storage-newer");
    let path = dir.join("nihonco.db");
    drop(SqliteStudyStore::open(&path).expect("store opens"));

    {
        let conn = Connection::open(&path).expect("raw connection");
        conn.execute(
            "INSERT INTO schema_migrations (version, name, checksum, applied_at_ms) \
             VALUES (999, 'from-the-future', 'deadbeef', 0)",
            [],
        )
        .expect("insert future migration");
    }

    match SqliteStudyStore::open(&path) {
        Ok(_) => panic!("future schema version must be rejected"),
        Err(err) => assert!(
            err.to_string().contains("newer than"),
            "expected newer-schema error, got: {err}"
        ),
    }
}

#[test]
fn future_user_version_is_rejected_without_mutating_the_database() {
    let dir = TempDir::new("storage-future-marker");
    let path = dir.join("nihonco.db");
    let conn = Connection::open(&path).unwrap();
    conn.execute_batch("PRAGMA user_version = 999").unwrap();

    let err = SqliteStudyStore::open(&path)
        .err()
        .expect("must reject future version");
    assert!(err.to_string().contains("999 is newer"), "{err}");
    let version: i64 = conn
        .pragma_query_value(None, "user_version", |row| row.get(0))
        .unwrap();
    assert_eq!(version, 999);
    let tables: i64 = conn
        .query_row(
            "SELECT count(*) FROM sqlite_schema WHERE type = 'table'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(tables, 0);
    let mode: String = conn
        .pragma_query_value(None, "journal_mode", |row| row.get(0))
        .unwrap();
    assert_eq!(mode, "delete");
}

#[test]
fn disagreeing_version_markers_are_rejected() {
    let dir = TempDir::new("storage-version-mismatch");
    let path = dir.join("nihonco.db");
    drop(SqliteStudyStore::open(&path).unwrap());
    let conn = Connection::open(&path).unwrap();
    conn.execute_batch("PRAGMA user_version = 0").unwrap();
    let err = SqliteStudyStore::open(&path)
        .err()
        .expect("must reject inconsistent markers");
    assert!(err.to_string().contains("markers disagree"), "{err}");
}

#[test]
fn concurrent_first_opens_apply_migration_once() {
    let dir = TempDir::new("storage-first-open");
    // Exercise both a brand-new file (including the WAL switch) and a database already in WAL.
    for preexisting_wal in [false, true] {
        let path = dir.join(&format!("first-open-{preexisting_wal}.db"));
        let setup = preexisting_wal.then(|| {
            let conn = Connection::open(&path).unwrap();
            conn.execute_batch("PRAGMA journal_mode = WAL").unwrap();
            conn
        });
        let start = Barrier::new(12);
        thread::scope(|scope| {
            for _ in 0..12 {
                scope.spawn(|| {
                    start.wait();
                    let store = SqliteStudyStore::open(&path).unwrap();
                    assert_eq!(
                        store.applied_migration_versions().unwrap(),
                        vec![1, 2, 3, 4]
                    );
                    assert_eq!(store.schema_version().unwrap(), latest_schema_version());
                    assert_eq!(store.journal_mode().unwrap(), "wal");
                });
            }
        });
        drop(setup);
    }
}

#[test]
fn wal_writer_commits_while_another_connection_holds_a_read_snapshot() {
    let dir = TempDir::new("storage-wal-snapshot");
    let path = dir.join("nihonco.db");
    let writer = SqliteStudyStore::open(&path).unwrap();
    writer.upsert_word(&word("猫", 1)).unwrap();

    let mut reader = Connection::open(&path).unwrap();
    let count = |conn: &Connection| -> i64 {
        conn.query_row("SELECT count(*) FROM word_progress", [], |row| row.get(0))
            .unwrap()
    };
    let snapshot = reader.transaction().unwrap();
    assert_eq!(count(&snapshot), 1);
    writer
        .upsert_word(&word("犬", 2))
        .expect("commit while read transaction is open");
    assert_eq!(count(&snapshot), 1);
    snapshot.commit().unwrap();
    assert_eq!(count(&reader), 2);
}

#[test]
fn word_crud_and_pagination() {
    let dir = TempDir::new("storage-words");
    let store = SqliteStudyStore::open(dir.join("nihonco.db")).expect("store opens");

    store.upsert_word(&word("りんご", 300)).expect("insert");
    store.upsert_word(&word("猫", 100)).expect("insert");
    store.upsert_word(&word("犬", 200)).expect("insert");
    assert_eq!(store.count_words().expect("count"), 3);

    let ordered: Vec<String> = store
        .list_words(10, 0)
        .expect("list")
        .into_iter()
        .map(|entry| entry.word)
        .collect();
    assert_eq!(ordered, vec!["猫", "犬", "りんご"]);

    let page: Vec<String> = store
        .list_words(2, 1)
        .expect("list page")
        .into_iter()
        .map(|entry| entry.word)
        .collect();
    assert_eq!(page, vec!["犬", "りんご"]);

    assert!(store.list_words(0, 0).expect("zero limit").is_empty());
    assert!(store.list_words(10, 10).expect("past end").is_empty());

    let mut cat = store.get_word("猫").expect("get").expect("exists");
    assert_eq!(cat.gloss_zh, "猫-zh");
    cat.stage = WordStage::Review;
    cat.streak = 4;
    cat.interval_days = 2.5;
    cat.due_at_ms = 50;
    store.upsert_word(&cat).expect("update");
    let reloaded = store.get_word("猫").expect("get").expect("exists");
    assert_eq!(reloaded.stage, WordStage::Review);
    assert_eq!(reloaded.streak, 4);
    assert_eq!(reloaded.interval_days, 2.5);
    assert_eq!(reloaded.due_at_ms, 50);
    assert_eq!(store.count_words().expect("count"), 3);

    assert!(store.delete_word("犬").expect("delete"));
    assert!(!store.delete_word("犬").expect("delete again"));
    assert_eq!(store.count_words().expect("count"), 2);
    assert!(store.get_word("犬").expect("get deleted").is_none());
}

#[test]
fn word_roundtrips_all_fields_including_alts() {
    let dir = TempDir::new("storage-word-fields");
    let store = SqliteStudyStore::open(dir.join("nihonco.db")).expect("store opens");

    let entry = WordProgress {
        word: "勉強".to_string(),
        reading: "べんきょう".to_string(),
        gloss_zh: "学习".to_string(),
        jlpt_level: Some("N5".to_string()),
        stage: WordStage::Mastered,
        streak: 9,
        interval_days: 4.25,
        due_at_ms: 1_700_000_000_000,
        alts: vec!["べんきょう".to_string(), "勉強する".to_string()],
        mastery_stage: 5,
        read_ok: 2,
        write_ok: 3,
        listen_ok: 4,
        speak_ok: 5,
        active_skill: crate::dto::VocabSkill::Read,
        pos_hint: None,
        is_consolidation: false,
    };
    store.upsert_word(&entry).expect("insert");

    let loaded = store.get_word("勉強").expect("get").expect("exists");
    assert_word_eq(&loaded, &entry);

    let due = store.due_words(1_700_000_000_000, 10).expect("due words");
    assert_eq!(due.len(), 1);
    assert_word_eq(&due[0], &entry);
    assert!(store
        .due_words(1_699_999_999_999, 10)
        .expect("nothing due")
        .is_empty());

    let minimal = WordProgress {
        word: "空".to_string(),
        reading: String::new(),
        gloss_zh: String::new(),
        jlpt_level: None,
        stage: WordStage::New,
        streak: 0,
        interval_days: 0.0,
        due_at_ms: 0,
        alts: Vec::new(),
        mastery_stage: 0,
        read_ok: 0,
        write_ok: 0,
        listen_ok: 0,
        speak_ok: 0,
        active_skill: crate::dto::VocabSkill::Read,
        pos_hint: None,
        is_consolidation: false,
    };
    store.upsert_word(&minimal).expect("insert minimal");
    assert_word_eq(
        &store.get_word("空").expect("get").expect("exists"),
        &minimal,
    );
}

#[test]
fn pattern_crud_and_due_queries() {
    let dir = TempDir::new("storage-patterns");
    let store = SqliteStudyStore::open(dir.join("nihonco.db")).expect("store opens");

    store.upsert_pattern(&pattern("p1", 10)).expect("insert");
    store.upsert_pattern(&pattern("p2", 5)).expect("insert");

    let ordered: Vec<String> = store
        .list_patterns(10, 0)
        .expect("list")
        .into_iter()
        .map(|entry| entry.id)
        .collect();
    assert_eq!(ordered, vec!["p2", "p1"]);

    let mut p1 = store.get_pattern("p1").expect("get").expect("exists");
    assert_eq!(p1.pattern, "p1-pattern");
    assert_eq!(p1.example_zh, "p1-example-zh");
    p1.streak = 3;
    p1.due_at_ms = 1;
    store.upsert_pattern(&p1).expect("update");
    assert_eq!(
        store
            .get_pattern("p1")
            .expect("get")
            .expect("exists")
            .streak,
        3
    );

    let due = store.due_patterns(5, 10).expect("due patterns");
    assert_eq!(due.len(), 2);
    assert_eq!(due[0].id, "p1");
    assert_eq!(due[1].id, "p2");
    assert!(store.due_patterns(-1, 10).expect("none due").is_empty());
    assert!(store.list_patterns(0, 0).expect("zero limit").is_empty());
    assert!(store.get_pattern("missing").expect("get missing").is_none());
}

#[test]
fn memory_profile_defaults_and_upsert() {
    let dir = TempDir::new("storage-profile");
    let store = SqliteStudyStore::open(dir.join("nihonco.db")).expect("store opens");

    let initial = store.get_memory_profile().expect("default profile");
    assert_eq!(initial.user_name, None);
    assert_eq!(initial.jlpt_target, None);
    assert!(initial.interests.is_empty());
    assert!(initial.notes.is_empty());
    assert_eq!(initial.updated_at_ms, 0);

    let profile = MemoryProfile {
        user_name: Some("Kai".to_string()),
        jlpt_target: Some("N2".to_string()),
        interests: vec!["アニメ".to_string(), "料理".to_string()],
        notes: vec!["喜欢猫".to_string()],
        updated_at_ms: 1_700_000_000_001,
    };
    store.save_memory_profile(&profile).expect("save");

    let loaded = store.get_memory_profile().expect("load");
    assert_eq!(loaded.user_name, profile.user_name);
    assert_eq!(loaded.jlpt_target, profile.jlpt_target);
    assert_eq!(loaded.interests, profile.interests);
    assert_eq!(loaded.notes, profile.notes);
    assert_eq!(loaded.updated_at_ms, profile.updated_at_ms);

    let updated = MemoryProfile {
        updated_at_ms: 1_700_000_000_002,
        ..profile
    };
    store.save_memory_profile(&updated).expect("save again");
    assert_eq!(
        store.get_memory_profile().expect("load").updated_at_ms,
        updated.updated_at_ms
    );
}

#[test]
fn memory_episodes_are_newest_first_and_limited() {
    let dir = TempDir::new("storage-episodes");
    let store = SqliteStudyStore::open(dir.join("nihonco.db")).expect("store opens");

    for (id, created) in [("e1", 100), ("e2", 200), ("e3", 300)] {
        store
            .append_memory_episode(&MemoryEpisode {
                id: id.to_string(),
                summary: format!("summary-{id}"),
                tags: vec![id.to_string()],
                created_at_ms: created,
            })
            .expect("append episode");
    }

    let recent = store.list_memory_episodes(2).expect("recent");
    assert_eq!(
        recent.iter().map(|e| e.id.as_str()).collect::<Vec<_>>(),
        vec!["e3", "e2"]
    );
    assert_eq!(recent[0].tags, vec!["e3"]);
    assert_eq!(store.list_memory_episodes(10).expect("all").len(), 3);
    assert!(store.list_memory_episodes(0).expect("zero").is_empty());

    let duplicate = MemoryEpisode {
        id: "e1".to_string(),
        summary: "duplicate".to_string(),
        tags: Vec::new(),
        created_at_ms: 400,
    };
    assert!(store.append_memory_episode(&duplicate).is_err());
}

fn extracted_episode(summary: &str, created_at_ms: i64) -> MemoryEpisode {
    MemoryEpisode {
        id: crate::llm::memory_extract::extracted_episode_id(summary),
        summary: summary.into(),
        tags: vec!["京都".into()],
        created_at_ms,
    }
}

#[test]
fn case_08_episode_dedup_retains_distinct_dates_and_respects_window() {
    let store = SqliteStudyStore::open_in_memory().unwrap();
    let day = 24 * 60 * 60 * 1_000;
    let today = 100 * day;
    let mut legacy = extracted_episode("周六和小林去了京都", today);
    legacy.id = "legacy-trip".into();
    store.append_memory_episode(&legacy).unwrap();
    store.commit_memory_extraction(None, &[
        extracted_episode("周六和小林去了京都！", today),
        extracted_episode("星期六跟小林去京都玩", today),
        extracted_episode("一周后再去京都", today),
        extracted_episode("周日和小林去了京都", today),
        extracted_episode("星期六跟小王去京都玩", today),
        extracted_episode("5月20日和小林去了京都", today - 15 * day),
        extracted_episode("5月20日跟小林去京都玩", today),
    ]).unwrap();
    let page = store.list_memory_episodes_page(10, 0).unwrap();
    assert_eq!(page.total, 6);
    assert!(page
        .items
        .iter()
        .any(|card| card.episode.id == "legacy-trip"));
    assert!(!page
        .items
        .iter()
        .any(|card| card.episode.summary == "星期六跟小林去京都玩"));
}

#[test]
fn case_08_episode_capacity_preserves_over_limit_rows_and_resumes_below_limit() {
    let store = SqliteStudyStore::open_in_memory().unwrap();
    let limit = crate::dto::MAX_AUTO_EPISODES;
    let new = extracted_episode("新经历", 2_000);
    for number in 0..=limit {
        let mut legacy = extracted_episode(&format!("旧经历 {number}"), i64::from(number));
        legacy.id = format!("legacy-{number}");
        store.append_memory_episode(&legacy).unwrap();
    }
    for mut total in [limit + 1, limit] {
        store.commit_memory_extraction(None, std::slice::from_ref(&new)).unwrap();
        let page = store.list_memory_episodes_page(1, 0).unwrap();
        assert_eq!(page.total, total);
        assert_eq!(page.capacity_limit, limit);
        assert!(page.at_capacity);
        assert_ne!(page.items[0].episode.id, new.id);
        assert!(store
            .delete_memory_episode(&format!("legacy-{}", total - 1))
            .unwrap()
            .is_some());
        total -= 1;
        assert_eq!(store.list_memory_episodes_page(0, 0).unwrap().total, total);
    }
    let below = store.list_memory_episodes_page(0, 0).unwrap();
    assert!(!below.at_capacity);
    store.commit_memory_extraction(None, std::slice::from_ref(&new)).unwrap();
    let page = store.list_memory_episodes_page(1, 0).unwrap();
    assert_eq!(page.total, limit);
    assert!(page.at_capacity);
    assert_eq!(page.items[0].episode.id, new.id);
}

#[test]
fn chat_session_summary_saves_only_newer_coverage_for_the_same_session() {
    let dir = TempDir::new("storage-session-summary");
    let path = dir.join("nihonco.db");
    let first = SqliteStudyStore::open(&path).unwrap();
    let second = SqliteStudyStore::open(&path).unwrap();
    let initial = ChatSessionSummary {
        session_id: "session-1".into(),
        summary_text: "Initial summary".into(),
        covered_turn_seq: 3,
        updated_at_ms: 100,
    };
    assert!(first.save_chat_session_summary_if_newer(&initial).unwrap());
    assert_eq!(
        second.get_chat_session_summary().unwrap(),
        Some(initial.clone())
    );

    let newest = ChatSessionSummary {
        summary_text: "Newest summary".into(),
        covered_turn_seq: 5,
        updated_at_ms: 90,
        ..initial.clone()
    };
    let intermediate = ChatSessionSummary {
        summary_text: "Intermediate summary".into(),
        covered_turn_seq: 4,
        updated_at_ms: 110,
        ..initial.clone()
    };
    let start = Barrier::new(2);
    thread::scope(|scope| {
        scope.spawn(|| {
            start.wait();
            assert!(first.save_chat_session_summary_if_newer(&newest).unwrap());
        });
        scope.spawn(|| {
            start.wait();
            second
                .save_chat_session_summary_if_newer(&intermediate)
                .unwrap();
        });
    });
    for stale_seq in [4, 5] {
        let stale = ChatSessionSummary {
            summary_text: "Stale summary".into(),
            covered_turn_seq: stale_seq,
            updated_at_ms: 120,
            ..initial.clone()
        };
        assert!(!second.save_chat_session_summary_if_newer(&stale).unwrap());
    }
    assert_eq!(first.get_chat_session_summary().unwrap(), Some(newest));

    let replacement = ChatSessionSummary {
        session_id: "session-2".into(),
        summary_text: "New session summary".into(),
        covered_turn_seq: 1,
        updated_at_ms: 130,
    };
    assert!(second
        .save_chat_session_summary_if_newer(&replacement)
        .unwrap());
    assert_eq!(first.get_chat_session_summary().unwrap(), Some(replacement));
    first.clear_chat_session_summary().unwrap();
    first.clear_chat_session_summary().unwrap();
    assert!(second.get_chat_session_summary().unwrap().is_none());
}

#[test]
fn logs_roundtrip_and_route_asr_entries() {
    let dir = TempDir::new("storage-logs");
    let path = dir.join("nihonco.db");
    let store = SqliteStudyStore::open(&path).expect("store opens");

    let conv = log_entry("c1", "chat", 100);
    let asr = log_entry("a1", "asr.transcribe", 200);
    store.append_log(&conv).expect("append conv log");
    store.append_log(&asr).expect("append asr log");

    let recent = store.list_recent_logs(10).expect("recent logs");
    assert_eq!(
        recent
            .iter()
            .map(|entry| entry.id.as_str())
            .collect::<Vec<_>>(),
        vec!["a1", "c1"]
    );
    assert_eq!(log_to_json(&recent[0]), log_to_json(&asr));
    assert_eq!(recent[1].category, "chat");
    assert!(store.list_recent_logs(0).expect("zero").is_empty());

    let conn = Connection::open(&path).expect("raw connection");
    let conv_rows: i64 = conn
        .query_row("SELECT COUNT(*) FROM conv_logs", [], |row| row.get(0))
        .expect("count conv logs");
    let asr_rows: i64 = conn
        .query_row("SELECT COUNT(*) FROM asr_logs", [], |row| row.get(0))
        .expect("count asr logs");
    assert_eq!(conv_rows, 1);
    assert_eq!(asr_rows, 1);
}

#[test]
fn append_log_routes_only_exact_asr_categories_and_prefixes() {
    let dir = TempDir::new("storage-log-prefix");
    let path = dir.join("nihonco.db");
    let store = SqliteStudyStore::open(&path).expect("store opens");
    for category in [
        "ASR",
        "asd",
        "aSr.decode",
        "AsR_retry",
        "ASr/backend",
        "not-asr",
        "asrish",
        "asr-error",
    ] {
        store
            .append_log(&log_entry(category, category, 100))
            .unwrap();
    }

    let conn = Connection::open(path).expect("raw connection");
    let read_categories = |query| {
        conn.prepare(query)
            .unwrap()
            .query_map([], |row| row.get::<_, String>(0))
            .unwrap()
            .collect::<rusqlite::Result<Vec<_>>>()
            .unwrap()
    };
    assert_eq!(
        read_categories("SELECT category FROM asr_logs ORDER BY category"),
        ["ASR", "ASr/backend", "AsR_retry", "aSr.decode"]
    );
    assert_eq!(
        read_categories("SELECT category FROM conv_logs ORDER BY category"),
        ["asd", "asr-error", "asrish", "not-asr"]
    );
}

#[test]
fn asr_log_foreign_key_is_enforced_and_cascades() {
    let dir = TempDir::new("storage-fk");
    let store = SqliteStudyStore::open(dir.join("nihonco.db")).expect("store opens");

    let orphan = AsrLogEntry {
        id: "orphan".to_string(),
        conv_log_id: Some("missing".to_string()),
        level: "info".to_string(),
        category: "asr".to_string(),
        message: "orphan".to_string(),
        duration_ms: Some(1200),
        backend: Some("vulkan".to_string()),
        created_at_ms: 10,
    };
    match store.append_asr_log(&orphan) {
        Ok(()) => panic!("foreign key violation must be rejected"),
        Err(err) => assert!(
            err.to_string().contains("FOREIGN KEY"),
            "expected foreign key error, got: {err}"
        ),
    }

    store
        .append_log(&log_entry("c1", "chat", 100))
        .expect("append conv log");
    let linked = AsrLogEntry {
        id: "a1".to_string(),
        conv_log_id: Some("c1".to_string()),
        level: "info".to_string(),
        category: "asr".to_string(),
        message: "linked".to_string(),
        duration_ms: Some(900),
        backend: Some("vulkan".to_string()),
        created_at_ms: 110,
    };
    store
        .append_asr_log(&linked)
        .expect("append linked asr log");
    assert_eq!(store.list_recent_logs(10).expect("logs").len(), 2);

    assert!(store.delete_log("c1").expect("delete conv log"));
    let remaining = store.list_recent_logs(10).expect("logs after cascade");
    assert!(
        remaining.is_empty(),
        "linked ASR log should cascade, got {remaining:?}"
    );
    assert!(!store.delete_log("a1").expect("delete cascaded asr log"));
}

#[test]
fn enrich_cache_roundtrip_and_expiry() {
    let dir = TempDir::new("storage-cache");
    let store = SqliteStudyStore::open(dir.join("nihonco.db")).expect("store opens");

    store
        .put_enrich_cache("word:猫", r#"{"gloss":"cat"}"#, Some(1_000))
        .expect("put expiring");
    assert_eq!(
        store.get_enrich_cache("word:猫", 500).expect("fresh"),
        Some(r#"{"gloss":"cat"}"#.to_string())
    );
    assert_eq!(
        store.get_enrich_cache("word:猫", 2_000).expect("stale"),
        None
    );

    store
        .put_enrich_cache("word:猫", r#"{"gloss":"cat-2"}"#, None)
        .expect("put permanent");
    assert_eq!(
        store
            .get_enrich_cache("word:猫", i64::MAX)
            .expect("permanent"),
        Some(r#"{"gloss":"cat-2"}"#.to_string())
    );
    assert_eq!(store.get_enrich_cache("missing", 0).expect("missing"), None);
    assert_eq!(store.clear_enrich_cache().expect("clear cache"), 1);
    assert_eq!(
        store.get_enrich_cache("word:猫", 0).expect("cleared"),
        None
    );
    assert_eq!(store.clear_enrich_cache().expect("clear empty"), 0);
}

#[test]
fn daily_batches_upsert_and_read_back() {
    let dir = TempDir::new("storage-batches");
    let store = SqliteStudyStore::open(dir.join("nihonco.db")).expect("store opens");

    let batch = DailyBatchRecord {
        date_key: "2026-12-01".to_string(),
        kind: BatchKind::Vocab,
        total_target: 20,
        completed_count: 0,
        items_json: r#"[{"word":"猫"}]"#.to_string(),
    };
    store.upsert_daily_batch(&batch).expect("insert batch");
    assert_eq!(
        store
            .get_daily_batch("2026-12-01", BatchKind::Vocab)
            .expect("get batch"),
        Some(batch.clone())
    );

    let updated = DailyBatchRecord {
        completed_count: 7,
        items_json: r#"[{"word":"猫"},{"word":"犬"}]"#.to_string(),
        ..batch.clone()
    };
    store.upsert_daily_batch(&updated).expect("update batch");
    let loaded = store
        .get_daily_batch("2026-12-01", BatchKind::Vocab)
        .expect("get batch")
        .expect("exists");
    assert_eq!(loaded.completed_count, 7);
    assert_eq!(loaded.items_json, updated.items_json);
    assert_eq!(loaded.total_target, 20);

    let pattern_batch = DailyBatchRecord {
        date_key: "2026-12-01".to_string(),
        kind: BatchKind::Pattern,
        total_target: 5,
        completed_count: 0,
        items_json: "[]".to_string(),
    };
    store
        .upsert_daily_batch(&pattern_batch)
        .expect("insert pattern batch");
    assert_eq!(
        store
            .get_daily_batch("2026-12-01", BatchKind::Pattern)
            .expect("get pattern batch"),
        Some(pattern_batch)
    );
    assert_eq!(
        store
            .get_daily_batch("2026-01-01", BatchKind::Vocab)
            .expect("missing batch"),
        None
    );
}

#[test]
fn concurrent_reads_and_writes_share_one_store() {
    let dir = TempDir::new("storage-concurrent");
    let store = Arc::new(SqliteStudyStore::open(dir.join("nihonco.db")).expect("store opens"));

    let mut handles = Vec::new();
    for worker in 0..8_u32 {
        let store = Arc::clone(&store);
        handles.push(thread::spawn(move || {
            for index in 0..25_i64 {
                let entry = word(&format!("w-{worker}-{index}"), index);
                store.upsert_word(&entry).expect("concurrent upsert");
                if index % 5 == 0 {
                    let listed = store.list_words(10, 0).expect("concurrent list");
                    assert!(listed.len() <= 10);
                }
            }
        }));
    }

    let reader_store = Arc::clone(&store);
    let reader = thread::spawn(move || {
        for _ in 0..50 {
            let count = reader_store.count_words().expect("concurrent count");
            assert!(count <= 200);
        }
    });

    for handle in handles {
        handle.join().expect("writer thread");
    }
    reader.join().expect("reader thread");

    assert_eq!(store.count_words().expect("final count"), 200);
    for worker in 0..8 {
        for index in [0_i64, 12, 24] {
            assert!(
                store
                    .get_word(&format!("w-{worker}-{index}"))
                    .expect("get")
                    .is_some(),
                "missing w-{worker}-{index}"
            );
        }
    }
}

#[test]
fn two_connections_observe_each_others_commits() {
    let dir = TempDir::new("storage-two-connections");
    let path = dir.join("nihonco.db");
    let first = SqliteStudyStore::open(&path).expect("first store");
    let second = SqliteStudyStore::open(&path).expect("second store");

    first
        .upsert_word(&word("花", 100))
        .expect("write via first");
    let seen_by_second = second
        .get_word("花")
        .expect("read via second")
        .expect("visible after commit");
    assert_eq!(seen_by_second.stage, WordStage::New);

    let mut updated = seen_by_second;
    updated.stage = WordStage::Learning;
    second.upsert_word(&updated).expect("write via second");

    let seen_by_first = first
        .get_word("花")
        .expect("read via first")
        .expect("updated row");
    assert_eq!(seen_by_first.stage, WordStage::Learning);
    assert_eq!(first.count_words().expect("count"), 1);
}

#[test]
fn in_memory_store_works_and_is_isolated() {
    let first = SqliteStudyStore::open_in_memory().expect("memory store");
    let second = SqliteStudyStore::open_in_memory().expect("second memory store");

    assert!(first.path().is_none());
    assert_eq!(
        first
            .journal_mode()
            .expect("journal mode")
            .to_ascii_lowercase(),
        "memory"
    );
    first.upsert_word(&word("空", 0)).expect("insert");
    assert_eq!(first.count_words().expect("count"), 1);
    assert_eq!(second.count_words().expect("isolated count"), 0);
}

#[test]
fn unknown_stage_value_is_reported() {
    let dir = TempDir::new("storage-bad-stage");
    let path = dir.join("nihonco.db");
    let store = SqliteStudyStore::open(&path).expect("store opens");
    store.upsert_word(&word("猫", 1)).expect("insert");

    {
        let conn = Connection::open(&path).expect("raw connection");
        conn.execute(
            "UPDATE word_progress SET stage = 'bogus' WHERE word = '猫'",
            [],
        )
        .expect("corrupt stage");
    }

    match store.list_words(10, 0) {
        Ok(_) => panic!("unknown stage must be reported"),
        Err(CoreError::Storage(message)) => {
            assert!(message.contains("unknown word stage"), "got: {message}")
        }
        Err(other) => panic!("expected storage error, got: {other}"),
    }
}
