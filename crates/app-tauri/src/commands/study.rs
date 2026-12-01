use nihonco_core::dto::{
    MemoryEpisode, MemoryProfile, PatternAnswerRequest, PatternAnswerResult, PatternDailyBatch,
    VocabAnswerRequest, VocabAnswerResult, VocabDailyBatch,
};
use nihonco_core::ApiError;
use tauri::State;

use crate::AppState;

#[tauri::command]
#[specta::specta]
pub fn get_vocab_daily_batch(state: State<'_, AppState>) -> Result<VocabDailyBatch, ApiError> {
    state.core.get_vocab_daily_batch().map_err(ApiError::from)
}

#[tauri::command]
#[specta::specta]
pub fn submit_vocab_answer(
    state: State<'_, AppState>,
    req: VocabAnswerRequest,
) -> Result<VocabAnswerResult, ApiError> {
    state.core.submit_vocab_answer(&req).map_err(ApiError::from)
}

#[tauri::command]
#[specta::specta]
pub fn get_pattern_daily_batch(state: State<'_, AppState>) -> Result<PatternDailyBatch, ApiError> {
    state.core.get_pattern_daily_batch().map_err(ApiError::from)
}

#[tauri::command]
#[specta::specta]
pub fn submit_pattern_answer(
    state: State<'_, AppState>,
    req: PatternAnswerRequest,
) -> Result<PatternAnswerResult, ApiError> {
    state
        .core
        .submit_pattern_answer(&req)
        .map_err(ApiError::from)
}

#[tauri::command]
#[specta::specta]
pub fn get_memory_profile(state: State<'_, AppState>) -> Result<MemoryProfile, ApiError> {
    state.core.get_memory_profile().map_err(ApiError::from)
}

#[tauri::command]
#[specta::specta]
pub fn save_memory_profile(
    state: State<'_, AppState>,
    profile: MemoryProfile,
) -> Result<(), ApiError> {
    state
        .core
        .save_memory_profile(&profile)
        .map_err(ApiError::from)
}

#[tauri::command]
#[specta::specta]
pub fn list_memory_episodes(
    state: State<'_, AppState>,
    limit: u32,
) -> Result<Vec<MemoryEpisode>, ApiError> {
    state
        .core
        .list_memory_episodes(limit)
        .map_err(ApiError::from)
}
