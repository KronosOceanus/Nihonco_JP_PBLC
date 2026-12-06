use std::sync::{Mutex, MutexGuard};

use nihonco_core::dto::{AppConfig, ShortcutConfig};
use nihonco_core::{CoreError, CoreResult};
use tauri::{AppHandle, Emitter, Manager};
use tauri_plugin_global_shortcut::{GlobalShortcutExt, Shortcut, ShortcutState};

use crate::{window, AppState};

const LABELS: [&str; 5] = [
    "按住说话",
    "显示／隐藏桌宠",
    "打开设置",
    "切换连续对话",
    "彻底闭麦／解除闭麦",
];
const HOVER_LABEL: &str = "悬停桌宠按住说话";
pub const PET_PUSH_TO_TALK: &str = "pet-push-to-talk";

type Bindings = [Option<Shortcut>; LABELS.len()];

#[derive(Default)]
struct Active {
    bindings: Bindings,
    pressed: [bool; LABELS.len()],
    hover: HoverBinding,
}

#[derive(Default)]
struct HoverBinding {
    inside: bool,
    desired: Option<Shortcut>,
    registered: Option<Shortcut>,
    pressed: bool,
    /// Key currently being unregistered or transferred to a global binding; blocks new hover
    /// `Pressed` events during the lock-free native registration window.
    handing_off: Option<Shortcut>,
}

impl HoverBinding {
    fn target(&self) -> Option<Shortcut> {
        if self.pressed {
            self.registered
        } else if self.inside {
            self.desired
        } else {
            None
        }
    }

    fn event(&mut self, key: Shortcut, pressed: bool) -> bool {
        if self.registered != Some(key)
            || self.pressed == pressed
            || (pressed
                && (!self.inside
                    || self.desired != Some(key)
                    || self.handing_off == Some(key)))
        {
            return false;
        }
        self.pressed = pressed;
        true
    }
}

impl Active {
    fn recording(&self) -> bool {
        self.pressed[0] || self.hover.pressed
    }
}

#[derive(Default)]
pub struct Shortcuts {
    update: Mutex<()>,
    active: Mutex<Active>,
}

impl Shortcuts {
    pub fn init(app: &AppHandle) -> CoreResult<()> {
        let config = app.state::<AppState>().core.get_config()?;
        let state = app.state::<Self>();
        let mut active = lock(&state.active)?;
        for (index, text) in values(&config.shortcuts).into_iter().enumerate() {
            let result = parse_key(index, text).and_then(|key| {
                if let Some(key) = key {
                    if active.bindings.contains(&Some(key)) {
                        return Err(duplicate(index));
                    }
                    register(app, index, key)?;
                }
                Ok(key)
            });
            match result {
                Ok(key) => active.bindings[index] = key,
                Err(error) => eprintln!("{error}"),
            }
        }
        match parse_hover(&config.shortcuts, active.bindings) {
            Ok(key) => active.hover.desired = key,
            Err(error) => eprintln!("{error}"),
        }
        Ok(())
    }

    pub fn inactive(&self, config: &ShortcutConfig) -> CoreResult<Vec<String>> {
        let active = lock(&self.active)?;
        Ok(values(config)
            .into_iter()
            .enumerate()
            .filter(|(index, text)| !text.trim().is_empty() && active.bindings[*index].is_none())
            .map(|(index, _)| LABELS[index].to_owned())
            .collect())
    }

    pub fn update_config(
        &self,
        app: &AppHandle,
        config: AppConfig,
        scope: Option<&str>,
    ) -> CoreResult<AppConfig> {
        let next = parse(&config.shortcuts)?;
        let hover = parse_hover(&config.shortcuts, next)?;
        let _update = lock(&self.update)?;
        let previous = {
            let mut active = lock(&self.active)?;
            if active.hover.pressed && next.contains(&active.hover.registered) {
                return Err(CoreError::InvalidInput("请松开悬停录音按键后再保存。".into()));
            }
            if active
                .hover
                .registered
                .is_some_and(|key| next.contains(&Some(key)))
            {
                active.hover.handing_off = active.hover.registered;
            }
            active.bindings
        };
        let staged = stage_bindings(
            previous,
            next,
            |index, key| register(app, index, key),
            |key| {
                if lock(&self.active).is_ok_and(|state| state.hover.registered != Some(key)) {
                    unregister(app, key);
                }
            },
            || app.state::<AppState>().update_config(config, scope),
        );
        let saved = match staged {
            Ok(saved) => saved,
            Err(error) => {
                if let Ok(mut active) = lock(&self.active) {
                    active.hover.handing_off = None;
                }
                return Err(error);
            }
        };
        let end_recording = {
            let mut active = lock(&self.active)?;
            let was_recording = active.recording();
            for (index, key) in next.iter().enumerate() {
                if key != &previous[index] {
                    active.pressed[index] = false;
                }
            }
            active.bindings = next;
            active.hover.desired = hover;
            active.hover.handing_off = None;
            if active.hover.registered.is_some_and(|key| next.contains(&Some(key))) {
                active.hover.registered = None;
                active.hover.pressed = false;
            }
            was_recording && !active.recording()
        };
        if end_recording {
            emit_recording(app, false, false);
        }
        for key in previous.into_iter().flatten() {
            if !next.contains(&Some(key)) {
                unregister(app, key);
            }
        }
        if let Err(error) = self.sync_hover(app) {
            eprintln!("{error}");
        }
        Ok(saved)
    }

