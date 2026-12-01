use std::time::{Duration, Instant};

use nihonco_core::assets::{self, AssetDefinition, DownloadOptions};
use nihonco_core::dto::{AssetKind, AssetManifestItem, LogEntry, V1ImportRequest, V1ImportSummary};
use nihonco_core::{ApiError, CoreError, CoreResult};
use tauri::async_runtime::spawn_blocking;
use tauri::{AppHandle, Emitter, Manager, State};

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
    let definition = asset_definition(&asset_id)?;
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
    asset_worker(move || {
        let mut definition = definition;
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
pub fn cancel_asset_download(
    state: State<'_, AppState>,
    asset_id: String,
) -> Result<bool, ApiError> {
    Ok(state.cancel_download(&asset_id)?)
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
        let destination = app.state::<AppState>().asset_destination(kind);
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
            None
        }
        Err(error) => Some(error.to_string()),
    }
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
pub fn import_v1_data(
    state: State<'_, AppState>,
    req: V1ImportRequest,
) -> Result<V1ImportSummary, ApiError> {
    state.core.import_v1_data(&req).map_err(ApiError::from)
}

#[tauri::command]
#[specta::specta]
pub fn list_recent_logs(state: State<'_, AppState>, limit: u32) -> Result<Vec<LogEntry>, ApiError> {
    state.core.list_recent_logs(limit).map_err(ApiError::from)
}
