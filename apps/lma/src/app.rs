//! Wires capture, transcription, the control surfaces and the LLM router together.

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use anyhow::Context;
use tokio::signal::unix::{SignalKind, signal};
use tokio::sync::{mpsc, oneshot};
use tokio::task::JoinHandle;

use crate::audio::utter::Utterer;
use crate::audio::virtual_sink::{SystemPactl, VirtualSink};
use crate::audio::{Block, Capture, Channel, Plan, SAMPLE_RATE};
use crate::config::{AudioMode, AudioSource, Config, SttConfig};
use crate::control::{self, Command};
use crate::hub::{AskKind, Hub, Turn};
use crate::llm::{LlmEvent, Prompt, Router, Timeouts};
use crate::overlay::{self, Overlay, Proxy, UiEvent};
use crate::settings::Settings;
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
    audio: Option<AudioGuard>,
    feed: Feed,
}

/// What a (re)started capture feeds into.
#[derive(Clone)]
struct Feed {
    hub: Hub,
    transcript: Arc<Mutex<Transcript>>,
    errors: mpsc::Sender<String>,
    commands: mpsc::Sender<Command>,
    /// Transcript timestamps count from here, across pauses.
    started: Instant,
    auto: Arc<AtomicBool>,
    /// Utterances on their way to the recogniser thread.
    jobs: std::sync::mpsc::SyncSender<Job>,
    backlog: Arc<Backlog>,
}

/// One utterance waiting for the recogniser.
struct Job {
    who: Option<Speaker>,
    /// Meeting clock when it began.
    at: Duration,
    audio: Vec<f32>,
}

/// Utterances handed to the recogniser and not yet in the transcript; a Hint waits for them.
#[derive(Default)]
struct Backlog {
    count: std::sync::atomic::AtomicUsize,
    settled: tokio::sync::Notify,
}

impl Backlog {
    fn add(&self) {
        self.count.fetch_add(1, Ordering::SeqCst);
    }

    fn done(&self) {
        if self.count.fetch_sub(1, Ordering::SeqCst) == 1 {
            self.settled.notify_waiters();
        }
    }

    /// Until everything handed over is in the transcript, or `limit` passes.
    async fn wait(&self, limit: Duration) {
        let all_in = async {
            loop {
                let settled = self.settled.notified();
                if self.count.load(Ordering::SeqCst) == 0 {
                    return;
                }
                settled.await;
            }
        };
        let _ = tokio::time::timeout(limit, all_in).await;
    }
}

/// How long a Hint waits for the last words to be recognised before it asks anyway.
const SETTLE_LIMIT: Duration = Duration::from_secs(4);

/// Utterances waiting beyond this are dropped: the recogniser cannot keep up, and a subtitle
/// that comes a minute late is no use.
const JOB_QUEUE: usize = 8;

/// Loads the engine on its own thread and recognises one utterance at a time there, so a
/// slow model never holds up capture or the runtime. Text goes back on `heard`.
fn spawn_recogniser(
    cfg: SttConfig,
    jobs: std::sync::mpsc::Receiver<Job>,
    heard: mpsc::Sender<(Option<Speaker>, Duration, String)>,
    hub: Hub,
    backlog: Arc<Backlog>,
) -> anyhow::Result<()> {
    std::thread::Builder::new().name("lma-stt".into()).spawn(move || {
        let began = Instant::now();
        let mut engine = match crate::stt::engine(&cfg) {
            Ok(e) => e,
            Err(e) => {
                tracing::error!("speech recognition: {e:#}");
                hub.notice(Some(&format!("speech recognition is off: {e:#}")));
                return;
            }
        };
        tracing::info!(engine = %cfg.engine, secs = began.elapsed().as_secs_f32(), "speech recognition ready");
        while let Ok(job) = jobs.recv() {
            let t = Instant::now();
            match engine.hear(&job.audio) {
                Ok(h) if !h.text.trim().is_empty() => {
                    tracing::debug!(ms = t.elapsed().as_millis(), lang = ?h.lang, "heard");
                    if heard.blocking_send((job.who, job.at, h.text)).is_err() {
                        return;
                    }
                }
                Ok(_) => backlog.done(),
                Err(e) => {
                    tracing::warn!("recognition failed: {e:#}");
                    backlog.done();
                }
            }
        }
    })?;
    Ok(())
}

