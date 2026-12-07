//! Versioned SQLite schema and the migration runner.
//!
//! Migration history is validated and pending migrations are applied in one immediate transaction.
//! Stored SQL checksums catch changes to the recorded migration history; SQLite's
//! PRAGMA user_version is checked against that history.

use std::collections::HashMap;

use rusqlite::{Connection, Transaction, TransactionBehavior};

use crate::error::{CoreError, CoreResult};

/// Baseline framework table; created before any versioned migration runs.
const CREATE_MIGRATIONS_TABLE: &str = r#"
CREATE TABLE IF NOT EXISTS schema_migrations (
    version       INTEGER NOT NULL PRIMARY KEY,
    name          TEXT    NOT NULL,
    checksum      TEXT    NOT NULL,
    applied_at_ms INTEGER NOT NULL DEFAULT 0
) STRICT;
"#;

/// Version 1: the complete M1 persistence schema (docs/V2-PLAN.md §4.4).
const INITIAL_SCHEMA: &str = r#"
CREATE TABLE IF NOT EXISTS word_progress (
    word          TEXT    NOT NULL PRIMARY KEY,
    reading       TEXT    NOT NULL DEFAULT '',
    gloss_zh      TEXT    NOT NULL DEFAULT '',
    jlpt_level    TEXT,
    stage         TEXT    NOT NULL DEFAULT 'new',
    streak        INTEGER NOT NULL DEFAULT 0,
    interval_days REAL    NOT NULL DEFAULT 0.0,
    due_at_ms     INTEGER NOT NULL DEFAULT 0,
    alts_json     TEXT    NOT NULL DEFAULT '[]',
    created_at_ms INTEGER NOT NULL DEFAULT 0,
    updated_at_ms INTEGER NOT NULL DEFAULT 0
) STRICT;

CREATE INDEX IF NOT EXISTS idx_word_progress_due ON word_progress (due_at_ms ASC, word ASC);
CREATE INDEX IF NOT EXISTS idx_word_progress_stage ON word_progress (stage, due_at_ms);

CREATE TABLE IF NOT EXISTS daily_batches (
    id              INTEGER NOT NULL PRIMARY KEY AUTOINCREMENT,
    date_key        TEXT    NOT NULL,
    kind            TEXT    NOT NULL,
    total_target    INTEGER NOT NULL DEFAULT 0,
    completed_count INTEGER NOT NULL DEFAULT 0,
    items_json      TEXT    NOT NULL DEFAULT '[]',
    created_at_ms   INTEGER NOT NULL DEFAULT 0,
    updated_at_ms   INTEGER NOT NULL DEFAULT 0,
    UNIQUE (date_key, kind)
) STRICT;

CREATE TABLE IF NOT EXISTS pattern_progress (
    id            TEXT    NOT NULL PRIMARY KEY,
    pattern       TEXT    NOT NULL DEFAULT '',
    jlpt_level    TEXT    NOT NULL DEFAULT '',
    gloss_zh      TEXT    NOT NULL DEFAULT '',
    example_jp    TEXT    NOT NULL DEFAULT '',
    example_zh    TEXT    NOT NULL DEFAULT '',
    due_at_ms     INTEGER NOT NULL DEFAULT 0,
    streak        INTEGER NOT NULL DEFAULT 0,
    created_at_ms INTEGER NOT NULL DEFAULT 0,
    updated_at_ms INTEGER NOT NULL DEFAULT 0
) STRICT;

CREATE INDEX IF NOT EXISTS idx_pattern_progress_due ON pattern_progress (due_at_ms ASC, id ASC);

CREATE TABLE IF NOT EXISTS memory_profile (
    id             INTEGER NOT NULL PRIMARY KEY CHECK (id = 1),
    user_name      TEXT,
    jlpt_target    TEXT,
    interests_json TEXT    NOT NULL DEFAULT '[]',
    notes_json     TEXT    NOT NULL DEFAULT '[]',
    updated_at_ms  INTEGER NOT NULL DEFAULT 0
) STRICT;

CREATE TABLE IF NOT EXISTS memory_episodes (
    id            TEXT    NOT NULL PRIMARY KEY,
    summary       TEXT    NOT NULL DEFAULT '',
    tags_json     TEXT    NOT NULL DEFAULT '[]',
    created_at_ms INTEGER NOT NULL DEFAULT 0
) STRICT;

CREATE INDEX IF NOT EXISTS idx_memory_episodes_created
    ON memory_episodes (created_at_ms DESC, id DESC);

CREATE TABLE IF NOT EXISTS enrich_cache (
    cache_key     TEXT    NOT NULL PRIMARY KEY,
    payload_json  TEXT    NOT NULL,
    created_at_ms INTEGER NOT NULL DEFAULT 0,
    updated_at_ms INTEGER NOT NULL DEFAULT 0,
    expires_at_ms INTEGER
) STRICT;

CREATE INDEX IF NOT EXISTS idx_enrich_cache_expires ON enrich_cache (expires_at_ms);

