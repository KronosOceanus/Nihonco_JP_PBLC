//! `SqliteStudyStore`: the SQLite + WAL implementation of [`crate::traits::StudyStore`].
//!
//! A single [`rusqlite::Connection`] guarded by a [`std::sync::Mutex`] provides the simplest
//! correct concurrency model: WAL lets other threads/processes read while this store writes, and
//! a busy timeout absorbs short write-lock contention. Multi-connection tests cover the
//! cross-connection visibility guarantees.

use std::collections::HashSet;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard};

use rusqlite::types::Type;
use rusqlite::{Connection, OptionalExtension, Row, params};
use serde::Serialize;
use serde::de::DeserializeOwned;

use crate::dto::{
    ChatSessionSummary, LogEntry, MemoryCard, MemoryEpisode, MemoryEpisodePage, MemoryProfile,
    PatternEntry, RecentChatSource, RecentChatTurn, VocabSkill, WordProgress, WordStage,
    DEFAULT_CHARACTER_ID, MAX_AUTO_EPISODES, RECENT_CHAT_CAPACITY,
};
use crate::error::{CoreError, CoreResult};
use crate::llm::memory_extract::{
    character_episode_id, episodes_are_duplicates, extracted_episode_id,
};
use crate::traits::StudyStore;

use super::schema::{latest_schema_version, migrate};

const BUSY_TIMEOUT_MS: u64 = 5_000;

/// Which daily batch a row belongs to (`daily_batches.kind`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BatchKind {
    Vocab,
    Pattern,
}

impl BatchKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Vocab => "vocab",
            Self::Pattern => "pattern",
        }
    }

    pub fn parse(raw: &str) -> CoreResult<Self> {
        match raw {
            "vocab" => Ok(Self::Vocab),
            "pattern" => Ok(Self::Pattern),
            other => Err(CoreError::InvalidInput(format!(
                "unknown daily batch kind {other:?} (expected \"vocab\" or \"pattern\")"
            ))),
        }
    }
}

/// One row of `daily_batches`.
///
/// `items_json` stays a raw JSON array because vocab batches hold [`WordProgress`] items while
/// pattern batches hold [`PatternEntry`] items; typed decoders land with the M3 study modules.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DailyBatchRecord {
    pub date_key: String,
    pub kind: BatchKind,
    pub total_target: u32,
    pub completed_count: u32,
    pub items_json: String,
}

/// One row of `asr_logs`, optionally linked to a `conv_logs` row (FK, `ON DELETE CASCADE`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AsrLogEntry {
    pub id: String,
    pub conv_log_id: Option<String>,
    pub level: String,
    pub category: String,
    pub message: String,
    pub duration_ms: Option<u32>,
    pub backend: Option<String>,
    pub created_at_ms: i64,
}

/// SQLite-backed persistence for study progress, memory, caches, and logs.
///
/// Construct with [`SqliteStudyStore::open`] (file, WAL enabled) or
/// [`SqliteStudyStore::open_in_memory`] (tests / ephemeral sessions).
pub struct SqliteStudyStore {
    conn: Mutex<Connection>,
    path: Option<PathBuf>,
}

impl SqliteStudyStore {
    fn clear_character_rows(&self, character_id: &str, include_cards: bool) -> CoreResult<()> {
        let mut conn = self.lock();
        let tx = conn
            .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
            .map_err(storage_err)?;
        tx.execute(
            "DELETE FROM recent_chat_turns WHERE character_id=?1",
            [character_id],
        )
        .map_err(storage_err)?;
        tx.execute(
            "DELETE FROM chat_session_summary WHERE character_id=?1",
            [character_id],
        )
        .map_err(storage_err)?;
        if include_cards {
            tx.execute("DELETE FROM memory_episodes WHERE character_id=?1", [character_id])
                .map_err(storage_err)?;
        }
        tx.commit().map_err(storage_err)?;
        if let Some(marker) = self.summary_revocation_marker(character_id) {
            // The SQL deletion is committed. A leftover marker still denies
            // summary restoration and can be flushed by the next summary access.
            let _ = fs::remove_file(marker);
        }
        Ok(())
    }

    /// Opens (or creates) `nihonco.db` at `path`, enables WAL/FK pragmas, and migrates the schema.
    pub fn open(path: impl AsRef<Path>) -> CoreResult<Self> {
        let path = path.as_ref();
        if let Some(parent) = path.parent() {
            if !parent.as_os_str().is_empty() {
                fs::create_dir_all(parent)?;
            }
        }
        let conn = Connection::open(path).map_err(storage_err)?;
        Self::initialize(conn, Some(path.to_path_buf()))
    }

    /// Creates an ephemeral in-memory database (WAL is unavailable for `:memory:`).
    pub fn open_in_memory() -> CoreResult<Self> {
        let conn = Connection::open_in_memory().map_err(storage_err)?;
        Self::initialize(conn, None)
    }

    fn initialize(mut conn: Connection, path: Option<PathBuf>) -> CoreResult<Self> {
        configure(&conn)?;
        migrate(&mut conn)?;
        if path.is_some() {
            enable_wal(&conn)?;
        }
        Ok(Self {
            conn: Mutex::new(conn),
            path,
        })
    }

    /// Database file path, or `None` for an in-memory database.
    pub fn path(&self) -> Option<&Path> {
        self.path.as_deref()
    }

    fn summary_revocation_marker(&self, character_id: &str) -> Option<PathBuf> {
        self.path.as_ref().map(|path| {
            let mut name = path.as_os_str().to_owned();
            name.push(".summary-revoked");
            if character_id != DEFAULT_CHARACTER_ID {
                name.push(format!(".{}", hex::encode(character_id)));
            }
            PathBuf::from(name)
        })
    }

    /// The backup contains only the main database. A pending out-of-band revocation
    /// must be applied before that database can be published on its own.
    pub fn verify_summary_revocation_flushed(&self) -> CoreResult<()> {
        if let Some(marker) = self.summary_revocation_marker(DEFAULT_CHARACTER_ID) {
            let prefix = marker
                .file_name()
                .expect("marker has a filename")
                .to_string_lossy();
            let scoped_prefix = format!("{prefix}.");
            let parent = marker
                .parent()
                .filter(|path| !path.as_os_str().is_empty())
                .unwrap_or(Path::new("."));
            for entry in fs::read_dir(parent)? {
                let name = entry?.file_name();
                let name = name.to_string_lossy();
                if name == prefix || name.starts_with(&scoped_prefix) {
                    return Err(CoreError::Storage(
                        "续聊摘要作废尚未写回数据库，请恢复数据库写权限后重试".into(),
                    ));
                }
            }
        }
        Ok(())
    }

    fn flush_summary_revocation(&self, conn: &Connection, character_id: &str) -> CoreResult<()> {
        if let Some(marker) = self.summary_revocation_marker(character_id) {
            if marker.try_exists()? {
                conn.execute(
                    "DELETE FROM chat_session_summary WHERE character_id=?1",
                    [character_id],
                )
                .map_err(storage_err)?;
                fs::remove_file(marker)?;
            }
        }
        Ok(())
    }

