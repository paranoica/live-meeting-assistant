//! Wires capture, transcription, the control surfaces and the LLM router together.

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use anyhow::Context;
use tokio::signal::unix::{SignalKind, signal};
use tokio::sync::{mpsc, oneshot};
use tokio::task::JoinHandle;

use crate::audio::virtual_sink::{SystemPactl, VirtualSink};
use crate::audio::{Block, Capture, Channel, Cutter, Plan, SAMPLE_RATE};
use crate::config::{AudioMode, AudioSource, Config, SttConfig, WaitFor};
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
    show_drafts: Arc<AtomicBool>,
    /// Ids handed out; they stay unique across recogniser restarts.
    next_id: Arc<AtomicU64>,
    /// The newest utterance already waited for by the backlogs, which is what an ask reads.
    last_id: Arc<AtomicU64>,
    /// The call's voices heard so far; kept across recogniser restarts so numbers hold.
    prints: Arc<Mutex<crate::voices::Prints>>,
    lanes: Lanes,
}

/// The recognisers of the current engine setting: the final pass always, the draft pass in
/// hybrid. Holding the queues keeps their threads, and their models, alive.
#[derive(Clone)]
struct Lanes {
    finals: std::sync::mpsc::SyncSender<Job>,
    drafts: Option<std::sync::mpsc::SyncSender<Job>>,
    /// The call's utterances for voice prints, off the recognisers' way.
    voices: Option<std::sync::mpsc::SyncSender<Job>>,
    left: Left,
}

/// What the recognisers still owe, kept apart from the queues so an ask can wait on it
/// without holding a recogniser alive.
#[derive(Clone)]
struct Left {
    finals: Arc<Backlog>,
    drafts: Arc<Backlog>,
    /// False when there is no draft pass or its engine failed to load.
    draft_up: Arc<AtomicBool>,
    /// The final pass has loaded its engine, or failed to: the GPU holds what it will hold.
    loaded: Arc<AtomicBool>,
}

/// One utterance on its way to a recogniser.
struct Job {
    id: u64,
    who: Option<Speaker>,
    /// Meeting clock when it began.
    at: Duration,
    audio: Arc<[f32]>,
    /// The final pass will not see it, so its draft is its final text.
    promote: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Pass {
    /// Quick text, shown at once and replaced later.
    Draft,
    /// The text that stays.
    Final,
}

/// What a recogniser made of one utterance. From the final pass, `None` means "keep the
/// draft": it heard nothing, failed, or has no engine.
struct Heard {
    pass: Pass,
    id: u64,
    who: Option<Speaker>,
    at: Duration,
    end: Duration,
    text: Option<String>,
    promote: bool,
}

/// What the recognition threads hand back.
enum Msg {
    Heard(Heard),
    /// Which of the call's voices said utterance `id`.
    Voice {
        id: u64,
        voice: u8,
    },
}

/// Utterances handed to a recogniser and not yet in the transcript; an ask waits for the ones
/// said before it.
#[derive(Default)]
struct Backlog {
    pending: Mutex<std::collections::BTreeSet<u64>>,
    settled: tokio::sync::Notify,
}

impl Backlog {
    fn add(&self, id: u64) {
        self.pending.lock().expect("backlog lock").insert(id);
    }

    /// Unknown ids are ignored, so a stray result cannot unbalance it.
    fn done(&self, id: u64) {
        if self.pending.lock().expect("backlog lock").remove(&id) {
            self.settled.notify_waiters();
        }
    }

