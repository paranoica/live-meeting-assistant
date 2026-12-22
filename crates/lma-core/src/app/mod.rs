use std::collections::BTreeMap;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use tokio::sync::{mpsc, oneshot};
use tokio::task::JoinHandle;

use crate::audio::{Block, Capture, Channel, Cutter, Plan, SAMPLE_RATE};
use crate::config::{AudioSource, Config, SttConfig, WaitFor};
use crate::control::{self, Command};
use crate::hub::{AskKind, Hub, Subtitle, Turn};
use crate::llm::{LlmEvent, Prompt, Router, Timeouts};
use crate::settings::Settings;
use crate::stt::Hear;
use crate::transcript::{Speaker, Transcript, looks_like_question};
use crate::{portal, web};

#[derive(Debug, Clone, Copy)]
pub enum ShellEvent {
    ShotHide,
    ShotShow,
    StealthProbe(bool),
    Toggle,
    Focus,
    Zoom(f32),
    Opacity(f32),
    MoveOverlay(i32, i32),
    ResizeOverlay(i32),
    NextMonitor,
    ResetView,
    ReadMode,
    OpenSettings,
    OpenSetup,
    OpenQuestion,
    Serving,
    Quit,
}

pub type Shell = mpsc::UnboundedSender<ShellEvent>;

const QUIT_GRACE: Duration = Duration::from_secs(5);

pub struct Options {
    pub config: Config,

    pub base: Config,
    pub config_path: std::path::PathBuf,
    pub overlay: bool,
    pub web: bool,
}

struct Core {
    cfg: Config,

    base: Config,

    keys_tx: Option<mpsc::Sender<()>>,
    keys_wish: Option<tokio::sync::watch::Sender<portal::Wish>>,
    config_path: std::path::PathBuf,
    hub: Hub,
    shell: Option<Shell>,
    router: Arc<Router>,
    transcript: Arc<Mutex<Transcript>>,
    portal: Option<portal::Portal>,
    url: Option<String>,
    asking: Option<JoinHandle<()>>,

    ask_gen: Arc<AtomicU64>,

    shots: Arc<Mutex<shots::ShotStack>>,
    probing: Arc<AtomicBool>,
    rag: Arc<crate::rag::Store>,

    session_from: Duration,
    audio: Option<AudioGuard>,
    feed: Feed,

    stt_threads: Vec<std::thread::JoinHandle<()>>,

    warming: Option<JoinHandle<()>>,

    warmed: Option<(String, String)>,

    windows: Arc<Mutex<std::collections::HashMap<String, usize>>>,

    ollama: crate::local::Server,

    paused: bool,
}

pub fn warmup_enabled() -> bool {
    match std::env::var("LMA_WARMUP").as_deref() {
        Ok("1") | Ok("true") | Ok("on") => true,
        Ok("0") | Ok("false") | Ok("off") | Ok("") => false,
        _ => !cfg!(debug_assertions),
    }
}

