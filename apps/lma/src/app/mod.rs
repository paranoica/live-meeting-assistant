//! Wires capture, transcription, the control surfaces and the LLM router together.

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use anyhow::Context;
use tokio::signal::unix::{SignalKind, signal};
use tokio::sync::{mpsc, oneshot};
use tokio::task::JoinHandle;

use crate::audio::{Block, Capture, Channel, Cutter, Plan, SAMPLE_RATE};
use crate::config::{AudioSource, Config, SttConfig, WaitFor};
use crate::control::{self, Command};
use crate::hub::{AskKind, Hub, Subtitle, Turn};
use crate::llm::{LlmEvent, Prompt, Router, Timeouts};
use crate::overlay::{self, Overlay, Proxy, UiEvent};
use crate::settings::Settings;
use crate::stt::Hear;
use crate::transcript::{Speaker, Transcript, looks_like_question};
use crate::{portal, web};

pub struct Options {
    /// The config file with the settings window's changes laid over.
    pub config: Config,
    /// The config file alone, which the settings window changes are laid over again.
    pub base: Config,
    pub config_path: std::path::PathBuf,
    pub overlay: bool,
    pub web: bool,
}

/// Runs until `lma quit`, SIGINT or SIGTERM. The overlay, when enabled, owns the main thread.
///
/// # Errors
/// Startup failures: another instance, no X display for the overlay, bad provider order.
pub fn run(opts: Options) -> anyhow::Result<()> {
    let rt = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(3)
        .enable_all()
        .thread_name("lma-rt")
        .build()?;
    let hub = Hub::new(opts.config.overlay.subtitle_lines.max(8));
    let (done_tx, done_rx) = oneshot::channel::<anyhow::Result<()>>();
    let (cmd_tx, cmd_rx) = mpsc::channel::<Command>(16);
    let (settings_tx, settings_rx) = mpsc::channel::<Settings>(4);

    let overlay_on = opts.overlay && opts.config.overlay.enabled;
    let overlay_cfg = opts.config.overlay.clone();
    let base_cfg = opts.base.clone();
    let settings_path = Settings::path(&opts.config_path);
    if overlay_on {
        let el = overlay::event_loop()?;
        let proxy = el.create_proxy();
        let notify = Mutex::new(proxy.clone());
        hub.set_notify(move |s| {
            let _ =
                notify.lock().expect("proxy lock").send_event(UiEvent::State(Box::new(s.clone())));
        });
        let core_proxy = proxy.clone();
        let ui_cmds = cmd_tx.clone();
        rt.spawn(async move {
            let result =
                core(opts, hub, Some(core_proxy.clone()), (cmd_tx, cmd_rx), settings_rx).await;
            let _ = core_proxy.send_event(UiEvent::Quit);
            let _ = done_tx.send(result);
        });
        let link = overlay::SettingsLink { base: base_cfg, path: settings_path, tx: settings_tx };
        let mut ui = Overlay::new(overlay_cfg, ui_cmds, link);
        el.run_app(&mut ui).context("overlay event loop")?;
        let result =
            rt.block_on(async { tokio::time::timeout(Duration::from_secs(3), done_rx).await });
        rt.shutdown_timeout(Duration::from_secs(3));
        match result {
            Ok(Ok(r)) => r,
            _ => Ok(()),
        }
    } else {
        rt.spawn(async move {
            drop(settings_tx);
            let result = core(opts, hub, None, (cmd_tx, cmd_rx), settings_rx).await;
            let _ = done_tx.send(result);
        });
        let result = rt.block_on(done_rx).unwrap_or(Ok(()));
        rt.shutdown_timeout(Duration::from_secs(3));
        result
    }
}

