#![recursion_limit = "256"]
#![cfg_attr(windows, windows_subsystem = "windows")]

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
use lma_core::hub::{Hub, Subtitle, Update};
use lma_core::page::Page;
use lma_core::settings::Settings;

mod ipc;
mod settings_bridge;

use ipc::{NewProvider, OverlayMsg, ProfileAction, SettingsMsg};

#[cfg(any(target_os = "linux", test))]
const APP_ID: &str = "io.github.sidepanel.App";
#[cfg(any(target_os = "linux", test))]
const APP_ID_DEV: &str = "io.github.dev.PanelDev";

#[cfg(target_os = "linux")]
type Rect = (i32, i32, i32, i32);
#[cfg(target_os = "linux")]
type RectList = std::rc::Rc<std::cell::RefCell<Vec<Rect>>>;

const OVERLAY_HTML: &str = include_str!(concat!(env!("OUT_DIR"), "/overlay.html"));
const UI_BENCH: &str = include_str!("../ui/bench.js");
const SETTINGS_HTML: &str = include_str!(concat!(env!("OUT_DIR"), "/settings.html"));
const I18N_RU: &str = include_str!("../ui/i18n/ru.json");
const I18N_EN: &str = include_str!("../ui/i18n/en.json");

struct BenchGuard {
    set: std::sync::Arc<std::sync::Mutex<std::collections::HashSet<String>>>,
    name: String,
    proxy: tao::event_loop::EventLoopProxy<UserEvent>,
    done: bool,
}

impl Drop for BenchGuard {
    fn drop(&mut self) {
        if let Ok(mut set) = self.set.lock() {
            set.remove(&self.name);
        }
        if !self.done {
            let err = Err(anyhow::anyhow!("the benchmark stopped unexpectedly"));
            let json = settings_bridge::bench_result_json(&self.name, &err);
            let _ = self.proxy.send_event(UserEvent::SettingsBenchResult(json));
        }
    }
}

enum UserEvent {
    Ready,
    QuitRequested,
    Backend(String),
    Shell(ShellEvent),
    OverlayRects(Vec<[i32; 4]>),
    OverlayShape(Vec<[i32; 4]>, Vec<[i32; 4]>),
    OverlayGeom(i32, i32, u32),
    SettingsReady,
    SettingsSave(String),
    SettingsClose,
    SettingsDrag,
    SettingsResetView,
    SettingsResetAll,
    SettingsTest(String),
    SettingsTestResult(String),
    SettingsBench(String),
    SettingsBenchResult(String),
    SettingsProfile(ProfileAction, String),
    SettingsPickDoc(String),
    SettingsDocImported(String, String, Imported),
    SettingsPicked,
    SettingsConfigureKeys,
    SettingsSetupRefresh,
    SettingsSetupStatus(String),
    SettingsSetupDownload,
    SettingsSetupProgress,
    SettingsGrant,
    SettingsGrantResult(bool),
    SettingsLocalRefresh,
    SettingsLocalPush,
    SettingsLocalStatus(String),
    SettingsLocalPull(String),
    SettingsLocalUse(String),
    SettingsRebind(String, String),
    SettingsSuppress(bool),
    SettingsHistRefresh,
    SettingsPage,
    SettingsAddProvider(NewProvider),
    SettingsRemoveProvider(String),
}

fn page_script(page: &Page) -> String {
    format!("window.__lmaSettings.page({})", settings_bridge::page_json(page))
}

fn to_json(u: &Update) -> String {
    let json = serde_json::to_string(u)
        .unwrap_or_else(|_| String::from("{\"type\":\"status\",\"text\":\"\"}"));

    if json.contains('\u{2028}') || json.contains('\u{2029}') {
        json.replace('\u{2028}', "\\u2028").replace('\u{2029}', "\\u2029")
    } else {
        json
    }
}

const REPO_URL: &str = "https://github.com/paranoica/live-meeting-assistant";

fn opener() -> std::io::Result<std::process::Command> {
    #[cfg(windows)]
    {
        let root = lma_platform::paths::windows_dir()
            .ok_or_else(|| std::io::Error::other("no Windows folder"))?;
        Ok(std::process::Command::new(root.join("explorer.exe")))
    }
    #[cfg(not(windows))]
    Ok(std::process::Command::new(if cfg!(target_os = "macos") { "open" } else { "xdg-open" }))
}

fn open_path(p: &std::path::Path) -> std::io::Result<()> {
    opener()?.arg(p).spawn().map(|_| ())
}

fn open_url(url: &str) -> std::io::Result<()> {
    opener()?.arg(url).spawn().map(|_| ())
}

fn ensure_ollama(
    cell: &mut Option<lma_core::local::Ollama>,
    cfg: &Config,
    proxy: &tao::event_loop::EventLoopProxy<UserEvent>,
) {
    if cell.is_some() {
        return;
    }
    if let Some(p) = cfg.llm.providers.iter().find(|p| lma_core::local::is_ollama(p))
        && let Some(root) = lma_core::local::api_root(p)
    {
        let o = lma_core::local::Ollama::shared(&root);
        let proxy = proxy.clone();
        o.on_change(move || {
            let _ = proxy.send_event(UserEvent::SettingsLocalPush);
        });
        *cell = Some(o);
    }
}

fn synth_env(name: &str) -> String {
    use std::hash::{Hash, Hasher};
    let tail: String = name
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() { c.to_ascii_uppercase() } else { '_' })
        .collect();
    let mut h = std::collections::hash_map::DefaultHasher::new();
    name.hash(&mut h);
    format!("LMA_CUSTOM_{tail}_{:016X}", h.finish())
}

fn plain_name(name: &str) -> bool {
    let mut parts = std::path::Path::new(name).components();
    !name.contains(['/', '\\', ':'])
        && !name.ends_with(['.', ' '])
        && matches!(parts.next(), Some(std::path::Component::Normal(_)))
        && parts.next().is_none()
}

type Imported = Option<(String, Result<usize, String>)>;

struct Report<F: FnOnce(Imported)>(Option<F>);

impl<F: FnOnce(Imported)> Report<F> {
    fn send(mut self, r: Imported) {
        if let Some(f) = self.0.take() {
            f(r);
        }
    }
}

impl<F: FnOnce(Imported)> Drop for Report<F> {
    fn drop(&mut self) {
        if let Some(f) = self.0.take() {
            f(None);
        }
    }
}

fn import_in_background<F: FnOnce(Imported) + Send + 'static>(
    dir: std::path::PathBuf,
    doc: lma_core::context::Doc,
    path: std::path::PathBuf,
    report: Report<F>,
) {
    let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    let spawned = std::thread::Builder::new().name("lma-docs".into()).spawn(move || {
        let res = lma_core::context::import(&dir, doc, &path).map_err(|e| format!("{e:#}"));
        report.send(Some((name, res)));
    });
    if let Err(e) = spawned {
        eprintln!("lma-desktop: document import thread: {e}");
    }
}

fn session_in(root: &std::path::Path, name: &str) -> Option<std::path::PathBuf> {
    let name = name.trim();
    if !plain_name(name) {
        return None;
    }
    let dir = root.join(name);
    let real = dir.canonicalize().ok()?;
    (real.is_dir() && real.parent() == Some(root.canonicalize().ok()?.as_path())).then_some(dir)
}

fn session_dir(name: &str) -> Option<std::path::PathBuf> {
    session_in(&settings_bridge::sessions_root(), name)
}