/// Where recognised text goes. Deliberately without the job queue: holding it here would keep
/// a replaced recogniser thread, and its model, alive for good.
#[derive(Clone)]
struct Listener {
    hub: Hub,
    transcript: Arc<Mutex<Transcript>>,
    commands: mpsc::Sender<Command>,
    auto: Arc<AtomicBool>,
    backlog: Arc<Backlog>,
}

impl Feed {
    fn listener(&self) -> Listener {
        Listener {
            hub: self.hub.clone(),
            transcript: self.transcript.clone(),
            commands: self.commands.clone(),
            auto: self.auto.clone(),
            backlog: self.backlog.clone(),
        }
    }
}

/// Puts what was heard into the transcript and the subtitles, and asks by itself when Auto is
/// on and someone else asked a question.
async fn take_heard(
    mut heard: mpsc::Receiver<(Option<Speaker>, Duration, String)>,
    feed: Listener,
) {
    const AUTO_COOLDOWN: Duration = Duration::from_secs(20);
    let mut last_auto: Option<Instant> = None;
    while let Some((who, at, text)) = heard.recv().await {
        let pushed = feed.transcript.lock().expect("transcript lock").push(at, who, &text);
        feed.backlog.done();
        if !pushed {
            continue;
        }
        feed.hub.subtitle(who, text.trim());
        if who != Some(Speaker::Me)
            && feed.auto.load(Ordering::Relaxed)
            && looks_like_question(&text)
            && last_auto.is_none_or(|t| t.elapsed() >= AUTO_COOLDOWN)
        {
            last_auto = Some(Instant::now());
            let _ = feed.commands.try_send(Command::Ask);
        }
    }
}