struct Core {
    cfg: Config,
    /// The config file alone; settings from the window are laid over it.
    base: Config,
    /// Opens GNOME's shortcut dialog in the running portal session.
    keys_tx: Option<mpsc::Sender<()>>,
    config_path: std::path::PathBuf,
    hub: Hub,
    ui: Option<Proxy>,
    router: Arc<Router>,
    transcript: Arc<Mutex<Transcript>>,
    portal: Option<ashpd::zbus::Connection>,
    url: Option<String>,
    asking: Option<JoinHandle<()>>,
    /// Bumped by every ask and by Clear. Aborting a task only stops it at its next await, and
    /// pieces already queued for it would still be handed out; a stale ask writes nothing.
    ask_gen: Arc<AtomicU64>,
    /// Where on the meeting clock the current session began: asks read the meeting from here.
    session_from: Duration,
    audio: Option<AudioGuard>,
    feed: Feed,
    /// The recogniser threads of the current engine setting; a new setting's threads wait
    /// for these to end before they load.
    stt_threads: Vec<std::thread::JoinHandle<()>>,
    /// Keeps the local model loaded while it is the one that would answer.
    warming: Option<JoinHandle<()>>,
    /// The local server and model `warming` keeps loaded.
    warmed: Option<(String, String)>,
    /// Local models' windows in tokens, by model.
    windows: Arc<Mutex<std::collections::HashMap<String, usize>>>,
    /// Starts Ollama when a local model is to answer and nothing serves it; stopped on exit.
    ollama: crate::local::Server,
}

async fn core(
    opts: Options,
    hub: Hub,
    ui: Option<Proxy>,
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
    tokio::spawn(control::serve(listener, req_tx));

    let vars: Vec<String> =
        cfg.llm.providers.iter().filter_map(|p| p.api_key_env.clone()).collect();
    crate::keys::load(&vars, Duration::from_secs(5)).await;
    let router = Arc::new(Router::new(cfg.ordered_providers()?, Timeouts::default())?);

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
    let mut keys_tx = None;
    if cfg.hotkeys.portal
        && let Some(conn) = portal.clone()
    {
        let shortcuts = shortcuts(&cfg.hotkeys);
        let tx = cmd_tx.clone();
        let labels = hub.clone();
        let (configure_tx, configure_rx) = mpsc::channel(1);
        keys_tx = Some(configure_tx);
        tokio::spawn(async move {
            let bound = move |map| labels.set_hotkeys(map);
            if let Err(e) = portal::run_shortcuts(conn, shortcuts, bound, tx, configure_rx).await {
                tracing::warn!(
                    "global shortcuts unavailable ({e:#}); bind a GNOME custom shortcut to `lma ask`"
                );
            }
        });
    }

    let transcript = Arc::new(Mutex::new(Transcript::default()));
    let (audio_err_tx, mut audio_err_rx) = mpsc::channel::<String>(4);
    let prints = Arc::new(Mutex::new(crate::voices::Prints::new(crate::voices::THRESHOLD)));
    // Kept loaded by an earlier run, the local model would leave Whisper no room on the GPU.
    if let Some((root, model)) = local_model(&cfg)
        && let Err(e) = crate::local::unload(&root, &model).await
    {
        tracing::debug!(%model, "local model not unloaded: {e:#}");
    }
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
    // Handlers first: a Ctrl+C while capture is starting must still run cleanup.
    let mut sigint = signal(SignalKind::interrupt())?;
    let mut sigterm = signal(SignalKind::terminate())?;
    let audio = Some(start_audio(&cfg, feed.clone())?);
    hub.recording(true);

    let mut core = Core {
        cfg,
        base,
        keys_tx,
        config_path,
        hub,
        ui,
        router,
        transcript,
        portal,
        url,
        asking: None,
        ask_gen: Arc::new(AtomicU64::new(0)),
        session_from: Duration::ZERO,
        audio,
        feed,
        stt_threads,
        warming: None,
        warmed: None,
        windows: Arc::default(),
        ollama: crate::local::Server::start(),
    };
    core.warm_local();
    // A first start: the speech models are not here yet.
    let missing = crate::setup::missing_required(&crate::setup::models_dir());
    if core.cfg.stt.engine != "placeholder" && !missing.is_empty() {
        core.hub.notice(Some(
            "speech models are missing: Settings, Setup downloads them (or `lma setup`)",
        ));
        let _ = core.to_overlay(UiEvent::OpenSetup);
    }
    core.hub.status("listening");

    loop {
        tokio::select! {
            Some((cmd, reply)) = req_rx.recv() => {
                let quit = cmd == Command::Quit;
                let text = core.handle(cmd);
                let _ = reply.send(text);
                if quit { break; }
            }
            Some(cmd) = cmd_rx.recv() => { core.handle(cmd); }
            Some(s) = settings_rx.recv() => core.apply_settings(&s),
            Some(err) = audio_err_rx.recv() => {
                tracing::error!("{err}");
                // The capture is dead: stop pretending to record, so `record` can restart it.
                if core.audio.take().is_some() {
                    core.hub.recording(false);
                }
                core.hub.notice(Some(&err));
            }
            _ = sigint.recv() => break,
            _ = sigterm.recv() => break,
        }
    }
    if let Some(h) = core.asking.take() {
        h.abort();
    }
    if let Some(h) = core.warming.take() {
        h.abort();
    }
    // Before the runtime's own short shutdown: Ollama gets its time to stop its runners.
    tokio::task::block_in_place(|| core.ollama.stop());
    if let Some(j) = core.feed.journal.lock().expect("journal lock").take() {
        j.finish();
    }
    drop(core.audio.take());
    let _ = std::fs::remove_file(&sock);
    tracing::info!("shutting down");
    Ok(())
}

