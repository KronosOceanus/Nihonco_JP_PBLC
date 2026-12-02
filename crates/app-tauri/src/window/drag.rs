//! Physical cursor tracking for the transparent Windows pet window.

use std::io;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

const VK_LBUTTON: i32 = 0x01;
const VK_RBUTTON: i32 = 0x02;
const SM_SWAPBUTTON: i32 = 23;
const SWP_NOSIZE: u32 = 0x0001;
const SWP_NOZORDER: u32 = 0x0004;
const SWP_NOACTIVATE: u32 = 0x0010;
const SWP_ASYNCWINDOWPOS: u32 = 0x4000;

#[repr(C)]
#[derive(Default, PartialEq, Eq, Clone, Copy)]
struct Point {
    x: i32,
    y: i32,
}

#[link(name = "user32")]
extern "system" {
    fn GetCursorPos(point: *mut Point) -> i32;
    fn GetAsyncKeyState(key: i32) -> i16;
    fn GetSystemMetrics(index: i32) -> i32;
    fn IsWindowVisible(window: isize) -> i32;
    fn SetWindowPos(
        window: isize,
        insert_after: isize,
        x: i32,
        y: i32,
        width: i32,
        height: i32,
        flags: u32,
    ) -> i32;
}

#[link(name = "winmm")]
extern "system" {
    fn timeBeginPeriod(milliseconds: u32) -> u32;
    fn timeEndPeriod(milliseconds: u32) -> u32;
}

pub(super) struct ActiveDrag<'a>(&'a AtomicBool);

impl<'a> ActiveDrag<'a> {
    pub(super) fn begin(active: &'a AtomicBool) -> Option<Self> {
        active
            .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
            .ok()
            .map(|_| Self(active))
    }
}

impl Drop for ActiveDrag<'_> {
    fn drop(&mut self) {
        self.0.store(false, Ordering::Release);
    }
}

struct TimerResolution(bool);

impl Drop for TimerResolution {
    fn drop(&mut self) {
        if self.0 {
            // SAFETY: This balances the successful timeBeginPeriod request on this process.
            unsafe { timeEndPeriod(1) };
        }
    }
}

pub(super) struct LinkedWindow {
    pub(super) hwnd: isize,
    pub(super) dx: i32,
    pub(super) dy: i32,
}

pub(super) fn follow_cursor(
    window: isize,
    anchor_x: f64,
    anchor_y: f64,
    linked: Option<LinkedWindow>,
) -> io::Result<()> {
    // SAFETY: These system calls need no borrowed memory or window-thread access.
    let _timer = TimerResolution(unsafe { timeBeginPeriod(1) } == 0);
    let button = if unsafe { GetSystemMetrics(SM_SWAPBUTTON) } == 0 {
        VK_LBUTTON
    } else {
        VK_RBUTTON
    };
    let mut previous = None;
    while unsafe { IsWindowVisible(window) } != 0 {
        let mut cursor = Point::default();
        // SAFETY: cursor points to a writable POINT, and window is the pet's HWND.
        if unsafe { GetCursorPos(&mut cursor) } == 0 {
            return Err(io::Error::last_os_error());
        }
        if previous != Some(cursor) {
            let x = (f64::from(cursor.x) - anchor_x).round() as i32;
            let y = (f64::from(cursor.y) - anchor_y).round() as i32;
            let flags = SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE | SWP_ASYNCWINDOWPOS;
            if unsafe { SetWindowPos(window, 0, x, y, 0, 0, flags) } == 0 {
                return Err(io::Error::last_os_error());
            }
            if let Some(ref peer) = linked {
                if unsafe { IsWindowVisible(peer.hwnd) } != 0 {
                    let _ = unsafe {
                        SetWindowPos(peer.hwnd, 0, x + peer.dx, y + peer.dy, 0, 0, flags)
                    };
                }
            }
            previous = Some(cursor);
        }
        // Apply the release sample before leaving so a fast drag keeps its final position.
        if unsafe { GetAsyncKeyState(button) } >= 0 {
            break;
        }
        std::thread::sleep(Duration::from_millis(6));
    }
    Ok(())
}