async fn core(
    opts: Options,
    hub: Hub,
    ui: Option<Proxy>,
    (cmd_tx, mut cmd_rx): (mpsc::Sender<Command>, mpsc::Receiver<Command>),
    mut settings_rx: mpsc::Receiver<Settings>,
) -> anyhow::Result<()> {
    let cfg = opts.config;
    let base = opts.base;
    let config_path = opts.config_path;
    hub.set_hotkeys(configured_labels(&cfg.hotkeys));
    let sock = control::socket_path()?;
    let listener = control::bind(&sock).await?;
    let (req_tx, mut req_rx) = mpsc::channel::<control::Request>(16);
    tokio::spawn(control::serve(listener, req_tx));

    let router = Arc::new(Router::new(cfg.ordered_providers()?, Timeouts::default())?);

    let url = if opts.web && cfg.web.enabled {
        let ip = web::resolve_bind(&cfg.web.bind)?;
        let token = web::new_token();
        let tls = if cfg.web.tls {
            Some(web::load_or_create_tls(&Config::data_dir().join("tls"), ip)?)
        } else {
            None
        };
        match web::serve((ip, cfg.web.port).into(), hub.clone(), token.clone(), tls.as_ref()).await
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
    let (jobs_tx, jobs_rx) = std::sync::mpsc::sync_channel::<Job>(JOB_QUEUE);
    let (heard_tx, heard_rx) = mpsc::channel(16);
    let backlog = Arc::new(Backlog::default());
    spawn_recogniser(cfg.stt.clone(), jobs_rx, heard_tx, hub.clone(), backlog.clone())?;
    let feed = Feed {
        hub: hub.clone(),
        transcript: transcript.clone(),
        errors: audio_err_tx,
        commands: cmd_tx.clone(),
        started: Instant::now(),
        auto: Arc::new(AtomicBool::new(false)),
        jobs: jobs_tx,
        backlog,
    };
    tokio::spawn(take_heard(heard_rx, feed.listener()));
    hub.set_auto(false, auto_available(&cfg));
    // Handlers first: a Ctrl+C while the virtual sink is loading must still run cleanup.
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
        audio,
        feed,
    };
    core.hub.status("listening");

    loop {
        tokio::select! {
            Some((cmd, reply)) = req_rx.recv() => {
                let text = core.handle(cmd);
                let _ = reply.send(text);
                if cmd == Command::Quit { break; }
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
    drop(core.audio.take());
    let _ = std::fs::remove_file(&sock);
    tracing::info!("shutting down");
    Ok(())
}

/// Keeps the capture and, in virtual-sink mode, the null sink alive; dropping it undoes both,
/// capture first.
struct AudioGuard {
    _capture: Capture,
    _sink: Option<VirtualSink<SystemPactl>>,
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
    ]
}

/// Auto answers need real words; the placeholder recogniser produces none.
fn auto_available(cfg: &Config) -> bool {
    cfg.stt.engine != "placeholder"
}

fn start_audio(cfg: &Config, feed: Feed) -> anyhow::Result<AudioGuard> {
    let (sink, plan) = match cfg.audio.mode {
        AudioMode::Pipewire => {
            let src = cfg.audio.source;
            (
                None,
                Plan::Streams { mic: src != AudioSource::System, system: src != AudioSource::Mic },
            )
        }
        AudioMode::VirtualSink => {
            let mut vs =
                VirtualSink::new(SystemPactl, &cfg.audio.sink_name, cfg.audio.loopback_latency_ms);
            let sink = vs.start().map_err(|e| anyhow::anyhow!(e))?;
            (Some(vs), Plan::SinkMonitor(sink))
        }
    };
    let labelled = matches!(plan, Plan::Streams { .. });
    let (tx, rx) = mpsc::channel::<Block>(256);
    let capture = Capture::start(plan, tx, feed.errors.clone())?;
    let (flush, flush_rx) = mpsc::channel(2);
    tokio::spawn(pipeline(rx, flush_rx, labelled, cfg.stt.silence_dbfs, feed));
    Ok(AudioGuard { _capture: capture, _sink: sink, flush })
}

/// Cuts each stream into utterances and hands them to the recogniser. With separate streams
/// the microphone is "me" and the system output "them"; a mixed stream is nobody in
/// particular.
async fn pipeline(
    mut rx: mpsc::Receiver<Block>,
    mut flush: mpsc::Receiver<oneshot::Sender<()>>,
    labelled: bool,
    silence_dbfs: f32,
    feed: Feed,
) {
    // Utterance starts count samples from here.
    let began = feed.started.elapsed();
    let mut mic = Utterer::new(silence_dbfs);
    let mut system = Utterer::new(silence_dbfs);
    let me = labelled.then_some(Speaker::Me);
    let them = labelled.then_some(Speaker::Them);
    let hand_over = |who: Option<Speaker>, u: crate::audio::utter::Utterance| {
        let at = began + Duration::from_secs_f64(u.start as f64 / f64::from(SAMPLE_RATE));
        feed.backlog.add();
        if let Err(e) = feed.jobs.try_send(Job { who, at, audio: u.audio }) {
            feed.backlog.done();
            if matches!(e, std::sync::mpsc::TrySendError::Full(_)) {
                tracing::warn!("speech recognition is behind; an utterance was dropped");
            }
        }
    };
    loop {
        tokio::select! {
            block = rx.recv() => {
                let Some((channel, samples)) = block else { break };
                let (cut, who) = match channel {
                    Channel::Mic => (&mut mic, me),
                    Channel::System => (&mut system, them),
                };
                for u in cut.push(&samples) {
                    hand_over(who, u);
                }
            }
            Some(ack) = flush.recv() => {
                for (cut, who) in [(&mut mic, me), (&mut system, them)] {
                    if let Some(u) = cut.flush() {
                        hand_over(who, u);
                    }
                }
                let _ = ack.send(());
            }
        }
    }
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
            Ok(cfg) => cfg,
            Err(e) => {
                tracing::warn!("settings not applied: {e:#}");
                return;
            }
        };
        let route = |c: &Config| {
            c.ordered_providers()
                .map(|p| p.iter().map(|p| (p.name.clone(), p.model.clone())).collect::<Vec<_>>())
                .ok()
        };
        if route(&cfg) != route(&self.cfg) {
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
        let stt = |c: &Config| {
            (
                c.stt.engine.clone(),
                c.stt.language.clone(),
                c.stt.dictionaries.clone(),
                c.stt.words.clone(),
            )
        };
        let new_stt = stt(&cfg) != stt(&self.cfg);
        let new_source = cfg.audio.source != self.cfg.audio.source;
        self.cfg = cfg;
        if new_stt {
            self.restart_recogniser();
        } else if new_source && self.audio.is_some() {
            self.restart_capture();
        }
    }

    fn restart_recogniser(&mut self) {
        // Cleared first: an engine that fails at once posts its own notice.
        self.hub.notice(None);
        let (jobs_tx, jobs_rx) = std::sync::mpsc::sync_channel::<Job>(JOB_QUEUE);
        let (heard_tx, heard_rx) = mpsc::channel(16);
        // A queue of its own, so jobs the old thread never finishes do not hold Hints up.
        let backlog = Arc::new(Backlog::default());
        if let Err(e) = spawn_recogniser(
            self.cfg.stt.clone(),
            jobs_rx,
            heard_tx,
            self.hub.clone(),
            backlog.clone(),
        ) {
            tracing::error!("speech recognition: {e:#}");
            return;
        }
        // The old thread ends once nothing holds its queue: this field, and the capture
        // pipeline that the restart below replaces.
        self.feed.jobs = jobs_tx;
        self.feed.backlog = backlog;
        tokio::spawn(take_heard(heard_rx, self.feed.listener()));
        if self.audio.is_some() {
            self.restart_capture();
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

    /// Pausing really stops the capture (and removes the virtual sink), so the microphone is
    /// released, not just ignored.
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
    fn ask(&mut self, kind: AskKind) {
        if let Some(h) = self.asking.take() {
            h.abort();
        }
        // The placeholder recogniser has no words, so there is no question to show.
        let find_question = kind == AskKind::Hint && auto_available(&self.cfg);
        let flush = self.audio.as_ref().map(|a| a.flush.clone());
        let backlog = self.feed.backlog.clone();
        let hub = self.hub.clone();
        let router = self.router.clone();
        let transcript = self.transcript.clone();
        let ui = self.ui.clone();
        let portal = self.portal.clone();
        let llm = self.cfg.llm.clone();
        let started = self.feed.started;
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
            backlog.wait(SETTLE_LIMIT).await;
            if !current() {
                return;
            }
            let question = find_question
                .then(|| {
                    transcript.lock().expect("transcript lock").last_question(3).map(str::to_owned)
                })
                .flatten();
            hub.ask_begin(kind, question.as_deref(), llm.remember);
            let window = Duration::from_secs(u64::from(llm.context_secs));
            let from = if window.is_zero() {
                Duration::ZERO
            } else {
                started.elapsed().saturating_sub(window)
            };
            let text = transcript
                .lock()
                .expect("transcript lock")
                .render_since(llm.max_transcript_chars, from);
            let image = if llm.screenshot && router.wants_image() {
                match portal.as_ref() {
                    Some(conn) => grab_screen(conn, ui.as_ref(), llm.max_image_edge).await,
                    None => None,
                }
            } else {
                None
            };
            let task = match kind {
                AskKind::Hint => &llm.task,
                AskKind::Solve => &llm.solve_task,
            };
            let history = if llm.remember { hub.snapshot().turns } else { Arc::default() };
            let prompt = build_prompt(&llm.system(), task, &text, &history, image);
            let (tx, mut rx) = mpsc::channel::<LlmEvent>(64);
            // Consumed in this same task: aborting a superseded ask must also drop its queued
            // deltas, or they would land in the next answer.
            let consume = async {
                let mut first = true;
                while let Some(ev) = rx.recv().await {
                    if !current() {
                        break;
                    }
                    match ev {
                        LlmEvent::Started { provider, image_sent } => {
                            hub.answer_start(Some(&provider));
                            if !image_sent {
                                tracing::info!("{provider}: answering without the screenshot");
                            }
                        }
                        LlmEvent::Delta(t) => {
                            if first {
                                first = false;
                                let ms = u64::try_from(began.elapsed().as_millis()).unwrap_or(0);
                                hub.first_token(ms);
                            }
                            hub.answer_delta(&t);
                        }
                        LlmEvent::Skipped { provider, reason } => {
                            hub.status(&format!("{provider} failed: {reason}"));
                        }
                    }
                }
            };
            let (result, ()) = tokio::join!(router.ask(&prompt, tx), consume);
            if !current() {
                return;
            }
            match result {
                Ok(()) => hub.answer_end(),
                Err(e) => hub.error(&e.to_string()),
            }
            hub.status(if hub.snapshot().recording { "listening" } else { "paused" });
        }));
    }
}

