#![cfg(windows)]

use std::time::{Duration, Instant};

use lma_platform::screen::capture;
use windows::Win32::Foundation::{COLORREF, HWND, LPARAM, LRESULT, WPARAM};
use windows::Win32::Graphics::Gdi::{CreateSolidBrush, HBRUSH};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, GetSystemMetrics, MSG,
    PM_REMOVE, PeekMessageW, RegisterClassW, SM_CXVIRTUALSCREEN, SM_CYVIRTUALSCREEN,
    SM_XVIRTUALSCREEN, SM_YVIRTUALSCREEN, WNDCLASSW, WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_POPUP,
    WS_VISIBLE,
};
use windows::core::{PCWSTR, w};

unsafe extern "system" fn proc(h: HWND, m: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    unsafe { DefWindowProcW(h, m, wp, lp) }
}

struct Win(HWND);

impl Drop for Win {
    fn drop(&mut self) {
        let _ = unsafe { DestroyWindow(self.0) };
    }
}

fn swatch(class: PCWSTR, bgr: u32, x: i32, y: i32) -> Win {
    let brush: HBRUSH = unsafe { CreateSolidBrush(COLORREF(bgr)) };
    let wc = WNDCLASSW {
        lpfnWndProc: Some(proc),
        lpszClassName: class,
        hbrBackground: brush,
        ..Default::default()
    };
    unsafe { RegisterClassW(&wc) };
    let h = unsafe {
        CreateWindowExW(
            WS_EX_TOPMOST | WS_EX_TOOLWINDOW,
            class,
            w!("lma screen test"),
            WS_POPUP | WS_VISIBLE,
            x,
            y,
            120,
            90,
            None,
            None,
            None,
            None,
        )
    }
    .expect("create window");
    Win(h)
}

fn pump(for_how_long: Duration) {
    let until = Instant::now() + for_how_long;
    let mut msg = MSG::default();
    while Instant::now() < until {
        while unsafe { PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE) }.as_bool() {
            unsafe { DispatchMessageW(&msg) };
        }
        std::thread::sleep(Duration::from_millis(10));
    }
}

#[test]
fn the_whole_desktop_is_captured_with_what_is_on_top() {
    let _red = swatch(w!("lma-screen-red"), 0x0000_00FF, 200, 150);
    let _green = swatch(w!("lma-screen-green"), 0x0000_FF00, 400, 150);
    pump(Duration::from_millis(500));
    let f = capture().expect("capture");
    let metric = |m| unsafe { GetSystemMetrics(m) };
    assert_eq!((f.left, f.top), (metric(SM_XVIRTUALSCREEN), metric(SM_YVIRTUALSCREEN)));
    assert_eq!(
        (f.width as i32, f.height as i32),
        (metric(SM_CXVIRTUALSCREEN), metric(SM_CYVIRTUALSCREEN))
    );
    assert_eq!(f.rgba.len(), f.width as usize * f.height as usize * 4);
    let at = |x: i32, y: i32| {
        let i = (((y - f.top) as usize) * f.width as usize + (x - f.left) as usize) * 4;
        [f.rgba[i], f.rgba[i + 1], f.rgba[i + 2], f.rgba[i + 3]]
    };
    assert_eq!(at(260, 195), [255, 0, 0, 255], "red is red, not blue");
    assert_eq!(at(200, 150), [255, 0, 0, 255], "the first pixel of the window");
    assert_eq!(at(319, 239), [255, 0, 0, 255], "the last pixel of the window");
    assert_eq!(at(460, 195), [0, 255, 0, 255]);
    assert_ne!(at(320, 195), [255, 0, 0, 255], "just past the window is the desktop");
}
