//! Native desktop menus for the pet and system tray.

use std::io;

use tauri::menu::{CheckMenuItem, Menu, MenuItem, PredefinedMenuItem};
use tauri::tray::{MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent};
use tauri::{App, AppHandle, Emitter, Manager};

use crate::{window, AppState};

const TOGGLE_PET: &str = "toggle-pet";
const OPEN_SETTINGS: &str = "open-settings";
const ALWAYS_ON_TOP: &str = "always-on-top";
const RESET_AVATAR_OFFSET: &str = "reset-avatar-offset";
const QUIT: &str = "quit";

pub fn setup_tray(app: &App) -> tauri::Result<()> {
    let icon = app
        .default_window_icon()
        .cloned()
        .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "Missing Nihonco icon"))?;
    let toggle = MenuItem::with_id(app, TOGGLE_PET, "显示/隐藏桌宠", true, None::<&str>)?;
    let settings = MenuItem::with_id(app, OPEN_SETTINGS, "打开设置", true, None::<&str>)?;
    let separator = PredefinedMenuItem::separator(app)?;
    let quit = MenuItem::with_id(app, QUIT, "退出 Nihonco", true, None::<&str>)?;
    let menu = Menu::with_items(app, &[&toggle, &settings, &separator, &quit])?;

    app.on_menu_event(|app, event| {
        let result = match event.id().as_ref() {
            TOGGLE_PET => window::toggle_pet(app),
            OPEN_SETTINGS => window::show_settings(app),
            ALWAYS_ON_TOP => window::toggle_pet_on_top(app),
            RESET_AVATAR_OFFSET => {
                let app = app.clone();
                tauri::async_runtime::spawn_blocking(move || {
                    let result = app
                        .state::<AppState>()
                        .reset_avatar_offset()
                        .map_err(io::Error::other)
                        .map_err(tauri::Error::from)
                        .and_then(|_| app.emit_to("pet", window::PET_CONFIG_UPDATED, ()));
                    if let Err(error) = result {
                        eprintln!("Could not reset the pet avatar position: {error}");
                    }
                });
                return;
            }
            QUIT => {
                window::quit(app);
                return;
            }
            _ => return,
        };
        if let Err(error) = result {
            eprintln!("Could not run menu action {}: {error}", event.id().as_ref());
        }
    });

    TrayIconBuilder::with_id("nihonco")
        .icon(icon)
        .tooltip("Nihonco")
        .menu(&menu)
        .show_menu_on_left_click(false)
        .show_menu_on_right_click(true)
        .on_tray_icon_event(|tray, event| {
            if let TrayIconEvent::Click {
                button: MouseButton::Left,
                button_state: MouseButtonState::Up,
                ..
            } = event
            {
                if let Err(error) = window::show_pet(tray.app_handle()) {
                    eprintln!("Could not show the pet from the tray: {error}");
                }
            }
        })
        .build(app)?;
    Ok(())
}

pub fn show_pet_context_menu(app: &AppHandle) -> tauri::Result<()> {
    let pet = app
        .get_webview_window("pet")
        .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "Pet window not found"))?;
    let settings = MenuItem::with_id(app, OPEN_SETTINGS, "打开设置", true, None::<&str>)?;
    let on_top = CheckMenuItem::with_id(
        app,
        ALWAYS_ON_TOP,
        "保持置顶",
        true,
        pet.is_always_on_top()?,
        None::<&str>,
    )?;
    let reset = MenuItem::with_id(app, RESET_AVATAR_OFFSET, "重置立绘位置", true, None::<&str>)?;
    let separator = PredefinedMenuItem::separator(app)?;
    let quit = MenuItem::with_id(app, QUIT, "退出 Nihonco", true, None::<&str>)?;
    let menu = Menu::with_items(app, &[&settings, &on_top, &reset, &separator, &quit])?;
    pet.popup_menu(&menu)
}