    fn mutate_recent_chat_turn(
        &self,
        character_id: &str,
        mutate: impl FnOnce(&Connection) -> rusqlite::Result<i64>,
    ) -> CoreResult<bool> {
        let mut conn = self.lock();
        self.flush_summary_revocation(&conn, character_id)?;
        let tx = conn
            .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
            .map_err(storage_err)?;
        let seq = mutate(&tx).optional().map_err(storage_err)?;
        if let Some(seq) = seq {
            tx.execute(
                "DELETE FROM chat_session_summary WHERE character_id=?1 AND covered_turn_seq>=?2",
                params![character_id, seq],
            )
            .map_err(storage_err)?;
        }
        tx.commit().map_err(storage_err)?;
        Ok(seq.is_some())
    }

    /// Current `PRAGMA user_version` (the applied schema version).
    pub fn schema_version(&self) -> CoreResult<u32> {
        self.with_conn(|conn| {
            let version: i64 = conn
                .query_row("PRAGMA user_version", [], |row| row.get(0))
                .map_err(storage_err)?;
            u32::try_from(version).map_err(|_| {
                CoreError::Storage(format!("invalid negative schema version {version}"))
            })
        })
    }

    /// Highest schema version this build knows about.
    pub fn supported_schema_version(&self) -> u32 {
        latest_schema_version()
    }

    /// Applied migration versions, ascending.
    pub fn applied_migration_versions(&self) -> CoreResult<Vec<u32>> {
        self.with_conn(|conn| {
            let mut statement = conn
                .prepare("SELECT version FROM schema_migrations ORDER BY version ASC")
                .map_err(storage_err)?;
            let rows = statement
                .query_map([], |row| row.get::<_, i64>(0))
                .map_err(storage_err)?;
            let mut versions = Vec::new();
            for row in rows {
                let version = row.map_err(storage_err)?;
                versions.push(u32::try_from(version).map_err(|_| {
                    CoreError::Storage(format!("invalid negative schema version {version}"))
                })?);
            }
            Ok(versions)
        })
    }

    /// SQLite journal mode (`wal` for file databases once WAL is active).
    pub fn journal_mode(&self) -> CoreResult<String> {
        self.with_conn(|conn| {
            conn.query_row("PRAGMA journal_mode", [], |row| row.get::<_, String>(0))
                .map_err(storage_err)
        })
    }

    /// Whether `PRAGMA foreign_keys` is enabled on the store connection.
    pub fn foreign_keys_enabled(&self) -> CoreResult<bool> {
        self.with_conn(|conn| {
            let enabled: i64 = conn
                .query_row("PRAGMA foreign_keys", [], |row| row.get(0))
                .map_err(storage_err)?;
            Ok(enabled != 0)
        })
    }

    /// User table names, ascending (excludes internal `sqlite_*` tables).
    pub fn table_names(&self) -> CoreResult<Vec<String>> {
        self.with_conn(|conn| {
            let mut statement = conn
                .prepare(
                    "SELECT name FROM sqlite_master \
                     WHERE type = 'table' AND name NOT LIKE 'sqlite_%' ORDER BY name ASC",
                )
                .map_err(storage_err)?;
            let rows = statement
                .query_map([], |row| row.get::<_, String>(0))
                .map_err(storage_err)?;
            rows.collect::<rusqlite::Result<Vec<_>>>()
                .map_err(storage_err)
        })
    }

    /// Runs `PRAGMA quick_check`; errors if SQLite reports any corruption.
    pub fn integrity_check(&self) -> CoreResult<()> {
        self.with_conn(|conn| {
            let result: String = conn
                .query_row("PRAGMA quick_check", [], |row| row.get(0))
                .map_err(storage_err)?;
            if result == "ok" {
                Ok(())
            } else {
                Err(CoreError::Storage(format!(
                    "sqlite integrity check failed: {result}"
                )))
            }
        })
    }

    /// Truncates the WAL file (used before backups / app shutdown).
    pub fn checkpoint(&self) -> CoreResult<()> {
        self.with_conn(|conn| {
            self.flush_summary_revocation(conn, DEFAULT_CHARACTER_ID)?;
            conn.execute_batch("PRAGMA wal_checkpoint(TRUNCATE);")
                .map_err(storage_err)
        })
    }

    // ---- Word extras ----

    pub fn get_word(&self, word: &str) -> CoreResult<Option<WordProgress>> {
        self.with_conn(|conn| {
            conn.query_row(GET_WORD_SQL, params![word], row_to_word)
                .optional()
                .map_err(storage_err)
        })
    }

    pub fn delete_word(&self, word: &str) -> CoreResult<bool> {
        self.with_conn(|conn| {
            let affected = conn
                .execute("DELETE FROM word_progress WHERE word = ?1", params![word])
                .map_err(storage_err)?;
            Ok(affected > 0)
        })
    }

    pub fn count_words(&self) -> CoreResult<u64> {
        self.with_conn(|conn| {
            let count: i64 = conn
                .query_row("SELECT COUNT(*) FROM word_progress", [], |row| row.get(0))
                .map_err(storage_err)?;
            Ok(count.max(0) as u64)
        })
    }

    /// Words whose `due_at_ms` is at or before `now_ms`, oldest first.
    pub fn due_words(&self, now_ms: i64, limit: u32) -> CoreResult<Vec<WordProgress>> {
        if limit == 0 {
            return Ok(Vec::new());
        }
        self.with_conn(|conn| {
            let mut statement = conn.prepare(DUE_WORDS_SQL).map_err(storage_err)?;
            let rows = statement
                .query_map(params![now_ms, i64::from(limit)], row_to_word)
                .map_err(storage_err)?;
            rows.collect::<rusqlite::Result<Vec<_>>>()
                .map_err(storage_err)
        })
    }

    // ---- Pattern extras ----

    pub fn get_pattern(&self, id: &str) -> CoreResult<Option<PatternEntry>> {
        self.with_conn(|conn| {
            conn.query_row(GET_PATTERN_SQL, params![id], row_to_pattern)
                .optional()
                .map_err(storage_err)
        })
    }

    /// Patterns whose `due_at_ms` is at or before `now_ms`, oldest first.
    pub fn due_patterns(&self, now_ms: i64, limit: u32) -> CoreResult<Vec<PatternEntry>> {
        if limit == 0 {
            return Ok(Vec::new());
        }
        self.with_conn(|conn| {
            let mut statement = conn.prepare(DUE_PATTERNS_SQL).map_err(storage_err)?;
            let rows = statement
                .query_map(params![now_ms, i64::from(limit)], row_to_pattern)
                .map_err(storage_err)?;
            rows.collect::<rusqlite::Result<Vec<_>>>()
                .map_err(storage_err)
        })
    }

    // ---- Daily batches ----

    /// Inserts or updates the `(date_key, kind)` batch row.
    pub fn upsert_daily_batch(&self, batch: &DailyBatchRecord) -> CoreResult<()> {
        let now = now_ms();
        self.with_conn(|conn| {
            conn.execute(
                UPSERT_DAILY_BATCH_SQL,
                params![
                    batch.date_key.as_str(),
                    batch.kind.as_str(),
                    i64::from(batch.total_target),
                    i64::from(batch.completed_count),
                    batch.items_json.as_str(),
                    now,
                    now
                ],
            )
            .map_err(storage_err)?;
            Ok(())
        })
    }