CREATE TABLE IF NOT EXISTS conv_logs (
    id            TEXT    NOT NULL PRIMARY KEY,
    level         TEXT    NOT NULL DEFAULT 'info',
    category      TEXT    NOT NULL DEFAULT 'conv',
    message       TEXT    NOT NULL DEFAULT '',
    turn_id       TEXT,
    payload_json  TEXT,
    created_at_ms INTEGER NOT NULL DEFAULT 0
) STRICT;

CREATE INDEX IF NOT EXISTS idx_conv_logs_created ON conv_logs (created_at_ms DESC, id DESC);

CREATE TABLE IF NOT EXISTS asr_logs (
    id            TEXT    NOT NULL PRIMARY KEY,
    conv_log_id   TEXT,
    level         TEXT    NOT NULL DEFAULT 'info',
    category      TEXT    NOT NULL DEFAULT 'asr',
    message       TEXT    NOT NULL DEFAULT '',
    duration_ms   INTEGER,
    backend       TEXT,
    created_at_ms INTEGER NOT NULL DEFAULT 0,
    FOREIGN KEY (conv_log_id) REFERENCES conv_logs (id) ON DELETE CASCADE
) STRICT;

CREATE INDEX IF NOT EXISTS idx_asr_logs_created ON asr_logs (created_at_ms DESC, id DESC);
CREATE INDEX IF NOT EXISTS idx_asr_logs_conv ON asr_logs (conv_log_id);
"#;

/// Version 2: 4-step vocab mastery stage and per-skill practice counters.
const VOCAB_FOUR_STEP_MIGRATION: &str = r#"
ALTER TABLE word_progress ADD COLUMN mastery_stage INTEGER NOT NULL DEFAULT 0;
ALTER TABLE word_progress ADD COLUMN read_ok       INTEGER NOT NULL DEFAULT 0;
ALTER TABLE word_progress ADD COLUMN write_ok      INTEGER NOT NULL DEFAULT 0;
ALTER TABLE word_progress ADD COLUMN listen_ok     INTEGER NOT NULL DEFAULT 0;
ALTER TABLE word_progress ADD COLUMN speak_ok      INTEGER NOT NULL DEFAULT 0;
"#;

/// Version 3: one persisted summary for resuming the current chat session.
const CHAT_SESSION_SUMMARY_MIGRATION: &str = r#"
CREATE TABLE IF NOT EXISTS chat_session_summary (
    id               INTEGER NOT NULL PRIMARY KEY CHECK (id = 1),
    session_id       TEXT    NOT NULL DEFAULT '',
    summary_text     TEXT    NOT NULL DEFAULT '',
    covered_turn_seq INTEGER NOT NULL DEFAULT 0,
    updated_at_ms    INTEGER NOT NULL DEFAULT 0
) STRICT;
"#;

/// Version 4: original turns and character-scoped conversation memory.
const CHARACTER_MEMORY_MIGRATION: &str = r#"
CREATE TABLE IF NOT EXISTS recent_chat_turns (
    id            TEXT    NOT NULL PRIMARY KEY,
    character_id  TEXT    NOT NULL DEFAULT 'default',
    turn_seq      INTEGER NOT NULL,
    source        TEXT    NOT NULL DEFAULT 'chat',
    scene_title   TEXT,
    user_text     TEXT    NOT NULL DEFAULT '',
    reply_ja      TEXT    NOT NULL DEFAULT '',
    reply_zh      TEXT    NOT NULL DEFAULT '',
    created_at_ms INTEGER NOT NULL DEFAULT 0,
    receiver_origin TEXT,
    screen_context INTEGER NOT NULL DEFAULT 0
) STRICT;
CREATE INDEX IF NOT EXISTS idx_recent_chat_turns_char_seq
    ON recent_chat_turns (character_id, turn_seq DESC);

ALTER TABLE memory_episodes ADD COLUMN character_id TEXT NOT NULL DEFAULT 'default';
ALTER TABLE memory_episodes ADD COLUMN pinned INTEGER NOT NULL DEFAULT 0;
CREATE INDEX IF NOT EXISTS idx_memory_episodes_char_created
    ON memory_episodes (character_id, created_at_ms DESC, id DESC);

ALTER TABLE chat_session_summary RENAME TO chat_session_summary_v3;
CREATE TABLE chat_session_summary (
    character_id     TEXT    NOT NULL PRIMARY KEY,
    session_id       TEXT    NOT NULL DEFAULT '',
    summary_text     TEXT    NOT NULL DEFAULT '',
    covered_turn_seq INTEGER NOT NULL DEFAULT 0,
    updated_at_ms    INTEGER NOT NULL DEFAULT 0
) STRICT;
INSERT INTO chat_session_summary (character_id, session_id, summary_text, covered_turn_seq, updated_at_ms)
    SELECT 'default', session_id, summary_text, covered_turn_seq, updated_at_ms
    FROM chat_session_summary_v3;
