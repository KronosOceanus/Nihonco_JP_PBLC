use nihonco_core::dto::{
    AsrResult, AsrTranscribeRequest, RubySpan, SpeakerInfo, Token, TtsRequest, TtsSynthesisResponse,
};
use nihonco_core::{ApiError, CoreError, CoreResult};
use tauri::async_runtime::spawn_blocking;
use tauri::State;

use crate::AppState;

#[tauri::command]
#[specta::specta]
pub async fn list_tts_speakers(state: State<'_, AppState>) -> Result<Vec<SpeakerInfo>, ApiError> {
    let core = state.core.clone();
    audio_worker(move || core.list_tts_speakers()).await
}

#[tauri::command]
#[specta::specta]
pub async fn preload_tts(state: State<'_, AppState>, speaker_id: u32) -> Result<(), ApiError> {
    let core = state.core.clone();
    audio_worker(move || core.preload_tts(speaker_id)).await
}

#[tauri::command]
#[specta::specta]
pub async fn synthesize_tts(
    state: State<'_, AppState>,
    req: TtsRequest,
) -> Result<TtsSynthesisResponse, ApiError> {
    let core = state.core.clone();
    audio_worker(move || core.synthesize_tts(&req)).await
}

#[tauri::command]
#[specta::specta]
pub async fn unload_idle_tts(state: State<'_, AppState>) -> Result<(), ApiError> {
    let core = state.core.clone();
    audio_worker(move || core.unload_idle_tts()).await
}

#[tauri::command]
#[specta::specta]
pub async fn transcribe_asr(
    state: State<'_, AppState>,
    req: AsrTranscribeRequest,
) -> Result<AsrResult, ApiError> {
    let core = state.core.clone();
    audio_worker(move || core.transcribe_asr(&req)).await
}

async fn audio_worker<T: Send + 'static>(
    work: impl FnOnce() -> CoreResult<T> + Send + 'static,
) -> Result<T, ApiError> {
    spawn_blocking(work)
        .await
        .map_err(|error| CoreError::Audio(format!("native audio worker failed: {error}")))?
        .map_err(ApiError::from)
}

#[tauri::command]
#[specta::specta]
pub fn tokenize_jp(state: State<'_, AppState>, text: String) -> Result<Vec<Token>, ApiError> {
    state.core.tokenize(&text).map_err(ApiError::from)
}

#[tauri::command]
#[specta::specta]
pub fn furigana_jp(state: State<'_, AppState>, text: String) -> Result<Vec<RubySpan>, ApiError> {
    state.core.furigana(&text).map_err(ApiError::from)
}