    pub fn get_daily_batch(
        &self,
        date_key: &str,
        kind: BatchKind,
    ) -> CoreResult<Option<DailyBatchRecord>> {
        self.with_conn(|conn| {
            conn.query_row(
                GET_DAILY_BATCH_SQL,
                params![date_key, kind.as_str()],
                row_to_daily_batch,
            )
            .optional()
            .map_err(storage_err)
        })
    }

    // ---- Enrich cache ----

    /// Returns a non-expired cached payload for `cache_key`.
    pub fn get_enrich_cache(&self, cache_key: &str, now_ms: i64) -> CoreResult<Option<String>> {
        self.with_conn(|conn| {
            conn.query_row(
                "SELECT payload_json FROM enrich_cache \
                 WHERE cache_key = ?1 AND (expires_at_ms IS NULL OR expires_at_ms > ?2)",
                params![cache_key, now_ms],
                |row| row.get::<_, String>(0),
            )
            .optional()
            .map_err(storage_err)
        })
    }

    /// Inserts or replaces a cached payload; `expires_at_ms = None` means "never expires".
    pub fn put_enrich_cache(
        &self,
        cache_key: &str,
        payload_json: &str,
        expires_at_ms: Option<i64>,
    ) -> CoreResult<()> {
        let now = now_ms();
        self.with_conn(|conn| {
            conn.execute(
                UPSERT_ENRICH_CACHE_SQL,
                params![cache_key, payload_json, now, now, expires_at_ms],
            )
            .map_err(storage_err)?;
            Ok(())
        })
    }

    /// Removes all entries from `enrich_cache` and returns the deleted row count.
    pub fn clear_enrich_cache(&self) -> CoreResult<u64> {
        self.with_conn(|conn| {
            let deleted = conn
                .execute("DELETE FROM enrich_cache", [])
                .map_err(storage_err)?;
            Ok(deleted as u64)
        })
    }

    // ---- ASR logs & maintenance ----

    /// Appends an ASR log row; `conv_log_id` must reference an existing `conv_logs` row.
    pub fn append_asr_log(&self, entry: &AsrLogEntry) -> CoreResult<()> {
        self.with_conn(|conn| {
            conn.execute(
                INSERT_ASR_LOG_SQL,
                params![
                    entry.id.as_str(),
                    entry.conv_log_id.as_deref(),
                    entry.level.as_str(),
                    entry.category.as_str(),
                    entry.message.as_str(),
                    entry.duration_ms.map(i64::from),
                    entry.backend.as_deref(),
                    entry.created_at_ms
                ],
            )
            .map_err(storage_err)?;
            Ok(())
        })
    }

    /// Deletes a log row from `conv_logs` or `asr_logs` (cascades linked ASR rows).
    pub fn delete_log(&self, id: &str) -> CoreResult<bool> {
        self.with_conn(|conn| {
            let conv = conn
                .execute("DELETE FROM conv_logs WHERE id = ?1", params![id])
                .map_err(storage_err)?;
            let asr = conn
                .execute("DELETE FROM asr_logs WHERE id = ?1", params![id])
                .map_err(storage_err)?;
            Ok(conv + asr > 0)
        })
    }

    fn with_conn<T>(&self, operation: impl FnOnce(&Connection) -> CoreResult<T>) -> CoreResult<T> {
        let guard = self.lock();
        operation(&guard)
    }

    fn lock(&self) -> MutexGuard<'_, Connection> {
        self.conn
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }
}

fn write_word(conn: &Connection, entry: &WordProgress) -> CoreResult<()> {
    let alts_json = encode_json(&entry.alts)?;
    let now = now_ms();
    conn.execute(
        UPSERT_WORD_SQL,
        params![
            entry.word.as_str(),
            entry.reading.as_str(),
            entry.gloss_zh.as_str(),
            entry.jlpt_level.as_deref(),
            stage_to_str(entry.stage),
            i64::from(entry.streak),
            f64::from(entry.interval_days),
            entry.due_at_ms,
            alts_json.as_str(),
            now,
            now,
            i64::from(entry.mastery_stage),
            i64::from(entry.read_ok),
            i64::from(entry.write_ok),
            i64::from(entry.listen_ok),
            i64::from(entry.speak_ok),
        ],
    )
    .map_err(storage_err)?;
    Ok(())
}

fn write_pattern(conn: &Connection, entry: &PatternEntry) -> CoreResult<()> {
    let now = now_ms();
    conn.execute(
        UPSERT_PATTERN_SQL,
        params![
            entry.id.as_str(),
            entry.pattern.as_str(),
            entry.jlpt_level.as_str(),
            entry.gloss_zh.as_str(),
            entry.example_jp.as_str(),
            entry.example_zh.as_str(),
            entry.due_at_ms,
            i64::from(entry.streak),
            now,
            now
        ],
    )
    .map_err(storage_err)?;
    Ok(())
}

fn write_episode(conn: &Connection, episode: &MemoryEpisode) -> CoreResult<()> {
    let tags_json = encode_json(&episode.tags)?;
    conn.execute(
        if episode.id.starts_with(super::v1_import::EPISODE_ID_PREFIX) {
            UPSERT_IMPORTED_EPISODE_SQL
        } else {
            INSERT_EPISODE_SQL
        },
        params![
            episode.id.as_str(),
            episode.summary.as_str(),
            tags_json.as_str(),
            episode.created_at_ms
        ],
    )
    .map_err(storage_err)?;
    Ok(())
}

impl StudyStore for SqliteStudyStore {
    fn commit_v1_import(&self, plan: &super::v1_import::V1ImportPlan) -> CoreResult<usize> {
        let mut conn = self.lock();
        let tx = conn
            .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
            .map_err(storage_err)?;
        for word in &plan.words {
            write_word(&tx, word)?;
        }
        for pattern in &plan.patterns {
            write_pattern(&tx, pattern)?;
        }
        let existing = self::query_episode_page(&tx, DEFAULT_CHARACTER_ID, u32::MAX, 0)?
            .into_iter()
            .map(|card| card.episode)
            .collect::<Vec<_>>();
        let changed = plan.changed_episodes(&existing);
        for episode in &changed {
            write_episode(&tx, episode)?;
        }
        if !write_profile_if_current(
            &tx,
            &plan.profile,
            plan.original_profile.updated_at_ms,
            plan.profile != plan.original_profile,
        )? {
            return Err(CoreError::MemoryProfileConflict);
        }
        tx.commit().map_err(storage_err)?;
        Ok(changed.len())
    }

    fn list_words(&self, limit: u32, offset: u32) -> CoreResult<Vec<WordProgress>> {
        if limit == 0 {
            return Ok(Vec::new());
        }
        self.with_conn(|conn| {
            let mut statement = conn.prepare(LIST_WORDS_SQL).map_err(storage_err)?;
            let rows = statement
                .query_map(params![i64::from(limit), i64::from(offset)], row_to_word)
                .map_err(storage_err)?;
            rows.collect::<rusqlite::Result<Vec<_>>>()
                .map_err(storage_err)
        })
    }

