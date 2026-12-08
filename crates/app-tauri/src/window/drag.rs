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
    fn BeginDeferWindowPos(num_windows: i32) -> isize;
    fn DeferWindowPos(
        win_pos_info: isize,
        window: isize,
        insert_after: isize,
        x: i32,
        y: i32,
        width: i32,
        height: i32,
        flags: u32,
    ) -> isize;
    fn EndDeferWindowPos(win_pos_info: isize) -> i32;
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
            let flags = SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE;
            let peer_visible = linked
                .as_ref()
                .filter(|peer| unsafe { IsWindowVisible(peer.hwnd) } != 0);
            if let Some(peer) = peer_visible {
                let mut committed = false;
                let hdwp = unsafe { BeginDeferWindowPos(2) };
                if hdwp != 0 {
                    let hdwp = unsafe { DeferWindowPos(hdwp, window, 0, x, y, 0, 0, flags) };
                    if hdwp != 0 {
                        let hdwp = unsafe {
                            DeferWindowPos(
                                hdwp,
                                peer.hwnd,
                                0,
                                x + peer.dx,
                                y + peer.dy,
                                0,
                                0,
                                flags,
                            )
                        };
                        if hdwp != 0 {
                            committed = unsafe { EndDeferWindowPos(hdwp) } != 0;
                        }
                    }
                }
                if !committed {
                    let async_flags = flags | SWP_ASYNCWINDOWPOS;
                    if unsafe { SetWindowPos(window, 0, x, y, 0, 0, async_flags) } == 0 {
                        return Err(io::Error::last_os_error());
                    }
                    let _ = unsafe {
                        SetWindowPos(peer.hwnd, 0, x + peer.dx, y + peer.dy, 0, 0, async_flags)
                    };
                }
            } else {
                let async_flags = flags | SWP_ASYNCWINDOWPOS;
                if unsafe { SetWindowPos(window, 0, x, y, 0, 0, async_flags) } == 0 {
                    return Err(io::Error::last_os_error());
                }
            }
            previous = Some(cursor);
        }
        // Apply the release sample before leaving so a fast drag keeps its final position.
        if unsafe { GetAsyncKeyState(button) } >= 0 {
            break;
        }
        std::thread::sleep(Duration::from_millis(3));
    }
    Ok(())
}

/// Native vertical-only drag loop for right-dragging the standalone speech bubble.
/// Returns the final physical `y` coordinate of the bubble window.
pub(super) fn follow_bubble_vertical(
    bubble_hwnd: isize,
    fixed_x: i32,
    start_bubble_y: i32,
    min_y: i32,
    max_y: i32,
) -> io::Result<i32> {
    let _timer = TimerResolution(unsafe { timeBeginPeriod(1) } == 0);
    // Secondary mouse button (right button on standard mice, left when buttons are swapped).
    let button = if unsafe { GetSystemMetrics(SM_SWAPBUTTON) } == 0 {
        VK_RBUTTON
    } else {
        VK_LBUTTON
    };
    let mut start_cursor = Point::default();
    if unsafe { GetCursorPos(&mut start_cursor) } == 0 {
        return Err(io::Error::last_os_error());
    }
    let mut current_y = start_bubble_y.clamp(min_y, max_y);
    let mut last_cursor_y = start_cursor.y;
    // Finish each move before sampling again so the UI thread cannot accumulate
    // stale positions for the transparent bubble when it is busy compositing.
    let flags = SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE;
    while unsafe { IsWindowVisible(bubble_hwnd) } != 0 {
        let mut cursor = Point::default();
        if unsafe { GetCursorPos(&mut cursor) } == 0 {
            return Err(io::Error::last_os_error());
        }
        if cursor.y != last_cursor_y {
            let next_y = (start_bubble_y + (cursor.y - start_cursor.y)).clamp(min_y, max_y);
            if next_y != current_y {
                if unsafe { SetWindowPos(bubble_hwnd, 0, fixed_x, next_y, 0, 0, flags) } == 0 {
                    return Err(io::Error::last_os_error());
                }
                current_y = next_y;
            }
            last_cursor_y = cursor.y;
        }
        if unsafe { GetAsyncKeyState(button) } >= 0 {
            break;
        }
        std::thread::sleep(Duration::from_millis(3));
    }
    Ok(current_y)
}

/// Atomically updates both position and size of a window in a single Win32 `SetWindowPos` call
/// so edge-resizing the bubble does not jitter across two separate DWM frames.
/// Complete the move before acknowledging the toolbar layout that requested it.
pub(super) fn set_window_bounds_atomic(
    hwnd: isize,
    x: i32,
    y: i32,
    width: i32,
    height: i32,
) -> bool {
    let flags = SWP_NOZORDER | SWP_NOACTIVATE;
    unsafe { SetWindowPos(hwnd, 0, x, y, width, height, flags) != 0 }
}
