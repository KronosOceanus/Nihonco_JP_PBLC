use nihonco_core::dto::{
    ChatTurnRequest, ChatTurnResponse, ListModelsRequest, ListModelsResponse, LlmTestResult,
    LookupResult,
};
use nihonco_core::{ApiError, CoreError, CoreResult, CoreService};
use tauri::async_runtime::spawn_blocking;
use tauri::{AppHandle, Manager, State};

use super::database_worker;
use super::dto::{ScenePresetDto, ScenePresets};
use crate::AppState;

#[tauri::command]
#[specta::specta]
pub async fn run_chat_turn(
    app: AppHandle,
    req: ChatTurnRequest,
) -> Result<ChatTurnResponse, ApiError> {
    let state = app.state::<AppState>();
    let active = state.memory_scheduler.foreground_chat();
    let core = state.core.clone();
    let admission = core.admit_chat_turn();
    let (response, log) = chat_worker(move || {
        let _active = active;
        core.run_admitted_chat_turn(&req, admission)
    })
    .await?;
    // Diagnostics are best-effort and must stay off the chat response path.
    tauri::async_runtime::spawn(async move {
        let _ = database_worker(app, move |state| state.core.append_chat_turn_log(&log)).await;
    });
    Ok(response)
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
pub async fn enrich_word(app: AppHandle, query: String) -> Result<LookupResult, ApiError> {
    let core = app.state::<AppState>().core.clone();
    let update = chat_worker(move || core.generate_word_enrichment(&query)).await?;
    database_worker(app, move |state| state.core.apply_word_enrichment(update)).await
}

#[tauri::command]
#[specta::specta]
pub fn list_scenes(state: State<'_, AppState>) -> ScenePresets {
    ScenePresets(
        state
            .core
            .list_scenes()
            .iter()
            .map(|scene| ScenePresetDto {
                id: scene.id.into(),
                titleJa: scene.title_ja.into(),
                titleZh: scene.title_zh.into(),
                descriptionZh: scene.description_zh.into(),
                openingJa: scene.opening_ja.into(),
                openingZh: scene.opening_zh.into(),
            })
            .collect(),
    )
}

#[tauri::command]
#[specta::specta]
pub fn get_active_scene(state: State<'_, AppState>) -> Option<String> {
    active_scene(&state.core)
}

#[tauri::command]
#[specta::specta]
pub fn set_active_scene(
    state: State<'_, AppState>,
    scene_id: Option<String>,
) -> Result<Option<String>, ApiError> {
    select_scene(&state.core, scene_id).map_err(ApiError::from)
}

fn active_scene(core: &CoreService) -> Option<String> {
    core.active_scene().map(|scene| scene.id.to_string())
}

pub(crate) fn select_scene(
    core: &CoreService,
    scene_id: Option<String>,
) -> CoreResult<Option<String>> {
    core.set_active_scene(scene_id)?;
    Ok(active_scene(core))
}

#[tauri::command]
#[specta::specta]
pub async fn test_llm_connection(state: State<'_, AppState>) -> Result<LlmTestResult, ApiError> {
    let core = state.core.clone();
    chat_worker(move || core.test_llm_connection()).await
}

#[tauri::command]
#[specta::specta]
pub async fn list_provider_models(
    state: State<'_, AppState>,
    req: ListModelsRequest,
) -> Result<ListModelsResponse, ApiError> {
    let core = state.core.clone();
    chat_worker(move || core.list_provider_models(&req)).await
}

#[tauri::command]
#[specta::specta]
pub async fn clear_chat_history(app: AppHandle) -> Result<(), ApiError> {
    database_worker(app, |state| {
        state.core.clear_chat_history()?;
        state.memory_scheduler.notify();
        Ok(())
    })
    .await
}

async fn chat_worker<T: Send + 'static>(
    work: impl FnOnce() -> CoreResult<T> + Send + 'static,
) -> Result<T, ApiError> {
    spawn_blocking(work)
        .await
        .map_err(|error| CoreError::Llm(format!("chat worker failed: {error}")))?
        .map_err(ApiError::from)
}
