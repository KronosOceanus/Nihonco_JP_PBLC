//! Mock engines used for desktop fallback and the in-memory store used by `with_mocks`.

use std::sync::RwLock;

use super::now_ms;
use crate::dto::{
    AsrBackendInfo, AsrBackendKind, AsrOptions, AsrResult, AsrSegment, ChatSessionSummary, LogEntry,
    MAX_AUTO_EPISODES, MemoryEpisode, MemoryEpisodePage, MemoryProfile, PatternEntry, RubySpan,
    SpeakerInfo, SpeakerStyle, Token, TtsRequest, WordProgress,
};
use crate::error::{CoreError, CoreResult};
use crate::llm::memory_extract;
use crate::traits::{AsrEngine, StudyStore, Tokenizer, TtsEngine};

/// Generates a minimal valid PCM16 mono 24kHz WAV (400ms soft sine wave)
/// so Track C can verify WebAudio playback & real-time mouth envelope before Track B lands.
pub struct MockTtsEngine;

impl MockTtsEngine {
    fn synthesize_sine_wav(duration_ms: u32, sample_rate: u32) -> Vec<u8> {
        let num_samples = (sample_rate as u64 * duration_ms as u64 / 1000) as usize;
        let data_bytes = (num_samples * 2) as u32;
        let riff_size = 36 + data_bytes;

        let mut buf = Vec::with_capacity(44 + data_bytes as usize);
        buf.extend_from_slice(b"RIFF");
        buf.extend_from_slice(&riff_size.to_le_bytes());
        buf.extend_from_slice(b"WAVE");
        buf.extend_from_slice(b"fmt ");
        buf.extend_from_slice(&16u32.to_le_bytes()); // PCM chunk size
        buf.extend_from_slice(&1u16.to_le_bytes()); // PCM format
        buf.extend_from_slice(&1u16.to_le_bytes()); // Mono
        buf.extend_from_slice(&sample_rate.to_le_bytes());
        buf.extend_from_slice(&(sample_rate * 2).to_le_bytes()); // byte rate
        buf.extend_from_slice(&2u16.to_le_bytes()); // block align
        buf.extend_from_slice(&16u16.to_le_bytes()); // bits per sample
        buf.extend_from_slice(b"data");
        buf.extend_from_slice(&data_bytes.to_le_bytes());

        let freq = 440.0_f32;
        for i in 0..num_samples {
            let t = i as f32 / sample_rate as f32;
            // Smooth amplitude envelope so avatar lip-sync has visible motion
            let env = (std::f32::consts::PI * (i as f32 / num_samples.max(1) as f32)).sin();
            let sample = (2.0 * std::f32::consts::PI * freq * t).sin() * 0.25 * env;
            let pcm = (sample * i16::MAX as f32) as i16;
            buf.extend_from_slice(&pcm.to_le_bytes());
        }
        buf
    }
}

impl TtsEngine for MockTtsEngine {
    fn engine_id(&self) -> &str {
        "mock-tts"
    }

    fn list_speakers(&self) -> CoreResult<Vec<SpeakerInfo>> {
        Ok(vec![SpeakerInfo {
            name: "小夜/SAYO (Mock)".to_string(),
            uuid: "mock-sayo-uuid".to_string(),
            styles: vec![SpeakerStyle {
                id: 46,
                name: "ノーマル".to_string(),
            }],
        }])
    }

    fn synthesize(&self, req: &TtsRequest) -> CoreResult<Vec<u8>> {
        if req.text.trim().is_empty() {
            return Err(CoreError::InvalidInput("TTS text cannot be empty".into()));
        }
        Ok(Self::synthesize_sine_wav(400, 24_000))
    }

    fn unload_idle(&self) -> CoreResult<()> {
        Ok(())
    }
}

pub struct MockAsrEngine;

impl AsrEngine for MockAsrEngine {
    fn active_backend(&self) -> AsrBackendInfo {
        AsrBackendInfo {
            kind: AsrBackendKind::Mock,
            device_name: "Mock ASR (M0/M1 stub)".to_string(),
            is_discrete_gpu: false,
            fallback_reason: None,
        }
    }

    fn transcribe(&self, pcm_16k: &[f32], _opts: &AsrOptions) -> CoreResult<AsrResult> {
        if pcm_16k.is_empty() {
            return Err(CoreError::InvalidInput(
                "ASR PCM buffer cannot be empty".into(),
            ));
        }
        let duration_ms = ((pcm_16k.len() as f64 / 16.0).round() as u32).max(1);
        Ok(AsrResult {
            text: "こんにちは、今日も日本語を勉強しましょう。".to_string(),
            segments: vec![AsrSegment {
                start_ms: 0,
                end_ms: duration_ms,
                text: "こんにちは、今日も日本語を勉強しましょう。".to_string(),
                intonation: None,
            }],
            backend: self.active_backend(),
            elapsed_ms: 5,
        })
    }
}

pub struct MockTokenizer;

impl Tokenizer for MockTokenizer {
    fn tokenize(&self, text: &str) -> CoreResult<Vec<Token>> {
        if text.is_empty() {
            return Ok(Vec::new());
        }
        Ok(vec![Token {
            surface: text.to_string(),
            base_form: text.to_string(),
            reading_kana: text.to_string(),
            pos: "未知語".to_string(),
        }])
    }