/// Shows the overlay again when dropped, so an ask cancelled mid-screenshot cannot leave it
/// hidden.
struct ShowOnDrop<'a>(Option<&'a Proxy>);

impl Drop for ShowOnDrop<'_> {
    fn drop(&mut self) {
        if let Some(ui) = self.0 {
            let _ = ui.send_event(UiEvent::ShotShow);
        }
    }
}

/// Hides the overlay for the shot so the model sees the screen, not our own panel.
async fn grab_screen(
    conn: &ashpd::zbus::Connection,
    ui: Option<&Proxy>,
    max_edge: u32,
) -> Option<Vec<u8>> {
    let shown = ShowOnDrop(ui);
    if let Some(ui) = ui {
        let _ = ui.send_event(UiEvent::ShotHide);
        tokio::time::sleep(Duration::from_millis(120)).await;
    }
    let shot = tokio::time::timeout(Duration::from_secs(10), portal::screenshot(conn)).await;
    drop(shown);
    let shot = match shot {
        Ok(Ok(png)) => {
            Ok(Ok(tokio::task::spawn_blocking(move || downscale_png(&png, max_edge)).await))
        }
        Ok(Err(e)) => Ok(Err(e)),
        Err(e) => Err(e),
    };
    match shot {
        Ok(Ok(Ok(Ok(png)))) => Some(png),
        Ok(Ok(Ok(Err(e)))) => {
            tracing::warn!("screenshot unreadable: {e:#}");
            None
        }
        Ok(Ok(Err(e))) => {
            tracing::warn!("screenshot resize task: {e}");
            None
        }
        Ok(Err(e)) => {
            tracing::warn!("screenshot failed: {e:#}");
            None
        }
        Err(_) => {
            tracing::warn!("screenshot timed out");
            None
        }
    }
}

