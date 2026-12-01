use nihonco_core::dto::{AssetManifestItem, LogEntry, V1ImportRequest, V1ImportSummary};
use nihonco_core::ApiError;
use tauri::State;

use crate::AppState;

#[tauri::command]
#[specta::specta]
pub fn list_asset_manifest(state: State<'_, AppState>) -> Result<Vec<AssetManifestItem>, ApiError> {
    state.core.list_asset_manifest().map_err(ApiError::from)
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
pub fn list_recent_logs(
    state: State<'_, AppState>,
    limit: u32,
) -> Result<Vec<LogEntry>, ApiError> {
    state.core.list_recent_logs(limit).map_err(ApiError::from)
}