pub async fn core(
    opts: Options,
    hub: Hub,
    shell: Option<Shell>,
    (cmd_tx, mut cmd_rx): (mpsc::Sender<Command>, mpsc::Receiver<Command>),
    mut settings_rx: mpsc::Receiver<Settings>,
) -> anyhow::Result<()> {
    let mut cfg = opts.config;
    cfg.llm.docs = crate::context::load_for(&cfg.llm.profile);
    let base = opts.base;
    let config_path = opts.config_path;
    hub.set_hotkeys(configured_labels(&cfg.hotkeys));
    let sock = control::socket_path()?;
    let listener = control::bind(&sock).await?;
    let (req_tx, mut req_rx) = mpsc::channel::<control::Request>(16);
    let mut serving = control::Serving::start(listener, &sock, req_tx);
    if let Some(shell) = &shell {
        let _ = shell.send(ShellEvent::Serving);
    }

    let vars: Vec<String> =
        cfg.llm.providers.iter().filter_map(|p| p.api_key_env.clone()).collect();
    if !vars.is_empty() {
        tokio::spawn(async move { crate::keys::load(&vars, Duration::from_secs(5)).await });
    }
    let router = Arc::new(Router::new(cfg.active_providers()?, Timeouts::default())?);

    let url = if opts.web && cfg.web.enabled {
        let ip = web::resolve_bind(&cfg.web.bind)?;
        let token = web::new_token();
        let tls = if cfg.web.tls {
            Some(web::load_or_create_tls(&Config::data_dir().join("tls"), ip)?)
        } else {
            None
        };
        let commands = Some(cmd_tx.clone());
        match web::serve(
            (ip, cfg.web.port).into(),
            hub.clone(),
            token.clone(),
            tls.as_ref(),
            commands,
        )
        .await
        {
            Ok(addr) => {
                let scheme = if tls.is_some() { "https" } else { "http" };
                let url = format!("{scheme}://{addr}/?t={token}");
                eprintln!("LMA page for a phone or tablet on this network:\n  {url}");
                if let Some(tls) = &tls {
                    eprintln!(
                        "  self-signed certificate; accept it once on the phone after checking\n  \
                         SHA-256 {}",
                        tls.fingerprint
                    );
                }
                Some(url)
            }
            Err(e) => {
                tracing::warn!("web page disabled: cannot bind {ip}:{}: {e}", cfg.web.port);
                None
            }
        }
    } else {
        None
    };

    let portal = if cfg.hotkeys.portal || cfg.llm.screenshot {
        if cfg.hotkeys.portal
            && cfg!(target_os = "linux")
            && let Err(e) = portal::ensure_desktop_file()
        {
            tracing::warn!("desktop file: {e:#}");
        }
        match portal::connect().await {
            Ok(conn) => Some(conn),
            Err(e) => {
                tracing::warn!("no session bus, portals disabled: {e:#}");
                None
            }
        }
    } else {
        None
    };
    #[cfg(target_os = "macos")]
    if cfg.llm.screenshot && portal::grant_screenshot().await.is_err() {
        hub.access_note(portal::NOTE_NO_SCREEN);
    }
    let mut keys_tx = None;
    let mut keys_wish = None;
    if cfg.hotkeys.portal
        && cfg!(target_os = "linux")
        && let Some(conn) = portal.clone()
    {
        let first = portal::Wish { shortcuts: all_shortcuts(&cfg.hotkeys), suspended: false };
        let (wish_tx, wish_rx) = tokio::sync::watch::channel(first);
        keys_wish = Some(wish_tx);
        let tx = cmd_tx.clone();
        let labels = hub.clone();
        let (configure_tx, configure_rx) = mpsc::channel(1);
        keys_tx = Some(configure_tx);
        let keys_cfg = cfg.clone();
        tokio::spawn(async move {
            let notes = labels.clone();
            let failed = labels.clone();
            let desktop = crate::desktop::Desktop::current();
            let gnome = desktop == crate::desktop::Desktop::Gnome;
            let ours = keys_cfg.clone();
            let dropped = AtomicBool::new(false);
            let bound = move |map: BTreeMap<String, String>| {
                if gnome && !map.is_empty() && !dropped.swap(true, Ordering::Relaxed) {
                    let ours = ours.clone();
                    tokio::task::spawn_blocking(move || drop_gnome_fallback(&ours));
                }
                labels.set_hotkeys(map)
            };
            let (waiting_note, denied_note, failed_note) = hotkey_notes(desktop);
            let waiting = move |on: bool| notes.hotkeys_note(on.then_some(waiting_note));
            let Err(e) =
                portal::run_shortcuts(conn, bound, waiting, tx, configure_rx, wish_rx).await
            else {
                return;
            };
            if gnome && portal::missing(&e) {
                let hub = failed.clone();
                match tokio::task::spawn_blocking(move || gnome_fallback(&keys_cfg, hub)).await {
                    Ok(Ok(())) => {
                        tracing::info!("no global shortcuts portal: hotkeys set in GNOME settings");
                        return;
                    }
                    Ok(Err(fallback)) => tracing::warn!("GNOME shortcuts: {fallback:#}"),
                    Err(fallback) => tracing::warn!("GNOME shortcuts: {fallback}"),
                }
            }
            tracing::warn!(
                "global shortcuts unavailable ({e:#}); bind a desktop shortcut to `lma ask`"
            );
            let note = if portal::denied(&e) { denied_note } else { failed_note };
            failed.hotkeys_note(Some(note));
        });
    }

    #[cfg(any(windows, target_os = "macos"))]
    if cfg.hotkeys.portal {
        let first = portal::Wish { shortcuts: all_shortcuts(&cfg.hotkeys), suspended: false };
        let (wish_tx, wish_rx) = tokio::sync::watch::channel(first);
        keys_wish = Some(wish_tx);
        let tx = cmd_tx.clone();
        let labels = hub.clone();
        tokio::spawn(async move {
            if let Err(e) = crate::winkeys::run(wish_rx, tx, labels.clone()).await {
                tracing::warn!("global hotkeys unavailable: {e:#}");
                labels.set_hotkeys(std::collections::BTreeMap::new());
                labels.hotkeys_note(Some(crate::winkeys::HOTKEYS_PARTLY));
            }
        });
    }

    if !cfg.hotkeys.portal && cfg.hotkeys.watch_gnome {
        let labels = hub.clone();
        crate::gnome_keys::watch(cfg.hotkeys.clone(), move |map| labels.set_hotkeys(map));
    }

    let transcript = Arc::new(Mutex::new(Transcript::default()));
    let (audio_err_tx, mut audio_err_rx) = mpsc::channel::<String>(4);
    let prints = Arc::new(Mutex::new(crate::voices::Prints::new(crate::voices::THRESHOLD)));

    if let Some((root, model)) = local_model(&cfg)
        && let Err(e) = crate::local::unload(&root, &model).await
    {
        tracing::debug!(%model, "local model not unloaded: {e:#}");
    }
    crate::local::set_exit_targets(
        cfg.active_providers()
            .unwrap_or_default()
            .into_iter()
            .filter(crate::local::is_ollama)
            .filter_map(|p| Some((crate::local::api_root(&p)?, p.model)))
            .collect(),
    );
    let (lanes, heard_rx, stt_threads) = start_recognisers(&cfg.stt, &hub, &prints, Vec::new())?;
    let feed = Feed {
        hub: hub.clone(),
        transcript: transcript.clone(),
        errors: audio_err_tx,
        commands: cmd_tx.clone(),
        started: Instant::now(),
        auto: Arc::new(AtomicBool::new(false)),
        show_drafts: Arc::new(AtomicBool::new(cfg.stt.show_drafts)),
        next_id: Arc::new(AtomicU64::new(0)),
        last_id: Arc::new(AtomicU64::new(0)),
        prints,
        lanes,
        journal: Arc::new(Mutex::new(start_journal(&cfg.session, Duration::ZERO))),
    };
    tokio::spawn(take_heard(heard_rx, feed.listener()));
    hub.set_auto(false, auto_available(&cfg));

    let mut stop = Stop::new()?;
    let audio: Option<AudioGuard> = None;
    hub.recording(false);

    let mut core = Core {
        cfg,
        base,
        keys_tx,
        keys_wish,
        config_path,
        hub,
        shell,
        router,
        transcript,
        portal,
        url,
        asking: None,
        ask_gen: Arc::new(AtomicU64::new(0)),
        shots: Arc::default(),
        probing: Arc::default(),
        rag: Arc::default(),
        session_from: Duration::ZERO,
        audio,
        feed,
        stt_threads,
        warming: None,
        warmed: None,
        windows: Arc::default(),
        ollama: crate::local::Server::start(),
        paused: false,
    };
    core.warm_local();

    if warmup_enabled() {
        let hub = core.hub.clone();
        let loaded = core.feed.lanes.left.loaded.clone();
        let local = local_model(&core.cfg);
        let server = core.ollama.clone();
        let lease = server.lease();
        let missing = crate::setup::missing_for(&core.cfg.stt);
        let cloud: Vec<crate::llm::ProviderConfig> = core
            .cfg
            .active_providers()
            .unwrap_or_default()
            .into_iter()
            .filter(|p| !crate::local::is_ollama(p))
            .collect();
        tokio::spawn(async move {
            tracing::info!("startup: begin");
            hub.boot("Проверка окружения", 4);
            let cpus = std::thread::available_parallelism().map_or(0, |n| n.get());
            tracing::info!(
                os = std::env::consts::OS,
                arch = std::env::consts::ARCH,
                cpus,
                "startup: environment"
            );
            if !missing.is_empty() {
                tracing::warn!(?missing, "startup: speech models are not installed");
            }
            tokio::time::sleep(Duration::from_millis(350)).await;

            let mut pct: u8 = 10;
            hub.boot("Загрузка распознавания речи", pct);
            tracing::info!("startup: loading speech recognition");
            let began = Instant::now();
            while !loaded.load(Ordering::SeqCst) {
                tokio::time::sleep(Duration::from_millis(250)).await;
                pct = pct.saturating_add(2).min(60);
                hub.boot("Загрузка распознавания речи", pct);
                if began.elapsed() > Duration::from_secs(60) {
                    break;
                }
            }
            tracing::info!(
                secs = began.elapsed().as_secs_f32(),
                "startup: speech recognition ready"
            );

            hub.boot("Подготовка модели ответов", 72);
            if let Some((root, model)) = local {
                tracing::info!(%model, "startup: preparing answer model");
                let t = Instant::now();
                let fut = async {
                    server.ensure_leased(lease, &root).await?;
                    crate::local::warm(&root, &model).await
                };
                tokio::pin!(fut);
                let mut p: u8 = 72;
                loop {
                    tokio::select! {
                        r = &mut fut => {
                            match r {
                                Ok(()) => tracing::info!(%model, secs = t.elapsed().as_secs_f32(), "startup: answer model ready"),
                                Err(e) => tracing::warn!(%model, "startup: answer model not ready: {e:#}"),
                            }
                            break;
                        }
                        () = tokio::time::sleep(Duration::from_millis(400)) => {
                            p = p.saturating_add(1).min(96);
                            hub.boot("Подготовка модели ответов", p);
                        }
                    }
                }
            }

            if !cloud.is_empty() {
                hub.boot("Проверка облачных моделей", 88);
                tracing::info!(providers = cloud.len(), "startup: checking cloud providers");
                for p in &cloud {
                    match crate::llm::check_connection(p).await {
                        Ok(()) => {
                            tracing::info!(provider = %p.name, "startup: cloud provider reachable")
                        }
                        Err(e) => {
                            tracing::warn!(provider = %p.name, "startup: cloud provider unreachable: {e}")
                        }
                    }
                }
            }

            hub.boot("Готово", 100);
            tokio::time::sleep(Duration::from_millis(550)).await;
            hub.boot_done();
            tracing::info!("startup: ready");
        });
    }

    if !crate::setup::missing_for(&core.cfg.stt).is_empty() {
        core.hub.notice(Some(
            "speech models are missing: Settings, Setup downloads them (or `lma setup`)",
        ));
        let _ = core.to_shell(ShellEvent::OpenSetup);
    }
    core.hub.status("listening");

    loop {
        tokio::select! {
            Some((cmd, reply)) = req_rx.recv() => {
                let quit = cmd == Command::Quit;
                let text = if core.paused && !quit {
                    "ok ignored while rebinding".into()
                } else {
                    core.handle(cmd)
                };
                let _ = reply.send(text);
                if quit { break; }
            }
            Some(cmd) = cmd_rx.recv() => {
                let quit = cmd == Command::Quit;
                core.handle(cmd);
                if quit { break; }
            }
            Some(s) = settings_rx.recv() => core.apply_settings(&s),
            Some(err) = audio_err_rx.recv() => {
                tracing::error!("{err}");

                if core.audio.take().is_some() {
                    core.hub.recording(false);
                }
                core.hub.notice(Some(&err));
            }
            _ = stop.recv() => break,
        }
    }
    serving.close();
    if let Some(h) = core.asking.take() {
        h.abort();
    }
    if let Some(h) = core.warming.take() {
        h.abort();
    }

    if let Some(j) = core.feed.journal.lock().expect("journal lock").take() {
        j.finish();
    }
    drop(core.audio.take());
    tokio::task::block_in_place(|| core.ollama.stop());
    let _ = core.to_shell(ShellEvent::Quit);
    tracing::info!("shutting down");
    Ok(())
}

