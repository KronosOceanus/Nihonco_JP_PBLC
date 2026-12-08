use crate::dto::{
    AsrBackendInfo, AsrOptions, AsrResult, ChatSessionSummary, LogEntry, MemoryCard, MemoryEpisode,
    MemoryEpisodePage, MemoryProfile, PatternEntry, RecentChatTurn, RubySpan, SpeakerInfo, Token,
    TtsRequest, WordProgress, DEFAULT_CHARACTER_ID,
};
use crate::error::CoreResult;
use crate::pause_comma::{SegmentPauses, SyntaxBoundary};

/// Text-to-Speech engine contract.
///
/// Implemented by Track B (`voicevox_core` 0.16 built-in engine & optional external HTTP engine)
/// and by `MockTtsEngine` in `nihonco-core` for unit tests and M0/M1 front-end development.
pub trait TtsEngine: Send + Sync {
    fn engine_id(&self) -> &str;
    fn list_speakers(&self) -> CoreResult<Vec<SpeakerInfo>>;
    /// Optionally preload the underlying voice model (e.g. `.vvm`) for `speaker_id`
    /// without synthesizing audio, so the first utterance has low latency.
    fn preload(&self, _speaker_id: u32) -> CoreResult<()> {
        Ok(())
    }
    /// Synthesize speech and return a valid PCM16 WAV byte stream.
    fn synthesize(&self, req: &TtsRequest) -> CoreResult<Vec<u8>>;
    /// Provides an already loaded tokenizer to engines that can use reading evidence.
    fn synthesize_with_tokenizer(
        &self,
        req: &TtsRequest,
        _tokenizer: Option<&dyn Tokenizer>,
    ) -> CoreResult<Vec<u8>> {
        self.synthesize(req)
    }
    /// Unload idle voice models (e.g. `.vvm` files) to reclaim RAM.
    fn unload_idle(&self) -> CoreResult<()>;
    /// Block any further authenticated requests when the engine is replaced.
    fn revoke_requests(&self) {}
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum AsrInputEvidence {
    /// Run the engine's normal offline segmentation for a push-to-talk clip.
    #[default]
    RawPtt,
    /// Upstream VAD supplied the boundaries and measured speech duration.
    Endpointed {
        speech_ms: u32,
    },
}

/// Automatic Speech Recognition engine contract.
///
/// Implemented by Track B (`whisper.cpp` dynamic backend FFI: Vulkan / CUDA / CPU)
/// and by `MockAsrEngine` in `nihonco-core`.
pub trait AsrEngine: Send + Sync {
    /// Reports the exact active backend & physical device name (never silently fall back to CPU).
    fn active_backend(&self) -> AsrBackendInfo;

    fn transcribe_segment(
        &self,
        pcm_16k: &[f32],
        opts: &AsrOptions,
        _evidence: AsrInputEvidence,
    ) -> CoreResult<AsrResult> {
        self.transcribe(pcm_16k, opts)
    }
    /// Optional owned evidence for ReazonSpeech chat. Default engines only transcribe.
    fn transcribe_with_pauses(
        &self,
        pcm_16k: &[f32],
        opts: &AsrOptions,
        evidence: AsrInputEvidence,
    ) -> CoreResult<(AsrResult, Vec<SegmentPauses>)> {
        self.transcribe_segment(pcm_16k, opts, evidence)
            .map(|result| (result, Vec::new()))
    }

    /// Optional local model proposals, in UTF-8 bytes into the original ASR segment.
    fn pause_comma_proposals(&self, _text: &str) -> Vec<usize> {
        Vec::new()
    }

    /// Transcribe 16kHz mono float32 PCM samples in `[-1.0, 1.0]`.
    fn transcribe(&self, pcm_16k: &[f32], opts: &AsrOptions) -> CoreResult<AsrResult>;
}

/// Dictionary-backed pronunciation ambiguity evidence for a single morphological token surface.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct SurfaceReadingRisk {
    /// True when an external morphological dictionary was actually queried (`false` for MockTokenizer).
    pub dictionary_available: bool,
    /// Number of distinct hiragana readings registered for this exact token surface.
    /// `0` indicates an out-of-vocabulary word when `dictionary_available == true`.
    pub distinct_readings: u32,
    /// True when the dictionary lists a proper person-name entry (`名詞,固有名詞,人名`) for this surface.
    pub has_person_name: bool,
}

impl SurfaceReadingRisk {
    /// Returns true when black-box cloud TTS should receive kana for this kanji token rather than raw kanji:
    /// - polyphonic surface with >= 2 distinct readings in the dictionary (`日和`, `人気`, `開く`, `辛い`, ...),
    /// - out-of-vocabulary unknown kanji word (`distinct_readings == 0`), or
    /// - single-kanji surface also registered as a proper person name (`栞`, `葵`, `楓`, `凛`, ...).
    pub fn should_spell_in_kana(self, surface: &str) -> bool {
        if !self.dictionary_available {
            return false;
        }
        if self.distinct_readings >= 2 || self.distinct_readings == 0 {
            return true;
        }
        self.has_person_name && surface.chars().count() == 1
    }
}

/// Japanese morphological tokenizer & furigana aligner contract.
///
/// Implemented by Track B (`lindera` with external IPADIC dictionary)
/// and by `MockTokenizer` in `nihonco-core`.
pub trait Tokenizer: Send + Sync {
    fn tokenize(&self, text: &str) -> CoreResult<Vec<Token>>;
    fn furigana(&self, text: &str) -> CoreResult<Vec<RubySpan>>;

