use std::ffi::c_void;
use std::mem::size_of;
use std::ptr::null_mut;

use nihonco_core::dto::ScreenCaptureScope;
use nihonco_core::{CoreError, CoreResult};

use super::{blocked_title, Capture, Frame, Skip};

type Handle = *mut c_void;

const GWL_EXSTYLE: i32 = -20;
const WS_EX_TRANSPARENT: i32 = 0x20;
const WS_EX_TOOLWINDOW: i32 = 0x80;
const WS_EX_NOACTIVATE: i32 = 0x0800_0000;
const DWMWA_CLOAKED: u32 = 14;
const DESKTOP_READOBJECTS: u32 = 0x0001;
const UOI_NAME: i32 = 2;
const PW_RENDERFULLCONTENT: u32 = 2;
const SRCCOPY: u32 = 0x00cc_0020;
const CAPTUREBLT: u32 = 0x4000_0000;

#[repr(C)]
#[derive(Default, Clone, Copy, PartialEq, Eq)]
struct Rect {
    left: i32,
    top: i32,
    right: i32,
    bottom: i32,
}

impl Rect {
    fn dimensions(self) -> (i32, i32) {
        (self.right - self.left, self.bottom - self.top)
    }

    fn intersects(self, other: Self) -> bool {
        self.left < other.right
            && self.right > other.left
            && self.top < other.bottom
            && self.bottom > other.top
    }
}

#[repr(C)]
struct BitmapInfoHeader {
    size: u32,
    width: i32,
    height: i32,
    planes: u16,
    bits_per_pixel: u16,
    compression: u32,
    image_size: u32,
    x_pixels_per_meter: i32,
    y_pixels_per_meter: i32,
    colors_used: u32,
    colors_important: u32,
}

#[link(name = "user32")]
unsafe extern "system" {
    fn OpenInputDesktop(flags: u32, inherit: i32, access: u32) -> Handle;
    fn GetUserObjectInformationW(
        object: Handle,
        index: i32,
        info: *mut c_void,
        len: u32,
        needed: *mut u32,
    ) -> i32;
    fn CloseDesktop(desktop: Handle) -> i32;
    fn EnumWindows(callback: unsafe extern "system" fn(Handle, isize) -> i32, data: isize) -> i32;
    fn GetForegroundWindow() -> Handle;
    fn GetShellWindow() -> Handle;
    fn GetDesktopWindow() -> Handle;
    fn GetWindowThreadProcessId(window: Handle, process_id: *mut u32) -> u32;
    fn IsWindowVisible(window: isize) -> i32;
    fn IsIconic(window: Handle) -> i32;
    fn IsHungAppWindow(window: Handle) -> i32;
    fn GetWindowLongW(window: Handle, index: i32) -> i32;
    fn GetWindowRect(window: Handle, rect: *mut Rect) -> i32;
    fn GetWindowTextLengthW(window: Handle) -> i32;
    fn GetWindowTextW(window: Handle, text: *mut u16, max_count: i32) -> i32;
    fn GetSystemMetrics(index: i32) -> i32;
    fn GetDC(window: Handle) -> Handle;
    fn ReleaseDC(window: Handle, dc: Handle) -> i32;
    fn PrintWindow(window: Handle, dc: Handle, flags: u32) -> i32;
    fn SetThreadDpiAwarenessContext(context: Handle) -> Handle;
}

#[link(name = "dwmapi")]
unsafe extern "system" {
    fn DwmGetWindowAttribute(window: Handle, attribute: u32, value: *mut u32, size: u32) -> i32;
}

#[link(name = "gdi32")]
unsafe extern "system" {
    fn CreateCompatibleDC(dc: Handle) -> Handle;
    fn CreateDIBSection(
        dc: Handle,
        info: *const BitmapInfoHeader,
        usage: u32,
        bits: *mut *mut c_void,
        section: Handle,
        offset: u32,
    ) -> Handle;
    fn SelectObject(dc: Handle, object: Handle) -> Handle;
    fn BitBlt(
        dest: Handle,
        x: i32,
        y: i32,
        width: i32,
        height: i32,
        source: Handle,
        source_x: i32,
        source_y: i32,
        op: u32,
    ) -> i32;
    fn GdiFlush() -> i32;
    fn DeleteDC(dc: Handle) -> i32;
    fn DeleteObject(object: Handle) -> i32;
}

