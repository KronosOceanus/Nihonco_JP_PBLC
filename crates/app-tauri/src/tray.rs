//! Native desktop menus for the pet and system tray.

use std::io;

use nihonco_core::dto::{AppConfig, BubbleConfig, CompanionMode};
use tauri::menu::{CheckMenuItem, Menu, MenuItem, PredefinedMenuItem, Submenu};
use tauri::tray::{MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent};
use tauri::{App, AppHandle, Emitter, Manager};

use crate::{window, AppState};

const TOGGLE_PET: &str = "toggle-pet";
const HIDE_PET: &str = "hide-pet";
const OPEN_SETTINGS: &str = "open-settings";
const ALWAYS_ON_TOP: &str = "always-on-top";
const RESET_AVATAR_OFFSET: &str = "reset-avatar-offset";
const TOGGLE_BOTTOM_MENU: &str = "toggle-bottom-menu";
const RESET_BUBBLE: &str = "reset-bubble";
const RESET_STUDY_CARD: &str = "reset-study-card";
const COMPANION_MODES: [(&str, &str, CompanionMode); 3] = [
    ("companion-balanced", "默认混合", CompanionMode::Balanced),
    ("companion-chat", "纯聊天", CompanionMode::ChatOnly),
    ("companion-study", "纯学习", CompanionMode::StudyOnly),
];
const QUIT: &str = "quit";

enum PetAction {
    ToggleBottomMenu,
    ResetBubble,
    ResetStudyCard,
    CompanionMode(CompanionMode),
}

impl PetAction {
    fn from_id(id: &str) -> Option<Self> {
        match id {
            TOGGLE_BOTTOM_MENU => Some(Self::ToggleBottomMenu),
            RESET_BUBBLE => Some(Self::ResetBubble),
            RESET_STUDY_CARD => Some(Self::ResetStudyCard),
            id => COMPANION_MODES
                .iter()
                .find(|(key, _, _)| *key == id)
                .map(|(_, _, mode)| Self::CompanionMode(*mode)),
        }
    }

    fn apply(self, config: &mut AppConfig) {
        match self {
            Self::ToggleBottomMenu => config.pet_ui.menu.collapsed = !config.pet_ui.menu.collapsed,
            Self::ResetBubble => {
                let defaults = BubbleConfig::default();
                config.pet_ui.bubble.offset_y = defaults.offset_y;
                config.pet_ui.bubble.scale = defaults.scale;
                config.pet_ui.bubble.width = defaults.width;
                config.pet_ui.bubble.height = defaults.height;
            }
            Self::ResetStudyCard => {
                config.pet_ui.study_card_offset_y = 0.0;
                config.pet_ui.study_card_width = None;
                config.pet_ui.study_card_height = None;
            }
            Self::CompanionMode(mode) => config.companion_mode = mode,
        }
    }
}

fn bottom_menu_label(collapsed: bool) -> &'static str {
    if collapsed {
        "展开底部菜单"
    } else {
        "收起底部菜单"
    }
}

fn build_tray_menu(app: &AppHandle) -> tauri::Result<Menu<tauri::Wry>> {
    let toggle = MenuItem::with_id(app, TOGGLE_PET, "显示/隐藏桌宠", true, None::<&str>)?;
    let settings = MenuItem::with_id(app, OPEN_SETTINGS, "打开设置", true, None::<&str>)?;
    let config = app
        .state::<AppState>()
        .core
        .get_config()
        .map_err(io::Error::other)?;
    let characters = Submenu::new(app, "切换角色", true)?;
    for character in &config.characters {
        characters.append(&CheckMenuItem::with_id(
            app,
            format!("switch-character-{}", character.id),
            &character.persona.name,
            true,
            config.active_character_id == character.id,
            None::<&str>,
        )?)?;
    }
    let separator = PredefinedMenuItem::separator(app)?;
    let quit = MenuItem::with_id(app, QUIT, "退出 Nihonco", true, None::<&str>)?;
    let mute = MenuItem::with_id(app, "hard-mute", "彻底闭麦／解除闭麦", true, None::<&str>)?;
    Menu::with_items(
        app,
        &[&toggle, &mute, &characters, &settings, &separator, &quit],
    )
}

pub fn refresh_tray_menu(app: &AppHandle) -> tauri::Result<()> {
    let tray = app
        .tray_by_id("nihonco")
        .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "Nihonco tray icon is not ready"))?;
    tray.set_menu(Some(build_tray_menu(app)?))
}

