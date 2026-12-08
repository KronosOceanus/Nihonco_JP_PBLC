use nihonco_core::dto::{
    MemoryProfile, PatternAnswerRequest, PatternAnswerResult, PatternDailyBatch,
    PatternEntry, VocabAnswerRequest, VocabAnswerResult, VocabDailyBatch, VocabDrillMode,
};
use nihonco_core::traits::StudyStore;
use nihonco_core::{ApiError, CoreError, CoreResult};
use tauri::{async_runtime::spawn_blocking, AppHandle, Manager, State};

use super::database_worker;
use super::dto::WordbookPageDto;
use crate::AppState;

#[tauri::command]
#[specta::specta]
pub async fn get_vocab_daily_batch(
    state: State<'_, AppState>,
    drill_mode: Option<VocabDrillMode>,
    no_speaking_mode: Option<bool>,
) -> Result<VocabDailyBatch, ApiError> {
    let core = state.core.clone();
    study_worker(move || core.get_vocab_daily_batch_with_options(drill_mode, no_speaking_mode))
        .await
}

#[tauri::command]
#[specta::specta]
pub async fn submit_vocab_answer(
    app: AppHandle,
    req: VocabAnswerRequest,
) -> Result<VocabAnswerResult, ApiError> {
    database_worker(app, move |state| state.core.submit_vocab_answer(&req)).await
}

#[tauri::command]
#[specta::specta]
pub async fn advance_vocab_day(
    state: State<'_, AppState>,
    drill_mode: Option<VocabDrillMode>,
    no_speaking_mode: Option<bool>,
) -> Result<VocabDailyBatch, ApiError> {
    let core = state.core.clone();
    study_worker(move || core.advance_vocab_day(drill_mode, no_speaking_mode)).await
}

#[tauri::command]
#[specta::specta]
pub async fn get_pattern_daily_batch(
    state: State<'_, AppState>,
) -> Result<PatternDailyBatch, ApiError> {
    let core = state.core.clone();
    study_worker(move || core.get_pattern_daily_batch()).await
}

#[tauri::command]
#[specta::specta]
pub async fn submit_pattern_answer(
    app: AppHandle,
    req: PatternAnswerRequest,
) -> Result<PatternAnswerResult, ApiError> {
    let core = app.state::<AppState>().core.clone();
    let result = study_worker(move || core.generate_pattern_answer(&req)).await?;
    database_worker(app, move |state| state.core.apply_pattern_answer(result)).await
}

#[tauri::command]
#[specta::specta]
pub async fn get_memory_profile(state: State<'_, AppState>) -> Result<MemoryProfile, ApiError> {
    let core = state.core.clone();
    study_worker(move || core.get_memory_profile()).await
}

#[tauri::command]
#[specta::specta]
pub async fn save_memory_profile(
    app: AppHandle,
    profile: MemoryProfile,
    expected_updated_at_ms: f64,
) -> Result<(), ApiError> {
    // Profile revisions travel over IPC as JavaScript numbers.
    if expected_updated_at_ms.fract() != 0.0
        || !(0.0..=9_007_199_254_740_991.0).contains(&expected_updated_at_ms)
    {
        return Err(CoreError::InvalidInput("invalid memory profile revision".into()).into());
    }
    database_worker(app, move |state| {
        state.core.save_memory_profile_if_current(&profile, expected_updated_at_ms as i64)
    })
    .await
}

#[tauri::command]
#[specta::specta]
pub async fn list_memory_episodes_page(
    app: AppHandle,
    limit: u32,
    offset: u32,
    expected_character_id: String,
) -> Result<nihonco_core::dto::MemoryEpisodePage, ApiError> {
    study_worker(move || {
        let state = app.state::<AppState>();
        state.with_active_character(&expected_character_id, || state.core.list_memory_episodes_page(limit, offset))
    }).await
}

#[tauri::command]
#[specta::specta]
pub async fn delete_memory_episode(app: AppHandle, id: String, expected_character_id: String) -> Result<bool, ApiError> {
    database_worker(app, move |state| {
        state.with_active_character(&expected_character_id, || state.core.delete_memory_episode(&id))
    }).await
}

#[tauri::command]
#[specta::specta]
pub async fn extract_memory_from_recent(app: AppHandle, expected_character_id: String) -> Result<(), ApiError> {
    let state = app.state::<AppState>();
    let batch = state.with_active_character(&expected_character_id, || Ok(state.core.capture_manual_memory_batch()))?;
    state.memory_scheduler.extract_manually(&app, batch).await
}

#[tauri::command]
#[specta::specta]
pub async fn list_wordbook(
    app: AppHandle,
    limit: u32,
    offset: u32,
) -> Result<WordbookPageDto, ApiError> {
    use tauri::Manager;

    study_worker(move || app.state::<AppState>().wordbook_page(limit, offset)).await
}

#[tauri::command]
#[specta::specta]
pub async fn delete_wordbook_entry(app: AppHandle, word: String) -> Result<bool, ApiError> {
    database_worker(app, move |state| state.store.delete_word(&word)).await
}

#[tauri::command]
#[specta::specta]
pub async fn list_pattern_progress(
    state: State<'_, AppState>,
    limit: u32,
    offset: u32,
) -> Result<Vec<PatternEntry>, ApiError> {
    let store = state.store.clone();
    study_worker(move || store.list_patterns(limit, offset)).await
}

async fn study_worker<T: Send + 'static>(
    work: impl FnOnce() -> CoreResult<T> + Send + 'static,
) -> Result<T, ApiError> {
    Ok(spawn_blocking(work)
        .await
        .map_err(|error| CoreError::Storage(format!("study worker failed: {error}")))??)
}
