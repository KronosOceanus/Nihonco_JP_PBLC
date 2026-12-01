use nihonco_core::dto::{AppConfig, AppHealth};
use nihonco_core::ApiError;
use tauri::{AppHandle, State};

use crate::{window, AppState};

#[tauri::command]
#[specta::specta]
pub fn get_app_health(state: State<'_, AppState>) -> Result<AppHealth, ApiError> {
    state.health().map_err(ApiError::from)
}

#[tauri::command]
#[specta::specta]
pub fn get_config(state: State<'_, AppState>) -> Result<AppConfig, ApiError> {
    state.core.get_config().map_err(ApiError::from)
}

#[tauri::command]
#[specta::specta]
pub fn update_config(state: State<'_, AppState>, config: AppConfig) -> Result<AppConfig, ApiError> {
    state.update_config(config).map_err(ApiError::from)
}

#[tauri::command]
#[specta::specta]
pub fn open_settings_window(app: AppHandle) -> Result<(), ApiError> {
    window::show_settings(&app).map_err(window_error)
}

#[tauri::command]
#[specta::specta]
pub fn set_pet_click_through(app: AppHandle, ignore: bool) -> Result<(), ApiError> {
    window::set_pet_ignore_cursor(&app, ignore).map_err(window_error)
}

#[tauri::command]
#[specta::specta]
pub fn hide_settings_window(app: AppHandle) -> Result<(), ApiError> {
    window::hide_settings(&app).map_err(window_error)
}

#[tauri::command]
#[specta::specta]
pub fn get_pet_cursor_position(app: AppHandle) -> Result<[f64; 2], ApiError> {
    window::pet_cursor_position(&app).map_err(window_error)
}

#[tauri::command]
#[specta::specta]
pub fn start_pet_drag(app: AppHandle) -> Result<(), ApiError> {
    window::start_pet_drag(&app).map_err(window_error)
}

#[tauri::command]
#[specta::specta]
pub fn resize_pet_window(app: AppHandle, width: u32, height: u32) -> Result<(), ApiError> {
    window::resize_pet(&app, width, height).map_err(window_error)
}

#[tauri::command]
#[specta::specta]
pub fn move_pet_with_cursor(app: AppHandle, grab_x: f64, grab_y: f64) -> Result<(), ApiError> {
    window::move_pet_with_cursor(&app, grab_x, grab_y).map_err(window_error)
}

#[tauri::command]
#[specta::specta]
pub fn zoom_pet_window(app: AppHandle, factor: f64) -> Result<(), ApiError> {
    window::zoom_pet(&app, factor).map_err(window_error)
}

#[tauri::command]
#[specta::specta]
pub fn show_pet_context_menu(app: AppHandle) -> Result<(), ApiError> {
    crate::tray::show_pet_context_menu(&app).map_err(window_error)
}

fn window_error(error: tauri::Error) -> ApiError {
    ApiError {
        code: "WINDOW_ERROR".to_string(),
        message: error.to_string(),
    }
}
