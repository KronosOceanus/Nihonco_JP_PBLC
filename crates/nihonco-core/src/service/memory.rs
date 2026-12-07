use std::sync::atomic::Ordering;

use super::{
    now_ms, CoreService, ManualMemoryBatch, MemoryExtractionKind, MemoryExtractionSnapshot,
    MemoryExtractionStart, MemoryExtractionUpdate, MemoryWorkStatus, SessionSummaryKind,
    SessionSummarySnapshot, SessionSummaryUpdate,
};
use crate::dto::{
    ChatSessionSummary, LogEntry, MemoryCard, MemoryCardInput, MemoryEpisode, MemoryEpisodePage,
    MemoryProfile, RecentChatTurn, RECENT_CHAT_CAPACITY,
};
use crate::error::{CoreError, CoreResult};
use crate::llm::{memory_extract, session_summary::ChatHistory};
use unicode_normalization::UnicodeNormalization;

impl CoreService {
    /// Remove all persistent conversation and memory rows owned by a deleted character.
    pub fn delete_character_data(&self, character_id: &str) -> CoreResult<()> {
        self.store.clear_character_chat(character_id)?;
        let cards = self
            .store
            .list_character_memory_cards(character_id, u32::MAX, 0)?
            .items;
        for card in cards {
            self.store
                .delete_character_memory_card(character_id, &card.episode.id)?;
        }
        Ok(())
    }

