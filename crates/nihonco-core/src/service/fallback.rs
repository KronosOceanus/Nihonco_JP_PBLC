//! Mock engines used for desktop fallback and the in-memory store used by `with_mocks`.

use std::collections::HashMap;
use std::sync::RwLock;

use super::now_ms;
use crate::dto::{
    AsrBackendInfo, AsrBackendKind, AsrOptions, AsrResult, AsrSegment, ChatSessionSummary,
    LogEntry, MemoryCard, MemoryEpisode, MemoryEpisodePage, MemoryProfile, PatternEntry,
    RecentChatSource, RecentChatTurn, RubySpan, SpeakerInfo, SpeakerStyle, Token, TtsRequest,
    WordProgress, DEFAULT_CHARACTER_ID, MAX_AUTO_EPISODES, RECENT_CHAT_CAPACITY,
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
    episodes: RwLock<Vec<MemoryCard>>,
    conversations: RwLock<HashMap<String, Conversation>>,
    logs: RwLock<Vec<LogEntry>>,
}

#[derive(Default)]
struct Conversation {
    turns: Vec<RecentChatTurn>,
    summary: Option<ChatSessionSummary>,
}

impl Conversation {
    fn invalidate_coverage(&mut self, seq: u64) {
        if self
            .summary
            .as_ref()
            .is_some_and(|row| row.covered_turn_seq >= seq)
        {
            self.summary = None;
        }
    }
}