const SUMMARY_RU: &str = "Подведи итог всего созвона только по его транскрипту, ничего не \
добавляя: о чём говорили, что решили, что осталось открытым, кто что делает дальше. Если это было \
собеседование: какие вопросы задали, как я ответил и что можно было ответить лучше.";
const SUMMARY_EN: &str = "Sum up the whole meeting from its transcript alone, adding nothing: \
what it was about, what was decided, what is still open, who does what next. If it was an \
interview: the questions asked, how I answered and what I could have answered better.";

fn start_journal(
    cfg: &crate::config::SessionConfig,
    from: Duration,
) -> Option<crate::session::Journal> {
    if !cfg.save {
        return None;
    }
    match crate::session::Journal::start(&crate::session::root(), cfg.sound, from) {
        Ok(j) => {
            tracing::info!(dir = %j.dir().display(), "session record");
            Some(j)
        }
        Err(e) => {
            tracing::warn!("no session record: {e}");
            None
        }
    }
}

struct AudioGuard {
    _capture: Capture,

    flush: mpsc::Sender<oneshot::Sender<()>>,
}

const ZOOM_STEP: f32 = 0.1;
const OPACITY_STEP: f32 = 0.1;
const MOVE_STEP: i32 = 20;
const WIDTH_STEP: i32 = 20;

fn open_settings(path: &std::path::Path) -> String {
    if !path.exists() {
        return format!("err no config file at {}; run `lma init-config`", path.display());
    }
    match std::process::Command::new("xdg-open")
        .arg(path)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()
    {
        Ok(_) => "ok settings".into(),
        Err(e) => format!("err xdg-open: {e}"),
    }
}

