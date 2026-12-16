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
