#![windows_subsystem = "windows"]

use std::sync::{Mutex, OnceLock};
use std::time::Duration;

use tao::event::{Event, StartCause, WindowEvent};
use tao::event_loop::{ControlFlow, EventLoopBuilder};
use tao::window::WindowBuilder;
use wry::WebViewBuilder;

static OUT: OnceLock<Mutex<std::fs::File>> = OnceLock::new();
static VIA: OnceLock<String> = OnceLock::new();

#[cfg(windows)]
mod cap;

macro_rules! say {
    ($($t:tt)*) => {{
        let line = format!($($t)*);
        match crate::OUT.get() {
            Some(f) => {
                let mut f = f.lock().unwrap();
                let _ = std::io::Write::write_fmt(&mut *f, format_args!("{line}\n"));
                let _ = std::io::Write::flush(&mut *f);
            }
            None => println!("{line}"),
        }
    }};
}

const CLEAR_PAGE: &str = r#"<html><body style="margin:0;background:transparent;height:100vh;display:flex;align-items:center;justify-content:center"><div style="width:200px;height:100px;background:#ff00ff"></div></body></html>"#;

const PAGE: &str = r#"<html><body style="margin:0;background:#ff00ff;color:#000;font:bold 48px sans-serif;display:flex;align-items:center;justify-content:center;height:100vh">LMA MARKER</body></html>"#;

#[derive(Clone, Copy, PartialEq)]
enum Step {
    Settle,
    Hidden,
    Shown,
    Done,
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let args: Vec<String> = std::env::args().collect();
    let cycles: u32 = args
        .iter()
        .position(|a| a == "--cycles")
        .and_then(|i| args.get(i + 1))
        .and_then(|v| v.parse().ok())
        .unwrap_or(20);
    let reapply = !args.iter().any(|a| a == "--no-reapply");
    let children = !args.iter().any(|a| a == "--top-only");
    let stay = args.iter().any(|a| a == "--stay");
    let protect = !args.iter().any(|a| a == "--no-protect");
    let via = args
        .iter()
        .position(|a| a == "--via")
        .and_then(|i| args.get(i + 1))
        .cloned()
        .unwrap_or_else(|| "gdi".into());
    let _ = VIA.set(via);
    if let Some(path) = args.iter().position(|a| a == "--out").and_then(|i| args.get(i + 1)) {
        let _ = OUT.set(Mutex::new(std::fs::File::create(path)?));
    }

