//! One ask: what goes into the prompt, within which budget, and how the answer streams in.

use super::*;

/// What the first provider that would answer may be sent, and what a local model that takes
/// over from it may, when one can: the smallest window among them, to be safe.
pub(super) fn budgets(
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

/// One ask, once the words said before it are in.
pub(super) struct AskJob<'a> {
    pub(super) kind: AskKind,
    pub(super) find_question: bool,
    pub(super) llm: &'a crate::config::LlmConfig,
    /// The meeting clock's start.
    pub(super) started: Instant,
    /// The newest utterance said before the ask.
    pub(super) upto: u64,
    /// When the ask was made.
    pub(super) began: Instant,
    pub(super) budget: Budget,
    /// For a local model that takes over, when one can.
    pub(super) fallback: Option<Budget>,
    /// Whether a screenshot may go with it.
    pub(super) image: bool,
    /// A question the participant typed, asked instead of the one heard last.
    pub(super) typed: Option<String>,
    /// Where the current session began on the meeting clock; nothing before it is read.
    pub(super) from: Duration,
    /// The whole session, whatever `context_secs` says: a summary.
    pub(super) whole: bool,
    /// Set when the transcript had to be cut to fit.
    pub(super) cut: Arc<AtomicBool>,
}

/// How much of each part one ask may send.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Budget {
    /// Of each document.
    pub docs: usize,
    /// Of earlier answers.
    pub(super) history: usize,
    /// Of the whole prompt; the transcript gets what is left.
    pub(super) total: Option<usize>,
    /// The transcript always gets this much, however long the rest is.
    pub(super) floor: usize,
}

impl Budget {
    pub(super) const CLOUD: Self =
        Self { docs: crate::config::DOC_CHARS, history: HISTORY_CHARS, total: None, floor: 0 };
    /// A screenshot counts as this much text: Gemma 3 takes 256 tokens per image.
    pub(super) const IMAGE: usize = 600;
    /// The headings and notes `build_prompt` puts around the parts.
    pub(super) const FRAME: usize = 300;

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
    pub(super) fn transcript(&self, used: usize, max: usize) -> usize {
        match self.total {
            None => max,
            Some(total) => total.saturating_sub(used).max(self.floor).min(max),
        }
    }
}

/// What an ask sends from the transcript.
pub(super) struct Said {
    pub(super) question: Option<String>,
    pub(super) text: String,
    /// Utterances that went in as drafts, with their draft text.
    pub(super) drafts: Vec<(u64, String)>,
}

impl AskJob<'_> {
    pub(super) fn question(&self, transcript: &Mutex<Transcript>) -> Option<String> {
        if self.typed.is_some() {
            return self.typed.clone();
        }
        let tr = transcript.lock().expect("transcript lock");
        self.find_question.then(|| tr.last_question(3).map(str::to_owned)).flatten()
    }

    /// The last few lines, to tell the language of the meeting now.
    pub(super) fn recent(&self, transcript: &Mutex<Transcript>) -> String {
        transcript.lock().expect("transcript lock").last_words(3)
    }

    /// The system prompt, the task and the transcript for this ask, as the transcript is now,
    /// within the budget: documents give way before the transcript drops below its floor.
    pub(super) fn compose(
        &self,
        budget: Budget,
        transcript: &Mutex<Transcript>,
        asked: Option<&str>,
        earlier: &str,
    ) -> (String, String, Said) {
        let llm = self.llm;
        let auto = llm.answer_language == crate::config::AnswerLanguage::Auto;
        let task = match (&self.typed, self.kind) {
            (Some(q), _) => typed_task(q, auto),
            (None, AskKind::Hint) => {
                pointed(llm.hint_task(), asked, self.find_question, &self.recent(transcript), auto)
            }
            (None, AskKind::Solve) => llm.solve_task().to_owned(),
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
    pub(super) fn prompt(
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

    pub(super) fn read(&self, transcript: &Mutex<Transcript>, chars: usize) -> Said {
        let tr = transcript.lock().expect("transcript lock");
        let window = Duration::from_secs(u64::from(self.llm.context_secs));
        let recent = if window.is_zero() || self.whole {
            Duration::ZERO
        } else {
            self.started.elapsed().saturating_sub(window)
        };
        let text = tr.render_since(chars, recent.max(self.from));
        if text.starts_with(crate::transcript::OMITTED) {
            self.cut.store(true, Ordering::Relaxed);
        }
        Said {
            question: self.find_question.then(|| tr.last_question(3).map(str::to_owned)).flatten(),
            text,
            drafts: tr.drafts(self.upto),
        }
    }
}

/// Asks and streams the answer into the hub. With `wait_for = "speculate"` it asks with the
/// drafts at once; if the accurate text then changes a term in them before any answer text has
/// come, that request is dropped and the question asked again, once, with the accurate text.
pub(super) async fn answer(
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
pub(super) async fn stream(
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

/// Shows the overlay again when dropped, so an ask cancelled mid-screenshot cannot leave it
/// hidden.
pub(super) struct ShowOnDrop<'a>(Option<&'a Proxy>);

impl Drop for ShowOnDrop<'_> {
    fn drop(&mut self) {
        if let Some(ui) = self.0 {
            let _ = ui.send_event(UiEvent::ShotShow);
        }
    }
}

/// Hides the overlay for the shot so the model sees the screen, not our own panel.
pub(super) async fn grab_screen(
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
pub(super) fn render_history(history: &[Turn], budget: usize) -> String {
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
pub(super) const NOTES_TASK: &str = "Nobody asked the participant (Me) a question just now. In two short \
lines note what the other side (Them) said last. These are notes for Me to read, not words to \
say: no first person, no greeting, no reply.";

/// "Russian" or "English" by the letters of `text`; `None` when it has none.
pub(super) fn language_of(text: &str) -> Option<&'static str> {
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

/// The task for a question the participant typed: it is theirs, not the other side's, and the
/// meeting is only context for it.
pub(super) fn typed_task(question: &str, auto_language: bool) -> String {
    let mut out = format!(
        "The participant (Me) asks you directly, not the other side of the call: \"{}\"\n\
         Answer it for Me, with the meeting so far and Me's documents as context; when they have \
         nothing to do with it, just answer it.",
        question.trim()
    );
    if auto_language && let Some(lang) = language_of(question) {
        out.push_str(&format!("\nWrite it in {lang}."));
    }
    out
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
        None if searched && crate::presets::replies(task) => {
            (NOTES_TASK.to_owned(), language_of(recent))
        }
        // A built-in task that is notes already, the meeting one, stays as it is.
        None if searched && crate::presets::builtin(task) => (task.to_owned(), language_of(recent)),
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