    pub fn set_hover(&self, app: &AppHandle, inside: bool) -> CoreResult<()> {
        let _update = lock(&self.update)?;
        lock(&self.active)?.hover.inside = inside;
        self.sync_hover(app)
    }

    // Native registration can dispatch to the UI thread. Never hold the event state lock here.
    fn sync_hover(&self, app: &AppHandle) -> CoreResult<()> {
        let (registered, target) = {
            let mut active = lock(&self.active)?;
            let registered = active.hover.registered;
            let target = active.hover.target();
            if target == registered {
                return Ok(());
            }
            if registered.is_some() {
                active.hover.handing_off = registered;
            }
            (registered, target)
        };
        let plugin = app.global_shortcut();
        if let Some(key) = registered {
            if let Err(error) = plugin.unregister(key) {
                if let Ok(mut active) = lock(&self.active) {
                    active.hover.handing_off = None;
                }
                return Err(CoreError::Config(format!(
                    "无法解除「{HOVER_LABEL}」快捷键 {key}：{error}"
                )));
            }
            let mut active = lock(&self.active)?;
            active.hover.registered = None;
            active.hover.handing_off = None;
        }
        if let Some(key) = target {
            if plugin.is_registered(key) {
                return Err(CoreError::InvalidInput(format!("「{HOVER_LABEL}」快捷键 {key} 已被占用。")));
            }
            plugin.register(key).map_err(|error|
                CoreError::InvalidInput(format!("无法注册「{HOVER_LABEL}」快捷键 {key}：{error}")))?;
            lock(&self.active)?.hover.registered = Some(key);
        }
        Ok(())
    }
}

fn stage_bindings<T>(
    previous: Bindings,
    next: Bindings,
    mut register: impl FnMut(usize, Shortcut) -> CoreResult<()>,
    mut unregister: impl FnMut(Shortcut),
    save: impl FnOnce() -> CoreResult<T>,
) -> CoreResult<T> {
    // Keep old keys reserved until both native registration and config persistence succeed.
    let mut added = Vec::new();
    let result = (|| {
        for (index, key) in next.into_iter().enumerate() {
            if let Some(key) = key.filter(|key| !previous.contains(&Some(*key))) {
                register(index, key)?;
                added.push(key);
            }
        }
        save()
    })();
    if result.is_err() {
        for key in added {
            unregister(key);
        }
    }
    result
}

fn register(app: &AppHandle, index: usize, key: Shortcut) -> CoreResult<()> {
    let plugin = app.global_shortcut();
    if plugin.is_registered(key) {
        return Ok(());
    }
    plugin.register(key).map_err(|error| {
        CoreError::InvalidInput(format!(
            "无法注册「{}」快捷键 {key}，可能已被系统或其他程序占用。{error}",
            LABELS[index]
        ))
    })
}

fn unregister(app: &AppHandle, key: Shortcut) {
    if let Err(error) = app.global_shortcut().unregister(key) {
        eprintln!("解除全局快捷键 {key} 失败：{error}");
    }
}

fn values(config: &ShortcutConfig) -> [&str; LABELS.len()] {
    [
        &config.push_to_talk,
        &config.toggle_pet,
        &config.open_settings,
        &config.toggle_continuous_chat,
        &config.toggle_hard_mute,
    ]
}

fn parse(config: &ShortcutConfig) -> CoreResult<Bindings> {
    let mut bindings = Bindings::default();
    for (index, value) in values(config).into_iter().enumerate() {
        let key = parse_key(index, value)?;
        if key.is_some() && bindings.contains(&key) {
            return Err(duplicate(index));
        }
        bindings[index] = key;
    }
    Ok(bindings)
}