fn configured_labels(h: &crate::config::HotkeyConfig) -> BTreeMap<String, String> {
    shortcuts(h)
        .into_iter()
        .map(|s| (s.id.to_owned(), crate::i18n::accel_label(&s.trigger)))
        .collect()
}

const HOTKEYS_WAITING: &str =
    "Хоткеи ждут подтверждения: найдите окно GNOME «Добавить сочетания клавиш» через Super";
const HOTKEYS_DENIED: &str =
    "Хоткеи не привязаны: окно GNOME отклонено, перезапустите приложение и нажмите «Добавить»";
const HOTKEYS_FAILED: &str = "Хоткеи не работают: портал GNOME их не держит, подробности в журнале";
const HOTKEYS_WAITING_ANY: &str =
    "Хоткеи ждут подтверждения: найдите окно запроса сочетаний клавиш";
const HOTKEYS_DENIED_ANY: &str =
    "Хоткеи не привязаны: запрос сочетаний отклонён, перезапустите приложение и подтвердите его";
const HOTKEYS_FAILED_ANY: &str =
    "Хоткеи не работают: портал рабочего стола их не держит, подробности в журнале";

fn gnome_fallback(cfg: &Config, hub: Hub) -> anyhow::Result<()> {
    crate::gnome_keys::refresh(cfg)?;
    hub.set_hotkeys(crate::gnome_keys::labels(&cfg.hotkeys));
    crate::gnome_keys::watch(cfg.hotkeys.clone(), move |map| hub.set_hotkeys(map));
    Ok(())
}

fn drop_gnome_fallback(cfg: &Config) {
    if !crate::gnome_keys::installed() {
        return;
    }
    match crate::gnome_keys::clear(cfg) {
        Ok(n) => tracing::info!("the portal holds the hotkeys: removed {n} GNOME shortcut(s)"),
        Err(e) => tracing::warn!("GNOME shortcuts left in place: {e:#}"),
    }
}

fn hotkey_notes(desktop: crate::desktop::Desktop) -> (&'static str, &'static str, &'static str) {
    if desktop == crate::desktop::Desktop::Gnome {
        (HOTKEYS_WAITING, HOTKEYS_DENIED, HOTKEYS_FAILED)
    } else {
        (HOTKEYS_WAITING_ANY, HOTKEYS_DENIED_ANY, HOTKEYS_FAILED_ANY)
    }
}
const NOTHING_SAID: &str = "nothing was said yet: no summary";
const LOCAL_UNAVAILABLE: &str = "local model unavailable";

pub(crate) fn shortcuts(h: &crate::config::HotkeyConfig) -> Vec<portal::Shortcut> {
    all_shortcuts(h).into_iter().filter(|s| !s.trigger.is_empty()).collect()
}

pub(crate) fn all_shortcuts(h: &crate::config::HotkeyConfig) -> Vec<portal::Shortcut> {
    let s = |id, description, trigger: &String, command| portal::Shortcut {
        id,
        description,
        trigger: trigger.clone(),
        command,
    };
    [
        s("ask", "Hint: answer the question just asked", &h.ask, Command::Ask),
        s("solve", "Solve the task on the screen", &h.solve, Command::Solve),
        s("add_shot", "Add the current screen to the Solve stack", &h.add_shot, Command::AddShot),
        s("clear_shots", "Drop the staged screenshots", &h.clear_shots, Command::ClearShots),
        s("toggle", "Show or hide the overlay", &h.toggle, Command::Toggle),
        s("focus", "Make the overlay clickable, or click-through again", &h.focus, Command::Focus),
        s(
            "read_mode",
            "Switch the reading mode: normal, narrow column, prompter",
            &h.read_mode,
            Command::ReadMode,
        ),
        s("record", "Pause or resume listening", &h.record, Command::Record),
        s("clear", "Start a new conversation", &h.clear, Command::Clear),
        s("zoom_in", "Make the overlay bigger", &h.zoom_in, Command::ZoomIn),
        s("zoom_out", "Make the overlay smaller", &h.zoom_out, Command::ZoomOut),
        s("opacity_up", "Make the overlay more opaque", &h.opacity_up, Command::OpacityUp),
        s(
            "opacity_down",
            "Make the overlay more transparent",
            &h.opacity_down,
            Command::OpacityDown,
        ),
        s("settings", "Open the settings", &h.settings, Command::Settings),
        s("move_left", "Move the overlay left", &h.move_left, Command::MoveLeft),
        s("move_right", "Move the overlay right", &h.move_right, Command::MoveRight),
        s("move_up", "Move the overlay up", &h.move_up, Command::MoveUp),
        s("move_down", "Move the overlay down", &h.move_down, Command::MoveDown),
        s("wider", "Make the overlay wider", &h.wider, Command::Wider),
        s("narrower", "Make the overlay narrower", &h.narrower, Command::Narrower),
        s(
            "monitor_next",
            "Move the overlay to the next monitor",
            &h.monitor_next,
            Command::MonitorNext,
        ),
        s("question", "Type a question to the model", &h.question, Command::OpenQuestion),
    ]
    .into()
}

fn auto_available(cfg: &Config) -> bool {
    cfg.stt.engine != "placeholder"
}

