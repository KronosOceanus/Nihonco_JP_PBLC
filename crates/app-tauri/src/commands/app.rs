use nihonco_core::dto::{AppConfig, AppHealth, BubbleGeometryDto, ShortcutConfig};
use nihonco_core::{ApiError, CoreError};
use tauri::{AppHandle, Emitter, Manager, State};

use crate::{shortcuts::Shortcuts, window, AppState};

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
pub fn get_avatar_frame_rates(state: State<'_, AppState>) -> Result<[u32; 2], ApiError> {
    state.avatar_frame_rates().map_err(ApiError::from)
}

#[tauri::command]
#[specta::specta]
pub async fn save_avatar_frame_rates(
    app: AppHandle,
    active: u32,
    idle: u32,
) -> Result<[u32; 2], ApiError> {
    tauri::async_runtime::spawn_blocking(move || {
        let rates = app
            .state::<AppState>()
            .save_avatar_frame_rates(active, idle)?;
        app.emit_to("pet", window::PET_CONFIG_UPDATED, ())
            .map_err(window_error)?;
        Ok(rates)
    })
    .await
    .map_err(|error| CoreError::Config(format!("frame rate worker failed: {error}")))?
}

#[tauri::command]
#[specta::specta]
pub fn list_characters(
    state: State<'_, AppState>,
) -> Result<Vec<nihonco_core::dto::CharacterProfile>, ApiError> {
    state.list_characters().map_err(ApiError::from)
}

#[tauri::command]
#[specta::specta]
pub async fn switch_character(app: AppHandle, character_id: String) -> Result<AppConfig, ApiError> {
    tauri::async_runtime::spawn_blocking(move || {
        let config = app.state::<AppState>().switch_character(&character_id)?;
        app.emit(
            "chat-history-cleared",
            app.state::<AppState>().core.chat_generation().to_string(),
        )
        .map_err(window_error)?;
        window::notify_pet_ui_config(&app).map_err(window_error)?;
        app.emit_to("pet", window::PET_CONFIG_UPDATED, ())
            .map_err(window_error)?;
        app.emit_to("settings", window::PET_CONFIG_UPDATED, ())
            .map_err(window_error)?;
        crate::tray::refresh_tray_menu(&app).map_err(window_error)?;
        Ok(config)
    })
    .await
    .map_err(|error| CoreError::Config(format!("character switch worker failed: {error}")))?
}

#[tauri::command]
#[specta::specta]
pub async fn upsert_character(
    app: AppHandle,
    profile: nihonco_core::dto::CharacterProfile,
) -> Result<nihonco_core::dto::CharacterProfile, ApiError> {
    tauri::async_runtime::spawn_blocking(move || {
        let saved = app.state::<AppState>().upsert_character(profile)?;
        window::notify_pet_ui_config(&app).map_err(window_error)?;
        app.emit_to("pet", window::PET_CONFIG_UPDATED, ())
            .map_err(window_error)?;
        app.emit_to("settings", window::PET_CONFIG_UPDATED, ())
            .map_err(window_error)?;
        crate::tray::refresh_tray_menu(&app).map_err(window_error)?;
        Ok(saved)
    })
    .await
    .map_err(|error| CoreError::Config(format!("character save worker failed: {error}")))?
}

#[tauri::command]
#[specta::specta]
pub async fn duplicate_character(
    app: AppHandle,
    character_id: String,
) -> Result<nihonco_core::dto::CharacterProfile, ApiError> {
    tauri::async_runtime::spawn_blocking(move || {
        let profile = app.state::<AppState>().duplicate_character(&character_id)?;
        crate::tray::refresh_tray_menu(&app)
            .map_err(|error| CoreError::Config(format!("refresh tray menu: {error}")))?;
        Ok::<_, CoreError>(profile)
    })
    .await
    .map_err(|error| CoreError::Config(format!("character duplicate worker failed: {error}")))?
    .map_err(ApiError::from)
}

#[tauri::command]
#[specta::specta]
pub async fn delete_character(app: AppHandle, character_id: String) -> Result<(), ApiError> {
    tauri::async_runtime::spawn_blocking(move || {
        app.state::<AppState>().delete_character(&character_id)?;
        crate::tray::refresh_tray_menu(&app)
            .map_err(|error| CoreError::Config(format!("refresh tray menu: {error}")))
    })
    .await
    .map_err(|error| CoreError::Config(format!("character delete worker failed: {error}")))?
    .map_err(ApiError::from)
}

#[tauri::command]
#[specta::specta]
pub async fn update_config(
    app: AppHandle,
    config: AppConfig,
    scope: Option<String>,
) -> Result<AppConfig, ApiError> {
    tauri::async_runtime::spawn_blocking(move || {
        let generation = app.state::<AppState>().core.chat_generation();
        let config = match scope.as_deref() {
            scope @ (None | Some("shortcuts")) => app
                .state::<Shortcuts>()
                .update_config(&app, config, scope)?,
            scope => app.state::<AppState>().update_config(config, scope)?,
        };
        let current = app.state::<AppState>().core.chat_generation();
        if current != generation {
            app.emit("chat-history-cleared", current.to_string())
                .map_err(window_error)?;
        }
        if matches!(scope.as_deref(), None | Some("companionMode" | "petUi")) {
            window::notify_pet_ui_config(&app).map_err(window_error)?;
        } else if !matches!(scope.as_deref(), Some("shortcuts" | "memory")) {
            app.emit_to("pet", window::PET_CONFIG_UPDATED, ())
                .map_err(window_error)?;
        }
        if matches!(
            scope.as_deref(),
            None | Some("voice" | "onboardingVoice" | "llm")
        ) {
            let _ = app.emit_to("pet", crate::runtime::ASR_ENGINE_UPDATED, ());
            let _ = app.emit_to("settings", crate::runtime::ASR_ENGINE_UPDATED, ());
        }
        Ok(config)
    })
    .await
    .map_err(|error| CoreError::Config(format!("config worker failed: {error}")))?
}

