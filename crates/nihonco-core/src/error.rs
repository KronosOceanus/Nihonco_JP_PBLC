use serde::{Deserialize, Serialize};
use thiserror::Error;

/// Unified error type for `nihonco-core` and engine trait implementations.
///
/// Designed to be 100% platform-agnostic (no Tauri / Windows / OS UI types).
#[derive(Debug, Error)]
pub enum CoreError {
    #[error("configuration error: {0}")]
    Config(String),

    #[error("storage error: {0}")]
    Storage(String),

    #[error("audio engine error: {0}")]
    Audio(String),

    #[error("ASR error: {0}")]
    Asr(String),

    #[error("TTS error: {0}")]
    Tts(String),

    #[error("配音引擎正在启动或预热声线中，请稍候片刻再试。")]
    TtsStarting,

    #[error("tokenizer error: {0}")]
    Tokenizer(String),

    #[error("LLM error: {0}")]
    Llm(String),

    #[error("asset download or verification error: {0}")]
    Asset(String),

    #[error("{0}")]
    AssetNetwork(String),

    #[error("invalid input: {0}")]
    InvalidInput(String),

    #[error("记忆档案已更新，请核对最新内容后重试。")]
    MemoryProfileConflict,

    #[error("not found: {0}")]
    NotFound(String),

    #[error("not implemented: {0}")]
    NotImplemented(String),

    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),

    #[error("serialization error: {0}")]
    Serde(#[from] serde_json::Error),
}

pub type CoreResult<T> = Result<T, CoreError>;

/// Serializable error payload returned across IPC boundaries.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[serde(rename_all = "camelCase")]
pub struct ApiError {
    pub code: String,
    pub message: String,
}

impl From<CoreError> for ApiError {
    fn from(err: CoreError) -> Self {
        let code = match &err {
            CoreError::Config(_) => "CONFIG_ERROR",
            CoreError::Storage(_) => "STORAGE_ERROR",
            CoreError::Audio(_) => "AUDIO_ERROR",
            CoreError::Asr(_) => "ASR_ERROR",
            CoreError::Tts(_) => "TTS_ERROR",
            CoreError::TtsStarting => "TTS_STARTING",
            CoreError::Tokenizer(_) => "TOKENIZER_ERROR",
            CoreError::Llm(_) => "LLM_ERROR",
            CoreError::Asset(_) | CoreError::AssetNetwork(_) => "ASSET_ERROR",
            CoreError::InvalidInput(_) => "INVALID_INPUT",
            CoreError::MemoryProfileConflict => "MEMORY_PROFILE_CONFLICT",
            CoreError::NotFound(_) => "NOT_FOUND",
            CoreError::NotImplemented(_) => "NOT_IMPLEMENTED",
            CoreError::Io(_) => "IO_ERROR",
            CoreError::Serde(_) => "SERDE_ERROR",
        };
        Self {
            code: code.to_string(),
            message: err.to_string(),
        }
    }
}
