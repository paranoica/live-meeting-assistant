fn inside(rects: &[[i32; 4]], x: i32, y: i32) -> bool {
    rects.iter().any(|&[rx, ry, w, h]| {
        x >= rx && y >= ry && x < rx.saturating_add(w) && y < ry.saturating_add(h)
    })
}

pub fn passes_through(visible: &[[i32; 4]], click: &[[i32; 4]], x: i32, y: i32) -> bool {
    inside(visible, x, y) && !inside(click, x, y)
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