    fn upsert_word(&self, entry: &WordProgress) -> CoreResult<()> {
        self.with_conn(|conn| write_word(conn, entry))
    }

    fn list_patterns(&self, limit: u32, offset: u32) -> CoreResult<Vec<PatternEntry>> {
        if limit == 0 {
            return Ok(Vec::new());
        }
        self.with_conn(|conn| {
            let mut statement = conn.prepare(LIST_PATTERNS_SQL).map_err(storage_err)?;
            let rows = statement
                .query_map(params![i64::from(limit), i64::from(offset)], row_to_pattern)
                .map_err(storage_err)?;
            rows.collect::<rusqlite::Result<Vec<_>>>()
                .map_err(storage_err)
        })
    }

    fn upsert_pattern(&self, entry: &PatternEntry) -> CoreResult<()> {
        self.with_conn(|conn| write_pattern(conn, entry))
    }

    fn get_memory_profile(&self) -> CoreResult<MemoryProfile> {
        self.with_conn(|conn| {
            let profile = conn
                .query_row(GET_MEMORY_PROFILE_SQL, [], row_to_memory_profile)
                .optional()
                .map_err(storage_err)?;
            Ok(profile.unwrap_or_else(empty_memory_profile))
        })
    }

    fn save_memory_profile(&self, profile: &MemoryProfile) -> CoreResult<()> {
        self.with_conn(|conn| write_memory_profile(conn, profile))
    }

    fn save_memory_profile_if_current(
        &self,
        profile: &MemoryProfile,
        expected_updated_at_ms: i64,
    ) -> CoreResult<bool> {
        let mut conn = self.lock();
        let tx = conn
            .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
            .map_err(storage_err)?;
        let matched = write_profile_if_current(&tx, profile, expected_updated_at_ms, true)?;
        tx.commit().map_err(storage_err)?;
        Ok(matched)
    }

    fn list_character_memory_cards(
        &self,
        character_id: &str,
        limit: u32,
        offset: u32,
    ) -> CoreResult<MemoryEpisodePage> {
        self.with_conn(|conn| {
            // Both queries see the same snapshot even across connections.
            let tx = conn.unchecked_transaction().map_err(storage_err)?;
            let total = count_episodes(&tx, character_id)?;
            let items = query_episode_page(&tx, character_id, limit, offset)?;
            tx.commit().map_err(storage_err)?;
            Ok(MemoryEpisodePage::new(items, total))
        })
    }

    fn append_memory_episode(&self, episode: &MemoryEpisode) -> CoreResult<()> {
        self.with_conn(|conn| write_episode(conn, episode))
    }

    fn upsert_memory_card(&self, card: &MemoryCard, create: bool) -> CoreResult<bool> {
        self.with_conn(|conn| {
            let episode = &card.episode;
            let tags = encode_json(&episode.tags)?;
            let changed = if create {
                conn.execute(
                    "INSERT INTO memory_episodes (id, character_id, summary, tags_json, pinned, created_at_ms)
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
                    params![episode.id, card.character_id, episode.summary, tags, card.pinned, episode.created_at_ms],
                )
            } else {
                conn.execute(
                    "UPDATE memory_episodes SET summary=?3, tags_json=?4, pinned=?5
                     WHERE id=?1 AND character_id=?2",
                    params![episode.id, card.character_id, episode.summary, tags, card.pinned],
                )
            };
            changed.map(|rows| rows != 0).map_err(storage_err)
        })
    }

    fn commit_character_memory_extraction(
        &self,
        character_id: &str,
        profile: Option<(&MemoryProfile, &MemoryProfile)>,
        episodes: &[MemoryEpisode],
    ) -> CoreResult<()> {
        let mut conn = self.lock();
        let tx = conn
            .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
            .map_err(storage_err)?;
        if let Some((original, next)) = profile {
            let current = tx
                .query_row(GET_MEMORY_PROFILE_SQL, [], row_to_memory_profile)
                .optional()
                .map_err(storage_err)?
                .unwrap_or_else(empty_memory_profile);
            if current == *original {
                write_memory_profile(&tx, next)?;
            }
        }
        if !episodes.is_empty() {
            // Extracted rows use the canonical ID. Legacy rows may use a different ID,
            // so compare their canonical summaries as well.
            let mut legacy = tx
                .prepare("SELECT summary FROM memory_episodes WHERE character_id=?1")
                .map_err(storage_err)?;
            let mut rows = legacy.query([character_id]).map_err(storage_err)?;
            let mut pending: HashSet<_> =
                episodes.iter().map(|episode| episode.id.as_str()).collect();
            while !pending.is_empty() {
                let Some(row) = rows.next().map_err(storage_err)? else {
                    break;
                };
                let summary: String = row.get(0).map_err(storage_err)?;
                pending.remove(extracted_episode_id(&summary).as_str());
            }
            let mut total = count_episodes(&tx, character_id)?;
            let mut recent = recent_episode_candidates(&tx, character_id, episodes)?;
            let mut insert = tx
                .prepare(INSERT_EXTRACTED_EPISODE_SQL)
                .map_err(storage_err)?;
            for episode in episodes.iter().filter(|episode| pending.remove(episode.id.as_str())) {
                if recent.iter().any(|row| recent_episode_duplicate(row, episode))
                    || total >= MAX_AUTO_EPISODES
                {
                    continue;
                }
                let inserted = insert
                    .execute(params![
                        character_episode_id(character_id, &episode.id),
                        episode.summary,
                        encode_json(&episode.tags)?,
                        episode.created_at_ms,
                        character_id
                    ])
                    .map_err(storage_err)?;
                if inserted != 0 {
                    total += 1;
                    recent.push(episode.clone());
                }
            }
        }
        tx.commit().map_err(storage_err)
    }

    fn delete_character_memory_card(
        &self,
        character_id: &str,
        id: &str,
    ) -> CoreResult<Option<String>> {
        self.with_conn(|conn| {
            conn.query_row(
                "DELETE FROM memory_episodes WHERE id=?1 AND character_id=?2 RETURNING summary",
                params![id, character_id],
                |row| row.get(0),
            )
            .optional()
            .map_err(storage_err)
        })
    }

    fn get_character_summary(&self, character_id: &str) -> CoreResult<Option<ChatSessionSummary>> {
        self.with_conn(|conn| {
            self.flush_summary_revocation(conn, character_id)?;
            conn.query_row(GET_CHAT_SESSION_SUMMARY_SQL, [character_id], |row| {
                Ok(ChatSessionSummary {
                    session_id: row.get(0)?,
                    summary_text: row.get(1)?,
                    covered_turn_seq: read_sequence(row, 2)?,
                    updated_at_ms: row.get(3)?,
                })
            })
            .optional()
            .map_err(storage_err)
        })
    }

