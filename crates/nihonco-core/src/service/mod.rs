//! Platform-independent service facade and shared runtime state.

mod chat;
mod fallback;
mod lookup;
mod memory;
mod resources;
mod screen_peek;
mod study;
mod voice;

#[cfg(test)]
mod tests;

use std::sync::atomic::{AtomicBool, AtomicU64};
use std::sync::{Arc, Mutex, OnceLock, RwLock};
use std::time::{SystemTime, UNIX_EPOCH};

use crate::data::StaticData;
use crate::dto::{AppConfig, AppHealth, ListModelsRequest, ListModelsResponse, LlmTestResult};
use crate::error::{CoreError, CoreResult};
use crate::jp::lookup::LookupCache;
use crate::llm::{client, memory_extract, session_summary::ChatHistory};
use crate::study::pattern_daily::PatternDaily;
use crate::study::vocab_daily::VocabDaily;
use crate::traits::{AsrEngine, StudyStore, Tokenizer, TtsEngine};

pub use self::chat::ChatAdmission;
pub use self::fallback::{InMemoryStudyStore, MockAsrEngine, MockTokenizer, MockTtsEngine};
pub use self::lookup::EnrichWordUpdate;
pub use self::screen_peek::ScreenPeekAdmission;
pub use crate::llm::memory_extract::{
    ManualMemoryBatch, MemoryExtractionKind, MemoryExtractionSnapshot, MemoryExtractionStart,
    MemoryExtractionUpdate, MemoryWorkStatus,
};
pub use crate::llm::session_summary::{
    SessionSummaryKind, SessionSummarySnapshot, SessionSummaryUpdate,
};

static TURN_SEQUENCE: AtomicU64 = AtomicU64::new(0);

fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

/// High-level facade injected into `app-tauri` (and future Android JNI/UniFFI shell).
///
/// Track C's `commands/` layer must stay a thin adapter calling methods on `CoreService`.
/// Track B injects real `TtsEngine`, `AsrEngine`, and `Tokenizer` implementations here.
/// Track A fills in persistent `StudyStore`, config I/O, LLM, study engines, and asset downloader.
pub struct CoreService {
    config: RwLock<AppConfig>,
    tts: RwLock<Arc<dyn TtsEngine>>,
    asr: RwLock<voice::AsrRoute>,
    tokenizer: RwLock<Arc<dyn Tokenizer>>,
    store: Arc<dyn StudyStore>,
    data: RwLock<Option<Arc<StaticData>>>,
    vocab_daily: Mutex<VocabDaily>,
    pattern_daily: Mutex<PatternDaily>,
    lookup_cache: RwLock<Option<Arc<dyn LookupCache>>>,
    history: RwLock<ChatHistory>,
    screen_turn_listener: OnceLock<Box<dyn Fn() + Send + Sync>>,
    memory_extraction: Arc<AtomicBool>,
    memory_revision: AtomicU64,
    memory_write: Mutex<memory_extract::MemoryWriteState>,
}

