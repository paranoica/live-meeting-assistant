#![cfg(windows)]

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use lma_platform::clickthrough;
use windows::Win32::Foundation::{HWND, POINT};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    INPUT, INPUT_0, INPUT_MOUSE, MOUSEEVENTF_ABSOLUTE, MOUSEEVENTF_LEFTDOWN, MOUSEEVENTF_LEFTUP,
    MOUSEEVENTF_MOVE, MOUSEEVENTF_VIRTUALDESK, MOUSEINPUT, SendInput,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DestroyWindow, DispatchMessageW, GA_ROOT, GetAncestor, GetSystemMetrics, MSG,
    PM_REMOVE, PeekMessageW, SM_CXVIRTUALSCREEN, SM_CYVIRTUALSCREEN, SM_XVIRTUALSCREEN,
    SM_YVIRTUALSCREEN, TranslateMessage, WINDOW_EX_STYLE, WM_LBUTTONDBLCLK, WM_LBUTTONDOWN,
    WM_LBUTTONUP, WS_EX_TOPMOST, WS_POPUP, WS_VISIBLE, WindowFromPoint,
};
use windows::core::w;

struct Win(HWND);

impl Drop for Win {
    fn drop(&mut self) {
        let _ = unsafe { DestroyWindow(self.0) };
    }
}

const X: i32 = 300;
const Y: i32 = 200;

fn window(top: bool) -> Win {
    let ex = if top { WS_EX_TOPMOST } else { WINDOW_EX_STYLE(0) };
    let h = unsafe {
        CreateWindowExW(
            ex,
            w!("BUTTON"),
            w!("lma click-through test"),
            WS_POPUP | WS_VISIBLE,
            X,
            Y,
            400,
            300,
            None,
            None,
            None,
            None,
        )
    }
    .expect("create window");
    Win(h)
}

fn mouse(x: i32, y: i32, flags: windows::Win32::UI::Input::KeyboardAndMouse::MOUSE_EVENT_FLAGS) {
    let m = |v: i32, o: i32, size: i32| ((v - o) * 65535 + size / 2) / (size - 1);
    let (ox, oy) =
        unsafe { (GetSystemMetrics(SM_XVIRTUALSCREEN), GetSystemMetrics(SM_YVIRTUALSCREEN)) };
    let (w, h) =
        unsafe { (GetSystemMetrics(SM_CXVIRTUALSCREEN), GetSystemMetrics(SM_CYVIRTUALSCREEN)) };
    let input = INPUT {
        r#type: INPUT_MOUSE,
        Anonymous: INPUT_0 {
            mi: MOUSEINPUT {
                dx: m(x, ox, w),
                dy: m(y, oy, h),
                dwFlags: flags | MOUSEEVENTF_ABSOLUTE | MOUSEEVENTF_VIRTUALDESK | MOUSEEVENTF_MOVE,
                ..Default::default()
            },
        },
    };
    assert_eq!(unsafe { SendInput(&[input], size_of::<INPUT>() as i32) }, 1);
}

static EVENTS: Mutex<Vec<(u32, isize)>> = Mutex::new(Vec::new());

fn pump(ms: u64) {
    let until = Instant::now() + Duration::from_millis(ms);
    while Instant::now() < until {
        let mut msg = MSG::default();
        while unsafe { PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE) }.as_bool() {
            let event = match msg.message {
                WM_LBUTTONDOWN | WM_LBUTTONDBLCLK => Some(WM_LBUTTONDOWN),
                WM_LBUTTONUP => Some(WM_LBUTTONUP),
                _ => None,
            };
            if let Some(e) = event {
                EVENTS.lock().unwrap().push((e, msg.hwnd.0 as isize));
            }
            unsafe {
                let _ = TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
        }
        std::thread::sleep(Duration::from_millis(5));
    }
}

struct Below {
    hwnd: isize,
    stop: Arc<AtomicBool>,
    thread: Option<std::thread::JoinHandle<()>>,
}

