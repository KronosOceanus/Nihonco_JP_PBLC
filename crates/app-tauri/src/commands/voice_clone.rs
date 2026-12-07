use std::path::Path;

use nihonco_audio::loopback::SystemAudioCapture;
use nihonco_audio::voice_clone::{derive_voice_prefix, inspect_sample, VoiceCloneClient};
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
    reference_japanese: Option<bool>,
) -> Result<ClonedVoiceDto, ApiError> {
    voice_clone_worker(move || {
        let kana_hint = app
            .state::<AppState>()
            .core
            .tokenize(&preferred_name)
            .ok()
            .map(|tokens| {
                tokens
                    .into_iter()
                    .map(|t| {
                        if t.reading_kana.trim().is_empty() {
                            t.surface
                        } else {
                            t.reading_kana
                        }
                    })
                    .collect::<String>()
            });
        let prefix = derive_voice_prefix(
            &preferred_name,
            kana_hint.as_deref(),
            target_model.as_deref(),
        )?;
        voice_clone_client(&app, cloud_base_url, cloud_api_key)?.create_with_reference_language(
            Path::new(&path),
            &prefix,
            target_model.as_deref(),
            reference_japanese.unwrap_or(false),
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
    target_model: Option<String>,
) -> Result<Vec<ClonedVoiceDto>, ApiError> {
    voice_clone_worker(move || {
        voice_clone_client(&app, cloud_base_url, cloud_api_key)?.list(target_model.as_deref())
    })
    .await
}

#[tauri::command]
#[specta::specta]
pub async fn delete_cloned_voice(
    app: AppHandle,
    cloud_base_url: Option<String>,
    cloud_api_key: Option<String>,
    voice_id: String,
    target_model: Option<String>,
) -> Result<(), ApiError> {
    voice_clone_worker(move || {
        voice_clone_client(&app, cloud_base_url, cloud_api_key)?
            .delete(&voice_id, target_model.as_deref())
    })
    .await
}

#[tauri::command]
#[specta::specta]
pub async fn start_system_audio_capture(app: AppHandle) -> Result<u32, ApiError> {
    voice_clone_worker(move || app.state::<SystemAudioCapture>().start()).await
}

#[tauri::command]
#[specta::specta]
pub async fn stop_system_audio_capture(
    app: AppHandle,
    session_id: u32,
) -> Result<VoiceCloneSampleDto, ApiError> {
    voice_clone_worker(move || {
        let temp_dir = app
            .path()
            .app_cache_dir()
            .map_err(|error| CoreError::Audio(format!("无法读取应用临时目录：{error}")))?
            .join("voice-clone");
        app.state::<SystemAudioCapture>()
            .stop(session_id, &temp_dir)
    })
    .await
}

#[tauri::command]
#[specta::specta]
pub async fn cancel_system_audio_capture(app: AppHandle, session_id: u32) -> Result<(), ApiError> {
    voice_clone_worker(move || app.state::<SystemAudioCapture>().cancel(session_id)).await
}

fn voice_clone_client(
    app: &AppHandle,
    cloud_base_url: Option<String>,
    cloud_api_key: Option<String>,
) -> CoreResult<VoiceCloneClient> {
    let llm = app.state::<AppState>().core.get_config()?.llm;
    let (base_url, api_key) = llm.provider_connection(cloud_base_url.as_deref(), cloud_api_key.as_deref());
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