async fn focus_docs(
    rag: &crate::rag::Store,
    llm: &mut crate::config::LlmConfig,
    transcript: &Mutex<crate::transcript::Transcript>,
    budget_docs: usize,
    typed: Option<&str>,
    answered: &[String],
) {
    if !llm.rag || llm.embed_model.trim().is_empty() || budget_docs == 0 {
        return;
    }
    let Some(root) = llm
        .providers
        .iter()
        .find(|p| crate::local::is_ollama(p))
        .and_then(crate::local::api_root)
    else {
        return;
    };
    let query = match typed {
        Some(q) => q.to_owned(),
        None => {
            let tr = transcript.lock().expect("transcript lock");
            tr.last_question_windowed(
                u64::from(llm.hint_window_secs),
                llm.hint_window_min_segments,
            )
            .filter(|q| still_open(&tr, q, answered))
            .map(str::to_owned)
            .unwrap_or_else(|| tr.last_words(8))
        }
    };
    if query.trim().is_empty() {
        return;
    }
    let model = llm.embed_model.clone();
    let cv = llm.docs.cv.clone();
    let client = llm.docs.client.clone();
    let cv_big = cv.chars().count() > budget_docs;
    let client_big = client.chars().count() > budget_docs;
    if !cv_big && !client_big {
        return;
    }
    let Some(qvec) = crate::rag::embed(&root, &model, std::slice::from_ref(&query))
        .await
        .ok()
        .and_then(|v| v.into_iter().next())
    else {
        return;
    };
    if cv_big
        && let Some(e) = rag.embedded(&root, &model, &cv, crate::rag::CHUNK_CHARS).await
    {
        let r = crate::rag::rank(&e, &qvec, budget_docs);
        if !r.is_empty() {
            llm.docs.cv = r;
        }
    }
    if client_big
        && let Some(e) = rag.embedded(&root, &model, &client, crate::rag::CHUNK_CHARS).await
    {
        let r = crate::rag::rank(&e, &qvec, budget_docs);
        if !r.is_empty() {
            llm.docs.client = r;
        }
    }
}

fn start_audio(cfg: &Config, feed: Feed) -> anyhow::Result<AudioGuard> {
    let src = cfg.audio.source;
    let plan = Plan::Streams { mic: src != AudioSource::System, system: src != AudioSource::Mic };
    let (tx, rx) = mpsc::channel::<Block>(256);
    let capture = Capture::start(plan, tx, feed.errors.clone())?;
    let (flush, flush_rx) = mpsc::channel(2);
    let cut = || Cutter::new(cfg.stt.silence_dbfs, crate::stt::vad_path(&cfg.stt).as_deref());
    let cutters = (cut(), cut());
    tracing::info!(silero = cutters.0.is_silero(), "speech cutting");
    tokio::spawn(pipeline(rx, flush_rx, true, cutters, feed));
    Ok(AudioGuard { _capture: capture, flush })
}

impl Core {
    fn do_clear(&mut self, full: bool) -> String {
        if let Some(h) = self.asking.take() {
            h.abort();
        }
        self.ask_gen.fetch_add(1, Ordering::SeqCst);
        self.shots.lock().expect("shots lock").clear();
        self.hub.staged(0);
        if full {
            self.hub.reset_all();
        } else {
            self.hub.new_conversation();
        }
        self.hub.status(self.idle_status());
        self.restart_journal();
        "ok".into()
    }

    fn handle(&mut self, cmd: Command) -> String {
        match cmd {
            Command::Ask => {
                self.ask(AskKind::Hint);
                "ok asking".into()
            }
            Command::Solve => {
                self.ask(AskKind::Solve);
                "ok solving".into()
            }
            Command::SolveText(text) => {
                self.ask_typed(AskKind::Solve, Some(text), true);
                "ok solving".into()
            }
            Command::AddShot => {
                self.add_shot();
                "ok shot".into()
            }
            Command::ClearShots => {
                self.shots.lock().expect("shots lock").clear();
                self.hub.staged(0);
                "ok cleared".into()
            }
            Command::StealthTest => {
                self.stealth_test();
                "ok stealth-test".into()
            }
            Command::Question(text) => {
                self.ask_typed(
                    AskKind::Hint,
                    Some(text),
                    kind_may_shoot(AskKind::Hint, &self.cfg.llm),
                );
                "ok asking".into()
            }
            Command::PageQuestion(text) => {
                self.ask_typed(AskKind::Hint, Some(text), false);
                "ok asking".into()
            }
            Command::OpenQuestion => match &self.shell {
                Some(_) => self.to_shell(ShellEvent::OpenQuestion),
                None => "err no overlay to type in; use `lma question <text>`".into(),
            },
            Command::Toggle => self.to_shell(ShellEvent::Toggle),
            Command::Focus => self.to_shell(ShellEvent::Focus),
            Command::Record => self.toggle_recording(),
            Command::Auto => {
                if !auto_available(&self.cfg) {
                    return "err auto needs speech recognition; stt.engine is a placeholder".into();
                }
                let on = !self.feed.auto.fetch_xor(true, Ordering::Relaxed);
                self.hub.set_auto(on, true);
                format!("ok auto {}", if on { "on" } else { "off" })
            }
            Command::Dismiss => {
                if let Some(h) = self.asking.take() {
                    h.abort();
                }
                self.hub.drop_current();
                "ok".into()
            }
            Command::Clear => self.do_clear(false),
            Command::ClearAll => self.do_clear(true),
            Command::Summary => {
                let said = self
                    .transcript
                    .lock()
                    .expect("transcript lock")
                    .render_since(64, self.session_from);
                if said.trim().is_empty() {
                    self.hub.notice(Some(NOTHING_SAID));
                    return format!("err {NOTHING_SAID}");
                }
                let words = self.transcript.lock().expect("transcript lock").last_words(30);
                let ask =
                    if language_of(&words) == Some("English") { SUMMARY_EN } else { SUMMARY_RU };
                self.ask_typed(AskKind::Hint, Some(ask.into()), false);
                "ok summing up".into()
            }
            Command::ReloadSpeech => {
                self.unload_local();
                self.restart_recogniser();
                self.warm_local();
                "ok".into()
            }
            Command::ZoomIn => self.to_shell(ShellEvent::Zoom(ZOOM_STEP)),
            Command::ZoomOut => self.to_shell(ShellEvent::Zoom(-ZOOM_STEP)),
            Command::OpacityUp => self.to_shell(ShellEvent::Opacity(OPACITY_STEP)),
            Command::OpacityDown => self.to_shell(ShellEvent::Opacity(-OPACITY_STEP)),
            Command::MoveLeft => self.to_shell(ShellEvent::MoveOverlay(-MOVE_STEP, 0)),
            Command::MoveRight => self.to_shell(ShellEvent::MoveOverlay(MOVE_STEP, 0)),
            Command::MoveUp => self.to_shell(ShellEvent::MoveOverlay(0, -MOVE_STEP)),
            Command::MoveDown => self.to_shell(ShellEvent::MoveOverlay(0, MOVE_STEP)),
            Command::Wider => self.to_shell(ShellEvent::ResizeOverlay(WIDTH_STEP)),
            Command::Narrower => self.to_shell(ShellEvent::ResizeOverlay(-WIDTH_STEP)),
            Command::MonitorNext => self.to_shell(ShellEvent::NextMonitor),
            Command::Settings => match &self.shell {
                Some(_) => self.to_shell(ShellEvent::OpenSettings),
                None => open_settings(&self.config_path),
            },
            Command::ConfigureKeys => match &self.keys_tx {
                Some(tx) => {
                    let _ = tx.try_send(());
                    "ok".into()
                }
                None => "err global shortcuts are off ([hotkeys] portal = false)".into(),
            },
            Command::SuppressInput(on) => {
                self.paused = on;
                if let Some(wish) = &self.keys_wish {
                    wish.send_modify(|w| w.suspended = on);
                }
                "ok".into()
            }
            Command::ResetView => self.to_shell(ShellEvent::ResetView),
            Command::ReadMode => self.to_shell(ShellEvent::ReadMode),
            Command::Url => self.url.clone().unwrap_or_else(|| "err web page is off".into()),
            Command::Status => {
                let s = self.hub.snapshot();
                let n = self.transcript.lock().expect("transcript lock").len();
                format!(
                    "ok {}; recording: {}; {n} segments; answering: {}; providers: {}",
                    s.status,
                    s.recording,
                    s.answering,
                    self.cfg
                        .ordered_providers()
                        .map(|p| p.iter().map(|p| p.name.clone()).collect::<Vec<_>>().join(", "))
                        .unwrap_or_default()
                )
            }
            Command::Quit => {
                if let Some(shell) = self.shell.clone() {
                    tokio::spawn(async move {
                        tokio::time::sleep(QUIT_GRACE).await;
                        let _ = shell.send(ShellEvent::Quit);
                    });
                }
                "ok bye".into()
            }
        }
    }

