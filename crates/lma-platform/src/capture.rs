#[cfg(windows)]
pub fn hide_from_capture(hwnd: isize) -> Result<(), String> {
    use windows::Win32::Foundation::HWND;
    use windows::Win32::UI::WindowsAndMessaging::{
        SetWindowDisplayAffinity, WDA_EXCLUDEFROMCAPTURE,
    };

    if hwnd == 0 {
        return Err(String::from("no window"));
    }
    let h = HWND(hwnd as *mut core::ffi::c_void);
    unsafe { SetWindowDisplayAffinity(h, WDA_EXCLUDEFROMCAPTURE) }
        .map_err(|e| format!("SetWindowDisplayAffinity: {e}"))?;
    if hidden_from_capture(hwnd) {
        Ok(())
    } else {
        Err(String::from("the window does not read back as excluded from capture"))
    }
}

#[cfg(windows)]
pub fn hidden_from_capture(hwnd: isize) -> bool {
    use windows::Win32::Foundation::HWND;
    use windows::Win32::UI::WindowsAndMessaging::{
        GetWindowDisplayAffinity, WDA_EXCLUDEFROMCAPTURE,
    };

    if hwnd == 0 {
        return false;
    }
    let mut got = 0u32;
    let h = HWND(hwnd as *mut core::ffi::c_void);
    unsafe { GetWindowDisplayAffinity(h, &mut got) }.is_ok() && got == WDA_EXCLUDEFROMCAPTURE.0
}

#[cfg(not(windows))]
pub fn hide_from_capture(_hwnd: isize) -> Result<(), String> {
    Err(String::from("capture exclusion by window handle exists only on Windows"))
}

#[cfg(not(windows))]
pub fn hidden_from_capture(_hwnd: isize) -> bool {
    false
}