    let event_loop = EventLoopBuilder::<()>::with_user_event().build();
    let proxy = event_loop.create_proxy();
    std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(1500));
        while proxy.send_event(()).is_ok() {
            std::thread::sleep(Duration::from_millis(700));
        }
    });
    let clear = args.iter().any(|a| a == "--transparent");
    let bare = args.iter().any(|a| a == "--bare");
    let noredir = args.iter().any(|a| a == "--noredir");
    let mut builder = WindowBuilder::new();
    {
        use tao::platform::windows::WindowBuilderExtWindows;
        builder = builder.with_no_redirection_bitmap(noredir);
    }
    let window = builder
        .with_title("lma-win-stealth")
        .with_inner_size(tao::dpi::LogicalSize::new(640.0, 320.0))
        .with_position(tao::dpi::LogicalPosition::new(200.0, 200.0))
        .with_always_on_top(true)
        .with_decorations(!clear)
        .with_transparent(clear)
        .build(&event_loop)?;
    let _webview = if bare {
        None
    } else if args.iter().any(|a| a == "--colorkey") {
        Some(WebViewBuilder::new().with_background_color((1, 0, 1, 255)).with_html(CLEAR_PAGE).build(&window)?)
    } else if clear {
        Some(WebViewBuilder::new().with_transparent(true).with_html(CLEAR_PAGE).build(&window)?)
    } else {
        Some(WebViewBuilder::new().with_html(PAGE).build(&window)?)
    };

    let mut step = Step::Settle;
    let mut done = 0u32;
    let mut kept = 0u32;
    event_loop.run(move |event, _, flow| {
        *flow = ControlFlow::Wait;
        match event {
            Event::NewEvents(StartCause::Init) => {
                if args.iter().any(|a| a == "--colorkey") {
                    imp::color_key(&window, args.iter().any(|a| a == "--passthrough"));
                }
                if args.iter().any(|a| a == "--ex-transparent") {
                    imp::ex_transparent(&window);
                }
                if args.iter().any(|a| a == "--region") {
                    imp::region(&window);
                }
                if args.iter().any(|a| a == "--ignore-cursor") {
                    let _ = window.set_ignore_cursor_events(true);
                    if args.iter().any(|a| a == "--layered-alpha") {
                        imp::opaque_layer(&window);
                    }
                }
                if protect {
                    imp::protect(&window, children);
                }
                imp::report("start", &window);
            }
            Event::WindowEvent { event: WindowEvent::CloseRequested, .. } => {
                *flow = ControlFlow::Exit;
            }
            Event::UserEvent(()) => {
                step = match step {
                    Step::Settle => {
                        imp::report("settled", &window);
                        if cycles == 0 { Step::Done } else {
                            window.set_visible(false);
                            Step::Hidden
                        }
                    }
                    Step::Hidden => {
                        window.set_visible(true);
                        Step::Shown
                    }
                    Step::Shown => {
                        done += 1;
                        let before = imp::affinity(&window);
                        if before == imp::EXCLUDE {
                            kept += 1;
                        }
                        imp::report(&format!("cycle {done} before_reapply={before:#x}"), &window);
                        if reapply && protect {
                            imp::protect(&window, children);
                        }
                        if done >= cycles {
                            say!("summary cycles={cycles} kept_without_reapply={kept} reapply={reapply} children={children}");
                            Step::Done
                        } else {
                            window.set_visible(false);
                            Step::Hidden
                        }
                    }
                    Step::Done => {
                        if !stay {
                            *flow = ControlFlow::Exit;
                        }
                        Step::Done
                    }
                };
            }
            _ => {}
        }
    });
}

#[cfg(windows)]
mod imp {
    use tao::platform::windows::WindowExtWindows;
    use windows::Win32::Foundation::{HWND, LPARAM, RECT};
    use windows::Win32::Graphics::Gdi::{
        BI_RGB, BITMAPINFO, BITMAPINFOHEADER, BitBlt, CAPTUREBLT, CreateCompatibleBitmap,
        CreateCompatibleDC, DIB_RGB_COLORS, DeleteDC, DeleteObject, GetDC, GetDIBits, ReleaseDC,
        SRCCOPY, SelectObject,
    };
    use windows::Win32::UI::WindowsAndMessaging::{
        EnumChildWindows, GetWindowDisplayAffinity, GetWindowRect, SetWindowDisplayAffinity,
        WDA_EXCLUDEFROMCAPTURE,
    };
    use windows::core::BOOL;

    pub const EXCLUDE: u32 = WDA_EXCLUDEFROMCAPTURE.0;

    fn hwnd(window: &tao::window::Window) -> HWND {
        HWND(window.hwnd() as *mut core::ffi::c_void)
    }

    fn kids(parent: HWND) -> Vec<HWND> {
        unsafe extern "system" fn add(h: HWND, l: LPARAM) -> BOOL {
            let out = unsafe { &mut *(l.0 as *mut Vec<HWND>) };
            out.push(h);
            BOOL(1)
        }
        let mut out: Vec<HWND> = Vec::new();
        unsafe {
            let _ = EnumChildWindows(Some(parent), Some(add), LPARAM(&mut out as *mut _ as isize));
        }
        out
    }

    fn get(h: HWND) -> u32 {
        let mut v = 0u32;
        unsafe {
            if GetWindowDisplayAffinity(h, &mut v).is_err() {
                return u32::MAX;
            }
        }
        v
    }