    /// Select the conversation namespace. The user profile stays global.
    pub fn set_character(&self, character_id: &str) -> CoreResult<()> {
        if character_id.is_empty()
            || character_id.len() > 64
            || !character_id
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'-'))
        {
            return Err(CoreError::InvalidInput("无效的角色 ID".into()));
        }
        let mut edits = self
            .memory_write
            .lock()
            .map_err(|err| CoreError::Storage(err.to_string()))?;
        let config = self
            .config
            .read()
            .map_err(|err| CoreError::Config(err.to_string()))?;
        let mut history = self.history.write().unwrap_or_else(|err| err.into_inner());
        if history.character_id != character_id {
            let next = ChatHistory::load(
                self.store.as_ref(),
                character_id,
                config.auto_extract_memory,
                config.llm.receiver_origin(),
                now_ms(),
            )?;
            history.replace(next);
            edits.clear_episode_edits();
        }
        Ok(())
    }

    pub fn get_chat_session_summary(&self) -> CoreResult<Option<ChatSessionSummary>> {
        let history = self.history.read().unwrap_or_else(|err| err.into_inner());
        self.store.get_character_summary(&history.character_id)
    }

    pub fn list_recent_chat_turns(&self, limit: Option<u32>) -> CoreResult<Vec<RecentChatTurn>> {
        let history = self.history.read().unwrap_or_else(|err| err.into_inner());
        self.store
            .list_recent_chat_turns(&history.character_id, limit.unwrap_or(RECENT_CHAT_CAPACITY))
    }

    pub fn update_recent_chat_turn_user_text(
        &self,
        turn_id: &str,
        new_user_text: &str,
    ) -> CoreResult<bool> {
        let text = new_user_text.trim();
        if text.is_empty() {
            return Err(CoreError::InvalidInput("请输入修正后的对话内容".into()));
        }
        self.revise_recent_chat_turn(turn_id, Some(text))
    }

    pub fn delete_recent_chat_turn(&self, turn_id: &str) -> CoreResult<bool> {
        self.revise_recent_chat_turn(turn_id, None)
    }

    fn revise_recent_chat_turn(&self, turn_id: &str, text: Option<&str>) -> CoreResult<bool> {
        let _memory = self
            .memory_write
            .lock()
            .map_err(|err| CoreError::Storage(err.to_string()))?;
        let mut history = self.history.write().unwrap_or_else(|err| err.into_inner());
        let mut recent = self
            .store
            .list_recent_chat_turns(&history.character_id, RECENT_CHAT_CAPACITY)?;
        let Some(index) = recent.iter().position(|turn| turn.id == turn_id) else {
            return Ok(false);
        };
        let row = recent.remove(index);
        if let Some(text) = text {
            history.observe_privacy(&[text], self.store.as_ref())?;
        }
        let private = text.is_some_and(|text| history.private_turn(text));
        let changed = history.revise_turn(self.store.as_ref(), row, text, private)?;
        if changed {
            history.generation = history.generation.wrapping_add(1);
            if text.is_none() {
                history.backfill(recent);
            }
        }
        Ok(changed)
    }

    /// Capture work for a prefix compression.
    pub fn snapshot_session_summary(
        &self,
        _kind: SessionSummaryKind,
    ) -> Option<SessionSummarySnapshot> {
        let config = self.config.read().unwrap_or_else(|err| err.into_inner());
        self.history
            .read()
            .unwrap_or_else(|err| err.into_inner())
            .snapshot(&config.llm)
    }

    /// Commit a generated summary if the conversation and its cursor still match the snapshot.
    pub fn apply_session_summary(&self, update: SessionSummaryUpdate) -> CoreResult<bool> {
        self.history
            .write()
            .unwrap_or_else(|err| err.into_inner())
            .apply(update, self.store.as_ref(), now_ms())
    }

    pub(crate) fn memory_revision(&self) -> u64 {
        self.memory_revision.load(Ordering::Acquire)
    }

    // Called after a successful write under memory_write. Chat admission only needs an atomic read.
    pub(super) fn next_memory_revision(&self) -> u64 {
        self.memory_revision.fetch_add(1, Ordering::AcqRel) + 1
    }

    /// Scheduling state and diagnostics. This query does not take a database lock.
    pub fn memory_work_status(&self) -> CoreResult<MemoryWorkStatus> {
        let history = self.history.read().unwrap_or_else(|err| err.into_inner());
        Ok(MemoryWorkStatus {
            summary_privacy_revision: history.privacy_revision,
            generation: history.generation,
            prefix_summary_due: history.summary_due(),
            auto_extract_epoch: history.recent_memory_users.auto_epoch,
            auto_extract_pending: history.recent_memory_users.auto_pending(),
            extraction_in_flight: self.memory_extraction.load(Ordering::Acquire),
            dropped_memory_turns: history.recent_memory_users.dropped,
        })
    }

    /// Capture the exact manual window before waiting for another extraction to finish.
    pub fn capture_manual_memory_batch(&self) -> ManualMemoryBatch {
        let history = self.history.read().unwrap_or_else(|err| err.into_inner());
        history.recent_memory_users.manual_batch(history.generation)
    }

    /// Reserve only the unconsumed part of this click's original window.
    pub fn snapshot_manual_memory_batch(
        &self,
        batch: &ManualMemoryBatch,
    ) -> CoreResult<MemoryExtractionStart> {
        self.reserve_memory_extraction(MemoryExtractionKind::Manual, Some(batch))
    }

    /// Reserve a batch for one caller; manual and automatic extraction share this reservation.
    /// No locks are retained after the snapshot is returned.
    pub fn snapshot_memory_extraction(
        &self,
        kind: MemoryExtractionKind,
    ) -> CoreResult<MemoryExtractionStart> {
        self.reserve_memory_extraction(kind, None)
    }

    fn reserve_memory_extraction(
        &self,
        kind: MemoryExtractionKind,
        batch: Option<&ManualMemoryBatch>,
    ) -> CoreResult<MemoryExtractionStart> {
        use MemoryExtractionStart::{Busy, Empty, Ready};
        let _memory = self
            .memory_write
            .lock()
            .map_err(|err| CoreError::Storage(err.to_string()))?;
        let config = self
            .config
            .read()
            .map_err(|err| CoreError::Config(err.to_string()))?;
        let history = self.history.read().unwrap_or_else(|err| err.into_inner());
        if batch.is_some_and(|batch| batch.generation != history.generation) {
            return Err(CoreError::InvalidInput(
                "近期对话已清空，请重新提取。".into(),
            ));
        }
        let auto_epoch = if kind == MemoryExtractionKind::Auto {
            let Some(epoch) = history.recent_memory_users.auto_permission() else {
                return Ok(Empty);
            };
            Some(epoch)
        } else {
            None
        };
        let Some(lease) = memory_extract::ExtractionLease::acquire(&self.memory_extraction) else {
            return Ok(Busy);
        };
        let turns = history.recent_memory_users.snapshot(kind, batch);
        if turns.is_empty() {
            return Ok(Empty);
        }
        let generation = history.generation;
        let permit = history
            .recent_memory_users
            .send_permit(auto_epoch.is_some());
        drop(history);
        let llm = config.llm.clone();
        drop(config);
        Ok(Ready(MemoryExtractionSnapshot {
            permit,
            lease,
            generation,
            auto_epoch,
            profile: self.store.get_memory_profile()?,
            config: Box::new(llm),
            turns,
        }))
    }

    /// Commit only while the snapshot's permissions and conversation still match. If the
    /// profile changed, skip its stale patches while still accepting unrelated episodes.
    pub fn apply_memory_extraction(&self, mut update: MemoryExtractionUpdate) -> CoreResult<bool> {
        let memory = self
            .memory_write
            .lock()
            .map_err(|err| CoreError::Storage(err.to_string()))?;
        let mut history = self.history.write().unwrap_or_else(|err| err.into_inner());
        if !update.lease.belongs_to(&self.memory_extraction)
            || update.generation != history.generation
            || (update.auto_epoch.is_some()
                && update.auto_epoch != history.recent_memory_users.auto_permission())
        {
            return Ok(false);
        }
        history.filter_private_patches(&mut update.patches);
        memory_extract::apply_for_character(
            self.store.as_ref(),
            &history.character_id,
            &update.profile,
            &memory,
            update.patches,
            now_ms(),
        )?;
        history.recent_memory_users.consume(&update.turn_ids);
        Ok(true)
    }

    /// Blocking facade for manual callers that do not use a host-wide database lock.
    pub fn extract_memory_from_recent(&self) -> CoreResult<()> {
        if let MemoryExtractionStart::Ready(snapshot) =
            self.snapshot_memory_extraction(MemoryExtractionKind::Manual)?
        {
            self.apply_memory_extraction(snapshot.generate()?)?;
        }
        Ok(())
    }

    pub fn get_memory_profile(&self) -> CoreResult<MemoryProfile> {
        self.store.get_memory_profile()
    }

    pub fn save_memory_profile(&self, profile: &MemoryProfile) -> CoreResult<()> {
        let mut memory = self
            .memory_write
            .lock()
            .map_err(|err| CoreError::Storage(err.to_string()))?;
        let before = self.store.get_memory_profile()?;
        if !self
            .store
            .save_memory_profile_if_current(profile, before.updated_at_ms)?
        {
            return Err(CoreError::MemoryProfileConflict);
        }
        memory.profile_edited(&before, profile, self.next_memory_revision());
        Ok(())
    }

    pub fn save_memory_profile_if_current(
        &self,
        profile: &MemoryProfile,
        expected_updated_at_ms: i64,
    ) -> CoreResult<()> {
        let mut memory = self
            .memory_write
            .lock()
            .map_err(|err| CoreError::Storage(err.to_string()))?;
        let before = self.store.get_memory_profile()?;
        if before.updated_at_ms != expected_updated_at_ms
            || !self
                .store
                .save_memory_profile_if_current(profile, expected_updated_at_ms)?
        {
            return Err(CoreError::MemoryProfileConflict);
        }
        memory.profile_edited(&before, profile, self.next_memory_revision());
        Ok(())
    }

    /// Protect a deletion against candidates derived from turns admitted before it.
    pub fn delete_memory_episode(&self, id: &str) -> CoreResult<bool> {
        let mut memory = self
            .memory_write
            .lock()
            .map_err(|err| CoreError::Storage(err.to_string()))?;
        let history = self.history.read().unwrap_or_else(|err| err.into_inner());
        let Some(summary) = self
            .store
            .delete_character_memory_card(&history.character_id, id)?
        else {
            return Ok(false);
        };
        memory.episode_deleted(&summary, self.next_memory_revision());
        Ok(true)
    }

    pub fn upsert_memory_episode(&self, input: MemoryCardInput) -> CoreResult<String> {
        let mut edits = self
            .memory_write
            .lock()
            .map_err(|err| CoreError::Storage(err.to_string()))?;
        let history = self.history.read().unwrap_or_else(|err| err.into_inner());
        let now = now_ms();
        let create = input.id.is_none();
        let id = input.id.unwrap_or_else(|| {
            let seq = super::TURN_SEQUENCE.fetch_add(1, Ordering::Relaxed);
            format!("manual-{}-{now}-{seq:020}", std::process::id())
        });
        let old = if create {
            None
        } else {
            let card = self
                .store
                .list_character_memory_cards(&history.character_id, u32::MAX, 0)?
                .items
                .into_iter()
                .find(|row| row.episode.id == id)
                .ok_or_else(|| CoreError::NotFound("记忆卡片已不存在".into()))?;
            Some(card.episode)
        };
        // Toggling a migrated card must also work with its original text and tags.
        let summary = if old.as_ref().is_some_and(|old| old.summary == input.summary) {
            input.summary
        } else {
            let summary = input.summary.trim();
            if summary.is_empty() || summary.chars().count() > 320 {
                return Err(CoreError::InvalidInput("卡片内容须为 1–320 字".into()));
            }
            summary.into()
        };
        let tags = if old.as_ref().is_some_and(|old| old.tags == input.tags) {
            input.tags
        } else {
            clean_card_tags(input.tags)?
        };
        let card = MemoryCard {
            episode: MemoryEpisode {
                id: id.clone(),
                summary,
                tags,
                created_at_ms: now,
            },
            character_id: history.character_id.clone(),
            pinned: input.pinned,
        };
        if !self.store.upsert_memory_card(&card, create)? {
            return Err(CoreError::NotFound("记忆卡片已不存在".into()));
        }
        if let Some(old) = old {
            if old.summary != card.episode.summary {
                edits.episode_deleted(&old.summary, self.next_memory_revision());
            }
        }
        Ok(id)
    }

    pub fn list_memory_episodes(&self, limit: u32) -> CoreResult<Vec<MemoryEpisode>> {
        Ok(self
            .list_memory_episodes_page(limit, 0)?
            .items
            .into_iter()
            .map(|card| card.episode)
            .collect())
    }

    pub fn list_memory_episodes_page(
        &self,
        limit: u32,
        offset: u32,
    ) -> CoreResult<MemoryEpisodePage> {
        let history = self.history.read().unwrap_or_else(|err| err.into_inner());
        self.store
            .list_character_memory_cards(&history.character_id, limit, offset)
    }

    pub fn list_recent_logs(&self, limit: u32) -> CoreResult<Vec<LogEntry>> {
        self.store.list_recent_logs(limit)
    }
}

fn clean_card_tags(input: Vec<String>) -> CoreResult<Vec<String>> {
    let mut tags = Vec::new();
    let mut seen = std::collections::HashSet::new();
    for tag in input
        .iter()
        .map(|tag| tag.trim())
        .filter(|tag| !tag.is_empty())
    {
        if tag.chars().count() > 32 {
            return Err(CoreError::InvalidInput("每个触发词须为 1–32 字".into()));
        }
        if seen.insert(tag.nfkc().flat_map(char::to_lowercase).collect::<String>()) {
            tags.push(tag.to_owned());
        }
    }
    if tags.len() > 24 {
        return Err(CoreError::InvalidInput("每张卡片最多 24 个触发词".into()));
    }
    Ok(tags)
}
