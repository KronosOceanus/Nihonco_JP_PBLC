use nihonco_core::dto::{ChatTurnRequest, ChatTurnResponse, LlmTestResult, LookupResult};
use nihonco_core::{ApiError, CoreError, CoreResult};
use tauri::async_runtime::spawn_blocking;
use tauri::State;

use crate::AppState;

#[tauri::command]
#[specta::specta]
pub async fn run_chat_turn(
    state: State<'_, AppState>,
    req: ChatTurnRequest,
) -> Result<ChatTurnResponse, ApiError> {
    let core = state.core.clone();
    chat_worker(move || core.run_chat_turn(&req)).await
}

#[tauri::command]
#[specta::specta]
pub async fn lookup_word(
    state: State<'_, AppState>,
    query: String,
) -> Result<LookupResult, ApiError> {
    let core = state.core.clone();
    chat_worker(move || core.lookup_word(&query)).await
}

#[tauri::command]
#[specta::specta]
pub async fn test_llm_connection(state: State<'_, AppState>) -> Result<LlmTestResult, ApiError> {
    let core = state.core.clone();
    chat_worker(move || core.test_llm_connection()).await
}

#[tauri::command]
#[specta::specta]
pub fn clear_chat_history(state: State<'_, AppState>) {
    state.core.clear_chat_history();
}

async fn chat_worker<T: Send + 'static>(
    work: impl FnOnce() -> CoreResult<T> + Send + 'static,
) -> Result<T, ApiError> {
    spawn_blocking(work)
        .await
        .map_err(|error| CoreError::Llm(format!("chat worker failed: {error}")))?
        .map_err(ApiError::from)
}
