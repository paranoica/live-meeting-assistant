pub struct Frame {
    pub left: i32,
    pub top: i32,
    pub width: u32,
    pub height: u32,
    pub rgba: Vec<u8>,
}

#[cfg(target_os = "macos")]
#[path = "screen_mac.rs"]
mod mac;

#[cfg(target_os = "macos")]
pub use mac::{allowed, ask_permission, capture};

#[cfg(not(any(windows, target_os = "macos")))]
pub fn capture() -> anyhow::Result<Frame> {
    anyhow::bail!("screen capture is not supported on this OS yet")
}

#[cfg(windows)]
pub fn capture() -> anyhow::Result<Frame> {
    use windows::Win32::Graphics::Gdi::{
        BI_RGB, BITMAPINFO, BITMAPINFOHEADER, BitBlt, CAPTUREBLT, CreateCompatibleBitmap,
        CreateCompatibleDC, DIB_RGB_COLORS, DeleteDC, DeleteObject, GetDC, GetDIBits, HBITMAP, HDC,
        HGDIOBJ, ReleaseDC, SRCCOPY, SelectObject,
    };
    use windows::Win32::UI::WindowsAndMessaging::{
        GetSystemMetrics, SM_CXVIRTUALSCREEN, SM_CYVIRTUALSCREEN, SM_XVIRTUALSCREEN,
        SM_YVIRTUALSCREEN,
    };

    struct Screen(HDC);
    impl Drop for Screen {
        fn drop(&mut self) {
            unsafe { ReleaseDC(None, self.0) };
        }
    }
    struct Memory(HDC);
    impl Drop for Memory {
        fn drop(&mut self) {
            let _ = unsafe { DeleteDC(self.0) };
        }
    }
    struct Bitmap(HBITMAP);
    impl Drop for Bitmap {
        fn drop(&mut self) {
            let _ = unsafe { DeleteObject(HGDIOBJ(self.0.0)) };
        }
    }
    struct Selected(HDC, HGDIOBJ);
    impl Drop for Selected {
        fn drop(&mut self) {
            unsafe { SelectObject(self.0, self.1) };
        }
    }

    let metric = |m| unsafe { GetSystemMetrics(m) };
    let (left, top) = (metric(SM_XVIRTUALSCREEN), metric(SM_YVIRTUALSCREEN));
    let (w, h) = (metric(SM_CXVIRTUALSCREEN), metric(SM_CYVIRTUALSCREEN));
    anyhow::ensure!(w > 0 && h > 0, "no screen to capture");

    let screen = Screen(unsafe { GetDC(None) });
    anyhow::ensure!(!screen.0.is_invalid(), "no screen device context");
    let memory = Memory(unsafe { CreateCompatibleDC(Some(screen.0)) });
    anyhow::ensure!(!memory.0.is_invalid(), "no memory device context");
    let bitmap = Bitmap(unsafe { CreateCompatibleBitmap(screen.0, w, h) });
    anyhow::ensure!(!bitmap.0.is_invalid(), "no bitmap for {w}x{h}");
    let old = unsafe { SelectObject(memory.0, HGDIOBJ(bitmap.0.0)) };
    let selected = Selected(memory.0, old);
    unsafe {
        BitBlt(memory.0, 0, 0, w, h, Some(screen.0), left, top, SRCCOPY | CAPTUREBLT)?;
    }
    drop(selected);

    let mut info = BITMAPINFO {
        bmiHeader: BITMAPINFOHEADER {
            biSize: size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: w,
            biHeight: -h,
            biPlanes: 1,
            biBitCount: 32,
            biCompression: BI_RGB.0,
            ..Default::default()
        },
        ..Default::default()
    };
    let mut rgba = vec![0u8; w as usize * h as usize * 4];
    let lines = unsafe {
        GetDIBits(
            memory.0,
            bitmap.0,
            0,
            h as u32,
            Some(rgba.as_mut_ptr().cast()),
            &mut info,
            DIB_RGB_COLORS,
        )
    };
    anyhow::ensure!(lines == h, "the screen came back short: {lines} of {h} lines");
    for px in rgba.chunks_exact_mut(4) {
        px.swap(0, 2);
        px[3] = 255;
    }
    Ok(Frame { left, top, width: w as u32, height: h as u32, rgba })
}
