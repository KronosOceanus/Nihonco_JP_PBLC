use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, RwLock};
use std::time::{Instant, SystemTime, UNIX_EPOCH};

use base64::Engine as _;

use crate::dto::{
    AppConfig, AppHealth, AppMode, AsrBackendInfo, AsrBackendKind, AsrOptions, AsrResult,
    AsrSegment, AsrTranscribeRequest, AssetKind, AssetManifestItem, AssetStatus, ChatTurnRequest,
    ChatTurnResponse, LlmTestResult, LogEntry, LookupResult, MemoryEpisode, MemoryProfile,
    PatternAnswerRequest, PatternAnswerResult, PatternDailyBatch, PatternEntry, RubySpan,
    SpeakerInfo, SpeakerStyle, Token, TtsRequest, TtsSynthesisResponse, V1ImportRequest,
    V1ImportSummary, VocabAnswerRequest, VocabAnswerResult, VocabDailyBatch, WordProgress,
    WordStage,
};
use crate::error::{CoreError, CoreResult};
use crate::jp::{
    lang_guard::{allows_japanese, looks_chinese},
    speech_text::normalize_speech_text,
};
use crate::llm::{
    client::{self, LlmClient, Message},
    prompt, turn,
};
use crate::traits::{AsrEngine, StudyStore, Tokenizer, TtsEngine};

static TURN_SEQUENCE: AtomicU64 = AtomicU64::new(0);
const CHINESE_ECHO_PROMPT: &str = "这条用户消息是中文原文，不是日语错误。把它翻译成自然的日语并放入 echo_jp；reply_ja 是对原意的日语回复，不要复述译文。corrections 必须为空，explain_zh 必须留空。";

fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

// ============================================================================
// Mock Engine Implementations (M0/M1 dev & unit-test defaults)
// ============================================================================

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
    logs: RwLock<Vec<LogEntry>>,
}

impl Default for InMemoryStudyStore {
    fn default() -> Self {
        Self {
            words: RwLock::new(Vec::new()),
            patterns: RwLock::new(Vec::new()),
            profile: RwLock::new(MemoryProfile {
                user_name: None,
                jlpt_target: Some("N3".to_string()),
                interests: Vec::new(),
                notes: Vec::new(),
                updated_at_ms: now_ms(),
            }),
            episodes: RwLock::new(Vec::new()),
            logs: RwLock::new(Vec::new()),
        }
    }
}

impl StudyStore for InMemoryStudyStore {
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
        if let Some(existing) = guard.iter_mut().find(|w| w.word == entry.word) {
            *existing = entry.clone();
        } else {
            guard.push(entry.clone());
        }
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
        if let Some(existing) = guard.iter_mut().find(|p| p.id == entry.id) {
            *existing = entry.clone();
        } else {
            guard.push(entry.clone());
        }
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

    fn list_memory_episodes(&self, limit: u32) -> CoreResult<Vec<MemoryEpisode>> {
        let guard = self
            .episodes
            .read()
            .map_err(|e| CoreError::Storage(e.to_string()))?;
        Ok(guard.iter().rev().take(limit as usize).cloned().collect())
    }