impl InMemoryStudyStore {
    fn with_conversation<T>(
        &self,
        character_id: &str,
        apply: impl FnOnce(&mut Conversation) -> T,
    ) -> CoreResult<T> {
        let mut rows = self
            .conversations
            .write()
            .map_err(|err| CoreError::Storage(err.to_string()))?;
        Ok(apply(rows.entry(character_id.to_owned()).or_default()))
    }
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
            conversations: RwLock::default(),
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
        let existing: Vec<_> = episodes
            .iter()
            .filter(|card| card.character_id == DEFAULT_CHARACTER_ID)
            .map(|card| card.episode.clone())
            .collect();
        let changed = plan.changed_episodes(&existing);
        for word in &plan.words {
            upsert_by(&mut words, word, |row| row.word == word.word);
        }
        for pattern in &plan.patterns {
            upsert_by(&mut patterns, pattern, |row| row.id == pattern.id);
        }
        for episode in &changed {
            if let Some(row) = episodes.iter_mut().find(|row| {
                row.character_id == DEFAULT_CHARACTER_ID && row.episode.id == episode.id
            }) {
                row.episode = (*episode).clone();
            } else {
                episodes.push(MemoryCard {
                    episode: (*episode).clone(),
                    character_id: DEFAULT_CHARACTER_ID.into(),
                    pinned: false,
                });
            }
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

    fn list_character_memory_cards(
        &self,
        character_id: &str,
        limit: u32,
        offset: u32,
    ) -> CoreResult<MemoryEpisodePage> {
        let rows = self
            .episodes
            .read()
            .map_err(|e| CoreError::Storage(e.to_string()))?;
        let mut sorted: Vec<_> = rows
            .iter()
            .filter(|card| card.character_id == character_id)
            .collect();
        sorted.sort_unstable_by(|left, right| {
            right
                .episode
                .created_at_ms
                .cmp(&left.episode.created_at_ms)
                .then_with(|| right.episode.id.cmp(&left.episode.id))
        });
        let total = u32::try_from(sorted.len()).unwrap_or(u32::MAX);
        let items = sorted.into_iter().skip(offset as usize).take(limit as usize).cloned().collect();
        Ok(MemoryEpisodePage::new(items, total))
    }

    fn append_memory_episode(&self, episode: &MemoryEpisode) -> CoreResult<()> {
        let mut rows = self
            .episodes
            .write()
            .map_err(|e| CoreError::Storage(e.to_string()))?;
        if let Some(row) = rows.iter_mut().find(|row| row.episode.id == episode.id) {
            if row.character_id == DEFAULT_CHARACTER_ID
                && episode
                    .id
                    .starts_with(crate::storage::v1_import::EPISODE_ID_PREFIX)
            {
                row.episode = episode.clone();
                return Ok(());
            }
            return Err(CoreError::Storage("记忆卡片 ID 已存在".into()));
        }
        rows.push(MemoryCard {
            episode: episode.clone(),
            character_id: DEFAULT_CHARACTER_ID.into(),
            pinned: false,
        });
        Ok(())
    }

    fn upsert_memory_card(&self, card: &MemoryCard, create: bool) -> CoreResult<bool> {
        let mut rows = self
            .episodes
            .write()
            .map_err(|e| CoreError::Storage(e.to_string()))?;
        let row = rows
            .iter_mut()
            .find(|row| row.episode.id == card.episode.id);
        match (row, create) {
            (None, true) => rows.push(card.clone()),
            (Some(row), false) if row.character_id == card.character_id => {
                let created_at_ms = row.episode.created_at_ms;
                *row = card.clone();
                row.episode.created_at_ms = created_at_ms;
            }
            (Some(_), true) => return Err(CoreError::Storage("记忆卡片 ID 已存在".into())),
            (_, false) => return Ok(false),
        }
        Ok(true)
    }

    fn commit_character_memory_extraction(
        &self,
        character_id: &str,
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
        let mut total = existing
            .iter()
            .filter(|row| row.character_id == character_id)
            .count();
        for episode in episodes {
            let id = memory_extract::character_episode_id(character_id, &episode.id);
            if total >= MAX_AUTO_EPISODES as usize
                || existing.iter().any(|row| {
                    row.character_id == character_id
                        && (row.episode.id == id
                            || memory_extract::extracted_episode_id(&row.episode.summary)
                                == episode.id
                            || crate::storage::recent_episode_duplicate(&row.episode, episode))
                })
            {
                continue;
            }
            existing.push(MemoryCard {
                episode: MemoryEpisode {
                    id,
                    ..episode.clone()
                },
                character_id: character_id.into(),
                pinned: false,
            });
            total += 1;
        }
        Ok(())
    }

    fn delete_character_memory_card(
        &self,
        character_id: &str,
        id: &str,
    ) -> CoreResult<Option<String>> {
        let mut rows = self
            .episodes
            .write()
            .map_err(|err| CoreError::Storage(err.to_string()))?;
        Ok(rows
            .iter()
            .position(|row| row.character_id == character_id && row.episode.id == id)
            .map(|index| rows.remove(index).episode.summary))
    }

    fn get_character_summary(&self, character_id: &str) -> CoreResult<Option<ChatSessionSummary>> {
        self.with_conversation(character_id, |chat| chat.summary.clone())
    }

    fn save_character_summary(
        &self,
        character_id: &str,
        summary: &ChatSessionSummary,
    ) -> CoreResult<bool> {
        self.with_conversation(character_id, |chat| {
            if chat.summary.as_ref().is_some_and(|row| {
                row.session_id == summary.session_id
                    && row.covered_turn_seq >= summary.covered_turn_seq
            }) {
                return false;
            }
            chat.summary = Some(summary.clone());
            true
        })
    }

    fn invalidate_character_summary(
        &self,
        character_id: &str,
        row: &ChatSessionSummary,
    ) -> CoreResult<()> {
        self.with_conversation(character_id, |chat| {
            if chat.summary.as_ref() == Some(row) {
                chat.summary = None;
            }
        })
    }

    fn clear_character_summary(&self, character_id: &str) -> CoreResult<()> {
        self.with_conversation(character_id, |chat| chat.summary = None)
    }

    fn list_recent_chat_turns(
        &self,
        character_id: &str,
        limit: u32,
    ) -> CoreResult<Vec<RecentChatTurn>> {
        self.with_conversation(character_id, |chat| {
            chat.turns
                .iter()
                .rev()
                .take(limit.min(RECENT_CHAT_CAPACITY) as usize)
                .cloned()
                .collect()
        })
    }

    fn append_recent_chat_turn(&self, turn: &RecentChatTurn) -> CoreResult<u64> {
        self.with_conversation(&turn.character_id, |chat| {
            let mut turn = turn.clone();
            let latest = chat.turns.last().map_or(0, |last| last.turn_seq);
            turn.turn_seq = turn.turn_seq.max(latest + 1);
            let seq = turn.turn_seq;
            if chat.turns.len() >= RECENT_CHAT_CAPACITY as usize {
                chat.turns.remove(0);
            }
            chat.turns.push(turn);
            seq
        })
    }

    fn update_recent_chat_turn(
        &self,
        character_id: &str,
        turn_id: &str,
        user_text: &str,
        private: bool,
    ) -> CoreResult<bool> {
        self.with_conversation(character_id, |chat| {
            let Some(turn) = chat.turns.iter_mut().find(|turn| turn.id == turn_id) else {
                return false;
            };
            turn.user_text = user_text.to_owned();
            if private {
                turn.source = RecentChatSource::Private;
                turn.user_text.clear();
                turn.reply_ja.clear();
                turn.reply_zh.clear();
            }
            let seq = turn.turn_seq;
            chat.invalidate_coverage(seq);
            true
        })
    }

    fn delete_recent_chat_turn(&self, character_id: &str, turn_id: &str) -> CoreResult<bool> {
        self.with_conversation(character_id, |chat| {
            let Some(index) = chat.turns.iter().position(|turn| turn.id == turn_id) else {
                return false;
            };
            let seq = chat.turns.remove(index).turn_seq;
            chat.invalidate_coverage(seq);
            true
        })
    }

    fn delete_character_data(&self, character_id: &str) -> CoreResult<()> {
        self.clear_character_chat(character_id)?;
        self.episodes.write().map_err(|err| CoreError::Storage(err.to_string()))?
            .retain(|row| row.character_id != character_id);
        Ok(())
    }

    fn clear_character_chat(&self, character_id: &str) -> CoreResult<()> {
        self.with_conversation(character_id, |chat| *chat = Conversation::default())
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