fn parse_key(index: usize, value: &str) -> CoreResult<Option<Shortcut>> {
    parse_accelerator(value).map_err(|()| {
        CoreError::InvalidInput(format!(
            "「{}」快捷键格式无效：{}。请使用 Alt+Shift+P 这样的组合。",
            LABELS[index], value.trim()
        ))
    })
}

fn parse_hover(config: &ShortcutConfig, global: Bindings) -> CoreResult<Option<Shortcut>> {
    let key = parse_accelerator(&config.hover_push_to_talk_key).map_err(|()| {
        CoreError::InvalidInput(format!("「{HOVER_LABEL}」按键格式无效。可填写 F2、反引号或 V。"))
    })?;
    if !config.hover_push_to_talk_enabled {
        return Ok(None);
    }
    if key.is_some() && global.contains(&key) {
        return Err(CoreError::InvalidInput(format!("「{HOVER_LABEL}」与全局快捷键重复。")));
    }
    Ok(key)
}

fn parse_accelerator(value: &str) -> Result<Option<Shortcut>, ()> {
    let value = value.trim();
    if value.is_empty() {
        return Ok(None);
    }
    let accelerator = value
        .split('+')
        .map(|part| match part.trim() {
            "," => "Comma",
            "`" => "Backquote",
            key => key,
        })
        .collect::<Vec<_>>()
        .join("+");
    accelerator.parse().map(Some).map_err(|_| ())
}

fn duplicate(index: usize) -> CoreError {
    CoreError::InvalidInput(format!("「{}」与另一个全局快捷键重复。", LABELS[index]))
}

fn lock<T>(mutex: &Mutex<T>) -> CoreResult<MutexGuard<'_, T>> {
    mutex
        .lock()
        .map_err(|_| CoreError::Config("无法读取全局快捷键状态".into()))
}

pub fn handle(app: &AppHandle, shortcut: &Shortcut, state: ShortcutState) {
    let Some(shortcuts) = app.try_state::<Shortcuts>() else {
        return;
    };
    let pressed = state == ShortcutState::Pressed;
    let (index, recording, cleanup) = {
        let Ok(mut active) = lock(&shortcuts.active) else {
            return;
        };
        let was_recording = active.recording();
        let index = active
            .bindings
            .iter()
            .position(|key| *key == Some(*shortcut));
        if let Some(index) = index {
            if active.pressed[index] == pressed {
                return;
            }
            active.pressed[index] = pressed;
        } else if !active.hover.event(*shortcut, pressed) {
            return;
        }
        let recording = active.recording();
        let cleanup = index.is_none() && active.hover.target() != active.hover.registered;
        (index, (was_recording != recording).then_some(recording), cleanup)
    };
    if let Some(recording) = recording {
        emit_recording(app, recording, index == Some(0));
    }
    if cleanup {
        let app = app.clone();
        tauri::async_runtime::spawn_blocking(move || {
            let shortcuts = app.state::<Shortcuts>();
            let result = lock(&shortcuts.update).and_then(|_update| shortcuts.sync_hover(&app));
            if let Err(error) = result {
                eprintln!("{error}");
            }
        });
    }
    let Some(index) = index else { return };
    let result = match (index, pressed) {
        (1, true) => window::toggle_pet(app),
        (3, true) => app.emit_to("pet", "pet-toggle-continuous", ()),
        (4, true) => {
            crate::runtime::conversation::toggle_mute(app);
            Ok(())
        }
        (2, true) => window::show_settings(app),
        _ => Ok(()),
    };
    if let Err(error) = result {
        eprintln!("全局快捷键「{}」执行失败：{error}", LABELS[index]);
    }
}

