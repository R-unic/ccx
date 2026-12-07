//! Hide, show and inspect the app's main window by its HWND, and an optional hook that turns "minimise" into "hide
//! to tray". GPUI 0.2.2 has no hide call; the HWND comes from its `raw-window-handle` implementation.
//!
//! Must be called on the window's own thread (the GPUI main thread), as Win32 requires for window procedures.

use std::sync::atomic::{AtomicBool, AtomicIsize, Ordering};

use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
use windows_sys::Win32::UI::WindowsAndMessaging::*;

pub fn hide(hwnd: isize) {
    unsafe { ShowWindow(hwnd as HWND, SW_HIDE) };
}

/// Show, restore if minimised, and bring to the front.
pub fn show(hwnd: isize) {
    unsafe {
        let h = hwnd as HWND;
        ShowWindow(h, if IsIconic(h) != 0 { SW_RESTORE } else { SW_SHOW });
        SetForegroundWindow(h);
    }
}

/// Visible and not minimised, i.e. GPUI is drawing it.
pub fn is_drawn(hwnd: isize) -> bool {
    unsafe { IsWindowVisible(hwnd as HWND) != 0 && IsIconic(hwnd as HWND) == 0 }
}

/// The user is looking at it: drawn and the foreground window.
pub fn is_foreground(hwnd: isize) -> bool {
    is_drawn(hwnd) && unsafe { GetForegroundWindow() } as isize == hwnd
}

/// Flash the taskbar button until the window is brought to the front. A window hidden to the tray has no button, so
/// nothing happens there (the tray badge covers it).
pub fn flash(hwnd: isize) {
    flash_with(hwnd, FLASHW_TRAY | FLASHW_TIMERNOFG);
}

pub fn stop_flash(hwnd: isize) {
    flash_with(hwnd, FLASHW_STOP);
}

fn flash_with(hwnd: isize, flags: FLASHWINFO_FLAGS) {
    let info = FLASHWINFO { cbSize: std::mem::size_of::<FLASHWINFO>() as u32, hwnd: hwnd as HWND, dwFlags: flags, uCount: u32::MAX, dwTimeout: 0 };
    unsafe { FlashWindowEx(&info) };
}

static OLD_PROC: AtomicIsize = AtomicIsize::new(0);
static MINIMIZE_TO_TRAY: AtomicBool = AtomicBool::new(false);

/// Route the title bar's minimise to "hide" while [`set_minimize_to_tray`] is on. Installed once per window.
pub fn install_minimize_hook(hwnd: isize) {
    if OLD_PROC.load(Ordering::SeqCst) != 0 {
        return;
    }
    unsafe {
        let old = SetWindowLongPtrW(hwnd as HWND, GWLP_WNDPROC, hook as *const () as isize);
        OLD_PROC.store(old, Ordering::SeqCst);
    }
}

pub fn set_minimize_to_tray(on: bool) {
    MINIMIZE_TO_TRAY.store(on, Ordering::SeqCst);
}

unsafe extern "system" fn hook(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    if msg == WM_SYSCOMMAND && (wp & 0xFFF0) == SC_MINIMIZE as usize && MINIMIZE_TO_TRAY.load(Ordering::SeqCst) {
        ShowWindow(hwnd, SW_HIDE);
        return 0;
    }
    let old: WNDPROC = std::mem::transmute(OLD_PROC.load(Ordering::SeqCst));
    CallWindowProcW(old, hwnd, msg, wp, lp)
}