    fn save_character_summary(
        &self,
        character_id: &str,
        summary: &ChatSessionSummary,
    ) -> CoreResult<bool> {
        let covered_turn_seq = i64::try_from(summary.covered_turn_seq).map_err(|_| {
            CoreError::Storage("chat session summary sequence is out of range".into())
        })?;
        self.with_conn(|conn| {
            self.flush_summary_revocation(conn, character_id)?;
            // A single statement checks the existing row and replaces it atomically.
            let changed = conn
                .execute(
                    UPSERT_CHAT_SESSION_SUMMARY_SQL,
                    params![
                        summary.session_id.as_str(),
                        summary.summary_text.as_str(),
                        covered_turn_seq,
                        summary.updated_at_ms,
                        character_id,
                    ],
                )
                .map_err(storage_err)?;
            Ok(changed != 0)
        })
    }

    fn invalidate_character_summary(
        &self,
        character_id: &str,
        row: &ChatSessionSummary,
    ) -> CoreResult<()> {
        self.with_conn(|conn| {
            let seq = i64::try_from(row.covered_turn_seq).map_err(|e| CoreError::Storage(e.to_string()))?;
            let version = params![row.session_id, seq, row.updated_at_ms, character_id];
            let condition = "DELETE FROM chat_session_summary WHERE character_id=?4 AND session_id=?1 AND covered_turn_seq=?2 AND updated_at_ms=?3";
            if conn.execute(condition, version).is_err() {
                // An undeletable row can still be made ineligible for restoration.
                if let Err(error) = conn.execute("UPDATE chat_session_summary SET summary_text='', covered_turn_seq=0 WHERE character_id=?4 AND session_id=?1 AND covered_turn_seq=?2 AND updated_at_ms=?3", version) {
                    // Even a read-only/locked DB can have a writable parent directory.
                    // No conversation text or private value is needed to deny restoration.
                    if let Some(marker) = self.summary_revocation_marker(character_id) {
                        fs::File::create(marker)?.sync_all()?;
                    }
                    return Err(storage_err(error));
                }
            }
            Ok(())
        })
    }

    fn clear_character_summary(&self, character_id: &str) -> CoreResult<()> {
        self.with_conn(|conn| {
            self.flush_summary_revocation(conn, character_id)?;
            conn.execute(
                "DELETE FROM chat_session_summary WHERE character_id=?1",
                [character_id],
            )
            .map_err(storage_err)?;
            Ok(())
        })
    }

    fn list_recent_chat_turns(
        &self,
        character_id: &str,
        limit: u32,
    ) -> CoreResult<Vec<RecentChatTurn>> {
        self.with_conn(|conn| {
            let mut stmt = conn
                .prepare(
                    "SELECT id, character_id, turn_seq, source, scene_title, user_text, reply_ja,
                        reply_zh, created_at_ms, receiver_origin, screen_context
                 FROM recent_chat_turns WHERE character_id=?1 ORDER BY turn_seq DESC LIMIT ?2",
                )
                .map_err(storage_err)?;
            let rows = stmt
                .query_map(
                    params![character_id, limit.min(RECENT_CHAT_CAPACITY)],
                    row_to_recent_turn,
                )
                .map_err(storage_err)?;
            rows.collect::<rusqlite::Result<Vec<_>>>()
                .map_err(storage_err)
        })
    }

    fn append_recent_chat_turn(&self, turn: &RecentChatTurn) -> CoreResult<u64> {
        let mut conn = self.lock();
        let tx = conn
            .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
            .map_err(storage_err)?;
        let latest: i64 = tx
            .query_row(
                "SELECT COALESCE(MAX(turn_seq), 0) FROM recent_chat_turns WHERE character_id=?1",
                [&turn.character_id],
                |row| row.get(0),
            )
            .map_err(storage_err)?;
        let requested =
            i64::try_from(turn.turn_seq).map_err(|err| CoreError::Storage(err.to_string()))?;
        let seq = requested.max(
            latest
                .checked_add(1)
                .ok_or_else(|| CoreError::Storage("对话序号已用尽".into()))?,
        );
        tx.execute(
            "INSERT INTO recent_chat_turns (id, character_id, turn_seq, source, scene_title, user_text,
                 reply_ja, reply_zh, created_at_ms, receiver_origin, screen_context)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11)",
            params![turn.id, turn.character_id, seq, turn.source.as_str(), turn.scene_title,
                turn.user_text, turn.reply_ja, turn.reply_zh, turn.created_at_ms,
                turn.receiver_origin, turn.screen_context],
        ).map_err(storage_err)?;
        tx.execute(
            "DELETE FROM recent_chat_turns WHERE character_id=?1 AND turn_seq < (
                SELECT turn_seq FROM recent_chat_turns WHERE character_id=?1
                ORDER BY turn_seq DESC LIMIT 1 OFFSET ?2
            )",
            params![turn.character_id, RECENT_CHAT_CAPACITY - 1],
        )
        .map_err(storage_err)?;
        tx.commit().map_err(storage_err)?;
        u64::try_from(seq).map_err(|err| CoreError::Storage(err.to_string()))
    }

    fn update_recent_chat_turn(
        &self,
        character_id: &str,
        turn_id: &str,
        user_text: &str,
        private: bool,
    ) -> CoreResult<bool> {
        self.mutate_recent_chat_turn(character_id, |tx| {
            tx.query_row(
                "UPDATE recent_chat_turns SET
                user_text=CASE WHEN ?4 THEN '' ELSE ?3 END,
                source=CASE WHEN ?4 THEN 'private' ELSE source END,
                reply_ja=CASE WHEN ?4 THEN '' ELSE reply_ja END,
                reply_zh=CASE WHEN ?4 THEN '' ELSE reply_zh END
             WHERE character_id=?1 AND id=?2 RETURNING turn_seq",
                params![character_id, turn_id, user_text, private],
                |row| row.get(0),
            )
        })
    }

    fn delete_recent_chat_turn(&self, character_id: &str, turn_id: &str) -> CoreResult<bool> {
        self.mutate_recent_chat_turn(character_id, |tx| {
            tx.query_row(
                "DELETE FROM recent_chat_turns WHERE character_id=?1 AND id=?2 RETURNING turn_seq",
                params![character_id, turn_id],
                |row| row.get(0),
            )
        })
    }

    fn clear_character_chat(&self, character_id: &str) -> CoreResult<()> {
        self.clear_character_rows(character_id, false)
    }

    fn delete_character_data(&self, character_id: &str) -> CoreResult<()> {
        self.clear_character_rows(character_id, true)
    }

    fn list_recent_logs(&self, limit: u32) -> CoreResult<Vec<LogEntry>> {
        if limit == 0 {
            return Ok(Vec::new());
        }
        self.with_conn(|conn| {
            let mut statement = conn.prepare(LIST_RECENT_LOGS_SQL).map_err(storage_err)?;
            let rows = statement
                .query_map(params![i64::from(limit)], row_to_log)
                .map_err(storage_err)?;
            rows.collect::<rusqlite::Result<Vec<_>>>()
                .map_err(storage_err)
        })
    }

    fn append_log(&self, entry: &LogEntry) -> CoreResult<()> {
        let cat = entry.category.to_ascii_lowercase();
        let is_asr = cat == "asr"
            || cat.starts_with("asr.")
            || cat.starts_with("asr_")
            || cat.starts_with("asr/");
        self.with_conn(|conn| {
            let sql = if is_asr {
                INSERT_CONV_ASR_LOG_SQL
            } else {
                INSERT_CONV_LOG_SQL
            };
            conn.execute(
                sql,
                params![
                    entry.id.as_str(),
                    entry.level.as_str(),
                    entry.category.as_str(),
                    entry.message.as_str(),
                    entry.created_at_ms
                ],
            )
            .map_err(storage_err)?;
            Ok(())
        })
    }
}

