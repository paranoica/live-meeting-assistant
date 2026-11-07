//! From the cut utterances to the recognisers and back into the transcript and subtitles.

use super::*;

/// What a (re)started capture feeds into.
#[derive(Clone)]
pub(super) struct Feed {
    pub(super) hub: Hub,
    pub(super) transcript: Arc<Mutex<Transcript>>,
    pub(super) errors: mpsc::Sender<String>,
    pub(super) commands: mpsc::Sender<Command>,
    /// Transcript timestamps count from here, across pauses.
    pub(super) started: Instant,
    pub(super) auto: Arc<AtomicBool>,
    pub(super) show_drafts: Arc<AtomicBool>,
    /// Ids handed out; they stay unique across recogniser restarts.
    pub(super) next_id: Arc<AtomicU64>,
    /// The newest utterance already waited for by the backlogs, which is what an ask reads.
    pub(super) last_id: Arc<AtomicU64>,
    /// The call's voices heard so far; kept across recogniser restarts so numbers hold.
    pub(super) prints: Arc<Mutex<crate::voices::Prints>>,
    pub(super) lanes: Lanes,
    /// The record of the meeting, when one is kept.
    pub(super) journal: Arc<Mutex<Option<crate::session::Journal>>>,
}

/// The recognisers of the current engine setting: the final pass always, the draft pass in
/// hybrid. Holding the queues keeps their threads, and their models, alive.
#[derive(Clone)]
pub(super) struct Lanes {
    pub(super) finals: std::sync::mpsc::SyncSender<Job>,
    pub(super) drafts: Option<std::sync::mpsc::SyncSender<Job>>,
    /// The call's utterances for voice prints, off the recognisers' way.
    pub(super) voices: Option<std::sync::mpsc::SyncSender<Job>>,
    pub(super) left: Left,
}

/// What the recognisers still owe, kept apart from the queues so an ask can wait on it
/// without holding a recogniser alive.
#[derive(Clone)]
pub(super) struct Left {
    pub(super) finals: Arc<Backlog>,
    pub(super) drafts: Arc<Backlog>,
    /// False when there is no draft pass or its engine failed to load.
    pub(super) draft_up: Arc<AtomicBool>,
    /// The final pass has loaded its engine, or failed to: the GPU holds what it will hold.
    pub(super) loaded: Arc<AtomicBool>,
}

/// One utterance on its way to a recogniser.
pub(super) struct Job {
    pub(super) id: u64,
    pub(super) who: Option<Speaker>,
    /// Meeting clock when it began.
    pub(super) at: Duration,
    pub(super) audio: Arc<[f32]>,
    /// The final pass will not see it, so its draft is its final text.
    pub(super) promote: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Pass {
    /// Quick text, shown at once and replaced later.
    Draft,
    /// The text that stays.
    Final,
}

/// What a recogniser made of one utterance. From the final pass, `None` means "keep the
/// draft": it heard nothing, failed, or has no engine.
pub(super) struct Heard {
    pub(super) pass: Pass,
    pub(super) id: u64,
    pub(super) who: Option<Speaker>,
    pub(super) at: Duration,
    pub(super) end: Duration,
    pub(super) text: Option<String>,
    pub(super) promote: bool,
}

/// What the recognition threads hand back.
pub(super) enum Msg {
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
pub(super) struct Backlog {
    pub(super) pending: Mutex<std::collections::BTreeSet<u64>>,
    pub(super) settled: tokio::sync::Notify,
}

impl Backlog {
    pub(super) fn add(&self, id: u64) {
        self.pending.lock().expect("backlog lock").insert(id);
    }

    /// Unknown ids are ignored, so a stray result cannot unbalance it.
    pub(super) fn done(&self, id: u64) {
        if self.pending.lock().expect("backlog lock").remove(&id) {
            self.settled.notify_waiters();
        }
    }