    fn furigana(&self, text: &str) -> CoreResult<Vec<RubySpan>> {
        if text.is_empty() {
            return Ok(Vec::new());
        }
        Ok(vec![RubySpan {
            text: text.to_string(),
            reading: None,
        }])
    }
}

/// Thread-safe in-memory `StudyStore` used for M0 bootstrap and unit tests.
/// Track A replaces this with SQLite WAL storage in `storage/`.
pub struct InMemoryStudyStore {
    words: RwLock<Vec<WordProgress>>,
    patterns: RwLock<Vec<PatternEntry>>,
    profile: RwLock<MemoryProfile>,
    episodes: RwLock<Vec<MemoryEpisode>>,
    chat_session_summary: RwLock<Option<ChatSessionSummary>>,
    logs: RwLock<Vec<LogEntry>>,
}

impl Default for InMemoryStudyStore {
    fn default() -> Self {
        Self {
            words: RwLock::new(Vec::new()),
            patterns: RwLock::new(Vec::new()),
            profile: RwLock::new(MemoryProfile {
                user_name: None,
                jlpt_target: None,
                interests: Vec::new(),
                notes: Vec::new(),
                updated_at_ms: now_ms(),
            }),
            episodes: RwLock::new(Vec::new()),
            chat_session_summary: RwLock::new(None),
            logs: RwLock::new(Vec::new()),
        }
    }
}

fn upsert_by<T: Clone>(rows: &mut Vec<T>, value: &T, matches: impl Fn(&T) -> bool) {
    if let Some(row) = rows.iter_mut().find(|row| matches(row)) {
        *row = value.clone();
    } else {
        rows.push(value.clone());
    }
}

impl StudyStore for InMemoryStudyStore {
    fn commit_v1_import(
        &self,
        plan: &crate::storage::v1_import::V1ImportPlan,
    ) -> CoreResult<usize> {
        // Acquire every affected collection before checking or modifying any of them.
        let mut words = self
            .words
            .write()
            .map_err(|e| CoreError::Storage(e.to_string()))?;
        let mut patterns = self
            .patterns
            .write()
            .map_err(|e| CoreError::Storage(e.to_string()))?;
        let mut profile = self
            .profile
            .write()
            .map_err(|e| CoreError::Storage(e.to_string()))?;
        let mut episodes = self
            .episodes
            .write()
            .map_err(|e| CoreError::Storage(e.to_string()))?;
        if profile.updated_at_ms != plan.original_profile.updated_at_ms {
            return Err(CoreError::MemoryProfileConflict);
        }
        let changed = plan.changed_episodes(&episodes);
        for word in &plan.words {
            upsert_by(&mut words, word, |row| row.word == word.word);
        }
        for pattern in &plan.patterns {
            upsert_by(&mut patterns, pattern, |row| row.id == pattern.id);
        }
        for episode in &changed {
            upsert_by(&mut episodes, episode, |row| row.id == episode.id);
        }
        if plan.profile != plan.original_profile {
            *profile = plan.profile.clone();
            profile.updated_at_ms =
                now_ms().max(plan.original_profile.updated_at_ms.saturating_add(1));
        }
        Ok(changed.len())
    }

    fn list_words(&self, limit: u32, offset: u32) -> CoreResult<Vec<WordProgress>> {
        let guard = self
            .words
            .read()
            .map_err(|e| CoreError::Storage(e.to_string()))?;
        Ok(guard
            .iter()
            .skip(offset as usize)
            .take(limit as usize)
            .cloned()
            .collect())
    }

    fn upsert_word(&self, entry: &WordProgress) -> CoreResult<()> {
        let mut guard = self
            .words
            .write()
            .map_err(|e| CoreError::Storage(e.to_string()))?;
        upsert_by(&mut guard, entry, |row| row.word == entry.word);
        Ok(())
    }

    fn list_patterns(&self, limit: u32, offset: u32) -> CoreResult<Vec<PatternEntry>> {
        let guard = self
            .patterns
            .read()
            .map_err(|e| CoreError::Storage(e.to_string()))?;
        Ok(guard
            .iter()
            .skip(offset as usize)
            .take(limit as usize)
            .cloned()
            .collect())
    }

    fn upsert_pattern(&self, entry: &PatternEntry) -> CoreResult<()> {
        let mut guard = self
            .patterns
            .write()
            .map_err(|e| CoreError::Storage(e.to_string()))?;
        upsert_by(&mut guard, entry, |row| row.id == entry.id);
        Ok(())
    }

    fn get_memory_profile(&self) -> CoreResult<MemoryProfile> {
        let guard = self
            .profile
            .read()
            .map_err(|e| CoreError::Storage(e.to_string()))?;
        Ok(guard.clone())
    }

    fn save_memory_profile(&self, profile: &MemoryProfile) -> CoreResult<()> {
        let mut guard = self
            .profile
            .write()
            .map_err(|e| CoreError::Storage(e.to_string()))?;
        *guard = profile.clone();
        Ok(())
    }

