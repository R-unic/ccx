//! Windows shell glue that GPUI 0.2.2 does not provide: a notification-area (tray) icon with a menu and balloons,
//! hiding/showing the app window, minimise-to-tray, and a single-instance guard that hands a second launch's
//! arguments to the running one.
//!
//! The tray runs on its own thread with a hidden top-level window (not message-only: those never receive the
//! `TaskbarCreated` broadcast after an Explorer restart, and `TrackPopupMenu` needs a window that can be foreground).
//! Events leave through a callback; commands arrive as posted messages, so no thread ever blocks the UI.

#![cfg(windows)]

use std::io;
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::Duration;

use windows_sys::Win32::Foundation::{CloseHandle, GetLastError, ERROR_ALREADY_EXISTS, HANDLE, HWND, LPARAM, LRESULT, POINT, WAIT_ABANDONED, WAIT_OBJECT_0, WPARAM};
use windows_sys::Win32::System::DataExchange::COPYDATASTRUCT;
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::System::Threading::{CreateMutexW, ReleaseMutex, WaitForSingleObject};
use windows_sys::Win32::UI::Shell::{
    Shell_NotifyIconW, NIF_ICON, NIF_INFO, NIF_MESSAGE, NIF_TIP, NIIF_INFO, NIM_ADD, NIM_DELETE, NIM_MODIFY, NIM_SETVERSION, NIN_BALLOONUSERCLICK,
    NOTIFYICONDATAW, NOTIFYICON_VERSION,
};
use windows_sys::Win32::UI::WindowsAndMessaging::*;

mod badge;
pub mod files;
pub mod window;

/// What the user did with the tray icon, or what a second launch asked for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TrayEvent {
    /// Left click on the icon, or "Show ccx" in the menu.
    Show,
    NewSession,
    /// "N need permission" in the menu: show the window on the first waiting session.
    OpenPermission,
    /// "Pause all queues" in the menu.
    PauseQueues,
    /// "Resume all queues" in the menu.
    ResumeQueues,
    /// The last balloon was clicked.
    BalloonClicked,
    Quit,
    /// A second `ccx.exe` was started; these are its arguments.
    Forwarded(Vec<String>),
}

/// Window class of the tray window; a second instance finds the first one through it.
const CLASS: &str = "ccx-tray-window";
/// Marks our `WM_COPYDATA` payload.
const COPY_ARGS: usize = 0x4343_5841; // "CCXA"
const WM_TRAY: u32 = WM_APP + 1;
const WM_UPDATE: u32 = WM_APP + 2;
const ID_SHOW: usize = 1;
const ID_NEW: usize = 2;
const ID_PERMISSION: usize = 3;
const ID_QUIT: usize = 4;
const ID_PAUSE: usize = 5;
const ID_RESUME: usize = 6;

#[derive(Default)]
struct Shared {
    tip: String,
    waiting: usize,
    /// Draw the dot on the icon while `waiting` is not zero.
    badge: bool,
    /// Sessions with a turn in flight (blue dot).
    working: usize,
    /// Sessions with queued messages that are sending / held (menu items and the grey dot).
    queues_active: usize,
    queues_paused: usize,
    balloon: Option<(String, String)>,
}

type Callback = Box<dyn Fn(TrayEvent) + Send + 'static>;

struct ThreadState {
    shared: Arc<Mutex<Shared>>,
    on_event: Callback,
    taskbar_created: u32,
    icon: HICON,
    /// `icon` with the dot; null if it could not be drawn.
    badged: HICON,
    /// `icon` with the blue (working) and grey (queue paused) dots.
    working_icon: HICON,
    paused_icon: HICON,
}

/// Which icon the tray shows. A waiting session (with the badge on) wins, then a paused queue, then work in flight.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Look {
    Plain,
    Working,
    Paused,
    Waiting,
}

fn look_of(s: &Shared) -> Look {
    if s.badge && s.waiting > 0 {
        Look::Waiting
    } else if s.queues_paused > 0 {
        Look::Paused
    } else if s.working > 0 {
        Look::Working
    } else {
        Look::Plain
    }
}