struct DpiContext(Handle);

impl Drop for DpiContext {
    fn drop(&mut self) {
        if !self.0.is_null() {
            // Restore the context on this pooled worker thread.
            unsafe { SetThreadDpiAwarenessContext(self.0) };
        }
    }
}

fn desktop_unlocked() -> bool {
    // A secure, locked, or unavailable input desktop must not be captured.
    unsafe {
        let desktop = OpenInputDesktop(0, 0, DESKTOP_READOBJECTS);
        if desktop.is_null() {
            return false;
        }
        let mut name = [0u16; 32];
        let ok = GetUserObjectInformationW(
            desktop,
            UOI_NAME,
            name.as_mut_ptr().cast(),
            size_of::<[u16; 32]>() as u32,
            null_mut(),
        );
        CloseDesktop(desktop);
        let end = name
            .iter()
            .position(|&unit| unit == 0)
            .unwrap_or(name.len());
        ok != 0 && String::from_utf16_lossy(&name[..end]).eq_ignore_ascii_case("Default")
    }
}

#[derive(Clone)]
struct Window {
    handle: Handle,
    title: String,
    rect: Rect,
    normal: bool,
    owned: bool,
}

fn process_id(handle: Handle) -> u32 {
    let mut pid = 0;
    unsafe { GetWindowThreadProcessId(handle, &mut pid) };
    pid
}

fn window_info(handle: Handle) -> Option<Window> {
    // EnumWindows supplies HWNDs belonging to the worker's desktop. A window may close
    // during enumeration, so verify that it still has a valid visible rectangle.
    unsafe {
        if IsWindowVisible(handle as isize) == 0
            || IsIconic(handle) != 0
            || handle == GetShellWindow()
            || handle == GetDesktopWindow()
        {
            return None;
        }
        let mut cloaked = 0u32;
        if DwmGetWindowAttribute(handle, DWMWA_CLOAKED, &mut cloaked, 4) >= 0 && cloaked != 0 {
            return None;
        }
        let mut rect = Rect::default();
        if GetWindowRect(handle, &mut rect) == 0
            || rect.right <= rect.left
            || rect.bottom <= rect.top
        {
            return None;
        }
        let flags = GetWindowLongW(handle, GWL_EXSTYLE);
        let length = GetWindowTextLengthW(handle);
        // The spare capacity also covers a caption growing between the two calls.
        let mut title = vec![0u16; (length as usize + 1).max(512)];
        let length = GetWindowTextW(handle, title.as_mut_ptr(), title.len() as i32);
        let title = String::from_utf16_lossy(&title[..length as usize]);
        let normal = !title.trim().is_empty()
            && flags & (WS_EX_TRANSPARENT | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE) == 0;
        Some(Window {
            handle,
            rect,
            title,
            normal,
            owned: process_id(handle) == std::process::id(),
        })
    }
}

fn desktop_windows() -> Vec<Window> {
    unsafe extern "system" fn collect(handle: Handle, data: isize) -> i32 {
        // The callback is synchronous and receives a live, exclusively borrowed vector.
        if let Some(window) = window_info(handle) {
            unsafe { &mut *(data as *mut Vec<Window>) }.push(window);
        }
        1
    }
    let mut windows: Vec<Window> = Vec::new();
    if unsafe { EnumWindows(collect, &mut windows as *mut Vec<Window> as isize) } == 0 {
        windows.clear();
    }
    windows
}

fn target(scope: ScreenCaptureScope, keywords: &[String]) -> Result<(Window, Rect), Skip> {
    unlocked_target(desktop_unlocked(), || desktop_target(scope, keywords))
}

