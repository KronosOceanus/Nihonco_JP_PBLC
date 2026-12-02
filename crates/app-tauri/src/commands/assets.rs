use std::path::Path;
use std::time::{Duration, Instant};

use nihonco_core::assets::{self, AssetDefinition, DownloadOptions};
use nihonco_core::dto::{
    AssetKind, AssetManifestItem, AssetPathsDto, LogEntry, V1ImportRequest, V1ImportSummary,
};
use nihonco_core::{ApiError, CoreError, CoreResult};
use tauri::async_runtime::spawn_blocking;
use tauri::{AppHandle, Emitter, Manager, State};

use super::{database_worker, dto::CacheClearSummaryDto};
use crate::{window, AppState};

const ASSET_DOWNLOAD_PROGRESS: &str = "asset-download-progress";

#[tauri::command]
#[specta::specta]
pub async fn list_asset_manifest(app: AppHandle) -> Result<Vec<AssetManifestItem>, ApiError> {
    asset_worker(move || app.state::<AppState>().scan_asset_manifest()).await
}

#[tauri::command]
#[specta::specta]
pub async fn download_asset(
    app: AppHandle,
    asset_id: String,
    terms_accepted: bool,
) -> Result<Option<String>, ApiError> {
    asset_worker(move || {
        let mut definition = asset_definition(&asset_id)?;
        let state = app.state::<AppState>();
        let kind = definition.manifest.kind;
        let network = state.core.get_config()?.network;
        let options = DownloadOptions {
            destination_dir: state.asset_destination(kind),
            http_proxy: network.http_proxy,
            github_proxy_prefix: network.github_proxy_prefix,
            terms_accepted,
        };
        let download = state.begin_download(asset_id)?;
        if kind == AssetKind::WhisperModel && !network.prefer_hf_mirror {
            definition.sources.reverse();
        }
        let mut last_progress = None::<Instant>;
        assets::download_asset(&definition, &options, &download.cancelled, |event| {
            if event.stage != "downloading"
                || last_progress.is_none_or(|last| last.elapsed() >= Duration::from_millis(100))
            {
                last_progress = Some(Instant::now());
                let _ = app.emit(ASSET_DOWNLOAD_PROGRESS, event);
            }
        })?;
        Ok(reload_engine(&app, kind))
    })
    .await
}

#[tauri::command]
#[specta::specta]
pub async fn cancel_asset_download(app: AppHandle, asset_id: String) -> Result<bool, ApiError> {
    asset_worker(move || app.state::<AppState>().cancel_download(&asset_id)).await
}

#[tauri::command]
#[specta::specta]
pub async fn import_local_asset(
    app: AppHandle,
    asset_id: String,
    source_path: String,
) -> Result<Option<String>, ApiError> {
    let definition = asset_definition(&asset_id)?;
    let kind = definition.manifest.kind;
    asset_worker(move || {
        let state = app.state::<AppState>();
        let _import = state.begin_asset_import(asset_id)?;
        let destination = state.asset_destination(kind);
        assets::import_local_asset(source_path, &definition, destination)?;
        Ok(reload_engine(&app, kind))
    })
    .await
}

fn asset_definition(id: &str) -> CoreResult<AssetDefinition> {
    assets::builtin_asset_definitions()
        .into_iter()
        .find(|definition| definition.manifest.id == id)
        .ok_or_else(|| CoreError::Asset(format!("未知资源：{id}")))
}

fn reload_engine(app: &AppHandle, kind: AssetKind) -> Option<String> {
    match app.state::<AppState>().reload_asset_engine(kind) {
        Ok(()) => {
            let _ = app.emit_to("pet", window::PET_CONFIG_UPDATED, ());
            if kind == AssetKind::VoicevoxVvm {
                let _ = app.emit_to("settings", "voicevox-catalog-updated", ());
            }
            if kind == AssetKind::WhisperModel {
                let _ = app.emit_to("pet", crate::runtime::ASR_ENGINE_UPDATED, ());
                let _ = app.emit_to("settings", crate::runtime::ASR_ENGINE_UPDATED, ());
            }
            None
        }
        Err(error) => Some(error.to_string()),
    }
}

#[tauri::command]
#[specta::specta]
pub async fn get_asset_paths(app: AppHandle) -> Result<AssetPathsDto, ApiError> {
    asset_worker(move || Ok(app.state::<AppState>().asset_paths())).await
}

#[tauri::command]
#[specta::specta]
pub async fn open_models_dir(app: AppHandle, subdir: Option<String>) -> Result<(), ApiError> {
    asset_worker(move || app.state::<AppState>().open_models_dir(subdir.as_deref())).await
}

async fn asset_worker<T: Send + 'static>(
    work: impl FnOnce() -> CoreResult<T> + Send + 'static,
) -> Result<T, ApiError> {
    Ok(spawn_blocking(work)
        .await
        .map_err(|error| CoreError::Asset(format!("asset worker failed: {error}")))??)
}

#[tauri::command]
#[specta::specta]
pub async fn import_v1_data(
    app: AppHandle,
    mut req: V1ImportRequest,
) -> Result<V1ImportSummary, ApiError> {
    database_worker(app, move |state| {
        #[cfg(windows)]
        if let Some(relative) = req.v1_data_dir.strip_prefix(r"%APPDATA%\") {
            let roaming = std::env::var_os("APPDATA")
                .ok_or_else(|| CoreError::Config("找不到 APPDATA 目录".into()))?;
            req.v1_data_dir = Path::new(&roaming)
                .join(relative)
                .to_string_lossy()
                .into_owned();
        }
        state.core.import_v1_data(&req)
    })
    .await
}

#[tauri::command]
#[specta::specta]
pub async fn list_recent_logs(
    state: State<'_, AppState>,
    limit: u32,
) -> Result<Vec<LogEntry>, ApiError> {
    let core = state.core.clone();
    asset_worker(move || core.list_recent_logs(limit)).await
}

#[tauri::command]
#[specta::specta]
pub async fn open_data_dir(app: AppHandle) -> Result<(), ApiError> {
    asset_worker(move || app.state::<AppState>().open_data_dir()).await
}

#[tauri::command]
#[specta::specta]
pub async fn clear_app_cache(app: AppHandle) -> Result<CacheClearSummaryDto, ApiError> {
    database_worker(app, AppState::clear_app_cache).await
}

#[tauri::command]
#[specta::specta]
pub async fn export_data_backup(app: AppHandle, target_dir: String) -> Result<String, ApiError> {
    asset_worker(move || {
        let path = app
            .state::<AppState>()
            .export_data_backup(Path::new(target_dir.trim()))?;
        Ok(path.to_string_lossy().into_owned())
    })
    .await
}
