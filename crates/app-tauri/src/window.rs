//! Desktop window lifecycle and shell-owned pet geometry.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, RecvTimeoutError, Sender, SyncSender};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use nihonco_core::config::{BUBBLE_OFFSET_Y_RANGE, BUBBLE_SCALE_RANGE};
use nihonco_core::dto::{BubbleConfig, BubbleGeometryDto};
use tauri::{
    window::Color, App, AppHandle, Emitter, Listener, Manager, PhysicalPosition, PhysicalSize,
    WebviewWindow, WebviewWindowBuilder, WindowEvent,
};

use crate::AppState;

#[cfg(windows)]
mod drag;

const MIN_WIDTH: u32 = 280;
const MIN_HEIGHT: u32 = 350;
const BUBBLE_MIN_WIDTH: u32 = 200;
const BUBBLE_MIN_HEIGHT: u32 = 90;
const SETTINGS_READY: &str = "settings-window-ready";
const SETTINGS_LIGHT: Color = Color(0xf7, 0xf5, 0xf1, 0xff);
const SETTINGS_DARK: Color = Color(0x0f, 0x14, 0x1c, 0xff);
pub const PET_CONFIG_UPDATED: &str = "pet-config-updated";
const PET_TOOLBAR_LIMIT_UPDATED: &str = "pet-toolbar-limit-updated";
const PET_TOOLBAR_GAP: f64 = 4.0;

pub fn notify_pet_ui_config(app: &AppHandle) -> tauri::Result<()> {
    let _ = sync_bubble_from_config(app);
    let app_for_theme = app.clone();
    app.run_on_main_thread(move || {
        if let Err(err) = sync_settings_theme(&app_for_theme, None) {
            eprintln!("Could not update the settings window theme: {err}");
        }
    })?;
    app.emit_to("pet", PET_CONFIG_UPDATED, ())?;
    let _ = app.emit_to("bubble", PET_CONFIG_UPDATED, ());
    app.emit_to("settings", "pet-ui-config-updated", ())
}

#[derive(Default)]
struct PetDragState(Arc<AtomicBool>);

#[derive(Clone, Copy, Debug)]
struct BubbleAnchorGeometry {
    width: u32,
    height: u32,
    offset_y: f32,
    scale: f32,
}

impl From<&BubbleConfig> for BubbleAnchorGeometry {
    fn from(cfg: &BubbleConfig) -> Self {
        Self {
            width: cfg.width,
            height: cfg.height,
            offset_y: cfg.offset_y,
            scale: cfg.scale,
        }
    }
}

#[derive(Clone, Copy)]
struct CachedMonitorWorkArea {
    dpi: f64,
    pos: PhysicalPosition<i32>,
    size: PhysicalSize<u32>,
    captured_at: Instant,
}

struct BubbleAnchorState {
    visible: AtomicBool,
    dragging: AtomicBool,
    #[cfg(windows)]
    acrylic_requested: Arc<AtomicBool>,
    geometry: Mutex<BubbleAnchorGeometry>,
    toolbar: Mutex<PetToolbarGeometry>,
    toolbar_limit: Mutex<f64>,
    work_area_cache: Mutex<Option<CachedMonitorWorkArea>>,
}

#[derive(Clone, Copy)]
struct PetToolbarGeometry {
    height: f64,
    compact_base_height: Option<f64>,
}

impl PetToolbarGeometry {
    fn clearance_phys(self, dpi: f64) -> i32 {
        (self.height * dpi).round() as i32 + toolbar_gap_phys(dpi)
    }

    fn fit_bubble(
        self,
        pet: Geometry,
        work_top: i32,
        bubble_height: u32,
        dpi: f64,
    ) -> (u32, f64, i32) {
        let Some(base) = self.compact_base_height else {
            return (bubble_height, 0.0, self.clearance_phys(dpi));
        };
        // Leave room for the bar at rest. A tall bubble can temporarily shrink at
        // the work-area ceiling while retaining its configured dimensions.
        let available = pet.position.y + pet.size.height as i32 - work_top - toolbar_gap_phys(dpi);
        let base_phys = (base * dpi).ceil() as i32;
        let height = bubble_height.min((available - base_phys).max(1) as u32);
        let limit = f64::from((available - height as i32).max(0)) / dpi;
        let clearance = Self {
            height: self.height.min(limit),
            ..self
        }
        .clearance_phys(dpi);
        (height, limit, clearance)
    }
}

fn toolbar_gap_phys(dpi: f64) -> i32 {
    (PET_TOOLBAR_GAP * dpi).round() as i32
}

impl BubbleAnchorState {
    fn toolbar(&self) -> PetToolbarGeometry {
        *self.toolbar.lock().unwrap_or_else(|err| err.into_inner())
    }

    fn update_toolbar_limit(&self, app: &AppHandle, limit: f64) {
        let mut previous = self
            .toolbar_limit
            .lock()
            .unwrap_or_else(|err| err.into_inner());
        if *previous != limit {
            *previous = limit;
            let _ = app.emit_to("pet", PET_TOOLBAR_LIMIT_UPDATED, limit);
        }
    }

    fn new(cfg: &BubbleConfig) -> Self {
        Self {
            visible: AtomicBool::new(false),
            dragging: AtomicBool::new(false),
            #[cfg(windows)]
            acrylic_requested: Arc::new(AtomicBool::new(false)),
            geometry: Mutex::new(BubbleAnchorGeometry::from(cfg)),
            toolbar: Mutex::new(PetToolbarGeometry {
                height: 96.0,
                compact_base_height: None,
            }),
            toolbar_limit: Mutex::new(0.0),
            work_area_cache: Mutex::new(None),
        }
    }

    fn invalidate_work_area(&self) {
        if let Ok(mut cache) = self.work_area_cache.lock() {
            *cache = None;
        }
    }
}