// ============================================================================
// Connection setup
// ============================================================================

fn configure(conn: &Connection) -> CoreResult<()> {
    conn.busy_timeout(std::time::Duration::from_millis(BUSY_TIMEOUT_MS))
        .map_err(storage_err)?;
    conn.execute_batch(
        "PRAGMA synchronous = NORMAL;
         PRAGMA foreign_keys = ON;
         PRAGMA temp_store = MEMORY;",
    )
    .map_err(storage_err)
}

fn enable_wal(conn: &Connection) -> CoreResult<()> {
    // Changing journal mode needs an exclusive lock; SQLite can return BUSY immediately
    // instead of invoking the busy handler when another opener is also changing modes.
    let deadline = std::time::Instant::now() + std::time::Duration::from_millis(BUSY_TIMEOUT_MS);
    loop {
        match conn.query_row("PRAGMA journal_mode = WAL", [], |row| {
            row.get::<_, String>(0)
        }) {
            Ok(mode) if mode.eq_ignore_ascii_case("wal") => return Ok(()),
            Ok(mode) => {
                return Err(CoreError::Storage(format!(
                    "could not enable WAL: SQLite returned journal mode {mode}"
                )));
            }
            Err(err)
                if err.sqlite_error_code() == Some(rusqlite::ErrorCode::DatabaseBusy)
                    && std::time::Instant::now() < deadline =>
            {
                std::thread::sleep(std::time::Duration::from_millis(10));
            }
            Err(err) => return Err(storage_err(err)),
        }
    }
}

// ============================================================================
// SQL
// ============================================================================

const UPSERT_WORD_SQL: &str = r#"
INSERT INTO word_progress
    (word, reading, gloss_zh, jlpt_level, stage, streak, interval_days, due_at_ms,
     alts_json, created_at_ms, updated_at_ms, mastery_stage, read_ok, write_ok, listen_ok, speak_ok)
VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16)
ON CONFLICT(word) DO UPDATE SET
    reading       = excluded.reading,
    gloss_zh      = excluded.gloss_zh,
    jlpt_level    = excluded.jlpt_level,
    stage         = excluded.stage,
    streak        = excluded.streak,
    interval_days = excluded.interval_days,
    due_at_ms     = excluded.due_at_ms,
    alts_json     = excluded.alts_json,
    updated_at_ms = excluded.updated_at_ms,
    mastery_stage = excluded.mastery_stage,
    read_ok       = excluded.read_ok,
    write_ok      = excluded.write_ok,
    listen_ok     = excluded.listen_ok,
    speak_ok      = excluded.speak_ok
"#;

const LIST_WORDS_SQL: &str = r#"
SELECT word, reading, gloss_zh, jlpt_level, stage, streak, interval_days, due_at_ms, alts_json,
       mastery_stage, read_ok, write_ok, listen_ok, speak_ok
FROM word_progress
ORDER BY due_at_ms ASC, word ASC
LIMIT ?1 OFFSET ?2
"#;

const GET_WORD_SQL: &str = r#"
SELECT word, reading, gloss_zh, jlpt_level, stage, streak, interval_days, due_at_ms, alts_json,
       mastery_stage, read_ok, write_ok, listen_ok, speak_ok
FROM word_progress
WHERE word = ?1
"#;

const DUE_WORDS_SQL: &str = r#"
SELECT word, reading, gloss_zh, jlpt_level, stage, streak, interval_days, due_at_ms, alts_json,
       mastery_stage, read_ok, write_ok, listen_ok, speak_ok
FROM word_progress
WHERE due_at_ms <= ?1
ORDER BY due_at_ms ASC, word ASC
LIMIT ?2
"#;

const UPSERT_PATTERN_SQL: &str = r#"
INSERT INTO pattern_progress
    (id, pattern, jlpt_level, gloss_zh, example_jp, example_zh, due_at_ms, streak,
     created_at_ms, updated_at_ms)
VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)
ON CONFLICT(id) DO UPDATE SET
    pattern       = excluded.pattern,
    jlpt_level    = excluded.jlpt_level,
    gloss_zh      = excluded.gloss_zh,
    example_jp    = excluded.example_jp,
    example_zh    = excluded.example_zh,
    due_at_ms     = excluded.due_at_ms,
    streak        = excluded.streak,
    updated_at_ms = excluded.updated_at_ms
"#;

const LIST_PATTERNS_SQL: &str = r#"
SELECT id, pattern, jlpt_level, gloss_zh, example_jp, example_zh, due_at_ms, streak
FROM pattern_progress
ORDER BY due_at_ms ASC, id ASC
LIMIT ?1 OFFSET ?2
"#;

const GET_PATTERN_SQL: &str = r#"
SELECT id, pattern, jlpt_level, gloss_zh, example_jp, example_zh, due_at_ms, streak
FROM pattern_progress
WHERE id = ?1
"#;

const DUE_PATTERNS_SQL: &str = r#"
SELECT id, pattern, jlpt_level, gloss_zh, example_jp, example_zh, due_at_ms, streak
FROM pattern_progress
WHERE due_at_ms <= ?1
ORDER BY due_at_ms ASC, id ASC
LIMIT ?2
"#;

const GET_MEMORY_PROFILE_SQL: &str = r#"
SELECT user_name, jlpt_target, interests_json, notes_json, updated_at_ms
FROM memory_profile
WHERE id = 1
"#;

const UPSERT_MEMORY_PROFILE_SQL: &str = r#"
INSERT INTO memory_profile (id, user_name, jlpt_target, interests_json, notes_json, updated_at_ms)
VALUES (1, ?1, ?2, ?3, ?4, ?5)
ON CONFLICT(id) DO UPDATE SET
    user_name      = excluded.user_name,
    jlpt_target    = excluded.jlpt_target,
    interests_json = excluded.interests_json,
    notes_json     = excluded.notes_json,
    updated_at_ms  = excluded.updated_at_ms
"#;

fn query_episode_page(
    conn: &Connection,
    character_id: &str,
    limit: u32,
    offset: u32,
) -> CoreResult<Vec<MemoryCard>> {
    let mut statement = conn
        .prepare(
            "SELECT id, summary, tags_json, created_at_ms, pinned
         FROM memory_episodes WHERE character_id=?1 ORDER BY created_at_ms DESC, id DESC
         LIMIT ?2 OFFSET ?3",
        )
        .map_err(storage_err)?;
    let rows = statement
        .query_map(params![character_id, limit, offset], |row| {
            Ok(MemoryCard {
                episode: row_to_memory_episode(row)?,
                character_id: character_id.to_owned(),
                pinned: row.get(4)?,
            })
        })
        .map_err(storage_err)?;
    rows.collect::<rusqlite::Result<Vec<_>>>().map_err(storage_err)
}