    fn apply_settings(&mut self, s: &Settings) {
        let cfg = match s.merged(&self.base) {
            Ok(mut cfg) => {
                cfg.llm.docs = crate::context::load_for(&cfg.llm.profile);
                cfg
            }
            Err(e) => {
                tracing::warn!("settings not applied: {e:#}");

                self.cfg.llm.docs = crate::context::load_for(&self.cfg.llm.profile);
                return;
            }
        };
        let route = |c: &Config| {
            c.active_providers()
                .map(|p| p.iter().map(|p| (p.name.clone(), p.model.clone())).collect::<Vec<_>>())
                .ok()
        };
        let new_route = route(&cfg) != route(&self.cfg);
        if new_route {
            match cfg.active_providers().and_then(|p| Router::new(p, Timeouts::default())) {
                Ok(router) => self.router = Arc::new(router),
                Err(e) => tracing::warn!("providers not changed: {e:#}"),
            }
        }
        if cfg.stt.engine != self.cfg.stt.engine {
            let available = auto_available(&cfg);
            if !available {
                self.feed.auto.store(false, Ordering::Relaxed);
            }
            self.hub.set_auto(available && self.feed.auto.load(Ordering::Relaxed), available);
        }
        self.feed.show_drafts.store(cfg.stt.show_drafts, Ordering::Relaxed);
        let stt = |c: &Config| {
            (
                c.stt.engine.clone(),
                c.stt.language.clone(),
                c.stt.dictionaries.clone(),
                c.stt.words.clone(),
                c.stt.draft_model.clone(),
            )
        };
        let new_stt = stt(&cfg) != stt(&self.cfg);
        let new_source = cfg.audio.source != self.cfg.audio.source;
        let session = |c: &Config| (c.session.save, c.session.sound);
        let new_session = session(&cfg) != session(&self.cfg);
        let triggers = |c: &Config| {
            all_shortcuts(&c.hotkeys).into_iter().map(|s| s.trigger).collect::<Vec<_>>()
        };
        if triggers(&cfg) != triggers(&self.cfg)
            && let Some(wish) = &self.keys_wish
        {
            wish.send_modify(|w| w.shortcuts = all_shortcuts(&cfg.hotkeys));
        }
        self.cfg = cfg;
        #[cfg(target_os = "macos")]
        if !self.cfg.llm.screenshot {
            self.hub.clear_access_note(portal::NOTE_NO_SCREEN);
        }

        if new_session {
            self.restart_journal();
        }
        if new_stt {
            self.unload_local();
            self.restart_recogniser();
            self.warm_local();
        } else {
            self.warm_local();
            if new_source && self.audio.is_some() {
                self.restart_capture();
            }
        }
    }

    fn restart_recogniser(&mut self) {
        self.hub.notice(None);
        let old = std::mem::take(&mut self.stt_threads);
        let (lanes, heard_rx, threads) =
            match start_recognisers(&self.cfg.stt, &self.hub, &self.feed.prints, old) {
                Ok(started) => started,
                Err(e) => {
                    tracing::error!("speech recognition: {e:#}");
                    return;
                }
            };

        self.feed.lanes = lanes;
        self.stt_threads = threads;
        tokio::spawn(take_heard(heard_rx, self.feed.listener()));
        if self.audio.is_some() {
            self.restart_capture();
        }
    }

