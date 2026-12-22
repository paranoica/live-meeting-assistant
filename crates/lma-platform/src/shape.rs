fn inside(rects: &[[i32; 4]], x: i32, y: i32) -> bool {
    rects.iter().any(|&[rx, ry, w, h]| {
        x >= rx && y >= ry && x < rx.saturating_add(w) && y < ry.saturating_add(h)
    })
}

pub fn passes_through(visible: &[[i32; 4]], click: &[[i32; 4]], x: i32, y: i32) -> bool {
    inside(visible, x, y) && !inside(click, x, y)
}

pub fn takes_mouse(click: &[[i32; 4]], x: i32, y: i32, held: bool, taking: bool) -> bool {
    if held { taking } else { inside(click, x, y) }
}

pub fn to_points(rects: &[[i32; 4]], scale: f64) -> Vec<[i32; 4]> {
    let s = if scale.is_finite() && scale > 0.0 { scale } else { 1.0 };
    rects
        .iter()
        .map(|&[x, y, w, h]| {
            let at = |v: i32| (f64::from(v) / s).floor() as i32;
            let end = |v: i32, len: i32| (f64::from(v.saturating_add(len)) / s).ceil() as i32;
            [at(x), at(y), end(x, w) - at(x), end(y, h) - at(y)]
        })
        .collect()
}

#[cfg(windows)]
pub fn set_window_shape(hwnd: isize, rects: &[[i32; 4]]) -> Result<(), String> {
    use windows::Win32::Foundation::HWND;
    use windows::Win32::Graphics::Gdi::{
        CombineRgn, CreateRectRgn, DeleteObject, HGDIOBJ, RGN_ERROR, RGN_OR, SetWindowRgn,
    };
    use windows::Win32::UI::WindowsAndMessaging::IsWindow;

    let h = HWND(hwnd as *mut core::ffi::c_void);
    if hwnd == 0 || !unsafe { IsWindow(Some(h)) }.as_bool() {
        return Err(String::from("no window"));
    }
    let shape = unsafe { CreateRectRgn(0, 0, 0, 0) };
    if shape.is_invalid() {
        return Err(String::from("CreateRectRgn failed"));
    }
    let free = || {
        let _ = unsafe { DeleteObject(HGDIOBJ(shape.0)) };
    };
    for &[x, y, w, ht] in rects.iter().filter(|r| r[2] > 0 && r[3] > 0) {
        let part = unsafe { CreateRectRgn(x, y, x.saturating_add(w), y.saturating_add(ht)) };
        if part.is_invalid() {
            free();
            return Err(String::from("CreateRectRgn failed"));
        }
        let joined = unsafe { CombineRgn(Some(shape), Some(shape), Some(part), RGN_OR) };
        let _ = unsafe { DeleteObject(HGDIOBJ(part.0)) };
        if joined == RGN_ERROR {
            free();
            return Err(String::from("CombineRgn failed"));
        }
    }
    if unsafe { SetWindowRgn(h, Some(shape), true) } == 0 {
        free();
        return Err(String::from("SetWindowRgn failed"));
    }
    Ok(())
}

#[cfg(not(windows))]
pub fn set_window_shape(_hwnd: isize, _rects: &[[i32; 4]]) -> Result<(), String> {
    Err(String::from("window shapes by handle exist only on Windows"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_overlay_takes_the_mouse_only_over_its_controls() {
        let click = [[10, 10, 100, 20]];
        assert!(takes_mouse(&click, 10, 10, false, false), "the first pixel");
        assert!(takes_mouse(&click, 109, 29, false, false), "the last pixel");
        assert!(!takes_mouse(&click, 110, 29, false, true), "just right of it");
        assert!(!takes_mouse(&click, 9, 10, false, true), "just left of it");
        assert!(!takes_mouse(&[], 0, 0, false, true), "focus off: nothing to click");
    }

    #[test]
    fn a_held_button_keeps_the_mouse_where_the_press_began() {
        let click = [[10, 10, 100, 20]];
        assert!(takes_mouse(&click, 500, 500, true, true), "a drag that left the toolbar");
        assert!(!takes_mouse(&click, 50, 15, true, false), "a drag from another app passes over");
    }

    #[test]
    fn physical_rects_become_points_without_losing_an_edge() {
        assert_eq!(to_points(&[[20, 40, 200, 60]], 2.0), [[10, 20, 100, 30]]);
        assert_eq!(to_points(&[[21, 41, 201, 61]], 2.0), [[10, 20, 101, 31]]);
        assert_eq!(to_points(&[[7, 8, 9, 10]], 1.0), [[7, 8, 9, 10]]);
        assert_eq!(to_points(&[[7, 8, 9, 10]], 0.0), [[7, 8, 9, 10]], "no scale means one");
        assert!(to_points(&[], 2.0).is_empty());
    }

    #[test]
    fn a_press_passes_through_only_on_the_drawn_parts_that_take_no_clicks() {
        let visible = [[0, 0, 100, 80], [200, 0, 50, 50]];
        let click = [[0, 0, 100, 20]];
        assert!(passes_through(&visible, &click, 50, 40), "the panel body");
        assert!(passes_through(&visible, &click, 0, 20), "first row under the toolbar");
        assert!(passes_through(&visible, &click, 99, 79), "the last pixel of the panel");
        assert!(passes_through(&visible, &click, 249, 49), "the second part");
        assert!(!passes_through(&visible, &click, 0, 0), "the toolbar takes the click");
        assert!(!passes_through(&visible, &click, 99, 19), "the toolbar's last pixel");
        assert!(!passes_through(&visible, &click, 100, 40), "just right of the panel");
        assert!(!passes_through(&visible, &click, 50, 80), "just under the panel");
        assert!(!passes_through(&visible, &click, -1, 0), "left of the window");
        assert!(!passes_through(&[], &[], 0, 0), "nothing drawn");
        assert!(passes_through(&visible, &[], 10, 10), "focus off: nothing clickable");
        assert!(!passes_through(&[[i32::MAX - 1, 0, 10, 10]], &[], i32::MIN, 0), "no overflow");
    }
}