    /// Until every utterance up to `upto` is in (true), or `deadline` passes. Later ones do
    /// not count: someone who keeps talking must not hold an ask up.
    pub(super) async fn wait(&self, upto: u64, deadline: tokio::time::Instant) -> bool {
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

/// How long an ask waits for the last words to be recognised before it goes anyway.
pub(super) const SETTLE_LIMIT: Duration = Duration::from_secs(4);

/// Utterances waiting beyond this are dropped: the recogniser cannot keep up, and a subtitle
/// that comes a minute late is no use.
pub(super) const JOB_QUEUE: usize = 8;

/// Starts the recognisers for `cfg`. They load only after the threads in `after` end, so a
/// replaced model is out of memory before the new one comes in.
pub(super) fn start_recognisers(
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
pub(super) fn or_instead(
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
pub(super) type Started = (Lanes, mpsc::Receiver<Msg>, Vec<std::thread::JoinHandle<()>>);

/// How to load the voice print model, and the voices it is matched against.
pub(super) type VoiceLoad = (
    Box<dyn FnOnce() -> Option<Box<dyn crate::voices::Print>> + Send>,
    Arc<Mutex<crate::voices::Prints>>,
);

/// A recogniser's name for the log, and how to load it.
pub(super) type Engine = (String, Box<dyn FnOnce() -> anyhow::Result<Box<dyn Hear>> + Send>);

pub(super) fn start_lanes(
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
pub(super) fn spawn_voices(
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
pub(super) fn spawn_recogniser(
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
pub(super) struct Listener {
    pub(super) hub: Hub,
    pub(super) transcript: Arc<Mutex<Transcript>>,
    pub(super) commands: mpsc::Sender<Command>,
    pub(super) auto: Arc<AtomicBool>,
    pub(super) show_drafts: Arc<AtomicBool>,
    pub(super) left: Left,
    pub(super) journal: Arc<Mutex<Option<crate::session::Journal>>>,
}

impl Feed {
    pub(super) fn listener(&self) -> Listener {
        Listener {
            hub: self.hub.clone(),
            transcript: self.transcript.clone(),
            commands: self.commands.clone(),
            auto: self.auto.clone(),
            show_drafts: self.show_drafts.clone(),
            left: self.lanes.left.clone(),
            journal: self.journal.clone(),
        }
    }
}

/// Puts what was heard into the transcript and the subtitles, the final text over the draft,
/// and asks by itself when Auto is on and someone else asked a question.
pub(super) async fn take_heard(mut heard: mpsc::Receiver<Msg>, feed: Listener) {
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
            && let Some(j) = feed.journal.lock().expect("journal lock").as_mut()
        {
            j.line(seg.id, seg.at, seg.who, seg.voice, &seg.text);
        }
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

pub(super) fn subtitle(seg: &crate::transcript::Segment) -> Subtitle {
    Subtitle {
        id: seg.id,
        who: seg.who,
        text: seg.text.clone(),
        draft: seg.draft,
        voice: seg.voice,
    }
}

/// Cuts each stream into utterances and hands them to the recogniser. With separate streams
/// the microphone is "me" and the system output "them"; a mixed stream is nobody in
/// particular.
pub(super) async fn pipeline(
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
                if let Some(j) = feed.journal.lock().expect("journal lock").as_mut() {
                    j.sound(channel, &samples);
                }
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
pub(super) fn hand_over(feed: &Feed, who: Option<Speaker>, at: Duration, audio: Vec<f32>) {
    let id = feed.next_id.fetch_add(1, Ordering::SeqCst) + 1;
    give(&feed.lanes, id, who, at, audio.into());
    // Published only now that the backlogs hold it: an ask reading it must find it there.
    feed.last_id.fetch_max(id, Ordering::SeqCst);
}

pub(super) fn give(lanes: &Lanes, id: u64, who: Option<Speaker>, at: Duration, audio: Arc<[f32]>) {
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

/// Waits for the words said up to utterance `upto` in the text `wait_for` asks for. The
/// draft is always waited for: when the final pass keeps a draft, the draft is the only text.
pub(super) async fn settle(left: &Left, upto: u64, wait_for: WaitFor, deadline: Instant) {
    let deadline = tokio::time::Instant::from_std(deadline);
    let drafts = left.draft_up.load(Ordering::SeqCst);
    if drafts {
        left.drafts.wait(upto, deadline).await;
    }
    if wait_for == WaitFor::Final || !drafts {
        left.finals.wait(upto, deadline).await;
    }
}