    fn save_memory_profile_if_current(
        &self,
        profile: &MemoryProfile,
        expected_updated_at_ms: i64,
    ) -> CoreResult<bool> {
        let mut current = self
            .profile
            .write()
            .map_err(|err| CoreError::Storage(err.to_string()))?;
        if current.updated_at_ms != expected_updated_at_ms {
            return Ok(false);
        }
        *current = profile.clone();
        current.updated_at_ms = now_ms().max(expected_updated_at_ms.saturating_add(1));
        Ok(true)
    }

    fn list_memory_episodes(&self, limit: u32) -> CoreResult<Vec<MemoryEpisode>> {
        Ok(self.list_memory_episodes_page(limit, 0)?.items)
    }

    fn list_memory_episodes_page(&self, limit: u32, offset: u32) -> CoreResult<MemoryEpisodePage> {
        let guard = self
            .episodes
            .read()
            .map_err(|e| CoreError::Storage(e.to_string()))?;
        let mut sorted: Vec<_> = guard.iter().collect();
        sorted.sort_unstable_by(|left, right| {
            right.created_at_ms.cmp(&left.created_at_ms).then_with(|| right.id.cmp(&left.id))
        });
        let total = u32::try_from(sorted.len()).unwrap_or(u32::MAX);
        let items = sorted.into_iter().skip(offset as usize).take(limit as usize).cloned().collect();
        Ok(MemoryEpisodePage::new(items, total))
    }

    fn append_memory_episode(&self, episode: &MemoryEpisode) -> CoreResult<()> {
        let mut guard = self
            .episodes
            .write()
            .map_err(|e| CoreError::Storage(e.to_string()))?;
        if episode
            .id
            .starts_with(crate::storage::v1_import::EPISODE_ID_PREFIX)
        {
            if let Some(existing) = guard.iter_mut().find(|existing| existing.id == episode.id) {
                *existing = episode.clone();
                return Ok(());
            }
        }
        guard.push(episode.clone());
        Ok(())
    }

    fn commit_memory_extraction(
        &self,
        profile: Option<(&MemoryProfile, &MemoryProfile)>,
        episodes: &[MemoryEpisode],
    ) -> CoreResult<()> {
        let mut current = self
            .profile
            .write()
            .map_err(|err| CoreError::Storage(err.to_string()))?;
        let mut existing = self
            .episodes
            .write()
            .map_err(|err| CoreError::Storage(err.to_string()))?;
        if let Some((original, next)) = profile {
            if *current == *original {
                *current = next.clone();
            }
        }
        for episode in episodes {
            if existing.iter().any(|row| {
                row.id == episode.id
                    || memory_extract::extracted_episode_id(&row.summary) == episode.id
                    || crate::storage::recent_episode_duplicate(row, episode)
            }) || existing.len() >= MAX_AUTO_EPISODES as usize {
                continue;
            }
            existing.push(episode.clone());
        }
        Ok(())
    }

    fn delete_memory_episode(&self, id: &str) -> CoreResult<Option<String>> {
        let mut episodes = self
            .episodes
            .write()
            .map_err(|err| CoreError::Storage(err.to_string()))?;
        Ok(episodes
            .iter()
            .position(|episode| episode.id == id)
            .map(|index| episodes.remove(index).summary))
    }

    fn get_chat_session_summary(&self) -> CoreResult<Option<ChatSessionSummary>> {
        self.chat_session_summary
            .read()
            .map(|summary| summary.clone())
            .map_err(|err| CoreError::Storage(err.to_string()))
    }

    fn save_chat_session_summary_if_newer(&self, summary: &ChatSessionSummary) -> CoreResult<bool> {
        let mut current = self
            .chat_session_summary
            .write()
            .map_err(|err| CoreError::Storage(err.to_string()))?;
        if current.as_ref().is_some_and(|row| {
            row.session_id == summary.session_id && row.covered_turn_seq >= summary.covered_turn_seq
        }) {
            return Ok(false);
        }
        *current = Some(summary.clone());
        Ok(true)
    }

    fn invalidate_chat_session_summary(&self, row: &ChatSessionSummary) -> CoreResult<()> {
        let mut saved = self.chat_session_summary.write().map_err(|e| CoreError::Storage(e.to_string()))?;
        if saved.as_ref() == Some(row) { *saved = None; }
        Ok(())
    }

    fn clear_chat_session_summary(&self) -> CoreResult<()> {
        *self
            .chat_session_summary
            .write()
            .map_err(|err| CoreError::Storage(err.to_string()))? = None;
        Ok(())
    }

    fn list_recent_logs(&self, limit: u32) -> CoreResult<Vec<LogEntry>> {
        let guard = self
            .logs
            .read()
            .map_err(|e| CoreError::Storage(e.to_string()))?;
        Ok(guard.iter().rev().take(limit as usize).cloned().collect())
    }

    fn append_log(&self, entry: &LogEntry) -> CoreResult<()> {
        let mut guard = self
            .logs
            .write()
            .map_err(|e| CoreError::Storage(e.to_string()))?;
        guard.push(entry.clone());
        Ok(())
    }
}
