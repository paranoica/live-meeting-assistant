use tao::{
    event::{Event, WindowEvent},
    event_loop::{ControlFlow, EventLoopBuilder},
    window::WindowBuilder,
};
use wry::{WebViewBuilder, http::Request};

const HTML: &str = r#"<!doctype html><html><head><meta charset="utf-8"><style>
html,body{margin:0;height:100%;background:transparent;overflow:hidden}
.panel{position:fixed;left:30px;bottom:30px;width:300px;height:76px;background:rgba(18,22,30,.95);
  border:1px solid #39414d;border-radius:14px;color:#dfe5ee;font:15px sans-serif;
  display:flex;align-items:center;justify-content:center}
</style></head><body>
<div class="panel">CT TEST PANEL</div>
<script>
addEventListener('pointerdown',function(e){
  var where=e.target.closest('.panel')?'PANEL':'TRANSPARENT';
  if(window.ipc)window.ipc.postMessage('ptr '+Math.round(e.clientX)+' '+Math.round(e.clientY)+' '+where);
},true);
if(window.ipc)window.ipc.postMessage('ready');
</script></body></html>"#;

#[cfg(target_os = "linux")]
fn set_window_rect<W: gtk::prelude::IsA<gtk::Widget>>(
    w: &W,
    x: i32,
    y: i32,
    width: i32,
    height: i32,
) {
    use gtk::prelude::WidgetExt;
    let region =
        gtk::cairo::Region::create_rectangle(&gtk::cairo::RectangleInt::new(x, y, width, height));
    w.input_shape_combine_region(Some(&region));
    w.queue_draw();
}

fn main() -> anyhow::Result<()> {
    #[cfg(target_os = "linux")]
    unsafe {
        std::env::set_var("GDK_BACKEND", "wayland");
        std::env::set_var("__NV_DISABLE_EXPLICIT_SYNC", "1");
    }

    let app_id = "io.github.paranoica.cttest";
    #[cfg(target_os = "linux")]
    unsafe {
        unsafe extern "C" {
            fn g_set_prgname(p: *const std::os::raw::c_char);
        }
        let n = std::ffi::CString::new(app_id).unwrap();
        g_set_prgname(n.as_ptr());
    }

    #[cfg(target_os = "linux")]
    let event_loop = {
        use tao::platform::unix::EventLoopBuilderExtUnix;
        let mut b = EventLoopBuilder::<()>::with_user_event();
        b.with_app_id(app_id);
        b.build()
    };
    #[cfg(not(target_os = "linux"))]
    let event_loop = EventLoopBuilder::<()>::with_user_event().build();

    let window = WindowBuilder::new()
        .with_title("CT")
        .with_decorations(false)
        .with_transparent(true)
        .with_always_on_top(true)
        .with_maximized(true)
        .build(&event_loop)
        .unwrap();

    #[cfg(target_os = "linux")]
    if std::env::var("NOFOCUS").is_ok() {
        use gtk::prelude::GtkWindowExt;
        use tao::platform::unix::WindowExtUnix;
        window.gtk_window().set_accept_focus(false);
        eprintln!("accept_focus=false");
    }

    let ipc = move |req: Request<String>| eprintln!("IPC {}", req.body().as_str());

    #[cfg(target_os = "linux")]
    let _webview = {
        use tao::platform::unix::WindowExtUnix;
        use wry::WebViewBuilderExtUnix;
        let vbox = window.default_vbox().unwrap();
        WebViewBuilder::new()
            .with_transparent(true)
            .with_ipc_handler(ipc)
            .with_html(HTML)
            .build_gtk(vbox)?
    };
    #[cfg(not(target_os = "linux"))]
    let _webview = WebViewBuilder::new()
        .with_transparent(true)
        .with_ipc_handler(ipc)
        .with_html(HTML)
        .build(&window)?;

    const RX: i32 = 440;
    const RY: i32 = 250;
    const RW: i32 = 400;
    const RH: i32 = 300;
    #[cfg(target_os = "linux")]
    {
        use gtk::prelude::WidgetExt;
        use tao::platform::unix::WindowExtUnix;
        let gtk_win = window.gtk_window().clone();
        gtk_win.connect_map(move |w| set_window_rect(w, RX, RY, RW, RH));
        set_window_rect(&gtk_win, RX, RY, RW, RH);
    }

    eprintln!("CT-READY pid={} app_id={app_id} rect={RX},{RY},{RW}x{RH}", std::process::id());
    event_loop.run(move |event, _, cf| {
        *cf = ControlFlow::Wait;
        if let Event::WindowEvent { event: WindowEvent::CloseRequested, .. } = event {
            *cf = ControlFlow::Exit;
        }
    });
}
