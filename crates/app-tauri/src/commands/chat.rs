use nihonco_core::dto::{ChatTurnRequest, ChatTurnResponse, LlmTestResult, LookupResult};
use nihonco_core::ApiError;
use tauri::State;

use crate::AppState;

#[tauri::command]
#[specta::specta]
pub fn run_chat_turn(
    state: State<'_, AppState>,
    req: ChatTurnRequest,
) -> Result<ChatTurnResponse, ApiError> {
    state.core.run_chat_turn(&req).map_err(ApiError::from)
}

#[tauri::command]
#[specta::specta]
pub fn lookup_word(state: State<'_, AppState>, query: String) -> Result<LookupResult, ApiError> {
    state.core.lookup_word(&query).map_err(ApiError::from)
}

#[tauri::command]
#[specta::specta]
pub fn test_llm_connection(state: State<'_, AppState>) -> Result<LlmTestResult, ApiError> {
    state.core.test_llm_connection().map_err(ApiError::from)
}