/// Shrinks the image so its longest edge is at most `max_edge`; smaller images pass unchanged.
///
/// # Errors
/// When the bytes are not a PNG.
pub fn downscale_png(png: &[u8], max_edge: u32) -> anyhow::Result<Vec<u8>> {
    let img = image::load_from_memory_with_format(png, image::ImageFormat::Png)?;
    let (w, h) = (img.width(), img.height());
    if w.max(h) <= max_edge || max_edge == 0 {
        return Ok(png.to_vec());
    }
    let scale = f64::from(max_edge) / f64::from(w.max(h));
    let nw = ((f64::from(w) * scale).round() as u32).max(1);
    let nh = ((f64::from(h) * scale).round() as u32).max(1);
    let small = img.resize_exact(nw, nh, image::imageops::FilterType::Triangle);
    let mut out = std::io::Cursor::new(Vec::new());
    small.write_to(&mut out, image::ImageFormat::Png)?;
    Ok(out.into_inner())
}

/// Earlier turns in `budget` characters, oldest first. The newest one always comes, cut to
/// fit, since a follow-up is most likely about it; older ones come whole or not at all.
/// Turns with no answer are skipped.
fn render_history(history: &[Turn], budget: usize) -> String {
    let mut parts = Vec::new();
    let mut used = 0;
    for t in history.iter().rev().filter(|t| !t.answer.trim().is_empty()) {
        let label = match t.kind {
            AskKind::Hint => "Hint",
            AskKind::Solve => "Solve the task on the screen",
        };
        let q = t.question.as_deref().map(|q| format!(" for \"{q}\"")).unwrap_or_default();
        let note = if t.cut { " (cut off before it was finished)" } else { "" };
        let head = format!("[{label}{q}]{note}\n");
        let answer = t.answer.trim();
        let size = head.chars().count() + answer.chars().count() + 2;
        if used + size <= budget {
            used += size;
            parts.push(format!("{head}{answer}\n\n"));
        } else if parts.is_empty() {
            let room = budget.saturating_sub(head.chars().count() + 8);
            let short: String = answer.chars().take(room).collect();
            used = budget;
            parts.push(format!("{head}{short} […]\n\n"));
        }
    }
    parts.reverse();
    parts.concat()
}

/// How much of earlier turns goes into one ask; the newest are kept.
pub const HISTORY_CHARS: usize = 12_000;

