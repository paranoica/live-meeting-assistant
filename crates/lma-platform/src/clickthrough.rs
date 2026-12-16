use std::sync::Mutex;
use std::sync::mpsc::sync_channel;

use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows::Win32::Graphics::Gdi::{CreateRectRgn, DeleteObject, HGDIOBJ, SetWindowRgn};
use windows::Win32::System::Threading::GetCurrentThreadId;
use windows::Win32::UI::Input::KeyboardAndMouse::{
    INPUT, INPUT_0, INPUT_MOUSE, MOUSE_EVENT_FLAGS, MOUSEEVENTF_LEFTDOWN, MOUSEEVENTF_LEFTUP,
    MOUSEEVENTF_MIDDLEDOWN, MOUSEEVENTF_MIDDLEUP, MOUSEEVENTF_RIGHTDOWN, MOUSEEVENTF_RIGHTUP,
    MOUSEEVENTF_XDOWN, MOUSEEVENTF_XUP, MOUSEINPUT, SendInput,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CallNextHookEx, DispatchMessageW, GA_ROOT, GetAncestor, GetMessageW, GetWindowRect, HC_ACTION,
    IsWindowVisible, KillTimer, MSG, MSLLHOOKSTRUCT, PostThreadMessageW, SMTO_ABORTIFHUNG,
    SMTO_BLOCK, SendMessageTimeoutW, SetTimer, SetWindowsHookExW, UnhookWindowsHookEx, WH_MOUSE_LL,
    WM_APP, WM_LBUTTONDOWN, WM_LBUTTONUP, WM_MBUTTONDOWN, WM_MBUTTONUP, WM_NULL, WM_QUIT,
    WM_RBUTTONDOWN, WM_RBUTTONUP, WM_XBUTTONDOWN, WM_XBUTTONUP, WindowFromPoint,
};

const AFTER_UP_MS: u32 = 60;
const HELD_MS: u32 = 3000;
const ALIVE_MS: u32 = 50;
const OURS: usize = 0x4C4D_4143;
const PRESS_AGAIN: u32 = WM_APP + 1;
const RELEASE_AGAIN: u32 = WM_APP + 2;

#[derive(Clone, Copy)]
struct Press {
    down: u32,
    data: u32,
    version: u64,
    sent: bool,
    through: bool,
    released: bool,
}

struct State {
    hwnd: isize,
    visible: Vec<[i32; 4]>,
    click: Vec<[i32; 4]>,
    version: u64,
    holed: bool,
    timer: usize,
    pending: Option<Press>,
}

static STATE: Mutex<State> = Mutex::new(State {
    hwnd: 0,
    visible: Vec::new(),
    click: Vec::new(),
    version: 0,
    holed: false,
    timer: 0,
    pending: None,
});

pub struct Hook {
    thread: u32,
}

impl Drop for Hook {
    fn drop(&mut self) {
        let _ = unsafe { PostThreadMessageW(self.thread, WM_QUIT, WPARAM(0), LPARAM(0)) };
    }
}

pub fn install() -> Result<Hook, String> {
    let (tx, rx) = sync_channel(1);
    std::thread::Builder::new()
        .name(String::from("lma-clickthrough"))
        .spawn(move || {
            let hook = match unsafe { SetWindowsHookExW(WH_MOUSE_LL, Some(on_mouse), None, 0) } {
                Ok(h) => h,
                Err(e) => {
                    let _ = tx.send(Err(format!("mouse hook: {e}")));
                    return;
                }
            };
            let _ = tx.send(Ok(unsafe { GetCurrentThreadId() }));
            let mut msg = MSG::default();
            while unsafe { GetMessageW(&mut msg, None, 0, 0) }.0 > 0 {
                match msg.message {
                    PRESS_AGAIN => press_again(),
                    RELEASE_AGAIN => release_again(),
                    _ => {
                        unsafe { DispatchMessageW(&msg) };
                    }
                }
            }
            let _ = unsafe { UnhookWindowsHookEx(hook) };
        })
        .map_err(|e| format!("mouse hook thread: {e}"))?;
    let thread = rx.recv().map_err(|_| String::from("mouse hook thread ended"))??;
    Ok(Hook { thread })
}