fn unlocked_target(
    unlocked: bool,
    target: impl FnOnce() -> Result<(Window, Rect), Skip>,
) -> Result<(Window, Rect), Skip> {
    if unlocked {
        target()
    } else {
        Err(Skip::NoWindow)
    }
}

fn desktop_target(scope: ScreenCaptureScope, keywords: &[String]) -> Result<(Window, Rect), Skip> {
    let foreground = unsafe { GetForegroundWindow() };
    if foreground.is_null() {
        return Err(Skip::NoWindow);
    }
    let windows = desktop_windows();
    // SM_CXSCREEN / SM_CYSCREEN are the dimensions of the primary display at (0, 0).
    let primary = Rect {
        right: unsafe { GetSystemMetrics(0) },
        bottom: unsafe { GetSystemMetrics(1) },
        ..Default::default()
    };
    select_target(scope, keywords, foreground, &windows, primary)
}

fn select_target(
    scope: ScreenCaptureScope,
    keywords: &[String],
    foreground: Handle,
    windows: &[Window],
    primary: Rect,
) -> Result<(Window, Rect), Skip> {
    let foreground = windows
        .iter()
        .find(|window| !window.owned && window.handle == foreground);
    if let Some(keyword) = foreground.and_then(|window| blocked_title(&window.title, keywords)) {
        return Err(Skip::Privacy { keyword });
    }
    // When the pet or a shell overlay holds focus, continue through the visible Z-order.
    let window = foreground
        .filter(|window| window.normal)
        .or_else(|| windows.iter().find(|window| !window.owned && window.normal))
        .ok_or(Skip::NoWindow)?;
    if let Some(keyword) = blocked_title(&window.title, keywords) {
        return Err(Skip::Privacy { keyword });
    }
    let rect = match scope {
        ScreenCaptureScope::ActiveWindow => window.rect,
        ScreenCaptureScope::PrimaryScreen => {
            let rect = primary;
            // A background window can still be visible on the primary screen. Guard all
            // intersecting windows, including our settings window, conservatively, even if one is fully covered.
            if let Some(keyword) = windows.iter().find_map(|window| {
                window
                    .rect
                    .intersects(rect)
                    .then(|| blocked_title(&window.title, keywords))
                    .flatten()
            }) {
                return Err(Skip::Privacy { keyword });
            }
            rect
        }
    };
    Ok((window.clone(), rect))
}

pub(super) fn capture(
    scope: ScreenCaptureScope,
    keywords: &[String],
) -> CoreResult<Result<Capture, Skip>> {
    capture_with(scope, keywords, capture_pixels)
}

fn capture_with(
    scope: ScreenCaptureScope,
    keywords: &[String],
    pixels: impl FnOnce(ScreenCaptureScope, Handle, Rect) -> CoreResult<Frame>,
) -> CoreResult<Result<Capture, Skip>> {
    // PER_MONITOR_AWARE_V2 keeps window rectangles and capture buffers in physical pixels.
    let _dpi = DpiContext(unsafe { SetThreadDpiAwarenessContext(-4isize as Handle) });
    capture_checked(scope, || target(scope, keywords), pixels)
}

fn capture_checked(
    scope: ScreenCaptureScope,
    mut target: impl FnMut() -> Result<(Window, Rect), Skip>,
    pixels: impl FnOnce(ScreenCaptureScope, Handle, Rect) -> CoreResult<Frame>,
) -> CoreResult<Result<Capture, Skip>> {
    let (window, rect) = match target() {
        Ok(target) => target,
        Err(reason) => return Ok(Err(reason)),
    };
    let frame = pixels(scope, window.handle, rect)?;
    // Discard pixels if the target or privacy state changed while Windows was drawing.
    let (after, after_rect) = match target() {
        Ok(target) => target,
        Err(reason) => return Ok(Err(reason)),
    };
    if after.handle != window.handle || after.title != window.title || after_rect != rect {
        return Ok(Err(Skip::ChangedWindow));
    }
    Ok(Ok(Capture {
        target: window.handle as usize,
        title: window.title,
        frame,
    }))
}

