use super::*;

#[derive(Clone)]
pub(super) struct Feed {
    pub(super) hub: Hub,
    pub(super) transcript: Arc<Mutex<Transcript>>,
    pub(super) errors: mpsc::Sender<String>,
    pub(super) commands: mpsc::Sender<Command>,

    pub(super) started: Instant,
    pub(super) auto: Arc<AtomicBool>,
    pub(super) show_drafts: Arc<AtomicBool>,

    pub(super) next_id: Arc<AtomicU64>,

    pub(super) last_id: Arc<AtomicU64>,

    pub(super) prints: Arc<Mutex<crate::voices::Prints>>,
    pub(super) lanes: Lanes,

    pub(super) journal: Arc<Mutex<Option<crate::session::Journal>>>,
}

#[derive(Clone)]
pub(super) struct Lanes {
    pub(super) finals: std::sync::mpsc::SyncSender<Job>,
    pub(super) drafts: Option<std::sync::mpsc::SyncSender<Job>>,

    pub(super) voices: Option<std::sync::mpsc::SyncSender<Job>>,
    pub(super) left: Left,

    // When set, the drafts lane is fed in-progress (partial) utterances for live text, not full
    // utterances: `give` leaves the drafts lane to the pipeline's live path.
    pub(super) live: bool,
}

#[derive(Clone)]
pub(super) struct Left {
    pub(super) finals: Arc<Backlog>,
    pub(super) drafts: Arc<Backlog>,

    pub(super) draft_up: Arc<AtomicBool>,

    pub(super) loaded: Arc<AtomicBool>,
}

pub(super) struct Job {
    pub(super) id: u64,
    pub(super) who: Option<Speaker>,

    pub(super) at: Duration,
    pub(super) audio: Arc<[f32]>,

    pub(super) promote: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Pass {
    Draft,

    Final,
}

pub(super) struct Heard {
    pub(super) pass: Pass,
    pub(super) id: u64,
    pub(super) who: Option<Speaker>,
    pub(super) at: Duration,
    pub(super) end: Duration,
    pub(super) text: Option<String>,
    pub(super) words: Vec<(f32, String)>,
    pub(super) promote: bool,
}

pub(super) enum Msg {
    Heard(Heard),

    Voice { id: u64, tag: crate::transcript::VoiceTag },
}

#[derive(Default)]
pub(super) struct Backlog {
    pub(super) pending: Mutex<std::collections::BTreeSet<u64>>,
    pub(super) settled: tokio::sync::Notify,
}

impl Backlog {
    pub(super) fn add(&self, id: u64) {
        self.pending.lock().expect("backlog lock").insert(id);
    }

