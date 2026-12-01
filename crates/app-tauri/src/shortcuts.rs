use std::sync::{Mutex, MutexGuard};

use nihonco_core::dto::{AppConfig, ShortcutConfig};
use nihonco_core::{CoreError, CoreResult};
use tauri::{AppHandle, Emitter, Manager};
use tauri_plugin_global_shortcut::{GlobalShortcutExt, Shortcut, ShortcutState};

use crate::{window, AppState};

const LABELS: [&str; 3] = ["按住说话", "显示／隐藏桌宠", "打开设置"];
pub const PET_PUSH_TO_TALK: &str = "pet-push-to-talk";

type Bindings = [Option<Shortcut>; LABELS.len()];

#[derive(Default)]
struct Active {
    bindings: Bindings,
    pressed: [bool; LABELS.len()],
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
        let _update = lock(&self.update)?;
        let previous = lock(&self.active)?.bindings;
        let plugin = app.global_shortcut();
        let saved = stage_bindings(
            previous,
            next,
            |index, key| register(app, index, key),
            |key| {
                if let Err(error) = plugin.unregister(key) {
                    eprintln!("解除全局快捷键 {key} 失败：{error}");
                }
            },
            || app.state::<AppState>().update_config(config, scope),
        )?;
        let end_recording = {
            let mut active = lock(&self.active)?;
            let end_recording = previous[0] != next[0] && active.pressed[0];
            for (index, key) in next.iter().enumerate() {
                if key != &previous[index] {
                    active.pressed[index] = false;
                }
            }
            active.bindings = next;
            end_recording
        };
        if end_recording {
            emit_recording(app, false);
        }
        for key in previous.into_iter().flatten() {
            if !next.contains(&Some(key)) {
                if let Err(error) = plugin.unregister(key) {
                    eprintln!("解除全局快捷键 {key} 失败：{error}");
                }
            }
        }
        Ok(saved)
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

fn values(config: &ShortcutConfig) -> [&str; LABELS.len()] {
    [
        &config.push_to_talk,
        &config.toggle_pet,
        &config.open_settings,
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
    let value = value.trim();
    if value.is_empty() {
        return Ok(None);
    }
    let accelerator = value
        .split('+')
        .map(|part| match part.trim() {
            "," => "Comma",
            key => key,
        })
        .collect::<Vec<_>>()
        .join("+");
    accelerator.parse().map(Some).map_err(|_| {
        CoreError::InvalidInput(format!(
            "「{}」快捷键格式无效：{value}。请使用 Alt+Shift+P 这样的组合。",
            LABELS[index]
        ))
    })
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
    let index = {
        let Ok(mut active) = lock(&shortcuts.active) else {
            return;
        };
        let Some(index) = active
            .bindings
            .iter()
            .position(|key| *key == Some(*shortcut))
        else {
            return;
        };
        if active.pressed[index] == pressed {
            return;
        }
        active.pressed[index] = pressed;
        index
    };
    let result = match (index, pressed) {
        (0, _) => {
            emit_recording(app, pressed);
            Ok(())
        }
        (1, true) => window::toggle_pet(app),
        (2, true) => window::show_settings(app),
        _ => Ok(()),
    };
    if let Err(error) = result {
        eprintln!("全局快捷键「{}」执行失败：{error}", LABELS[index]);
    }
}

fn emit_recording(app: &AppHandle, pressed: bool) {
    let result = if pressed {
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
}
