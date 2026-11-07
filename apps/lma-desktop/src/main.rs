//! LMA desktop shell: a web UI (WebKitGTK via wry) over the Rust core. This first slice brings
//! up the overlay window — transparent, borderless, hidden from screen capture and kept above
//! other windows by the Mutter patch that matches our Wayland app_id — and renders the toolbar.
//!
//! Linux render needs native Wayland: WebKitGTK does not paint under XWayland on this NVIDIA
//! setup. We force the Wayland GDK backend and disable NVIDIA explicit sync before GTK starts.

use tao::{
    dpi::LogicalSize,
    event::{Event, WindowEvent},
    event_loop::{ControlFlow, EventLoopBuilder},
    window::WindowBuilder,
};
use wry::{WebViewBuilder, http::Request};

/// Reverse-DNS app id. The Mutter patch matches the "paranoica" substring in the Wayland app_id
/// to hide the window from screencast, keep it above, and drop it from the overview and alt-tab.
const APP_ID: &str = "io.github.paranoica.Lma";

const OVERLAY_HTML: &str = include_str!("../ui/overlay.html");

fn main() -> wry::Result<()> {
    // WebKitGTK renders on this NVIDIA GPU only under the native Wayland backend; XWayland fails
    // with GBM buffer errors. These must be set before GTK initialises (tao builds the loop below).
    #[cfg(target_os = "linux")]
    unsafe {
        std::env::set_var("GDK_BACKEND", "wayland");
        std::env::set_var("__NV_DISABLE_EXPLICIT_SYNC", "1");
    }

    // The Wayland xdg app_id comes from g_prgname, not from the GApplication id, so set it here.
    #[cfg(target_os = "linux")]
    unsafe {
        unsafe extern "C" {
            fn g_set_prgname(prgname: *const std::os::raw::c_char);
        }
        let name = std::ffi::CString::new(APP_ID).unwrap();
        g_set_prgname(name.as_ptr());
    }

    // Prove the core is linked and callable before any window exists.
    let preset = lma_core::presets::get(lma_core::presets::DEFAULT);
    eprintln!("[lma-desktop] core linked: default preset = {}", preset.ru);

    #[cfg(target_os = "linux")]
    let event_loop = {
        use tao::platform::unix::EventLoopBuilderExtUnix;
        let mut b = EventLoopBuilder::new();
        b.with_app_id(APP_ID);
        b.build()
    };
    #[cfg(not(target_os = "linux"))]
    let event_loop = EventLoopBuilder::new().build();

    let window = WindowBuilder::new()
        .with_title("LMA")
        .with_decorations(false)
        .with_transparent(true)
        .with_always_on_top(true)
        .with_inner_size(LogicalSize::new(640.0, 600.0))
        .build(&event_loop)
        .unwrap();

    let ipc = |req: Request<String>| {
        // JS -> Rust proof; real command routing lands in a later phase.
        eprintln!("[lma-desktop] ipc: {}", req.body());
    };

    #[cfg(target_os = "linux")]
    let webview = {
        use tao::platform::unix::WindowExtUnix;
        use wry::WebViewBuilderExtUnix;
        let vbox = window.default_vbox().unwrap();
        WebViewBuilder::new()
            .with_transparent(true)
            .with_ipc_handler(ipc)
            .with_html(OVERLAY_HTML)
            .build_gtk(vbox)?
    };
    #[cfg(not(target_os = "linux"))]
    let webview = WebViewBuilder::new()
        .with_transparent(true)
        .with_ipc_handler(ipc)
        .with_html(OVERLAY_HTML)
        .build(&window)?;

    // Rust -> JS proof: push the core-provided preset name to the page console.
    let _ = webview.evaluate_script(&format!("console.log('core says: {}')", preset.ru));

    event_loop.run(move |event, _, control_flow| {
        *control_flow = ControlFlow::Wait;
        if let Event::WindowEvent { event: WindowEvent::CloseRequested, .. } = event {
            *control_flow = ControlFlow::Exit;
        }
    });
}
