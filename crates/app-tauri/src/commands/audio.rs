use nihonco_core::dto::{
    AsrResult, AsrTranscribeRequest, RubySpan, SpeakerInfo, Token, TtsRequest, TtsSynthesisResponse,
};
use nihonco_core::ApiError;
use tauri::State;

use crate::AppState;

#[tauri::command]
#[specta::specta]
pub fn list_tts_speakers(state: State<'_, AppState>) -> Result<Vec<SpeakerInfo>, ApiError> {
    state.core.list_tts_speakers().map_err(ApiError::from)
}

#[tauri::command]
#[specta::specta]
pub fn synthesize_tts(
    state: State<'_, AppState>,
    req: TtsRequest,
) -> Result<TtsSynthesisResponse, ApiError> {
    state.core.synthesize_tts(&req).map_err(ApiError::from)
}

#[tauri::command]
#[specta::specta]
pub fn unload_idle_tts(state: State<'_, AppState>) -> Result<(), ApiError> {
    state.core.unload_idle_tts().map_err(ApiError::from)
}

#[tauri::command]
#[specta::specta]
pub fn transcribe_asr(
    state: State<'_, AppState>,
    req: AsrTranscribeRequest,
) -> Result<AsrResult, ApiError> {
    state.core.transcribe_asr(&req).map_err(ApiError::from)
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
