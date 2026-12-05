use std::collections::BTreeMap;
use std::path::Path;

use nihonco_core::dto::{AppConfig, AvatarMode};
use nihonco_core::{ApiError, CoreError, CoreResult};
use specta::Type;
use tauri::ipc::{InvokeResponseBody, IpcResponse};
use tauri::{AppHandle, Emitter, Manager};

use crate::{live2d::Model, window, AppState};

#[derive(Type)]
pub struct Live2dModelDto {
    id: String,
    name: String,
    path: String,
}

#[derive(Type)]
#[specta(transparent)]
pub struct Live2dModels(Vec<Live2dModelDto>);

impl IpcResponse for Live2dModels {
    fn body(self) -> tauri::Result<InvokeResponseBody> {
        self.0
            .into_iter()
            .map(|model| {
                BTreeMap::from([("id", model.id), ("name", model.name), ("path", model.path)])
            })
            .collect::<Vec<_>>()
            .body()
    }
}

#[tauri::command]
#[specta::specta]
pub async fn import_live2d_core(
    app: AppHandle,
    source_path: String,
) -> Result<AppConfig, ApiError> {
    avatar_worker(app, move |state| {
        install_core(state, Path::new(&source_path))
    })
    .await
}

#[tauri::command]
#[specta::specta]
pub async fn import_live2d_model(
    app: AppHandle,
    source_path: String,
) -> Result<AppConfig, ApiError> {
    avatar_worker(app, move |state| {
        state
            .live2d
            .import_model(Path::new(&source_path), |model| activate(state, model))
    })
    .await
}

#[tauri::command]
#[specta::specta]
pub async fn list_live2d_models(app: AppHandle) -> Result<Live2dModels, ApiError> {
    worker(app, |app| {
        let models = app.state::<AppState>().live2d.list()?;
        Ok(Live2dModels(
            models
                .into_iter()
                .map(|model| Live2dModelDto {
                    id: model.id,
                    name: model.name,
                    path: model.path.to_string_lossy().into_owned(),
                })
                .collect(),
        ))
    })
    .await
}

#[tauri::command]
#[specta::specta]
pub async fn select_live2d_model(
    app: AppHandle,
    id: Option<String>,
) -> Result<AppConfig, ApiError> {
    avatar_worker(app, move |state| match id {
        Some(id) => state.live2d.select(&id, |model| activate(state, model)),
        None => state.edit_avatar(|avatar| {
            avatar.mode = AvatarMode::Sprite;
            if avatar.cubism_core_path.is_none() {
                avatar.live2d_model_path = None;
            }
        }),
    })
    .await
}

#[tauri::command]
#[specta::specta]
pub async fn delete_live2d_model(app: AppHandle, id: String) -> Result<AppConfig, ApiError> {
    avatar_worker(app, move |state| {
        state.live2d.delete(&id, |model| {
            state.edit_avatar(|avatar| {
                if avatar.live2d_model_path.as_deref().map(Path::new) == Some(model.path.as_path())
                {
                    avatar.mode = AvatarMode::Sprite;
                    avatar.live2d_model_path = None;
                }
            })
        })
    })
    .await
}

pub(super) fn install_core(state: &AppState, source: &Path) -> CoreResult<AppConfig> {
    state.live2d.import_core(source, |path| {
        state.edit_avatar(|avatar| {
            if avatar.cubism_core_path.is_none() && avatar.live2d_model_path.is_some() {
                avatar.mode = AvatarMode::Live2d;
            }
            avatar.cubism_core_path = Some(path.to_string_lossy().into_owned());
        })
    })
}

fn activate(state: &AppState, model: &Model) -> CoreResult<AppConfig> {
    state.edit_avatar(|avatar| {
        avatar.live2d_model_path = Some(model.path.to_string_lossy().into_owned());
        if avatar.cubism_core_path.is_some() {
            avatar.mode = AvatarMode::Live2d;
        }
    })
}

async fn avatar_worker(
    app: AppHandle,
    work: impl FnOnce(&AppState) -> CoreResult<AppConfig> + Send + 'static,
) -> Result<AppConfig, ApiError> {
    worker(app, move |app| {
        let config = work(&app.state::<AppState>())?;
        if let Err(error) = app.emit_to("pet", window::PET_CONFIG_UPDATED, ()) {
            eprintln!("无法通知桌宠更新 Live2D 形象：{error}");
        }
        Ok(config)
    })
    .await
}

async fn worker<T: Send + 'static>(
    app: AppHandle,
    work: impl FnOnce(&AppHandle) -> CoreResult<T> + Send + 'static,
) -> Result<T, ApiError> {
    Ok(tauri::async_runtime::spawn_blocking(move || work(&app))
        .await
        .map_err(|error| CoreError::Config(format!("Live2D 操作失败：{error}")))??)
}