    fn append_memory_episode(&self, episode: &MemoryEpisode) -> CoreResult<()> {
        let mut guard = self
            .episodes
            .write()
            .map_err(|e| CoreError::Storage(e.to_string()))?;
        guard.push(episode.clone());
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

// ============================================================================
// CoreService Facade (M0-locked boundary between app-tauri and core/audio)
// ============================================================================

/// High-level facade injected into `app-tauri` (and future Android JNI/UniFFI shell).
///
/// Track C's `commands/` layer must stay a thin adapter calling methods on `CoreService`.
/// Track B injects real `TtsEngine`, `AsrEngine`, and `Tokenizer` implementations here.
/// Track A fills in persistent `StudyStore`, config I/O, LLM, study engines, and asset downloader.
pub struct CoreService {
    config: RwLock<AppConfig>,
    tts: RwLock<Arc<dyn TtsEngine>>,
    asr: RwLock<Arc<dyn AsrEngine>>,
    tokenizer: RwLock<Arc<dyn Tokenizer>>,
    store: Arc<dyn StudyStore>,
}

impl CoreService {
    pub fn new(
        config: AppConfig,
        tts: Arc<dyn TtsEngine>,
        asr: Arc<dyn AsrEngine>,
        tokenizer: Arc<dyn Tokenizer>,
        store: Arc<dyn StudyStore>,
    ) -> Self {
        Self {
            config: RwLock::new(config),
            tts: RwLock::new(tts),
            asr: RwLock::new(asr),
            tokenizer: RwLock::new(tokenizer),
            store,
        }
    }

    /// Creates a `CoreService` wired with all Mock engines and in-memory store.
    pub fn with_mocks() -> Self {
        Self::new(
            AppConfig::default(),
            Arc::new(MockTtsEngine),
            Arc::new(MockAsrEngine),
            Arc::new(MockTokenizer),
            Arc::new(InMemoryStudyStore::default()),
        )
    }

    pub fn set_tts_engine(&self, engine: Arc<dyn TtsEngine>) -> CoreResult<()> {
        let mut guard = self
            .tts
            .write()
            .map_err(|e| CoreError::Audio(e.to_string()))?;
        *guard = engine;
        Ok(())
    }

    pub fn set_asr_engine(&self, engine: Arc<dyn AsrEngine>) -> CoreResult<()> {
        let mut guard = self
            .asr
            .write()
            .map_err(|e| CoreError::Audio(e.to_string()))?;
        *guard = engine;
        Ok(())
    }

    pub fn set_tokenizer(&self, tokenizer: Arc<dyn Tokenizer>) -> CoreResult<()> {
        let mut guard = self
            .tokenizer
            .write()
            .map_err(|e| CoreError::Tokenizer(e.to_string()))?;
        *guard = tokenizer;
        Ok(())
    }

    pub fn health(&self) -> CoreResult<AppHealth> {
        let cfg = self.get_config()?;
        let asr = self
            .asr
            .read()
            .map_err(|e| CoreError::Asr(e.to_string()))?
            .active_backend();
        let tts_engine_id = self
            .tts
            .read()
            .map_err(|e| CoreError::Tts(e.to_string()))?
            .engine_id()
            .to_string();

        Ok(AppHealth {
            version: env!("CARGO_PKG_VERSION").to_string(),
            asr,
            tts_engine_id,
            tokenizer_ready: true,
            db_ready: true,
            llm_configured: !cfg.llm.api_key.trim().is_empty(),
        })
    }

    pub fn get_config(&self) -> CoreResult<AppConfig> {
        self.config
            .read()
            .map(|c| c.clone())
            .map_err(|e| CoreError::Config(e.to_string()))
    }

    pub fn update_config(&self, next: AppConfig) -> CoreResult<AppConfig> {
        let mut guard = self
            .config
            .write()
            .map_err(|e| CoreError::Config(e.to_string()))?;
        *guard = next.clone();
        Ok(next)
    }

    // ---- Audio / TTS / ASR / Tokenizer ----

    pub fn list_tts_speakers(&self) -> CoreResult<Vec<SpeakerInfo>> {
        let tts = self
            .tts
            .read()
            .map_err(|e| CoreError::Tts(e.to_string()))?
            .clone();
        tts.list_speakers()
    }

    pub fn preload_tts(&self, speaker_id: u32) -> CoreResult<()> {
        let tts = self
            .tts
            .read()
            .map_err(|e| CoreError::Tts(e.to_string()))?
            .clone();
        tts.preload(speaker_id)
    }

    pub fn synthesize_tts(&self, req: &TtsRequest) -> CoreResult<TtsSynthesisResponse> {
        let started = Instant::now();
        let tts = self
            .tts
            .read()
            .map_err(|e| CoreError::Tts(e.to_string()))?
            .clone();
        let wav = tts.synthesize(req)?;
        let elapsed_ms = started.elapsed().as_millis() as u32;
        let (sample_rate, duration_ms) = inspect_wav_header(&wav);
        let wav_base64 = base64::engine::general_purpose::STANDARD.encode(&wav);

        Ok(TtsSynthesisResponse {
            wav_base64,
            sample_rate,
            duration_ms,
            engine_id: tts.engine_id().to_string(),
            elapsed_ms,
        })
    }

    pub fn unload_idle_tts(&self) -> CoreResult<()> {
        let tts = self
            .tts
            .read()
            .map_err(|e| CoreError::Tts(e.to_string()))?
            .clone();
        tts.unload_idle()
    }

    pub fn transcribe_asr(&self, req: &AsrTranscribeRequest) -> CoreResult<AsrResult> {
        let raw = base64::engine::general_purpose::STANDARD
            .decode(req.wav_base64.trim())
            .map_err(|e| CoreError::InvalidInput(format!("invalid base64 audio: {e}")))?;
        let pcm_16k = decode_wav_or_pcm16_to_f32(&raw)?;
        let asr = self
            .asr
            .read()
            .map_err(|e| CoreError::Asr(e.to_string()))?
            .clone();
        asr.transcribe(&pcm_16k, &req.options)
    }

    pub fn tokenize(&self, text: &str) -> CoreResult<Vec<Token>> {
        let tokenizer = self
            .tokenizer
            .read()
            .map_err(|e| CoreError::Tokenizer(e.to_string()))?
            .clone();
        tokenizer.tokenize(text)
    }

    pub fn furigana(&self, text: &str) -> CoreResult<Vec<RubySpan>> {
        let tokenizer = self
            .tokenizer
            .read()
            .map_err(|e| CoreError::Tokenizer(e.to_string()))?
            .clone();
        tokenizer.furigana(text)
    }

    // ---- Conversation & Lookup ----

    pub fn run_chat_turn(&self, req: &ChatTurnRequest) -> CoreResult<ChatTurnResponse> {
        if !matches!(req.mode, AppMode::Chat | AppMode::Explain) {
            return Err(CoreError::InvalidInput("请选择会話或解説模式".into()));
        }
        let user_text = req.user_text.trim();
        if user_text.is_empty() {
            return Err(CoreError::InvalidInput("请输入对话内容".into()));
        }
        let cfg = self.get_config()?;
        let client = LlmClient::new(&cfg.llm)?;
        let suspect_chinese = looks_chinese(user_text);
        let from_audio = req.audio_duration_ms.is_some();
        let asr_language = cfg
            .asr
            .language
            .trim()
            .split(['-', '_'])
            .next()
            .unwrap_or("");
        let chinese_audio = from_audio && asr_language.eq_ignore_ascii_case("zh");
        if from_audio && asr_language.eq_ignore_ascii_case("ja") && suspect_chinese {
            return Err(CoreError::InvalidInput(
                "语音识别结果像中文，请再说一次，或切换到中文识别。".into(),
            ));
        }
        let is_japanese_input = !suspect_chinese && !chinese_audio;
        let profile = self.store.get_memory_profile().ok();
        let system = prompt::system_prompt(
            req.mode,
            profile.as_ref().and_then(|p| p.jlpt_target.as_deref()),
            user_text,
        )?;
        let mut messages = vec![Message {
            role: "system",
            content: &system,
        }];
        if is_japanese_input {
            for &(user, assistant) in prompt::few_shot(req.mode) {
                messages.extend([
                    Message {
                        role: "user",
                        content: user,
                    },
                    Message {
                        role: "assistant",
                        content: assistant,
                    },
                ]);
            }
        } else {
            messages.push(Message {
                role: "system",
                content: prompt::no_card_patch(),
            });
            messages.push(Message {
                role: "system",
                content: CHINESE_ECHO_PROMPT,
            });
        }
        messages.push(Message {
            role: "user",
            content: user_text,
        });
        let raw = client.complete(&messages)?;
        let created_at_ms = now_ms();
        let seq = TURN_SEQUENCE.fetch_add(1, Ordering::Relaxed);
        let mut response = turn::build_chat_turn(
            &raw,
            req.mode,
            is_japanese_input,
            format!("turn-{created_at_ms}-{seq}"),
            created_at_ms,
        )?;
        if !allows_japanese(&response.reply_jp) {
            // As in V1, never send a contaminated reply through the Japanese voice.
            response.reply_jp = "ごめん、今ちょっとうまく言えなかった。もう一回いい？".into();
            response.reply_zh = "抱歉，刚才没组织好。能再说一次吗？".into();
            response.speech_text = normalize_speech_text(&response.reply_jp);
            response.correction = None;
            response.expression = None;
        }
        response.echo_jp = response
            .echo_jp
            .filter(|echo| !is_japanese_input && allows_japanese(echo) && echo != user_text);
        response.correction = response
            .correction
            .filter(|card| allows_japanese(&card.corrected));
        let tokenizer = self
            .tokenizer
            .read()
            .map_err(|e| CoreError::Tokenizer(e.to_string()))?
            .clone();
        response.ruby = tokenizer.furigana(&response.reply_jp)?;
        if let Some(card) = &mut response.correction {
            card.ruby = tokenizer.furigana(&card.corrected)?;
        }
        Ok(response)
    }

    pub fn lookup_word(&self, query: &str) -> CoreResult<LookupResult> {
        let trimmed = query.trim();
        if trimmed.is_empty() {
            return Err(CoreError::InvalidInput(
                "lookup query cannot be empty".into(),
            ));
        }
        Ok(LookupResult {
            query: trimmed.to_string(),
            base_form: trimmed.to_string(),
            reading_kana: trimmed.to_string(),
            jlpt_level: None,
            gloss_zh: vec!["（M0 Mock 释义，待 Track A 接入 data/jlpt.json）".to_string()],
            examples: Vec::new(),
            in_wordbook: false,
        })
    }

    // ---- Study: Vocab & Pattern (M0 stubs; Track A implements in M3) ----

    pub fn get_vocab_daily_batch(&self) -> CoreResult<VocabDailyBatch> {
        let items = self.store.list_words(20, 0)?;
        Ok(VocabDailyBatch {
            date_key: "1970-01-01".to_string(),
            total_target: 20,
            completed_count: 0,
            items,
        })
    }

    pub fn submit_vocab_answer(&self, req: &VocabAnswerRequest) -> CoreResult<VocabAnswerResult> {
        let correct = req.force_accept || !req.user_answer.trim().is_empty();
        let updated = WordProgress {
            word: req.word.clone(),
            reading: req.word.clone(),
            gloss_zh: String::new(),
            jlpt_level: None,
            stage: if correct {
                WordStage::Learning
            } else {
                WordStage::New
            },
            streak: u32::from(correct),
            interval_days: if correct { 1.0 } else { 0.0 },
            due_at_ms: now_ms(),
            alts: Vec::new(),
        };
        self.store.upsert_word(&updated)?;
        Ok(VocabAnswerResult {
            word: req.word.clone(),
            correct,
            feedback_zh: if correct {
                "回答正确（M0 Mock）".to_string()
            } else {
                "请再试一次（M0 Mock）".to_string()
            },
            updated,
        })
    }

    pub fn get_pattern_daily_batch(&self) -> CoreResult<PatternDailyBatch> {
        let items = self.store.list_patterns(5, 0)?;
        Ok(PatternDailyBatch {
            date_key: "1970-01-01".to_string(),
            total_target: 5,
            completed_count: 0,
            items,
        })
    }

    pub fn submit_pattern_answer(
        &self,
        req: &PatternAnswerRequest,
    ) -> CoreResult<PatternAnswerResult> {
        Ok(PatternAnswerResult {
            pattern_id: req.pattern_id.clone(),
            passed: !req.user_sentence_jp.trim().is_empty(),
            corrected_jp: None,
            feedback_zh: "（M0 Mock 句型判分）".to_string(),
        })
    }

    // ---- Memory & Logs ----

    pub fn get_memory_profile(&self) -> CoreResult<MemoryProfile> {
        self.store.get_memory_profile()
    }

    pub fn save_memory_profile(&self, profile: &MemoryProfile) -> CoreResult<()> {
        self.store.save_memory_profile(profile)
    }

    pub fn list_memory_episodes(&self, limit: u32) -> CoreResult<Vec<MemoryEpisode>> {
        self.store.list_memory_episodes(limit)
    }

    pub fn list_recent_logs(&self, limit: u32) -> CoreResult<Vec<LogEntry>> {
        self.store.list_recent_logs(limit)
    }

    // ---- Assets, LLM Connectivity & V1 Migration ----

    pub fn list_asset_manifest(&self) -> CoreResult<Vec<AssetManifestItem>> {
        Ok(vec![
            AssetManifestItem {
                id: "whisper-small-q5_1".to_string(),
                kind: AssetKind::WhisperModel,
                name: "Whisper small (q5_1, 181MB)".to_string(),
                version: "1.0.0".to_string(),
                size_bytes: 190_085_487,
                sha256: String::new(),
                terms_url: None,
                requires_terms_accept: false,
                status: AssetStatus::NotInstalled,
                local_path: None,
            },
            AssetManifestItem {
                id: "voicevox-15-vvm".to_string(),
                kind: AssetKind::VoicevoxVvm,
                name: "VOICEVOX 小夜/SAYO (15.vvm, 64MB)".to_string(),
                version: "0.16.0".to_string(),
                size_bytes: 67_108_864,
                sha256: String::new(),
                terms_url: Some("https://voicevox.hiroshiba.jp/term/".to_string()),
                requires_terms_accept: true,
                status: AssetStatus::NotInstalled,
                local_path: None,
            },
        ])
    }

    pub fn test_llm_connection(&self) -> CoreResult<LlmTestResult> {
        Ok(client::test_connection(&self.get_config()?.llm))
    }

    pub fn import_v1_data(&self, req: &V1ImportRequest) -> CoreResult<V1ImportSummary> {
        Ok(V1ImportSummary {
            words_imported: 0,
            patterns_imported: 0,
            memory_items_imported: 0,
            warnings: vec![format!(
                "M0 stub: V1 import from '{}' (dry_run={}) pending Track A implementation",
                req.v1_data_dir, req.dry_run
            )],
        })
    }
}

fn inspect_wav_header(wav: &[u8]) -> (u32, u32) {
    if wav.len() >= 44 && &wav[0..4] == b"RIFF" && &wav[8..12] == b"WAVE" {
        let sample_rate = u32::from_le_bytes([wav[24], wav[25], wav[26], wav[27]]).max(1);
        let byte_rate = u32::from_le_bytes([wav[28], wav[29], wav[30], wav[31]]).max(1);
        let data_len = wav.len().saturating_sub(44) as u64;
        let duration_ms = ((data_len * 1000) / byte_rate as u64) as u32;
        (sample_rate, duration_ms)
    } else {
        (24_000, 0)
    }
}

fn decode_wav_or_pcm16_to_f32(raw: &[u8]) -> CoreResult<Vec<f32>> {
    let pcm_bytes = if raw.len() >= 44 && &raw[0..4] == b"RIFF" && &raw[8..12] == b"WAVE" {
        // Locate "data" subchunk safely (handles optional LIST/JUNK headers).
        let mut pos = 12usize;
        let mut found = None;
        while pos + 8 <= raw.len() {
            let chunk_id = &raw[pos..pos + 4];
            let chunk_size =
                u32::from_le_bytes([raw[pos + 4], raw[pos + 5], raw[pos + 6], raw[pos + 7]])
                    as usize;
            let data_start = pos + 8;
            if chunk_id == b"data" {
                let data_end = data_start.saturating_add(chunk_size).min(raw.len());
                found = Some(&raw[data_start..data_end]);
                break;
            }
            pos = data_start.saturating_add(chunk_size + (chunk_size % 2));
        }
        found.ok_or_else(|| CoreError::InvalidInput("WAV missing data chunk".into()))?
    } else {
        raw
    };

    if pcm_bytes.len() < 2 || pcm_bytes.len() % 2 != 0 {
        return Err(CoreError::InvalidInput(
            "expected non-empty 16-bit PCM audio payload".into(),
        ));
    }

    let mut samples = Vec::with_capacity(pcm_bytes.len() / 2);
    for chunk in pcm_bytes.as_chunks::<2>().0 {
        let s = i16::from_le_bytes(*chunk);
        samples.push(s as f32 / 32768.0);
    }
    Ok(samples)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mock_core_service_smoke() {
        let svc = CoreService::with_mocks();
        let health = svc.health().expect("health should succeed");
        assert_eq!(health.tts_engine_id, "mock-tts");
        assert_eq!(health.asr.kind, AsrBackendKind::Mock);

        let tts = svc
            .synthesize_tts(&TtsRequest {
                text: "こんにちは".into(),
                speaker_id: 46,
                speed_scale: None,
                pitch_scale: None,
                intonation_scale: None,
                volume_scale: None,
            })
            .expect("mock tts should synthesize wav");
        assert_eq!(tts.sample_rate, 24_000);
        assert!(tts.duration_ms >= 350);
        assert!(!tts.wav_base64.is_empty());

        let asr = svc
            .transcribe_asr(&AsrTranscribeRequest {
                wav_base64: tts.wav_base64,
                options: AsrOptions::default(),
            })
            .expect("mock asr should decode wav and transcribe");
        assert!(!asr.text.is_empty());

        let err = svc
            .run_chat_turn(&ChatTurnRequest {
                mode: AppMode::Chat,
                user_text: "おはようございます".into(),
                audio_duration_ms: Some(400),
            })
            .expect_err("chat requires an API key");
        assert!(err.to_string().contains("API Key 未配置"));
        let probe = svc.test_llm_connection().expect("returns a diagnostic");
        assert!(!probe.ok);
        assert!(probe.message.contains("API Key 未配置"));
    }
}