    /// Until every utterance up to `upto` is in (true), or `deadline` passes. Later ones do
    /// not count: someone who keeps talking must not hold an ask up.
    async fn wait(&self, upto: u64, deadline: tokio::time::Instant) -> bool {
        let all_in = async {
            loop {
                let settled = self.settled.notified();
                if self.pending.lock().expect("backlog lock").range(..=upto).next().is_none() {
                    return;
                }
                settled.await;
            }
        };
        tokio::time::timeout_at(deadline, all_in).await.is_ok()
    }
}

/// What the first provider that would answer may be sent, and what a local model that takes
/// over from it may, when one can: the smallest window among them, to be safe.
fn budgets(
    cfg: &Config,
    windows: &std::collections::HashMap<String, usize>,
) -> (Budget, Option<Budget>) {
    let window = |m: &str| windows.get(m).copied().unwrap_or(crate::local::DEFAULT_WINDOW);
    let chain: Vec<_> = cfg
        .ordered_providers()
        .unwrap_or_default()
        .into_iter()
        .filter(|p| crate::llm::resolve_key(p).is_ok())
        .collect();
    let first = match chain.first() {
        Some(p) if crate::local::is_ollama(p) => Budget::local(window(&p.model)),
        _ => Budget::CLOUD,
    };
    let after = chain[1.min(chain.len())..]
        .iter()
        .filter(|p| crate::local::is_ollama(p))
        .map(|p| window(&p.model))
        .min()
        .map(Budget::local);
    (first, after)
}

/// Ollama's address and the model, when a local model is the first provider that would answer.
pub fn local_model(cfg: &Config) -> Option<(String, String)> {
    let usable = cfg
        .ordered_providers()
        .ok()
        .and_then(|p| p.into_iter().find(|p| crate::llm::resolve_key(p).is_ok()))?;
    crate::local::is_ollama(&usable)
        .then(|| Some((crate::local::api_root(&usable)?, usable.model)))
        .flatten()
}

/// How long an ask waits for the last words to be recognised before it goes anyway.
const SETTLE_LIMIT: Duration = Duration::from_secs(4);

/// Utterances waiting beyond this are dropped: the recogniser cannot keep up, and a subtitle
/// that comes a minute late is no use.
const JOB_QUEUE: usize = 8;

/// Starts the recognisers for `cfg`. They load only after the threads in `after` end, so a
/// replaced model is out of memory before the new one comes in.
fn start_recognisers(
    cfg: &SttConfig,
    hub: &Hub,
    prints: &Arc<Mutex<crate::voices::Prints>>,
    after: Vec<std::thread::JoinHandle<()>>,
) -> anyhow::Result<Started> {
    let (fin, draft) = crate::stt::passes(cfg);
    let load =
        |c: SttConfig| -> Engine { (c.engine.clone(), Box::new(move || crate::stt::engine(&c))) };
    // In hybrid the drafts stand in for Whisper when it has no room; alone, Parakeet does.
    let fin: Engine = if draft.is_none() && fin.engine == "whisper" {
        let hub = hub.clone();
        let alt = crate::stt::parakeet(&fin);
        (
            fin.engine.clone(),
            Box::new(move || {
                or_instead(crate::stt::engine(&fin), &hub, move || crate::stt::engine(&alt))
            }),
        )
    } else {
        load(fin)
    };
    let voices = crate::voices::model_path(cfg).map(|model| -> VoiceLoad {
        (Box::new(move || crate::voices::load(&model)), prints.clone())
    });
    start_lanes(fin, draft.map(load), voices, hub, after)
}

/// `loaded`, or when the GPU had no room for it, `instead`, saying so in the window.
fn or_instead(
    loaded: anyhow::Result<Box<dyn Hear>>,
    hub: &Hub,
    instead: impl FnOnce() -> anyhow::Result<Box<dyn Hear>>,
) -> anyhow::Result<Box<dyn Hear>> {
    match loaded {
        Err(e) if e.downcast_ref::<crate::stt::NoGpuRoom>().is_some() => {
            let why = format!("{e:#}; Parakeet recognises instead");
            let other = instead().map_err(|other| e.context(format!("{other:#}")))?;
            tracing::warn!("{why}");
            hub.notice(Some(&why));
            Ok(other)
        }
        r => r,
    }
}

/// The lanes, what they hand back, and their threads.
type Started = (Lanes, mpsc::Receiver<Msg>, Vec<std::thread::JoinHandle<()>>);

/// How to load the voice print model, and the voices it is matched against.
type VoiceLoad = (
    Box<dyn FnOnce() -> Option<Box<dyn crate::voices::Print>> + Send>,
    Arc<Mutex<crate::voices::Prints>>,
);

/// A recogniser's name for the log, and how to load it.
type Engine = (String, Box<dyn FnOnce() -> anyhow::Result<Box<dyn Hear>> + Send>);

fn start_lanes(
    fin: Engine,
    draft: Option<Engine>,
    voices: Option<VoiceLoad>,
    hub: &Hub,
    after: Vec<std::thread::JoinHandle<()>>,
) -> anyhow::Result<Started> {
    let (heard_tx, heard_rx) = mpsc::channel(16);
    let after = Arc::new(Mutex::new(after));
    let left = Left {
        finals: Arc::default(),
        drafts: Arc::default(),
        draft_up: Arc::new(AtomicBool::new(draft.is_some())),
        loaded: Arc::new(AtomicBool::new(false)),
    };
    let (fin_tx, fin_rx) = std::sync::mpsc::sync_channel::<Job>(JOB_QUEUE);
    let mut threads = vec![spawn_recogniser(
        fin,
        Pass::Final,
        after.clone(),
        fin_rx,
        heard_tx.clone(),
        hub.clone(),
        left.clone(),
    )?];
    let drafts = match draft {
        Some(c) => {
            let (tx, rx) = std::sync::mpsc::sync_channel::<Job>(JOB_QUEUE);
            threads.push(spawn_recogniser(
                c,
                Pass::Draft,
                after,
                rx,
                heard_tx.clone(),
                hub.clone(),
                left.clone(),
            )?);
            Some(tx)
        }
        None => None,
    };
    let voices = match voices {
        Some(v) => {
            let (tx, rx) = std::sync::mpsc::sync_channel::<Job>(JOB_QUEUE);
            threads.push(spawn_voices(v, rx, heard_tx)?);
            Some(tx)
        }
        None => None,
    };
    Ok((Lanes { finals: fin_tx, drafts, voices, left }, heard_rx, threads))
}

/// Numbers the call's voices on a thread of its own, so a voice print never holds up the text.
fn spawn_voices(
    (load, prints): VoiceLoad,
    jobs: std::sync::mpsc::Receiver<Job>,
    heard: mpsc::Sender<Msg>,
) -> anyhow::Result<std::thread::JoinHandle<()>> {
    Ok(std::thread::Builder::new().name("lma-voices".into()).spawn(move || {
        let Some(model) = load() else { return };
        while let Ok(job) = jobs.recv() {
            let print = model.print(&job.audio);
            let voice = prints.lock().expect("voices lock").place(print.as_deref());
            if let Some(voice) = voice
                && heard.blocking_send(Msg::Voice { id: job.id, voice }).is_err()
            {
                return;
            }
        }
    })?)
}

/// Loads the engine on its own thread and recognises one utterance at a time there, so a
/// slow model never holds up capture or the runtime. An engine that does not load still
/// takes its queue, so nothing waits on it.
fn spawn_recogniser(
    (label, load): Engine,
    pass: Pass,
    after: Arc<Mutex<Vec<std::thread::JoinHandle<()>>>>,
    jobs: std::sync::mpsc::Receiver<Job>,
    heard: mpsc::Sender<Msg>,
    hub: Hub,
    left: Left,
) -> anyhow::Result<std::thread::JoinHandle<()>> {
    let name = match pass {
        Pass::Final => "lma-stt",
        Pass::Draft => "lma-stt-draft",
    };
    Ok(std::thread::Builder::new().name(name.into()).spawn(move || {
        for old in after.lock().expect("recogniser handover lock").drain(..) {
            let _ = old.join();
        }
        // Replaced again while it waited: not worth loading a model for.
        let mut first = match jobs.try_recv() {
            Ok(job) => Some(job),
            Err(std::sync::mpsc::TryRecvError::Disconnected) => return,
            Err(std::sync::mpsc::TryRecvError::Empty) => None,
        };
        let began = Instant::now();
        let mut engine = match load() {
            Ok(e) => {
                tracing::info!(engine = %label, secs = began.elapsed().as_secs_f32(), "speech recognition ready");
                Some(e)
            }
            Err(e) => {
                tracing::error!(engine = %label, "speech recognition: {e:#}");
                let what = match pass {
                    Pass::Draft => {
                        left.draft_up.store(false, Ordering::SeqCst);
                        "quick drafts are off"
                    }
                    Pass::Final if left.draft_up.load(Ordering::SeqCst) => {
                        "accurate recognition is off, drafts are kept"
                    }
                    Pass::Final => "speech recognition is off",
                };
                hub.notice(Some(&format!("{what}: {e:#}")));
                None
            }
        };
        if pass == Pass::Final {
            left.loaded.store(true, Ordering::SeqCst);
        }
        let backlog = match pass {
            Pass::Final => &left.finals,
            Pass::Draft => &left.drafts,
        };
        // Whether the window was told that recognition stopped.
        #[cfg(feature = "whisper")]
        let mut told = false;
        while let Some(job) = first.take().or_else(|| jobs.recv().ok()) {
            let t = Instant::now();
            let text = engine.as_mut().and_then(|e| match e.hear(&job.audio) {
                Ok(h) => {
                    tracing::debug!(?pass, ms = t.elapsed().as_millis(), lang = ?h.lang, "heard");
                    Some(h.text).filter(|t| !t.trim().is_empty())
                }
                Err(e) => {
                    tracing::warn!(?pass, "recognition failed: {e:#}");
                    #[cfg(feature = "whisper")]
                    if !told && e.downcast_ref::<crate::stt::worker::Stopped>().is_some() {
                        told = true;
                        let what = if pass == Pass::Final && left.draft_up.load(Ordering::SeqCst) {
                            "accurate recognition is off, drafts are kept"
                        } else {
                            "speech recognition is off"
                        };
                        hub.notice(Some(&format!("{what}: {e:#}")));
                    }
                    None
                }
            });
            // Only a final pass with a draft behind it has something to say about silence.
            let keeps_draft = pass == Pass::Final && left.draft_up.load(Ordering::SeqCst);
            if text.is_none() && !keeps_draft {
                match pass {
                    // The words are still owed: the final text settles them, unless this
                    // draft was meant to be the final text.
                    Pass::Draft if !job.promote => {}
                    Pass::Draft => backlog.done(job.id),
                    Pass::Final => {
                        left.finals.done(job.id);
                        left.drafts.done(job.id);
                    }
                }
                continue;
            }
            let end = job.at + Duration::from_secs_f64(job.audio.len() as f64 / f64::from(SAMPLE_RATE));
            let h = Heard {
                pass,
                id: job.id,
                who: job.who,
                at: job.at,
                end,
                text,
                promote: job.promote,
            };
            if heard.blocking_send(Msg::Heard(h)).is_err() {
                return;
            }
        }
    })?)
}

/// Where recognised text goes. Deliberately without the job queues: holding them here would
/// keep a replaced recogniser thread, and its model, alive for good.
#[derive(Clone)]
struct Listener {
    hub: Hub,
    transcript: Arc<Mutex<Transcript>>,
    commands: mpsc::Sender<Command>,
    auto: Arc<AtomicBool>,
    show_drafts: Arc<AtomicBool>,
    left: Left,
}

impl Feed {
    fn listener(&self) -> Listener {
        Listener {
            hub: self.hub.clone(),
            transcript: self.transcript.clone(),
            commands: self.commands.clone(),
            auto: self.auto.clone(),
            show_drafts: self.show_drafts.clone(),
            left: self.lanes.left.clone(),
        }
    }
}

/// Puts what was heard into the transcript and the subtitles, the final text over the draft,
/// and asks by itself when Auto is on and someone else asked a question.
async fn take_heard(mut heard: mpsc::Receiver<Msg>, feed: Listener) {
    const AUTO_COOLDOWN: Duration = Duration::from_secs(20);
    let mut last_auto: Option<Instant> = None;
    while let Some(msg) = heard.recv().await {
        let h = match msg {
            Msg::Heard(h) => h,
            Msg::Voice { id, voice } => {
                let seg = feed.transcript.lock().expect("transcript lock").voice(id, voice);
                if let Some(seg) =
                    seg.filter(|s| !s.draft || feed.show_drafts.load(Ordering::Relaxed))
                {
                    feed.hub.subtitle(subtitle(&seg));
                }
                continue;
            }
        };
        let (seg, echo) = {
            let mut tr = feed.transcript.lock().expect("transcript lock");
            let seg = if h.pass == Pass::Draft && !h.promote {
                tr.draft(h.id, h.at, h.who, h.text.as_deref().unwrap_or_default())
            } else {
                tr.confirm(h.id, h.at, h.who, h.text.as_deref())
            };
            tr.ended(h.id, h.end);
            let echo = seg.as_ref().and_then(|s| tr.take_echo(s.id));
            (seg, echo)
        };
        // A final text also settles a draft that never came.
        if h.pass == Pass::Final {
            feed.left.finals.done(h.id);
        }
        feed.left.drafts.done(h.id);
        if let Some(echo) = echo {
            feed.hub.drop_subtitle(echo);
        }
        let Some(seg) = seg.filter(|s| echo != Some(s.id)) else { continue };
        if seg.draft && !feed.show_drafts.load(Ordering::Relaxed) {
            continue;
        }
        feed.hub.subtitle(subtitle(&seg));
        if !seg.draft
            && seg.who != Some(Speaker::Me)
            && feed.auto.load(Ordering::Relaxed)
            && looks_like_question(&seg.text)
            && last_auto.is_none_or(|t| t.elapsed() >= AUTO_COOLDOWN)
        {
            last_auto = Some(Instant::now());
            let _ = feed.commands.try_send(Command::Ask);
        }
    }
}

fn subtitle(seg: &crate::transcript::Segment) -> Subtitle {
    Subtitle {
        id: seg.id,
        who: seg.who,
        text: seg.text.clone(),
        draft: seg.draft,
        voice: seg.voice,
    }
}

async fn core(
    opts: Options,
    hub: Hub,
    ui: Option<Proxy>,
    (cmd_tx, mut cmd_rx): (mpsc::Sender<Command>, mpsc::Receiver<Command>),
    mut settings_rx: mpsc::Receiver<Settings>,
) -> anyhow::Result<()> {
    let mut cfg = opts.config;
    cfg.llm.docs = crate::context::load(&crate::context::dir());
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
        stt_threads,
        warming: None,
        warmed: None,
        windows: Arc::default(),
        ollama: crate::local::Server::start(),
    };
    core.warm_local();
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
    if let Some(h) = core.warming.take() {
        h.abort();
    }
    // Before the runtime's own short shutdown: Ollama gets its time to stop its runners.
    tokio::task::block_in_place(|| core.ollama.stop());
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
    let cut = || Cutter::new(cfg.stt.silence_dbfs, crate::stt::vad_path(&cfg.stt).as_deref());
    let cutters = (cut(), cut());
    tracing::info!(silero = cutters.0.is_silero(), "speech cutting");
    tokio::spawn(pipeline(rx, flush_rx, labelled, cutters, feed));
    Ok(AudioGuard { _capture: capture, _sink: sink, flush })
}

/// Cuts each stream into utterances and hands them to the recogniser. With separate streams
/// the microphone is "me" and the system output "them"; a mixed stream is nobody in
/// particular.
async fn pipeline(
    mut rx: mpsc::Receiver<Block>,
    mut flush: mpsc::Receiver<oneshot::Sender<()>>,
    labelled: bool,
    (mut mic, mut system): (Cutter, Cutter),
    feed: Feed,
) {
    // Utterance starts count samples from here.
    let began = feed.started.elapsed();
    let me = labelled.then_some(Speaker::Me);
    let them = labelled.then_some(Speaker::Them);
    let hand_over = |who: Option<Speaker>, u: crate::audio::utter::Utterance| {
        hand_over(
            &feed,
            who,
            began + Duration::from_secs_f64(u.start as f64 / f64::from(SAMPLE_RATE)),
            u.audio,
        );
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
                    for u in cut.flush() {
                        hand_over(who, u);
                    }
                }
                let _ = ack.send(());
            }
        }
    }
}

/// Gives an utterance to the final pass and, in hybrid, to the draft pass. When the final
/// pass is behind, the draft becomes the final text rather than the words being lost.
fn hand_over(feed: &Feed, who: Option<Speaker>, at: Duration, audio: Vec<f32>) {
    let id = feed.next_id.fetch_add(1, Ordering::SeqCst) + 1;
    give(&feed.lanes, id, who, at, audio.into());
    // Published only now that the backlogs hold it: an ask reading it must find it there.
    feed.last_id.fetch_max(id, Ordering::SeqCst);
}

