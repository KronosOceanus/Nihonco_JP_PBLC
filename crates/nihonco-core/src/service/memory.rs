use std::sync::atomic::Ordering;

use super::{
    CoreService, ManualMemoryBatch, MemoryExtractionKind, MemoryExtractionSnapshot,
    MemoryExtractionStart, MemoryExtractionUpdate, MemoryWorkStatus, SessionSummaryKind,
    SessionSummarySnapshot, SessionSummaryUpdate, now_ms,
};
use crate::dto::{LogEntry, MemoryEpisode, MemoryEpisodePage, MemoryProfile};
use crate::error::{CoreError, CoreResult};
use crate::llm::memory_extract;

impl CoreService {
    /// Capture work for a prefix compression or a restart-only save.
    pub fn snapshot_session_summary(
        &self,
        kind: SessionSummaryKind,
    ) -> Option<SessionSummarySnapshot> {
        let config = self.config.read().unwrap_or_else(|err| err.into_inner());
        self.history
            .read()
            .unwrap_or_else(|err| err.into_inner())
            .snapshot(kind, &config.llm)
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
            prefix_summary_due: history.summary_due(SessionSummaryKind::Prefix),
            restart_summary_due: history.summary_due(SessionSummaryKind::Restart),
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
    pub fn snapshot_manual_memory_batch(&self, batch: &ManualMemoryBatch) -> CoreResult<MemoryExtractionStart> {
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
            return Err(CoreError::InvalidInput("近期对话已清空，请重新提取。".into()));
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
        let permit = history.recent_memory_users.send_permit(auto_epoch.is_some());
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
        memory_extract::apply(
            self.store.as_ref(),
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
        if !self.store.save_memory_profile_if_current(profile, before.updated_at_ms)? {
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
            || !self.store.save_memory_profile_if_current(profile, expected_updated_at_ms)?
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
        let Some(summary) = self.store.delete_memory_episode(id)? else {
            return Ok(false);
        };
        memory.episode_deleted(&summary, self.next_memory_revision());
        Ok(true)
    }

    pub fn list_memory_episodes(&self, limit: u32) -> CoreResult<Vec<MemoryEpisode>> {
        self.store.list_memory_episodes(limit)
    }

    pub fn list_memory_episodes_page(&self, limit: u32, offset: u32) -> CoreResult<MemoryEpisodePage> {
        self.store.list_memory_episodes_page(limit, offset)
    }

    pub fn list_recent_logs(&self, limit: u32) -> CoreResult<Vec<LogEntry>> {
        self.store.list_recent_logs(limit)
    }
}
