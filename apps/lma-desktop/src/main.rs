//! LMA desktop shell: a web UI (WebKitGTK via wry) over the Rust core in `lma-core`.
//!
//! The backend (`lma_core::app::core`) runs on a tokio runtime; the overlay is a wry webview.
//! Backend → UI: every `hub::Update` is serialised to JSON and applied by the page's renderer.
//! UI → backend: the page posts wire command strings that `control::Command::parse` turns into
//! commands. Toolkit-free window requests arrive as `ShellEvent`.
//!
//! Linux render needs native Wayland: WebKitGTK does not paint under XWayland on this NVIDIA
//! setup. We force the Wayland GDK backend and disable NVIDIA explicit sync before GTK starts.

use tao::{
    event::{Event, WindowEvent},
    event_loop::{ControlFlow, EventLoopBuilder},
    window::WindowBuilder,
};
use tokio::sync::{broadcast, mpsc};
use wry::{WebViewBuilder, http::Request};

use lma_core::app::{self, Options, ShellEvent};
use lma_core::config::Config;
use lma_core::control::Command;
use lma_core::hub::{Hub, Update};
use lma_core::settings::Settings;

mod settings_bridge;

/// Reverse-DNS app id. The Mutter patch matches the "paranoica" substring in the Wayland app_id
/// to hide the window from screencast, keep it above, and drop it from the overview and alt-tab.
const APP_ID: &str = "io.github.paranoica.Lma";

const OVERLAY_HTML: &str = include_str!("../ui/overlay.html");
const SETTINGS_HTML: &str = include_str!("../ui/settings.html");

/// What the backend threads hand to the UI thread (the one that owns the webview).
enum UserEvent {
    /// The page's renderer is loaded and ready for updates.
    Ready,
    /// A `hub::Update` serialised to JSON, to apply in the page.
    Backend(String),
    /// A toolkit-free window request from the backend.
    Shell(ShellEvent),
    /// The settings page is loaded and wants its current values.
    SettingsReady,
    /// The settings page sends changed values as JSON.
    SettingsSave(String),
}

fn to_json(u: &Update) -> String {
    let json =
        serde_json::to_string(u).unwrap_or_else(|_| String::from("{\"type\":\"status\",\"text\":\"\"}"));
    // U+2028/U+2029 are legal in JSON but are line terminators in JS source; escape them so the
    // embedded `apply({json})` parses on any engine, not just ES2019+ ones.
    if json.contains('\u{2028}') || json.contains('\u{2029}') {
        json.replace('\u{2028}', "\\u2028").replace('\u{2029}', "\\u2029")
    } else {
        json
    }
}

/// A separate, ordinary window for the settings page. Opened on demand from the overlay.
fn open_settings(
    target: &tao::event_loop::EventLoopWindowTarget<UserEvent>,
    proxy: tao::event_loop::EventLoopProxy<UserEvent>,
) -> anyhow::Result<(tao::window::Window, wry::WebView)> {
    use tao::dpi::LogicalSize;
    let window = WindowBuilder::new()
        .with_title("Настройки LMA")
        .with_inner_size(LogicalSize::new(920.0, 680.0))
        .with_min_inner_size(LogicalSize::new(720.0, 520.0))
        .build(target)?;
    // The page posts "ready" once, then "settings {json}" on every change.
    let ipc = move |req: Request<String>| {
        let body = req.body().as_str();
        if body == "ready" {
            let _ = proxy.send_event(UserEvent::SettingsReady);
        } else if let Some(json) = body.strip_prefix("settings ") {
            let _ = proxy.send_event(UserEvent::SettingsSave(json.to_owned()));
        }
    };
    #[cfg(target_os = "linux")]
    let webview = {
        use tao::platform::unix::WindowExtUnix;
        use wry::WebViewBuilderExtUnix;
        let vbox = window.default_vbox().ok_or_else(|| anyhow::anyhow!("no gtk vbox"))?;
        WebViewBuilder::new().with_ipc_handler(ipc).with_html(SETTINGS_HTML).build_gtk(vbox)?
    };
    #[cfg(not(target_os = "linux"))]
    let webview =
        WebViewBuilder::new().with_ipc_handler(ipc).with_html(SETTINGS_HTML).build(&window)?;
    Ok((window, webview))
}

