#![cfg(windows)]

use lma_platform::capture::keep_off_taskbar;
use windows::Win32::Foundation::HWND;
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DestroyWindow, GWL_EXSTYLE, GWL_STYLE, GetWindowLongW, SetWindowLongW,
    WS_EX_APPWINDOW, WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_POPUP, WS_THICKFRAME, WS_VISIBLE,
};
use windows::core::w;

struct Win(HWND);

impl Drop for Win {
    fn drop(&mut self) {
        let _ = unsafe { DestroyWindow(self.0) };
    }
}

fn window() -> Win {
    let h = unsafe {
        CreateWindowExW(
            WS_EX_APPWINDOW | WS_EX_TOPMOST,
            w!("STATIC"),
            w!("lma taskbar test"),
            WS_POPUP | WS_VISIBLE,
            100,
            100,
            200,
            100,
            None,
            None,
            None,
            None,
        )
    }
    .expect("create window");
    Win(h)
}

fn ex(w: &Win) -> u32 {
    unsafe { GetWindowLongW(w.0, GWL_EXSTYLE) as u32 }
}

#[test]
fn the_overlay_stays_a_tool_window_whatever_style_is_written_later() {
    let w = window();
    assert_eq!(ex(&w) & WS_EX_APPWINDOW.0, WS_EX_APPWINDOW.0, "starts as an app window");
    assert_eq!(ex(&w) & WS_EX_TOOLWINDOW.0, 0);

    keep_off_taskbar(w.0.0 as isize).unwrap();
    assert_eq!(ex(&w) & WS_EX_TOOLWINDOW.0, WS_EX_TOOLWINDOW.0);
    assert_eq!(ex(&w) & WS_EX_APPWINDOW.0, 0);
    assert_eq!(ex(&w) & WS_EX_TOPMOST.0, WS_EX_TOPMOST.0, "other bits survive");

    unsafe { SetWindowLongW(w.0, GWL_EXSTYLE, (WS_EX_APPWINDOW | WS_EX_TOPMOST).0 as i32) };
    assert_eq!(ex(&w) & WS_EX_TOOLWINDOW.0, WS_EX_TOOLWINDOW.0, "a later rewrite keeps it off");
    assert_eq!(ex(&w) & WS_EX_APPWINDOW.0, 0);

    let plain = window();
    let style = (WS_POPUP | WS_VISIBLE | WS_THICKFRAME).0;
    unsafe { SetWindowLongW(plain.0, GWL_STYLE, style as i32) };
    unsafe { SetWindowLongW(w.0, GWL_STYLE, style as i32) };
    let want = unsafe { GetWindowLongW(plain.0, GWL_STYLE) as u32 };
    let got = unsafe { GetWindowLongW(w.0, GWL_STYLE) as u32 };
    assert_eq!(got & WS_THICKFRAME.0, WS_THICKFRAME.0, "{got:#x}");
    assert_eq!(got, want, "the plain style is left alone: {got:#x} vs {want:#x}");
}

#[test]
fn a_missing_window_is_an_error() {
    assert!(keep_off_taskbar(0).is_err());
}