    pub(super) fn done(&self, id: u64) {
        if self.pending.lock().expect("backlog lock").remove(&id) {
            self.settled.notify_waiters();
        }
    }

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

pub(super) const SETTLE_LIMIT: Duration = Duration::from_secs(4);

pub(super) const JOB_QUEUE: usize = 8;

pub(super) fn start_recognisers(
    cfg: &SttConfig,
    hub: &Hub,
    prints: &Arc<Mutex<crate::voices::Prints>>,
    after: Vec<std::thread::JoinHandle<()>>,
) -> anyhow::Result<Started> {
    let (fin, draft) = crate::stt::passes(cfg);
    let load =
        |c: SttConfig| -> Engine { (c.engine.clone(), Box::new(move || crate::stt::engine(&c))) };

    // Live text: when the single pass is parakeet (cheap enough to re-run on a growing buffer),
    // spin up a second parakeet in the drafts lane and feed it in-progress speech from the
    // pipeline. hybrid already has a quick draft pass, so it is left alone.
    let live = cfg.live && draft.is_none() && fin.engine == "parakeet";
    // The live draft re-decodes the growing buffer of each channel; when two people speak at once
    // one recogniser must serve both, so give it more threads than a final needs to keep up.
    let draft = draft.or_else(|| {
        live.then(|| SttConfig { threads: (cfg.threads * 2).clamp(1, 6), ..cfg.clone() })
    });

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
    let titanet = crate::voices::model_path(cfg).map(|model| -> VoiceLoad {
        (Box::new(move || crate::voices::load(&model)), prints.clone())
    });
    let voices = match crate::diar::paths(cfg) {
        Some((bin, sortformer, titanet_model)) => {
            Some(Voicing::Diar { bin, sortformer, titanet: titanet_model, prints: prints.clone() })
        }
        None => titanet.map(Voicing::Titanet),
    };
    start_lanes(fin, draft.map(load), voices, hub, after, live)
}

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

pub(super) type Started = (Lanes, mpsc::Receiver<Msg>, Vec<std::thread::JoinHandle<()>>);

pub(super) type VoiceLoad = (
    Box<dyn FnOnce() -> Option<Box<dyn crate::voices::Print>> + Send>,
    Arc<Mutex<crate::voices::Prints>>,
);

// How the other side's voices get numbered: the in-process titanet voice prints, or the
// out-of-process Sortformer sidecar (which still uses the titanet model to keep speaker identity
// across windows), with the plain titanet prints kept as a fallback if the child cannot start.
pub(super) enum Voicing {
    Titanet(VoiceLoad),
    Diar {
        bin: std::path::PathBuf,
        sortformer: std::path::PathBuf,
        titanet: std::path::PathBuf,
        prints: Arc<Mutex<crate::voices::Prints>>,
    },
}

pub(super) type Engine = (String, Box<dyn FnOnce() -> anyhow::Result<Box<dyn Hear>> + Send>);

pub(super) fn start_lanes(
    fin: Engine,
    draft: Option<Engine>,
    voices: Option<Voicing>,
    hub: &Hub,
    after: Vec<std::thread::JoinHandle<()>>,
    live: bool,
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
            // Live partials go stale fast: keep the draft queue shallow so the recogniser always
            // works on near-latest speech and the one slot alternates fairly between both channels,
            // instead of grinding through a deep backlog of superseded partials.
            let depth = if live { 2 } else { JOB_QUEUE };
            let (tx, rx) = std::sync::mpsc::sync_channel::<Job>(depth);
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
    Ok((Lanes { finals: fin_tx, drafts, voices, left, live }, heard_rx, threads))
}

pub(super) fn spawn_voices(
    voicing: Voicing,
    jobs: std::sync::mpsc::Receiver<Job>,
    heard: mpsc::Sender<Msg>,
) -> anyhow::Result<std::thread::JoinHandle<()>> {
    Ok(std::thread::Builder::new().name("lma-voices".into()).spawn(move || match voicing {
        Voicing::Titanet((load, prints)) => {
            if let Some(model) = load() {
                run_titanet(model.as_ref(), &prints, &jobs, &heard);
            }
        }
        Voicing::Diar { bin, sortformer, titanet, prints } => {
            let embedder = crate::voices::load(&titanet);
            match crate::diar::Sidecar::spawn(&bin, &sortformer) {
                Ok(mut side) => match embedder {
                    Some(e) => {
                        tracing::info!(sidecar = %bin.display(), "live speaker diarization is on");
                        run_diar(&mut side, e.as_ref(), &jobs, &heard);
                    }
                    None => tracing::warn!(
                        "diarization needs the voice model; the call's voices are not told apart"
                    ),
                },
                Err(e) => {
                    tracing::warn!("diarization sidecar: {e:#}; voice prints instead");
                    if let Some(model) = embedder {
                        run_titanet(model.as_ref(), &prints, &jobs, &heard);
                    }
                }
            }
        }
    })?)
}

fn run_titanet(
    model: &dyn crate::voices::Print,
    prints: &Mutex<crate::voices::Prints>,
    jobs: &std::sync::mpsc::Receiver<Job>,
    heard: &mpsc::Sender<Msg>,
) {
    while let Ok(job) = jobs.recv() {
        let print = model.print(&job.audio);
        let voice = prints.lock().expect("voices lock").place(print.as_deref());
        if let Some(voice) = voice
            && heard
                .blocking_send(Msg::Voice {
                    id: job.id,
                    tag: crate::transcript::VoiceTag::Whole(voice),
                })
                .is_err()
        {
            return;
        }
    }
}

fn run_diar(
    side: &mut crate::diar::Sidecar,
    embedder: &dyn crate::voices::Print,
    jobs: &std::sync::mpsc::Receiver<Job>,
    heard: &mpsc::Sender<Msg>,
) {
    let mut state = crate::diar::DiarState::default();
    while let Ok(job) = jobs.recv() {
        let at = (job.at.as_secs_f64() * f64::from(SAMPLE_RATE)) as u64;
        match crate::diar::tag(&mut state, side, embedder, at, &job.audio) {
            Ok(Some(tag)) => {
                if heard.blocking_send(Msg::Voice { id: job.id, tag }).is_err() {
                    return;
                }
            }
            Ok(None) => {}
            Err(e) => {
                tracing::warn!("diarization stopped: {e:#}; the call's voices are not told apart");
                return;
            }
        }
    }
}

fn gain_for_stt(audio: &[f32]) -> std::borrow::Cow<'_, [f32]> {
    const QUIET: f32 = 0.25;
    const TARGET: f32 = 0.5;
    const MAX_GAIN: f32 = 10.0;
    let peak = audio.iter().fold(0.0f32, |m, &x| m.max(x.abs()));
    if peak <= 1e-4 || peak >= QUIET {
        return std::borrow::Cow::Borrowed(audio);
    }
    let g = (TARGET / peak).min(MAX_GAIN);
    tracing::debug!(peak, gain = g, "stt: boosting quiet audio");
    std::borrow::Cow::Owned(audio.iter().map(|x| (x * g).clamp(-1.0, 1.0)).collect())
}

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
        if let Some(e) = engine.as_mut() {
            let warm = vec![0.0f32; SAMPLE_RATE as usize / 2];
            let t = Instant::now();
            if e.hear(&warm).is_ok() {
                tracing::info!(?pass, ms = t.elapsed().as_millis(), "speech recognition warmed");
            }
        }
        if pass == Pass::Final {
            left.loaded.store(true, Ordering::SeqCst);
        }
        let backlog = match pass {
            Pass::Final => &left.finals,
            Pass::Draft => &left.drafts,
        };