fn main() -> anyhow::Result<()> {
    let filter = tracing_subscriber::EnvFilter::try_from_default_env()
        .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("lma=info,lma_core=info"));
    tracing_subscriber::fmt().with_env_filter(filter).with_writer(std::io::stderr).init();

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

    // Config: the file with the settings window's changes laid over it, as the egui app loads it.
    // A missing file is fine — the core falls back to defaults (placeholder speech recognition).
    let args: Vec<String> = std::env::args().skip(1).collect();
    let config_path = args
        .iter()
        .position(|a| a == "--config")
        .and_then(|i| args.get(i + 1))
        .map(std::path::PathBuf::from)
        .unwrap_or_else(Config::default_path);
    let base = Config::load(&config_path)?;
    let settings_path = Settings::path(&config_path);
    let config = match Settings::load(&settings_path).merged(&base) {
        Ok(c) => c,
        Err(e) => {
            eprintln!("lma-desktop: {} ignored: {e:#}", settings_path.display());
            base.clone()
        }
    };

    let rt = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(3)
        .enable_all()
        .thread_name("lma-rt")
        .build()?;
    let hub = Hub::new(config.overlay.subtitle_lines.max(8));
    let (cmd_tx, cmd_rx) = mpsc::channel::<Command>(16);
    let (settings_tx, settings_rx) = mpsc::channel::<Settings>(4);

    #[cfg(target_os = "linux")]
    let event_loop = {
        use tao::platform::unix::EventLoopBuilderExtUnix;
        let mut b = EventLoopBuilder::<UserEvent>::with_user_event();
        b.with_app_id(APP_ID);
        b.build()
    };
    #[cfg(not(target_os = "linux"))]
    let event_loop = EventLoopBuilder::<UserEvent>::with_user_event().build();
    let proxy = event_loop.create_proxy();

    // Backend → UI: the current snapshot, then every update. A lagged receiver re-snapshots.
    let (state, mut rx) = hub.subscribe();
    {
        let proxy = proxy.clone();
        let hub = hub.clone();
        rt.spawn(async move {
            let _ = proxy.send_event(UserEvent::Backend(to_json(&Update::Snapshot {
                state: Box::new(state),
            })));
            loop {
                match rx.recv().await {
                    Ok(u) => {
                        let _ = proxy.send_event(UserEvent::Backend(to_json(&u)));
                    }
                    Err(broadcast::error::RecvError::Lagged(_)) => {
                        let _ = proxy.send_event(UserEvent::Backend(to_json(&Update::Snapshot {
                            state: Box::new(hub.snapshot()),
                        })));
                    }
                    Err(broadcast::error::RecvError::Closed) => break,
                }
            }
        });
    }

    // Window requests from the backend.
    let (shell_tx, mut shell_rx) = mpsc::unbounded_channel::<ShellEvent>();
    {
        let proxy = proxy.clone();
        rt.spawn(async move {
            while let Some(e) = shell_rx.recv().await {
                let _ = proxy.send_event(UserEvent::Shell(e));
            }
        });
    }

    // The backend itself.
    let ipc_cmd = cmd_tx.clone();
    // The settings window reads effective values from the config with settings laid over, and
    // writes changes back; it needs the base config and where settings.toml lives.
    let base_ui = base.clone();
    {
        let hub = hub.clone();
        let opts = Options { config, base, config_path, overlay: true, web: false };
        rt.spawn(async move {
            if let Err(e) = app::core(opts, hub, Some(shell_tx), (cmd_tx, cmd_rx), settings_rx).await
            {
                eprintln!("lma-desktop: backend stopped: {e:#}");
            }
        });
    }

    // Maximised and transparent: the panel sits in a corner of the work area (placed by CSS),
    // the rest is see-through. Wayland clients cannot position themselves, so a full-area window
    // is how we control where the overlay lands.
    let window = WindowBuilder::new()
        .with_title("LMA")
        .with_decorations(false)
        .with_transparent(true)
        .with_always_on_top(true)
        .with_maximized(true)
        .build(&event_loop)
        .unwrap();
    // Click-through by default: clicks pass to whatever is underneath. Focus makes it clickable.
    let _ = window.set_ignore_cursor_events(true);

    // UI → backend: the page posts "ready" once, then wire command strings.
    let ready_proxy = proxy.clone();
    let ipc = move |req: Request<String>| {
        let body = req.body().as_str();
        if body == "ready" {
            let _ = ready_proxy.send_event(UserEvent::Ready);
        } else if let Some(cmd) = Command::parse(body) {
            let _ = ipc_cmd.try_send(cmd);
        } else {
            eprintln!("lma-desktop: unknown ipc message: {body}");
        }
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

    // Updates that arrive before the page says "ready" wait here, then flush in order.
    let mut ready = false;
    let mut pending: Vec<String> = Vec::new();
    let mut visible = true;
    let mut clickable = false;
    let apply = |wv: &wry::WebView, json: &str| {
        let _ = wv.evaluate_script(&format!("window.__lma.apply({json})"));
    };

    // The settings window and its webview, kept alive while open; None when closed.
    let mut settings: Option<(tao::window::Window, wry::WebView)> = None;
    let main_id = window.id();

    event_loop.run(move |event, target, control_flow| {
        *control_flow = ControlFlow::Wait;
        match event {
            Event::UserEvent(UserEvent::Ready) => {
                ready = true;
                for json in pending.drain(..) {
                    apply(&webview, &json);
                }
            }
            Event::UserEvent(UserEvent::Backend(json)) => {
                if ready {
                    apply(&webview, &json);
                } else {
                    pending.push(json);
                }
            }
            Event::UserEvent(UserEvent::SettingsReady) => {
                if let Some((_, wv)) = &settings {
                    let json = settings_bridge::current_general_json(&base_ui, &settings_path);
                    let _ = wv.evaluate_script(&format!("window.__lmaSettings.load({json})"));
                }
            }
            Event::UserEvent(UserEvent::SettingsSave(json)) => {
                match settings_bridge::save_general(&base_ui, &settings_path, &json) {
                    Ok(s) => {
                        let _ = settings_tx.try_send(s);
                    }
                    Err(e) => eprintln!("lma-desktop: save settings: {e:#}"),
                }
            }
            Event::UserEvent(UserEvent::Shell(e)) => match e {
                ShellEvent::Quit => *control_flow = ControlFlow::Exit,
                ShellEvent::OpenQuestion => {
                    let _ = webview.evaluate_script(
                        "document.getElementById('qpill').classList.add('show');\
                         document.getElementById('qinput').focus();",
                    );
                }
                ShellEvent::ShotHide => {
                    visible = false;
                    window.set_visible(false);
                }
                ShellEvent::ShotShow => {
                    visible = true;
                    window.set_visible(true);
                }
                ShellEvent::Toggle => {
                    visible = !visible;
                    window.set_visible(visible);
                }
                ShellEvent::Focus => {
                    clickable = !clickable;
                    let _ = window.set_ignore_cursor_events(!clickable);
                    let _ = webview.evaluate_script(if clickable {
                        "document.querySelector('.toolbar').classList.add('focus')"
                    } else {
                        "document.querySelector('.toolbar').classList.remove('focus')"
                    });
                }
                ShellEvent::OpenSettings => match &settings {
                    Some((w, _)) => {
                        w.set_visible(true);
                        w.set_focus();
                    }
                    None => match open_settings(target, proxy.clone()) {
                        Ok(pair) => settings = Some(pair),
                        Err(e) => eprintln!("lma-desktop: settings window: {e:#}"),
                    },
                },
                // Zoom, opacity and setup land with the overlay-model work; the backend
                // tolerates a shell that ignores them.
                other => eprintln!("lma-desktop: shell event not handled yet: {other:?}"),
            },
            Event::WindowEvent { event: WindowEvent::CloseRequested, window_id, .. } => {
                if window_id == main_id {
                    *control_flow = ControlFlow::Exit;
                } else if settings.as_ref().is_some_and(|(w, _)| w.id() == window_id) {
                    settings = None;
                }
            }
            _ => {}
        }
    });
}