/// What `lma summary` asks, in the meeting's language.
const SUMMARY_RU: &str = "Подведи итог всего созвона только по его транскрипту, ничего не \
добавляя: о чём говорили, что решили, что осталось открытым, кто что делает дальше. Если это было \
собеседование: какие вопросы задали, как я ответил и что можно было ответить лучше.";
const SUMMARY_EN: &str = "Sum up the whole meeting from its transcript alone, adding nothing: \
what it was about, what was decided, what is still open, who does what next. If it was an \
interview: the questions asked, how I answered and what I could have answered better.";

/// A new record of the meeting when the settings keep one; a folder that cannot be made only
/// costs the record.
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

/// Keeps the capture alive; dropping it stops it.
struct AudioGuard {
    _capture: Capture,
    /// Asks the pipeline to end the utterances in progress now.
    flush: mpsc::Sender<oneshot::Sender<()>>,
}

const ZOOM_STEP: f32 = 0.1;
const OPACITY_STEP: f32 = 0.1;

/// Until the settings window exists, the config file opens in the desktop's editor.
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

/// What each shortcut is set to in the config, as people write it; the portal's own labels
/// replace these once the desktop has bound them.
fn configured_labels(h: &crate::config::HotkeyConfig) -> BTreeMap<String, String> {
    shortcuts(h)
        .into_iter()
        .map(|s| (s.id.to_owned(), crate::i18n::accel_label(&s.trigger)))
        .collect()
}

/// Shortcut ids double as the keys of `ViewState::hotkeys`.
fn shortcuts(h: &crate::config::HotkeyConfig) -> Vec<portal::Shortcut> {
    let s = |id, description, trigger: &String, command| portal::Shortcut {
        id,
        description,
        trigger: trigger.clone(),
        command,
    };
    vec![
        s("ask", "Hint: answer the question just asked", &h.ask, Command::Ask),
        s("solve", "Solve the task on the screen", &h.solve, Command::Solve),
        s("toggle", "Show or hide the overlay", &h.toggle, Command::Toggle),
        s("focus", "Make the overlay clickable, or click-through again", &h.focus, Command::Focus),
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
        s("question", "Type a question to the model", &h.question, Command::OpenQuestion),
    ]
}