    pub fn affinity(window: &tao::window::Window) -> u32 {
        get(hwnd(window))
    }

    pub fn protect(window: &tao::window::Window, children: bool) {
        let top = hwnd(window);
        let r = unsafe { SetWindowDisplayAffinity(top, WDA_EXCLUDEFROMCAPTURE) };
        if let Err(e) = r {
            say!("set top failed: {e}");
        }
        if children {
            for k in kids(top) {
                if let Err(e) = unsafe { SetWindowDisplayAffinity(k, WDA_EXCLUDEFROMCAPTURE) } {
                    say!("set child {:?} failed: {e}", k.0);
                }
            }
        }
    }

    fn capture(top: HWND) -> Result<(f64, f64), String> {
        unsafe {
            let mut r = RECT::default();
            GetWindowRect(top, &mut r).map_err(|e| format!("rect: {e}"))?;
            let (w, h) = (r.right - r.left, r.bottom - r.top);
            if w <= 0 || h <= 0 {
                return Err("empty rect".into());
            }
            let screen = GetDC(None);
            if screen.is_invalid() {
                return Err("GetDC failed".into());
            }
            let mem = CreateCompatibleDC(Some(screen));
            let bmp = CreateCompatibleBitmap(screen, w, h);
            let old = SelectObject(mem, bmp.into());
            let blt = BitBlt(mem, 0, 0, w, h, Some(screen), r.left, r.top, SRCCOPY | CAPTUREBLT);
            SelectObject(mem, old);
            let mut info = BITMAPINFO {
                bmiHeader: BITMAPINFOHEADER {
                    biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                    biWidth: w,
                    biHeight: -h,
                    biPlanes: 1,
                    biBitCount: 32,
                    biCompression: BI_RGB.0,
                    ..Default::default()
                },
                ..Default::default()
            };
            let mut px = vec![0u8; (w * h * 4) as usize];
            let lines = GetDIBits(
                mem,
                bmp,
                0,
                h as u32,
                Some(px.as_mut_ptr().cast()),
                &mut info,
                DIB_RGB_COLORS,
            );
            let _ = DeleteObject(bmp.into());
            let _ = DeleteDC(mem);
            ReleaseDC(None, screen);
            blt.map_err(|e| format!("BitBlt: {e}"))?;
            if lines != h {
                return Err(format!("GetDIBits returned {lines} of {h} lines"));
            }
            let total = (w * h) as f64;
            let magenta =
                px.chunks_exact(4).filter(|p| p[2] > 200 && p[1] < 60 && p[0] > 200).count();
            let black = px.chunks_exact(4).filter(|p| p[0] < 16 && p[1] < 16 && p[2] < 16).count();
            Ok((magenta as f64 / total, black as f64 / total))
        }
    }

    pub fn color_key(window: &tao::window::Window, passthrough: bool) {
        use windows::Win32::UI::WindowsAndMessaging::{GWL_EXSTYLE, GetWindowLongPtrW, LWA_COLORKEY, SetLayeredWindowAttributes, SetWindowLongPtrW, WS_EX_LAYERED, WS_EX_TRANSPARENT};
        let h = hwnd(window);
        let mut add = WS_EX_LAYERED.0 as isize;
        if passthrough {
            add |= WS_EX_TRANSPARENT.0 as isize;
        }
        unsafe {
            let ex = GetWindowLongPtrW(h, GWL_EXSTYLE);
            SetWindowLongPtrW(h, GWL_EXSTYLE, ex | add);
        }
        let r = unsafe { SetLayeredWindowAttributes(h, windows::Win32::Foundation::COLORREF(0x0001_0001), 0, LWA_COLORKEY) };
        say!("color key: {r:?} passthrough={passthrough}");
    }

