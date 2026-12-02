//! Desktop window lifecycle and shell-owned pet geometry.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, RecvTimeoutError, Sender, SyncSender};
use std::sync::Arc;
use std::time::Duration;

use tauri::{
    App, AppHandle, Emitter, LogicalSize, Manager, PhysicalPosition, PhysicalSize, WebviewWindow,
    WebviewWindowBuilder, WindowEvent,
};

use crate::AppState;

#[cfg(windows)]
mod drag;

const MIN_WIDTH: u32 = 280;
const MIN_HEIGHT: u32 = 350;
pub const PET_CONFIG_UPDATED: &str = "pet-config-updated";

pub fn notify_pet_ui_config(app: &AppHandle) -> tauri::Result<()> {
    app.emit_to("pet", PET_CONFIG_UPDATED, ())?;
    app.emit_to("settings", "pet-ui-config-updated", ())
}

#[derive(Default)]
struct PetDragState(Arc<AtomicBool>);

pub fn init_windows(app: &App) -> tauri::Result<()> {
    app.manage(PetDragState::default());
    // Build WebView windows only after `app.manage(AppState)` has run so embedded frontend
    // scripts can never race IPC commands (`get_config`, `get_app_health`) during startup.
    let pet = ensure_window(app, "pet")?;
    let settings = ensure_window(app, "settings")?;
    let path = app.path().app_config_dir()?.join("pet-window.state");

    if let Some(geometry) = Geometry::load(&path)? {
        geometry.restore(&pet)?;
    }
    app.manage(remember_geometry(
        &pet,
        path,
        app.state::<PetDragState>().0.clone(),
    )?);
    let settings_for_close = settings.clone();
    settings.on_window_event(move |event| {
        if let WindowEvent::CloseRequested { api, .. } = event {
            match settings_for_close.hide() {
                Ok(()) => api.prevent_close(),
                Err(err) => eprintln!("Could not hide the settings window: {err}"),
            }
        }
    });

    let config = app
        .state::<AppState>()
        .core
        .get_config()
        .map_err(io::Error::other)?;
    pet.set_always_on_top(config.window.always_on_top)?;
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

pub fn show_pet(app: &AppHandle) -> tauri::Result<()> {
    let pet = get_window(app, "pet")?;
    pet.unminimize()?;
    pet.show()?;
    pet.set_focus()
}

pub fn reveal_pet(app: &AppHandle) -> tauri::Result<()> {
    let pet = get_window(app, "pet")?;
    if pet.is_minimized()? {
        pet.unminimize()?;
    }
    if !pet.is_visible()? {
        pet.show()?;
    }
    Ok(())
}

pub fn toggle_pet(app: &AppHandle) -> tauri::Result<()> {
    let pet = get_window(app, "pet")?;
    if pet.is_visible()? && !pet.is_minimized()? {
        pet.hide()
    } else {
        show_pet(app)
    }
}

pub fn toggle_pet_on_top(app: &AppHandle) -> tauri::Result<()> {
    let pet = get_window(app, "pet")?;
    pet.set_always_on_top(!pet.is_always_on_top()?)
}

pub fn quit(app: &AppHandle) {
    if let Err(err) = (|| -> tauri::Result<()> {
        let pet = get_window(app, "pet")?;
        app.state::<GeometryWriter>().flush(&pet)?;
        Ok(())
    })() {
        eprintln!("Could not save pet geometry before exit: {err}");
    }
    // Close the WebViews while the event loop can still process window destruction.
    let windows = app.webview_windows();
    let mut needs_exit = windows.is_empty();
    for window in windows.into_values() {
        if let Err(err) = window.destroy() {
            eprintln!("Could not close window {}: {err}", window.label());
            needs_exit = true;
        }
    }
    if needs_exit {
        app.exit(0);
    }
}

pub fn set_pet_ignore_cursor(app: &AppHandle, ignore: bool) -> tauri::Result<()> {
    if ignore && app.state::<PetDragState>().0.load(Ordering::Acquire) {
        return Ok(());
    }
    get_window(app, "pet")?.set_ignore_cursor_events(ignore)
}

// Screen coordinates are available even when Windows routes mouse events to another window.
pub fn pet_cursor_position(app: &AppHandle) -> tauri::Result<[f64; 2]> {
    let pet = get_window(app, "pet")?;
    if !pet.is_visible()? || pet.is_minimized()? {
        return Ok([-1.0, -1.0]);
    }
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

pub fn begin_pet_drag(app: &AppHandle, grab_x: f64, grab_y: f64) -> tauri::Result<()> {
    #[cfg(windows)]
    {
        if !grab_x.is_finite() || !grab_y.is_finite() {
            return Err(
                io::Error::new(io::ErrorKind::InvalidInput, "Invalid pet drag anchor").into(),
            );
        }
        let pet = get_window(app, "pet")?;
        let state = app.state::<PetDragState>();
        let Some(_active) = drag::ActiveDrag::begin(&state.0) else {
            return Ok(());
        };
        pet.set_ignore_cursor_events(false)?;
        let outer = pet.outer_position()?;
        let inner = pet.inner_position()?;
        let result = drag::follow_cursor(
            pet.hwnd()?.0 as isize,
            grab_x + f64::from(inner.x - outer.x),
            grab_y + f64::from(inner.y - outer.y),
        );

        // The native moves are posted to the window thread. Capture the final geometry there.
        let writer = app.state::<GeometryWriter>().inner().clone();
        let (send, receive) = mpsc::sync_channel(1);
        app.run_on_main_thread(move || {
            if send.send(writer.flush(&pet)).is_err() {
                eprintln!("Pet drag finished after its geometry receiver closed");
            }
        })?;
        let saved = receive
            .recv_timeout(Duration::from_secs(2))
            .map_err(io::Error::other)?;
        result?;
        saved
    }
    #[cfg(not(windows))]
    {
        let _ = (grab_x, grab_y);
        start_pet_drag(app)
    }
}

pub fn resize_pet(app: &AppHandle, width: u32, height: u32) -> tauri::Result<()> {
    get_window(app, "pet")?.set_size(LogicalSize::new(
        width.max(MIN_WIDTH),
        height.max(MIN_HEIGHT),
    ))
}

pub fn move_pet_with_cursor(app: &AppHandle, grab_x: f64, grab_y: f64) -> tauri::Result<()> {
    let pet = get_window(app, "pet")?;
    let cursor = pet.cursor_position()?;
    let outer = pet.outer_position()?;
    let inner = pet.inner_position()?;
    let position = PhysicalPosition::new(
        (cursor.x - grab_x + f64::from(outer.x - inner.x)).round() as i32,
        (cursor.y - grab_y + f64::from(outer.y - inner.y)).round() as i32,
    );
    if position != outer {
        pet.set_position(position)?;
    }
    Ok(())
}

pub fn zoom_pet(app: &AppHandle, factor: f64) -> tauri::Result<()> {
    if !factor.is_finite() || factor <= 0.0 {
        return Err(io::Error::new(io::ErrorKind::InvalidInput, "Invalid zoom factor").into());
    }

    let pet = get_window(app, "pet")?;
    let Some(geometry) = Geometry::capture(&pet)? else {
        return Ok(());
    };
    let cursor = pet.cursor_position()?;
    let monitor = pet
        .monitor_from_point(cursor.x, cursor.y)?
        .or(pet.current_monitor()?);
    let Some(monitor) = monitor else {
        return Ok(());
    };
    let area = monitor.work_area();
    let dpi = pet.scale_factor()?;
    let width = f64::from(geometry.size.width);
    let height = f64::from(geometry.size.height);
    let max_factor = (f64::from(area.size.width) / width).min(f64::from(area.size.height) / height);
    let min_factor = (f64::from(MIN_WIDTH) * dpi / width)
        .max(f64::from(MIN_HEIGHT) * dpi / height)
        .min(max_factor);
    let factor = factor.clamp(min_factor, max_factor);
    let size = PhysicalSize::new(
        (width * factor).round() as u32,
        (height * factor).round() as u32,
    );
    if size == geometry.size {
        return Ok(());
    }

    // Keep the pointer over the same relative spot while zooming successive wheel ticks.
    let position = PhysicalPosition::new(
        zoom_origin(
            cursor.x,
            geometry.position.x,
            width,
            size.width,
            area.position.x,
            area.size.width,
        ),
        zoom_origin(
            cursor.y,
            geometry.position.y,
            height,
            size.height,
            area.position.y,
            area.size.height,
        ),
    );
    pet.set_size(size)?;
    pet.set_position(position)
}

fn zoom_origin(cursor: f64, origin: i32, old_size: f64, size: u32, edge: i32, extent: u32) -> i32 {
    let anchor = ((cursor - f64::from(origin)) / old_size).clamp(0.0, 1.0);
    let position = (cursor - anchor * f64::from(size)).round() as i32;
    position.clamp(edge, edge + extent.saturating_sub(size) as i32)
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

#[derive(Clone)]
struct GeometryWriter(Sender<(Geometry, Option<SyncSender<()>>)>);

impl GeometryWriter {
    fn flush(&self, pet: &WebviewWindow) -> tauri::Result<()> {
        if let Some(geometry) = Geometry::capture(pet)? {
            let (ack, receive) = mpsc::sync_channel(0);
            self.0
                .send((geometry, Some(ack)))
                .map_err(io::Error::other)?;
            receive.recv().map_err(io::Error::other)?;
        }
        Ok(())
    }
}

fn remember_geometry(
    pet: &WebviewWindow,
    path: PathBuf,
    dragging: Arc<AtomicBool>,
) -> io::Result<GeometryWriter> {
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

    let writer = GeometryWriter(send);
    let event_writer = writer.clone();
    let window = pet.clone();
    pet.on_window_event(move |event| match event {
        WindowEvent::CloseRequested { api, .. } => {
            api.prevent_close();
            if let Err(err) = event_writer.flush(&window) {
                eprintln!("Could not record pet geometry: {err}");
            }
            if let Err(err) = window.hide() {
                eprintln!("Could not hide the pet window: {err}");
            }
        }
        WindowEvent::Moved(_) | WindowEvent::Resized(_) => {
            if dragging.load(Ordering::Acquire) {
                return;
            }
            let result = (|| -> tauri::Result<()> {
                if let Some(geometry) = Geometry::capture(&window)? {
                    event_writer
                        .0
                        .send((geometry, None))
                        .map_err(io::Error::other)?;
                }
                Ok(())
            })();
            if let Err(err) = result {
                eprintln!("Could not record pet geometry: {err}");
            }
        }
        _ => {}
    });
    Ok(writer)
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