fn open_settings(
    target: &tao::event_loop::EventLoopWindowTarget<UserEvent>,
    proxy: tao::event_loop::EventLoopProxy<UserEvent>,
    anchor: &tao::window::Window,
    cmd: mpsc::Sender<Command>,
    pane: Option<&str>,
) -> anyhow::Result<(tao::window::Window, wry::WebView)> {
    use tao::dpi::LogicalSize;
    let builder = WindowBuilder::new()
        .with_title("Настройки")
        .with_inner_size(LogicalSize::new(920.0, 680.0))
        .with_min_inner_size(LogicalSize::new(720.0, 520.0))
        .with_visible(false)
        .with_focused(true)
        .with_decorations(false);
    #[cfg(windows)]
    let builder = builder.with_window_icon(app_icon()).with_always_on_top(true);
    let window = builder.build(target)?;
    #[cfg(target_os = "macos")]
    if let Err(e) = lma_platform::capture::float_over_overlay(window_handle(&window)) {
        eprintln!("lma-desktop: the overlay may cover the settings: {e}");
    }

    if let Some(mon) = anchor.current_monitor().or_else(|| window.primary_monitor()) {
        let scale = mon.scale_factor();
        let (mp, ms) = (mon.position(), mon.size());
        let (ww, wh) = ((920.0 * scale) as i32, (680.0 * scale) as i32);
        let x = mp.x + ((ms.width as i32 - ww) / 2).max(0);
        let y = mp.y + ((ms.height as i32 - wh) / 3).max(0);
        window.set_outer_position(tao::dpi::PhysicalPosition::new(x, y));
    }

    #[cfg(target_os = "linux")]
    {
        use gtk::prelude::{CssProviderExt, GtkWindowExt, StyleContextExt, WidgetExt};
        use tao::platform::unix::WindowExtUnix;
        let provider = gtk::CssProvider::new();
        if provider.load_from_data(b"window { background-color: #161718; }").is_ok() {
            window
                .gtk_window()
                .style_context()
                .add_provider(&provider, gtk::STYLE_PROVIDER_PRIORITY_APPLICATION);
        }
        window.gtk_window().set_transient_for(Some(anchor.gtk_window()));
        window.gtk_window().set_position(gtk::WindowPosition::CenterOnParent);
    }

    let ipc = move |req: Request<String>| {
        let msg = match ipc::settings(req.body()) {
            Ok(m) => m,
            Err(e) => {
                eprintln!("lma-desktop: settings {e}");
                return;
            }
        };
        let event = match msg {
            SettingsMsg::Ready => UserEvent::SettingsReady,
            SettingsMsg::Close => UserEvent::SettingsClose,
            SettingsMsg::Drag => UserEvent::SettingsDrag,
            SettingsMsg::ResetView => UserEvent::SettingsResetView,
            SettingsMsg::ResetAll => UserEvent::SettingsResetAll,
            SettingsMsg::Save { settings } => UserEvent::SettingsSave(settings.to_string()),
            SettingsMsg::SaveKey { var, key } => {
                lma_core::save_key(var, ipc::non_empty(&key));
                return;
            }
            SettingsMsg::TestProvider { name } => UserEvent::SettingsTest(name.trim().to_owned()),
            SettingsMsg::BenchProvider { name } => UserEvent::SettingsBench(name.trim().to_owned()),
            SettingsMsg::OpenSessions => {
                let root = settings_bridge::sessions_root();
                let _ = std::fs::create_dir_all(&root);
                let _ = open_path(&root);
                return;
            }
            SettingsMsg::OpenSession { name } => {
                if let Some(dir) = session_dir(&name) {
                    let _ = open_path(&dir);
                }
                return;
            }
            SettingsMsg::DeleteSession { name } => {
                match session_dir(&name) {
                    Some(dir) => match std::fs::remove_dir_all(&dir) {
                        Ok(()) => eprintln!("lma-desktop: deleted session {}", dir.display()),
                        Err(e) => eprintln!("lma-desktop: delete session {}: {e}", dir.display()),
                    },
                    None => eprintln!(
                        "lma-desktop: delete session {:?}: not under {}",
                        name.trim(),
                        settings_bridge::sessions_root().display()
                    ),
                }
                return;
            }
            SettingsMsg::HistRefresh => UserEvent::SettingsHistRefresh,
            SettingsMsg::AddProvider { provider } => UserEvent::SettingsAddProvider(provider),
            SettingsMsg::RemoveProvider { name } => {
                UserEvent::SettingsRemoveProvider(name.trim().to_owned())
            }
            SettingsMsg::Profile { action, name } => {
                UserEvent::SettingsProfile(action, name.trim().to_owned())
            }
            SettingsMsg::PickDoc { doc } => UserEvent::SettingsPickDoc(doc.trim().to_owned()),
            SettingsMsg::OpenRepo => {
                let _ = open_url(REPO_URL);
                return;
            }
            SettingsMsg::ConfigureKeys => UserEvent::SettingsConfigureKeys,
            SettingsMsg::SetupStatus => UserEvent::SettingsSetupRefresh,
            SettingsMsg::SetupDownload => UserEvent::SettingsSetupDownload,
            SettingsMsg::GrantScreenshot => UserEvent::SettingsGrant,
            SettingsMsg::LocalStatus => UserEvent::SettingsLocalRefresh,
            SettingsMsg::LocalPull { tag } => UserEvent::SettingsLocalPull(tag.trim().to_owned()),
            SettingsMsg::LocalUse { name } => UserEvent::SettingsLocalUse(name.trim().to_owned()),
            SettingsMsg::Rebind { id, accel } => {
                UserEvent::SettingsRebind(id, accel.trim().to_owned())
            }
            SettingsMsg::KeysCapture { on } => UserEvent::SettingsSuppress(on),
            SettingsMsg::StealthTest => {
                let _ = cmd.try_send(Command::StealthTest);
                return;
            }
        };
        let _ = proxy.send_event(event);
    };
    let open_pane = match pane {
        Some(p) => format!("window.__lmaOpenPane={};", serde_json::to_string(p)?),
        None => String::new(),
    };
    #[cfg(target_os = "linux")]
    let webview = {
        use tao::platform::unix::WindowExtUnix;
        use wry::WebViewBuilderExtUnix;
        let vbox = window.default_vbox().ok_or_else(|| anyhow::anyhow!("no gtk vbox"))?;
        WebViewBuilder::new()
            .with_background_color((22, 23, 24, 255))
            .with_ipc_handler(ipc)
            .with_initialization_script(&open_pane)
            .with_html(SETTINGS_HTML)
            .build_gtk(vbox)?
    };
    #[cfg(not(target_os = "linux"))]
    let webview = WebViewBuilder::new_with_web_context(&mut wry::WebContext::new(webview_data()))
        .with_background_color((22, 23, 24, 255))
        .with_ipc_handler(ipc)
        .with_initialization_script(&open_pane)
        .with_html(SETTINGS_HTML)
        .build(&window)?;
    Ok((window, webview))
}

#[cfg(target_os = "linux")]
fn window_region(rects: &[(i32, i32, i32, i32)]) -> gtk::cairo::Region {
    let region = gtk::cairo::Region::create();
    for &(x, y, w, h) in rects {
        let _ = region.union_rectangle(&gtk::cairo::RectangleInt::new(x, y, w, h));
    }
    region
}

#[cfg(target_os = "linux")]
fn apply_window_region(window: &tao::window::Window, rects: &[(i32, i32, i32, i32)]) {
    use gtk::prelude::WidgetExt;
    use tao::platform::unix::WindowExtUnix;
    let gw = window.gtk_window();
    gw.input_shape_combine_region(Some(&window_region(rects)));
    gw.queue_draw();
}

fn raise(window: &tao::window::Window, stealth: bool) {
    keep_hidden(window, stealth, "overlay");
    window.set_visible(true);
    #[cfg(target_os = "linux")]
    {
        use gtk::prelude::GtkWindowExt;
        use tao::platform::unix::WindowExtUnix;
        if let Some(token) = lma_core::portal::take_activation_token() {
            window.gtk_window().set_startup_id(&token);
        }
        let t = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_millis() as u32)
            .unwrap_or(1)
            .max(1);
        window.gtk_window().present_with_time(t);
    }
    window.set_focus();
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Shown {
    user: bool,
    shot: bool,
    probe: bool,
}

impl Shown {
    const START: Shown = Shown { user: true, shot: false, probe: false };

    fn after(self, e: &ShellEvent) -> Shown {
        match *e {
            ShellEvent::ShotHide => Shown { shot: true, ..self },
            ShellEvent::ShotShow => Shown { shot: false, ..self },
            ShellEvent::StealthProbe(on) => Shown { probe: on, ..self },
            ShellEvent::Toggle => Shown { user: !self.user, ..self },
            ShellEvent::OpenQuestion => self.wanted(),
            _ => self,
        }
    }

    fn wanted(self) -> Shown {
        Shown { user: true, ..self }
    }

    fn visible(self) -> bool {
        self.probe || (self.user && !self.shot)
    }
}

#[cfg(target_os = "macos")]
fn window_handle(window: &tao::window::Window) -> isize {
    use tao::platform::macos::WindowExtMacOS;
    window.ns_window() as isize
}

#[cfg(windows)]
fn window_handle(window: &tao::window::Window) -> isize {
    use tao::platform::windows::WindowExtWindows;
    window.hwnd()
}

#[cfg(any(windows, test))]
fn window_rects(rects: &[[i32; 4]], client: (i32, i32)) -> Vec<[i32; 4]> {
    rects
        .iter()
        .map(|&[x, y, w, h]| [x.saturating_add(client.0), y.saturating_add(client.1), w, h])
        .collect()
}

fn geom_script(x: i32, y: i32, w: u32) -> String {
    format!("window.__lma.geom({{x:{x},y:{y},w:{w}}})")
}

fn keep_hidden(window: &tao::window::Window, stealth: bool, label: &str) {
    #[cfg(any(windows, target_os = "macos"))]
    {
        use lma_platform::capture::{hidden_from_capture, hide_from_capture};
        let hwnd = window_handle(window);
        if !stealth || hidden_from_capture(hwnd) {
            return;
        }
        if let Err(e) = hide_from_capture(hwnd) {
            eprintln!("lma-desktop: {label} stays visible to screen capture: {e}");
        }
    }
    #[cfg(target_os = "linux")]
    let _ = (window, stealth, label);
}

fn monitor_title(label: &str, monitor: u32) -> String {
    let label = label.trim();
    if label.is_empty() { format!("mon={monitor}") } else { format!("mon={monitor} {label}") }
}

fn next_monitor(cur: u32, count: u32) -> u32 {
    if count > 1 { (cur + 1) % count } else { cur }
}

fn clamp_monitor(idx: u32, count: u32) -> u32 {
    if idx < count { idx } else { 0 }
}

fn view_script(opacity: f64, zoom: f64) -> String {
    format!("window.__lma.view({opacity:.3},{zoom:.3})")
}

const QUIT_GRACE: std::time::Duration = std::time::Duration::from_secs(5);

fn exit_now() -> ! {
    lma_core::local::unload_all_blocking();
    #[cfg(target_os = "linux")]
    lma_core::kwin::unload_blocking();
    #[cfg(target_os = "linux")]
    lma_core::hypr::unload_blocking();
    #[cfg(target_os = "linux")]
    unsafe {
        libc::_exit(0)
    }
    #[cfg(not(target_os = "linux"))]
    std::process::exit(0)
}

fn forwarded(args: &[String]) -> Option<Command> {
    match args {
        [word] if !word.starts_with('-') => Command::parse(word),
        _ => None,
    }
}

#[cfg(not(target_os = "linux"))]
fn webview_data() -> Option<std::path::PathBuf> {
    cfg!(windows).then(|| Config::data_dir().join("webview"))
}

#[cfg(any(windows, test))]
fn app_icon() -> Option<tao::window::Icon> {
    let rgba = include_bytes!("../../../assets/brand/lma-icon-64.rgba").to_vec();
    tao::window::Icon::from_rgba(rgba, 64, 64).ok()
}