    pub fn ex_transparent(window: &tao::window::Window) {
        use windows::Win32::UI::WindowsAndMessaging::{GWL_EXSTYLE, GetWindowLongPtrW, SetWindowLongPtrW, WS_EX_TRANSPARENT};
        let h = hwnd(window);
        unsafe {
            let ex = GetWindowLongPtrW(h, GWL_EXSTYLE);
            SetWindowLongPtrW(h, GWL_EXSTYLE, ex | WS_EX_TRANSPARENT.0 as isize);
        }
        say!("ex transparent set");
    }

    pub fn region(window: &tao::window::Window) {
        use windows::Win32::Graphics::Gdi::{CreateRectRgn, SetWindowRgn};
        let h = hwnd(window);
        let mut r = RECT::default();
        let _ = unsafe { windows::Win32::UI::WindowsAndMessaging::GetClientRect(h, &mut r) };
        let rgn = unsafe { CreateRectRgn(0, 0, r.right / 4, r.bottom / 4) };
        let ok = unsafe { SetWindowRgn(h, Some(rgn), true) };
        say!("region {}x{} set={ok}", r.right / 4, r.bottom / 4);
    }

    pub fn opaque_layer(window: &tao::window::Window) {
        use windows::Win32::UI::WindowsAndMessaging::{LWA_ALPHA, SetLayeredWindowAttributes};
        let r = unsafe { SetLayeredWindowAttributes(hwnd(window), windows::Win32::Foundation::COLORREF(0), 255, LWA_ALPHA) };
        say!("layered alpha: {r:?}");
    }

    pub fn report(label: &str, window: &tao::window::Window) {
        let top = hwnd(window);
        let ks: Vec<String> = kids(top).into_iter().map(|k| format!("{:#x}", get(k))).collect();
        let via = crate::VIA.get().map(String::as_str).unwrap_or("gdi");
        let mut parts = Vec::new();
        if via == "gdi" || via == "all" {
            parts.push(match capture(top) {
                Ok((m, b)) => format!("gdi magenta={m:.3} black={b:.3}"),
                Err(e) => format!("gdi error={e}"),
            });
        }
        let mut r = RECT::default();
        let _ = unsafe { GetWindowRect(top, &mut r) };
        if via == "dda" || via == "all" {
            parts.push(match crate::cap::dda(r) {
                Ok(s) => format!("[{}] magenta={:.3} black={:.3}", s.how, s.magenta, s.black),
                Err(e) => format!("dda error={e}"),
            });
        }
        if via == "wgc" || via == "all" {
            parts.push(match crate::cap::wgc(r) {
                Ok(s) => format!("[{}] magenta={:.3} black={:.3}", s.how, s.magenta, s.black),
                Err(e) => format!("wgc error={e}"),
            });
        }
        let center = windows::Win32::Foundation::POINT { x: (r.left + r.right) / 2, y: (r.top + r.bottom) / 2 };
        let under = unsafe { windows::Win32::UI::WindowsAndMessaging::WindowFromPoint(center) };
        let root = unsafe { windows::Win32::UI::WindowsAndMessaging::GetAncestor(under, windows::Win32::UI::WindowsAndMessaging::GA_ROOT) };
        parts.push(format!("hit={}", if root == top { "ours" } else { "through" }));
        let shot = parts.join(" | ");
        say!("{label}: top={:#x} children=[{}] {shot}", get(top), ks.join(","));
    }
}

#[cfg(not(windows))]
mod imp {
    pub const EXCLUDE: u32 = 0x11;
    pub fn affinity(_window: &tao::window::Window) -> u32 {
        0
    }
    pub fn protect(window: &tao::window::Window, _children: bool) {
        window.set_content_protection(true);
    }
    pub fn opaque_layer(_window: &tao::window::Window) {}
    pub fn ex_transparent(_window: &tao::window::Window) {}
    pub fn color_key(_window: &tao::window::Window, _passthrough: bool) {}
    pub fn region(_window: &tao::window::Window) {}
    pub fn report(label: &str, _window: &tao::window::Window) {
        say!("{label}: not windows");
    }
}
