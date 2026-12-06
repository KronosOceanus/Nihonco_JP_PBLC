use crate::{smtc, window, AppState};
use nihonco_core::{
    commands::{self, VoiceCommandAction, VoiceCommandBinding},
    dto::{AvatarCapabilitiesDto, SmtcCommandResult, SmtcSessionInfo},
    ApiError, CoreError,
};
use tauri::{async_runtime::spawn_blocking, AppHandle, Emitter, State};

#[tauri::command]
#[specta::specta]
pub async fn list_smtc_sessions() -> Result<Vec<SmtcSessionInfo>, ApiError> {
    Ok(spawn_blocking(smtc::list_sessions)
        .await
        .map_err(|e| CoreError::Audio(e.to_string()))??)
}

#[tauri::command]
#[specta::specta]
pub async fn execute_smtc_command(
    state: State<'_, AppState>,
    action: VoiceCommandAction,
) -> Result<SmtcCommandResult, ApiError> {
    let target = state.core.get_config()?.voice_commands.smtc_target_aumid;
    Ok(
        spawn_blocking(move || smtc::execute_media_action(&action, target.as_deref()))
            .await
            .map_err(|e| CoreError::Audio(e.to_string()))??,
    )
}

#[tauri::command]
#[specta::specta]
pub fn match_voice_command(
    state: State<'_, AppState>,
    text: String,
) -> Result<Option<VoiceCommandBinding>, ApiError> {
    Ok(
        commands::match_voice_command(&state.core.get_config()?.voice_commands, &text, false)
            .cloned(),
    )
}

#[tauri::command]
#[specta::specta]
pub fn report_avatar_capabilities(
    state: State<'_, AppState>,
    app: AppHandle,
    capabilities: AvatarCapabilitiesDto,
) -> Result<(), ApiError> {
    *state
        .avatar_capabilities
        .lock()
        .map_err(|e| CoreError::Config(e.to_string()))? = capabilities.clone();
    app.emit_to("settings", "avatar-capabilities-updated", capabilities)
        .map_err(|e| CoreError::Config(e.to_string()).into())
}

#[tauri::command]
#[specta::specta]
pub fn get_avatar_capabilities(
    state: State<'_, AppState>,
) -> Result<AvatarCapabilitiesDto, ApiError> {
    Ok(state
        .avatar_capabilities
        .lock()
        .map_err(|e| CoreError::Config(e.to_string()))?
        .clone())
}

#[tauri::command]
#[specta::specta]
pub fn reset_pet_window_zoom(app: AppHandle) -> Result<(), ApiError> {
    window::reset_pet_zoom(&app).map_err(|e| CoreError::Config(e.to_string()).into())
}
