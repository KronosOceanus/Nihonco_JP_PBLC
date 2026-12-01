//! Dual-window lifecycle (`pet` transparent click-through window & `settings` window).
//!
//! Track C (M1) extends this with pixel-level hit-test click-through, window position/size
//! persistence, and multi-monitor bounds clamping.

use tauri::{App, AppHandle, Manager};

pub fn init_windows(_app: &App) -> tauri::Result<()> {
    Ok(())
}

pub fn show_settings(app: &AppHandle) -> Result<(), String> {
    let win = app
        .get_webview_window("settings")
        .ok_or_else(|| "settings window not found".to_string())?;
    win.show().map_err(|e| e.to_string())?;
    win.set_focus().map_err(|e| e.to_string())?;
    Ok(())
}

pub fn set_pet_ignore_cursor(app: &AppHandle, ignore: bool) -> Result<(), String> {
    let win = app
        .get_webview_window("pet")
        .ok_or_else(|| "pet window not found".to_string())?;
    win.set_ignore_cursor_events(ignore)
        .map_err(|e| e.to_string())?;
    Ok(())
}
