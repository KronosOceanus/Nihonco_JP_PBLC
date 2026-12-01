//! Desktop window lifecycle and shell-owned pet geometry.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, RecvTimeoutError, SyncSender};
use std::time::Duration;

use tauri::{
    App, AppHandle, LogicalSize, Manager, PhysicalPosition, PhysicalSize, WebviewWindow,
    WebviewWindowBuilder, WindowEvent,
};

const MIN_WIDTH: u32 = 280;
const MIN_HEIGHT: u32 = 350;

pub fn init_windows(app: &App) -> tauri::Result<()> {
    // Build WebView windows only after `app.manage(AppState)` has run so embedded frontend
    // scripts can never race IPC commands (`get_config`, `get_app_health`) during startup.
    let pet = ensure_window(app, "pet")?;
    let settings = ensure_window(app, "settings")?;
    let path = app.path().app_config_dir()?.join("pet-window.state");

    if let Some(geometry) = Geometry::load(&path)? {
        geometry.restore(&pet)?;
    }
    remember_geometry(&pet, path)?;
    let settings_for_close = settings.clone();
    settings.on_window_event(move |event| {
        if let WindowEvent::CloseRequested { api, .. } = event {
            match settings_for_close.hide() {
                Ok(()) => api.prevent_close(),
                Err(err) => eprintln!("Could not hide the settings window: {err}"),
            }
        }
    });

    pet.set_ignore_cursor_events(true)?;
    pet.show()?;
    Ok(())
}

fn ensure_window(app: &App, label: &str) -> tauri::Result<WebviewWindow> {
    if let Some(existing) = app.get_webview_window(label) {
        return Ok(existing);
    }
    let config = app
        .config()
        .app
        .windows
        .iter()
        .find(|w| w.label == label)
        .ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::NotFound,
                format!("Window config {label} not found"),
            )
        })?;
    WebviewWindowBuilder::from_config(app.handle(), config)?.build()
}

fn get_window(app: &AppHandle, label: &str) -> tauri::Result<WebviewWindow> {
    app.get_webview_window(label).ok_or_else(|| {
        io::Error::new(io::ErrorKind::NotFound, format!("Window {label} not found")).into()
    })
}

pub fn show_settings(app: &AppHandle) -> tauri::Result<()> {
    let settings = get_window(app, "settings")?;
    settings.unminimize()?;
    settings.show()?;
    settings.set_focus()
}

pub fn hide_settings(app: &AppHandle) -> tauri::Result<()> {
    get_window(app, "settings")?.hide()
}

pub fn set_pet_ignore_cursor(app: &AppHandle, ignore: bool) -> tauri::Result<()> {
    get_window(app, "pet")?.set_ignore_cursor_events(ignore)
}

// Screen coordinates are available even when Windows routes mouse events to another window.
pub fn pet_cursor_position(app: &AppHandle) -> tauri::Result<[f64; 2]> {
    let pet = get_window(app, "pet")?;
    let cursor = pet.cursor_position()?;
    let origin = pet.inner_position()?;
    Ok([
        cursor.x - f64::from(origin.x),
        cursor.y - f64::from(origin.y),
    ])
}

pub fn start_pet_drag(app: &AppHandle) -> tauri::Result<()> {
    get_window(app, "pet")?.start_dragging()
}

