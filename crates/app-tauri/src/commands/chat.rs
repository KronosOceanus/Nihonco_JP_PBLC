use nihonco_core::dto::{
    ChatSessionSummary, ChatTurnRequest, ChatTurnResponse, ListModelsRequest, ListModelsResponse,
    LlmTestResult, LookupResult, MemoryCardInput, RecentChatTurn, TtsConfig, TtsProviderMode,
};
use nihonco_core::{ApiError, CoreError, CoreResult, CoreService};
use tauri::async_runtime::spawn_blocking;
use tauri::{AppHandle, Emitter, Manager, State};

use super::database_worker;
use super::dto::{ScenePresetDto, ScenePresets};
use crate::AppState;

#[tauri::command]
#[specta::specta]
pub async fn run_chat_turn(
    app: AppHandle,
    req: ChatTurnRequest,
    expected_generation: Option<String>,
) -> Result<ChatTurnResponse, ApiError> {
    let state = app.state::<AppState>();
    let active = state.memory_scheduler.foreground_chat();
    let core = state.core.clone();
    let epoch = state.voice_epoch();
    let preview_enabled = first_sentence_preview_enabled(&core.get_config()?.tts);
    let preview_app = app.clone();
    let admission = core.admit_chat_turn();
    check_generation(expected_generation.as_deref(), admission.generation())?;
    let (response, log) = chat_worker(move || {
        let _active = active;
        core.run_chat_with_preview(&req, admission, |request| {
            if preview_enabled {
                preview_app.state::<AppState>().preview_first_sentence(
                    &preview_app,
                    epoch,
                    request,
                );
            }
        })
    })
    .await?;
    // Diagnostics are best-effort and must stay off the chat response path.
    tauri::async_runtime::spawn(async move {
        let _ = database_worker(app, move |state| state.core.append_chat_turn_log(&log)).await;
    });
    Ok(response)
}

fn first_sentence_preview_enabled(tts: &TtsConfig) -> bool {
    tts.mode != TtsProviderMode::CloudAi || tts.cloud_split_sentences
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
pub async fn generate_persona_reading(
    state: State<'_, AppState>,
    name: String,
) -> Result<String, ApiError> {
    let core = state.core.clone();
    chat_worker(move || core.generate_persona_reading(&name)).await
}

#[tauri::command]
#[specta::specta]
pub async fn generate_character_wake_replies(
    state: State<'_, AppState>,
    persona: nihonco_core::dto::PersonaConfig,
) -> Result<Vec<String>, ApiError> {
    let core = state.core.clone();
    chat_worker(move || core.generate_character_wake_replies(&persona)).await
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
pub async fn clear_chat_history(app: AppHandle, expected_character_id: String) -> Result<String, ApiError> {
    let generation = database_worker(app.clone(), move |state| {
        let generation = state.clear_chat_and_previews(&expected_character_id)?;
        state.memory_scheduler.notify();
        Ok(generation.to_string())
    })
    .await?;
    app.emit("chat-history-cleared", &generation)
        .map_err(|_| CoreError::Storage("对话已清空，但窗口通知失败".into()))?;
    Ok(generation)
}

#[tauri::command]
#[specta::specta]
pub async fn list_recent_chat_turns(
    app: AppHandle,
    limit: Option<u32>,
    expected_character_id: String,
) -> Result<Vec<RecentChatTurn>, ApiError> {
    chat_worker(move || {
        let state = app.state::<AppState>();
        state.with_active_character(&expected_character_id, || state.core.list_recent_chat_turns(limit))
    }).await
}

#[tauri::command]
#[specta::specta]
pub async fn update_recent_chat_turn_user_text(
    app: AppHandle,
    turn_id: String,
    new_user_text: String,
    expected_character_id: String,
) -> Result<bool, ApiError> {
    database_worker(app, move |state| {
        let changed = state.with_active_character(&expected_character_id, || {
            state.core.update_recent_chat_turn_user_text(&turn_id, &new_user_text)
        })?;
        state.memory_scheduler.notify();
        Ok(changed)
    })
    .await
}

#[tauri::command]
#[specta::specta]
pub async fn delete_recent_chat_turn(app: AppHandle, turn_id: String, expected_character_id: String) -> Result<bool, ApiError> {
    database_worker(app, move |state| {
        let changed = state.with_active_character(&expected_character_id, || state.core.delete_recent_chat_turn(&turn_id))?;
        state.memory_scheduler.notify();
        Ok(changed)
    })
    .await
}

#[tauri::command]
#[specta::specta]
pub async fn get_chat_session_summary(
    app: AppHandle,
    expected_character_id: String,
) -> Result<Option<ChatSessionSummary>, ApiError> {
    chat_worker(move || {
        let state = app.state::<AppState>();
        state.with_active_character(&expected_character_id, || state.core.get_chat_session_summary())
    }).await
}

#[tauri::command]
#[specta::specta]
pub async fn upsert_memory_episode(
    app: AppHandle,
    episode: MemoryCardInput,
    expected_character_id: String,
) -> Result<String, ApiError> {
    database_worker(app, move |state| {
        state.with_active_character(&expected_character_id, || state.core.upsert_memory_episode(episode))
    }).await
}

#[tauri::command]
#[specta::specta]
pub fn get_chat_generation(state: State<'_, AppState>) -> String {
    state.core.chat_generation().to_string()
}

pub(crate) fn check_generation(expected: Option<&str>, actual: u64) -> CoreResult<()> {
    if expected.is_some_and(|s| s.parse::<u64>() != Ok(actual)) {
        return Err(CoreError::InvalidInput(
            "近期对话已清空，请重新开始。".into(),
        ));
    }
    Ok(())
}

async fn chat_worker<T: Send + 'static>(
    work: impl FnOnce() -> CoreResult<T> + Send + 'static,
) -> Result<T, ApiError> {
    spawn_blocking(work)
        .await
        .map_err(|error| CoreError::Llm(format!("chat worker failed: {error}")))?
        .map_err(ApiError::from)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn disabling_cloud_splitting_skips_first_sentence_previews() {
        let mut tts = TtsConfig {
            mode: TtsProviderMode::CloudAi,
            ..TtsConfig::default()
        };
        assert!(!first_sentence_preview_enabled(&tts));
        tts.cloud_split_sentences = true;
        assert!(first_sentence_preview_enabled(&tts));
        tts.mode = TtsProviderMode::VoicevoxBuiltin;
        tts.cloud_split_sentences = false;
        assert!(first_sentence_preview_enabled(&tts));
    }
}