DROP TABLE chat_session_summary_v3;
"#;

pub(crate) struct Migration {
    pub(crate) version: u32,
    pub(crate) name: &'static str,
    pub(crate) sql: &'static str,
}

pub(crate) const MIGRATIONS: &[Migration] = &[
    Migration {
        version: 1,
        name: "initial_schema",
        sql: INITIAL_SCHEMA,
    },
    Migration {
        version: 2,
        name: "vocab_four_step_progress",
        sql: VOCAB_FOUR_STEP_MIGRATION,
    },
    Migration {
        version: 3,
        name: "chat_session_summary",
        sql: CHAT_SESSION_SUMMARY_MIGRATION,
    },
    Migration {
        version: 4,
        name: "character_memory",
        sql: CHARACTER_MEMORY_MIGRATION,
    },
];

/// Highest schema version known to this build.
pub(crate) const LATEST_SCHEMA_VERSION: u32 = 4;

/// Returns the highest schema version this build can migrate to.
pub fn latest_schema_version() -> u32 {
    LATEST_SCHEMA_VERSION
}

struct AppliedMigration {
    name: String,
    checksum: String,
}

pub(crate) fn migrate(conn: &mut Connection) -> CoreResult<()> {
    // Lock before reading either version marker. Otherwise two first-open callers can both
    // decide that the same migration is pending.
    let tx = conn
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .map_err(storage_err)?;
    let user_version: i64 = tx
        .pragma_query_value(None, "user_version", |row| row.get(0))
        .map_err(storage_err)?;
    reject_future_version(user_version)?;

    tx.execute_batch(CREATE_MIGRATIONS_TABLE)
        .map_err(storage_err)?;
    let applied = read_applied(&tx)?;
    let max_applied = applied.keys().copied().max().unwrap_or(0);
    reject_future_version(i64::from(max_applied))?;
    if user_version != i64::from(max_applied) {
        return Err(CoreError::Storage(format!(
            "database schema markers disagree: user_version is {user_version}, migration history ends at {max_applied}"
        )));
    }

    for migration in MIGRATIONS.iter().filter(|m| m.version <= max_applied) {
        let record = applied.get(&migration.version).ok_or_else(|| {
            CoreError::Storage(format!(
                "database schema migration {} is missing",
                migration.version
            ))
        })?;
        let expected = checksum(migration.sql);
        if record.name != migration.name || record.checksum != expected {
            return Err(CoreError::Storage(format!(
                "database schema migration {} ({}) checksum mismatch: expected {expected}, found {}",
                migration.version, migration.name, record.checksum
            )));
        }
    }

    for migration in MIGRATIONS.iter().filter(|m| m.version > max_applied) {
        apply(&tx, migration)?;
    }

    tx.commit().map_err(storage_err)
}

fn reject_future_version(version: i64) -> CoreResult<()> {
    if version > i64::from(LATEST_SCHEMA_VERSION) {
        return Err(CoreError::Storage(format!(
            "database schema version {version} is newer than the supported version \
             {LATEST_SCHEMA_VERSION}; update Nihonco or restore a compatible backup"
        )));
    }
    Ok(())
}

fn apply(tx: &Transaction<'_>, migration: &Migration) -> CoreResult<()> {
    tx.execute_batch(migration.sql).map_err(storage_err)?;
    tx.execute(
        "INSERT INTO schema_migrations (version, name, checksum, applied_at_ms) \
         VALUES (?1, ?2, ?3, ?4)",
        rusqlite::params![
            i64::from(migration.version),
            migration.name,
            checksum(migration.sql),
            now_ms()
        ],
    )
    .map_err(storage_err)?;
    tx.pragma_update(None, "user_version", i64::from(migration.version))
        .map_err(storage_err)
}

fn read_applied(conn: &Connection) -> CoreResult<HashMap<u32, AppliedMigration>> {
    let mut statement = conn
        .prepare("SELECT version, name, checksum FROM schema_migrations")
        .map_err(storage_err)?;
    let rows = statement
        .query_map([], |row| {
            Ok((
                row.get::<_, i64>(0)?,
                AppliedMigration {
                    name: row.get(1)?,
                    checksum: row.get(2)?,
                },
            ))
        })
        .map_err(storage_err)?;

    let mut applied = HashMap::new();
    for row in rows {
        let (version, record) = row.map_err(storage_err)?;
        let version = u32::try_from(version).map_err(|_| {
            CoreError::Storage(format!("invalid negative schema version {version}"))
        })?;
        applied.insert(version, record);
    }
    Ok(applied)
}

fn storage_err(err: rusqlite::Error) -> CoreError {
    CoreError::Storage(err.to_string())
}

fn checksum(sql: &str) -> String {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for byte in sql.as_bytes() {
        hash ^= u64::from(*byte);
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    format!("{hash:016x}")
}

fn now_ms() -> i64 {
    use std::time::{SystemTime, UNIX_EPOCH};
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}