fn count_episodes(conn: &Connection, character_id: &str) -> CoreResult<u32> {
    conn.query_row(
        "SELECT COUNT(*) FROM memory_episodes WHERE character_id=?1",
        [character_id],
        |row| row.get(0),
    )
    .map_err(storage_err)
}

fn read_sequence(row: &Row<'_>, index: usize) -> rusqlite::Result<u64> {
    let seq: i64 = row.get(index)?;
    u64::try_from(seq).map_err(|_| rusqlite::Error::IntegralValueOutOfRange(index, seq))
}

fn row_to_recent_turn(row: &Row<'_>) -> rusqlite::Result<RecentChatTurn> {
    let source: String = row.get(3)?;
    let source = match source.as_str() {
        "chat" => RecentChatSource::Chat,
        "practice" => RecentChatSource::Practice,
        "screen_peek" => RecentChatSource::ScreenPeek,
        "private" => RecentChatSource::Private,
        _ => return Err(rusqlite::Error::InvalidQuery),
    };
    Ok(RecentChatTurn {
        id: row.get(0)?,
        character_id: row.get(1)?,
        turn_seq: read_sequence(row, 2)?,
        source,
        scene_title: row.get(4)?,
        user_text: row.get(5)?,
        reply_ja: row.get(6)?,
        reply_zh: row.get(7)?,
        created_at_ms: row.get(8)?,
        receiver_origin: row.get(9)?,
        screen_context: row.get(10)?,
    })
}

const EPISODE_DEDUP_WINDOW_MS: i64 = 14 * 24 * 60 * 60 * 1_000;

pub(crate) fn recent_episode_duplicate(left: &MemoryEpisode, right: &MemoryEpisode) -> bool {
    left.created_at_ms.abs_diff(right.created_at_ms) <= EPISODE_DEDUP_WINDOW_MS as u64
        && episodes_are_duplicates(left, right)
}

fn recent_episode_candidates(
    conn: &Connection,
    character_id: &str,
    episodes: &[MemoryEpisode],
) -> CoreResult<Vec<MemoryEpisode>> {
    let (start, end) = episodes.iter().map(|episode| episode.created_at_ms).fold(
        (i64::MAX, i64::MIN),
        |(start, end), time| (start.min(time), end.max(time)),
    );
    let mut statement = conn
        .prepare("SELECT id, summary, tags_json, created_at_ms FROM memory_episodes WHERE character_id=?3 AND created_at_ms BETWEEN ?1 AND ?2")
        .map_err(storage_err)?;
    let rows = statement
        .query_map(
            params![
                start.saturating_sub(EPISODE_DEDUP_WINDOW_MS),
                end.saturating_add(EPISODE_DEDUP_WINDOW_MS),
                character_id
            ],
            row_to_memory_episode,
        )
        .map_err(storage_err)?;
    rows.collect::<rusqlite::Result<Vec<_>>>().map_err(storage_err)
}

const INSERT_EPISODE_SQL: &str = r#"
INSERT INTO memory_episodes (id, summary, tags_json, created_at_ms)
VALUES (?1, ?2, ?3, ?4)
"#;

const INSERT_EXTRACTED_EPISODE_SQL: &str = r#"
INSERT INTO memory_episodes (id, summary, tags_json, created_at_ms, character_id)
VALUES (?1, ?2, ?3, ?4, ?5)
ON CONFLICT(id) DO NOTHING
"#;

// Imported episodes are snapshots; normal episode appends still reject duplicate IDs.
const UPSERT_IMPORTED_EPISODE_SQL: &str = r#"
INSERT INTO memory_episodes (id, summary, tags_json, created_at_ms)
VALUES (?1, ?2, ?3, ?4)
ON CONFLICT(id) DO UPDATE SET
    summary = excluded.summary,
    tags_json = excluded.tags_json,
    created_at_ms = excluded.created_at_ms
WHERE memory_episodes.character_id = 'default'
"#;

const GET_CHAT_SESSION_SUMMARY_SQL: &str = r#"
SELECT session_id, summary_text, covered_turn_seq, updated_at_ms
FROM chat_session_summary
WHERE character_id=?1
"#;

const UPSERT_CHAT_SESSION_SUMMARY_SQL: &str = r#"
INSERT INTO chat_session_summary (character_id, session_id, summary_text, covered_turn_seq, updated_at_ms)
VALUES (?5, ?1, ?2, ?3, ?4)
ON CONFLICT(character_id) DO UPDATE SET
    session_id       = excluded.session_id,
    summary_text     = excluded.summary_text,
    covered_turn_seq = excluded.covered_turn_seq,
    updated_at_ms    = excluded.updated_at_ms
WHERE excluded.session_id <> chat_session_summary.session_id
   OR excluded.covered_turn_seq > chat_session_summary.covered_turn_seq
"#;

const LIST_RECENT_LOGS_SQL: &str = r#"
SELECT id, level, category, message, created_at_ms FROM (
    SELECT id, level, category, message, created_at_ms FROM conv_logs
    UNION ALL
    SELECT id, level, category, message, created_at_ms FROM asr_logs
)
ORDER BY created_at_ms DESC, id DESC
LIMIT ?1
"#;

const INSERT_CONV_LOG_SQL: &str = r#"
INSERT INTO conv_logs (id, level, category, message, created_at_ms)
VALUES (?1, ?2, ?3, ?4, ?5)
"#;

const INSERT_CONV_ASR_LOG_SQL: &str = r#"
INSERT INTO asr_logs (id, level, category, message, created_at_ms)
VALUES (?1, ?2, ?3, ?4, ?5)
"#;

const INSERT_ASR_LOG_SQL: &str = r#"
INSERT INTO asr_logs
    (id, conv_log_id, level, category, message, duration_ms, backend, created_at_ms)
VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)
"#;

const UPSERT_DAILY_BATCH_SQL: &str = r#"
INSERT INTO daily_batches
    (date_key, kind, total_target, completed_count, items_json, created_at_ms, updated_at_ms)
VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)
ON CONFLICT(date_key, kind) DO UPDATE SET
    total_target    = excluded.total_target,
    completed_count = excluded.completed_count,
    items_json      = excluded.items_json,
    updated_at_ms   = excluded.updated_at_ms
"#;

const GET_DAILY_BATCH_SQL: &str = r#"
SELECT date_key, kind, total_target, completed_count, items_json
FROM daily_batches
WHERE date_key = ?1 AND kind = ?2
"#;

const UPSERT_ENRICH_CACHE_SQL: &str = r#"
INSERT INTO enrich_cache
    (cache_key, payload_json, created_at_ms, updated_at_ms, expires_at_ms)
VALUES (?1, ?2, ?3, ?4, ?5)
ON CONFLICT(cache_key) DO UPDATE SET
    payload_json  = excluded.payload_json,
    updated_at_ms = excluded.updated_at_ms,
    expires_at_ms = excluded.expires_at_ms
"#;

// ============================================================================
// Row mapping & small helpers
// ============================================================================

