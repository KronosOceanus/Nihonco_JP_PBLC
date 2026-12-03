use std::path::Path;

use nihonco_audio::voice_clone::{inspect_sample, VoiceCloneClient};
use nihonco_core::dto::{ClonedVoiceDto, VoiceCloneSampleDto};
use nihonco_core::{ApiError, CoreError, CoreResult};
use tauri::{async_runtime::spawn_blocking, AppHandle, Manager};

use crate::AppState;

#[tauri::command]
#[specta::specta]
pub async fn inspect_voice_clone_sample(path: String) -> Result<VoiceCloneSampleDto, ApiError> {
    voice_clone_worker(move || inspect_sample(Path::new(&path))).await
}

#[tauri::command]
#[specta::specta]
pub async fn create_cloned_voice(
    app: AppHandle,
    cloud_base_url: Option<String>,
    cloud_api_key: Option<String>,
    path: String,
    preferred_name: String,
    target_model: Option<String>,
) -> Result<ClonedVoiceDto, ApiError> {
    voice_clone_worker(move || {
        voice_clone_client(&app, cloud_base_url, cloud_api_key)?.create(
            Path::new(&path),
            &preferred_name,
            target_model.as_deref(),
        )
    })
    .await
}

#[tauri::command]
#[specta::specta]
pub async fn list_cloned_voices(
    app: AppHandle,
    cloud_base_url: Option<String>,
    cloud_api_key: Option<String>,
) -> Result<Vec<ClonedVoiceDto>, ApiError> {
    voice_clone_worker(move || voice_clone_client(&app, cloud_base_url, cloud_api_key)?.list())
        .await
}

#[tauri::command]
#[specta::specta]
pub async fn delete_cloned_voice(
    app: AppHandle,
    cloud_base_url: Option<String>,
    cloud_api_key: Option<String>,
    voice_id: String,
) -> Result<(), ApiError> {
    voice_clone_worker(move || {
        voice_clone_client(&app, cloud_base_url, cloud_api_key)?.delete(&voice_id)
    })
    .await
}

fn voice_clone_client(
    app: &AppHandle,
    cloud_base_url: Option<String>,
    cloud_api_key: Option<String>,
) -> CoreResult<VoiceCloneClient> {
    let llm = app.state::<AppState>().core.get_config()?.llm;
    let base_url = cloud_base_url
        .as_deref()
        .map(str::trim)
        .filter(|url| !url.is_empty())
        .unwrap_or(&llm.base_url);
    let api_key = cloud_api_key
        .as_deref()
        .map(str::trim)
        .filter(|key| !key.is_empty())
        .unwrap_or(&llm.api_key);
    VoiceCloneClient::new(base_url, api_key)
}

async fn voice_clone_worker<T: Send + 'static>(
    work: impl FnOnce() -> CoreResult<T> + Send + 'static,
) -> Result<T, ApiError> {
    spawn_blocking(work)
        .await
        .map_err(|_| CoreError::Tts("声音复刻后台任务失败".into()))?
        .map_err(ApiError::from)
}