fn main() -> anyhow::Result<()> {
    #[cfg(windows)]
    let console = lma_platform::process::borrow_parent_console();
    if let Some(code) = lma_core::context::pdf_text_cli() {
        std::process::exit(if code == std::process::ExitCode::SUCCESS { 0 } else { 1 });
    }
    if std::env::args().nth(1).as_deref() == Some("gpus") {
        println!("{}", lma_core::stt::gpu_count());
        return Ok(());
    }
    let filter = tracing_subscriber::EnvFilter::try_from_default_env()
        .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("lma=info,lma_core=info"));
    tracing_subscriber::fmt().with_env_filter(filter).with_writer(std::io::stderr).init();

    #[cfg(feature = "whisper")]
    {
        lma_core::stt::worker::remember_exe();
        if std::env::args().nth(1).as_deref() == Some("stt-worker") {
            return lma_core::stt::worker::serve();
        }
    }

    if std::env::args().nth(1).as_deref() == Some("cleanup") {
        let rt = tokio::runtime::Builder::new_current_thread().enable_all().build()?;
        rt.block_on(lma_core::portal::cleanup());
        return Ok(());
    }

    #[cfg(target_os = "linux")]
    unsafe {
        std::env::set_var("GDK_BACKEND", "wayland");
        std::env::set_var("__NV_DISABLE_EXPLICIT_SYNC", "1");
    }

    lma_core::config::migrate_brand_dirs();
    lma_core::portal::remove_legacy_desktop();

    let args: Vec<String> = std::env::args().skip(1).collect();
    if let Some(command) = forwarded(&args) {
        let rt = tokio::runtime::Builder::new_current_thread().enable_all().build()?;
        let reply =
            rt.block_on(lma_core::control::send(&lma_core::control::socket_path()?, command))?;
        println!("{reply}");
        anyhow::ensure!(!reply.starts_with("err"), "the running instance refused");
        return Ok(());
    }
    let config_path = args
        .iter()
        .position(|a| a == "--config")
        .and_then(|i| args.get(i + 1))
        .map(std::path::PathBuf::from)
        .unwrap_or_else(Config::default_path);
    let mut base = Config::load(&config_path)?;
    base.web.enabled = false;
    let settings_path = Settings::path(&config_path);
    let saved = Settings::load(&settings_path);
    let config = match saved.merged(&base) {
        Ok(c) => c,
        Err(e) => {
            eprintln!("lma-desktop: {} ignored: {e:#}", settings_path.display());
            Config { web: saved.web(&base), ..base.clone() }
        }
    };

    let rt = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(3)
        .enable_all()
        .thread_name("lma-rt")
        .build()?;
    if let Ok(sock) = lma_core::control::socket_path()
        && rt.block_on(lma_core::control::running(&sock))
    {
        eprintln!("lma-desktop: LMA is already running");
        return Ok(());
    }
    let init_opacity = config.overlay.opacity as f64;
    let init_subs = config.overlay.subtitle_lines;
    let init_geom = (config.overlay.pos_x, config.overlay.pos_y, config.overlay.width);
    let init_monitor = config.overlay.monitor;
    let win_label = config.overlay.window_label.clone();
    let ui_lang = if config.overlay.language == "ru" { "ru" } else { "en" };
    let stream_fast = config.overlay.stream_fast;
    let fewer_effects = config.overlay.fewer_effects;
    let stealth = config.overlay.stealth;
    let hub = Hub::new(config.overlay.subtitle_lines.max(8));
    if let Ok(v) = std::env::var("LMA_DEMO_SUBS") {
        let n: u64 = v.parse().unwrap_or(4);
        for i in 1..=n {
            let text = match i % 4 {
                1 => "Привет, это демо-строка для проверки анимаций".to_string(),
                2 => "Вторая реплика, покороче".to_string(),
                3 => "Третья строка — длиннее, чтобы проверить перенос и высоту баббла в панели"
                    .to_string(),
                _ => format!("Реплика номер {i}"),
            };
            hub.subtitle(Subtitle { id: i, who: None, text, draft: false, voice: None });
        }
    }
    let (cmd_tx, cmd_rx) = mpsc::channel::<Command>(16);
    let (settings_tx, settings_rx) = mpsc::channel::<Settings>(4);
    let downloader = lma_core::setup::Downloader::default();

    #[cfg(target_os = "linux")]
    let event_loop = {
        use tao::platform::unix::EventLoopBuilderExtUnix;
        let app_id = if config.overlay.stealth { APP_ID } else { APP_ID_DEV };
        if !config.overlay.stealth {
            eprintln!("lma-desktop: overlay stealth OFF, visible to screen capture (dev)");
        }
        unsafe {
            unsafe extern "C" {
                fn g_set_prgname(prgname: *const std::os::raw::c_char);
            }
            let name = std::ffi::CString::new(app_id).unwrap();
            g_set_prgname(name.as_ptr());
        }
        let mut b = EventLoopBuilder::<UserEvent>::with_user_event();
        b.with_app_id(app_id);
        b.build()
    };
    #[cfg(target_os = "linux")]
    {
        use gtk::prelude::ApplicationExt;
        use tao::platform::unix::EventLoopWindowTargetExtUnix;
        if event_loop.gtk_app().is_remote() {
            eprintln!(
                "lma-desktop: another LMA process holds the app id; if it is quitting, start again in a few seconds"
            );
            return Ok(());
        }
    }
    #[cfg(not(target_os = "linux"))]
    #[cfg_attr(windows, allow(unused_mut))]
    let mut event_loop = EventLoopBuilder::<UserEvent>::with_user_event().build();
    #[cfg(target_os = "macos")]
    {
        use tao::platform::macos::{ActivationPolicy, EventLoopExtMacOS};
        event_loop.set_activation_policy(ActivationPolicy::Accessory);
        if let Err(e) = lma_platform::menu_mac::install_edit_menu() {
            eprintln!("lma-desktop: copy and paste shortcuts are off: {e}");
        }
    }
    let proxy = event_loop.create_proxy();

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

    let (shell_tx, mut shell_rx) = mpsc::unbounded_channel::<ShellEvent>();
    {
        let proxy = proxy.clone();
        rt.spawn(async move {
            while let Some(e) = shell_rx.recv().await {
                let _ = proxy.send_event(UserEvent::Shell(e));
            }
        });
    }

    #[cfg(target_os = "linux")]
    let hypr = (lma_core::desktop::Desktop::current() == lma_core::desktop::Desktop::Hyprland)
        .then(|| {
            let app_id = if stealth { APP_ID } else { APP_ID_DEV };
            let hide = stealth && lma_core::hypr::plugin_loaded();
            lma_core::hypr::install(app_id, hide)
                .inspect_err(|e| eprintln!("lma-desktop: Hyprland: {e:#}"))
                .ok()
        })
        .flatten();
    #[cfg(target_os = "linux")]
    if let Some(h) = hypr {
        let hub = hub.clone();
        let watched = h.watch(move |h| {
            let now = stealth && lma_core::hypr::plugin_loaded();
            let note = match h.reapply(now) {
                Ok(()) => (stealth && !now).then_some(lma_core::hypr::NOTE_NO_PLUGIN),
                Err(e) => {
                    eprintln!("lma-desktop: Hyprland: {e:#}");
                    stealth.then_some(lma_core::hypr::NOTE_FAILED)
                }
            };
            if stealth {
                hub.capture_note(note);
            }
        });
        if let Err(e) = watched {
            eprintln!("lma-desktop: Hyprland events are not watched: {e:#}");
        }
    }

    let (page_tx, page) = tokio::sync::watch::channel(Page::Off);
    {
        let mut page = page.clone();
        let proxy = proxy.clone();
        rt.spawn(async move {
            while page.changed().await.is_ok() {
                let _ = proxy.send_event(UserEvent::SettingsPage);
            }
        });
    }

    let ipc_cmd = cmd_tx.clone();
    let settings_cmd = cmd_tx.clone();

    let base_ui = base.clone();
    {
        let hub = hub.clone();
        let opts = Options { config, base, config_path, overlay: true, web: true, page: page_tx };
        let proxy = proxy.clone();
        rt.spawn(async move {
            if let Err(e) =
                app::core(opts, hub, Some(shell_tx), (cmd_tx, cmd_rx), settings_rx).await
            {
                eprintln!("lma-desktop: backend stopped: {e:#}");
                if e.downcast_ref::<lma_core::control::AnotherInstance>().is_some() {
                    let _ = proxy.send_event(UserEvent::Shell(ShellEvent::Quit));
                }
            }
        });
    }

    let builder = WindowBuilder::new()
        .with_title(monitor_title(&win_label, init_monitor))
        .with_decorations(false)
        .with_transparent(true)
        .with_always_on_top(true)
        .with_maximized(true);
    #[cfg(windows)]
    let builder = {
        use tao::platform::windows::WindowBuilderExtWindows;
        builder
            .with_no_redirection_bitmap(true)
            .with_undecorated_shadow(false)
            .with_window_icon(app_icon())
    };
    let window = builder.build(&event_loop).unwrap();
    keep_hidden(&window, stealth, "overlay");
    #[cfg(windows)]
    if stealth {
        use tao::platform::windows::WindowExtWindows;
        if let Err(e) = lma_platform::capture::keep_off_taskbar(window.hwnd()) {
            eprintln!("lma-desktop: the overlay stays on the taskbar: {e}");
        }
        let _ = window.set_skip_taskbar(true);
    }
    #[cfg(windows)]
    let _click_hook = lma_platform::clickthrough::install()
        .map_err(|e| eprintln!("lma-desktop: overlay clicks will not pass through: {e}"))
        .ok();
    #[cfg(target_os = "macos")]
    let click_area = {
        let handle = window_handle(&window);
        if let Err(e) = lma_platform::capture::float_over_everything(handle) {
            eprintln!("lma-desktop: the overlay may go under full-screen apps: {e}");
        }
        lma_platform::clicks_mac::ClickArea::new(handle)
            .map_err(|e| eprintln!("lma-desktop: overlay clicks will not pass through: {e}"))
            .ok()
    };
    #[cfg(target_os = "macos")]
    let mut click_px: Vec<[i32; 4]> = Vec::new();
    #[cfg(target_os = "macos")]
    let place_clicks = move |window: &tao::window::Window, click: &[[i32; 4]]| {
        let Some(area) = &click_area else { return };
        let scale = window.scale_factor();
        let origin =
            window.inner_position().map(|p| p.to_logical::<f64>(scale)).unwrap_or_default();
        area.set(lma_platform::shape::to_points(click, scale), (origin.x, origin.y));
    };
    let monitor_count = window.available_monitors().count().max(1) as u32;
    let mut cur_monitor = clamp_monitor(init_monitor, monitor_count);

    let ready_proxy = proxy.clone();
    let hotkeys_hub = hub.clone();
    let ipc_hub = hub.clone();
    let note_hub = hub.clone();
    let ipc = move |req: Request<String>| match ipc::overlay(req.body()) {
        Ok(OverlayMsg::Ready) => {
            let _ = ready_proxy.send_event(UserEvent::Ready);
        }
        Ok(OverlayMsg::Rects { rects }) => {
            let _ = ready_proxy.send_event(UserEvent::OverlayRects(rects));
        }
        Ok(OverlayMsg::Shape { rects, click }) => {
            let _ = ready_proxy.send_event(UserEvent::OverlayShape(rects, click));
        }
        Ok(OverlayMsg::Geom { x, y, w }) => {
            let _ = ready_proxy.send_event(UserEvent::OverlayGeom(x, y, w));
        }
        Ok(OverlayMsg::DropTurn { id }) => ipc_hub.drop_turn(id),
        Ok(OverlayMsg::DropSubtitle { id }) => ipc_hub.drop_subtitle(id),
        Ok(OverlayMsg::Command { line }) => match Command::parse(&line) {
            Some(Command::Quit) => {
                let _ = ready_proxy.send_event(UserEvent::QuitRequested);
            }
            Some(cmd) => {
                let _ = ipc_cmd.try_send(cmd);
            }
            None => eprintln!("lma-desktop: overlay sent an unknown command"),
        },
        Ok(OverlayMsg::Bench { results }) if cfg!(debug_assertions) => {
            for r in results {
                println!("{}", serde_json::to_string(&r).unwrap_or_default());
            }
            let _ = ready_proxy.send_event(UserEvent::QuitRequested);
        }
        Ok(OverlayMsg::Bench { .. }) => {}
        Err(e) => eprintln!("lma-desktop: overlay {e}"),
    };

    let init_js = {
        let warm = app::warmup_enabled();
        format!(
            "window.__lmaLang={ui_lang:?};window.__lmaI18n={{\"ru\":{I18N_RU},\"en\":{I18N_EN}}};\
             window.__warmup={warm};window.__streamFast={stream_fast};window.__lmaFewerEffects={fewer_effects};window.__lmaShape={shape};\
             window.__lmaOs={os:?};{cls}",
            shape = cfg!(any(windows, target_os = "macos")),
            os = std::env::consts::OS,
            cls = if warm { "document.documentElement.classList.add('lma-warmup');" } else { "" }
        ) + if cfg!(debug_assertions) && std::env::var_os("LMA_UI_BENCH").is_some() {
            UI_BENCH
        } else {
            ""
        }
    };
    #[cfg(target_os = "linux")]
    let webview = {
        use tao::platform::unix::WindowExtUnix;
        use wry::WebViewBuilderExtUnix;
        let vbox = window.default_vbox().unwrap();
        WebViewBuilder::new()
            .with_transparent(true)
            .with_initialization_script(init_js.clone())
            .with_ipc_handler(ipc)
            .with_html(OVERLAY_HTML)
            .build_gtk(vbox)?
    };
    #[cfg(not(target_os = "linux"))]
    let webview = WebViewBuilder::new_with_web_context(&mut wry::WebContext::new(webview_data()))
        .with_transparent(true)
        .with_accept_first_mouse(true)
        .with_initialization_script(init_js.clone())
        .with_ipc_handler(ipc)
        .with_html(OVERLAY_HTML)
        .build(&window)?;

    use std::cell::Cell;
    use std::rc::Rc;
    let clickable = Rc::new(Cell::new(false));
    #[cfg(target_os = "linux")]
    let rects: RectList = Rc::new(std::cell::RefCell::new(Vec::new()));
    #[cfg(target_os = "linux")]
    {
        use gtk::prelude::WidgetExt;
        use tao::platform::unix::WindowExtUnix;
        let gw = window.gtk_window();
        let r2 = rects.clone();
        gw.connect_map(move |w| {
            w.input_shape_combine_region(Some(&window_region(&r2.borrow())));
        });
        gw.input_shape_combine_region(Some(&window_region(&rects.borrow())));
    }

    let mut ready = false;
    let mut pending: Vec<String> = Vec::new();
    let mut shown = Shown::START;
    let mut importing = false;
    let mut opacity = init_opacity;
    let mut zoom = 1.0f64;

    #[cfg(target_os = "linux")]
    unsafe {
        libc::signal(libc::SIGINT, libc::SIG_DFL);
        libc::signal(libc::SIGTERM, libc::SIG_DFL);
    }
    let apply = |wv: &wry::WebView, json: &str| {
        let _ = wv.evaluate_script(&format!("window.__lma.apply({json})"));
    };

    let mut settings: Option<(tao::window::Window, wry::WebView)> = None;
    let mut picking = false;
    let mut close_after_pick = false;
    let mut keys_released = false;
    let mut ollama: Option<lma_core::local::Ollama> = None;
    let main_id = window.id();

    let benching =
        std::sync::Arc::new(std::sync::Mutex::new(std::collections::HashSet::<String>::new()));
    #[cfg(windows)]
    console.release();
    event_loop.run(move |event, target, control_flow| {
        *control_flow = ControlFlow::Wait;
        match event {
            Event::UserEvent(UserEvent::Ready) => {
                ready = true;
                if let Ok(anim) = std::env::var("LMA_ANIM") {
                    let _ = webview.evaluate_script(&format!("window.__anim = {anim:?}"));
                }
                for json in pending.drain(..) {
                    apply(&webview, &json);
                }
                let _ = webview.evaluate_script(&view_script(opacity, zoom));
                let _ = webview
                    .evaluate_script(&geom_script(init_geom.0, init_geom.1, init_geom.2));
                let _ = webview.evaluate_script(&format!("window.__lma.subs({init_subs})"));
            }
            Event::UserEvent(UserEvent::Backend(json)) => {
                if ready {
                    apply(&webview, &json);
                } else {
                    pending.push(json);
                }
            }
            Event::UserEvent(UserEvent::OverlayRects(r)) => {
                #[cfg(target_os = "linux")]
                {
                    let parsed: Vec<(i32, i32, i32, i32)> =
                        r.iter().map(|&[x, y, w, h]| (x, y, w, h)).collect();
                    if *rects.borrow() != parsed {
                        if let Some(h) = hypr {
                            h.want_clickable(!parsed.is_empty());
                            rt.spawn_blocking(move || {
                                if let Err(e) = h.sync_focus() {
                                    eprintln!("lma-desktop: Hyprland focus: {e:#}");
                                }
                            });
                        }
                        *rects.borrow_mut() = parsed.clone();
                        apply_window_region(&window, &parsed);
                    }
                }
                #[cfg(not(target_os = "linux"))]
                let _ = r;
            }
            Event::UserEvent(UserEvent::OverlayShape(r, click)) => {
                #[cfg(windows)]
                {
                    use tao::platform::windows::WindowExtWindows;
                    let client = match (window.inner_position(), window.outer_position()) {
                        (Ok(i), Ok(o)) => (i.x - o.x, i.y - o.y),
                        _ => (0, 0),
                    };
                    let px = window_rects(&r, client);
                    let click = window_rects(&click, client);
                    if let Err(e) = lma_platform::clickthrough::set(window.hwnd(), px, click) {
                        eprintln!("lma-desktop: overlay shape: {e}");
                    }
                }
                #[cfg(target_os = "macos")]
                {
                    let _ = r;
                    click_px = click;
                    place_clicks(&window, &click_px);
                }
                #[cfg(target_os = "linux")]
                let _ = (r, click);
            }
            Event::UserEvent(UserEvent::OverlayGeom(x, y, w)) => {
                if let Err(e) = settings_bridge::save_geom(&base_ui, &settings_path, x, y, w) {
                    eprintln!("lma-desktop: save geom: {e:#}");
                }
            }
            Event::UserEvent(UserEvent::SettingsReady) => {
                if let Some((w, wv)) = &settings {
                    let _ =
                        wv.evaluate_script(&format!("window.__lmaMonitors={monitor_count}"));
                    let json = settings_bridge::current_general_json(&base_ui, &settings_path);
                    let _ = wv.evaluate_script(&format!("window.__lmaSettings.load({json})"));
                    let _ = wv.evaluate_script(&page_script(&page.borrow()));
                    keep_hidden(w, stealth, "settings");
                    w.set_visible(true);
                    w.set_focus();
                }
            }
            Event::UserEvent(UserEvent::SettingsPage) => {
                if let Some((_, wv)) = &settings {
                    let _ = wv.evaluate_script(&page_script(&page.borrow()));
                }
            }
            Event::UserEvent(UserEvent::SettingsSave(json)) => {
                match settings_bridge::save_general(&base_ui, &settings_path, &json) {
                    Ok(s) => {
                        let n = s.subtitle_lines.unwrap_or(base_ui.overlay.subtitle_lines);
                        let _ = webview.evaluate_script(&format!("window.__lma.subs({n})"));
                        let lang = s.language.as_deref().unwrap_or(&base_ui.overlay.language);
                        let code = if lang == "ru" { "ru" } else { "en" };
                        let _ = webview.evaluate_script(&format!("window.__lma.lang({code:?})"));
                        let fewer = s.fewer_effects.unwrap_or(base_ui.overlay.fewer_effects);
                        let _ = webview.evaluate_script(&format!("window.__lma.effects({})", !fewer));
                        let gx = s.overlay_x.unwrap_or(base_ui.overlay.pos_x);
                        let gy = s.overlay_y.unwrap_or(base_ui.overlay.pos_y);
                        let gw = s.overlay_width.unwrap_or(base_ui.overlay.width);
                        let _ = webview.evaluate_script(&geom_script(gx, gy, gw));
                        let m = s.overlay_monitor.unwrap_or(base_ui.overlay.monitor);
                        if m != cur_monitor && m < monitor_count {
                            cur_monitor = m;
                            window.set_title(&monitor_title(&win_label, m));
                        }
                        let _ = settings_tx.try_send(s);
                        if let Some((_, wv)) = &settings {
                            let p = settings_bridge::system_preview_json(&base_ui, &settings_path);
                            let _ = wv.evaluate_script(&format!("window.__lmaSettings.preview({p})"));
                        }
                    }
                    Err(e) => eprintln!("lma-desktop: save settings: {e:#}"),
                }
            }
            Event::UserEvent(UserEvent::SettingsClose) if picking => close_after_pick = true,
            Event::UserEvent(UserEvent::SettingsPicked) => {
                picking = false;
                if std::mem::take(&mut close_after_pick) {
                    let _ = proxy.send_event(UserEvent::SettingsClose);
                }
            }
            Event::UserEvent(UserEvent::SettingsClose) => {
                settings = None;
                let _ = settings_cmd.try_send(Command::SuppressInput(false));
                if keys_released {
                    let mut hk = base_ui.hotkeys.clone();
                    for (i, a) in &Settings::load(&settings_path).hotkeys {
                        hk.set(i, a.clone());
                    }
                    lma_core::gnome_keys::restore(&hk);
                    keys_released = false;
                }
            }
            Event::UserEvent(UserEvent::SettingsDrag) => {
                if let Some((w, _)) = &settings {
                    let _ = w.drag_window();
                }
            }
            Event::UserEvent(UserEvent::SettingsResetView) => {
                zoom = 1.0;
                opacity = init_opacity;
                let _ = webview.evaluate_script(&view_script(opacity, zoom));
                let (dx, dy, dw) =
                    (base_ui.overlay.pos_x, base_ui.overlay.pos_y, base_ui.overlay.width);
                if let Err(e) = settings_bridge::save_geom(&base_ui, &settings_path, dx, dy, dw) {
                    eprintln!("lma-desktop: reset geom: {e:#}");
                }
                let _ = webview.evaluate_script(&geom_script(dx, dy, dw));
                if let Some((_, wv)) = &settings {
                    let json = settings_bridge::current_general_json(&base_ui, &settings_path);
                    let _ = wv.evaluate_script(&format!("window.__lmaSettings.load({json})"));
                }
            }
            Event::UserEvent(UserEvent::SettingsResetAll) => {
                let s = Settings::default();
                if let Err(e) = s.save(&settings_path) {
                    eprintln!("lma-desktop: reset settings: {e:#}");
                }
                opacity = init_opacity;
                zoom = 1.0;
                let _ = webview.evaluate_script(&view_script(opacity, zoom));
                let _ = webview
                    .evaluate_script(&format!("window.__lma.subs({})", base_ui.overlay.subtitle_lines));
                let _ = webview.evaluate_script(&format!(
                    "window.__lma.effects({})",
                    !base_ui.overlay.fewer_effects
                ));
                let _ = webview.evaluate_script(&geom_script(
                    base_ui.overlay.pos_x,
                    base_ui.overlay.pos_y,
                    base_ui.overlay.width,
                ));
                if base_ui.overlay.monitor != cur_monitor {
                    cur_monitor = base_ui.overlay.monitor;
                    window.set_title(&monitor_title(&win_label, cur_monitor));
                }
                let _ = settings_tx.try_send(s);
                if let Some((_, wv)) = &settings {
                    let json = settings_bridge::current_general_json(&base_ui, &settings_path);
                    let _ = wv.evaluate_script(&format!("window.__lmaSettings.load({json})"));
                }
            }
            Event::UserEvent(UserEvent::SettingsTest(name)) => {
                let cfg = Settings::load(&settings_path)
                    .merged(&base_ui)
                    .unwrap_or_else(|_| base_ui.clone());
                if let Some(p) = cfg.llm.providers.iter().find(|p| p.name == name).cloned() {
                    let proxy = proxy.clone();
                    rt.spawn(async move {
                        let (ok, msg) = match lma_core::llm::check_connection(&p).await {
                            Ok(()) => (true, String::new()),
                            Err(e) => (false, e),
                        };
                        let payload =
                            serde_json::json!({ "name": p.name, "ok": ok, "msg": msg }).to_string();
                        let _ = proxy.send_event(UserEvent::SettingsTestResult(payload));
                    });
                } else {
                    let payload = serde_json::json!({
                        "name": name, "ok": false, "msg": "provider not found",
                    })
                    .to_string();
                    let _ = proxy.send_event(UserEvent::SettingsTestResult(payload));
                }
            }
            Event::UserEvent(UserEvent::SettingsBench(name)) => {
                let cfg = Settings::load(&settings_path)
                    .merged(&base_ui)
                    .unwrap_or_else(|_| base_ui.clone());
                let found = cfg.llm.providers.iter().find(|p| p.name == name).cloned();
                let fresh = benching.lock().expect("bench set").insert(name.clone());
                let proxy = proxy.clone();
                let benching = benching.clone();
                if fresh {
                    rt.spawn(async move {
                        let mut guard = BenchGuard {
                            set: benching,
                            name: name.clone(),
                            proxy: proxy.clone(),
                            done: false,
                        };
                        let result = match found {
                            Some(p) => {
                                lma_core::app::llm_bench::run(&cfg, &p, |done, total| {
                                    let json =
                                        settings_bridge::bench_progress_json(&name, done, total);
                                    let _ = proxy.send_event(UserEvent::SettingsBenchResult(json));
                                })
                                .await
                            }
                            None => Err(anyhow::anyhow!("provider not found")),
                        };
                        guard.done = true;
                        drop(guard);
                        let json = settings_bridge::bench_result_json(&name, &result);
                        let _ = proxy.send_event(UserEvent::SettingsBenchResult(json));
                    });
                }
            }
            Event::UserEvent(UserEvent::SettingsBenchResult(json)) => {
                if let Some((_, wv)) = &settings {
                    let _ =
                        wv.evaluate_script(&format!("window.__lmaSettings.benchResult({json})"));
                }
            }
            Event::UserEvent(UserEvent::SettingsTestResult(json)) => {
                if let Some((_, wv)) = &settings {
                    let _ = wv.evaluate_script(&format!("window.__lmaSettings.testResult({json})"));
                }
            }
            Event::UserEvent(UserEvent::SettingsProfile(action, name)) => {
                let mut s = Settings::load(&settings_path);
                let name = name.as_str();
                let changed = match action {
                    ProfileAction::Add => s.add_profile(name).is_some(),
                    ProfileAction::Switch => {
                        s.profile = (!name.is_empty() && s.profiles.contains_key(name))
                            .then(|| name.to_owned());
                        true
                    }
                    ProfileAction::Remove => {
                        let had = s.profiles.remove(name).is_some();
                        if s.profile.as_deref() == Some(name) {
                            s.profile = None;
                        }
                        had
                    }
                };
                if changed {
                    if let Err(e) = s.save(&settings_path) {
                        eprintln!("lma-desktop: save profile: {e:#}");
                    }
                    let _ = settings_tx.try_send(s);
                    if let Some((_, wv)) = &settings {
                        let json = settings_bridge::current_general_json(&base_ui, &settings_path);
                        let _ = wv.evaluate_script(&format!("window.__lmaSettings.load({json})"));
                    }
                }
            }
            Event::UserEvent(UserEvent::SettingsConfigureKeys) => {
                let _ = settings_cmd.try_send(Command::ConfigureKeys);
            }
            Event::UserEvent(UserEvent::SettingsSuppress(on)) => {
                let _ = settings_cmd.try_send(Command::SuppressInput(on));
                if on {
                    if !keys_released && lma_core::gnome_keys::installed() {
                        let _ = lma_core::gnome_keys::disable_all(&base_ui);
                        keys_released = true;
                    }
                } else if keys_released {
                    let mut hk = base_ui.hotkeys.clone();
                    for (i, a) in &Settings::load(&settings_path).hotkeys {
                        hk.set(i, a.clone());
                    }
                    lma_core::gnome_keys::restore(&hk);
                    keys_released = false;
                }
            }
            Event::UserEvent(UserEvent::SettingsHistRefresh) => {
                if let Some((_, wv)) = &settings {
                    let json = settings_bridge::sessions_payload();
                    let _ = wv.evaluate_script(&format!("window.__lmaSettings.hist({json})"));
                }
            }
            Event::UserEvent(UserEvent::SettingsAddProvider(p)) => {
                let name = p.name.trim().to_owned();
                let base_url = p.base_url.trim().to_owned();
                let model = p.model.trim().to_owned();
                let key = p.key.trim().to_owned();
                let mut s = Settings::load(&settings_path);
                let taken = base_ui.llm.providers.iter().any(|p| p.name == name)
                    || s.custom.iter().any(|c| c.name == name);
                if !name.is_empty() && !base_url.is_empty() && !taken {
                    let key_env = (!key.is_empty()).then(|| {
                        let env = synth_env(&name);
                        lma_core::save_key(env.clone(), Some(key));
                        env
                    });
                    s.custom.push(lma_core::settings::CustomProvider {
                        name,
                        base_url,
                        model,
                        key_env,
                    });
                    if let Err(e) = s.save(&settings_path) {
                        eprintln!("lma-desktop: add provider: {e:#}");
                    }
                    let _ = settings_tx.try_send(s);
                }
                if let Some((_, wv)) = &settings {
                    let json = settings_bridge::current_general_json(&base_ui, &settings_path);
                    let _ = wv.evaluate_script(&format!("window.__lmaSettings.load({json})"));
                }
            }
            Event::UserEvent(UserEvent::SettingsRemoveProvider(name)) => {
                let mut s = Settings::load(&settings_path);
                if let Some(pos) = s.custom.iter().position(|c| c.name == name) {
                    if let Some(env) = s.custom.remove(pos).key_env {
                        lma_core::save_key(env, None);
                    }
                    s.enabled.remove(&name);
                    s.images.remove(&name);
                    s.models.remove(&name);
                    if let Some(order) = s.order.as_mut() {
                        order.retain(|n| n != &name);
                    }
                    if let Err(e) = s.save(&settings_path) {
                        eprintln!("lma-desktop: remove provider: {e:#}");
                    }
                    let _ = settings_tx.try_send(s);
                    if let Some((_, wv)) = &settings {
                        let json = settings_bridge::current_general_json(&base_ui, &settings_path);
                        let _ = wv.evaluate_script(&format!("window.__lmaSettings.load({json})"));
                    }
                }
            }
            Event::UserEvent(UserEvent::SettingsSetupRefresh) => {
                let proxy = proxy.clone();
                rt.spawn(async move {
                    let json = tokio::task::spawn_blocking(settings_bridge::setup_json)
                        .await
                        .unwrap_or_else(|_| "{}".into());
                    let _ = proxy.send_event(UserEvent::SettingsSetupStatus(json));
                });
            }
            Event::UserEvent(UserEvent::SettingsSetupStatus(json)) => {
                if let Some((_, wv)) = &settings {
                    let _ = wv.evaluate_script(&format!("window.__lmaSettings.setup({json})"));
                }
            }
            Event::UserEvent(UserEvent::SettingsSetupDownload) => {
                let p = proxy.clone();
                let redraw = move || {
                    let _ = p.send_event(UserEvent::SettingsSetupProgress);
                };
                let cmd = settings_cmd.clone();
                let got_some = move || {
                    let _ = cmd.try_send(Command::ReloadSpeech);
                };
                downloader.start(redraw, got_some);
                let _ = proxy.send_event(UserEvent::SettingsSetupProgress);
            }
            Event::UserEvent(UserEvent::SettingsSetupProgress) => {
                let (running, now, failed) = {
                    let st = downloader.state.lock().expect("setup lock");
                    (st.running, st.now, st.failed.clone())
                };
                if let Some((_, wv)) = &settings {
                    let now = now
                        .map(|(n, d, t)| serde_json::json!({ "name": n, "done": d, "total": t }))
                        .unwrap_or(serde_json::Value::Null);
                    let j = serde_json::json!({ "running": running, "now": now, "failed": failed });
                    let _ =
                        wv.evaluate_script(&format!("window.__lmaSettings.setupProgress({j})"));
                }
                if !running {
                    let _ = proxy.send_event(UserEvent::SettingsSetupRefresh);
                }
            }
            Event::UserEvent(UserEvent::SettingsGrant) => {
                let proxy = proxy.clone();
                rt.spawn(async move {
                    let ok = lma_core::portal::grant_screenshot().await.is_ok();
                    let _ = proxy.send_event(UserEvent::SettingsGrantResult(ok));
                });
            }
            Event::UserEvent(UserEvent::SettingsGrantResult(ok)) => {
                if let Some((_, wv)) = &settings {
                    let _ = wv.evaluate_script(&format!("window.__lmaSettings.grant({ok})"));
                }
            }
            Event::UserEvent(UserEvent::SettingsRebind(id, accel)) => {
                let mut s = Settings::load(&settings_path);
                if base_ui.hotkeys.get(&id) == Some(accel.as_str()) {
                    s.hotkeys.remove(&id);
                } else {
                    s.hotkeys.insert(id.clone(), accel.clone());
                }
                if let Err(e) = s.save(&settings_path) {
                    eprintln!("lma-desktop: save hotkey: {e:#}");
                }
                if settings_tx.try_send(s.clone()).is_err() {
                    eprintln!("lma-desktop: the new hotkey did not reach the app");
                }
                let mut hk = base_ui.hotkeys.clone();
                for (i, a) in &s.hotkeys {
                    hk.set(i, a.clone());
                }
                let labels = lma_core::gnome_keys::accels(&hk)
                    .into_iter()
                    .map(|(i, a)| (i.to_owned(), lma_core::i18n::accel_label(&a)))
                    .collect();
                hotkeys_hub.set_hotkeys(labels);
                let _ = lma_core::gnome_keys::set_one(&id, &accel);
                if let Some((_, wv)) = &settings {
                    let json = settings_bridge::current_general_json(&base_ui, &settings_path);
                    let _ = wv.evaluate_script(&format!("window.__lmaSettings.load({json})"));
                }
            }
            Event::UserEvent(UserEvent::SettingsLocalRefresh) => {
                ensure_ollama(&mut ollama, &base_ui, &proxy);
                if let Some(o) = &ollama {
                    o.refresh();
                }
                let _ = proxy.send_event(UserEvent::SettingsLocalPush);
            }
            Event::UserEvent(UserEvent::SettingsLocalPush) => {
                let st = ollama.as_ref().map(|o| o.status.lock().expect("ollama lock").clone());
                let cfg = Settings::load(&settings_path)
                    .merged(&base_ui)
                    .unwrap_or_else(|_| base_ui.clone());
                let proxy = proxy.clone();
                rt.spawn(async move {
                    let json = tokio::task::spawn_blocking(move || {
                        settings_bridge::local_json(&cfg, st.as_ref())
                    })
                    .await
                    .unwrap_or_else(|_| "{}".into());
                    let _ = proxy.send_event(UserEvent::SettingsLocalStatus(json));
                });
            }
            Event::UserEvent(UserEvent::SettingsLocalStatus(json)) => {
                if let Some((_, wv)) = &settings {
                    let _ = wv.evaluate_script(&format!("window.__lmaSettings.local({json})"));
                }
            }
            Event::UserEvent(UserEvent::SettingsLocalPull(tag)) => {
                ensure_ollama(&mut ollama, &base_ui, &proxy);
                if !tag.is_empty()
                    && let Some(o) = &ollama
                {
                    o.pull(&tag);
                }
            }
            Event::UserEvent(UserEvent::SettingsLocalUse(name)) => {
                if !name.is_empty()
                    && let Some(p) = base_ui.llm.providers.iter().find(|p| lma_core::local::is_ollama(p))
                {
                    let vision = lma_core::local::known(&name).is_some_and(|k| k.images)
                        || ollama.as_ref().is_some_and(|o| {
                            o.status.lock().expect("ollama lock").sees.contains(&name)
                        });
                    let mut s = Settings::load(&settings_path);
                    if p.model == name {
                        s.models.remove(&p.name);
                    } else {
                        s.models.insert(p.name.clone(), name.clone());
                    }
                    if p.images == vision {
                        s.images.remove(&p.name);
                    } else {
                        s.images.insert(p.name.clone(), vision);
                    }
                    if p.enabled {
                        s.enabled.remove(&p.name);
                    } else {
                        s.enabled.insert(p.name.clone(), true);
                    }
                    if let Err(e) = s.save(&settings_path) {
                        eprintln!("lma-desktop: save local model: {e:#}");
                    }
                    let _ = settings_tx.try_send(s);
                    if let Some((_, wv)) = &settings {
                        let json = settings_bridge::current_general_json(&base_ui, &settings_path);
                        let _ = wv.evaluate_script(&format!("window.__lmaSettings.load({json})"));
                    }
                    let _ = proxy.send_event(UserEvent::SettingsLocalPush);
                }
            }
            Event::UserEvent(UserEvent::SettingsPickDoc(which)) => {
                use lma_core::context::Doc;
                let doc = match which.as_str() {
                    "cv" => Some(Doc::Cv),
                    "client" => Some(Doc::Client),
                    _ => None,
                };
                if let Some(doc) = doc
                    && !importing
                {
                    importing = true;
                    let profile = Settings::load(&settings_path).profile.unwrap_or_default();
                    let dir = lma_core::context::dir_for(&profile);
                    let done = proxy.clone();
                    let report = Report(Some(move |r: Imported| {
                        let _ = done.send_event(UserEvent::SettingsDocImported(which, profile, r));
                    }));
                    #[cfg(target_os = "linux")]
                    {
                        let mut fd = rfd::AsyncFileDialog::new()
                            .add_filter("Документы", &["pdf", "txt", "md"]);
                        if let Some((w, _)) = &settings {
                            fd = fd.set_parent(w);
                        }
                        picking = true;
                        let picked_proxy = proxy.clone();
                        rt.spawn(async move {
                            let picked = fd.pick_file().await;
                            let _ = picked_proxy.send_event(UserEvent::SettingsPicked);
                            match picked {
                                Some(f) => {
                                    import_in_background(dir, doc, f.path().to_path_buf(), report)
                                }
                                None => report.send(None),
                            }
                        });
                    }
                    #[cfg(not(target_os = "linux"))]
                    {
                        let mut fd =
                            rfd::FileDialog::new().add_filter("Документы", &["pdf", "txt", "md"]);
                        if let Some((w, _)) = &settings {
                            fd = fd.set_parent(w);
                        }
                        let picked = fd.pick_file();
                        let _ = proxy.send_event(UserEvent::SettingsPicked);
                        match picked {
                            Some(path) => import_in_background(dir, doc, path, report),
                            None => report.send(None),
                        }
                    }
                }
            }
            Event::UserEvent(UserEvent::SettingsDocImported(which, profile, imported)) => {
                importing = false;
                let now = Settings::load(&settings_path).profile.unwrap_or_default();
                if imported.is_some() && now != profile {
                    eprintln!(
                        "lma-desktop: the document went to profile {profile:?}; {now:?} is open now"
                    );
                } else if let Some((name, res)) = imported {
                    let _ = settings_tx.try_send(Settings::load(&settings_path));
                    let (ok, chars) = match res {
                        Ok(n) => (true, n),
                        Err(e) => {
                            eprintln!("lma-desktop: document not imported: {e}");
                            (false, 0)
                        }
                    };
                    if let Some((_, wv)) = &settings {
                        let payload = serde_json::json!({ "doc": which, "ok": ok, "chars": chars, "name": name })
                            .to_string();
                        let _ =
                            wv.evaluate_script(&format!("window.__lmaSettings.docStatus({payload})"));
                        if ok {
                            let p = settings_bridge::system_preview_json(&base_ui, &settings_path);
                            let _ = wv.evaluate_script(&format!("window.__lmaSettings.preview({p})"));
                        }
                    }
                }
            }
            Event::UserEvent(UserEvent::QuitRequested) => {
                window.set_visible(false);
                if settings_cmd.try_send(Command::Quit).is_err() {
                    exit_now();
                }
                let proxy = proxy.clone();
                std::thread::spawn(move || {
                    std::thread::sleep(QUIT_GRACE);
                    let _ = proxy.send_event(UserEvent::Shell(ShellEvent::Quit));
                });
            }
            Event::UserEvent(UserEvent::Shell(e)) => match e {
                ShellEvent::Quit => exit_now(),
                ShellEvent::Serving => {
                    #[cfg(target_os = "linux")]
                    match lma_core::desktop::Desktop::current() {
                        lma_core::desktop::Desktop::Kde => {
                            let app_id = if stealth { APP_ID } else { APP_ID_DEV };
                            let hub = note_hub.clone();
                            rt.spawn(async move {
                                if let Err(e) = lma_core::kwin::install(app_id, stealth).await {
                                    eprintln!("lma-desktop: KDE: {e:#}");
                                    if stealth {
                                        hub.capture_note(Some(lma_core::kwin::note(&e)));
                                    }
                                }
                            });
                        }
                        lma_core::desktop::Desktop::Hyprland if stealth => {
                            let hub = note_hub.clone();
                            rt.spawn_blocking(move || {
                                let Some(h) = hypr else {
                                    hub.capture_note(Some(lma_core::hypr::NOTE_FAILED));
                                    return;
                                };
                                let now = lma_core::hypr::plugin_loaded();
                                if now != h.hidden()
                                    && let Err(e) = h.reapply(now)
                                {
                                    eprintln!("lma-desktop: Hyprland: {e:#}");
                                    hub.capture_note(Some(lma_core::hypr::NOTE_FAILED));
                                    return;
                                }
                                if !now {
                                    eprintln!("lma-desktop: Hyprland runs without the sidepanel-stealth plugin");
                                    hub.capture_note(Some(lma_core::hypr::NOTE_NO_PLUGIN));
                                }
                            });
                        }
                        lma_core::desktop::Desktop::Gnome if stealth => {
                            let hub = note_hub.clone();
                            rt.spawn_blocking(move || {
                                let patched = lma_core::mutter::patched();
                                if let Some(note) = lma_core::mutter::note(patched) {
                                    eprintln!("lma-desktop: LMA patch in Mutter: {patched:?}");
                                    hub.capture_note(Some(note));
                                }
                            });
                        }
                        lma_core::desktop::Desktop::Other if stealth => {
                            note_hub.capture_note(Some(lma_core::desktop::NOTE_NO_WAY));
                        }
                        _ => {}
                    }
                    #[cfg(any(windows, target_os = "macos"))]
                    if stealth && !lma_platform::capture::hidden_from_capture(window_handle(&window)) {
                        note_hub.capture_note(Some(lma_core::desktop::NOTE_REFUSED));
                    }
                }
                ShellEvent::OpenQuestion => {
                    shown = shown.after(&e);
                    if shown.visible() {
                        raise(&window, stealth);
                    }
                    let _ = webview.focus();
                    let _ = webview.evaluate_script("window.__lma.ask()");
                }
                ShellEvent::ShotHide
                | ShellEvent::ShotShow
                | ShellEvent::StealthProbe(_)
                | ShellEvent::Toggle => {
                    shown = shown.after(&e);
                    if shown.visible() {
                        keep_hidden(&window, stealth, "overlay");
                    }
                    window.set_visible(shown.visible());
                    if let ShellEvent::StealthProbe(on) = e {
                        let _ = webview.evaluate_script(&format!("window.__lma.stealth({on})"));
                    }
                }
                ShellEvent::Focus => {
                    let on = !clickable.get();
                    clickable.set(on);
                    let _ = webview.evaluate_script(&format!("window.__lma.focus({on})"));
                    if on {
                        shown = shown.wanted();
                        if shown.visible() {
                            raise(&window, stealth);
                        }
                        let _ = webview.focus();
                    }
                }
                ShellEvent::OpenSettings | ShellEvent::OpenSetup => {
                    let pane = matches!(e, ShellEvent::OpenSetup).then_some("setup");
                    match &settings {
                    Some((w, view)) => {
                        close_after_pick = false;
                        keep_hidden(w, stealth, "settings");
                        w.set_visible(true);
                        w.set_focus();
                        if let Some(p) = pane {
                            let _ = view.evaluate_script(&format!(
                                "window.__lmaOpenPane={p};window.__lmaSettings&&window.__lmaSettings.pane({p})",
                                p = serde_json::to_string(p).unwrap_or_default()
                            ));
                        }
                    }
                    None => match open_settings(
                        target,
                        proxy.clone(),
                        &window,
                        settings_cmd.clone(),
                        pane,
                    ) {
                        Ok(pair) => {
                            keep_hidden(&pair.0, stealth, "settings");
                            let sz = pair.0.inner_size();
                            eprintln!(
                                "lma-desktop: settings window opened id={:?} size={}x{}",
                                pair.0.id(),
                                sz.width,
                                sz.height
                            );
                            settings = Some(pair);
                        }
                        Err(e) => eprintln!("lma-desktop: settings window: {e:#}"),
                    },
                    }
                }

                ShellEvent::Opacity(d) => {
                    opacity = (opacity + d as f64).clamp(0.2, 1.0);
                    let _ = webview.evaluate_script(&view_script(opacity, zoom));
                }
                ShellEvent::Zoom(d) => {
                    zoom = (zoom + d as f64).clamp(0.5, 2.0);
                    let _ = webview.evaluate_script(&view_script(opacity, zoom));
                }
                ShellEvent::MoveOverlay(dx, dy) => {
                    let _ = webview.evaluate_script(&format!("window.__lma.nudge({dx},{dy},0)"));
                }
                ShellEvent::ResizeOverlay(dw) => {
                    let _ = webview.evaluate_script(&format!("window.__lma.nudge(0,0,{dw})"));
                }
                ShellEvent::NextMonitor => {
                    if monitor_count > 1 {
                        cur_monitor = next_monitor(cur_monitor, monitor_count);
                        window.set_title(&monitor_title(&win_label, cur_monitor));
                        if let Err(e) =
                            settings_bridge::save_monitor(&base_ui, &settings_path, cur_monitor)
                        {
                            eprintln!("lma-desktop: save monitor: {e:#}");
                        }
                    }
                }
                ShellEvent::ReadMode => {
                    let _ = webview.evaluate_script("window.__lma.readNext()");
                }
                ShellEvent::ResetView => {
                    opacity = init_opacity;
                    zoom = 1.0;
                    let _ = webview.evaluate_script(&view_script(opacity, zoom));
                    let (dx, dy, dw) =
                        (base_ui.overlay.pos_x, base_ui.overlay.pos_y, base_ui.overlay.width);
                    if let Err(e) = settings_bridge::save_geom(&base_ui, &settings_path, dx, dy, dw) {
                        eprintln!("lma-desktop: reset geom: {e:#}");
                    }
                    let _ = webview.evaluate_script(&geom_script(dx, dy, dw));
                }
            },
            #[cfg(target_os = "macos")]
            Event::WindowEvent {
                event: WindowEvent::Moved(_) | WindowEvent::ScaleFactorChanged { .. },
                window_id,
                ..
            } if window_id == main_id => place_clicks(&window, &click_px),
            Event::WindowEvent { event: WindowEvent::CloseRequested, window_id, .. } => {
                if window_id == main_id {
                    let _ = proxy.send_event(UserEvent::QuitRequested);
                } else if settings.as_ref().is_some_and(|(w, _)| w.id() == window_id) {
                    if picking {
                        close_after_pick = true;
                    } else {
                        settings = None;
                    }
                }
            }
            _ => {}
        }
    });
}