pub fn resize_pet(app: &AppHandle, width: u32, height: u32) -> tauri::Result<()> {
    get_window(app, "pet")?.set_size(LogicalSize::new(
        width.max(MIN_WIDTH),
        height.max(MIN_HEIGHT),
    ))
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct Geometry {
    position: PhysicalPosition<i32>,
    size: PhysicalSize<u32>,
}

impl Geometry {
    fn capture(pet: &WebviewWindow) -> tauri::Result<Option<Self>> {
        if pet.is_minimized()? || pet.is_maximized()? {
            return Ok(None);
        }
        let size = pet.inner_size()?;
        let position = pet.outer_position()?;
        Ok((size.width > 0 && size.height > 0).then_some(Self { position, size }))
    }

    fn load(path: &Path) -> io::Result<Option<Self>> {
        match Self::load_saved(path) {
            Err(error) if error.kind() == io::ErrorKind::InvalidData => {
                eprintln!(
                    "Warning: could not load pet geometry from {}: {error}; using default geometry",
                    path.display()
                );
                Ok(None)
            }
            result => result,
        }
    }

    fn load_saved(path: &Path) -> io::Result<Option<Self>> {
        let data = match fs::read_to_string(path) {
            Ok(data) => data,
            Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(None),
            Err(err) => return Err(err),
        };
        let fields: Vec<_> = data.split_whitespace().collect();
        let parse = || {
            let [x, y, width, height] = fields.as_slice() else {
                return None;
            };
            let position = PhysicalPosition::new(x.parse().ok()?, y.parse().ok()?);
            let size = PhysicalSize::new(width.parse().ok()?, height.parse().ok()?);
            (size.width > 0 && size.height > 0).then_some(Self { position, size })
        };
        parse().map(Some).ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::InvalidData,
                format!("Invalid pet geometry in {}", path.display()),
            )
        })
    }

    fn restore(self, pet: &WebviewWindow) -> tauri::Result<()> {
        let monitor =
            match pet.monitor_from_point(f64::from(self.position.x), f64::from(self.position.y))? {
                Some(monitor) => Some(monitor),
                None => pet.primary_monitor()?,
            };
        let Some(monitor) = monitor else {
            return Ok(());
        };
        let area = monitor.work_area();
        let size = PhysicalSize::new(
            self.size.width.min(area.size.width),
            self.size.height.min(area.size.height),
        );
        let position = PhysicalPosition::new(
            self.position.x.clamp(
                area.position.x,
                area.position.x + (area.size.width - size.width) as i32,
            ),
            self.position.y.clamp(
                area.position.y,
                area.position.y + (area.size.height - size.height) as i32,
            ),
        );
        pet.set_position(position)?;
        pet.set_size(size)
    }

    fn save(self, path: &Path) -> io::Result<()> {
        let temp = path.with_extension(format!("{}.tmp", std::process::id()));
        fs::write(
            &temp,
            format!(
                "{} {} {} {}\n",
                self.position.x, self.position.y, self.size.width, self.size.height
            ),
        )?;
        fs::rename(temp, path)
    }
}

fn remember_geometry(pet: &WebviewWindow, path: PathBuf) -> io::Result<()> {
    if let Some(dir) = path.parent() {
        fs::create_dir_all(dir)?;
    }
    let (send, receive) = mpsc::channel::<(Geometry, Option<SyncSender<()>>)>();
    std::thread::Builder::new()
        .name("pet-window-geometry".into())
        .spawn(move || {
            let mut saved = None;
            while let Ok((mut latest, mut flush)) = receive.recv() {
                while flush.is_none() {
                    match receive.recv_timeout(Duration::from_millis(250)) {
                        Ok((geometry, ack)) => {
                            latest = geometry;
                            flush = ack;
                        }
                        Err(RecvTimeoutError::Timeout | RecvTimeoutError::Disconnected) => break,
                    }
                }
                if saved != Some(latest) {
                    if let Err(err) = latest.save(&path) {
                        eprintln!("Could not save pet geometry to {}: {err}", path.display());
                        return;
                    }
                    saved = Some(latest);
                }
                if let Some(ack) = flush {
                    if let Err(err) = ack.send(()) {
                        eprintln!("Could not acknowledge saving pet geometry: {err}");
                    }
                }
            }
        })?;

    let window = pet.clone();
    pet.on_window_event(move |event| {
        let closing = matches!(event, WindowEvent::CloseRequested { .. });
        if !closing && !matches!(event, WindowEvent::Moved(_) | WindowEvent::Resized(_)) {
            return;
        }
        let result = (|| -> Result<(), Box<dyn std::error::Error>> {
            if let Some(geometry) = Geometry::capture(&window)? {
                if closing {
                    let (ack, receive) = mpsc::sync_channel(0);
                    send.send((geometry, Some(ack)))?;
                    receive.recv()?;
                } else {
                    send.send((geometry, None))?;
                }
            }
            Ok(())
        })();
        if let Err(err) = result {
            eprintln!("Could not record pet geometry: {err}");
        }
    });
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn corrupt_geometry_uses_window_defaults() -> io::Result<()> {
        let path =
            std::env::temp_dir().join(format!("nihonco-geometry-{}.state", std::process::id()));
        let result = (|| -> io::Result<()> {
            for corrupt in [b"10 20 0 540".as_slice(), b"\xff".as_slice()] {
                fs::write(&path, corrupt)?;
                assert!(Geometry::load(&path)?.is_none());
            }
            Ok(())
        })();
        let cleanup = fs::remove_file(path);
        result.and(cleanup)
    }
}