/// Auto answers need real words; the placeholder recogniser produces none.
fn auto_available(cfg: &Config) -> bool {
    cfg.stt.engine != "placeholder"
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
            Command::Question(text) => {
                self.ask_typed(AskKind::Hint, Some(text), true);
                "ok asking".into()
            }
            Command::PageQuestion(text) => {
                self.ask_typed(AskKind::Hint, Some(text), false);
                "ok asking".into()
            }
            Command::OpenQuestion => match &self.ui {
                Some(_) => self.to_overlay(UiEvent::OpenQuestion),
                None => "err no overlay to type in; use `lma question <text>`".into(),
            },
            Command::Toggle => self.to_overlay(UiEvent::Toggle),
            Command::Focus => self.to_overlay(UiEvent::Focus),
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
                self.hub.dismiss_question();
                "ok".into()
            }
            Command::Clear => {
                if let Some(h) = self.asking.take() {
                    h.abort();
                }
                self.ask_gen.fetch_add(1, Ordering::SeqCst);
                self.hub.new_conversation();
                self.hub.status(self.idle_status());
                self.restart_journal();
                "ok".into()
            }
            Command::Summary => {
                // With nothing said, a model makes a meeting up.
                let said = self
                    .transcript
                    .lock()
                    .expect("transcript lock")
                    .render_since(64, self.session_from);
                if said.trim().is_empty() {
                    let note = "nothing was said yet: no summary";
                    self.hub.notice(Some(note));
                    return format!("err {note}");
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
            Command::ZoomIn => self.to_overlay(UiEvent::Zoom(ZOOM_STEP)),
            Command::ZoomOut => self.to_overlay(UiEvent::Zoom(-ZOOM_STEP)),
            Command::OpacityUp => self.to_overlay(UiEvent::Opacity(OPACITY_STEP)),
            Command::OpacityDown => self.to_overlay(UiEvent::Opacity(-OPACITY_STEP)),
            Command::Settings => match &self.ui {
                Some(_) => self.to_overlay(UiEvent::OpenSettings),
                None => open_settings(&self.config_path),
            },
            Command::ConfigureKeys => match &self.keys_tx {
                Some(tx) => {
                    let _ = tx.try_send(());
                    "ok".into()
                }
                None => "err global shortcuts are off ([hotkeys] portal = false)".into(),
            },
            Command::ResetView => self.to_overlay(UiEvent::ResetView),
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
            Command::Quit => "ok bye".into(),
        }
    }

    /// Lays the window's settings over the config file and puts the result to work: the next
    /// ask uses the new prompts and window at once; a new engine, language or word list
    /// reloads the recogniser, and a new source restarts capture.
    fn apply_settings(&mut self, s: &Settings) {
        let cfg = match s.merged(&self.base) {
            Ok(mut cfg) => {
                // The window imports documents straight into the store and then sends this.
                cfg.llm.docs = crate::context::load_for(&cfg.llm.profile);
                cfg
            }
            Err(e) => {
                tracing::warn!("settings not applied: {e:#}");
                // A document imported while another edit is still wrong is used all the same.
                self.cfg.llm.docs = crate::context::load_for(&self.cfg.llm.profile);
                return;
            }
        };
        let route = |c: &Config| {
            c.ordered_providers()
                .map(|p| p.iter().map(|p| (p.name.clone(), p.model.clone())).collect::<Vec<_>>())
                .ok()
        };
        let new_route = route(&cfg) != route(&self.cfg);
        if new_route {
            match cfg.ordered_providers().and_then(|p| Router::new(p, Timeouts::default())) {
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
        self.cfg = cfg;
        // Turned off, the record stops at once; turned on or with sound, a new one begins.
        if new_session {
            self.restart_journal();
        }
        if new_stt {
            // The local model goes first, or the new Whisper may find no room on the GPU.
            self.unload_local();
            self.restart_recogniser();
            self.warm_local();
        } else {
            // A key saved in the window may make another provider the one that answers.
            self.warm_local();
            if new_source && self.audio.is_some() {
                self.restart_capture();
            }
        }
    }

    fn restart_recogniser(&mut self) {
        // Cleared first: an engine that fails at once posts its own notice.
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
        // The old threads end once nothing holds their queues: this field, and the capture
        // pipeline that the restart below replaces. Their utterances are not waited for.
        self.feed.lanes = lanes;
        self.stt_threads = threads;
        tokio::spawn(take_heard(heard_rx, self.feed.listener()));
        if self.audio.is_some() {
            self.restart_capture();
        }
    }

    /// Loads the local model ahead of the first ask and keeps it loaded, when it is the first
    /// provider that would answer. It waits for Whisper: loaded first, the model could leave
    /// Whisper no room on the GPU.
    fn warm_local(&mut self) {
        const KEEP: Duration = Duration::from_secs(600);
        // Each answer through the OpenAI API resets Ollama's timer to its own five minutes.
        const AGAIN: Duration = Duration::from_secs(240);
        self.learn_windows();
        let next = local_model(&self.cfg);
        if next != self.warmed {
            self.unload_local();
        } else if let Some(h) = self.warming.take() {
            h.abort();
        }
        let Some((root, model)) = next else { return };
        self.warmed = Some((root.clone(), model.clone()));
        let loaded = self.feed.lanes.left.loaded.clone();
        let windows = self.windows.clone();
        let server = self.ollama.clone();
        let hub = self.hub.clone();
        self.warming = Some(tokio::spawn(async move {
            while !loaded.load(Ordering::SeqCst) {
                tokio::time::sleep(Duration::from_millis(300)).await;
            }
            loop {
                // The server takes no video memory until a model is loaded; one that died since
                // the last round is started again.
                match server.ensure(&root).await {
                    Ok(true) => tracing::info!(%root, "started ollama serve"),
                    Ok(false) => {}
                    Err(e) => {
                        tracing::warn!("local model unavailable: {e:#}");
                        hub.notice(Some(&format!("local model unavailable: {e:#}")));
                        tokio::time::sleep(AGAIN).await;
                        continue;
                    }
                }
                match crate::local::warm(&root, &model, KEEP).await {
                    Ok(()) => {
                        let tokens = crate::local::window(&root, &model).await;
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

    /// Finds out the window of each local model that may answer, for those not known yet. The
    /// one kept loaded reports its own once it is in.
    fn learn_windows(&self) {
        let local: Vec<(String, String)> = self
            .cfg
            .ordered_providers()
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
                // Loaded by another client it may show that client's window; asked by LMA it
                // gets its Modelfile's or the server's.
                let n = crate::local::configured_window(&root, &model).await;
                windows.lock().expect("windows lock").entry(model).or_insert(n);
            }
        });
    }

    /// Stops keeping the local model loaded and takes it out of memory, waiting for that.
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

    fn to_overlay(&self, event: UiEvent) -> String {
        match &self.ui {
            Some(ui) => {
                let _ = ui.send_event(event);
                "ok".into()
            }
            None => "err overlay is off".into(),
        }
    }

    /// Pausing really stops the capture, so the microphone is released, not just ignored.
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

    /// Starts a new answer, cancelling one still streaming.
    /// Ends the meeting's record and starts the next one, as settings say. An answer still
    /// coming belongs to the meeting before and is dropped.
    fn restart_journal(&mut self) {
        self.ask_gen.fetch_add(1, Ordering::SeqCst);
        self.session_from = self.feed.started.elapsed();
        let mut journal = self.feed.journal.lock().expect("journal lock");
        if let Some(j) = journal.take() {
            j.finish();
        }
        *journal = start_journal(&self.cfg.session, self.session_from);
    }

    /// Starts a new answer, cancelling one still streaming.
    fn ask(&mut self, kind: AskKind) {
        self.ask_typed(kind, None, true);
    }

    /// `typed`: a question the participant wrote, asked instead of the one heard last.
    /// `may_shoot`: whether a screenshot may go with it at all.
    fn ask_typed(&mut self, kind: AskKind, typed: Option<String>, may_shoot: bool) {
        if let Some(h) = self.asking.take() {
            h.abort();
        }
        // The placeholder recogniser has no words, so there is no question to show.
        let find_question = kind == AskKind::Hint && typed.is_none() && auto_available(&self.cfg);
        let flush = self.audio.as_ref().map(|a| a.flush.clone());
        let left = self.feed.lanes.left.clone();
        let last_id = self.feed.last_id.clone();
        let hub = self.hub.clone();
        let router = self.router.clone();
        let transcript = self.transcript.clone();
        let ui = self.ui.clone();
        let portal = self.portal.clone();
        let llm = self.cfg.llm.clone();
        let (budget, fallback) = budgets(&self.cfg, &self.windows.lock().expect("windows lock"));
        let started = self.feed.started;
        let journal = self.feed.journal.clone();
        let summary = matches!(&typed, Some(q) if q == SUMMARY_RU || q == SUMMARY_EN);
        let from = self.session_from;
        // Set by the ask when the meeting did not fit the model's window.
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
            // What was just said is still being cut or recognised; wait for it, briefly.
            if let Some(flush) = flush {
                let (ack, done) = oneshot::channel();
                if flush.send(ack).await.is_ok() {
                    let _ = tokio::time::timeout(Duration::from_millis(500), done).await;
                }
            }
            let upto = last_id.load(Ordering::SeqCst);
            settle(&left, upto, llm.wait_for, began + SETTLE_LIMIT).await;
            if !current() {
                return;
            }
            let shot = async {
                if !(may_shoot && llm.screenshot && router.wants_image()) {
                    return None;
                }
                match portal.as_ref() {
                    Some(conn) => grab_screen(conn, ui.as_ref(), llm.max_image_edge).await,
                    None => None,
                }
            };
            let image = may_shoot && llm.screenshot && router.wants_image();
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
            let result = answer(job, &hub, &router, &transcript, &left, shot, &current).await;
            // The record first, then the check: a New conversation in between would otherwise
            // put this answer into the next meeting's record.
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

mod ask;
mod lanes;
#[cfg(test)]
mod tests;

use ask::*;
use lanes::*;

pub use ask::{Budget, local_model};