pub fn init_windows(app: &App) -> tauri::Result<()> {
    app.manage(PetDragState::default());
    let config = app
        .state::<AppState>()
        .core
        .get_config()
        .map_err(io::Error::other)?;
    app.manage(BubbleAnchorState::new(&config.pet_ui.bubble));
    // Build WebView windows only after their IPC state is managed.
    let pet = ensure_window(app, "pet", None)?;
    let settings = ensure_window(app, "settings", Some(config.pet_ui.dark_mode))?;
    let bubble = ensure_window(app, "bubble", None)?;
    #[cfg(windows)]
    sync_bubble_acrylic(app.handle(), config.pet_ui.bubble.system_acrylic_enabled);
    let path = app.path().app_config_dir()?.join("pet-window.state");

    if let Some(geometry) = Geometry::load(&path)? {
        geometry.restore(&pet)?;
    }
    app.manage(remember_geometry(
        app.handle().clone(),
        &pet,
        path,
        app.state::<PetDragState>().0.clone(),
    )?);
    let settings_for_events = settings.clone();
    settings.listen(SETTINGS_READY, move |event| {
        let Ok(revision) = serde_json::from_str::<u32>(event.payload()) else {
            return;
        };
        let settings = settings_for_events.clone();
        let _ = settings_for_events.run_on_main_thread(move || {
            let app = settings.app_handle();
            if let Err(err) = sync_settings_theme(app, Some(revision)) {
                eprintln!("Could not show the ready settings window: {err}");
            }
        });
    });
    let settings_for_close = settings.clone();
    settings.on_window_event(move |event| {
        if let WindowEvent::CloseRequested { api, .. } = event {
            match hide_settings(settings_for_close.app_handle()) {
                Ok(()) => api.prevent_close(),
                Err(err) => eprintln!("Could not hide the settings window: {err}"),
            }
        }
    });
    let bubble_for_close = bubble.clone();
    bubble.on_window_event(move |event| {
        if let WindowEvent::CloseRequested { api, .. } = event {
            match bubble_for_close.hide() {
                Ok(()) => api.prevent_close(),
                Err(err) => eprintln!("Could not hide the bubble window: {err}"),
            }
        }
    });

    pet.set_always_on_top(config.window.always_on_top)?;
    bubble.set_always_on_top(config.window.always_on_top)?;
    pet.set_ignore_cursor_events(true)?;
    if !pet.is_visible()? {
        pet.show()?;
    }
    let _ = sync_bubble_to_pet(app.handle());
    Ok(())
}

fn ensure_window(
    app: &App,
    label: &str,
    settings_dark: Option<bool>,
) -> tauri::Result<WebviewWindow> {
    if let Some(dark) = settings_dark {
        app.manage(SettingsWindowState::new(dark));
    }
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
    let builder = WebviewWindowBuilder::from_config(app.handle(), config)?;
    if let Some(dark) = settings_dark {
        let builder =
            builder
                .background_color(settings_color(dark))
                .on_page_load(|settings, event| {
                    if event.event() == tauri::webview::PageLoadEvent::Started {
                        settings
                            .state::<SettingsWindowState>()
                            .lock()
                            .invalidate_document();
                    } else if let Err(err) = sync_settings_theme(settings.app_handle(), None) {
                        eprintln!("Could not initialize the settings document theme: {err}");
                    }
                });
        // Choose the native caption theme before DWM ever shows the HWND.
        #[cfg(windows)]
        let builder = builder.theme(Some(settings_caption_theme(dark)));
        return builder.build();
    }
    builder.build()
}

fn get_window(app: &AppHandle, label: &str) -> tauri::Result<WebviewWindow> {
    app.get_webview_window(label).ok_or_else(|| {
        io::Error::new(io::ErrorKind::NotFound, format!("Window {label} not found")).into()
    })
}

struct SettingsWindowState(Mutex<SettingsPresentation>);

struct SettingsPresentation {
    native_dark: bool,
    revision: u32,
    document_ready: bool,
    next_request: u64,
    scheduled_fallback: Option<(u32, u64)>,
    pending: Option<SettingsOpenRequest>,
}

#[derive(Default)]
struct SettingsOpenRequest {
    id: u64,
    section: Option<String>,
}

impl SettingsWindowState {
    fn new(dark: bool) -> Self {
        Self(Mutex::new(SettingsPresentation {
            native_dark: dark,
            revision: 0,
            document_ready: false,
            next_request: 0,
            scheduled_fallback: None,
            pending: None,
        }))
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, SettingsPresentation> {
        self.0.lock().unwrap()
    }
}

impl SettingsPresentation {
    fn invalidate_document(&mut self) {
        self.revision = self.revision.wrapping_add(1);
        self.document_ready = false;
    }

    fn acknowledge_document(&mut self, revision: u32) {
        if revision == self.revision {
            self.document_ready = true;
        }
    }

    fn request(&mut self, section: Option<String>) {
        let pending = self.pending.get_or_insert_with(|| {
            self.next_request = self.next_request.wrapping_add(1);
            SettingsOpenRequest { id: self.next_request, section: None }
        });
        if section.is_some() {
            pending.section = section;
        }
    }

    fn schedule_fallback(&mut self) -> Option<(u32, u64)> {
        let pending = self.pending.as_ref()?;
        let ticket = (self.revision, pending.id);
        if self.document_ready || self.scheduled_fallback == Some(ticket) {
            return None;
        }
        self.scheduled_fallback = Some(ticket);
        Some(ticket)
    }

    fn should_show_after_timeout(&self, ticket: (u32, u64)) -> bool {
        !self.document_ready && self.pending.as_ref()
            .is_some_and(|pending| (self.revision, pending.id) == ticket)
    }

