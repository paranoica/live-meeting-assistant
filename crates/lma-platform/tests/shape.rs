#![cfg(windows)]

use lma_platform::shape::set_window_shape;
use windows::Win32::Foundation::{HWND, POINT};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DestroyWindow, GA_ROOT, GetAncestor, WS_EX_TOPMOST, WS_POPUP, WS_VISIBLE,
    WindowFromPoint,
};
use windows::core::w;

struct Win(HWND);

impl Drop for Win {
    fn drop(&mut self) {
        let _ = unsafe { DestroyWindow(self.0) };
    }
}

const X: i32 = 100;
const Y: i32 = 100;

fn window() -> Win {
    let h = unsafe {
        CreateWindowExW(
            WS_EX_TOPMOST,
            w!("BUTTON"),
            w!("lma shape test"),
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

fn hits(w: &Win, x: i32, y: i32) -> bool {
    let under = unsafe { WindowFromPoint(POINT { x: X + x, y: Y + y }) };
    let root = unsafe { GetAncestor(under, GA_ROOT) };
    root == w.0
}

#[test]
fn only_the_shaped_parts_take_the_mouse() {
    let w = window();
    let h = w.0.0 as isize;
    assert!(hits(&w, 20, 20) && hits(&w, 300, 200), "an unshaped window takes the whole rect");

    set_window_shape(h, &[[10, 10, 50, 40]]).unwrap();
    assert!(hits(&w, 20, 20));
    assert!(hits(&w, 10, 10), "the first pixel is inside");
    assert!(!hits(&w, 60, 50), "the pixel just past the rect is outside");
    assert!(!hits(&w, 300, 200));

    set_window_shape(h, &[[10, 10, 50, 40], [250, 150, 100, 100]]).unwrap();
    assert!(hits(&w, 20, 20) && hits(&w, 300, 200), "two rects make one shape");

    set_window_shape(h, &[[10, 10, 0, 40], [250, 150, 100, -5]]).unwrap();
    assert!(!hits(&w, 10, 10) && !hits(&w, 300, 147), "empty rects add nothing");

    set_window_shape(h, &[]).unwrap();
    assert!(!hits(&w, 20, 20) && !hits(&w, 300, 200), "no rects lets every click through");
}

#[test]
fn a_dead_window_is_an_error() {
    let gone = window().0.0 as isize;
    assert!(set_window_shape(gone, &[[0, 0, 10, 10]]).is_err());
    assert!(set_window_shape(0, &[]).is_err());
}