#[cfg(test)]
mod tests {
    use super::{
        APP_ID, APP_ID_DEV, OVERLAY_HTML, Report, SETTINGS_HTML, Shown, app_icon, clamp_monitor,
        forwarded, import_in_background, monitor_title, next_monitor, plain_name, session_in,
        synth_env, window_rects,
    };
    use lma_core::config::BRAND;
    use lma_core::control::Command;

    fn args(words: &[&str]) -> Vec<String> {
        words.iter().map(|w| w.to_string()).collect()
    }

    #[test]
    fn both_pages_carry_their_fonts() {
        for page in [OVERLAY_HTML, SETTINGS_HTML] {
            assert_eq!(page.matches("@font-face{").count(), 6);
            assert_eq!(page.matches("base64,d09GMg").count(), 6, "every font is a woff2 file");
            assert!(!page.contains("@@LMA_"), "no marker is left");
            assert!(!page.contains("fonts.googleapis.com"));
        }
    }

    #[test]
    fn a_single_command_word_goes_to_the_running_app() {
        assert_eq!(forwarded(&args(&["quit"])), Some(Command::Quit));
        assert_eq!(forwarded(&args(&["toggle"])), Some(Command::Toggle));
    }

    #[test]
    fn options_extra_words_and_unknown_words_start_the_app_instead() {
        assert_eq!(forwarded(&args(&[])), None);
        assert_eq!(forwarded(&args(&["--config", "quit"])), None);
        assert_eq!(forwarded(&args(&["quit", "now"])), None);
        assert_eq!(forwarded(&args(&["nonsense"])), None);
    }