pub fn build_prompt(
    system: &str,
    task: &str,
    transcript: &str,
    history: &[Turn],
    image: Option<Vec<u8>>,
) -> Prompt {
    let body = if transcript.trim().is_empty() { "(nothing transcribed yet)" } else { transcript };
    let mut text = format!("{task}\n\n");
    let earlier = render_history(history, HISTORY_CHARS);
    if !earlier.is_empty() {
        text.push_str("Earlier in this conversation you were asked and answered, oldest first:\n");
        text.push_str(&earlier);
        text.push('\n');
    }
    text.push_str(&format!("Meeting transcript, oldest first:\n{body}\n"));
    if image.is_some() {
        text.push_str(
            "\nThe attached image is a screenshot of the participant's screen right now.\n",
        );
    }
    Prompt { system: system.to_owned(), text, image_png: image }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn a_hint_waits_for_what_is_still_being_recognised_but_not_forever() {
        let backlog = Arc::new(Backlog::default());
        let t = Instant::now();
        backlog.wait(Duration::from_secs(1)).await;
        assert!(t.elapsed() < Duration::from_millis(50), "nothing pending, no wait");
        backlog.add();
        backlog.add();
        let b = backlog.clone();
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(100)).await;
            b.done();
            tokio::time::sleep(Duration::from_millis(100)).await;
            b.done();
        });
        let t = Instant::now();
        backlog.wait(Duration::from_secs(2)).await;
        let waited = t.elapsed();
        assert!(
            waited >= Duration::from_millis(190) && waited < Duration::from_secs(1),
            "{waited:?}"
        );
        backlog.add();
        let t = Instant::now();
        backlog.wait(Duration::from_millis(150)).await;
        assert!(t.elapsed() < Duration::from_millis(400), "a stuck utterance does not hold a Hint");
    }

    #[tokio::test]
    async fn a_flush_brings_the_phrase_in_progress_into_the_transcript() {
        let hub = Hub::new(8);
        let transcript = Arc::new(Mutex::new(Transcript::default()));
        let (errors, _) = mpsc::channel(1);
        let (commands, _) = mpsc::channel(1);
        let (jobs_tx, jobs_rx) = std::sync::mpsc::sync_channel(JOB_QUEUE);
        let (heard_tx, heard_rx) = mpsc::channel(16);
        let backlog = Arc::new(Backlog::default());
        let stt = SttConfig { engine: "placeholder".into(), ..SttConfig::default() };
        spawn_recogniser(stt, jobs_rx, heard_tx, hub.clone(), backlog.clone()).unwrap();
        let feed = Feed {
            hub: hub.clone(),
            transcript: transcript.clone(),
            errors,
            commands,
            started: Instant::now(),
            auto: Arc::new(AtomicBool::new(false)),
            jobs: jobs_tx,
            backlog: backlog.clone(),
        };
        tokio::spawn(take_heard(heard_rx, feed.listener()));
        let (tx, rx) = mpsc::channel::<Block>(8);
        let (flush, flush_rx) = mpsc::channel(1);
        tokio::spawn(pipeline(rx, flush_rx, true, -45.0, feed));
        let speech: Vec<f32> = (0..16_000).map(|i| 0.1 * (i as f32 * 0.07).sin()).collect();
        tx.send((Channel::System, speech)).await.unwrap();
        tokio::time::sleep(Duration::from_millis(50)).await;
        assert_eq!(transcript.lock().unwrap().len(), 0, "no pause yet, nothing cut");
        let (ack, done) = oneshot::channel();
        flush.send(ack).await.unwrap();
        done.await.unwrap();
        backlog.wait(Duration::from_secs(2)).await;
        let text = transcript.lock().unwrap().render_since(10_000, Duration::ZERO);
        assert!(text.contains("Them: [speech 1."), "{text}");
    }

    #[tokio::test]
    async fn a_replaced_recogniser_and_its_listener_end() {
        let hub = Hub::new(8);
        let (jobs_tx, jobs_rx) = std::sync::mpsc::sync_channel::<Job>(JOB_QUEUE);
        let (heard_tx, heard_rx) = mpsc::channel(16);
        let stt = SttConfig { engine: "placeholder".into(), ..SttConfig::default() };
        spawn_recogniser(stt, jobs_rx, heard_tx, hub.clone(), Arc::default()).unwrap();
        let (commands, _) = mpsc::channel(1);
        let listener = Listener {
            hub,
            transcript: Arc::new(Mutex::new(Transcript::default())),
            commands,
            auto: Arc::new(AtomicBool::new(false)),
            backlog: Arc::default(),
        };
        let listening = tokio::spawn(take_heard(heard_rx, listener));
        drop(jobs_tx);
        tokio::time::timeout(Duration::from_secs(2), listening)
            .await
            .expect("the listener ends once its recogniser has nothing to take")
            .unwrap();
    }

    #[tokio::test]
    async fn speech_on_each_stream_reaches_the_transcript_with_who_said_it() {
        let hub = Hub::new(8);
        let transcript = Arc::new(Mutex::new(Transcript::default()));
        let (errors, _) = mpsc::channel(1);
        let (commands, _) = mpsc::channel(1);
        let (jobs_tx, jobs_rx) = std::sync::mpsc::sync_channel(JOB_QUEUE);
        let (heard_tx, heard_rx) = mpsc::channel(16);
        let stt = SttConfig { engine: "placeholder".into(), ..SttConfig::default() };
        spawn_recogniser(stt, jobs_rx, heard_tx, hub.clone(), Arc::default()).unwrap();
        let feed = Feed {
            hub: hub.clone(),
            transcript: transcript.clone(),
            errors,
            commands,
            started: Instant::now(),
            auto: Arc::new(AtomicBool::new(false)),
            jobs: jobs_tx,
            backlog: Arc::default(),
        };
        tokio::spawn(take_heard(heard_rx, feed.listener()));
        let (tx, rx) = mpsc::channel::<Block>(64);
        let (_flush, flush_rx) = mpsc::channel(1);
        tokio::spawn(pipeline(rx, flush_rx, true, -45.0, feed));
        let speech: Vec<f32> = (0..16_000).map(|i| 0.1 * (i as f32 * 0.07).sin()).collect();
        let pause = vec![0.0; 16_000];
        for block in [speech.clone(), pause.clone()] {
            tx.send((Channel::Mic, block)).await.unwrap();
        }
        for block in [pause.clone(), speech, pause] {
            tx.send((Channel::System, block)).await.unwrap();
        }
        let mut subs = Vec::new();
        for _ in 0..200 {
            subs = hub.snapshot().subtitles.into_iter().collect::<Vec<_>>();
            if subs.len() == 2 {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        let who: Vec<_> = subs.iter().map(|s| s.who).collect();
        assert_eq!(who, [Some(Speaker::Me), Some(Speaker::Them)], "{subs:?}");
        assert!(subs[0].text.starts_with("[speech 1."), "{subs:?}");
        let text = transcript.lock().unwrap().render_since(10_000, Duration::ZERO);
        assert!(text.contains("Me: [speech") && text.contains("Them: [speech"), "{text}");
    }

    fn png(w: u32, h: u32) -> Vec<u8> {
        let img = image::RgbaImage::from_pixel(w, h, image::Rgba([10, 20, 30, 255]));
        let mut out = std::io::Cursor::new(Vec::new());
        image::DynamicImage::ImageRgba8(img).write_to(&mut out, image::ImageFormat::Png).unwrap();
        out.into_inner()
    }

    fn dims(bytes: &[u8]) -> (u32, u32) {
        let i = image::load_from_memory(bytes).unwrap();
        (i.width(), i.height())
    }

    #[test]
    fn downscale_keeps_aspect_and_caps_the_long_edge() {
        assert_eq!(dims(&downscale_png(&png(3136, 1764), 1568).unwrap()), (1568, 882));
        assert_eq!(dims(&downscale_png(&png(1000, 4000), 1000).unwrap()), (250, 1000));
    }

    #[test]
    fn small_and_boundary_images_pass_unchanged() {
        let p = png(1568, 10);
        assert_eq!(downscale_png(&p, 1568).unwrap(), p);
        let p = png(1569, 10);
        assert_eq!(dims(&downscale_png(&p, 1568).unwrap()).0, 1568);
    }

    #[test]
    fn non_png_is_an_error() {
        assert!(downscale_png(b"not a png", 100).is_err());
    }

    #[test]
    fn every_configured_hotkey_is_a_shortcut() {
        let h = crate::config::HotkeyConfig::default();
        let list = shortcuts(&h);
        let ids: Vec<_> = list.iter().map(|s| s.id).collect();
        for id in ["ask", "solve", "toggle", "focus", "record", "clear"] {
            assert!(ids.contains(&id), "{id}");
        }
        for (id, cmd, trigger) in [
            ("zoom_in", Command::ZoomIn, "<Control><Alt>equal"),
            ("zoom_out", Command::ZoomOut, "<Control><Alt>minus"),
            ("opacity_up", Command::OpacityUp, "<Control><Alt>bracketright"),
            ("opacity_down", Command::OpacityDown, "<Control><Alt>bracketleft"),
            ("settings", Command::Settings, "<Control><Alt>comma"),
        ] {
            let s = list.iter().find(|s| s.id == id).unwrap_or_else(|| panic!("{id} missing"));
            assert_eq!((s.command, s.trigger.as_str()), (cmd, trigger));
        }
        let mut unique = ids.clone();
        unique.sort_unstable();
        unique.dedup();
        assert_eq!(unique.len(), ids.len());
    }

    fn turn(kind: AskKind, q: Option<&str>, a: &str) -> Turn {
        Turn {
            id: 0,
            kind,
            question: q.map(str::to_owned),
            answer: a.into(),
            error: None,
            provider: None,
            first_token_ms: None,
            at_ms: 0,
            cut: false,
        }
    }

    #[test]
    fn prompt_carries_earlier_turns_oldest_first_before_the_transcript() {
        let history = [
            turn(AskKind::Hint, Some("what is a thread?"), "a light process"),
            turn(AskKind::Solve, None, "two pointers"),
        ];
        let p = build_prompt("sys", "task", "[00:00:01] hi", &history, None);
        let at = |s: &str| p.text.find(s).unwrap_or_else(|| panic!("{s} missing in {}", p.text));
        assert!(at("what is a thread?") < at("a light process"));
        assert!(at("a light process") < at("two pointers"));
        assert!(at("two pointers") < at("[00:00:01] hi"));
        let none = build_prompt("sys", "task", "[00:00:01] hi", &[], None);
        assert!(!none.text.contains("Earlier"), "{}", none.text);
    }

    #[test]
    fn prompt_history_is_capped_keeping_the_newest() {
        let old = "o".repeat(HISTORY_CHARS);
        let history =
            [turn(AskKind::Hint, Some("old q"), &old), turn(AskKind::Hint, Some("new q"), "new a")];
        let p = build_prompt("sys", "task", "t", &history, None);
        assert!(p.text.contains("new a"));
        assert!(!p.text.contains("old q"), "the oldest turn that does not fit is dropped");
        let failed = Turn { error: Some("boom".into()), ..turn(AskKind::Hint, Some("q"), "") };
        let p = build_prompt("sys", "task", "t", &[failed], None);
        assert!(!p.text.contains("Earlier"), "a turn with no answer adds nothing");
    }

    #[test]
    fn a_long_newest_answer_is_shortened_not_dropped() {
        let long = format!("step one {}", "x".repeat(HISTORY_CHARS));
        let history =
            [turn(AskKind::Hint, Some("older"), "short"), turn(AskKind::Solve, None, &long)];
        let p = build_prompt("sys", "task", "t", &history, None);
        assert!(p.text.contains("step one"), "the answer a follow-up is about must be there");
        assert!(p.text.chars().count() < HISTORY_CHARS + 400, "{}", p.text.chars().count());
    }

    #[test]
    fn a_turn_too_long_to_fit_is_skipped_and_older_ones_still_come() {
        let huge = "h".repeat(HISTORY_CHARS);
        let history = [
            turn(AskKind::Hint, Some("oldest"), "kept"),
            turn(AskKind::Hint, Some("middle"), &huge),
            turn(AskKind::Hint, Some("newest"), "also kept"),
        ];
        let p = build_prompt("sys", "task", "t", &history, None);
        assert!(p.text.contains("\"newest\"") && p.text.contains("\"oldest\""), "{}", p.text);
        assert!(!p.text.contains("\"middle\""));
    }

    #[test]
    fn a_cut_answer_says_so() {
        let cut = Turn { cut: true, ..turn(AskKind::Hint, Some("q"), "half an ans") };
        let p = build_prompt("sys", "task", "t", &[cut], None);
        assert!(p.text.contains("half an ans") && p.text.contains("cut off"), "{}", p.text);
        let whole = build_prompt("sys", "task", "t", &[turn(AskKind::Hint, None, "a")], None);
        assert!(!whole.text.contains("cut off"));
    }

    #[test]
    fn prompt_marks_empty_transcript_and_image() {
        let p = build_prompt("sys", "task", "  ", &[], Some(vec![1]));
        assert!(p.text.contains("(nothing transcribed yet)"));
        assert!(p.text.contains("screenshot"));
        let q = build_prompt("sys", "task", "[00:00:01] hi", &[], None);
        assert!(q.text.contains("[00:00:01] hi"));
        assert!(!q.text.contains("screenshot"));
        assert_eq!(q.system, "sys");
    }
}
