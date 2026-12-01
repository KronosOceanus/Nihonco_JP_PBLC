use nihonco_core::dto::{AppConfig, AppHealth};
use nihonco_core::ApiError;
use tauri::{AppHandle, State};

use crate::{window, AppState};

#[tauri::command]
#[specta::specta]
pub fn get_app_health(state: State<'_, AppState>) -> Result<AppHealth, ApiError> {
    state.core.health().map_err(ApiError::from)
}

#[tauri::command]
#[specta::specta]
pub fn get_config(state: State<'_, AppState>) -> Result<AppConfig, ApiError> {
    state.core.get_config().map_err(ApiError::from)
}

#[tauri::command]
#[specta::specta]
pub fn update_config(
    state: State<'_, AppState>,
    config: AppConfig,
) -> Result<AppConfig, ApiError> {
    state.core.update_config(config).map_err(ApiError::from)
}

#[tauri::command]
#[specta::specta]
pub fn open_settings_window(app: AppHandle) -> Result<(), ApiError> {
    window::show_settings(&app).map_err(|message| ApiError {
        code: "WINDOW_ERROR".to_string(),
        message,
    })
}

#[tauri::command]
#[specta::specta]
pub fn set_pet_click_through(app: AppHandle, ignore: bool) -> Result<(), ApiError> {
    window::set_pet_ignore_cursor(&app, ignore).map_err(|message| ApiError {
        code: "WINDOW_ERROR".to_string(),
        message,
    })
}