pub fn setup_tray(app: &App) -> tauri::Result<()> {
    let icon = app
        .default_window_icon()
        .cloned()
        .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "Missing Nihonco icon"))?;
    let menu = build_tray_menu(app.handle())?;

    app.on_menu_event(|app, event| {
        let result = match event.id().as_ref() {
            "hard-mute" => {
                crate::runtime::conversation::toggle_mute(app);
                Ok(())
            }
            id if id.starts_with("switch-character-") => {
                let character_id = id.trim_start_matches("switch-character-").to_owned();
                let app = app.clone();
                tauri::async_runtime::spawn_blocking(move || {
                    let result = app
                        .state::<AppState>()
                        .switch_character(&character_id)
                        .map_err(io::Error::other)
                        .map_err(tauri::Error::from)
                        .and_then(|_| {
                            let generation =
                                app.state::<AppState>().core.chat_generation().to_string();
                            app.emit("chat-history-cleared", generation)
                        })
                        .and_then(|_| window::notify_pet_ui_config(&app))
                        .and_then(|_| app.emit_to("pet", window::PET_CONFIG_UPDATED, ()))
                        .and_then(|_| app.emit_to("settings", window::PET_CONFIG_UPDATED, ()))
                        .and_then(|_| refresh_tray_menu(&app));
                    if let Err(error) = result {
                        eprintln!("Could not switch character: {error}");
                    }
                });
                return;
            }
            TOGGLE_PET => window::toggle_pet(app),
            HIDE_PET => window::hide_pet(app),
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
            id => {
                if let Some(action) = PetAction::from_id(id) {
                    let app = app.clone();
                    tauri::async_runtime::spawn_blocking(move || {
                        let reset_study_card = matches!(action, PetAction::ResetStudyCard);
                        let result = app
                            .state::<AppState>()
                            .write_config(|config| {
                                action.apply(config);
                                Ok(())
                            })
                            .map_err(io::Error::other)
                            .map_err(tauri::Error::from)
                            .and_then(|_| {
                                if reset_study_card {
                                    let _ = app.emit_to("pet", "pet-study-card-reset", ());
                                }
                                window::notify_pet_ui_config(&app)
                            });
                        if let Err(error) = result {
                            eprintln!("Could not update the pet menu configuration: {error}");
                        }
                    });
                }
                return;
            }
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
    let config = app
        .state::<AppState>()
        .core
        .get_config()
        .map_err(io::Error::other)?;
    let bottom_menu = MenuItem::with_id(
        app,
        TOGGLE_BOTTOM_MENU,
        bottom_menu_label(config.pet_ui.menu.collapsed),
        true,
        None::<&str>,
    )?;
    let reset_bubble = MenuItem::with_id(
        app,
        RESET_BUBBLE,
        "重置对话框位置和大小",
        true,
        None::<&str>,
    )?;
    let reset_study_card = MenuItem::with_id(
        app,
        RESET_STUDY_CARD,
        "重置单词/句型卡片位置和大小",
        true,
        None::<&str>,
    )?;
    let modes = Submenu::new(app, "陪伴模式", true)?;
    for (id, label, mode) in COMPANION_MODES {
        modes.append(&CheckMenuItem::with_id(
            app,
            id,
            label,
            true,
            config.companion_mode == mode,
            None::<&str>,
        )?)?;
    }
    let characters = Submenu::new(app, "切换角色", true)?;
    for character in &config.characters {
        characters.append(&CheckMenuItem::with_id(
            app,
            format!("switch-character-{}", character.id),
            &character.persona.name,
            true,
            config.active_character_id == character.id,
            None::<&str>,
        )?)?;
    }
    let separator = PredefinedMenuItem::separator(app)?;
    let hide_pet = MenuItem::with_id(app, HIDE_PET, "隐藏桌宠", true, None::<&str>)?;
    let quit = MenuItem::with_id(app, QUIT, "退出 Nihonco", true, None::<&str>)?;
    let menu = Menu::with_items(
        app,
        &[
            &settings,
            &on_top,
            &characters,
            &bottom_menu,
            &modes,
            &reset,
            &reset_bubble,
            &reset_study_card,
            &separator,
            &hide_pet,
            &quit,
        ],
    )?;
    pet.popup_menu(&menu)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn right_click_resets_study_card_geometry() {
        let mut config = AppConfig::default();
        config.pet_ui.study_card_offset_y = 84.0;
        config.pet_ui.study_card_width = Some(420);
        config.pet_ui.study_card_height = Some(280);
        config.pet_ui.bubble.offset_y = 35.0;

        PetAction::from_id(RESET_STUDY_CARD)
            .unwrap()
            .apply(&mut config);

        assert_eq!(config.pet_ui.study_card_offset_y, 0.0);
        assert_eq!(config.pet_ui.study_card_width, None);
        assert_eq!(config.pet_ui.study_card_height, None);
        assert_eq!(config.pet_ui.bubble.offset_y, 35.0);
    }

    #[test]
    fn right_click_actions_toggle_menu_set_modes_and_reset_bubble_geometry() {
        let mut config = AppConfig::default();
        assert_eq!(
            bottom_menu_label(config.pet_ui.menu.collapsed),
            "收起底部菜单"
        );
        PetAction::from_id(TOGGLE_BOTTOM_MENU)
            .unwrap()
            .apply(&mut config);
        assert_eq!(
            bottom_menu_label(config.pet_ui.menu.collapsed),
            "展开底部菜单"
        );
        PetAction::from_id(TOGGLE_BOTTOM_MENU)
            .unwrap()
            .apply(&mut config);
        assert!(!config.pet_ui.menu.collapsed);
        for (id, _, mode) in [COMPANION_MODES[1], COMPANION_MODES[2], COMPANION_MODES[0]] {
            PetAction::from_id(id).unwrap().apply(&mut config);
            assert_eq!(config.companion_mode, mode);
        }
        config.pet_ui.bubble.offset_y = 88.0;
        config.pet_ui.bubble.scale = 1.6;
        config.pet_ui.bubble.opacity = 0.55;
        PetAction::from_id(RESET_BUBBLE).unwrap().apply(&mut config);
        assert_eq!(
            config.pet_ui.bubble.offset_y,
            BubbleConfig::default().offset_y
        );
        assert_eq!(config.pet_ui.bubble.scale, BubbleConfig::default().scale);
        assert_eq!(config.pet_ui.bubble.opacity, 0.55);
        assert!(PetAction::from_id("unknown").is_none());
    }
}