        #[cfg(feature = "whisper")]
        let mut told = false;
        while let Some(job) = first.take().or_else(|| jobs.recv().ok()) {
            let t = Instant::now();
            let audio = gain_for_stt(&job.audio);
            let mut words: Vec<(f32, String)> = Vec::new();
            let text = match engine.as_mut().map(|e| e.hear(&audio)) {
                Some(Ok(h)) => {
                    tracing::info!(?pass, ms = t.elapsed().as_millis(), chars = h.text.chars().count(), "heard");
                    words = h.words;
                    Some(h.text).filter(|t| !t.trim().is_empty())
                }
                Some(Err(e)) => {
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
                None => None,
            };

            let keeps_draft = pass == Pass::Final && left.draft_up.load(Ordering::SeqCst);
            if text.is_none() && !keeps_draft {
                match pass {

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
                words,
                promote: job.promote,
            };
            if heard.blocking_send(Msg::Heard(h)).is_err() {
                return;
            }
        }
    })?)
}

#[derive(Clone)]
pub(super) struct Listener {
    pub(super) hub: Hub,
    pub(super) transcript: Arc<Mutex<Transcript>>,
    pub(super) commands: mpsc::Sender<Command>,
    pub(super) auto: Arc<AtomicBool>,
    pub(super) show_drafts: Arc<AtomicBool>,
    pub(super) left: Left,
    pub(super) journal: Arc<Mutex<Option<crate::session::Journal>>>,

    // The drafts lane carries growing live partials (not whole-utterance hybrid drafts), so their
    // text is stabilised before it is shown.
    pub(super) live: bool,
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
            live: self.lanes.live,
        }
    }
}

// LocalAgreement for live text: `state` is (previous decode's words, words already shown). Keep
// only the leading words the last two decodes agree on, and never shrink what was shown, so the
// line grows steadily instead of flickering as the recogniser re-decodes the growing buffer. The
// final line replaces it in full.
pub(super) fn stabilise(state: &mut (Vec<String>, Vec<String>), raw: &str) -> String {
    let (prev, shown) = state;
    let hyp: Vec<String> = raw.split_whitespace().map(str::to_owned).collect();
    let agreed = prev.iter().zip(&hyp).take_while(|(a, b)| a == b).count();
    // Extend the shown prefix only when the new agreement keeps every word already shown, so a
    // committed word is frozen (the final line corrects it later) rather than flickering.
    if agreed > shown.len() && hyp[..shown.len()] == shown[..] {
        *shown = hyp[..agreed].to_vec();
    }
    *prev = hyp;
    shown.join(" ")
}