    #[test]
    fn the_window_icon_is_a_64_pixel_rgba_image() {
        assert!(app_icon().is_some());
    }

    #[test]
    fn the_app_id_marks_the_overlay_and_the_dev_id_does_not() {
        assert!(APP_ID.contains(BRAND), "the app-id must carry {BRAND}");
        assert!(!APP_ID_DEV.contains(BRAND), "the dev app-id must not carry {BRAND}");
    }

    #[test]
    fn the_window_title_keeps_the_patch_monitor_tag_without_leaking_the_brand() {
        let bare = monitor_title("", 2);
        assert!(bare.contains("mon=2"), "the Mutter patch seats the overlay by the mon=N tag");
        assert!(
            !bare.to_lowercase().contains(BRAND),
            "the default window title must not advertise {BRAND}"
        );
        let labelled = monitor_title("Notes", 0);
        assert!(labelled.contains("mon=0") && labelled.contains("Notes"));
        let tricky = monitor_title("mon=9 notes", 3);
        assert!(
            tricky.starts_with("mon=3"),
            "the real monitor tag leads so the patch's strstr can't latch onto a mon= inside the label"
        );
    }

    #[test]
    fn distinct_names_get_distinct_envs_even_when_tails_collapse() {
        assert_ne!(synth_env("my-llm"), synth_env("my_llm"));
        assert_ne!(synth_env("тест"), synth_env("прод"));
        assert_eq!(synth_env("local"), synth_env("local"));
    }