#[derive(serde::Deserialize, specta::Type)]
#[serde(transparent)]
pub struct PetUiPatch(
    #[specta(type = std::collections::HashMap<String, specta_typescript::Unknown>)]
    serde_json::Map<String, serde_json::Value>,
);

#[tauri::command]
#[specta::specta]
pub async fn patch_pet_ui(
    app: AppHandle,
    patch: PetUiPatch,
    auto_font_size_px: Option<u32>,
) -> Result<AppConfig, ApiError> {
    tauri::async_runtime::spawn_blocking(move || {
        let saved = app
            .state::<AppState>()
            .patch_pet_ui(patch.0, auto_font_size_px)?;
        window::notify_pet_ui_config(&app).map_err(window_error)?;
        Ok(saved)
    })
    .await
    .map_err(|error| CoreError::Config(format!("config worker failed: {error}")))?
}

#[tauri::command]
#[specta::specta]
pub fn get_shortcut_defaults() -> ShortcutConfig {
    ShortcutConfig::default()
}

#[tauri::command]
#[specta::specta]
pub fn get_inactive_shortcuts(
    state: State<'_, AppState>,
    shortcuts: State<'_, Shortcuts>,
) -> Result<Vec<String>, ApiError> {
    Ok(shortcuts.inactive(&state.core.get_config()?.shortcuts)?)
}

#[tauri::command]
#[specta::specta]
pub fn open_settings_window(app: AppHandle, section: Option<String>) -> Result<(), ApiError> {
    window::show_settings(&app).map_err(window_error)?;
    if let Some(section) = section {
        app.emit_to("settings", "settings-section-requested", section)
            .map_err(window_error)?;
    }
    Ok(())
}

#[tauri::command]
#[specta::specta]
pub fn set_pet_click_through(app: AppHandle, ignore: bool) -> Result<(), ApiError> {
    window::set_pet_ignore_cursor(&app, ignore).map_err(window_error)
}

#[tauri::command]
#[specta::specta]
pub async fn set_pet_hover_ptt_active(app: AppHandle, active: bool) -> Result<(), ApiError> {
    tauri::async_runtime::spawn_blocking(move || {
        app.state::<Shortcuts>()
            .set_hover(&app, active)
            .map_err(ApiError::from)
    })
    .await
    .map_err(|error| CoreError::Config(format!("hover shortcut worker failed: {error}")))?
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
pub async fn begin_pet_drag(app: AppHandle, grab_x: f64, grab_y: f64) -> Result<(), ApiError> {
    tauri::async_runtime::spawn_blocking(move || window::begin_pet_drag(&app, grab_x, grab_y))
        .await
        .map_err(|error| window_error(std::io::Error::other(error).into()))?
        .map_err(window_error)
}

#[tauri::command]
#[specta::specta]
pub fn zoom_pet_window(app: AppHandle, factor: f64) -> Result<f64, ApiError> {
    window::zoom_pet(&app, factor).map_err(window_error)
}

#[tauri::command]
#[specta::specta]
pub fn show_pet_context_menu(app: AppHandle) -> Result<(), ApiError> {
    crate::tray::show_pet_context_menu(&app).map_err(window_error)
}

#[tauri::command]
#[specta::specta]
pub fn set_pet_toolbar_height(app: AppHandle, height: f64) -> Result<(), ApiError> {
    window::set_pet_toolbar_height(&app, height).map_err(window_error)
}

#[tauri::command]
#[specta::specta]
pub fn set_bubble_visible(app: AppHandle, visible: bool) -> Result<BubbleGeometryDto, ApiError> {
    window::set_bubble_visible(&app, visible).map_err(window_error)
}

#[tauri::command]
#[specta::specta]
pub fn set_bubble_geometry(
    app: AppHandle,
    width: u32,
    height: u32,
    offset_y: f32,
    scale: f32,
    recenter: bool,
) -> Result<BubbleGeometryDto, ApiError> {
    window::set_bubble_geometry(&app, width, height, offset_y, scale, recenter)
        .map_err(window_error)
}

#[tauri::command]
#[specta::specta]
pub fn get_bubble_geometry(app: AppHandle) -> Result<BubbleGeometryDto, ApiError> {
    window::get_bubble_geometry(&app).map_err(window_error)
}

#[tauri::command]
#[specta::specta]
pub async fn begin_bubble_drag(app: AppHandle) -> Result<BubbleGeometryDto, ApiError> {
    tauri::async_runtime::spawn_blocking(move || window::begin_bubble_drag(&app))
        .await
        .map_err(|error| window_error(std::io::Error::other(error).into()))?
        .map_err(window_error)
}

fn window_error(error: tauri::Error) -> ApiError {
    ApiError {
        code: "WINDOW_ERROR".to_string(),
        message: error.to_string(),
    }
}