    fn warm_local(&mut self) {
        const AGAIN: Duration = Duration::from_secs(240);
        self.learn_windows();
        let next = local_model(&self.cfg);
        if next != self.warmed {
            self.unload_local();
        } else if let Some(h) = self.warming.take() {
            h.abort();
        }
        let standby = || {
            let p = self.cfg.active_providers().ok()?.into_iter().find(crate::local::is_ollama)?;
            crate::local::api_root(&p)
        };
        let (root, model) = match next {
            Some((root, model)) => (root, Some(model)),
            None => match standby() {
                Some(root) => (root, None),
                None => {
                    self.hub.clear_notice_if(|n| n.starts_with(LOCAL_UNAVAILABLE));
                    self.ollama.release();
                    return;
                }
            },
        };
        self.warmed = model.as_ref().map(|m| (root.clone(), m.clone()));
        let loaded = self.feed.lanes.left.loaded.clone();
        let windows = self.windows.clone();
        let server = self.ollama.clone();
        let lease = server.lease();
        let hub = self.hub.clone();
        self.warming = Some(tokio::spawn(async move {
            while !loaded.load(Ordering::SeqCst) {
                tokio::time::sleep(Duration::from_millis(300)).await;
            }
            loop {
                match server.ensure_leased(lease, &root).await {
                    Ok(true) => {
                        tracing::info!(%root, "started ollama serve");
                        hub.clear_notice_if(|n| n.starts_with(LOCAL_UNAVAILABLE));
                    }
                    Ok(false) => hub.clear_notice_if(|n| n.starts_with(LOCAL_UNAVAILABLE)),
                    Err(e) => {
                        tracing::warn!("{LOCAL_UNAVAILABLE}: {e:#}");
                        if model.is_some() {
                            hub.notice(Some(&format!("{LOCAL_UNAVAILABLE}: {e:#}")));
                        } else {
                            hub.clear_notice_if(|n| n.starts_with(LOCAL_UNAVAILABLE));
                        }
                        tokio::time::sleep(AGAIN).await;
                        continue;
                    }
                }
                let Some(model) = &model else {
                    tokio::time::sleep(AGAIN).await;
                    continue;
                };
                match crate::local::warm(&root, model).await {
                    Ok(()) => {
                        let tokens = crate::local::window(&root, model).await;
                        tracing::info!(%model, ?tokens, "local model loaded");
                        if let Some(t) = tokens {
                            windows.lock().expect("windows lock").insert(model.clone(), t);
                        }
                    }
                    Err(e) => tracing::warn!(%model, "local model not loaded: {e:#}"),
                }
                tokio::time::sleep(AGAIN).await;
            }
        }));
    }

    fn learn_windows(&self) {
        let local: Vec<(String, String)> = self
            .cfg
            .active_providers()
            .unwrap_or_default()
            .into_iter()
            .filter(crate::local::is_ollama)
            .filter_map(|p| Some((crate::local::api_root(&p)?, p.model)))
            .collect();
        let windows = self.windows.clone();
        tokio::spawn(async move {
            for (root, model) in local {
                if windows.lock().expect("windows lock").contains_key(&model) {
                    continue;
                }

                let n = crate::local::configured_window(&root, &model).await;
                windows.lock().expect("windows lock").entry(model).or_insert(n);
            }
        });
    }

    fn unload_local(&mut self) {
        if let Some(h) = self.warming.take() {
            h.abort();
        }
        let Some((root, model)) = self.warmed.take() else { return };
        let gone = tokio::task::block_in_place(|| {
            tokio::runtime::Handle::current().block_on(crate::local::unload(&root, &model))
        });
        if let Err(e) = gone {
            tracing::warn!(%model, "local model not unloaded: {e:#}");
        }
    }

    fn restart_capture(&mut self) {
        self.audio = None;
        match start_audio(&self.cfg, self.feed.clone()) {
            Ok(guard) => self.audio = Some(guard),
            Err(e) => {
                self.hub.recording(false);
                self.hub.notice(Some(&format!("cannot restart capture: {e:#}")));
            }
        }
    }

