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

const TOOLWINDOW: u32 = 0x0000_0080;
const APPWINDOW: u32 = 0x0004_0000;

pub fn off_taskbar_style(ex: u32) -> u32 {
    (ex | TOOLWINDOW) & !APPWINDOW
}

#[cfg(windows)]
const OFF_TASKBAR_ID: usize = 0x4C4D_4154;

#[cfg(windows)]
pub fn keep_off_taskbar(hwnd: isize) -> Result<(), String> {
    use windows::Win32::Foundation::HWND;
    use windows::Win32::UI::Shell::SetWindowSubclass;
    use windows::Win32::UI::WindowsAndMessaging::{GWL_EXSTYLE, GetWindowLongW, SetWindowLongW};

    if hwnd == 0 {
        return Err(String::from("no window"));
    }
    let h = HWND(hwnd as *mut core::ffi::c_void);
    if !unsafe { SetWindowSubclass(h, Some(off_taskbar_proc), OFF_TASKBAR_ID, 0) }.as_bool() {
        return Err(String::from("SetWindowSubclass failed"));
    }
    unsafe { SetWindowLongW(h, GWL_EXSTYLE, GetWindowLongW(h, GWL_EXSTYLE)) };
    let now = unsafe { GetWindowLongW(h, GWL_EXSTYLE) } as u32;
    if now == off_taskbar_style(now) {
        Ok(())
    } else {
        Err(String::from("the window does not read back as a tool window"))
    }
}

#[cfg(windows)]
unsafe extern "system" fn off_taskbar_proc(
    hwnd: windows::Win32::Foundation::HWND,
    msg: u32,
    wparam: windows::Win32::Foundation::WPARAM,
    lparam: windows::Win32::Foundation::LPARAM,
    _id: usize,
    _data: usize,
) -> windows::Win32::Foundation::LRESULT {
    use windows::Win32::UI::Shell::DefSubclassProc;
    use windows::Win32::UI::WindowsAndMessaging::{GWL_EXSTYLE, STYLESTRUCT, WM_STYLECHANGING};

    if msg == WM_STYLECHANGING && wparam.0 as i32 == GWL_EXSTYLE.0 {
        let style = lparam.0 as *mut STYLESTRUCT;
        if !style.is_null() {
            unsafe { (*style).styleNew = off_taskbar_style((*style).styleNew) };
        }
    }
    unsafe { DefSubclassProc(hwnd, msg, wparam, lparam) }
}

#[cfg(not(windows))]
pub fn keep_off_taskbar(_hwnd: isize) -> Result<(), String> {
    Err(String::from("tool windows exist only on Windows"))
}

#[cfg(target_os = "macos")]
fn ns_window<'a>(handle: isize) -> Result<&'a objc2_app_kit::NSWindow, String> {
    if handle == 0 {
        return Err(String::from("no window"));
    }
    objc2::MainThreadMarker::new().ok_or("not on the main thread")?;
    Ok(unsafe { &*(handle as *const objc2_app_kit::NSWindow) })
}

#[cfg(target_os = "macos")]
pub fn hide_from_capture(handle: isize) -> Result<(), String> {
    ns_window(handle)?.setSharingType(objc2_app_kit::NSWindowSharingType::None);
    if hidden_from_capture(handle) {
        Ok(())
    } else {
        Err(String::from("the window does not read back as excluded from capture"))
    }
}

#[cfg(target_os = "macos")]
pub fn hidden_from_capture(handle: isize) -> bool {
    ns_window(handle).is_ok_and(|w| w.sharingType() == objc2_app_kit::NSWindowSharingType::None)
}

#[cfg(target_os = "macos")]
pub fn float_over_everything(handle: isize) -> Result<(), String> {
    use objc2_app_kit::{NSScreenSaverWindowLevel, NSWindowCollectionBehavior as B};
    let w = ns_window(handle)?;
    w.setLevel(NSScreenSaverWindowLevel);
    w.setCollectionBehavior(
        B::CanJoinAllSpaces | B::FullScreenAuxiliary | B::Stationary | B::IgnoresCycle,
    );
    w.setHasShadow(false);
    Ok(())
}

#[cfg(target_os = "macos")]
pub fn float_over_overlay(handle: isize) -> Result<(), String> {
    ns_window(handle)?.setLevel(objc2_app_kit::NSScreenSaverWindowLevel + 1);
    Ok(())
}

#[cfg(not(any(windows, target_os = "macos")))]
pub fn hide_from_capture(_hwnd: isize) -> Result<(), String> {
    Err(String::from("capture exclusion by window handle exists only on Windows and macOS"))
}

#[cfg(not(any(windows, target_os = "macos")))]
pub fn hidden_from_capture(_hwnd: isize) -> bool {
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    const TOPMOST: u32 = 0x0000_0008;
    const NOREDIRECTIONBITMAP: u32 = 0x0020_0000;
    const LAYERED: u32 = 0x0008_0000;

    #[test]
    fn the_overlay_style_always_leaves_the_taskbar_and_keeps_the_rest() {
        let tao_default = APPWINDOW | TOPMOST | NOREDIRECTIONBITMAP;
        let fixed = off_taskbar_style(tao_default);
        assert_eq!(fixed & TOOLWINDOW, TOOLWINDOW, "a tool window gets no taskbar button");
        assert_eq!(fixed & APPWINDOW, 0, "an app window forces a taskbar button back");
        assert_eq!(fixed & (TOPMOST | NOREDIRECTIONBITMAP), TOPMOST | NOREDIRECTIONBITMAP);
        assert_eq!(off_taskbar_style(0), 0x0000_0080);
        assert_eq!(off_taskbar_style(0x0004_0000), 0x0000_0080);
        assert_eq!(off_taskbar_style(TOOLWINDOW | LAYERED), TOOLWINDOW | LAYERED);
        assert_eq!(off_taskbar_style(fixed), fixed);
    }
}