    #[test]
    fn only_a_plain_folder_name_counts_as_a_session() {
        for ok in ["2026-12-16_05-20-01", "a", "Встреча 1", "x.y", ".hidden"] {
            assert!(plain_name(ok), "{ok}");
        }
        for bad in [
            "",
            ".",
            "..",
            "...",
            "....",
            ". .",
            "a.",
            "a ",
            "../x",
            "a/b",
            "/etc",
            r"C:\Users\me\Documents",
            r"C:x",
            r"\\host\share\d",
            r"a\b",
            r"\x",
        ] {
            assert!(!plain_name(bad), "{bad}");
        }
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn a_document_import_returns_at_once_and_reports_when_the_file_is_read() {
        use std::io::Write;
        use std::os::unix::ffi::OsStrExt;
        let root = std::env::temp_dir().join(format!("lma-import-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        let src = root.join("Резюме.md");
        let c = std::ffi::CString::new(src.as_os_str().as_bytes()).unwrap();
        assert_eq!(unsafe { libc::mkfifo(c.as_ptr(), 0o600) }, 0);
        let store = root.join("store");
        let (tx, rx) = std::sync::mpsc::channel();
        let (returned_tx, returned) = std::sync::mpsc::channel();
        let (st, sr) = (store.clone(), src.clone());
        std::thread::spawn(move || {
            import_in_background(
                st,
                lma_core::context::Doc::Cv,
                sr,
                Report(Some(move |r| {
                    let _ = tx.send(r);
                })),
            );
            let _ = returned_tx.send(());
        });
        let quick = returned.recv_timeout(std::time::Duration::from_secs(2));
        std::fs::OpenOptions::new()
            .write(true)
            .open(&src)
            .unwrap()
            .write_all(b"Go, 6 years\n")
            .unwrap();
        assert!(quick.is_ok(), "the import held the caller until the file was read");
        let got = rx.recv_timeout(std::time::Duration::from_secs(10)).unwrap();
        assert_eq!(got, Some(("Резюме.md".into(), Ok("Go, 6 years".chars().count()))));
        assert_eq!(lma_core::context::load(&store).cv, "Go, 6 years");
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn a_failed_or_lost_import_still_lets_the_picker_work_again() {
        let (tx, rx) = std::sync::mpsc::channel();
        let missing = std::env::temp_dir().join(format!("lma-no-such-{}.md", std::process::id()));
        let t = tx.clone();
        import_in_background(
            std::env::temp_dir().join("lma-import-unused"),
            lma_core::context::Doc::Client,
            missing,
            Report(Some(move |r| {
                let _ = t.send(r);
            })),
        );
        let got = rx.recv_timeout(std::time::Duration::from_secs(10)).unwrap();
        let (name, res) = got.expect("a failed import is reported, not dropped");
        assert!(name.starts_with("lma-no-such-"), "{name}");
        assert!(res.is_err());
        drop(Report(Some(move |r| {
            let _ = tx.send(r);
        })));
        assert_eq!(rx.recv_timeout(std::time::Duration::from_secs(1)).unwrap(), None);
    }

    #[test]
    fn a_session_is_a_real_folder_right_inside_the_sessions_folder() {
        let base = std::env::temp_dir().join(format!("lma-sessions-{}", std::process::id()));
        let root = base.join("sessions");
        let _ = std::fs::remove_dir_all(&base);
        std::fs::create_dir_all(root.join("2026-12-16_05-20-01")).unwrap();
        std::fs::create_dir_all(base.join("elsewhere")).unwrap();
        std::fs::write(root.join("notes.txt"), "x").unwrap();
        assert_eq!(
            session_in(&root, " 2026-12-16_05-20-01 "),
            Some(root.join("2026-12-16_05-20-01"))
        );
        assert_eq!(session_in(&root, "missing"), None);
        assert_eq!(session_in(&root, "notes.txt"), None, "a file is not a session");
        assert_eq!(session_in(&root, ".."), None);
        assert_eq!(session_in(&root, "../elsewhere"), None);
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(base.join("elsewhere"), root.join("link")).unwrap();
            assert_eq!(
                session_in(&root, "link"),
                None,
                "a link out of the folder is not a session"
            );
        }
        std::fs::remove_dir_all(&base).unwrap();
    }

    #[test]
    fn a_shot_or_a_probe_gives_back_what_the_user_chose() {
        use lma_core::app::ShellEvent::{
            self, OpenQuestion, ShotHide, ShotShow, StealthProbe, Toggle,
        };
        let run =
            |events: &[ShellEvent]| events.iter().fold(Shown::START, |s, e| s.after(e)).visible();
        assert!(run(&[]), "the overlay starts shown");
        assert!(!run(&[ShotHide]), "a shot hides it");
        assert!(run(&[ShotHide, ShotShow]), "and brings it back");
        assert!(!run(&[Toggle, ShotHide, ShotShow]), "a shot keeps it hidden if the user hid it");
        assert!(!run(&[ShotHide, Toggle, ShotShow]), "hiding during a shot holds after it");
        assert!(!run(&[Toggle, ShotHide, Toggle]), "showing during a shot waits for the shot");
        assert!(run(&[Toggle, ShotHide, Toggle, ShotShow]));
        assert!(run(&[Toggle, StealthProbe(true)]), "the probe shows even a hidden overlay");
        assert!(!run(&[Toggle, StealthProbe(true), StealthProbe(false)]), "and hides it again");
        assert!(run(&[StealthProbe(true), StealthProbe(false)]));
        assert!(run(&[Toggle, Toggle]));
        assert!(run(&[Toggle, OpenQuestion]), "asking a question shows a hidden overlay");
        assert!(run(&[Toggle, OpenQuestion, ShotHide, ShotShow]), "and a shot gives it back");
        assert!(!run(&[ShotHide, OpenQuestion]), "a question waits for the shot to end");
        assert!(run(&[Toggle, ShotHide, OpenQuestion, ShotShow]));
        assert!(Shown::START.after(&Toggle).wanted().visible(), "focus on shows it too");
        assert!(!Shown::START.after(&ShotHide).wanted().visible());
    }

    #[test]
    fn the_shape_moves_by_the_client_area_offset() {
        assert_eq!(window_rects(&[[10, 20, 30, 40]], (0, 0)), vec![[10, 20, 30, 40]]);
        assert_eq!(window_rects(&[[10, 20, 30, 40]], (8, 8)), vec![[18, 28, 30, 40]]);
        assert_eq!(
            window_rects(&[[-23, -4, 7, 7], [0, 0, 1, 1]], (8, 31)),
            vec![[-15, 27, 7, 7], [8, 31, 1, 1]]
        );
        assert_eq!(window_rects(&[], (8, 8)), Vec::<[i32; 4]>::new());
        assert_eq!(
            window_rects(&[[i32::MAX, i32::MIN, 1, 1]], (8, -8)),
            vec![[i32::MAX, i32::MIN, 1, 1]]
        );
    }

    #[test]
    fn next_monitor_cycles_through_all_and_wraps() {
        assert_eq!(next_monitor(0, 3), 1);
        assert_eq!(next_monitor(1, 3), 2);
        assert_eq!(next_monitor(2, 3), 0);
        assert_eq!(next_monitor(0, 2), 1);
        assert_eq!(next_monitor(1, 2), 0);
        assert_eq!(next_monitor(0, 1), 0);
        assert_eq!(next_monitor(0, 0), 0);
    }

    #[test]
    fn clamp_monitor_keeps_in_range_and_falls_back_to_primary() {
        assert_eq!(clamp_monitor(0, 2), 0);
        assert_eq!(clamp_monitor(1, 2), 1);
        assert_eq!(clamp_monitor(2, 3), 2);
        assert_eq!(clamp_monitor(2, 2), 0);
        assert_eq!(clamp_monitor(3, 3), 0);
        assert_eq!(clamp_monitor(1, 1), 0);
    }
}