fn give(lanes: &Lanes, id: u64, who: Option<Speaker>, at: Duration, audio: Arc<[f32]>) {
    if let Some(voices) = lanes.voices.as_ref().filter(|_| who == Some(Speaker::Them)) {
        // Behind on prints: this one goes unnumbered rather than late.
        let _ = voices.try_send(Job { id, who, at, audio: audio.clone(), promote: false });
    }
    let left = &lanes.left;
    // Both owed before either lane can answer: a fast final settles the draft's debt too.
    left.finals.add(id);
    if lanes.drafts.is_some() {
        left.drafts.add(id);
    }
    let job = Job { id, who, at, audio: audio.clone(), promote: false };
    let promote = match lanes.finals.try_send(job) {
        Ok(()) => false,
        Err(e) => {
            left.finals.done(id);
            if matches!(e, std::sync::mpsc::TrySendError::Full(_)) {
                tracing::warn!("accurate recognition is behind on utterance {id}");
            }
            true
        }
    };
    let Some(drafts) = &lanes.drafts else {
        if promote {
            tracing::warn!("speech recognition is behind; an utterance was dropped");
        }
        return;
    };
    // Owed until the draft or the final text is in, so an ask on drafts still gets the words.
    if let Err(e) = drafts.try_send(Job { id, who, at, audio, promote }) {
        if promote {
            left.drafts.done(id);
        }
        if matches!(e, std::sync::mpsc::TrySendError::Full(_)) {
            tracing::warn!("quick drafts are behind; utterance {id} has none");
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
            Ok(mut cfg) => {
                // The window imports documents straight into the store and then sends this.
                cfg.llm.docs = crate::context::load(&crate::context::dir());
                cfg
            }
            Err(e) => {
                tracing::warn!("settings not applied: {e:#}");
                // A document imported while another edit is still wrong is used all the same.
                self.cfg.llm.docs = crate::context::load(&crate::context::dir());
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
        self.cfg = cfg;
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
                if !(llm.screenshot && router.wants_image()) {
                    return None;
                }
                match portal.as_ref() {
                    Some(conn) => grab_screen(conn, ui.as_ref(), llm.max_image_edge).await,
                    None => None,
                }
            };
            let image = llm.screenshot && router.wants_image();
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
            };
            let result = answer(job, &hub, &router, &transcript, &left, shot, &current).await;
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

/// One ask, once the words said before it are in.
struct AskJob<'a> {
    kind: AskKind,
    find_question: bool,
    llm: &'a crate::config::LlmConfig,
    /// The meeting clock's start.
    started: Instant,
    /// The newest utterance said before the ask.
    upto: u64,
    /// When the ask was made.
    began: Instant,
    budget: Budget,
    /// For a local model that takes over, when one can.
    fallback: Option<Budget>,
    /// Whether a screenshot may go with it.
    image: bool,
}

/// How much of each part one ask may send.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Budget {
    /// Of each document.
    pub docs: usize,
    /// Of earlier answers.
    history: usize,
    /// Of the whole prompt; the transcript gets what is left.
    total: Option<usize>,
    /// The transcript always gets this much, however long the rest is.
    floor: usize,
}

impl Budget {
    const CLOUD: Self =
        Self { docs: crate::config::DOC_CHARS, history: HISTORY_CHARS, total: None, floor: 0 };
    /// A screenshot counts as this much text: Gemma 3 takes 256 tokens per image.
    const IMAGE: usize = 600;
    /// The headings and notes `build_prompt` puts around the parts.
    const FRAME: usize = 300;

    /// For a local model with a window of `tokens`. Ollama drops the middle of a longer prompt,
    /// system prompt and question with it. Russian, English and transcripts measured 2.2 to 3
    /// characters a token on Gemma 3 and Qwen 2.5.
    pub fn local(tokens: usize) -> Self {
        let total = tokens.saturating_sub(crate::local::ANSWER_TOKENS as usize) * 22 / 10;
        Self {
            docs: (total / 4).min(crate::config::DOC_CHARS),
            history: (total / 12).min(HISTORY_CHARS),
            total: Some(total),
            floor: total / 5,
        }
    }

    /// How long the transcript may be when the rest of the prompt takes `used` characters.
    fn transcript(&self, used: usize, max: usize) -> usize {
        match self.total {
            None => max,
            Some(total) => total.saturating_sub(used).max(self.floor).min(max),
        }
    }
}

/// What an ask sends from the transcript.
struct Said {
    question: Option<String>,
    text: String,
    /// Utterances that went in as drafts, with their draft text.
    drafts: Vec<(u64, String)>,
}

impl AskJob<'_> {
    fn question(&self, transcript: &Mutex<Transcript>) -> Option<String> {
        let tr = transcript.lock().expect("transcript lock");
        self.find_question.then(|| tr.last_question(3).map(str::to_owned)).flatten()
    }

    /// The last few lines, to tell the language of the meeting now.
    fn recent(&self, transcript: &Mutex<Transcript>) -> String {
        transcript.lock().expect("transcript lock").last_words(3)
    }

    /// The system prompt, the task and the transcript for this ask, as the transcript is now,
    /// within the budget: documents give way before the transcript drops below its floor.
    fn compose(
        &self,
        budget: Budget,
        transcript: &Mutex<Transcript>,
        asked: Option<&str>,
        earlier: &str,
    ) -> (String, String, Said) {
        let llm = self.llm;
        let task = match self.kind {
            AskKind::Hint => pointed(
                &llm.task,
                asked,
                self.find_question,
                &self.recent(transcript),
                llm.answer_language == crate::config::AnswerLanguage::Auto,
            ),
            AskKind::Solve => llm.solve_task.clone(),
        };
        let fixed = task.chars().count()
            + earlier.chars().count()
            + Budget::FRAME
            + if self.image { Budget::IMAGE } else { 0 };
        let mut docs = budget.docs;
        let (system, used) = loop {
            let system = llm.system_with(docs);
            let used = fixed + system.chars().count();
            let over = budget.total.map_or(0, |t| (used + budget.floor).saturating_sub(t));
            if over == 0 || docs == 0 {
                break (system, used);
            }
            // Two documents share the cut.
            docs = docs.saturating_sub(over.div_ceil(2));
        };
        let said = self.read(transcript, budget.transcript(used, llm.max_transcript_chars));
        (system, task, said)
    }

    /// The prompt for the first provider, with its local variant when a local model may take
    /// over, and what went into it.
    fn prompt(
        &self,
        transcript: &Mutex<Transcript>,
        asked: Option<&str>,
        history: &[Turn],
        image: Option<Vec<u8>>,
    ) -> (Prompt, Said) {
        let earlier = render_history(history, self.budget.history);
        let (system, task, said) = self.compose(self.budget, transcript, asked, &earlier);
        let mut prompt = build_prompt(&system, &task, &said.text, &earlier, image.clone());
        if let Some(b) = self.fallback {
            let earlier = render_history(history, b.history);
            let (system, task, local) = self.compose(b, transcript, asked, &earlier);
            prompt.local =
                Some(Box::new(build_prompt(&system, &task, &local.text, &earlier, image)));
        }
        (prompt, said)
    }

    fn read(&self, transcript: &Mutex<Transcript>, chars: usize) -> Said {
        let tr = transcript.lock().expect("transcript lock");
        let window = Duration::from_secs(u64::from(self.llm.context_secs));
        let from = if window.is_zero() {
            Duration::ZERO
        } else {
            self.started.elapsed().saturating_sub(window)
        };
        Said {
            question: self.find_question.then(|| tr.last_question(3).map(str::to_owned)).flatten(),
            text: tr.render_since(chars, from),
            drafts: tr.drafts(self.upto),
        }
    }
}

/// Asks and streams the answer into the hub. With `wait_for = "speculate"` it asks with the
/// drafts at once; if the accurate text then changes a term in them before any answer text has
/// come, that request is dropped and the question asked again, once, with the accurate text.
async fn answer(
    job: AskJob<'_>,
    hub: &Hub,
    router: &Router,
    transcript: &Mutex<Transcript>,
    left: &Left,
    shot: impl std::future::Future<Output = Option<Vec<u8>>>,
    current: &(dyn Fn() -> bool + Sync),
) -> Result<(), crate::llm::LlmError> {
    let llm = job.llm;
    let asked = job.question(transcript);
    hub.ask_begin(job.kind, asked.as_deref(), llm.remember);
    let history = if llm.remember { hub.snapshot().turns } else { Arc::default() };
    let image = shot.await;
    let (first, said) = job.prompt(transcript, asked.as_deref(), &history, image.clone());
    let speculating = llm.wait_for == WaitFor::Speculate && !said.drafts.is_empty();
    let corrected = async {
        let deadline = tokio::time::Instant::from_std(job.began + SETTLE_LIMIT);
        if !left.finals.wait(job.upto, deadline).await {
            return false;
        }
        let tr = transcript.lock().expect("transcript lock");
        // Together, so a one-word filler does not count as a fifth of what was said.
        let draft: Vec<&str> = said.drafts.iter().map(|(_, d)| d.as_str()).collect();
        let now: Vec<&str> =
            said.drafts.iter().map(|(id, d)| tr.text_of(*id).unwrap_or(d)).collect();
        crate::transcript::changes_meaning(&draft.join(" "), &now.join(" "))
    };
    match stream(router, &first, hub, job.began, current, speculating.then_some(corrected)).await {
        Some(result) => result,
        None => {
            // The question itself may be one of the words that changed.
            let asked = job.question(transcript);
            let (prompt, again) = job.prompt(transcript, asked.as_deref(), &history, image);
            tracing::info!("the accurate text changed a term; asking again");
            hub.answer_again(again.question.as_deref());
            let none: Option<std::future::Ready<bool>> = None;
            stream(router, &prompt, hub, job.began, current, none).await.unwrap_or(Ok(()))
        }
    }
}