impl CoreService {
    pub fn new(
        config: AppConfig,
        tts: Arc<dyn TtsEngine>,
        asr: Arc<dyn AsrEngine>,
        tokenizer: Arc<dyn Tokenizer>,
        store: Arc<dyn StudyStore>,
    ) -> Self {
        let origin = config.llm.receiver_origin();
        let history = ChatHistory::load(
            store.as_ref(),
            &config.active_character_id,
            config.auto_extract_memory,
            origin.clone(),
            now_ms(),
            true,
        )
        .unwrap_or_else(|_| {
            ChatHistory::empty(
                &config.active_character_id,
                config.auto_extract_memory,
                origin,
            )
        });
        Self {
            config: RwLock::new(config),
            tts: RwLock::new(tts),
            asr: RwLock::new(voice::AsrRoute {
                version: 0,
                engine: asr,
            }),
            tokenizer: RwLock::new(tokenizer),
            store,
            data: RwLock::new(None),
            vocab_daily: Mutex::new(VocabDaily::default()),
            pattern_daily: Mutex::new(PatternDaily::default()),
            lookup_cache: RwLock::new(None),
            history: RwLock::new(history),
            screen_turn_listener: OnceLock::new(),
            memory_extraction: Arc::new(AtomicBool::new(false)),
            memory_revision: AtomicU64::new(0),
            memory_write: Mutex::new(memory_extract::MemoryWriteState::default()),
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

    pub fn health(&self) -> CoreResult<AppHealth> {
        let cfg = self.get_config()?;
        let asr = self
            .asr
            .read()
            .map_err(|e| CoreError::Asr(e.to_string()))?
            .engine
            .active_backend();
        let tts_engine_id = self.tts_engine()?.engine_id().to_owned();

        Ok(AppHealth {
            version: env!("CARGO_PKG_VERSION").to_string(),
            asr,
            tts_engine_id,
            tokenizer_ready: true,
            db_ready: true,
            llm_configured: !cfg.llm.api_key.trim().is_empty(),
        })
    }

    pub fn tts_engine(&self) -> CoreResult<Arc<dyn TtsEngine>> {
        Ok(self
            .tts
            .read()
            .map_err(|e| CoreError::Tts(e.to_string()))?
            .clone())
    }

    pub fn get_config(&self) -> CoreResult<AppConfig> {
        self.config
            .read()
            .map(|c| c.clone())
            .map_err(|e| CoreError::Config(e.to_string()))
    }

    pub fn update_config(&self, next: AppConfig) -> CoreResult<AppConfig> {
        self.update_config_with_asr(next, None)
    }

    pub fn update_config_with_asr(
        &self,
        next: AppConfig,
        asr: Option<Arc<dyn AsrEngine>>,
    ) -> CoreResult<AppConfig> {
        self.commit_config(next, asr, None, |_| Ok(()))
    }

    /// Prepare a new conversation namespace before persisting a character switch.
    pub fn commit_config(
        &self,
        next: AppConfig,
        asr: Option<Arc<dyn AsrEngine>>,
        tts: Option<Arc<dyn TtsEngine>>,
        persist: impl FnOnce(&AppConfig) -> CoreResult<()>,
    ) -> CoreResult<AppConfig> {
        let mut edits = self
            .memory_write
            .lock()
            .map_err(|e| CoreError::Storage(e.to_string()))?;
        let mut guard = self
            .config
            .write()
            .map_err(|e| CoreError::Config(e.to_string()))?;
        let mut history = self.history.write().unwrap_or_else(|err| err.into_inner());
        let prepared = if history.character_id != next.active_character_id {
            Some(ChatHistory::load(
                self.store.as_ref(),
                &next.active_character_id,
                next.auto_extract_memory,
                next.llm.receiver_origin(),
                now_ms(),
                false,
            )?)
        } else {
            None
        };
        if prepared.is_some() {
            self.store.list_character_memory_cards(&next.active_character_id, u32::MAX, 0)?;
        }
        let mut asr_guard = asr.as_ref().map(|_| self.asr.write()).transpose()
            .map_err(|e| CoreError::Audio(e.to_string()))?;
        let mut tts_guard = tts.as_ref().map(|_| self.tts.write()).transpose()
            .map_err(|e| CoreError::Audio(e.to_string()))?;
        persist(&next)?;
        if let (Some(route), Some(engine)) = (asr_guard.as_mut(), asr) {
            route.version = route.version.wrapping_add(1);
            route.engine = engine;
        }
        if let (Some(voice), Some(engine)) = (tts_guard.as_mut(), tts) {
            if !Arc::ptr_eq(voice, &engine) {
                voice.revoke_requests();
            }
            **voice = engine;
        }
        if let Some(prepared) = prepared {
            history.replace(prepared);
            edits.clear_episode_edits();
        } else if guard.llm.receiver_origin() != next.llm.receiver_origin() {
            history.switch_origin(next.llm.receiver_origin(), next.auto_extract_memory);
        }
        if guard.auto_extract_memory != next.auto_extract_memory {
            history
                .recent_memory_users
                .set_auto_enabled(next.auto_extract_memory);
        }
        if screen_peek::privacy_changed(&guard, &next) {
            history.peek_revision = history.peek_revision.wrapping_add(1);
        }
        if guard.screen_peek.auto_enabled != next.screen_peek.auto_enabled {
            history.auto_peek_revision = history.auto_peek_revision.wrapping_add(1);
        }
        *guard = next.clone();
        Ok(next)
    }

    pub fn test_llm_connection(&self) -> CoreResult<LlmTestResult> {
        Ok(client::test_connection(&self.get_config()?.llm))
    }

    pub fn list_provider_models(&self, req: &ListModelsRequest) -> CoreResult<ListModelsResponse> {
        let mut req = req.clone();
        if req.kind != crate::dto::ProviderModelKind::Chat {
            let main = self.get_config()?.llm;
            let (address, key) = main.provider_connection(Some(&req.base_url), Some(&req.api_key));
            (req.base_url, req.api_key) = (address.to_owned(), key.to_owned());
        }
        client::list_provider_models(&req)
    }
}