    fn idle_status(&self) -> &'static str {
        if self.audio.is_some() { "listening" } else { "paused" }
    }

    fn to_shell(&self, event: ShellEvent) -> String {
        match &self.shell {
            Some(shell) => {
                let _ = shell.send(event);
                "ok".into()
            }
            None => "err overlay is off".into(),
        }
    }

    fn toggle_recording(&mut self) -> String {
        let answering = self.hub.snapshot().answering;
        if self.audio.take().is_some() {
            self.hub.recording(false);
            if !answering {
                self.hub.status("paused");
            }
            return "ok paused".into();
        }
        match start_audio(&self.cfg, self.feed.clone()) {
            Ok(guard) => {
                self.audio = Some(guard);
                self.hub.recording(true);
                self.hub.notice(None);
                if !answering {
                    self.hub.status("listening");
                }
                "ok recording".into()
            }
            Err(e) => {
                let msg = format!("cannot resume capture: {e:#}");
                self.hub.notice(Some(&msg));
                format!("err {msg}")
            }
        }
    }

    fn restart_journal(&mut self) {
        self.ask_gen.fetch_add(1, Ordering::SeqCst);
        self.session_from = self.feed.started.elapsed();
        let mut journal = self.feed.journal.lock().expect("journal lock");
        if let Some(j) = journal.take() {
            j.finish();
        }
        *journal = start_journal(&self.cfg.session, self.session_from);
    }

    fn ask(&mut self, kind: AskKind) {
        self.ask_typed(kind, None, kind_may_shoot(kind, &self.cfg.llm));
    }

    fn stealth_test(&mut self) {
        let Some(portal) = self.portal.clone() else {
            self.hub.stealth(None);
            return;
        };
        if self.probing.swap(true, Ordering::SeqCst) {
            return;
        }
        let shell = self.shell.clone();
        let hub = self.hub.clone();
        let probing = self.probing.clone();
        tokio::spawn(async move {
            let frame = grab_screen(&portal, shell.as_ref(), 0, ask::Cover::ShowProbe).await;
            let verdict = frame.and_then(|png| {
                stealth::marker_pixels(&png, stealth::MARKER_RGB, stealth::MARKER_TOLERANCE)
                    .ok()
                    .map(stealth::leaked)
            });
            hub.stealth(verdict);
            probing.store(false, Ordering::SeqCst);
        });
    }

    fn add_shot(&mut self) {
        if !self.cfg.llm.screenshot || !self.router.wants_image() {
            return;
        }
        let Some(portal) = self.portal.clone() else {
            return;
        };
        let ui = self.shell.clone();
        let llm = self.cfg.llm.clone();
        let shots = self.shots.clone();
        let hub = self.hub.clone();
        let cap = self.cfg.llm.max_screenshots;
        tokio::spawn(async move {
            let edge = llm.max_image_edge;
            let grab = grab_screen(
                &portal,
                ui.as_ref(),
                edge,
                ask::Cover::hiding(llm.hide_overlay_on_shot),
            );
            if let Some(n) = shots::stage_after(&shots, grab, cap).await {
                hub.staged(n);
            }
        });
    }

    fn ask_typed(&mut self, kind: AskKind, typed: Option<String>, may_shoot: bool) {
        self.hub.clear_notice_if(|n| n == NOTHING_SAID);
        if let Some(h) = self.asking.take() {
            h.abort();
        }

        let find_question = kind == AskKind::Hint && typed.is_none() && auto_available(&self.cfg);
        let flush = self.audio.as_ref().map(|a| a.flush.clone());
        let left = self.feed.lanes.left.clone();
        let last_id = self.feed.last_id.clone();
        let hub = self.hub.clone();
        let router = self.router.clone();
        let transcript = self.transcript.clone();
        let ui = self.shell.clone();
        let portal = self.portal.clone();
        let shots = self.shots.clone();
        let rag = self.rag.clone();
        let mut llm = self.cfg.llm.clone();
        let (budget, fallback) = budgets(&self.cfg, &self.windows.lock().expect("windows lock"));
        let started = self.feed.started;
        let journal = self.feed.journal.clone();
        let summary = matches!(&typed, Some(q) if q == SUMMARY_RU || q == SUMMARY_EN);
        let from = self.session_from;

        let cut = Arc::new(AtomicBool::new(false));
        let cut_seen = cut.clone();
        let mine = self.ask_gen.fetch_add(1, Ordering::SeqCst) + 1;
        let live = self.ask_gen.clone();
        let current = move || live.load(Ordering::SeqCst) == mine;
        self.asking = Some(tokio::spawn(async move {
            let began = Instant::now();
            if !current() {
                return;
            }
            hub.status("asking");

            if let Some(flush) = flush {
                let (ack, done) = oneshot::channel();
                if flush.send(ack).await.is_ok() {
                    let _ = tokio::time::timeout(Duration::from_millis(500), done).await;
                }
            }
            let upto = last_id.load(Ordering::SeqCst);
            let answered = hub.snapshot().answered_questions();
            focus_docs(&rag, &mut llm, &transcript, budget.docs, typed.as_deref(), &answered).await;
            let will_shoot = may_shoot && llm.screenshot && router.wants_image();
            let staged = if use_staged(kind, router.wants_image()) {
                shots.lock().expect("shots lock").take()
            } else {
                Vec::new()
            };
            let has_staged = !staged.is_empty();
            if has_staged {
                hub.staged(0);
            }
            let shot = async {
                if has_staged {
                    return staged;
                }
                if !will_shoot {
                    return Vec::new();
                }
                match portal.as_ref() {
                    Some(conn) => grab_screen(
                        conn,
                        ui.as_ref(),
                        llm.max_image_edge,
                        ask::Cover::hiding(llm.hide_overlay_on_shot),
                    )
                    .await
                    .into_iter()
                    .collect(),
                    None => Vec::new(),
                }
            };
            let captured =
                settle_and_shot(settle(&left, upto, llm.wait_for, began + SETTLE_LIMIT), shot);
            let image = will_shoot || has_staged;
            let job = AskJob {
                kind,
                find_question,
                llm: &llm,
                started,
                upto,
                began,
                budget,
                fallback,
                image,
                typed,
                from,
                whole: summary,
                cut: cut_seen,
            };
            let result = answer(job, &hub, &router, &transcript, &left, captured, &current).await;

            let record = journal.lock().expect("journal lock");
            if !current() {
                return;
            }
            match result {
                Ok(()) => {
                    hub.answer_end();
                    let s = hub.snapshot();
                    if let Some(j) = record.as_ref() {
                        let title = match (kind, summary) {
                            (_, true) => "Summary",
                            (AskKind::Hint, _) => "Hint",
                            (AskKind::Solve, _) => "Solve",
                        };
                        let question = if summary { None } else { s.question.as_deref() };
                        j.hint(started.elapsed(), title, question, &s.answer);
                        if summary {
                            j.summary(&s.answer, cut.load(Ordering::Relaxed));
                        }
                    }
                }
                Err(e) => hub.error(&e.to_string()),
            }
            hub.status(if hub.snapshot().recording { "listening" } else { "paused" });
        }));
    }
}

#[cfg(unix)]
struct Stop {
    interrupt: tokio::signal::unix::Signal,
    terminate: tokio::signal::unix::Signal,
}

#[cfg(unix)]
impl Stop {
    fn new() -> std::io::Result<Self> {
        use tokio::signal::unix::{SignalKind, signal};
        Ok(Self {
            interrupt: signal(SignalKind::interrupt())?,
            terminate: signal(SignalKind::terminate())?,
        })
    }

    async fn recv(&mut self) {
        tokio::select! {
            _ = self.interrupt.recv() => {}
            _ = self.terminate.recv() => {}
        }
    }
}

#[cfg(not(unix))]
struct Stop;

#[cfg(not(unix))]
impl Stop {
    fn new() -> std::io::Result<Self> {
        Ok(Self)
    }

    async fn recv(&mut self) {
        let _ = tokio::signal::ctrl_c().await;
    }
}

mod ask;
pub mod llm_bench;
mod lanes;
mod shots;
mod stealth;
#[cfg(test)]
mod tests;

use ask::*;
#[cfg(any(not(target_os = "linux"), test))]
pub(crate) use ask::frame_png;
use lanes::*;

pub use ask::{Budget, local_model};