fn capture_pixels(scope: ScreenCaptureScope, window: Handle, rect: Rect) -> CoreResult<Frame> {
    let (width, height) = rect.dimensions();
    let error = || CoreError::InvalidInput("Windows 无法获取当前画面".into());
    if !(1..=16_384).contains(&width)
        || !(1..=16_384).contains(&height)
        || width as u64 * height as u64 > 64 * 1024 * 1024
    {
        return Err(error());
    }
    let info = BitmapInfoHeader {
        size: size_of::<BitmapInfoHeader>() as u32,
        width,
        height: -height,
        planes: 1,
        bits_per_pixel: 32,
        compression: 0,
        image_size: 0,
        x_pixels_per_meter: 0,
        y_pixels_per_meter: 0,
        colors_used: 0,
        colors_important: 0,
    };
    // A top-down BI_RGB DIB exposes BGRA bytes directly. Every DC/object is released
    // here on the acquiring thread, after the selected bitmap has been restored.
    unsafe {
        let screen = GetDC(null_mut());
        if screen.is_null() {
            return Err(error());
        }
        let memory = CreateCompatibleDC(screen);
        let mut bits = null_mut();
        let bitmap = CreateDIBSection(screen, &info, 0, &mut bits, null_mut(), 0);
        let frame = if memory.is_null() || bitmap.is_null() || bits.is_null() {
            Err(error())
        } else {
            let old = SelectObject(memory, bitmap);
            if old.is_null() {
                Err(error())
            } else {
                let ok = match scope {
                    ScreenCaptureScope::ActiveWindow => {
                        IsHungAppWindow(window) == 0
                            && PrintWindow(window, memory, PW_RENDERFULLCONTENT) != 0
                    }
                    ScreenCaptureScope::PrimaryScreen => {
                        BitBlt(
                            memory,
                            0,
                            0,
                            width,
                            height,
                            screen,
                            rect.left,
                            rect.top,
                            SRCCOPY | CAPTUREBLT,
                        ) != 0
                    }
                };
                GdiFlush();
                let result = if ok {
                    let pixels = std::slice::from_raw_parts(
                        bits.cast::<u8>(),
                        width as usize * height as usize * 4,
                    );
                    Ok(Frame {
                        width: width as usize,
                        height: height as usize,
                        bgra: pixels.to_vec(),
                    })
                } else {
                    Err(error())
                };
                SelectObject(memory, old);
                result
            }
        };
        if !bitmap.is_null() {
            DeleteObject(bitmap);
        }
        if !memory.is_null() {
            DeleteDC(memory);
        }
        ReleaseDC(null_mut(), screen);
        frame
    }
}

#[cfg(test)]
mod native_tests {
    use std::os::windows::process::CommandExt;
    use std::process::{Child, Command};
    use std::thread;
    use std::time::{Duration, Instant};

    use super::*;

    #[link(name = "user32")]
    unsafe extern "system" {
        fn CreateWindowExW(
            ex_style: u32,
            class_name: *const u16,
            title: *const u16,
            style: u32,
            x: i32,
            y: i32,
            width: i32,
            height: i32,
            parent: Handle,
            menu: Handle,
            instance: Handle,
            param: Handle,
        ) -> Handle;
        fn DestroyWindow(window: Handle) -> i32;
        fn ShowWindow(window: Handle, command: i32) -> i32;
        fn SetWindowPos(
            window: isize,
            after: isize,
            x: i32,
            y: i32,
            width: i32,
            height: i32,
            flags: u32,
        ) -> i32;
        fn SetWindowTextW(window: Handle, title: *const u16) -> i32;
    }