fn row_to_word(row: &Row<'_>) -> rusqlite::Result<WordProgress> {
    let stage_raw: String = row.get(4)?;
    let stage = stage_from_str(&stage_raw)
        .map_err(|err| conversion_failure(4, "word_progress.stage", err.to_string()))?;
    let streak_raw: i64 = row.get(5)?;
    let streak = u32::try_from(streak_raw).map_err(|_| {
        conversion_failure(
            5,
            "word_progress.streak",
            format!("negative streak {streak_raw}"),
        )
    })?;
    let mastery_stage = u32::try_from(row.get::<_, i64>(9)?).unwrap_or(0);
    let read_ok = u32::try_from(row.get::<_, i64>(10)?).unwrap_or(0);
    let write_ok = u32::try_from(row.get::<_, i64>(11)?).unwrap_or(0);
    let listen_ok = u32::try_from(row.get::<_, i64>(12)?).unwrap_or(0);
    let speak_ok = u32::try_from(row.get::<_, i64>(13)?).unwrap_or(0);
    Ok(WordProgress {
        word: row.get(0)?,
        reading: row.get(1)?,
        gloss_zh: row.get(2)?,
        jlpt_level: row.get(3)?,
        stage,
        streak,
        interval_days: row.get::<_, f64>(6)? as f32,
        due_at_ms: row.get(7)?,
        alts: json_column(row, 8)?,
        mastery_stage,
        read_ok,
        write_ok,
        listen_ok,
        speak_ok,
        active_skill: VocabSkill::Read,
        pos_hint: None,
        is_consolidation: false,
    })
}

fn row_to_pattern(row: &Row<'_>) -> rusqlite::Result<PatternEntry> {
    let streak_raw: i64 = row.get(7)?;
    let streak = u32::try_from(streak_raw).map_err(|_| {
        conversion_failure(
            7,
            "pattern_progress.streak",
            format!("negative streak {streak_raw}"),
        )
    })?;
    let pattern: String = row.get(1)?;
    let pattern_speech_text = crate::jp::speech_text::pattern_speech_text(&pattern);
    Ok(PatternEntry {
        id: row.get(0)?,
        pattern,
        pattern_speech_text,
        jlpt_level: row.get(2)?,
        gloss_zh: row.get(3)?,
        example_jp: row.get(4)?,
        example_zh: row.get(5)?,
        example_ruby: Vec::new(),
        due_at_ms: row.get(6)?,
        streak,
    })
}

fn row_to_memory_profile(row: &Row<'_>) -> rusqlite::Result<MemoryProfile> {
    Ok(MemoryProfile {
        user_name: row.get(0)?,
        jlpt_target: row.get(1)?,
        interests: json_column(row, 2)?,
        notes: json_column(row, 3)?,
        updated_at_ms: row.get(4)?,
    })
}

fn row_to_memory_episode(row: &Row<'_>) -> rusqlite::Result<MemoryEpisode> {
    Ok(MemoryEpisode {
        id: row.get(0)?,
        summary: row.get(1)?,
        tags: json_column(row, 2)?,
        created_at_ms: row.get(3)?,
    })
}

fn row_to_log(row: &Row<'_>) -> rusqlite::Result<LogEntry> {
    Ok(LogEntry {
        id: row.get(0)?,
        level: row.get(1)?,
        category: row.get(2)?,
        message: row.get(3)?,
        created_at_ms: row.get(4)?,
    })
}

fn row_to_daily_batch(row: &Row<'_>) -> rusqlite::Result<DailyBatchRecord> {
    let kind_raw: String = row.get(1)?;
    let kind = BatchKind::parse(&kind_raw)
        .map_err(|err| conversion_failure(1, "daily_batches.kind", err.to_string()))?;
    let total_target_raw: i64 = row.get(2)?;
    let completed_raw: i64 = row.get(3)?;
    let total_target = u32::try_from(total_target_raw).map_err(|_| {
        conversion_failure(
            2,
            "daily_batches.total_target",
            total_target_raw.to_string(),
        )
    })?;
    let completed_count = u32::try_from(completed_raw).map_err(|_| {
        conversion_failure(
            3,
            "daily_batches.completed_count",
            completed_raw.to_string(),
        )
    })?;
    Ok(DailyBatchRecord {
        date_key: row.get(0)?,
        kind,
        total_target,
        completed_count,
        items_json: row.get(4)?,
    })
}

fn json_column<T: DeserializeOwned>(row: &Row<'_>, index: usize) -> rusqlite::Result<T> {
    let raw: String = row.get(index)?;
    serde_json::from_str(&raw)
        .map_err(|err| rusqlite::Error::FromSqlConversionFailure(index, Type::Text, Box::new(err)))
}

fn conversion_failure(index: usize, column: &str, detail: String) -> rusqlite::Error {
    let error = std::io::Error::new(
        std::io::ErrorKind::InvalidData,
        format!("invalid {column}: {detail}"),
    );
    rusqlite::Error::FromSqlConversionFailure(index, Type::Text, Box::new(error))
}

fn stage_to_str(stage: WordStage) -> &'static str {
    match stage {
        WordStage::New => "new",
        WordStage::Learning => "learning",
        WordStage::Review => "review",
        WordStage::Mastered => "mastered",
    }
}

fn stage_from_str(raw: &str) -> CoreResult<WordStage> {
    match raw {
        "new" => Ok(WordStage::New),
        "learning" => Ok(WordStage::Learning),
        "review" => Ok(WordStage::Review),
        "mastered" => Ok(WordStage::Mastered),
        other => Err(CoreError::Storage(format!(
            "unknown word stage {other:?} (expected new/learning/review/mastered)"
        ))),
    }
}

fn write_profile_if_current(
    conn: &Connection,
    profile: &MemoryProfile,
    expected: i64,
    changed: bool,
) -> CoreResult<bool> {
    let version: Option<i64> = conn
        .query_row(
            "SELECT updated_at_ms FROM memory_profile WHERE id=1",
            [],
            |row| row.get(0),
        )
        .optional()
        .map_err(storage_err)?;
    if version.unwrap_or(0) != expected {
        return Ok(false);
    }
    if changed {
        let mut next = profile.clone();
        next.updated_at_ms = now_ms().max(expected.saturating_add(1));
        write_memory_profile(conn, &next)?;
    }
    Ok(true)
}

fn write_memory_profile(conn: &Connection, profile: &MemoryProfile) -> CoreResult<()> {
    conn.execute(
        UPSERT_MEMORY_PROFILE_SQL,
        params![
            profile.user_name.as_deref(),
            profile.jlpt_target.as_deref(),
            encode_json(&profile.interests)?,
            encode_json(&profile.notes)?,
            profile.updated_at_ms
        ],
    )
    .map_err(storage_err)?;
    Ok(())
}

fn empty_memory_profile() -> MemoryProfile {
    MemoryProfile {
        user_name: None,
        jlpt_target: None,
        interests: Vec::new(),
        notes: Vec::new(),
        updated_at_ms: 0,
    }
}

fn encode_json<T: Serialize>(value: &T) -> CoreResult<String> {
    serde_json::to_string(value).map_err(CoreError::from)
}

fn storage_err(err: rusqlite::Error) -> CoreError {
    CoreError::Storage(err.to_string())
}

fn now_ms() -> i64 {
    use std::time::{SystemTime, UNIX_EPOCH};
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}