pub(super) async fn take_heard(mut heard: mpsc::Receiver<Msg>, feed: Listener) {
    const AUTO_COOLDOWN: Duration = Duration::from_secs(20);
    let mut last_auto: Option<Instant> = None;
    // Per live id: the previous decode's words and the words already shown, for stabilising the
    // growing live text (see `stabilise`). Empty unless the drafts lane carries live partials.
    let mut live_words: std::collections::HashMap<u64, (Vec<String>, Vec<String>)> =
        std::collections::HashMap::new();
    while let Some(msg) = heard.recv().await {
        // Settle the utterance in the transcript. It returns the lines to show (one, or several
        // when a Them line splits by speaker), the echoed lines to drop, and whether this came
        // from the recogniser: a recogniser line that is final gets journaled and may trigger an
        // auto-ask, while a late voice tag only refreshes the live view, it does not re-journal
        // or re-ask.
        let (segs, echoes, from_heard) = match msg {
            Msg::Voice { id, tag } => {
                let mut tr = feed.transcript.lock().expect("transcript lock");
                tr.voices(id, tag);
                let segs = tr.resolve(id);
                // Echo resolution runs on finals only: a growing live draft can briefly repeat the
                // other side before the full phrase lands, and must not mark the line an echo.
                let echoes: Vec<u64> =
                    segs.iter().filter(|s| !s.draft).filter_map(|s| tr.take_echo(s.id)).collect();
                (segs, echoes, false)
            }
            Msg::Heard(h) => {
                let (segs, echoes) = {
                    let mut tr = feed.transcript.lock().expect("transcript lock");
                    let made = if h.pass == Pass::Draft && !h.promote {
                        let raw = h.text.as_deref().unwrap_or_default();
                        let text = if feed.live {
                            stabilise(live_words.entry(h.id).or_default(), raw)
                        } else {
                            raw.to_owned()
                        };
                        tr.draft(h.id, h.at, h.who, &text).is_some()
                    } else {
                        let made = tr.confirm(h.id, h.at, h.who, h.text.as_deref()).is_some();
                        if h.pass == Pass::Final {
                            tr.set_words(h.id, h.words);
                        }
                        live_words.remove(&h.id);
                        made
                    };
                    tr.ended(h.id, h.end);
                    if made {
                        let segs = tr.resolve(h.id);
                        let echoes = segs
                            .iter()
                            .filter(|s| !s.draft)
                            .filter_map(|s| tr.take_echo(s.id))
                            .collect();
                        (segs, echoes)
                    } else {
                        (Vec::new(), Vec::new())
                    }
                };
                if h.pass == Pass::Final {
                    feed.left.finals.done(h.id);
                }
                feed.left.drafts.done(h.id);
                (segs, echoes, true)
            }
        };

        for echo in &echoes {
            feed.hub.drop_subtitle(*echo);
        }
        let mut asked = false;
        for seg in segs.into_iter().filter(|s| !echoes.contains(&s.id)) {
            if seg.draft && !feed.show_drafts.load(Ordering::Relaxed) {
                continue;
            }
            feed.hub.subtitle(subtitle(&seg));
            if seg.draft || !from_heard {
                continue;
            }
            if let Some(j) = feed.journal.lock().expect("journal lock").as_mut() {
                j.line(seg.id, seg.at, seg.who, seg.voice, &seg.text);
            }
            if !asked
                && seg.who != Some(Speaker::Me)
                && feed.auto.load(Ordering::Relaxed)
                && looks_like_question(&seg.text)
                && last_auto.is_none_or(|t| t.elapsed() >= AUTO_COOLDOWN)
            {
                last_auto = Some(Instant::now());
                asked = true;
                let _ = feed.commands.try_send(Command::Ask);
            }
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

pub(super) async fn pipeline(
    mut rx: mpsc::Receiver<Block>,
    mut flush: mpsc::Receiver<oneshot::Sender<()>>,
    labelled: bool,
    (mut mic, mut system): (Cutter, Cutter),
    feed: Feed,
) {
    let began = feed.started.elapsed();
    let me = labelled.then_some(Speaker::Me);
    let them = labelled.then_some(Speaker::Them);
    // A final reuses the id its live drafts were shown under, so the overlay replaces the grey
    // draft in place; without live drafts the id is minted fresh per final, as before.
    let finalise = |feed: &Feed, run: &mut LiveRun, who, u: crate::audio::utter::Utterance| {
        let id = run.id.take().unwrap_or_else(|| mint(feed));
        give(&feed.lanes, id, who, at_of(began, u.start), u.audio.into());
    };
    let mut mic_run = LiveRun::default();
    let mut sys_run = LiveRun::default();
    loop {
        tokio::select! {
            block = rx.recv() => {
                let Some((channel, samples)) = block else {
                    // Capture stopped (paused or shut down): cut the speech in progress into finals
                    // so a live draft does not stay grey forever with no final to replace it.
                    for (cut, who, run) in
                        [(&mut mic, me, &mut mic_run), (&mut system, them, &mut sys_run)]
                    {
                        for u in cut.flush() {
                            finalise(&feed, run, who, u);
                        }
                    }
                    break;
                };
                if let Some(j) = feed.journal.lock().expect("journal lock").as_mut() {
                    j.sound(channel, &samples);
                }
                let (cut, who, run) = match channel {
                    Channel::Mic => (&mut mic, me, &mut mic_run),
                    Channel::System => (&mut system, them, &mut sys_run),
                };
                for u in cut.push(&samples) {
                    finalise(&feed, run, who, u);
                }
                if feed.lanes.live {
                    live_tick(&feed, cut, who, run, began);
                }
            }
            Some(ack) = flush.recv() => {
                for (cut, who, run) in
                    [(&mut mic, me, &mut mic_run), (&mut system, them, &mut sys_run)]
                {
                    for u in cut.flush() {
                        finalise(&feed, run, who, u);
                    }
                }
                let _ = ack.send(());
            }
        }
    }
}

// The reserved id and last-partial time of the utterance a channel is speaking right now.
#[derive(Default)]
struct LiveRun {
    id: Option<u64>,
    last: Option<Instant>,
}

fn at_of(began: Duration, start: u64) -> Duration {
    began + Duration::from_secs_f64(start as f64 / f64::from(SAMPLE_RATE))
}

// Reserve an utterance id, leaving the low bits clear for per-speaker child lines (see carve).
fn mint(feed: &Feed) -> u64 {
    let id = (feed.next_id.fetch_add(1, Ordering::SeqCst) + 1) << crate::transcript::SUB_BITS;
    feed.last_id.fetch_max(id, Ordering::SeqCst);
    id
}

// Send the speech in progress on this channel to the drafts lane as a live partial, at most every
// STEP. Best-effort: if the lane is busy the partial is skipped, so a final is never delayed.
fn live_tick(feed: &Feed, cut: &Cutter, who: Option<Speaker>, run: &mut LiveRun, began: Duration) {
    const STEP: Duration = Duration::from_millis(700);
    if run.last.is_some_and(|t| t.elapsed() < STEP) {
        return;
    }
    let Some(drafts) = feed.lanes.drafts.as_ref() else { return };
    let Some(u) = cut.in_progress() else { return };
    let id = *run.id.get_or_insert_with(|| mint(feed));
    let job = Job { id, who, at: at_of(began, u.start), audio: u.audio.into(), promote: false };
    if drafts.try_send(job).is_ok() {
        run.last = Some(Instant::now());
    }
}

#[cfg(test)]
pub(super) fn hand_over(feed: &Feed, who: Option<Speaker>, at: Duration, audio: Vec<f32>) {
    give(&feed.lanes, mint(feed), who, at, audio.into());
}

pub(super) fn give(lanes: &Lanes, id: u64, who: Option<Speaker>, at: Duration, audio: Arc<[f32]>) {
    if let Some(voices) = lanes.voices.as_ref().filter(|_| who == Some(Speaker::Them)) {
        let _ = voices.try_send(Job { id, who, at, audio: audio.clone(), promote: false });
    }
    let left = &lanes.left;

    // In live mode the drafts lane carries in-progress partials from the pipeline, not full
    // utterances, so a final goes only to the finals lane.
    let draft_lane = lanes.drafts.as_ref().filter(|_| !lanes.live);

    left.finals.add(id);
    if draft_lane.is_some() {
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
    let Some(drafts) = draft_lane else {
        if promote {
            tracing::warn!("speech recognition is behind; an utterance was dropped");
        }
        return;
    };

    if let Err(e) = drafts.try_send(Job { id, who, at, audio, promote }) {
        if promote {
            left.drafts.done(id);
        }
        if matches!(e, std::sync::mpsc::TrySendError::Full(_)) {
            tracing::warn!("quick drafts are behind; utterance {id} has none");
        }
    }
}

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