    #[test]
    fn primary_privacy_manual_and_auto_requests() {
        use super::super::{capture_operation, ScreenPeekState};
        use crate::test_http::Receiver;
        use nihonco_core::CoreService;

        let receiver = Receiver::new();
        let core = CoreService::with_mocks();
        let mut cfg = core.get_config().unwrap();
        cfg.llm.base_url = receiver.address.clone();
        cfg.llm.api_key = "synthetic-main".into();
        cfg.screen_peek.auto_enabled = true;
        cfg.screen_peek.capture_scope = ScreenCaptureScope::PrimaryScreen;
        cfg.screen_peek.blocked_window_keywords = vec!["private".into()];
        core.update_config(cfg).unwrap();
        let primary = Rect {
            left: 0,
            top: 0,
            right: 800,
            bottom: 600,
        };
        let foreground = Window {
            handle: 1usize as Handle,
            title: "editor".into(),
            rect: primary,
            normal: true,
            owned: false,
        };
        for auto in [false, true] {
            for (owned, visible, intersects, unlocked, switched, allowed) in [
                (true, true, true, true, false, false),
                (false, true, true, true, false, false),
                (true, false, true, true, false, true),
                (false, false, true, true, false, true),
                (true, true, false, true, false, true),
                (false, true, false, true, false, true),
                (true, false, true, false, false, false),
                (true, false, true, true, true, false),
            ] {
                let admission = core
                    .admit_screen_peek(core.chat_generation(), auto)
                    .unwrap();
                let state = ScreenPeekState::default();
                let result =
                    capture_operation(&core, &state, &admission, auto, None, |scope, keywords| {
                        let mut windows = vec![foreground.clone()];
                        if visible {
                            windows.push(Window {
                                handle: 2usize as Handle,
                                title: "private settings".into(),
                                owned,
                                normal: true,
                                rect: if intersects {
                                    primary
                                } else {
                                    Rect {
                                        left: 800,
                                        right: 1000,
                                        ..primary
                                    }
                                },
                            });
                        }
                        let mut after = false;
                        capture_checked(
                            scope,
                            || {
                                unlocked_target(unlocked, || {
                                    if after && switched {
                                        windows[0].handle = 3usize as Handle;
                                    }
                                    after = true;
                                    select_target(
                                        scope,
                                        keywords,
                                        windows[0].handle,
                                        &windows,
                                        primary,
                                    )
                                })
                            },
                            |_, _, _| {
                                Ok(Frame {
                                    width: 16,
                                    height: 16,
                                    bgra: vec![0; 16 * 16 * 4],
                                })
                            },
                        )
                    });
                assert_eq!(matches!(result, Ok(Some(_))), allowed, "{result:?}");
                if !allowed {
                    assert_eq!(matches!(result, Ok(None)), auto);
                }
            }
        }
        let hits = receiver.finish();
        assert_eq!(hits.len(), 8);
        assert!(hits
            .iter()
            .all(|(p, k)| p.ends_with("/chat/completions") && k == "main"));
        println!("primary privacy: 8 blocked operations, 0 blocked posts; 8 control posts");
    }

    #[test]
    fn owned_settings_window_visibility_and_bounds() {
        // Inspect only the fixture HWND. Never read desktop pixels.
        let window = unsafe {
            CreateWindowExW(
                WS_EX_NOACTIVATE as u32,
                wide("STATIC").as_ptr(),
                wide("private fixture").as_ptr(),
                0x8000_0000,
                10,
                10,
                80,
                60,
                null_mut(),
                null_mut(),
                null_mut(),
                null_mut(),
            )
        };
        assert!(!window.is_null());
        struct Fixture(Handle);
        impl Drop for Fixture {
            fn drop(&mut self) {
                unsafe { DestroyWindow(self.0) };
            }
        }
        let fixture = Fixture(window);
        assert!(window_info(fixture.0).is_none());
        unsafe { ShowWindow(window, 4) };
        let info = window_info(window).unwrap();
        assert!(info.owned && !info.normal && info.title == "private fixture");
        let primary = Rect {
            right: unsafe { GetSystemMetrics(0) },
            bottom: unsafe { GetSystemMetrics(1) },
            ..Default::default()
        };
        assert!(info.rect.intersects(primary));
        assert_ne!(
            unsafe { SetWindowPos(window as isize, 0, primary.right + 100, 0, 80, 60, 0x14) },
            0
        );
        assert!(!window_info(window).unwrap().rect.intersects(primary));
        unsafe { ShowWindow(window, 0) };
        assert!(window_info(window).is_none());
    }