impl Drop for Below {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

fn below_in_its_own_thread() -> Below {
    let stop = Arc::new(AtomicBool::new(false));
    let (tx, rx) = std::sync::mpsc::channel();
    let flag = stop.clone();
    let thread = std::thread::spawn(move || {
        let w = window(false);
        tx.send(w.0.0 as isize).unwrap();
        while !flag.load(Ordering::SeqCst) {
            pump(20);
        }
    });
    Below { hwnd: rx.recv().unwrap(), stop, thread: Some(thread) }
}

fn downs() -> Vec<isize> {
    let events = EVENTS.lock().unwrap();
    events.iter().filter(|e| e.0 == WM_LBUTTONDOWN).map(|e| e.1).collect()
}

fn click(x: i32, y: i32) -> Vec<isize> {
    EVENTS.lock().unwrap().clear();
    mouse(X + x, Y + y, Default::default());
    pump(150);
    mouse(X + x, Y + y, MOUSEEVENTF_LEFTDOWN);
    pump(100);
    mouse(X + x, Y + y, MOUSEEVENTF_LEFTUP);
    pump(300);
    downs()
}

fn on_top(w: &Win, x: i32, y: i32) -> bool {
    let under = unsafe { WindowFromPoint(POINT { x: X + x, y: Y + y }) };
    unsafe { GetAncestor(under, GA_ROOT) == w.0 }
}

#[test]
#[ignore = "moves the real mouse; run on a Windows desktop"]
fn a_press_on_the_panel_body_reaches_the_window_below_and_the_panel_comes_back() {
    let below = below_in_its_own_thread();
    let panel = window(true);
    let _hook = clickthrough::install().unwrap();
    let h = panel.0.0 as isize;
    clickthrough::set(h, vec![[0, 0, 400, 300]], vec![[0, 0, 400, 50]]).unwrap();
    pump(200);
    assert!(on_top(&panel, 200, 150), "the panel is drawn over the window below");

    assert_eq!(click(200, 150), vec![below.hwnd], "the panel body lets the press through");
    assert!(on_top(&panel, 200, 150), "the panel is back after the click");

    assert_eq!(click(200, 20), vec![panel.0.0 as isize], "the toolbar keeps its click");

    clickthrough::set(h, vec![[0, 0, 400, 300]], vec![[0, 0, 400, 300]]).unwrap();
    pump(100);
    assert_eq!(
        click(200, 150),
        vec![panel.0.0 as isize],
        "with focus on, the whole panel is clickable"
    );

    clickthrough::set(h, vec![[0, 0, 400, 300]], vec![]).unwrap();
    pump(100);
    assert_eq!(
        click(200, 20),
        vec![below.hwnd],
        "with focus off, even the toolbar lets it through"
    );
    assert!(on_top(&panel, 200, 20));
}

#[test]
#[ignore = "moves the real mouse; run on a Windows desktop"]
fn a_busy_panel_keeps_its_press_and_the_hook_survives_it() {
    let below = below_in_its_own_thread();
    let panel = window(true);
    let _hook = clickthrough::install().unwrap();
    let h = panel.0.0 as isize;
    clickthrough::set(h, vec![[0, 0, 400, 300]], vec![]).unwrap();
    pump(200);

    EVENTS.lock().unwrap().clear();
    mouse(X + 200, Y + 150, Default::default());
    pump(150);
    let presser = std::thread::spawn(|| {
        mouse(X + 200, Y + 150, MOUSEEVENTF_LEFTDOWN);
        mouse(X + 200, Y + 150, MOUSEEVENTF_LEFTUP);
    });
    std::thread::sleep(Duration::from_millis(2500));
    presser.join().unwrap();
    pump(300);
    assert_eq!(
        downs(),
        vec![h],
        "a panel too busy to answer keeps the press instead of vanishing under it"
    );
    assert!(on_top(&panel, 200, 150));

    assert_eq!(click(200, 150), vec![below.hwnd], "the hook still works after the busy spell");
}

#[test]
#[ignore = "moves the real mouse; run on a Windows desktop"]
fn shape_changes_during_presses_never_lock_the_window_and_the_hook_together() {
    let _below = below_in_its_own_thread();
    let panel = window(true);
    let _hook = clickthrough::install().unwrap();
    let h = panel.0.0 as isize;
    clickthrough::set(h, vec![[0, 0, 400, 300]], vec![]).unwrap();
    pump(200);
    let done = Arc::new(AtomicBool::new(false));
    let flag = done.clone();
    std::thread::spawn(move || {
        std::thread::sleep(Duration::from_secs(40));
        if !flag.load(Ordering::SeqCst) {
            eprintln!("the overlay and the hook locked each other up");
            std::process::exit(3);
        }
    });
    let presser = std::thread::spawn(|| {
        for _ in 0..40 {
            mouse(X + 200, Y + 150, MOUSEEVENTF_LEFTDOWN);
            std::thread::sleep(Duration::from_millis(15));
            mouse(X + 200, Y + 150, MOUSEEVENTF_LEFTUP);
            std::thread::sleep(Duration::from_millis(25));
        }
    });
    let mut tall = true;
    while !presser.is_finished() {
        let height = if tall { 300 } else { 299 };
        clickthrough::set(h, vec![[0, 0, 400, height]], vec![]).unwrap();
        tall = !tall;
        pump(1);
    }
    presser.join().unwrap();
    done.store(true, Ordering::SeqCst);
    pump(300);
    assert!(on_top(&panel, 200, 150), "the panel is back once the presses end");
}

#[test]
#[ignore = "moves the real mouse; run on a Windows desktop"]
fn a_quick_tap_reaches_the_window_below_whole_and_in_order() {
    let below = below_in_its_own_thread();
    let panel = window(true);
    let _hook = clickthrough::install().unwrap();
    clickthrough::set(panel.0.0 as isize, vec![[0, 0, 400, 300]], vec![]).unwrap();
    mouse(X + 200, Y + 150, Default::default());
    pump(200);
    for together in [false, true] {
        EVENTS.lock().unwrap().clear();
        let tap = std::thread::spawn(move || {
            let at = |flags| {
                let mut i = INPUT { r#type: INPUT_MOUSE, ..Default::default() };
                i.Anonymous.mi.dwFlags = flags;
                i
            };
            let (down, up) = (at(MOUSEEVENTF_LEFTDOWN), at(MOUSEEVENTF_LEFTUP));
            let size = size_of::<INPUT>() as i32;
            if together {
                assert_eq!(unsafe { SendInput(&[down, up], size) }, 2);
            } else {
                assert_eq!(unsafe { SendInput(&[down], size) }, 1);
                assert_eq!(unsafe { SendInput(&[up], size) }, 1);
            }
        });
        pump(500);
        tap.join().unwrap();
        let events = EVENTS.lock().unwrap().clone();
        assert_eq!(
            events,
            vec![(WM_LBUTTONDOWN, below.hwnd), (WM_LBUTTONUP, below.hwnd)],
            "sent together: {together}; the window below gets the press and then its release"
        );
        assert!(on_top(&panel, 200, 150));
    }
}

#[test]
#[ignore = "moves the real mouse; run on a Windows desktop"]
fn the_hook_keeps_answering_while_a_restore_waits_on_a_busy_panel() {
    let below = below_in_its_own_thread();
    let panel = window(true);
    let _hook = clickthrough::install().unwrap();
    clickthrough::set(panel.0.0 as isize, vec![[0, 0, 200, 300]], vec![]).unwrap();
    mouse(X + 100, Y + 150, Default::default());
    pump(200);
    EVENTS.lock().unwrap().clear();
    let pressed = Arc::new(AtomicBool::new(false));
    let flag = pressed.clone();
    let presser = std::thread::spawn(move || {
        mouse(X + 100, Y + 150, MOUSEEVENTF_LEFTDOWN);
        flag.store(true, Ordering::SeqCst);
        std::thread::sleep(Duration::from_millis(30));
        mouse(X + 100, Y + 150, MOUSEEVENTF_LEFTUP);
        std::thread::sleep(Duration::from_millis(600));
        let started = Instant::now();
        mouse(X + 300, Y + 150, MOUSEEVENTF_LEFTDOWN);
        mouse(X + 300, Y + 150, MOUSEEVENTF_LEFTUP);
        started.elapsed()
    });
    while !pressed.load(Ordering::SeqCst) {
        pump(1);
    }
    pump(10);
    std::thread::sleep(Duration::from_millis(2500));
    let took = presser.join().unwrap();
    pump(500);
    assert!(took < Duration::from_millis(250), "a press elsewhere waited {took:?} on the hook");
    assert_eq!(downs(), vec![below.hwnd, below.hwnd]);
    assert!(on_top(&panel, 100, 150), "the panel is back once it is free again");
    assert_eq!(click(100, 150), vec![below.hwnd], "the hook is still installed");
}