fn emit_recording(app: &AppHandle, pressed: bool, reveal: bool) {
    if pressed
        && app
            .try_state::<AppState>()
            .is_some_and(|state| state.is_mic_warming_up())
    {
        return;
    }
    let result = if pressed && reveal {
        window::reveal_pet(app)
    } else {
        Ok(())
    };
    if let Err(error) = result.and_then(|()| app.emit_to("pet", PET_PUSH_TO_TALK, pressed)) {
        eprintln!("发送全局录音快捷键事件失败：{error}");
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;
    use std::collections::HashSet;

    #[test]
    fn validates_defaults_aliases_duplicates_and_invalid_keys() {
        let mut config = ShortcutConfig::default();
        let defaults = parse(&config).unwrap();
        assert!(defaults[..3].iter().all(Option::is_some));
        assert_eq!(defaults[3..], [None, None]);
        config.toggle_continuous_chat = "F9".into();
        config.toggle_hard_mute = "F10".into();
        assert!(parse(&config).unwrap().iter().all(Option::is_some));
        config.toggle_pet = "alt + Comma".into();
        assert!(parse(&config).unwrap_err().to_string().contains("重复"));
        config.toggle_pet = "Alt+UnknownKey".into();
        assert!(parse(&config).unwrap_err().to_string().contains("格式无效"));
        config.toggle_pet.clear();
        assert_eq!(parse(&config).unwrap()[1], None);
    }

    #[test]
    fn keeps_previous_keys_when_later_registration_or_persistence_fails() {
        let previous = parse(&ShortcutConfig::default()).unwrap();
        let next = parse(&ShortcutConfig {
            push_to_talk: "Ctrl+F8".into(),
            toggle_pet: "Ctrl+F9".into(),
            ..ShortcutConfig::default()
        })
        .unwrap();
        for conflict in [true, false] {
            let original: HashSet<_> = previous.into_iter().flatten().collect();
            let registered = RefCell::new(original.clone());
            let result = stage_bindings(
                previous,
                next,
                |index, key| {
                    if conflict && index == 1 {
                        return Err(CoreError::InvalidInput("被占用".into()));
                    }
                    assert!(registered.borrow_mut().insert(key));
                    Ok(())
                },
                |key| {
                    assert!(registered.borrow_mut().remove(&key));
                },
                || {
                    assert!(!conflict);
                    Err::<(), _>(CoreError::Config("保存失败".into()))
                },
            );
            assert!(result.is_err());
            assert_eq!(registered.into_inner(), original);
        }
    }

    #[test]
    fn hover_binding_keeps_registration_until_release_after_leaving_or_rebinding() {
        let f2 = parse_accelerator("F2").unwrap().unwrap();
        let key_v = parse_accelerator("V").unwrap().unwrap();
        let mut hover = HoverBinding {
            inside: true,
            desired: Some(f2),
            registered: Some(f2),
            pressed: false,
            handing_off: None,
        };
        assert_eq!(hover.target(), Some(f2));

        // Duplicate presses and unrelated keys are ignored.
        assert!(!hover.event(key_v, true));
        assert!(hover.event(f2, true));
        assert!(!hover.event(f2, true));

        // Leaving pet while holding key keeps registration until key release.
        hover.inside = false;
        assert_eq!(hover.target(), Some(f2));
        assert!(hover.event(f2, false));
        assert!(!hover.event(f2, false));
        assert_eq!(hover.target(), None);

        // Disabling or rebinding while pressed holds old key until release, then switches cleanly.
        hover.inside = true;
        hover.desired = Some(f2);
        hover.registered = Some(f2);
        assert!(hover.event(f2, true));
        hover.desired = Some(key_v);
        assert_eq!(hover.target(), Some(f2));
        assert!(hover.event(f2, false));
        assert_eq!(hover.target(), Some(key_v));

        hover.registered = Some(key_v);
        assert!(hover.event(key_v, true));
        hover.desired = None;
        assert_eq!(hover.target(), Some(key_v));
        assert!(hover.event(key_v, false));
        assert_eq!(hover.target(), None);
    }

    #[test]
    fn parse_hover_validates_single_keys_and_global_conflicts() {
        let global = parse(&ShortcutConfig::default()).unwrap();
        let mut cfg = ShortcutConfig {
            hover_push_to_talk_enabled: true,
            hover_push_to_talk_key: "`".into(),
            ..ShortcutConfig::default()
        };
        assert!(parse_hover(&cfg, global).unwrap().is_some());

        cfg.hover_push_to_talk_key = "Alt+Space".into();
        assert!(parse_hover(&cfg, global).unwrap_err().to_string().contains("重复"));

        cfg.hover_push_to_talk_enabled = false;
        assert_eq!(parse_hover(&cfg, global).unwrap(), None);

        cfg.hover_push_to_talk_key = "BadKeyName".into();
        assert!(parse_hover(&cfg, global).unwrap_err().to_string().contains("格式无效"));
    }

    #[test]
    fn hover_handoff_blocks_new_press_during_transfer_window() {
        let f2 = parse_accelerator("F2").unwrap().unwrap();
        let mut hover = HoverBinding {
            inside: true,
            desired: Some(f2),
            registered: Some(f2),
            pressed: false,
            handing_off: Some(f2),
        };
        // A press arriving while the key is being handed off to a global binding is ignored.
        assert!(!hover.event(f2, true));
        assert!(!hover.pressed);

        // Once rollback clears handoff, pressing works again.
        hover.handing_off = None;
        assert!(hover.event(f2, true));
        assert!(hover.pressed);
    }
}