    /// Internal ASR syntax evidence with offsets into the exact input text.
    fn pause_comma_boundaries(&self, _text: &str) -> Vec<SyntaxBoundary> {
        Vec::new()
    }
    /// Apply dictionary-backed word and dependency guards to model proposals.
    fn pause_comma_model_boundaries(&self, _text: &str, _proposals: &[usize]) -> Vec<SyntaxBoundary> {
        Vec::new()
    }

    /// Inspect dictionary reading ambiguity for an exact morphological token surface.
    /// Defaults to `dictionary_available: false` so mock/fallback tokenizers never trigger mass rewriting.
    fn reading_risk(&self, _surface: &str) -> SurfaceReadingRisk {
        SurfaceReadingRisk::default()
    }
}

/// Persistence contract backed by SQLite (`nihonco.db`) in Track A.
///
/// Pure trait so business logic tests can run against in-memory SQLite or mocks.
pub trait StudyStore: Send + Sync {
    /// Commit all V1 changes with the observed profile revision. Return changed episode count.
    fn commit_v1_import(&self, plan: &crate::storage::v1_import::V1ImportPlan) -> CoreResult<usize>;
    fn list_words(&self, limit: u32, offset: u32) -> CoreResult<Vec<WordProgress>>;
    fn upsert_word(&self, entry: &WordProgress) -> CoreResult<()>;
    fn list_patterns(&self, limit: u32, offset: u32) -> CoreResult<Vec<PatternEntry>>;
    fn upsert_pattern(&self, entry: &PatternEntry) -> CoreResult<()>;
    fn get_memory_profile(&self) -> CoreResult<MemoryProfile>;
    fn save_memory_profile(&self, profile: &MemoryProfile) -> CoreResult<()>;
    /// Save a user edit only if its revision still matches the current profile.
    fn save_memory_profile_if_current(
        &self,
        profile: &MemoryProfile,
        expected_updated_at_ms: i64,
    ) -> CoreResult<bool>;
    fn list_memory_episodes(&self, limit: u32) -> CoreResult<Vec<MemoryEpisode>> {
        Ok(self
            .list_memory_episodes_page(limit, 0)?
            .items
            .into_iter()
            .map(|card| card.episode)
            .collect())
    }
    fn list_memory_episodes_page(&self, limit: u32, offset: u32) -> CoreResult<MemoryEpisodePage> {
        self.list_character_memory_cards(DEFAULT_CHARACTER_ID, limit, offset)
    }
    fn list_character_memory_cards(
        &self,
        character_id: &str,
        limit: u32,
        offset: u32,
    ) -> CoreResult<MemoryEpisodePage>;
    fn append_memory_episode(&self, episode: &MemoryEpisode) -> CoreResult<()>;
    fn upsert_memory_card(&self, card: &MemoryCard, create: bool) -> CoreResult<bool>;
    /// Apply profile and cards together. Deduplication and capacity are per character.
    fn commit_memory_extraction(
        &self,
        profile: Option<(&MemoryProfile, &MemoryProfile)>,
        episodes: &[MemoryEpisode],
    ) -> CoreResult<()> {
        self.commit_character_memory_extraction(DEFAULT_CHARACTER_ID, profile, episodes)
    }
    fn commit_character_memory_extraction(
        &self,
        character_id: &str,
        profile: Option<(&MemoryProfile, &MemoryProfile)>,
        episodes: &[MemoryEpisode],
    ) -> CoreResult<()>;
    fn delete_memory_episode(&self, id: &str) -> CoreResult<Option<String>> {
        self.delete_character_memory_card(DEFAULT_CHARACTER_ID, id)
    }
    /// Delete by stable ID and return the summary for extraction race protection.
    fn delete_character_memory_card(
        &self,
        character_id: &str,
        id: &str,
    ) -> CoreResult<Option<String>>;
    fn get_chat_session_summary(&self) -> CoreResult<Option<ChatSessionSummary>> {
        self.get_character_summary(DEFAULT_CHARACTER_ID)
    }
    fn get_character_summary(&self, character_id: &str) -> CoreResult<Option<ChatSessionSummary>>;
    fn save_chat_session_summary_if_newer(&self, summary: &ChatSessionSummary) -> CoreResult<bool> {
        self.save_character_summary(DEFAULT_CHARACTER_ID, summary)
    }
    /// Atomically save a new session or advance the current session's coverage.
    fn save_character_summary(
        &self,
        character_id: &str,
        summary: &ChatSessionSummary,
    ) -> CoreResult<bool>;
    fn invalidate_character_summary(
        &self,
        character_id: &str,
        row: &ChatSessionSummary,
    ) -> CoreResult<()>;
    fn clear_chat_session_summary(&self) -> CoreResult<()> {
        self.clear_character_summary(DEFAULT_CHARACTER_ID)
    }
    fn clear_character_summary(&self, character_id: &str) -> CoreResult<()>;
    fn list_recent_chat_turns(
        &self,
        character_id: &str,
        limit: u32,
    ) -> CoreResult<Vec<RecentChatTurn>>;
    /// Insert and prune the character's oldest rows in the same transaction.
    fn append_recent_chat_turn(&self, turn: &RecentChatTurn) -> CoreResult<u64>;
    /// Edit/delete by ID and invalidate any summary that covers the affected turn.
    fn update_recent_chat_turn(
        &self,
        character_id: &str,
        turn_id: &str,
        user_text: &str,
        private: bool,
    ) -> CoreResult<bool>;
    fn delete_recent_chat_turn(&self, character_id: &str, turn_id: &str) -> CoreResult<bool>;
    fn clear_character_chat(&self, character_id: &str) -> CoreResult<()>;

    fn delete_character_data(&self, character_id: &str) -> CoreResult<()>;
    fn list_recent_logs(&self, limit: u32) -> CoreResult<Vec<LogEntry>>;
    fn append_log(&self, entry: &LogEntry) -> CoreResult<()>;
}