pub fn set(hwnd: isize, visible: Vec<[i32; 4]>, click: Vec<[i32; 4]>) -> Result<(), String> {
    let lock = || STATE.lock().map_err(|_| String::from("click-through state poisoned"));
    let apply = {
        let mut s = lock()?;
        let changed = s.hwnd != hwnd || s.visible != visible;
        s.hwnd = hwnd;
        s.click = click;
        if changed {
            s.visible = visible.clone();
            s.version += 1;
        }
        changed && !s.holed
    };
    if apply && let Err(e) = crate::shape::set_window_shape(hwnd, &visible) {
        let mut s = lock()?;
        s.visible.clear();
        s.version += 1;
        return Err(e);
    }
    Ok(())
}

fn empty_region(h: HWND) -> bool {
    let empty = unsafe { CreateRectRgn(0, 0, 0, 0) };
    if empty.is_invalid() {
        return false;
    }
    if unsafe { SetWindowRgn(h, Some(empty), false) } == 0 {
        let _ = unsafe { DeleteObject(HGDIOBJ(empty.0)) };
        return false;
    }
    true
}

fn unhole() {
    {
        let Ok(mut s) = STATE.lock() else { return };
        if s.timer != 0 {
            let _ = unsafe { KillTimer(None, s.timer) };
            s.timer = 0;
        }
        s.pending = None;
        if !s.holed {
            return;
        }
        s.holed = false;
    }
    reshape();
}

fn reshape() {
    let mut seen = None;
    loop {
        let (hwnd, visible, version) = {
            let Ok(s) = STATE.lock() else { return };
            if s.holed || seen == Some(s.version) {
                return;
            }
            (s.hwnd, s.visible.clone(), s.version)
        };
        let _ = crate::shape::set_window_shape(hwnd, &visible);
        seen = Some(version);
    }
}

fn rearm(ms: u32) {
    let Ok(mut s) = STATE.lock() else { return };
    if s.timer != 0 {
        let _ = unsafe { KillTimer(None, s.timer) };
    }
    s.timer = unsafe { SetTimer(None, 0, ms, Some(restore)) };
}

unsafe extern "system" fn restore(_: HWND, _: u32, _: usize, _: u32) {
    unhole();
}

fn flags(down: u32) -> Option<(MOUSE_EVENT_FLAGS, MOUSE_EVENT_FLAGS)> {
    match down {
        WM_LBUTTONDOWN => Some((MOUSEEVENTF_LEFTDOWN, MOUSEEVENTF_LEFTUP)),
        WM_RBUTTONDOWN => Some((MOUSEEVENTF_RIGHTDOWN, MOUSEEVENTF_RIGHTUP)),
        WM_MBUTTONDOWN => Some((MOUSEEVENTF_MIDDLEDOWN, MOUSEEVENTF_MIDDLEUP)),
        WM_XBUTTONDOWN => Some((MOUSEEVENTF_XDOWN, MOUSEEVENTF_XUP)),
        _ => None,
    }
}

fn down_of(up: u32) -> Option<u32> {
    match up {
        WM_LBUTTONUP => Some(WM_LBUTTONDOWN),
        WM_RBUTTONUP => Some(WM_RBUTTONDOWN),
        WM_MBUTTONUP => Some(WM_MBUTTONDOWN),
        WM_XBUTTONUP => Some(WM_XBUTTONDOWN),
        _ => None,
    }
}

fn input(flag: MOUSE_EVENT_FLAGS, press: Press) -> INPUT {
    INPUT {
        r#type: INPUT_MOUSE,
        Anonymous: INPUT_0 {
            mi: MOUSEINPUT {
                mouseData: if press.down == WM_XBUTTONDOWN { press.data >> 16 } else { 0 },
                dwFlags: flag,
                dwExtraInfo: OURS,
                ..Default::default()
            },
        },
    }
}

fn send(inputs: &[INPUT]) {
    let size = size_of::<INPUT>() as i32;
    let sent = unsafe { SendInput(inputs, size) } as usize;
    if sent == inputs.len() {
        return;
    }
    if sent > 0 {
        let _ = unsafe { SendInput(&inputs[sent..], size) };
    }
    if let Ok(mut s) = STATE.lock() {
        s.pending = None;
    }
    rearm(0);
}

fn press_again() {
    let Some((hwnd, reserved)) =
        STATE.lock().ok().and_then(|s| s.pending.map(|p| (s.hwnd, p.version)))
    else {
        return;
    };
    let h = HWND(hwnd as *mut core::ffi::c_void);
    let open = responsive(h) && empty_region(h);
    let stale = STATE.lock().is_ok_and(|s| s.version != reserved);
    rearm(HELD_MS);
    let press = {
        let Ok(mut s) = STATE.lock() else { return };
        match s.pending.as_mut() {
            Some(p) if !p.sent => {
                p.sent = true;
                *p
            }
            _ => return,
        }
    };
    if let Some((down, up)) = flags(press.down) {
        if press.released {
            send(&[input(down, press), input(up, press)]);
        } else {
            send(&[input(down, press)]);
        }
    }
    if !open {
        if let Ok(mut s) = STATE.lock() {
            s.holed = false;
        }
        if stale {
            reshape();
        }
    }
}

