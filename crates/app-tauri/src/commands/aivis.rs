use std::path::{Path, PathBuf};

use nihonco_core::dto::AivisConfig;
use nihonco_core::{ApiError, CoreError, CoreResult};
use serde::Serialize;
use tauri::{async_runtime::spawn_blocking, AppHandle, Emitter, Manager, State};
use tauri_plugin_dialog::DialogExt;
use tauri_plugin_opener::OpenerExt;

use crate::aivis_runtime::{self, AivisStatus};
use crate::{runtime::open_external_tts, AppState};

#[tauri::command]
#[specta::specta]
pub(crate) fn get_aivis_status(state: State<'_, AppState>) -> AivisStatus {
    state.aivis.status()
}

#[tauri::command]
#[specta::specta]
pub(crate) async fn start_aivis_engine(
    app: AppHandle,
    config: AivisConfig,
) -> Result<AivisStatus, ApiError> {
    worker(move || Ok(app.state::<AppState>().aivis.start(&config))).await
}

#[tauri::command]
#[specta::specta]
pub(crate) async fn stop_aivis_engine(app: AppHandle) -> Result<AivisStatus, ApiError> {
    worker(move || Ok(app.state::<AppState>().aivis.stop())).await
}

#[tauri::command]
#[specta::specta]
pub(crate) async fn pick_aivis_engine_directory(
    app: AppHandle,
) -> Result<Option<String>, ApiError> {
    worker(move || {
        let selected = app
            .dialog()
            .file()
            .set_title("选择 AivisSpeech 便携版目录")
            .blocking_pick_folder();
        selected
            .map(|selected| {
                let path = selected
                    .into_path()
                    .map_err(|error| CoreError::InvalidInput(error.to_string()))?;
                let directory = aivis_runtime::engine_directory(&path)?;
                Ok(directory.to_string_lossy().into_owned())
            })
            .transpose()
    })
    .await
}

#[derive(Serialize, specta::Type)]
#[serde(rename_all = "camelCase")]
pub(crate) enum AivmxImport {
    Cancelled,
    Installed,
    Preinstalled,
}

#[tauri::command]
#[specta::specta]
pub(crate) async fn import_aivmx(
    app: AppHandle,
    external_url: String,
    path: Option<String>,
) -> Result<AivmxImport, ApiError> {
    worker(move || {
        let path = match path {
            Some(path) => PathBuf::from(path),
            None => {
                let selected = app
                    .dialog()
                    .file()
                    .set_title("选择 AivisSpeech 声线模型")
                    .add_filter("AivisSpeech 声线", &["aivmx"])
                    .blocking_pick_file();
                let Some(selected) = selected else {
                    return Ok(AivmxImport::Cancelled);
                };
                selected
                    .into_path()
                    .map_err(|error| CoreError::InvalidInput(error.to_string()))?
            }
        };
        if aivis_runtime::local_endpoint_port(&external_url).is_some() {
            let client = open_external_tts(&external_url)?;
            if client.probe_version().is_ok() {
                client.install_aivmx(Path::new(&path))?;
                return Ok(AivmxImport::Installed);
            }
        }
        if !cfg!(windows) {
            return Err(CoreError::InvalidInput(
                "离线预置 AivisSpeech 声线需要 Windows".into(),
            ));
        }
        let roaming_data = app
            .path()
            .data_dir()
            .map_err(|error| CoreError::Asset(error.to_string()))?;
        aivis_runtime::preinstall_aivmx(&roaming_data, &path)?;
        Ok(AivmxImport::Preinstalled)
    })
    .await
}

#[tauri::command]
#[specta::specta]
pub(crate) async fn download_aivis_engine(app: AppHandle) -> Result<String, ApiError> {
    let root = app
        .path()
        .app_data_dir()
        .map_err(|error| CoreError::Asset(error.to_string()))?
        .join("aivis-engine");
    let state = app.state::<AppState>();
    let network = state.core.get_config()?.network;
    let directory = state
        .aivis
        .download(&root, network, |progress| {
            let _ = app.emit("aivis-download-progress", progress);
        })
        .await?;
    Ok(directory.to_string_lossy().into_owned())
}

#[tauri::command]
#[specta::specta]
pub(crate) fn cancel_aivis_download(state: State<'_, AppState>) {
    state.aivis.cancel_download();
}

#[tauri::command]
#[specta::specta]
pub(crate) fn open_aivis_website(app: AppHandle, releases: bool) -> Result<(), ApiError> {
    let url = if releases {
        aivis_runtime::RELEASES
    } else {
        aivis_runtime::WEBSITE
    };
    app.opener()
        .open_url(url, None::<&str>)
        .map_err(|error| CoreError::Asset(error.to_string()).into())
}

async fn worker<T: Send + 'static>(
    work: impl FnOnce() -> CoreResult<T> + Send + 'static,
) -> Result<T, ApiError> {
    Ok(spawn_blocking(work)
        .await
        .map_err(|error| CoreError::Tts(format!("AivisSpeech worker failed: {error}")))??)
}