    fn take_ready_request(&mut self) -> Option<SettingsOpenRequest> {
        if self.document_ready {
            self.pending.take()
        } else {
            None
        }
    }
}

fn settings_color(dark: bool) -> Color {
    if dark {
        SETTINGS_DARK
    } else {
        SETTINGS_LIGHT
    }
}

#[cfg(windows)]
fn settings_caption_theme(dark: bool) -> tauri::Theme {
    if dark {
        tauri::Theme::Dark
    } else {
        tauri::Theme::Light
    }
}

// Presentation, theme updates, and hides are serialized on the event-loop thread.
fn sync_settings_theme(app: &AppHandle, acknowledged: Option<u32>) -> tauri::Result<()> {
    let settings = get_window(app, "settings")?;
    let dark = app
        .state::<AppState>()
        .core
        .get_config()
        .map_err(io::Error::other)?
        .pet_ui
        .dark_mode;
    let state = app.state::<SettingsWindowState>();
    let theme_changed = state.lock().native_dark != dark;
    if theme_changed {
        #[cfg(windows)]
        settings.set_theme(Some(settings_caption_theme(dark)))?;
        settings.set_background_color(Some(settings_color(dark)))?;
        let mut state = state.lock();
        state.native_dark = dark;
        state.invalidate_document();
    }
    let (revision, request, fallback) = {
        let mut state = state.lock();
        if let Some(revision) = acknowledged {
            state.acknowledge_document(revision);
        }
        let revision = (!state.document_ready && (theme_changed || acknowledged.is_none()))
            .then_some(state.revision);
        (revision, state.take_ready_request(), state.schedule_fallback())
    };
    if let Some(ticket) = fallback {
        let app = app.clone();
        tauri::async_runtime::spawn(async move {
            tokio::time::sleep(Duration::from_millis(850)).await;
            let handle = app.clone();
            let _ = app.run_on_main_thread(move || {
                let show = handle.state::<SettingsWindowState>().lock().should_show_after_timeout(ticket);
                if !show {
                    return;
                }
                if let Err(error) = show_settings_window(&handle) {
                    eprintln!("Could not show settings after ready timeout: {error}");
                }
                if let Err(error) = sync_settings_theme(&handle, None) {
                    eprintln!("Could not retry the settings theme handshake: {error}");
                }
            });
        });
    }
    if let Some(revision) = revision {
        settings.eval(format!(
            "window.__nihoncoSettingsTheme = {{dark: {dark}, revision: {revision}}}; \
             window.__nihoncoApplySettingsTheme?.();"
        ))?;
    }
    if let Some(request) = request {
        present_settings(app, request)?;
    }
    Ok(())
}

fn show_settings_window(app: &AppHandle) -> tauri::Result<()> {
    let settings = get_window(app, "settings")?;
    show_if_hidden(&settings)?;
    settings.set_focus()
}

fn present_settings(app: &AppHandle, request: SettingsOpenRequest) -> tauri::Result<()> {
    show_settings_window(app)?;
    if let Some(section) = request.section {
        app.emit_to("settings", "settings-section-requested", section)?;
    }
    Ok(())
}

fn on_settings_main_thread(
    app: &AppHandle,
    action: impl FnOnce(&AppHandle) -> tauri::Result<()> + Send + 'static,
) -> tauri::Result<()> {
    let handle = app.clone();
    let (send, receive) = mpsc::sync_channel(1);
    app.run_on_main_thread(move || {
        let _ = send.send(action(&handle));
    })?;
    receive.recv().map_err(io::Error::other)?
}

pub fn show_settings(app: &AppHandle) -> tauri::Result<()> {
    show_settings_section(app, None)
}

pub fn show_settings_section(app: &AppHandle, section: Option<String>) -> tauri::Result<()> {
    on_settings_main_thread(app, move |app| {
        app.state::<SettingsWindowState>().lock().request(section);
        sync_settings_theme(app, None)
    })
}

pub fn hide_settings(app: &AppHandle) -> tauri::Result<()> {
    on_settings_main_thread(app, |app| {
        app.state::<SettingsWindowState>().lock().pending = None;
        get_window(app, "settings")?.hide()
    })
}

fn show_if_hidden(window: &WebviewWindow) -> tauri::Result<()> {
    if window.is_minimized()? {
        window.unminimize()?;
    }
    if !window.is_visible()? {
        window.show()?;
    }
    Ok(())
}

pub fn show_pet(app: &AppHandle) -> tauri::Result<()> {
    let pet = get_window(app, "pet")?;
    show_if_hidden(&pet)?;
    pet.set_focus()?;
    app.state::<AppState>()
        .set_pet_visible(true)
        .map_err(io::Error::other)?;
    sync_bubble_visibility_with_pet(app, true)
}

pub fn reveal_pet(app: &AppHandle) -> tauri::Result<()> {
    let pet = get_window(app, "pet")?;
    if pet.is_minimized()? {
        pet.unminimize()?;
    }
    if !pet.is_visible()? {
        pet.show()?;
        app.state::<AppState>()
            .set_pet_visible(true)
            .map_err(io::Error::other)?;
    }
    sync_bubble_visibility_with_pet(app, true)
}

pub fn hide_pet(app: &AppHandle) -> tauri::Result<()> {
    let pet = get_window(app, "pet")?;
    let _ = sync_bubble_visibility_with_pet(app, false);
    pet.hide()?;
    app.state::<AppState>()
        .set_pet_visible(false)
        .map_err(io::Error::other)?;
    Ok(())
}

pub fn toggle_pet(app: &AppHandle) -> tauri::Result<()> {
    let pet = get_window(app, "pet")?;
    if pet.is_visible()? && !pet.is_minimized()? {
        hide_pet(app)
    } else {
        show_pet(app)
    }
}

pub fn toggle_pet_on_top(app: &AppHandle) -> tauri::Result<()> {
    let pet = get_window(app, "pet")?;
    let next = !pet.is_always_on_top()?;
    pet.set_always_on_top(next)?;
    if let Some(bubble) = app.get_webview_window("bubble") {
        let _ = bubble.set_always_on_top(next);
    }
    Ok(())
}

pub fn set_pet_toolbar_height(
    app: &AppHandle,
    height: f64,
    compact_base_height: Option<f64>,
) -> tauri::Result<f64> {
    let state = app.state::<BubbleAnchorState>();
    if height.is_finite() && height >= 0.0 {
        if let Ok(mut stored) = state.toolbar.lock() {
            *stored = PetToolbarGeometry {
                height: height.min(if compact_base_height.is_some() {
                    3000.0
                } else {
                    1000.0
                }),
                compact_base_height: compact_base_height
                    .filter(|base| base.is_finite() && *base >= 0.0),
            };
        }
        sync_bubble_to_pet(app)?;
    }
    let limit = *state
        .toolbar_limit
        .lock()
        .unwrap_or_else(|err| err.into_inner());
    Ok(limit)
}

pub fn set_bubble_visible(app: &AppHandle, visible: bool) -> tauri::Result<BubbleGeometryDto> {
    let state = app.state::<BubbleAnchorState>();
    state.visible.store(visible, Ordering::Release);
    let dto = sync_bubble_to_pet(app)?;
    if let Some(bubble) = app.get_webview_window("bubble") {
        let pet_visible = app
            .get_webview_window("pet")
            .and_then(|pet| Some(pet.is_visible().ok()? && !pet.is_minimized().ok()?))
            .unwrap_or(false);
        if visible && pet_visible {
            if !bubble.is_visible()? {
                bubble.show()?;
            }
        } else if bubble.is_visible()? {
            bubble.hide()?;
        }
    }
    Ok(dto)
}

pub fn set_bubble_geometry(
    app: &AppHandle,
    width: u32,
    height: u32,
    offset_y: f32,
    scale: f32,
    _recenter: bool,
) -> tauri::Result<BubbleGeometryDto> {
    {
        let state = app.state::<BubbleAnchorState>();
        if let Ok(mut geom) = state.geometry.lock() {
            geom.width = width;
            geom.height = height;
            if offset_y.is_finite() {
                geom.offset_y = offset_y;
            }
            if scale.is_finite() {
                geom.scale = scale;
            }
        };
    }
    sync_bubble_to_pet(app)
}

pub fn get_bubble_geometry(app: &AppHandle) -> tauri::Result<BubbleGeometryDto> {
    let pet = get_window(app, "pet")?;
    let (wa_w, wa_h) = monitor_logical_work_area(&pet)?;
    let raw = app
        .state::<BubbleAnchorState>()
        .geometry
        .lock()
        .map(|g| *g)
        .unwrap_or(BubbleAnchorGeometry::from(&BubbleConfig::default()));
    Ok(compute_clamped_bubble(
        raw.width,
        raw.height,
        raw.offset_y,
        raw.scale,
        wa_w,
        wa_h,
    ))
}

pub fn sync_bubble_from_config(app: &AppHandle) -> tauri::Result<BubbleGeometryDto> {
    let cfg = app
        .state::<AppState>()
        .core
        .get_config()
        .map_err(io::Error::other)?;
    {
        let state = app.state::<BubbleAnchorState>();
        if let Ok(mut geom) = state.geometry.lock() {
            *geom = BubbleAnchorGeometry::from(&cfg.pet_ui.bubble);
        };
    }
    #[cfg(windows)]
    sync_bubble_acrylic(app, cfg.pet_ui.bubble.system_acrylic_enabled);
    sync_bubble_to_pet(app)
}

#[cfg(windows)]
fn sync_bubble_acrylic(app: &AppHandle, enabled: bool) {
    use tauri::window::{Color, Effect, EffectsBuilder};
    use windows_sys::Win32::Foundation::HWND;

    #[link(name = "dwmapi")]
    unsafe extern "system" {
        fn DwmSetWindowAttribute(
            hwnd: HWND,
            attribute: u32,
            value: *const std::ffi::c_void,
            size: u32,
        ) -> i32;
    }

    const DWMWA_WINDOW_CORNER_PREFERENCE: u32 = 33;
    const DWMWCP_DEFAULT: u32 = 0;
    const DWMWCP_ROUND: u32 = 2;

    let Some(bubble) = app.get_webview_window("bubble") else {
        return;
    };
    let requested = app.state::<BubbleAnchorState>().acrylic_requested.clone();
    if requested.swap(enabled, Ordering::AcqRel) == enabled {
        return;
    }
    let window = bubble.clone();
    let _ = bubble.run_on_main_thread(move || {
        if requested.load(Ordering::Acquire) != enabled {
            return;
        }
        let effects = enabled.then(|| {
            EffectsBuilder::new()
                .effect(Effect::Acrylic)
                .color(Color(0, 0, 0, 32))
                .build()
        });
        let _ = window.set_effects(effects);
        if let Ok(hwnd) = window.hwnd() {
            let preference = if enabled {
                DWMWCP_ROUND
            } else {
                DWMWCP_DEFAULT
            };
            // The window owns the HWND. Older Windows versions can reject this attribute.
            unsafe {
                DwmSetWindowAttribute(
                    hwnd.0.cast(),
                    DWMWA_WINDOW_CORNER_PREFERENCE,
                    (&raw const preference).cast(),
                    std::mem::size_of_val(&preference) as u32,
                );
            }
        }
    });
}

fn sync_bubble_visibility_with_pet(app: &AppHandle, pet_visible: bool) -> tauri::Result<()> {
    let Some(bubble) = app.get_webview_window("bubble") else {
        return Ok(());
    };
    let want_visible = app
        .state::<BubbleAnchorState>()
        .visible
        .load(Ordering::Acquire);
    if pet_visible && want_visible {
        let _ = sync_bubble_to_pet(app);
        if !bubble.is_visible()? {
            bubble.show()?;
        }
    } else if bubble.is_visible()? {
        bubble.hide()?;
    }
    Ok(())
}

pub fn sync_bubble_to_pet(app: &AppHandle) -> tauri::Result<BubbleGeometryDto> {
    let pet = get_window(app, "pet")?;
    let Some(bubble) = app.get_webview_window("bubble") else {
        return get_bubble_geometry(app);
    };
    let (dpi, area_pos, area_size) = cached_monitor_work_area(app, &pet)?;
    let wa_w = (f64::from(area_size.width) / dpi).floor().max(640.0);
    let wa_h = (f64::from(area_size.height) / dpi).floor().max(480.0);

    let raw = app
        .state::<BubbleAnchorState>()
        .geometry
        .lock()
        .map(|g| *g)
        .unwrap_or(BubbleAnchorGeometry::from(&BubbleConfig::default()));
    let clamped =
        compute_clamped_bubble(raw.width, raw.height, raw.offset_y, raw.scale, wa_w, wa_h);

    let mut bubble_phys_size = PhysicalSize::new(
        (f64::from(clamped.width) * dpi).round().max(1.0) as u32,
        (f64::from(clamped.height) * dpi).round().max(1.0) as u32,
    );

    let state = app.state::<BubbleAnchorState>();
    let toolbar = state.toolbar();
    if let Some(pet_geom) = Geometry::capture(&pet)? {
        let (height, limit, clearance) =
            toolbar.fit_bubble(pet_geom, area_pos.y, bubble_phys_size.height, dpi);
        bubble_phys_size.height = height;
        state.update_toolbar_limit(app, limit);
        let offset_y_phys = (f64::from(clamped.offset_y) * dpi).round() as i32;
        let pos = compute_bubble_physical_position(
            pet_geom.position,
            pet_geom.size,
            bubble_phys_size,
            offset_y_phys,
            area_pos,
            area_size,
            clearance,
        );
        let resize = bubble.inner_size().ok() != Some(bubble_phys_size);
        let reposition = bubble.outer_position().ok() != Some(pos);
        if !resize && !reposition {
            return Ok(clamped);
        }
        // Toolbar measurements can request a new fit while the bubble is being
        // dragged. Let the drag own the window until it commits its offset.
        if state.dragging.load(Ordering::Acquire) {
            return Ok(clamped);
        }
        #[cfg(windows)]
        {
            if let Ok(hwnd) = bubble.hwnd() {
                if drag::set_window_bounds_atomic(
                    hwnd.0 as isize,
                    pos.x,
                    pos.y,
                    bubble_phys_size.width as i32,
                    bubble_phys_size.height as i32,
                ) {
                    return Ok(clamped);
                }
            }
        }
        if resize {
            let _ = bubble.set_size(bubble_phys_size);
        }
        if reposition {
            let _ = bubble.set_position(pos);
        }
    } else {
        state.update_toolbar_limit(app, 0.0);
        if bubble.inner_size().ok() != Some(bubble_phys_size) {
            let _ = bubble.set_size(bubble_phys_size);
        }
    }
    Ok(clamped)
}

pub fn begin_bubble_drag(app: &AppHandle) -> tauri::Result<BubbleGeometryDto> {
    #[cfg(windows)]
    {
        let state = app.state::<BubbleAnchorState>();
        let Some(active) = drag::ActiveDrag::begin(&state.dragging) else {
            return get_bubble_geometry(app);
        };
        let pet = get_window(app, "pet")?;
        let bubble = get_window(app, "bubble")?;
        let (dpi, area_pos, area_size) = cached_monitor_work_area(app, &pet)?;
        let wa_w = (f64::from(area_size.width) / dpi).floor().max(640.0);
        let wa_h = (f64::from(area_size.height) / dpi).floor().max(480.0);
        let raw = state
            .geometry
            .lock()
            .map(|g| *g)
            .unwrap_or(BubbleAnchorGeometry::from(&BubbleConfig::default()));
        let clamped =
            compute_clamped_bubble(raw.width, raw.height, raw.offset_y, raw.scale, wa_w, wa_h);
        let Some(pet_geom) = Geometry::capture(&pet)? else {
            return Ok(clamped);
        };
        let mut bubble_phys_size = PhysicalSize::new(
            (f64::from(clamped.width) * dpi).round().max(1.0) as u32,
            (f64::from(clamped.height) * dpi).round().max(1.0) as u32,
        );
        let (height, _, clearance) =
            state
                .toolbar()
                .fit_bubble(pet_geom, area_pos.y, bubble_phys_size.height, dpi);
        bubble_phys_size.height = height;
        let head_overlap = (f64::from(pet_geom.size.height) * 0.05).round() as i32;
        let base_y = pet_geom.position.y + head_overlap - (bubble_phys_size.height as i32);
        let area_min_y = area_pos.y;
        let area_max_y = (area_pos.y
            + area_size.height.saturating_sub(bubble_phys_size.height) as i32)
            .max(area_min_y);
        let range_min_y = base_y + (f64::from(BUBBLE_OFFSET_Y_RANGE.0) * dpi).round() as i32;
        let range_max_y = base_y + (f64::from(BUBBLE_OFFSET_Y_RANGE.1) * dpi).round() as i32;
        let min_y = area_min_y.max(range_min_y);
        let pet_menu_max_y = pet_geom.position.y + pet_geom.size.height as i32
            - clearance
            - bubble_phys_size.height as i32;
        let max_y = area_max_y.min(range_max_y).min(pet_menu_max_y).max(min_y);

        let bubble_outer = bubble.outer_position()?;
        let drag_result = drag::follow_bubble_vertical(
            bubble.hwnd()?.0 as isize,
            bubble_outer.x,
            bubble_outer.y,
            min_y,
            max_y,
        );
        if let Ok(final_y) = drag_result.as_ref() {
            let next_offset_y = ((f64::from(*final_y - base_y) / dpi).round() as f32)
                .clamp(BUBBLE_OFFSET_Y_RANGE.0, BUBBLE_OFFSET_Y_RANGE.1);
            if let Ok(mut geom) = state.geometry.lock() {
                geom.offset_y = next_offset_y;
            }
        }
        drop(active);
        let synced = sync_bubble_to_pet(app);
        drag_result?;
        synced
    }
    #[cfg(not(windows))]
    {
        get_bubble_geometry(app)
    }
}

fn cached_monitor_work_area(
    app: &AppHandle,
    pet: &WebviewWindow,
) -> tauri::Result<(f64, PhysicalPosition<i32>, PhysicalSize<u32>)> {
    let state = app.state::<BubbleAnchorState>();
    if let Ok(cache) = state.work_area_cache.lock() {
        if let Some(entry) = *cache {
            if entry.captured_at.elapsed() < Duration::from_millis(500) {
                return Ok((entry.dpi, entry.pos, entry.size));
            }
        }
    }
    let dpi = pet.scale_factor().unwrap_or(1.0).max(0.5);
    let (pos, size) = monitor_work_area(pet)?;
    if let Ok(mut cache) = state.work_area_cache.lock() {
        *cache = Some(CachedMonitorWorkArea {
            dpi,
            pos,
            size,
            captured_at: Instant::now(),
        });
    }
    Ok((dpi, pos, size))
}

fn monitor_work_area(
    pet: &WebviewWindow,
) -> tauri::Result<(PhysicalPosition<i32>, PhysicalSize<u32>)> {
    let monitor = pet.current_monitor()?.or(pet.primary_monitor()?);
    if let Some(monitor) = monitor {
        let area = monitor.work_area();
        Ok((area.position, area.size))
    } else {
        Ok((PhysicalPosition::new(0, 0), PhysicalSize::new(1920, 1080)))
    }
}

fn monitor_logical_work_area(pet: &WebviewWindow) -> tauri::Result<(f64, f64)> {
    let dpi = pet.scale_factor().unwrap_or(1.0).max(0.5);
    let (_, area_size) = monitor_work_area(pet)?;
    Ok((
        (f64::from(area_size.width) / dpi).floor().max(640.0),
        (f64::from(area_size.height) / dpi).floor().max(480.0),
    ))
}

fn compute_clamped_bubble(
    width: u32,
    height: u32,
    offset_y: f32,
    scale: f32,
    wa_w: f64,
    wa_h: f64,
) -> BubbleGeometryDto {
    let min_area = f64::from(BUBBLE_MIN_WIDTH * BUBBLE_MIN_HEIGHT);
    let max_area = ((wa_w * wa_h) / 8.0).max(min_area);
    let max_width = (wa_w * 0.55).clamp(260.0, 1400.0).floor() as u32;
    let max_height = (wa_h * 0.55).clamp(160.0, 900.0).floor() as u32;

    let mut w = width.clamp(BUBBLE_MIN_WIDTH, max_width);
    let mut h = height.clamp(BUBBLE_MIN_HEIGHT, max_height);
    let area = f64::from(w) * f64::from(h);
    if area > max_area {
        let ratio = (max_area / area).sqrt();
        w = ((f64::from(w) * ratio).floor() as u32).clamp(BUBBLE_MIN_WIDTH, max_width);
        h = ((f64::from(h) * ratio).floor() as u32).clamp(BUBBLE_MIN_HEIGHT, max_height);
        let max_area_u32 = max_area.floor() as u32;
        if u64::from(w) * u64::from(h) > u64::from(max_area_u32) {
            if w == BUBBLE_MIN_WIDTH {
                h = (max_area_u32 / w).clamp(BUBBLE_MIN_HEIGHT, max_height);
            } else {
                w = (max_area_u32 / h).clamp(BUBBLE_MIN_WIDTH, max_width);
            }
        }
    }

    BubbleGeometryDto {
        width: w,
        height: h,
        offset_y: if offset_y.is_finite() {
            offset_y.clamp(BUBBLE_OFFSET_Y_RANGE.0, BUBBLE_OFFSET_Y_RANGE.1)
        } else {
            0.0
        },
        scale: if scale.is_finite() {
            scale.clamp(BUBBLE_SCALE_RANGE.0, BUBBLE_SCALE_RANGE.1)
        } else {
            1.0
        },
        max_width,
        max_height,
        max_area: max_area.floor() as u32,
    }
}

fn compute_bubble_physical_position(
    pet_pos: PhysicalPosition<i32>,
    pet_size: PhysicalSize<u32>,
    bubble_size: PhysicalSize<u32>,
    offset_y_phys: i32,
    area_pos: PhysicalPosition<i32>,
    area_size: PhysicalSize<u32>,
    toolbar_clearance_phys: i32,
) -> PhysicalPosition<i32> {
    let pet_center_x = pet_pos.x + (pet_size.width as i32) / 2;
    let raw_x = pet_center_x - (bubble_size.width as i32) / 2;
    let max_x = area_pos.x + area_size.width.saturating_sub(bubble_size.width) as i32;
    let x = raw_x.clamp(area_pos.x, max_x.max(area_pos.x));

    let head_overlap = (f64::from(pet_size.height) * 0.05).round() as i32;
    let raw_y = pet_pos.y + head_overlap - (bubble_size.height as i32) + offset_y_phys;
    let max_y = area_pos.y + area_size.height.saturating_sub(bubble_size.height) as i32;
    let pet_menu_max_y =
        pet_pos.y + pet_size.height as i32 - toolbar_clearance_phys - bubble_size.height as i32;
    let y = raw_y.clamp(area_pos.y, max_y.min(pet_menu_max_y).max(area_pos.y));
    PhysicalPosition::new(x, y)
}

pub fn quit(app: &AppHandle) {
    app.state::<AppState>().memory_scheduler.shutdown();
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

#[cfg(not(windows))]
fn start_pet_drag(app: &AppHandle) -> tauri::Result<()> {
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
        let linked = app.get_webview_window("bubble").and_then(|bubble| {
            if !bubble.is_visible().ok()? {
                return None;
            }
            let bpos = bubble.outer_position().ok()?;
            let hwnd = bubble.hwnd().ok()?.0 as isize;
            Some(drag::LinkedWindow {
                hwnd,
                dx: bpos.x - outer.x,
                dy: bpos.y - outer.y,
            })
        });
        let result = drag::follow_cursor(
            pet.hwnd()?.0 as isize,
            grab_x + f64::from(inner.x - outer.x),
            grab_y + f64::from(inner.y - outer.y),
            linked,
        );

        // The native moves are posted to the window thread. Capture the final geometry there.
        let writer = app.state::<GeometryWriter>().inner().clone();
        let app_for_sync = app.clone();
        let (send, receive) = mpsc::sync_channel(1);
        app.run_on_main_thread(move || {
            app_for_sync
                .state::<BubbleAnchorState>()
                .invalidate_work_area();
            let _ = sync_bubble_to_pet(&app_for_sync);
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

pub fn zoom_pet(app: &AppHandle, factor: f64) -> tauri::Result<f64> {
    if !factor.is_finite() || factor <= 0.0 {
        return Err(io::Error::new(io::ErrorKind::InvalidInput, "Invalid zoom factor").into());
    }

    let pet = get_window(app, "pet")?;
    let Some(geometry) = Geometry::capture(&pet)? else {
        return Ok(1.0);
    };
    let cursor = pet.cursor_position()?;
    let monitor = pet
        .monitor_from_point(cursor.x, cursor.y)?
        .or(pet.current_monitor()?);
    let Some(monitor) = monitor else {
        return Ok(1.0);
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
        return Ok(1.0);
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
    pet.set_position(position)?;
    let _ = sync_bubble_to_pet(app);
    Ok(factor)
}

pub fn reset_pet_zoom(app: &AppHandle) -> tauri::Result<()> {
    let pet = get_window(app, "pet")?;
    let (Some(old), Some(monitor)) = (Geometry::capture(&pet)?, pet.current_monitor()?) else {
        return Ok(());
    };
    let defaults = app
        .config()
        .app
        .windows
        .iter()
        .find(|w| w.label == "pet")
        .ok_or_else(|| io::Error::other("找不到桌宠默认窗口尺寸"))?;
    let area = monitor.work_area();
    let dpi = monitor.scale_factor();
    let size = PhysicalSize::new(
        ((defaults.width * dpi).round() as u32).min(area.size.width),
        ((defaults.height * dpi).round() as u32).min(area.size.height),
    );
    let width = f64::from(old.size.width);
    let height = f64::from(old.size.height);
    let position = PhysicalPosition::new(
        zoom_origin(
            f64::from(old.position.x) + width / 2.,
            old.position.x,
            width,
            size.width,
            area.position.x,
            area.size.width,
        ),
        zoom_origin(
            f64::from(old.position.y) + height,
            old.position.y,
            height,
            size.height,
            area.position.y,
            area.size.height,
        ),
    );
    if size != old.size {
        pet.set_size(size)?;
    }
    if position != old.position {
        pet.set_position(position)?;
    }
    sync_bubble_to_pet(app).map(drop)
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
    fn min_physical_size(dpi: f64) -> PhysicalSize<u32> {
        let scale = if dpi.is_finite() { dpi.max(0.5) } else { 1.0 };
        PhysicalSize::new(
            (f64::from(MIN_WIDTH) * scale).round() as u32,
            (f64::from(MIN_HEIGHT) * scale).round() as u32,
        )
    }

    fn capture(pet: &WebviewWindow) -> tauri::Result<Option<Self>> {
        if pet.is_minimized()? || pet.is_maximized()? {
            return Ok(None);
        }
        let size = pet.inner_size()?;
        let position = pet.outer_position()?;
        let min = Self::min_physical_size(pet.scale_factor().unwrap_or(1.0));
        // Ignore transient Windows minimized stub rects (e.g. 199x34 or -32000,-32000).
        let valid = size.width >= min.width
            && size.height >= min.height
            && position.x > -16_000
            && position.y > -16_000;
        Ok(valid.then_some(Self { position, size }))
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
            (size.width >= MIN_WIDTH
                && size.height >= MIN_HEIGHT
                && position.x > -16_000
                && position.y > -16_000)
                .then_some(Self { position, size })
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
        let min = Self::min_physical_size(monitor.scale_factor());
        let min_w = min.width.min(area.size.width);
        let min_h = min.height.min(area.size.height);
        let size = PhysicalSize::new(
            self.size.width.clamp(min_w, area.size.width),
            self.size.height.clamp(min_h, area.size.height),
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
    app: AppHandle,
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
            if let Err(err) = hide_pet(&app) {
                eprintln!("Could not hide the pet window: {err}");
            }
        }
        WindowEvent::Moved(_) | WindowEvent::Resized(_) => {
            if dragging.load(Ordering::Acquire) {
                return;
            }
            app.state::<BubbleAnchorState>().invalidate_work_area();
            let _ = sync_bubble_to_pet(&app);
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
    fn compact_toolbar_raises_bubble_until_work_area_top() {
        let area = PhysicalPosition::new(-1280, -100);
        let pet = Geometry {
            position: PhysicalPosition::new(-800, -60),
            size: PhysicalSize::new(420, 540),
        };
        let dpi = 1.25;
        let position_at_height = |height| {
            let toolbar = PetToolbarGeometry {
                height,
                compact_base_height: Some(48.0),
            };
            let (height, limit, clearance) = toolbar.fit_bubble(pet, area.y, 300, dpi);
            let position = compute_bubble_physical_position(
                pet.position,
                pet.size,
                PhysicalSize::new(360, height),
                450,
                area,
                PhysicalSize::new(1280, 1040),
                clearance,
            );
            (position.y, height, limit)
        };
        let (rest_y, _, _) = position_at_height(48.0);
        let (raised_y, _, _) = position_at_height(148.0);
        let (top_y, bubble_height, limit) = position_at_height(600.0);
        assert_eq!(rest_y - raised_y, 125);
        assert_eq!(top_y, area.y);
        assert_eq!(position_at_height(limit).0, top_y);
        assert_eq!(
            f64::from(pet.position.y + pet.size.height as i32 - top_y - bubble_height as i32),
            limit * dpi + f64::from(toolbar_gap_phys(dpi))
        );
    }

    #[test]
    fn only_compact_toolbar_reserves_room_at_rest_for_a_tall_bubble() {
        let pet = Geometry {
            position: PhysicalPosition::new(0, 0),
            size: PhysicalSize::new(420, 350),
        };
        let toolbar = PetToolbarGeometry {
            height: 150.0,
            compact_base_height: Some(48.0),
        };
        assert_eq!(toolbar.fit_bubble(pet, 0, 400, 1.0), (298, 48.0, 52));
        let full = PetToolbarGeometry {
            height: 150.0,
            compact_base_height: None,
        };
        assert_eq!(full.fit_bubble(pet, 0, 400, 1.0), (400, 0.0, 154));
    }

    #[test]
    fn settings_cold_open_waits_and_delivers_latest_explicit_section_once() {
        let state = SettingsWindowState::new(true);
        let mut state = state.lock();
        state.request(Some("llm".into()));
        state.request(Some("resources".into()));
        state.request(None);
        assert!(state.take_ready_request().is_none());

        let revision = state.revision;
        state.acknowledge_document(revision);
        assert_eq!(
            state.take_ready_request().unwrap().section.as_deref(),
            Some("resources")
        );
        state.acknowledge_document(revision);
        assert!(state.take_ready_request().is_none());
    }

    #[test]
    fn settings_timeout_only_presents_the_pending_request_for_its_revision() {
        let state = SettingsWindowState::new(false);
        let mut state = state.lock();
        state.request(Some("llm".into()));
        let previous = state.schedule_fallback().unwrap();
        assert!(state.schedule_fallback().is_none());
        state.invalidate_document();
        assert!(!state.should_show_after_timeout(previous));
        let ticket = state.schedule_fallback().unwrap();
        assert!(state.should_show_after_timeout(ticket));
        assert!(state.take_ready_request().is_none());
        let revision = state.revision;
        state.acknowledge_document(revision);
        assert!(!state.should_show_after_timeout(ticket));
        assert_eq!(state.take_ready_request().unwrap().section.as_deref(), Some("llm"));
    }

    #[test]
    fn settings_warm_open_reuses_ready_document_but_rejects_old_theme_ack() {
        let state = SettingsWindowState::new(false);
        let mut state = state.lock();
        let old_revision = state.revision;
        state.acknowledge_document(old_revision);
        state.request(None);
        assert!(state.take_ready_request().unwrap().section.is_none());

        state.invalidate_document();
        state.request(Some("llm".into()));
        state.acknowledge_document(old_revision);
        assert!(state.take_ready_request().is_none());

        // Hide/X cancels a queued show, even if the replacement theme finishes later.
        state.pending = None;
        let revision = state.revision;
        state.acknowledge_document(revision);
        assert!(state.take_ready_request().is_none());
        state.request(Some("resources".into()));
        assert_eq!(
            state.take_ready_request().unwrap().section.as_deref(),
            Some("resources")
        );
    }

    #[test]
    fn corrupt_geometry_uses_window_defaults() -> io::Result<()> {
        let path =
            std::env::temp_dir().join(format!("nihonco-geometry-{}.state", std::process::id()));
        let result = (|| -> io::Result<()> {
            for corrupt in [
                b"10 20 0 540".as_slice(),
                b"0 0 199 34".as_slice(),
                b"-32000 -32000 420 540".as_slice(),
                b"\xff".as_slice(),
            ] {
                fs::write(&path, corrupt)?;
                assert!(Geometry::load(&path)?.is_none());
            }
            Ok(())
        })();
        let cleanup = fs::remove_file(path);
        result.and(cleanup)
    }

    #[test]
    fn bubble_clamps_to_eighth_of_monitor_area_and_centers_horizontally() {
        // 1920x1040 work area -> 1/8 = 249,600 px^2
        let clamped = compute_clamped_bubble(1000, 600, 0.0, 1.5, 1920.0, 1040.0);
        assert!(clamped.width >= BUBBLE_MIN_WIDTH);
        assert!(clamped.height >= BUBBLE_MIN_HEIGHT);
        assert!(
            u64::from(clamped.width) * u64::from(clamped.height) <= u64::from(clamped.max_area)
        );

        let pos = compute_bubble_physical_position(
            PhysicalPosition::new(800, 500),
            PhysicalSize::new(420, 540),
            PhysicalSize::new(360, 220),
            0,
            PhysicalPosition::new(0, 0),
            PhysicalSize::new(1920, 1040),
            100,
        );
        // Pet center X = 800 + 210 = 1010 -> bubble X = 1010 - 180 = 830
        assert_eq!(pos.x, 830);
        // Bubble bottom sits slightly above pet top (head_overlap = 27) -> 500 + 27 - 220 = 307
        assert_eq!(pos.y, 307);
    }
}