    struct ExternalWindow(Child);

    impl Drop for ExternalWindow {
        fn drop(&mut self) {
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }

    fn wide(text: &str) -> Vec<u16> {
        text.encode_utf16().chain([0]).collect()
    }

    #[test]
    #[ignore = "requires an unlocked interactive Windows desktop"]
    fn captures_external_window_and_guards_password_titles_before_pixels() {
        let script = r#"
            Add-Type -AssemblyName System.Windows.Forms
            $form = [Windows.Forms.Form]::new()
            $form.Text = 'M4 external capture fixture'
            $form.Width = 540
            $form.Height = 310
            $form.TopMost = $true
            $label = [Windows.Forms.Label]::new()
            $label.Dock = 'Fill'
            $label.Text = 'Screen capture fixture'
            $label.TextAlign = 'MiddleCenter'
            $form.Controls.Add($label)
            $form.Add_Shown({ $form.Activate() })
            [void] $form.ShowDialog()
        "#;
        let helper = ExternalWindow(
            Command::new("powershell.exe")
                .args(["-NoProfile", "-NonInteractive", "-Command", script])
                .creation_flags(0x0800_0000) // CREATE_NO_WINDOW hides the console, leaving the fixture visible.
                .spawn()
                .unwrap(),
        );
        let deadline = Instant::now() + Duration::from_secs(12);
        let external = loop {
            let foreground = unsafe { GetForegroundWindow() };
            if process_id(foreground) == helper.0.id()
                && window_info(foreground)
                    .is_some_and(|window| window.title == "M4 external capture fixture")
            {
                break foreground;
            }
            assert!(
                Instant::now() < deadline,
                "fixture failed to enter the foreground"
            );
            thread::sleep(Duration::from_millis(50));
        };
        let overlay = unsafe {
            CreateWindowExW(
                0x8,
                wide("STATIC").as_ptr(),
                wide("Nihonco fixture pet").as_ptr(),
                0x10cf_0000,
                30,
                30,
                220,
                140,
                null_mut(),
                null_mut(),
                null_mut(),
                null_mut(),
            )
        };
        assert!(!overlay.is_null());
        struct Overlay(Handle);
        impl Drop for Overlay {
            fn drop(&mut self) {
                unsafe { DestroyWindow(self.0) };
            }
        }
        let overlay = Overlay(overlay);
        assert_eq!(unsafe { IsWindowVisible(overlay.0 as isize) }, 1);
        assert!(window_info(overlay.0).unwrap().owned);

        let case = ScreenCaptureScope::ActiveWindow;
        let keywords = ["密码", "Nihonco"].map(String::from);
        let frame = capture_with(case, &keywords, |scope, hwnd, rect| {
            assert_eq!(hwnd, external, "only read pixels from the synthetic window");
            capture_pixels(scope, hwnd, rect)
        }).unwrap().unwrap();
        assert_eq!(
            frame.target, external as usize,
            "captured {:?}",
            frame.title
        );
        assert_eq!(frame.title, "M4 external capture fixture");
        assert!(frame.frame.width > 200 && frame.frame.height > 100);
        let pixels = &frame.frame.bgra;
        assert!(pixels
            .as_chunks::<4>()
            .0
            .iter()
            .any(|pixel| pixel[0] != pixels[0]));
        for title in ["M4 密码 fixture", "M4 nIhOnCo fixture"] {
            assert_ne!(unsafe { SetWindowTextW(external, wide(title).as_ptr()) }, 0);
            assert!(matches!(
                capture_with(case, &keywords, |_, _, _| panic!(
                    "privacy guard ran after capture"
                )),
                Ok(Err(Skip::Privacy { .. }))
            ));
        }
    }
}