/// The tray icon. Dropping it removes the icon and ends its thread.
pub struct Tray {
    hwnd: isize,
    shared: Arc<Mutex<Shared>>,
    thread: Option<JoinHandle<()>>,
}

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

fn copy_into(dst: &mut [u16], s: &str) {
    let n = dst.len() - 1;
    let mut i = 0;
    for c in s.encode_utf16().take(n) {
        dst[i] = c;
        i += 1;
    }
    dst[i] = 0;
}

impl Tray {
    /// Add the icon (resource id `icon_id` of the exe, as `winresource` embeds it: 1) and start the thread.
    pub fn start(icon_id: u16, tip: &str, on_event: impl Fn(TrayEvent) + Send + 'static) -> io::Result<Tray> {
        let shared = Arc::new(Mutex::new(Shared { tip: tip.to_owned(), ..Default::default() }));
        let (tx, rx) = std::sync::mpsc::channel::<io::Result<isize>>();
        let sh = shared.clone();
        let thread = std::thread::Builder::new().name("ccx-tray".into()).spawn(move || unsafe {
            let hinst = GetModuleHandleW(std::ptr::null());
            let class = wide(CLASS);
            let wc = WNDCLASSW { lpfnWndProc: Some(wndproc), hInstance: hinst, lpszClassName: class.as_ptr(), ..std::mem::zeroed() };
            RegisterClassW(&wc); // fails harmlessly if a previous Tray in this process registered it
            let hwnd = CreateWindowExW(WS_EX_TOOLWINDOW, class.as_ptr(), class.as_ptr(), WS_OVERLAPPED, 0, 0, 0, 0, std::ptr::null_mut(), std::ptr::null_mut(), hinst, std::ptr::null());
            if hwnd.is_null() {
                let _ = tx.send(Err(io::Error::last_os_error()));
                return;
            }
            let mut icon = LoadIconW(hinst, icon_id as usize as *const u16);
            if icon.is_null() {
                icon = LoadIconW(std::ptr::null_mut(), IDI_APPLICATION);
            }
            let state = Box::new(ThreadState { shared: sh, on_event: Box::new(on_event), taskbar_created: RegisterWindowMessageW(wide("TaskbarCreated").as_ptr()), icon, badged: badge::badged(icon, badge::DOT), working_icon: badge::badged(icon, badge::WORKING), paused_icon: badge::badged(icon, badge::PAUSED) });
            SetWindowLongPtrW(hwnd, GWLP_USERDATA, Box::into_raw(state) as isize);
            add_icon(hwnd);
            let _ = tx.send(Ok(hwnd as isize));
            let mut msg: MSG = std::mem::zeroed();
            while GetMessageW(&mut msg, std::ptr::null_mut(), 0, 0) > 0 {
                TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
        })?;
        let hwnd = rx.recv().map_err(|_| io::Error::other("tray thread ended early"))??;
        Ok(Tray { hwnd, shared, thread: Some(thread) })
    }

    /// Tooltip text and the number of sessions waiting for a permission (shown in the menu).
    pub fn set_status(&self, tip: &str, waiting: usize) {
        let mut changed = false;
        if let Ok(mut s) = self.shared.lock() {
            changed = s.tip != tip || s.waiting != waiting;
            s.tip = tip.to_owned();
            s.waiting = waiting;
        }
        if changed {
            self.post_update();
        }
    }

    /// Sessions working and queued-message counts (sending, paused): they pick the icon's dot and the menu's
    /// "Pause all queues" / "Resume all queues" items.
    pub fn set_activity(&self, working: usize, queues_active: usize, queues_paused: usize) {
        let mut changed = false;
        if let Ok(mut s) = self.shared.lock() {
            // The menu reads these counts when it opens; only a different icon needs a redraw.
            let before = look_of(&s);
            s.working = working;
            s.queues_active = queues_active;
            s.queues_paused = queues_paused;
            changed = before != look_of(&s);
        }
        if changed {
            self.post_update();
        }
    }

    /// Whether the icon carries a dot while sessions are waiting.
    pub fn set_badge(&self, on: bool) {
        let mut changed = false;
        if let Ok(mut s) = self.shared.lock() {
            changed = s.badge != on;
            s.badge = on;
        }
        if changed {
            self.post_update();
        }
    }

    /// Show a balloon (a notification on Windows 10/11). Clicking it sends [`TrayEvent::BalloonClicked`].
    pub fn notify(&self, title: &str, body: &str) {
        if let Ok(mut s) = self.shared.lock() {
            s.balloon = Some((title.to_owned(), body.to_owned()));
        }
        self.post_update();
    }

    fn post_update(&self) {
        unsafe { PostMessageW(self.hwnd as HWND, WM_UPDATE, 0, 0) };
    }
}

impl Drop for Tray {
    fn drop(&mut self) {
        unsafe { PostMessageW(self.hwnd as HWND, WM_CLOSE, 0, 0) };
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

unsafe fn state<'a>(hwnd: HWND) -> Option<&'a ThreadState> {
    let p = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *const ThreadState;
    p.as_ref()
}

unsafe fn icon_data(hwnd: HWND) -> NOTIFYICONDATAW {
    let mut d: NOTIFYICONDATAW = std::mem::zeroed();
    d.cbSize = std::mem::size_of::<NOTIFYICONDATAW>() as u32;
    d.hWnd = hwnd;
    d.uID = 1;
    d
}

unsafe fn add_icon(hwnd: HWND) {
    let Some(st) = state(hwnd) else { return };
    let mut d = icon_data(hwnd);
    d.uFlags = NIF_ICON | NIF_MESSAGE | NIF_TIP;
    d.uCallbackMessage = WM_TRAY;
    let (tip, look) = st.shared.lock().map(|s| (s.tip.clone(), look_of(&s))).unwrap_or((String::new(), Look::Plain));
    d.hIcon = current_icon(st, look);
    copy_into(&mut d.szTip, &tip);
    Shell_NotifyIconW(NIM_ADD, &d);
    d.Anonymous.uVersion = NOTIFYICON_VERSION;
    Shell_NotifyIconW(NIM_SETVERSION, &d);
}

fn current_icon(st: &ThreadState, look: Look) -> HICON {
    let dotted = match look {
        Look::Plain => st.icon,
        Look::Working => st.working_icon,
        Look::Paused => st.paused_icon,
        Look::Waiting => st.badged,
    };
    if dotted.is_null() {
        st.icon
    } else {
        dotted
    }
}

unsafe fn update_icon(hwnd: HWND) {
    let Some(st) = state(hwnd) else { return };
    let (tip, look, balloon) = match st.shared.lock() {
        Ok(mut s) => (s.tip.clone(), look_of(&s), s.balloon.take()),
        Err(_) => return,
    };
    let mut d = icon_data(hwnd);
    d.uFlags = NIF_TIP | NIF_ICON;
    d.hIcon = current_icon(st, look);
    copy_into(&mut d.szTip, &tip);
    if let Some((title, body)) = balloon {
        d.uFlags |= NIF_INFO;
        d.dwInfoFlags = NIIF_INFO;
        copy_into(&mut d.szInfoTitle, &title);
        copy_into(&mut d.szInfo, if body.is_empty() { " " } else { &body });
    }
    Shell_NotifyIconW(NIM_MODIFY, &d);
}

unsafe fn show_menu(hwnd: HWND) {
    let Some(st) = state(hwnd) else { return };
    let (waiting, active, paused) = st.shared.lock().map(|s| (s.waiting, s.queues_active, s.queues_paused)).unwrap_or((0, 0, 0));
    let menu = CreatePopupMenu();
    AppendMenuW(menu, MF_STRING, ID_SHOW, wide("Show ccx").as_ptr());
    AppendMenuW(menu, MF_STRING, ID_NEW, wide("New session").as_ptr());
    if waiting > 0 {
        let label = if waiting == 1 { "1 session needs permission".to_owned() } else { format!("{waiting} sessions need permission") };
        AppendMenuW(menu, MF_STRING, ID_PERMISSION, wide(&label).as_ptr());
    }
    if active > 0 {
        let label = if active == 1 { "Pause all queues (1 sending)".to_owned() } else { format!("Pause all queues ({active} sending)") };
        AppendMenuW(menu, MF_STRING, ID_PAUSE, wide(&label).as_ptr());
    }
    if paused > 0 {
        let label = if paused == 1 { "Resume all queues (1 paused)".to_owned() } else { format!("Resume all queues ({paused} paused)") };
        AppendMenuW(menu, MF_STRING, ID_RESUME, wide(&label).as_ptr());
    }
    AppendMenuW(menu, MF_SEPARATOR, 0, std::ptr::null());
    AppendMenuW(menu, MF_STRING, ID_QUIT, wide("Quit ccx").as_ptr());
    let mut pt = POINT { x: 0, y: 0 };
    GetCursorPos(&mut pt);
    // Without this the menu does not close when the user clicks elsewhere (documented TrackPopupMenu quirk).
    SetForegroundWindow(hwnd);
    let cmd = TrackPopupMenu(menu, TPM_RETURNCMD | TPM_NONOTIFY | TPM_RIGHTBUTTON, pt.x, pt.y, 0, hwnd, std::ptr::null());
    PostMessageW(hwnd, WM_NULL, 0, 0);
    DestroyMenu(menu);
    let ev = match cmd as usize {
        ID_SHOW => TrayEvent::Show,
        ID_NEW => TrayEvent::NewSession,
        ID_PERMISSION => TrayEvent::OpenPermission,
        ID_PAUSE => TrayEvent::PauseQueues,
        ID_RESUME => TrayEvent::ResumeQueues,
        ID_QUIT => TrayEvent::Quit,
        _ => return,
    };
    (st.on_event)(ev);
}

unsafe extern "system" fn wndproc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    match msg {
        WM_TRAY => {
            // NOTIFYICON_VERSION (3): lParam is the mouse or notification message itself.
            match lp as u32 {
                WM_LBUTTONUP => {
                    if let Some(st) = state(hwnd) {
                        (st.on_event)(TrayEvent::Show)
                    }
                }
                WM_RBUTTONUP | WM_CONTEXTMENU => show_menu(hwnd),
                NIN_BALLOONUSERCLICK => {
                    if let Some(st) = state(hwnd) {
                        (st.on_event)(TrayEvent::BalloonClicked)
                    }
                }
                _ => {}
            }
            0
        }
        WM_UPDATE => {
            update_icon(hwnd);
            0
        }
        WM_COPYDATA => {
            let cds = &*(lp as *const COPYDATASTRUCT);
            if cds.dwData != COPY_ARGS || cds.lpData.is_null() {
                return 0;
            }
            let bytes = std::slice::from_raw_parts(cds.lpData as *const u8, cds.cbData as usize);
            let args = String::from_utf8_lossy(bytes).split('\0').filter(|s| !s.is_empty()).map(str::to_owned).collect();
            if let Some(st) = state(hwnd) {
                (st.on_event)(TrayEvent::Forwarded(args));
            }
            1
        }
        WM_CLOSE => {
            let d = icon_data(hwnd);
            Shell_NotifyIconW(NIM_DELETE, &d);
            let p = SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0) as *mut ThreadState;
            if !p.is_null() {
                let st = Box::from_raw(p);
                for i in [st.badged, st.working_icon, st.paused_icon] {
                    if !i.is_null() {
                        DestroyIcon(i);
                    }
                }
            }
            DestroyWindow(hwnd);
            PostQuitMessage(0);
            0
        }
        _ => {
            if let Some(st) = state(hwnd) {
                if msg == st.taskbar_created && msg != 0 {
                    add_icon(hwnd); // Explorer restarted: the old icon is gone
                    return 0;
                }
            }
            DefWindowProcW(hwnd, msg, wp, lp)
        }
    }
}

// ---------------------------------------------------------------------------------------------------------------
// Single instance

/// Held for the life of the first instance; released on drop (or by the OS when the process ends).
pub struct InstanceGuard(HANDLE);

impl Drop for InstanceGuard {
    fn drop(&mut self) {
        unsafe {
            ReleaseMutex(self.0);
            CloseHandle(self.0);
        }
    }
}

// The mutex handle is only touched on drop.
unsafe impl Send for InstanceGuard {}

pub enum Instance {
    /// We are the only ccx: keep the guard alive.
    Primary(InstanceGuard),
    /// Another ccx is running and was sent our arguments; this process should exit.
    Forwarded,
}

/// Become the single ccx of this Windows session, waiting up to `wait` for a previous one to exit (a relaunch after
/// a rebuild passes a few seconds; a normal start passes zero). If another one is running, its tray window gets our
/// arguments through `WM_COPYDATA` and shows itself. Any failure along the way means "run anyway".
pub fn acquire(name: &str, args: &[String], wait: Duration) -> Instance {
    unsafe {
        let h = CreateMutexW(std::ptr::null(), 0, wide(&format!("Local\\{name}")).as_ptr());
        if h.is_null() {
            return Instance::Primary(InstanceGuard(h));
        }
        let existed = GetLastError() == ERROR_ALREADY_EXISTS;
        let ms = if existed { wait.as_millis().min(u32::MAX as u128) as u32 } else { 0 };
        let r = WaitForSingleObject(h, ms);
        if r == WAIT_OBJECT_0 || r == WAIT_ABANDONED {
            return Instance::Primary(InstanceGuard(h));
        }
        let target = FindWindowW(wide(CLASS).as_ptr(), std::ptr::null());
        if target.is_null() {
            // A ccx holds the mutex but has no tray window (yet, or tray disabled): run as a second instance.
            CloseHandle(h);
            return Instance::Primary(InstanceGuard(std::ptr::null_mut()));
        }
        let payload: Vec<u8> = args.join("\0").into_bytes();
        let cds = COPYDATASTRUCT { dwData: COPY_ARGS, cbData: payload.len() as u32, lpData: payload.as_ptr() as *mut _ };
        // Let the running instance bring its window to the front.
        let mut pid = 0u32;
        GetWindowThreadProcessId(target, &mut pid);
        AllowSetForegroundWindow(pid);
        let mut result = 0usize;
        SendMessageTimeoutW(target, WM_COPYDATA, 0, &cds as *const _ as LPARAM, SMTO_ABORTIFHUNG, 5000, &mut result);
        CloseHandle(h);
        if result == 1 {
            Instance::Forwarded
        } else {
            Instance::Primary(InstanceGuard(std::ptr::null_mut()))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn copy_into_truncates_and_terminates() {
        let mut b = [1u16; 4];
        copy_into(&mut b, "abcdef");
        assert_eq!(b, [b'a' as u16, b'b' as u16, b'c' as u16, 0]);
    }

    /// Start and drop a tray: the thread must end and the window class must be reusable.
    #[test]
    fn tray_starts_and_stops() {
        let (tx, _rx) = std::sync::mpsc::channel();
        let t = Tray::start(1, "ccx test", move |e| {
            let _ = tx.send(e);
        })
        .expect("tray");
        t.set_status("ccx test: idle", 0);
        t.set_badge(true);
        t.set_status("ccx test: waiting", 1);
        t.set_activity(2, 1, 1);
        drop(t);
        let t = Tray::start(1, "ccx test 2", |_| {}).expect("second tray");
        drop(t);
    }

    #[test]
    fn single_instance_mutex() {
        let name = format!("ccx-test-{}", std::process::id());
        let a = acquire(&name, &[], Duration::ZERO);
        assert!(matches!(a, Instance::Primary(_)));
        drop(a);
        assert!(matches!(acquire(&name, &[], Duration::ZERO), Instance::Primary(_)), "free again after drop");
    }
}