/// Streams one request into the hub. `None` when `restart` said yes before any answer text
/// came; the request is dropped then.
async fn stream(
    router: &Router,
    prompt: &crate::llm::Prompt,
    hub: &Hub,
    began: Instant,
    current: &(dyn Fn() -> bool + Sync),
    restart: Option<impl std::future::Future<Output = bool>>,
) -> Option<Result<(), crate::llm::LlmError>> {
    // Consumed in this same task: aborting a superseded ask must also drop its queued
    // deltas, or they would land in the next answer.
    let (tx, mut rx) = mpsc::channel::<LlmEvent>(64);
    let ask = router.ask(prompt, tx);
    tokio::pin!(ask);
    let restart = async {
        match restart {
            Some(r) => r.await,
            None => std::future::pending().await,
        }
    };
    tokio::pin!(restart);
    let (mut result, mut texted, mut watching) = (None, false, true);
    loop {
        tokio::select! {
            // Events first: a delta already sent means the answer has begun.
            biased;
            ev = rx.recv() => {
                let Some(ev) = ev else { break };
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
                        if !texted {
                            texted = true;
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
            r = &mut ask, if result.is_none() => result = Some(r),
            again = &mut restart, if watching && !texted => {
                if again {
                    return None;
                }
                watching = false;
            }
        }
    }
    Some(result.unwrap_or(Ok(())))
}

/// Waits for the words said up to utterance `upto` in the text `wait_for` asks for. The
/// draft is always waited for: when the final pass keeps a draft, the draft is the only text.
async fn settle(left: &Left, upto: u64, wait_for: WaitFor, deadline: Instant) {
    let deadline = tokio::time::Instant::from_std(deadline);
    let drafts = left.draft_up.load(Ordering::SeqCst);
    if drafts {
        left.drafts.wait(upto, deadline).await;
    }
    if wait_for == WaitFor::Final || !drafts {
        left.finals.wait(upto, deadline).await;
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

/// What a Hint asks for when nobody asked Me anything.
const NOTES_TASK: &str = "Nobody asked the participant (Me) a question just now. In two short \
lines note what the other side (Them) said last. These are notes for Me to read, not words to \
say: no first person, no greeting, no reply.";

/// "Russian" or "English" by the letters of `text`; `None` when it has none.
fn language_of(text: &str) -> Option<&'static str> {
    let letters = text.chars().filter(|c| c.is_alphabetic());
    let (mut ru, mut other) = (0, 0);
    for c in letters {
        if matches!(c, 'а'..='я' | 'А'..='Я' | 'ё' | 'Ё') { ru += 1 } else { other += 1 }
    }
    match (ru, other) {
        (0, 0) => None,
        // Latin terms are common inside Russian speech.
        (ru, other) if ru * 3 >= other => Some("Russian"),
        _ => Some("English"),
    }
}

/// The Hint task with what the transcript says about the question: the question itself and its
/// language when one was found, or that none was when it was looked for. Small models otherwise
/// answer an older question, answer in the meeting's language, or reply where nothing was asked.
/// `recent` is the last few lines, for the language of notes; `auto_language` is off when the
/// answer language is fixed in the settings.
pub fn pointed(
    task: &str,
    question: Option<&str>,
    searched: bool,
    recent: &str,
    auto_language: bool,
) -> String {
    let (mut out, lang) = match question {
        Some(q) => {
            let q = q.trim();
            (format!("{task}\n\nThe question to answer now: \"{q}\""), language_of(q))
        }
        // Told after the default task, which is all about replying, models still replied.
        None if searched && task == crate::config::DEFAULT_TASK => {
            (NOTES_TASK.to_owned(), language_of(recent))
        }
        None if searched => (format!("{task}\n\n{NOTES_TASK}"), language_of(recent)),
        None => return task.to_owned(),
    };
    if auto_language && let Some(lang) = lang {
        out.push_str(&format!("\nWrite it in {lang}."));
    }
    out
}

/// `earlier` is the conversation so far, from `render_history`.
pub fn build_prompt(
    system: &str,
    task: &str,
    transcript: &str,
    earlier: &str,
    image: Option<Vec<u8>>,
) -> Prompt {
    let body = if transcript.trim().is_empty() { "(nothing transcribed yet)" } else { transcript };
    let mut text = format!("{task}\n\n");
    if !earlier.is_empty() {
        text.push_str("Earlier in this conversation you were asked and answered, oldest first:\n");
        text.push_str(earlier);
        text.push('\n');
    }
    text.push_str(&format!("Meeting transcript, oldest first:\n{body}\n"));
    if image.is_some() {
        text.push_str(
            "\nThe attached image is a screenshot of the participant's screen right now.\n",
        );
    }
    Prompt { system: system.to_owned(), text, image_png: image, local: None }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn prompt_of(
        system: &str,
        task: &str,
        text: &str,
        history: &[Turn],
        image: Option<Vec<u8>>,
    ) -> Prompt {
        build_prompt(system, task, text, &render_history(history, HISTORY_CHARS), image)
    }

    fn soon(ms: u64) -> tokio::time::Instant {
        tokio::time::Instant::now() + Duration::from_millis(ms)
    }

    use futures_util::StreamExt;

    #[tokio::test]
    async fn an_ask_waits_for_the_words_said_before_it_but_not_forever() {
        let backlog = Arc::new(Backlog::default());
        let t = Instant::now();
        backlog.wait(5, soon(1000)).await;
        assert!(t.elapsed() < Duration::from_millis(50), "nothing pending, no wait");
        backlog.add(1);
        backlog.add(2);
        backlog.add(3);
        let b = backlog.clone();
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(100)).await;
            b.done(1);
            tokio::time::sleep(Duration::from_millis(100)).await;
            b.done(2);
        });
        let t = Instant::now();
        backlog.wait(2, soon(2000)).await;
        let waited = t.elapsed();
        assert!(
            waited >= Duration::from_millis(190) && waited < Duration::from_secs(1),
            "utterance 3 came after the ask and does not hold it: {waited:?}"
        );
        let t = Instant::now();
        backlog.wait(3, soon(150)).await;
        assert!(t.elapsed() < Duration::from_millis(400), "a stuck utterance does not hold it");
        backlog.done(7);
        backlog.done(1);
        assert_eq!(*backlog.pending.lock().unwrap(), [3].into(), "stray results change nothing");
    }

    struct Fake {
        text: &'static str,
        delay: Duration,
    }

    impl Hear for Fake {
        fn hear(&mut self, _: &[f32]) -> anyhow::Result<crate::stt::Heard> {
            std::thread::sleep(self.delay);
            Ok(crate::stt::Heard { text: self.text.into(), lang: None })
        }
    }

    fn fake(text: &'static str, ms: u64) -> Engine {
        let delay = Duration::from_millis(ms);
        ("fake".into(), Box::new(move || Ok(Box::new(Fake { text, delay }) as Box<dyn Hear>)))
    }

    fn broken() -> Engine {
        ("broken".into(), Box::new(|| anyhow::bail!("no model at /nowhere")))
    }

    #[test]
    fn whisper_without_gpu_room_gives_way_to_the_other_engine_and_says_so() {
        let full = || -> anyhow::Result<Box<dyn Hear>> {
            Err(crate::stt::NoGpuRoom { need: 900 << 20, free: Some(300 << 20) }.into())
        };
        let other = || -> anyhow::Result<Box<dyn Hear>> {
            Ok(Box::new(Fake { text: "other", delay: Duration::ZERO }))
        };
        let hub = Hub::new(8);
        let mut e = or_instead(full(), &hub, other).expect("the other engine");
        assert_eq!(e.hear(&[]).unwrap().text, "other");
        let notice = hub.snapshot().notice.expect("the window says why");
        assert!(notice.contains("900 MB needed, 300 MB free"), "{notice}");

        // Neither loads: both reasons come back.
        let hub = Hub::new(8);
        let err = or_instead(full(), &hub, || anyhow::bail!("no parakeet")).err().unwrap();
        let text = format!("{err:#}");
        assert!(text.contains("no parakeet") && text.contains("no room on the GPU"), "{text}");

        // Any other failure, or a Whisper that loaded, leaves the other engine alone.
        let hub = Hub::new(8);
        let called = std::cell::Cell::new(false);
        let failed = or_instead(Err(anyhow::anyhow!("broken file")), &hub, || {
            called.set(true);
            other()
        });
        assert!(failed.is_err() && !called.get());
        let loaded = or_instead(other(), &hub, || {
            called.set(true);
            other()
        });
        assert!(loaded.is_ok() && !called.get());
        assert_eq!(hub.snapshot().notice, None);
    }

    struct Rig {
        hub: Hub,
        transcript: Arc<Mutex<Transcript>>,
        feed: Feed,
        asks: mpsc::Receiver<Command>,
        threads: Vec<std::thread::JoinHandle<()>>,
    }

    fn rig(fin: Engine, draft: Option<Engine>) -> Rig {
        let hub = Hub::new(8);
        let transcript = Arc::new(Mutex::new(Transcript::default()));
        let (errors, _) = mpsc::channel(1);
        let (commands, asks) = mpsc::channel(4);
        let (lanes, heard_rx, threads) = start_lanes(fin, draft, None, &hub, Vec::new()).unwrap();
        let feed = Feed {
            hub: hub.clone(),
            transcript: transcript.clone(),
            errors,
            commands,
            started: Instant::now(),
            auto: Arc::new(AtomicBool::new(false)),
            show_drafts: Arc::new(AtomicBool::new(true)),
            next_id: Arc::new(AtomicU64::new(0)),
            last_id: Arc::new(AtomicU64::new(0)),
            prints: prints(),
            lanes,
        };
        tokio::spawn(take_heard(heard_rx, feed.listener()));
        Rig { hub, transcript, feed, asks, threads }
    }

    impl Rig {
        fn say(&self, who: Option<Speaker>) {
            hand_over(&self.feed, who, Duration::from_secs(1), vec![0.1; 1600]);
        }

        fn lines(&self) -> Vec<(u64, String, bool)> {
            self.hub.snapshot().subtitles.into_iter().map(|s| (s.id, s.text, s.draft)).collect()
        }

        async fn until(&self, what: &str, done: impl Fn(&Self) -> bool) {
            for _ in 0..300 {
                if done(self) {
                    return;
                }
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
            panic!("{what}: {:?}, notice {:?}", self.lines(), self.hub.snapshot().notice);
        }

        fn settled(&self) -> bool {
            let left = &self.feed.lanes.left;
            left.finals.pending.lock().unwrap().is_empty()
                && left.drafts.pending.lock().unwrap().is_empty()
        }
    }

    #[tokio::test]
    async fn the_draft_shows_first_and_the_final_text_takes_its_place() {
        let r = rig(fake("Redis упал", 150), Some(fake("Рейдис упал", 0)));
        r.say(Some(Speaker::Them));
        r.until("draft", |r| r.lines() == [(1, "Рейдис упал".into(), true)]).await;
        r.until("final", |r| r.lines() == [(1, "Redis упал".into(), false)]).await;
        r.until("settled", Rig::settled).await;
        let text = r.transcript.lock().unwrap().render(1000);
        assert_eq!(text, "[00:00:01] Them: Redis упал");
    }

    #[tokio::test]
    async fn when_the_accurate_pass_hears_nothing_or_is_missing_the_draft_stays() {
        for fin in [fake("  ", 0), broken()] {
            let r = rig(fin, Some(fake("Да.", 30)));
            r.say(None);
            r.until("draft kept as final", |r| r.lines() == [(1, "Да.".into(), false)]).await;
            r.until("settled", Rig::settled).await;
        }
        let r = rig(broken(), Some(fake("Да.", 0)));
        r.until("notice", |r| r.hub.snapshot().notice.is_some()).await;
        let notice = r.hub.snapshot().notice.unwrap();
        assert!(notice.starts_with("accurate recognition is off, drafts are kept"), "{notice}");
    }

    #[tokio::test]
    async fn without_drafts_the_accurate_text_comes_alone() {
        let r = rig(fake("Argo CD", 0), Some(broken()));
        r.until("draft pass down", |r| !r.feed.lanes.left.draft_up.load(Ordering::SeqCst)).await;
        r.say(None);
        r.until("final", |r| r.lines() == [(1, "Argo CD".into(), false)]).await;
        r.until("settled", Rig::settled).await;
        assert!(r.hub.snapshot().notice.unwrap().starts_with("quick drafts are off"));
        let r = rig(fake("   ", 0), Some(broken()));
        r.until("draft pass down", |r| !r.feed.lanes.left.draft_up.load(Ordering::SeqCst)).await;
        r.say(None);
        r.until("settled", Rig::settled).await;
        assert!(r.lines().is_empty() && r.transcript.lock().unwrap().len() == 0);
    }

    #[tokio::test]
    async fn a_busy_accurate_pass_leaves_the_draft_as_the_text() {
        let r = rig(fake("slow", 400), Some(fake("quick", 0)));
        for n in 1..=JOB_QUEUE + 3 {
            r.say(None);
            r.until("its draft", |r| r.transcript.lock().unwrap().len() == n).await;
        }
        // One is being heard, JOB_QUEUE wait, the rest could not be queued.
        let n = JOB_QUEUE as u64 + 3;
        r.until("the last one final from its draft", |r| {
            r.lines().last() == Some(&(n, "quick".into(), false))
        })
        .await;
        assert!(r.feed.lanes.left.finals.pending.lock().unwrap().iter().all(|id| *id < n));
    }

    #[tokio::test]
    async fn auto_answers_the_accurate_question_not_the_draft() {
        let mut r = rig(fake("What is a mutex?", 200), Some(fake("What is a mute ex", 0)));
        r.feed.auto.store(true, Ordering::Relaxed);
        r.say(Some(Speaker::Them));
        r.until("draft", |r| r.lines().first().is_some_and(|l| l.2)).await;
        assert!(r.asks.try_recv().is_err(), "a draft does not ask");
        r.until("final", |r| r.lines().first().is_some_and(|l| !l.2)).await;
        assert_eq!(r.asks.recv().await, Some(Command::Ask));
        let mut r = rig(fake("", 0), Some(fake("Why Rust?", 50)));
        r.feed.auto.store(true, Ordering::Relaxed);
        r.say(Some(Speaker::Them));
        let ask = tokio::time::timeout(Duration::from_secs(2), r.asks.recv()).await;
        assert_eq!(ask.ok().flatten(), Some(Command::Ask), "a kept draft is final text too");
    }

    #[tokio::test]
    async fn the_call_coming_back_through_the_microphone_is_not_shown_as_me() {
        let r = rig(
            fake("Как бы вы спроектировали сокращатель ссылок?", 50),
            Some(fake("Как бы вы", 0)),
        );
        r.say(Some(Speaker::Them));
        r.say(Some(Speaker::Me));
        r.until("settled", Rig::settled).await;
        let who: Vec<_> = r.hub.snapshot().subtitles.iter().map(|s| s.who).collect();
        assert_eq!(who, [Some(Speaker::Them)]);
        assert_eq!(r.transcript.lock().unwrap().len(), 1);
    }

    /// Numbers voices by the length of the audio: a stand-in for voice prints.
    struct ByLength;

    impl crate::voices::Print for ByLength {
        fn print(&self, audio: &[f32]) -> Option<Vec<f32>> {
            let mut v = vec![0.0; 8];
            v[audio.len() / 1600] = 1.0;
            Some(v)
        }
    }

    #[tokio::test]
    async fn the_call_s_voices_are_numbered_and_mine_is_not() {
        let hub = Hub::new(8);
        let voices: VoiceLoad =
            (Box::new(|| Some(Box::new(ByLength) as Box<dyn crate::voices::Print>)), prints());
        let (lanes, heard_rx, _t) =
            start_lanes(fake("final", 100), Some(fake("draft", 0)), Some(voices), &hub, Vec::new())
                .unwrap();
        let r = rig(fake("x", 0), None);
        let feed = Feed { lanes, hub: hub.clone(), ..r.feed.clone() };
        tokio::spawn(take_heard(heard_rx, feed.listener()));
        let left = feed.lanes.left.clone();
        // Apart in time, or the same text at once would be taken for an echo.
        let speak = |who, at: u64, secs: usize| {
            hand_over(&feed, Some(who), Duration::from_secs(at), vec![0.1; 1600 * secs]);
        };
        speak(Speaker::Them, 1, 1);
        speak(Speaker::Them, 10, 2);
        speak(Speaker::Me, 20, 3);
        settle(&left, 3, WaitFor::Final, Instant::now() + SETTLE_LIMIT).await;
        let got: Vec<_> =
            hub.snapshot().subtitles.iter().map(|s| (s.who, s.voice, s.draft)).collect();
        assert_eq!(
            got,
            [
                (Some(Speaker::Them), Some(1), false),
                (Some(Speaker::Them), Some(2), false),
                (Some(Speaker::Me), None, false)
            ],
            "the final text keeps the draft's voice"
        );
        assert_eq!(hub.snapshot().voices, 2);
        let text = r.transcript.lock().unwrap().render(1000);
        drop(feed);
        // Without drafts, and with a draft engine that is down, voices are still told.
        for draft in [None, Some(broken())] {
            let hub = Hub::new(8);
            let voices: VoiceLoad =
                (Box::new(|| Some(Box::new(ByLength) as Box<dyn crate::voices::Print>)), prints());
            let (lanes, heard_rx, _t) =
                start_lanes(fake("final", 50), draft, Some(voices), &hub, Vec::new()).unwrap();
            let feed = Feed { lanes, hub: hub.clone(), ..r.feed.clone() };
            tokio::spawn(take_heard(heard_rx, feed.listener()));
            hand_over(&feed, Some(Speaker::Them), Duration::from_secs(40), vec![0.1; 3200]);
            for _ in 0..200 {
                if hub.snapshot().subtitles.front().is_some_and(|s| s.voice.is_some()) {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
            assert_eq!(hub.snapshot().subtitles.front().and_then(|s| s.voice), Some(1));
        }
        assert!(text.contains("Them 1: final") && text.contains("Them 2: final"), "{text}");
        assert!(text.contains("Me: final"), "{text}");
    }

    #[tokio::test]
    async fn hidden_drafts_show_only_the_accurate_text() {
        let r = rig(fake("final", 150), Some(fake("draft", 0)));
        r.feed.show_drafts.store(false, Ordering::Relaxed);
        r.say(None);
        r.until("draft in the transcript", |r| r.transcript.lock().unwrap().len() == 1).await;
        assert!(r.lines().is_empty());
        r.until("final", |r| r.lines() == [(1, "final".into(), false)]).await;
    }

    #[tokio::test]
    async fn an_ask_waits_for_the_text_it_was_set_to() {
        let r = rig(fake("final", 300), Some(fake("draft", 0)));
        r.say(None);
        let left = r.feed.lanes.left.clone();
        let t = Instant::now();
        settle(&left, 1, WaitFor::Draft, Instant::now() + SETTLE_LIMIT).await;
        assert!(t.elapsed() < Duration::from_millis(200), "{:?}", t.elapsed());
        assert_eq!(r.transcript.lock().unwrap().render(100), "[00:00:01] draft");
        settle(&left, 1, WaitFor::Final, Instant::now() + SETTLE_LIMIT).await;
        assert_eq!(r.transcript.lock().unwrap().render(100), "[00:00:01] final");
        r.say(None);
        let t = Instant::now();
        settle(&left, 1, WaitFor::Final, Instant::now() + SETTLE_LIMIT).await;
        assert!(t.elapsed() < Duration::from_millis(50), "words after the ask do not count");
        let alone = rig(fake("only", 100), None);
        alone.say(None);
        let left = alone.feed.lanes.left.clone();
        settle(&left, 1, WaitFor::Draft, Instant::now() + SETTLE_LIMIT).await;
        assert_eq!(alone.transcript.lock().unwrap().render(100), "[00:00:01] only");
    }

    #[tokio::test]
    async fn an_ask_on_drafts_still_gets_words_the_draft_missed() {
        for draft in [fake("  ", 0), broken()] {
            let r = rig(fake("Kubernetes или Nomad?", 200), Some(draft));
            r.say(Some(Speaker::Them));
            let left = r.feed.lanes.left.clone();
            let upto = r.feed.last_id.load(Ordering::SeqCst);
            assert_eq!(upto, 1);
            settle(&left, upto, WaitFor::Draft, Instant::now() + SETTLE_LIMIT).await;
            let text = r.transcript.lock().unwrap().render(100);
            assert_eq!(text, "[00:00:01] Them: Kubernetes или Nomad?");
            r.until("settled", Rig::settled).await;
        }
    }

    #[tokio::test]
    async fn a_setting_replaced_before_it_loaded_never_loads() {
        let r = rig(fake("a", 0), None);
        let Rig { feed, threads, .. } = r;
        let loads = Arc::new(AtomicU64::new(0));
        let probe = |n: Arc<AtomicU64>| -> Engine {
            (
                "probe".into(),
                Box::new(move || {
                    n.fetch_add(1, Ordering::SeqCst);
                    Ok(Box::new(Fake { text: "c", delay: Duration::ZERO }) as Box<dyn Hear>)
                }),
            )
        };
        let hub = Hub::new(8);
        let (middle, _rx, middle_threads) =
            start_lanes(probe(loads.clone()), None, None, &hub, threads).unwrap();
        drop(middle);
        drop(feed);
        for t in middle_threads {
            while !t.is_finished() {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        }
        assert_eq!(loads.load(Ordering::SeqCst), 0);
    }

    #[tokio::test]
    async fn new_recognisers_load_after_the_old_ones_end() {
        let r = rig(fake("a", 0), Some(fake("b", 0)));
        let Rig { feed, threads, .. } = r;
        let loaded = Arc::new(Mutex::new(None));
        let mark = loaded.clone();
        let probe: Engine = (
            "probe".into(),
            Box::new(move || {
                *mark.lock().unwrap() = Some(Instant::now());
                Ok(Box::new(Fake { text: "c", delay: Duration::ZERO }) as Box<dyn Hear>)
            }),
        );
        let hub = Hub::new(8);
        let (_lanes, _rx, _new) = start_lanes(probe, None, None, &hub, threads).unwrap();
        tokio::time::sleep(Duration::from_millis(100)).await;
        assert!(loaded.lock().unwrap().is_none(), "the old queues are still held");
        let t = Instant::now();
        drop(feed);
        for _ in 0..200 {
            if loaded.lock().unwrap().is_some() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        assert!(loaded.lock().unwrap().is_some_and(|at| at >= t), "loaded once the old ended");
    }

    #[test]
    fn a_hint_names_the_question_and_its_language_or_that_there_was_none() {
        let ru = "[00:00:01] Them: У нас релизы каждый день";
        let p = pointed("Answer.", Some(" Сколько лет? "), true, ru, true);
        assert_eq!(
            p,
            "Answer.\n\nThe question to answer now: \"Сколько лет?\"\nWrite it in Russian."
        );
        let p = pointed("Answer.", Some("Have you used Kafka?"), true, ru, true);
        assert!(
            p.ends_with("\"Have you used Kafka?\"\nWrite it in English."),
            "the question's, not the meeting's: {p}"
        );
        let p = pointed("Answer.", Some("Вы писали на Java и Spring Boot?"), true, ru, true);
        assert!(p.ends_with("Write it in Russian."), "Latin words in a Russian question: {p}");
        let p = pointed("Answer.", Some("Have you used Kafka?"), true, ru, false);
        assert!(!p.contains("Write it in"), "a fixed answer language is left alone: {p}");
        assert!(!pointed("Answer.", Some("42?"), true, ru, true).contains("Write it in"));
        let p = pointed("Answer.", None, true, ru, true);
        assert_eq!(
            p,
            format!("Answer.\n\n{NOTES_TASK}\nWrite it in Russian."),
            "a task of the user's own is kept"
        );
        let p = pointed(crate::config::DEFAULT_TASK, None, true, "Them: we release daily", true);
        assert_eq!(p, format!("{NOTES_TASK}\nWrite it in English."), "the default one gives way");
        assert_eq!(pointed("Answer.", None, false, ru, true), "Answer.", "not looked for");
        assert_eq!(pointed(crate::config::DEFAULT_TASK, None, true, "", true), NOTES_TASK);
    }

    #[test]
    fn each_provider_in_line_gets_a_prompt_its_window_holds() {
        let provider = |name: &str, base: &str, model: &str| -> crate::llm::ProviderConfig {
            toml::from_str(&format!(
                "name = \"{name}\"\nkind = \"openai\"\nmodel = \"{model}\"\nbase_url = \"{base}\"\n"
            ))
            .unwrap()
        };
        let cloud = provider("deepseek", "https://api.deepseek.com", "chat");
        let big = provider("ollama", "http://127.0.0.1:11434/v1", "big:14b");
        let small = provider("ollama2", "http://127.0.0.1:11434/v1", "small:1b");
        let cfg = |list: Vec<crate::llm::ProviderConfig>| {
            let mut c = Config::default();
            c.llm.order = list.iter().map(|p| p.name.clone()).collect();
            c.llm.providers = list;
            c
        };
        let windows: std::collections::HashMap<String, usize> =
            [("big:14b".to_owned(), 16_384), ("small:1b".to_owned(), 2_048)].into();
        assert_eq!(budgets(&cfg(vec![cloud.clone()]), &windows), (Budget::CLOUD, None));
        assert_eq!(
            budgets(&cfg(vec![cloud.clone(), big.clone()]), &windows),
            (Budget::CLOUD, Some(Budget::local(16_384))),
            "a model of one's own with a long window gets it"
        );
        assert_eq!(
            budgets(&cfg(vec![cloud.clone(), big.clone(), small.clone()]), &windows),
            (Budget::CLOUD, Some(Budget::local(2_048))),
            "two may take over: the smaller window"
        );
        assert_eq!(
            budgets(&cfg(vec![big.clone(), cloud.clone()]), &windows),
            (Budget::local(16_384), None),
            "a cloud model after a local one gets the local prompt"
        );
        let unknown = provider("ollama", "http://127.0.0.1:11434/v1", "new:7b");
        assert_eq!(
            budgets(&cfg(vec![unknown]), &windows).0,
            Budget::local(crate::local::DEFAULT_WINDOW)
        );
    }

    #[test]
    fn a_local_prompt_gives_the_transcript_what_the_rest_leaves() {
        // 4096 tokens less 512 for the answer, at 2.2 characters a token.
        let l = Budget::local(4096);
        assert_eq!((l.total, l.docs, l.history, l.floor), (Some(7_884), 1_971, 657, 1_576));
        assert_eq!(l.transcript(4_000, 60_000), 3_884);
        assert_eq!(l.transcript(6_308, 60_000), 1_576);
        assert_eq!(l.transcript(6_309, 60_000), 1_576, "never below the floor");
        assert_eq!(l.transcript(50_000, 60_000), 1_576);
        assert_eq!(l.transcript(0, 1_000), 1_000, "nor above the config's own limit");
        assert_eq!(Budget::local(8192).total, Some(16_896), "a bigger window, more room");
        let huge = Budget::local(200_000);
        assert_eq!(
            (huge.docs, huge.history),
            (crate::config::DOC_CHARS, HISTORY_CHARS),
            "no more than a cloud model"
        );
        assert_eq!(Budget::local(100).total, Some(0));
        assert_eq!(Budget::CLOUD.transcript(50_000, 60_000), 60_000);
    }

    #[tokio::test]
    async fn asked_again_the_model_is_pointed_at_the_corrected_question() {
        let (prompts, _) = speculate_on(
            "Вы работали с Кафкой?",
            true,
            WaitFor::Speculate,
            400,
            "Вы работали с Kafka?",
            50,
        )
        .await;
        assert_eq!(prompts.len(), 2, "{prompts:?}");
        assert!(prompts[0].contains(r#"answer now: \"Вы работали с Кафкой?\""#), "{}", prompts[0]);
        assert!(prompts[1].contains(r#"answer now: \"Вы работали с Kafka?\""#), "{}", prompts[1]);
    }

    /// A long meeting with a long CV: what a local model gets must stay within its window and
    /// still hold the start of the CV and the question just asked.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_long_meeting_and_cv_fit_a_local_model_with_the_question_last() {
        let (router, got) = llm_server(0).await;
        let hub = Hub::new(8);
        let transcript = Arc::new(Mutex::new(Transcript::default()));
        {
            let mut tr = transcript.lock().unwrap();
            for i in 0..800u64 {
                let line = format!("обсуждаем задачу номер {i}, надо поправить конфиг и выкатить");
                tr.confirm(i, Duration::from_secs(i), Some(Speaker::Them), Some(&line));
            }
            tr.confirm(
                800,
                Duration::from_secs(800),
                Some(Speaker::Them),
                Some("Сколько лет вы пишете на Go?"),
            );
        }
        let left = Left {
            finals: Arc::default(),
            drafts: Arc::default(),
            draft_up: Arc::new(AtomicBool::new(false)),
            loaded: Arc::new(AtomicBool::new(true)),
        };
        let mut llm = crate::config::LlmConfig::default();
        llm.docs.cv =
            format!("Иван, Go 6 лет\n{}", "Компания: платежи, Kafka, PostgreSQL.\n".repeat(400));
        llm.docs.client = "Клиент: банк\n".repeat(600);
        llm.about = "Отвечай коротко и по делу, примеры на Go. ".repeat(36);
        let local = Budget::local(4096);
        for budget in [local, Budget::CLOUD] {
            got.lock().unwrap().clear();
            let job = AskJob {
                kind: AskKind::Hint,
                find_question: false,
                llm: &llm,
                started: Instant::now(),
                upto: 800,
                began: Instant::now(),
                budget,
                fallback: None,
                image: true,
            };
            answer(job, &hub, &router, &transcript, &left, async { None }, &|| true).await.unwrap();
            let body: serde_json::Value = serde_json::from_str(&got.lock().unwrap()[0]).unwrap();
            let text = |i: usize| body["messages"][i]["content"].as_str().unwrap().to_owned();
            let (system, user) = (text(0), text(1));
            let all = system.chars().count() + user.chars().count();
            assert!(system.contains("Иван, Go 6 лет") && system.contains("Клиент: банк"));
            assert!(user.trim_end().ends_with("Сколько лет вы пишете на Go?"), "{user}");
            if budget == local {
                assert!(all + Budget::IMAGE <= 7_884, "{all} characters for a local model");
                assert!(user.contains("earlier part of the meeting omitted"));
                assert!(user.chars().count() > local.floor);
            } else {
                assert!(all > 40_000, "a cloud model gets it all: {all}");
            }
        }
        // A cloud model first, a local one to take over: both prompts, each to its size.
        let job = AskJob {
            kind: AskKind::Hint,
            find_question: false,
            llm: &llm,
            started: Instant::now(),
            upto: 800,
            began: Instant::now(),
            budget: Budget::CLOUD,
            fallback: Some(local),
            image: false,
        };
        let (prompt, _) = job.prompt(&transcript, None, &[], None);
        let size = |p: &Prompt| p.system.chars().count() + p.text.chars().count();
        let small = prompt.local.as_deref().expect("a local variant");
        assert!(
            size(&prompt) > 40_000 && size(small) <= 7_884,
            "{} {}",
            size(&prompt),
            size(small)
        );
        assert!(small.text.trim_end().ends_with("Сколько лет вы пишете на Go?"));
        assert!(small.local.is_none());
    }

    /// Runs the interview cases of `bench/hints.toml` through local models with the prompt
    /// LMA builds, and prints each answer with its time. `LMA_HINT_MODELS` lists the models,
    /// `LMA_HINT_TASK` tries another Hint task.
    #[tokio::test(flavor = "multi_thread")]
    #[ignore = "needs Ollama with the models pulled"]
    async fn bench_hints() {
        #[derive(serde::Deserialize)]
        struct Bench {
            cv: String,
            client: String,
            case: Vec<Case>,
        }
        #[derive(serde::Deserialize)]
        struct Case {
            name: String,
            lines: Vec<String>,
            right: String,
        }
        let file = concat!(env!("CARGO_MANIFEST_DIR"), "/bench/hints.toml");
        let bench: Bench = toml::from_str(&std::fs::read_to_string(file).unwrap()).unwrap();
        let models = std::env::var("LMA_HINT_MODELS").unwrap_or_else(|_| {
            crate::local::CATALOG.iter().map(|k| k.name).collect::<Vec<_>>().join(",")
        });
        let mut llm = crate::config::LlmConfig::default();
        if let Ok(task) = std::env::var("LMA_HINT_TASK") {
            llm.task = task;
        }
        llm.docs =
            crate::context::Docs { cv: bench.cv.trim().into(), client: bench.client.trim().into() };
        let budget = Budget::local(crate::local::DEFAULT_WINDOW);
        let system = llm.system_with(budget.docs);
        for model in models.split(',') {
            let mut provider: crate::llm::ProviderConfig = toml::from_str(&format!(
                "name = \"ollama\"\nkind = \"openai\"\nmodel = \"{model}\"\nbase_url = \"http://127.0.0.1:11434/v1\"\n"
            ))
            .unwrap();
            provider.images = false;
            let router = Router::new(vec![provider], Timeouts::default()).unwrap();
            let warm =
                Prompt { system: system.clone(), text: "hi".into(), image_png: None, local: None };
            let (tx, mut rx) = mpsc::channel(64);
            let drain = async { while rx.recv().await.is_some() {} };
            let (r, ()) = tokio::join!(router.ask(&warm, tx), drain);
            r.unwrap();
            for case in &bench.case {
                let mut tr = Transcript::default();
                for (i, line) in case.lines.iter().enumerate() {
                    let (who, text) = match line.split_once(": ") {
                        Some(("Me", t)) => (Speaker::Me, t),
                        Some((_, t)) => (Speaker::Them, t),
                        None => (Speaker::Them, line.as_str()),
                    };
                    let i = i as u64;
                    tr.confirm(i, Duration::from_secs(i * 5), Some(who), Some(text));
                }
                let recent = tr.last_words(3);
                let task = pointed(&llm.task, tr.last_question(3), true, &recent, true);
                let used = system.chars().count() + task.chars().count();
                let text = tr.render_since(
                    budget.transcript(used, llm.max_transcript_chars),
                    Duration::ZERO,
                );
                let prompt = build_prompt(&system, &task, &text, "", None);
                let (tx, mut rx) = mpsc::channel(64);
                let t = Instant::now();
                let ask = router.ask(&prompt, tx);
                let mut answer = String::new();
                let mut first = None;
                let collect = async {
                    while let Some(e) = rx.recv().await {
                        if let crate::llm::LlmEvent::Delta(d) = e {
                            first.get_or_insert(t.elapsed());
                            answer.push_str(&d);
                        }
                    }
                };
                let (r, ()) = tokio::join!(ask, collect);
                r.unwrap();
                println!(
                    "=== {model} | {} | first {:.1} s, all {:.1} s\n  want: {}\n{}\n",
                    case.name,
                    first.unwrap_or_default().as_secs_f32(),
                    t.elapsed().as_secs_f32(),
                    case.right,
                    answer.trim()
                );
            }
        }
    }

    /// An OpenAI-style endpoint that sends "Hel" after `delay_ms` and "lo" 300 ms later, and
    /// the prompts it got.
    async fn llm_server(delay_ms: u64) -> (Router, Arc<Mutex<Vec<String>>>) {
        use axum::routing::post;
        let got = Arc::new(Mutex::new(Vec::new()));
        let seen = got.clone();
        let app = axum::Router::new().route(
            "/x/chat/completions",
            post(move |body: String| {
                let seen = seen.clone();
                async move {
                    seen.lock().unwrap().push(body);
                    tokio::time::sleep(Duration::from_millis(delay_ms)).await;
                    let chunks = [
                        (0, "data: {\"choices\":[{\"delta\":{\"content\":\"Hel\"}}]}\n\n"),
                        (300, "data: {\"choices\":[{\"delta\":{\"content\":\"lo\"}}]}\n\n"),
                        (0, "data: [DONE]\n\n"),
                    ];
                    let body = futures_util::stream::iter(chunks).then(|(ms, c)| async move {
                        tokio::time::sleep(Duration::from_millis(ms)).await;
                        Ok::<_, std::convert::Infallible>(c)
                    });
                    ([("content-type", "text/event-stream")], axum::body::Body::from_stream(body))
                }
            }),
        );
        let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = l.local_addr().unwrap();
        tokio::spawn(async move { axum::serve(l, app).await.unwrap() });
        let provider = crate::llm::ProviderConfig {
            name: "mock".into(),
            kind: crate::llm::Kind::Openai,
            model: "m".into(),
            base_url: Some(format!("http://{addr}/x")),
            api_key_env: None,
            images: true,
            max_tokens: None,
            effort: None,
            fallbacks: true,
            extra_body: None,
        };
        (Router::new(vec![provider], Timeouts::default()).unwrap(), got)
    }

    /// Asks about one drafted utterance whose accurate text, `fixed`, comes after `fix_ms`.
    async fn speculate(
        wait_for: WaitFor,
        llm_ms: u64,
        fixed: &'static str,
        fix_ms: u64,
    ) -> (Vec<String>, ViewStateAnswer) {
        speculate_on("отвалился Рейдис", false, wait_for, llm_ms, fixed, fix_ms).await
    }

    async fn speculate_on(
        drafted: &'static str,
        find_question: bool,
        wait_for: WaitFor,
        llm_ms: u64,
        fixed: &'static str,
        fix_ms: u64,
    ) -> (Vec<String>, ViewStateAnswer) {
        let (router, got) = llm_server(llm_ms).await;
        let hub = Hub::new(8);
        let transcript = Arc::new(Mutex::new(Transcript::default()));
        transcript.lock().unwrap().draft(1, Duration::from_secs(1), None, drafted);
        let left = Left {
            finals: Arc::default(),
            drafts: Arc::default(),
            draft_up: Arc::new(AtomicBool::new(true)),
            loaded: Arc::new(AtomicBool::new(true)),
        };
        left.finals.add(1);
        let (tr, l) = (transcript.clone(), left.clone());
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(fix_ms)).await;
            tr.lock().unwrap().confirm(1, Duration::from_secs(1), None, Some(fixed));
            l.finals.done(1);
        });
        let llm = crate::config::LlmConfig { wait_for, ..Default::default() };
        let job = AskJob {
            kind: AskKind::Hint,
            find_question,
            llm: &llm,
            started: Instant::now(),
            upto: 1,
            began: Instant::now(),
            budget: Budget::CLOUD,
            fallback: None,
            image: false,
        };
        let result = answer(job, &hub, &router, &transcript, &left, async { None }, &|| true).await;
        assert!(result.is_ok(), "{result:?}");
        let s = hub.snapshot();
        let prompts = got.lock().unwrap().clone();
        (prompts, ViewStateAnswer { answer: s.answer, first_token: s.first_token_ms })
    }

    #[derive(Debug, PartialEq)]
    struct ViewStateAnswer {
        answer: String,
        first_token: Option<u64>,
    }

    #[tokio::test]
    async fn a_corrected_term_before_the_answer_asks_again_once_with_the_accurate_text() {
        let (prompts, s) = speculate(WaitFor::Speculate, 400, "отвалился Redis", 50).await;
        assert_eq!(prompts.len(), 2, "{prompts:?}");
        assert!(prompts[0].contains("Рейдис") && prompts[1].contains("Redis"), "{prompts:?}");
        assert_eq!(s.answer, "Hello", "only the second answer");
        assert!(s.first_token.is_some_and(|ms| ms >= 400), "{s:?}");
    }

    #[tokio::test]
    async fn no_second_request_when_it_would_not_change_the_answer() {
        let (prompts, s) = speculate(WaitFor::Speculate, 300, "Отвалился рейдис.", 50).await;
        assert_eq!(prompts.len(), 1, "case and punctuation only");
        assert_eq!(s.answer, "Hello");
        let (prompts, s) = speculate(WaitFor::Speculate, 0, "отвалился Redis", 150).await;
        assert_eq!(prompts.len(), 1, "the answer had already begun");
        assert_eq!(s.answer, "Hello");
        let (prompts, _) = speculate(WaitFor::Draft, 300, "отвалился Redis", 50).await;
        assert_eq!(prompts.len(), 1, "draft only never asks again");
        let (prompts, _) = speculate(WaitFor::Speculate, 300, "отвалился Redis", 5000).await;
        assert_eq!(prompts.len(), 1, "an accurate text that never comes in time");
    }

    fn core(cfg: Config) -> Core {
        let hub = Hub::new(8);
        let (lanes, heard_rx, stt_threads) =
            start_recognisers(&cfg.stt, &hub, &prints(), Vec::new()).unwrap();
        let (errors, _) = mpsc::channel(1);
        let (commands, _) = mpsc::channel(1);
        let feed = Feed {
            hub: hub.clone(),
            transcript: Arc::default(),
            errors,
            commands,
            started: Instant::now(),
            auto: Arc::new(AtomicBool::new(false)),
            show_drafts: Arc::new(AtomicBool::new(cfg.stt.show_drafts)),
            next_id: Arc::default(),
            last_id: Arc::default(),
            prints: prints(),
            lanes,
        };
        tokio::spawn(take_heard(heard_rx, feed.listener()));
        Core {
            router: Arc::new(
                Router::new(cfg.ordered_providers().unwrap(), Timeouts::default()).unwrap(),
            ),
            base: cfg.clone(),
            cfg,
            keys_tx: None,
            config_path: "/nonexistent/config.toml".into(),
            hub,
            ui: None,
            transcript: feed.transcript.clone(),
            portal: None,
            url: None,
            asking: None,
            ask_gen: Arc::default(),
            audio: None,
            feed,
            stt_threads,
            warming: None,
            warmed: None,
            windows: Arc::default(),
            ollama: crate::local::Server::start(),
        }
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn the_local_model_leaves_the_gpu_before_whisper_reloads_and_comes_back_after() {
        use axum::routing::{get, post};
        let calls = Arc::new(Mutex::new(Vec::<String>::new()));
        let seen = calls.clone();
        let ps = r#"{"models":[{"name":"gemma3:4b","context_length":8192},
                                {"name":"qwen2.5:3b","context_length":2048}]}"#;
        let app = axum::Router::new()
            .route("/api/version", get(|| async { "{}" }))
            .route("/api/ps", get(move || async move { ps }))
            .route(
                "/api/generate",
                post(move |body: String| {
                    let seen = seen.clone();
                    async move {
                        let v: serde_json::Value = serde_json::from_str(&body).unwrap();
                        let what = if v["keep_alive"] == 0 { "unload" } else { "warm" };
                        seen.lock()
                            .unwrap()
                            .push(format!("{what} {}", v["model"].as_str().unwrap()));
                        "{}"
                    }
                }),
            );
        let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = l.local_addr().unwrap().port();
        tokio::spawn(async move { axum::serve(l, app).await.unwrap() });
        let mut base = Config::load(std::path::Path::new("/nonexistent/lma/config.toml")).unwrap();
        base.stt.engine = "placeholder".into();
        base.llm.order = vec!["ollama".into()];
        let ollama = base.llm.providers.iter_mut().find(|p| p.name == "ollama").unwrap();
        ollama.base_url = Some(format!("http://127.0.0.1:{port}/v1"));
        let mut core = core(base);
        let wait = |n: usize| {
            let calls = calls.clone();
            async move {
                for _ in 0..300 {
                    if calls.lock().unwrap().len() >= n {
                        return;
                    }
                    tokio::time::sleep(Duration::from_millis(10)).await;
                }
            }
        };
        let windows = core.windows.clone();
        let window_is = |model: &'static str, n: usize| {
            let windows = windows.clone();
            async move {
                for _ in 0..300 {
                    if windows.lock().unwrap().get(model) == Some(&n) {
                        return true;
                    }
                    tokio::time::sleep(Duration::from_millis(10)).await;
                }
                false
            }
        };
        core.warm_local();
        wait(1).await;
        assert_eq!(*calls.lock().unwrap(), ["warm gemma3:4b"]);
        assert!(window_is("gemma3:4b", 8192).await, "the window the model was loaded with");
        core.apply_settings(&Settings { words: Some("Kafka".into()), ..Settings::default() });
        let budget = budgets(&core.cfg, &core.windows.lock().unwrap()).0;
        assert_eq!(budget, Budget::local(8192), "the same model keeps its window");
        assert_eq!(calls.lock().unwrap()[1], "unload gemma3:4b", "out before the new recogniser");
        wait(3).await;
        assert_eq!(calls.lock().unwrap()[2], "warm gemma3:4b", "and back once it loaded");
        let qwen = Settings {
            models: [("ollama".to_owned(), "qwen2.5:3b".to_owned())].into(),
            ..Settings::default()
        };
        core.apply_settings(&qwen);
        wait(5).await;
        assert_eq!(calls.lock().unwrap()[3..], ["unload gemma3:4b", "warm qwen2.5:3b"]);
        assert!(window_is("qwen2.5:3b", 2048).await, "another model, its own window");
        let budget = budgets(&core.cfg, &core.windows.lock().unwrap()).0;
        assert_eq!(budget, Budget::local(2048));
    }

    #[tokio::test]
    async fn settings_from_the_window_take_effect_without_a_restart() {
        let mut base = Config::default();
        base.stt.engine = "placeholder".into();
        let mut core = core(base);
        let old: Vec<_> = core.stt_threads.iter().map(|t| t.thread().id()).collect();
        let voices = core.feed.prints.clone();
        let s = Settings {
            show_drafts: Some(false),
            wait_for: Some(WaitFor::Speculate),
            ..Settings::default()
        };
        core.apply_settings(&s);
        assert!(!core.feed.show_drafts.load(Ordering::Relaxed), "drafts hidden at once");
        assert_eq!(core.cfg.llm.wait_for, WaitFor::Speculate, "the next ask uses it");
        let same: Vec<_> = core.stt_threads.iter().map(|t| t.thread().id()).collect();
        assert_eq!(same, old, "nothing about recognition changed, nothing restarted");
        let words = Settings { words: Some("Kafka, Argo CD".into()), ..s };
        core.apply_settings(&words);
        let new: Vec<_> = core.stt_threads.iter().map(|t| t.thread().id()).collect();
        assert_ne!(new, old, "new words reload the recogniser");
        assert!(Arc::ptr_eq(&voices, &core.feed.prints), "the call's voices keep their numbers");
        assert_eq!(core.cfg.stt.words, "Kafka, Argo CD");
        let bad = Settings { speech_language: Some("de".into()), ..words };
        core.apply_settings(&bad);
        assert_eq!(core.cfg.stt.language, "auto", "an invalid setting changes nothing");
    }

    fn prints() -> Arc<Mutex<crate::voices::Prints>> {
        Arc::new(Mutex::new(crate::voices::Prints::new(crate::voices::THRESHOLD)))
    }

    fn loud() -> (Cutter, Cutter) {
        (Cutter::new(-45.0, None), Cutter::new(-45.0, None))
    }

    fn placeholder() -> SttConfig {
        SttConfig { engine: "placeholder".into(), ..SttConfig::default() }
    }

    #[tokio::test]
    async fn a_flush_brings_the_phrase_in_progress_into_the_transcript() {
        let r = rig(fake("x", 0), None);
        let hub = r.hub.clone();
        let (lanes, heard_rx, _t) =
            start_recognisers(&placeholder(), &hub, &prints(), Vec::new()).unwrap();
        let feed = Feed { lanes, ..r.feed.clone() };
        tokio::spawn(take_heard(heard_rx, feed.listener()));
        let left = feed.lanes.left.clone();
        let last_id = feed.last_id.clone();
        let (tx, rx) = mpsc::channel::<Block>(8);
        let (flush, flush_rx) = mpsc::channel(1);
        tokio::spawn(pipeline(rx, flush_rx, true, loud(), feed));
        let speech: Vec<f32> = (0..16_000).map(|i| 0.1 * (i as f32 * 0.07).sin()).collect();
        tx.send((Channel::System, speech)).await.unwrap();
        tokio::time::sleep(Duration::from_millis(50)).await;
        assert_eq!(r.transcript.lock().unwrap().len(), 0, "no pause yet, nothing cut");
        let (ack, done) = oneshot::channel();
        flush.send(ack).await.unwrap();
        done.await.unwrap();
        let upto = last_id.load(Ordering::SeqCst);
        settle(&left, upto, WaitFor::Final, Instant::now() + Duration::from_secs(2)).await;
        let text = r.transcript.lock().unwrap().render_since(10_000, Duration::ZERO);
        assert!(text.contains("Them: [speech 1."), "{text}");
    }

    #[tokio::test]
    async fn a_replaced_recogniser_and_its_listener_end() {
        let hub = Hub::new(8);
        let (lanes, heard_rx, threads) =
            start_lanes(fake("a", 0), Some(fake("b", 0)), None, &hub, Vec::new()).unwrap();
        let (commands, _) = mpsc::channel(1);
        let listener = Listener {
            hub,
            transcript: Arc::new(Mutex::new(Transcript::default())),
            commands,
            auto: Arc::new(AtomicBool::new(false)),
            show_drafts: Arc::new(AtomicBool::new(true)),
            left: lanes.left.clone(),
        };
        let listening = tokio::spawn(take_heard(heard_rx, listener));
        drop(lanes);
        tokio::time::timeout(Duration::from_secs(2), listening)
            .await
            .expect("the listener ends once its recognisers have nothing to take")
            .unwrap();
        // The channel closes as a thread lets go of it, a moment before the thread is done.
        let deadline = Instant::now() + Duration::from_secs(1);
        while threads.iter().any(|t| !t.is_finished()) && Instant::now() < deadline {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        assert!(threads.iter().all(|t| t.is_finished()), "both recogniser threads end");
    }

    #[tokio::test]
    async fn speech_on_each_stream_reaches_the_transcript_with_who_said_it() {
        let r = rig(fake("x", 0), None);
        let (lanes, heard_rx, _t) =
            start_recognisers(&placeholder(), &r.hub, &prints(), Vec::new()).unwrap();
        let feed = Feed { lanes, ..r.feed.clone() };
        tokio::spawn(take_heard(heard_rx, feed.listener()));
        let (tx, rx) = mpsc::channel::<Block>(64);
        let (_flush, flush_rx) = mpsc::channel(1);
        tokio::spawn(pipeline(rx, flush_rx, true, loud(), feed));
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
            subs = r.hub.snapshot().subtitles.into_iter().collect::<Vec<_>>();
            if subs.len() == 2 {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        let who: Vec<_> = subs.iter().map(|s| s.who).collect();
        assert_eq!(who, [Some(Speaker::Me), Some(Speaker::Them)], "{subs:?}");
        assert!(subs[0].text.starts_with("[speech 1.") && !subs[0].draft, "{subs:?}");
        let text = r.transcript.lock().unwrap().render_since(10_000, Duration::ZERO);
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
        let p = prompt_of("sys", "task", "[00:00:01] hi", &history, None);
        let at = |s: &str| p.text.find(s).unwrap_or_else(|| panic!("{s} missing in {}", p.text));
        assert!(at("what is a thread?") < at("a light process"));
        assert!(at("a light process") < at("two pointers"));
        assert!(at("two pointers") < at("[00:00:01] hi"));
        let none = prompt_of("sys", "task", "[00:00:01] hi", &[], None);
        assert!(!none.text.contains("Earlier"), "{}", none.text);
    }

    #[test]
    fn prompt_history_is_capped_keeping_the_newest() {
        let old = "o".repeat(HISTORY_CHARS);
        let history =
            [turn(AskKind::Hint, Some("old q"), &old), turn(AskKind::Hint, Some("new q"), "new a")];
        let p = prompt_of("sys", "task", "t", &history, None);
        assert!(p.text.contains("new a"));
        assert!(!p.text.contains("old q"), "the oldest turn that does not fit is dropped");
        let failed = Turn { error: Some("boom".into()), ..turn(AskKind::Hint, Some("q"), "") };
        let p = prompt_of("sys", "task", "t", &[failed], None);
        assert!(!p.text.contains("Earlier"), "a turn with no answer adds nothing");
    }

    #[test]
    fn a_long_newest_answer_is_shortened_not_dropped() {
        let long = format!("step one {}", "x".repeat(HISTORY_CHARS));
        let history =
            [turn(AskKind::Hint, Some("older"), "short"), turn(AskKind::Solve, None, &long)];
        let p = prompt_of("sys", "task", "t", &history, None);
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
        let p = prompt_of("sys", "task", "t", &history, None);
        assert!(p.text.contains("\"newest\"") && p.text.contains("\"oldest\""), "{}", p.text);
        assert!(!p.text.contains("\"middle\""));
    }

    #[test]
    fn a_cut_answer_says_so() {
        let cut = Turn { cut: true, ..turn(AskKind::Hint, Some("q"), "half an ans") };
        let p = prompt_of("sys", "task", "t", &[cut], None);
        assert!(p.text.contains("half an ans") && p.text.contains("cut off"), "{}", p.text);
        let whole = prompt_of("sys", "task", "t", &[turn(AskKind::Hint, None, "a")], None);
        assert!(!whole.text.contains("cut off"));
    }

    #[test]
    fn prompt_marks_empty_transcript_and_image() {
        let p = prompt_of("sys", "task", "  ", &[], Some(vec![1]));
        assert!(p.text.contains("(nothing transcribed yet)"));
        assert!(p.text.contains("screenshot"));
        let q = prompt_of("sys", "task", "[00:00:01] hi", &[], None);
        assert!(q.text.contains("[00:00:01] hi"));
        assert!(!q.text.contains("screenshot"));
        assert_eq!(q.system, "sys");
    }
}