fn release_again() {
    let press = STATE.lock().ok().and_then(|s| s.pending);
    if let Some(press) = press
        && let Some((_, up)) = flags(press.down)
    {
        send(&[input(up, press)]);
    }
}

fn responsive(h: HWND) -> bool {
    let sent = unsafe {
        SendMessageTimeoutW(
            h,
            WM_NULL,
            WPARAM(0),
            LPARAM(0),
            SMTO_ABORTIFHUNG | SMTO_BLOCK,
            ALIVE_MS,
            None,
        )
    };
    sent.0 != 0
}

fn under_cursor(h: HWND, pt: POINT) -> bool {
    unsafe { GetAncestor(WindowFromPoint(pt), GA_ROOT) == h }
}

fn on_down(pt: POINT, down: u32, data: u32) -> bool {
    let h = {
        let Ok(mut s) = STATE.lock() else { return false };
        if s.holed || s.pending.is_some() || s.hwnd == 0 {
            return false;
        }
        let h = HWND(s.hwnd as *mut core::ffi::c_void);
        if !unsafe { IsWindowVisible(h) }.as_bool() {
            return false;
        }
        let mut r = RECT::default();
        if unsafe { GetWindowRect(h, &mut r) }.is_err() {
            return false;
        }
        if !crate::shape::passes_through(&s.visible, &s.click, pt.x - r.left, pt.y - r.top) {
            return false;
        }
        s.holed = true;
        let version = s.version;
        s.pending =
            Some(Press { down, data, version, sent: false, through: false, released: false });
        h
    };
    let posted = under_cursor(h, pt)
        && unsafe { PostThreadMessageW(GetCurrentThreadId(), PRESS_AGAIN, WPARAM(0), LPARAM(0)) }
            .is_ok();
    if !posted && let Ok(mut s) = STATE.lock() {
        s.holed = false;
        s.pending = None;
    }
    posted
}

fn on_our_down() {
    if let Ok(mut s) = STATE.lock()
        && let Some(p) = s.pending.as_mut()
    {
        p.through = true;
    }
}

enum Up {
    Pass,
    Hold,
    Resend,
}

fn on_up(up: u32, ours: bool) -> bool {
    let (holed, what) = {
        let Ok(mut s) = STATE.lock() else { return false };
        let what = match s.pending {
            Some(p) if Some(p.down) == down_of(up) => {
                if ours || p.through && !p.released {
                    s.pending = None;
                    Up::Pass
                } else if !p.sent {
                    s.pending = Some(Press { released: true, ..p });
                    Up::Hold
                } else if !p.released {
                    s.pending = Some(Press { released: true, ..p });
                    Up::Resend
                } else {
                    Up::Hold
                }
            }
            _ => Up::Pass,
        };
        (s.holed, what)
    };
    match what {
        Up::Pass => {
            if holed {
                rearm(AFTER_UP_MS);
            }
            false
        }
        Up::Hold => true,
        Up::Resend => {
            let _ = unsafe {
                PostThreadMessageW(GetCurrentThreadId(), RELEASE_AGAIN, WPARAM(0), LPARAM(0))
            };
            true
        }
    }
}

unsafe extern "system" fn on_mouse(code: i32, w: WPARAM, l: LPARAM) -> LRESULT {
    if code == HC_ACTION as i32 && l.0 != 0 {
        let ev = unsafe { &*(l.0 as *const MSLLHOOKSTRUCT) };
        let button = w.0 as u32;
        let ours = ev.dwExtraInfo == OURS;
        let swallow = match button {
            WM_LBUTTONDOWN | WM_RBUTTONDOWN | WM_MBUTTONDOWN | WM_XBUTTONDOWN if ours => {
                on_our_down();
                false
            }
            WM_LBUTTONDOWN | WM_RBUTTONDOWN | WM_MBUTTONDOWN | WM_XBUTTONDOWN => {
                on_down(ev.pt, button, ev.mouseData)
            }
            WM_LBUTTONUP | WM_RBUTTONUP | WM_MBUTTONUP | WM_XBUTTONUP => on_up(button, ours),
            _ => false,
        };
        if swallow {
            return LRESULT(1);
        }
    }
    unsafe { CallNextHookEx(None, code, w, l) }
}
