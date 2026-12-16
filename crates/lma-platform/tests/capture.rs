#![cfg(windows)]

use lma_platform::capture::{hidden_from_capture, hide_from_capture};
use windows::Win32::Foundation::HWND;
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DestroyWindow, WINDOW_EX_STYLE, WS_CHILD, WS_POPUP, WS_VISIBLE,
};
use windows::core::w;

struct Win(HWND);

impl Drop for Win {
    fn drop(&mut self) {
        let _ = unsafe { DestroyWindow(self.0) };
    }
}

fn window(parent: Option<HWND>) -> Win {
    let style = if parent.is_some() { WS_CHILD | WS_VISIBLE } else { WS_POPUP | WS_VISIBLE };
    let h = unsafe {
        CreateWindowExW(
            WINDOW_EX_STYLE(0),
            w!("STATIC"),
            w!("lma capture test"),
            style,
            10,
            10,
            200,
            100,
            parent,
            None,
            None,
            None,
        )
    }
    .expect("create window");
    Win(h)
}

fn raw(w: &Win) -> isize {
    w.0.0 as isize
}

#[test]
fn a_top_level_window_is_hidden_and_reads_back() {
    let top = window(None);
    let other = window(None);
    assert!(!hidden_from_capture(raw(&top)));
    hide_from_capture(raw(&top)).unwrap();
    assert!(hidden_from_capture(raw(&top)));
    assert!(!hidden_from_capture(raw(&other)), "only the window asked for changes");
    hide_from_capture(raw(&top)).unwrap();
    assert!(hidden_from_capture(raw(&top)));
}

#[test]
fn a_child_or_dead_window_is_an_error() {
    let top = window(None);
    let child = window(Some(top.0));
    assert!(hide_from_capture(raw(&child)).is_err());
    assert!(!hidden_from_capture(raw(&child)));
    let gone = raw(&window(None));
    assert!(hide_from_capture(gone).is_err());
    assert!(hide_from_capture(0).is_err());
    assert!(!hidden_from_capture(0));
}
