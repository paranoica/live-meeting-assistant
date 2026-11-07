// Spike v2: diagnose WebKitGTK render on NVIDIA. Distinctive layers to see what paints.
// Run: GDK_BACKEND=x11 [WEBKIT_*] ./target/debug/tauri-stealth-spike

use tao::{
    dpi::LogicalSize,
    event::{Event, StartCause, WindowEvent},
    event_loop::{ControlFlow, EventLoopBuilder},
    window::WindowBuilder,
};
use wry::WebViewBuilder;

const HTML: &str = r#"<!doctype html><html><head><meta charset="utf-8"></head>
<body style="margin:0;background:#ff00ff;font-family:sans-serif">
  <div style="width:260px;height:60px;background:#00e000;margin:18px"></div>
  <div style="font-weight:bold;font-size:30px;color:#ffffff;margin:0 18px">RENDER OK 123</div>
  <div style="font-size:16px;color:#00172b;margin:10px 18px;background:#ffd000;display:inline-block;padding:6px 12px">yellow chip</div>
</body></html>"#;

fn main() -> wry::Result<()> {
    // The Wayland xdg app_id comes from g_prgname (the program name), not from
    // the GApplication id. Set it so our Mutter patch (matches "paranoica") hides us.
    unsafe {
        extern "C" {
            fn g_set_prgname(prgname: *const std::os::raw::c_char);
        }
        let name = std::ffi::CString::new("io.github.paranoica.Lma").unwrap();
        g_set_prgname(name.as_ptr());
    }
    #[cfg(target_os = "linux")]
    let event_loop = {
        use tao::platform::unix::EventLoopBuilderExtUnix;
        let mut b = EventLoopBuilder::new();
        b.with_app_id("io.github.paranoica.Lma");
        b.build()
    };
    #[cfg(not(target_os = "linux"))]
    let event_loop = EventLoopBuilder::new().build();
    let window = WindowBuilder::new()
        .with_title("LMA render diag")
        .with_decorations(false)
        .with_always_on_top(true)
        .with_inner_size(LogicalSize::new(360.0, 180.0))
        .build(&event_loop)
        .unwrap();

    #[cfg(target_os = "linux")]
    let _webview = {
        use tao::platform::unix::WindowExtUnix;
        use wry::WebViewBuilderExtUnix;
        let vbox = window.default_vbox().unwrap();
        WebViewBuilder::new().with_html(HTML).build_gtk(vbox)?
    };
    #[cfg(not(target_os = "linux"))]
    let _webview = WebViewBuilder::new().with_html(HTML).build(&window)?;

    let mut tagged = false;
    event_loop.run(move |event, _, control_flow| {
        *control_flow = ControlFlow::Wait;
        match event {
            Event::NewEvents(StartCause::Init) => {}
            Event::MainEventsCleared if !tagged => {
                tagged = true;
                if let Some(xid) = x11_id(&window) {
                    let _ = tag_hidden(xid);
                    println!("window x11 id {xid:#x}");
                }
            }
            Event::WindowEvent { event: WindowEvent::CloseRequested, .. } => {
                *control_flow = ControlFlow::Exit
            }
            _ => {}
        }
    });
}

fn x11_id(window: &tao::window::Window) -> Option<u64> {
    use raw_window_handle::{HasWindowHandle, RawWindowHandle};
    match window.window_handle().ok()?.as_raw() {
        RawWindowHandle::Xlib(x) => Some(x.window),
        RawWindowHandle::Xcb(x) => Some(u64::from(x.window.get())),
        _ => None,
    }
}

fn tag_hidden(xid: u64) -> Result<(), Box<dyn std::error::Error>> {
    use x11rb::connection::Connection;
    use x11rb::protocol::xproto::{AtomEnum, ConnectionExt, PropMode};
    use x11rb::wrapper::ConnectionExt as _;
    let (conn, _s) = x11rb::connect(None)?;
    let atom = conn.intern_atom(false, b"_LMA_HIDE_FROM_SCREENCAST")?.reply()?.atom;
    conn.change_property32(PropMode::REPLACE, xid as u32, atom, AtomEnum::CARDINAL, &[1u32])?;
    conn.flush()?;
    Ok(())
}
