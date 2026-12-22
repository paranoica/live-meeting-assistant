use super::*;

pub(super) fn budgets(
    cfg: &Config,
    windows: &std::collections::HashMap<String, usize>,
) -> (Budget, Option<Budget>) {
    let window = |m: &str| windows.get(m).copied().unwrap_or(crate::local::DEFAULT_WINDOW);
    let chain: Vec<_> = cfg
        .active_providers()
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

pub fn local_model(cfg: &Config) -> Option<(String, String)> {
    let usable = cfg
        .active_providers()
        .ok()
        .and_then(|p| p.into_iter().find(|p| crate::llm::resolve_key(p).is_ok()))?;
    crate::local::is_ollama(&usable)
        .then(|| Some((crate::local::api_root(&usable)?, usable.model)))
        .flatten()
}

pub(super) struct AskJob<'a> {
    pub(super) kind: AskKind,
    pub(super) find_question: bool,
    pub(super) llm: &'a crate::config::LlmConfig,

    pub(super) started: Instant,

    pub(super) upto: u64,

    pub(super) began: Instant,
    pub(super) budget: Budget,

    pub(super) fallback: Option<Budget>,

    pub(super) image: bool,

    pub(super) typed: Option<String>,

    pub(super) from: Duration,

    pub(super) whole: bool,

    pub(super) cut: Arc<AtomicBool>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Budget {
    pub docs: usize,

    pub(super) history: usize,

    pub(super) total: Option<usize>,

    pub(super) floor: usize,
}

impl Budget {
    pub(super) const CLOUD: Self =
        Self { docs: crate::config::DOC_CHARS, history: HISTORY_CHARS, total: None, floor: 0 };

    pub(super) const IMAGE: usize = 600;

    pub(super) const FRAME: usize = 300;

    pub fn local(tokens: usize) -> Self {
        let total = tokens.saturating_sub(crate::local::ANSWER_TOKENS as usize) * 22 / 10;
        Self {
            docs: (total / 4).min(crate::config::DOC_CHARS),
            history: (total / 12).min(HISTORY_CHARS),
            total: Some(total),
            floor: total / 5,
        }
    }

    pub(super) fn transcript(&self, used: usize, max: usize) -> usize {
        match self.total {
            None => max,
            Some(total) => total.saturating_sub(used).max(self.floor).min(max),
        }
    }
}

pub(super) struct Said {
    pub(super) text: String,

    pub(super) drafts: Vec<(u64, String)>,
}

impl AskJob<'_> {
    pub(super) fn question(&self, transcript: &Mutex<Transcript>) -> Option<String> {
        if self.typed.is_some() {
            return self.typed.clone();
        }
        let tr = transcript.lock().expect("transcript lock");
        self.find_question
            .then(|| {
                tr.last_question_windowed(
                    u64::from(self.llm.hint_window_secs),
                    self.llm.hint_window_min_segments,
                )
                .map(str::to_owned)
            })
            .flatten()
    }

    pub(super) fn open_question(
        &self,
        transcript: &Mutex<Transcript>,
        answered: &[String],
    ) -> Option<String> {
        let q = self.question(transcript)?;
        if self.typed.is_some() {
            return Some(q);
        }
        still_open(&transcript.lock().expect("transcript lock"), &q, answered).then_some(q)
    }

    pub(super) fn recent(&self, transcript: &Mutex<Transcript>) -> String {
        transcript.lock().expect("transcript lock").last_words(3)
    }

    pub(super) fn compose(
        &self,
        budget: Budget,
        transcript: &Mutex<Transcript>,
        asked: Option<&str>,
        earlier: &str,
        image_count: usize,
    ) -> (String, String, Said) {
        let llm = self.llm;
        let auto = llm.answer_language == crate::config::AnswerLanguage::Auto;
        let task = match (&self.typed, self.kind) {
            (Some(q), _) => typed_task(q, auto),
            (None, AskKind::Hint) => {
                pointed(llm.hint_task(), asked, self.find_question, &self.recent(transcript), auto)
            }
            (None, AskKind::Solve) => {
                solve_prompt(llm.solve_task(), &self.recent(transcript), auto)
            }
        };
        let fixed = task.chars().count()
            + earlier.chars().count()
            + Budget::FRAME
            + image_count * Budget::IMAGE;
        let longest_doc =
            llm.docs.cv.trim().chars().count().max(llm.docs.client.trim().chars().count());
        let mut docs = budget.docs.min(longest_doc);
        let mut notes = llm.about.trim().chars().count().max(llm.notes.trim().chars().count());
        let (system, used) = loop {
            let system = llm.system_with(docs, Some(notes));
            let used = fixed + system.chars().count();
            let over = budget.total.map_or(0, |t| (used + budget.floor).saturating_sub(t));
            if over == 0 {
                break (system, used);
            }
            if docs > 0 {
                docs = docs.saturating_sub(over.div_ceil(2));
            } else if notes > 0 {
                notes = notes.saturating_sub(over.div_ceil(2));
            } else {
                break (system, used);
            }
        };
        let said = self.read(transcript, budget.transcript(used, llm.max_transcript_chars));
        (system, task, said)
    }

    pub(super) fn prompt(
        &self,
        transcript: &Mutex<Transcript>,
        asked: Option<&str>,
        history: &[Turn],
        images: Vec<Vec<u8>>,
    ) -> (Prompt, Said) {
        let earlier = render_history(history, self.budget.history);
        let n_images = images.len();
        let format = self.llm.answer_format;
        let cap = Some(answer_budget(self.kind, format, self.budget.total.is_some()));
        let tail = self.reply_tail(transcript, asked);
        let (system, task, said) = self.compose(self.budget, transcript, asked, &earlier, n_images);
        let solve = self.kind == AskKind::Solve;
        let mut prompt =
            build_prompt(&system, &task, &said.text, &earlier, images.clone(), cap, &tail);
        prompt.solve = solve;
        if let Some(b) = self.fallback {
            let earlier = render_history(history, b.history);
            let fcap = Some(answer_budget(self.kind, format, b.total.is_some()));
            let (system, task, local) = self.compose(b, transcript, asked, &earlier, n_images);
            let mut local =
                build_prompt(&system, &task, &local.text, &earlier, images, fcap, &tail);
            local.solve = solve;
            prompt.local = Some(Box::new(local));
        }
        (prompt, said)
    }

    fn reply_tail(&self, transcript: &Mutex<Transcript>, asked: Option<&str>) -> String {
        use crate::config::AnswerLanguage;
        let lang = match self.llm.answer_language {
            AnswerLanguage::En => Some("English"),
            AnswerLanguage::Ru => Some("Russian"),
            AnswerLanguage::Auto
                if self.typed.is_none()
                    && self.kind == AskKind::Hint
                    && english_only(self.llm.hint_task()) =>
            {
                Some("English")
            }
            AnswerLanguage::Auto => self
                .typed
                .as_deref()
                .or(asked)
                .and_then(language_of)
                .or_else(|| language_of(&self.recent(transcript))),
        };
        lang.map(|l| format!("Reply in {l}.")).unwrap_or_default()
    }

    pub(super) fn read(&self, transcript: &Mutex<Transcript>, chars: usize) -> Said {
        let tr = transcript.lock().expect("transcript lock");
        let window = Duration::from_secs(u64::from(self.llm.context_secs));
        let recent = if window.is_zero() || self.whole {
            Duration::ZERO
        } else {
            self.started.elapsed().saturating_sub(window)
        };
        let since = recent.max(self.from);
        let text = if self.llm.wait_for == WaitFor::Final {
            tr.render_finals_since(chars, since)
        } else {
            tr.render_since(chars, since)
        };
        if text.starts_with(crate::transcript::OMITTED) {
            self.cut.store(true, Ordering::Relaxed);
        }
        Said { text, drafts: tr.drafts(self.upto) }
    }
}

pub(super) async fn answer(
    job: AskJob<'_>,
    hub: &Hub,
    router: &Router,
    transcript: &Mutex<Transcript>,
    left: &Left,
    shot: impl std::future::Future<Output = Vec<Vec<u8>>>,
    current: &(dyn Fn() -> bool + Sync),
) -> Result<(), crate::llm::LlmError> {
    let llm = job.llm;
    let answered = hub.snapshot().answered_questions();
    let preview = job.open_question(transcript, &answered);
    hub.ask_begin(job.kind, preview.as_deref(), llm.remember);
    if job.image {
        hub.reading(true);
    }
    let history = if llm.remember { hub.snapshot().turns } else { Arc::default() };
    let images = shot.await;
    if job.image {
        hub.reading(false);
    }
    if !current() {
        return Ok(());
    }
    let asked = job.open_question(transcript, &answered);
    if asked != preview {
        hub.answer_again(asked.as_deref());
    }
    let prefer_image =
        matches!(job.kind, AskKind::Solve) && llm.solve_prefers_cloud && !images.is_empty();
    let (first, said) = job.prompt(transcript, asked.as_deref(), &history, images.clone());
    let speculating = llm.wait_for == WaitFor::Speculate && !said.drafts.is_empty();
    let corrected = async {
        let deadline = tokio::time::Instant::from_std(job.began + SETTLE_LIMIT);
        if !left.finals.wait(job.upto, deadline).await {
            return false;
        }
        let tr = transcript.lock().expect("transcript lock");

        let draft: Vec<&str> = said.drafts.iter().map(|(_, d)| d.as_str()).collect();
        let now: Vec<&str> =
            said.drafts.iter().map(|(id, d)| tr.text_of(*id).unwrap_or(d)).collect();
        crate::transcript::changes_meaning(&draft.join(" "), &now.join(" "))
    };
    match stream(
        router,
        &first,
        prefer_image,
        hub,
        job.began,
        current,
        speculating.then_some(corrected),
    )
    .await
    {
        Some(result) => result,
        None => {
            let asked = job.open_question(transcript, &answered);
            let (prompt, _) = job.prompt(transcript, asked.as_deref(), &history, images);
            tracing::info!("the accurate text changed a term; asking again");
            hub.answer_again(asked.as_deref());
            let none: Option<std::future::Ready<bool>> = None;
            stream(router, &prompt, prefer_image, hub, job.began, current, none)
                .await
                .unwrap_or(Ok(()))
        }
    }
}

pub(super) async fn settle_and_shot(
    settle: impl std::future::Future<Output = ()>,
    shot: impl std::future::Future<Output = Vec<Vec<u8>>>,
) -> Vec<Vec<u8>> {
    let (_, images) = tokio::join!(settle, shot);
    images
}

pub(super) async fn stream(
    router: &Router,
    prompt: &crate::llm::Prompt,
    prefer_image: bool,
    hub: &Hub,
    began: Instant,
    current: &(dyn Fn() -> bool + Sync),
    restart: Option<impl std::future::Future<Output = bool>>,
) -> Option<Result<(), crate::llm::LlmError>> {
    let (tx, mut rx) = mpsc::channel::<LlmEvent>(64);
    let ask = router.ask(prompt, prefer_image, tx);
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

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Cover {
    Plain,
    HideOverlay,
    ShowProbe,
}

struct UndoOnDrop<'a>(Option<&'a Shell>, ShellEvent);

impl Drop for UndoOnDrop<'_> {
    fn drop(&mut self) {
        if let Some(ui) = self.0 {
            let _ = ui.send(self.1);
        }
    }
}

impl Cover {
    pub(super) fn hiding(hide: bool) -> Self {
        if hide { Cover::HideOverlay } else { Cover::Plain }
    }
}

static SHOOTING: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

pub(super) async fn covered_while<T>(
    ui: Option<&Shell>,
    cover: Cover,
    take: impl Future<Output = T>,
) -> T {
    let _turn = SHOOTING.lock().await;
    let (start, undo, settle) = match cover {
        Cover::Plain => return take.await,
        Cover::HideOverlay => (ShellEvent::ShotHide, ShellEvent::ShotShow, 120),
        Cover::ShowProbe => (ShellEvent::StealthProbe(true), ShellEvent::StealthProbe(false), 220),
    };
    let Some(ui) = ui else { return take.await };
    let undo = UndoOnDrop(Some(ui), undo);
    let _ = ui.send(start);
    tokio::time::sleep(Duration::from_millis(settle)).await;
    let out = take.await;
    drop(undo);
    out
}

pub(super) async fn grab_screen(
    conn: &portal::Portal,
    ui: Option<&Shell>,
    max_edge: u32,
    cover: Cover,
) -> Option<Vec<u8>> {
    if !conn.usable().await {
        tracing::warn!("screenshot skipped: xdg-desktop-portal is not answering");
        return None;
    }
    let shot = covered_while(ui, cover, async {
        tokio::time::timeout(Duration::from_secs(10), portal::screenshot(conn)).await
    })
    .await;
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

#[cfg(any(not(target_os = "linux"), test))]
pub fn frame_png(f: lma_platform::screen::Frame) -> anyhow::Result<Vec<u8>> {
    let (w, h) = (f.width, f.height);
    let img = image::RgbaImage::from_raw(w, h, f.rgba)
        .ok_or_else(|| anyhow::anyhow!("the frame is shorter than {w}x{h}"))?;
    let mut out = std::io::Cursor::new(Vec::new());
    img.write_to(&mut out, image::ImageFormat::Png)?;
    Ok(out.into_inner())
}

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

pub(super) fn render_history(history: &[Turn], budget: usize) -> String {
    let kept: Vec<&Turn> = history.iter().filter(|t| !t.answer.trim().is_empty()).collect();
    if kept.is_empty() || budget == 0 {
        return String::new();
    }
    let head = |i: usize, t: &Turn| {
        let label = match t.kind {
            AskKind::Hint => "Hint",
            AskKind::Solve => "Solve the task on the screen",
        };
        let q = t.question.as_deref().map(|q| format!(" for \"{q}\"")).unwrap_or_default();
        let note = if t.cut { " (cut off before it was finished)" } else { "" };
        format!("[#{} {label}{q}]{note}\n", i + 1)
    };
    let stub = |t: &Turn| {
        let answer = t.answer.trim();
        let line = answer.lines().next().unwrap_or("");
        let short: String = line.chars().take(STUB_CHARS).collect();
        if short.chars().count() < answer.chars().count() {
            format!("{short} […]")
        } else {
            short
        }
    };
    let n = kept.len();
    let stubs: Vec<String> = kept.iter().map(|t| stub(t)).collect();
    let cost = |i: usize, body: &str| head(i, kept[i]).chars().count() + body.chars().count() + 2;

    let mut start = 0;
    let mut used: usize = (0..n).map(|i| cost(i, &stubs[i])).sum();
    while start < n && used > budget {
        used -= cost(start, &stubs[start]);
        start += 1;
    }
    let mut full = vec![false; n];
    for i in (start..n).rev() {
        let extra = kept[i].answer.trim().chars().count().saturating_sub(stubs[i].chars().count());
        if used + extra <= budget {
            used += extra;
            full[i] = true;
        } else {
            break;
        }
    }
    let mut out = String::new();
    for i in start..n {
        out.push_str(&head(i, kept[i]));
        if full[i] {
            out.push_str(kept[i].answer.trim());
        } else {
            out.push_str(&stubs[i]);
        }
        out.push_str("\n\n");
    }
    out
}

fn english_only(task: &str) -> bool {
    task == crate::presets::get("english").hint
}

pub(super) fn still_open(tr: &Transcript, question: &str, answered: &[String]) -> bool {
    !answered.iter().any(|a| a == question) || !tr.them_went_on_after(question)
}

pub const HISTORY_CHARS: usize = 12_000;

const STUB_CHARS: usize = 80;

pub(super) const HELP_TASK: &str = "Nobody asked the participant (Me) a direct question just \
now, but Me asked for help, so Me needs words to say next. Read the last part of the call and give \
what helps Me most: a reply to a request or an invitation said without a question mark (\"if you \
have one or two points, throw them at me\", \"I'd be curious what you think\", \"feel free to \
add\"), Me's own view, idea or a good question back on what Them is talking about, the rest of \
what Me started to say, or a short polite closing when the call is ending. Write only what Me \
says, first person, ready to say out loud. Never a summary or notes of what Them said.";

pub(super) fn language_of(text: &str) -> Option<&'static str> {
    let letters = text.chars().filter(|c| c.is_alphabetic());
    let (mut ru, mut other) = (0, 0);
    for c in letters {
        if matches!(c, 'а'..='я' | 'А'..='Я' | 'ё' | 'Ё') { ru += 1 } else { other += 1 }
    }
    match (ru, other) {
        (0, 0) => None,

        (ru, other) if ru * 3 >= other => Some("Russian"),
        _ => Some("English"),
    }
}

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

        None if searched && crate::presets::builtin(task) && !crate::presets::replies(task) => {
            (task.to_owned(), language_of(recent))
        }
        None if searched => {
            let lang = if english_only(task) { None } else { language_of(recent) };
            (format!("{task}\n\n{HELP_TASK}"), lang)
        }
        None => return task.to_owned(),
    };
    if auto_language && let Some(lang) = lang {
        out.push_str(&format!("\nWrite it in {lang}."));
    }
    out
}

pub(super) fn solve_prompt(task: &str, recent: &str, auto_language: bool) -> String {
    let mut out = task.to_owned();
    if auto_language && let Some(lang) = language_of(recent) {
        out.push_str(&format!("\nWrite it in {lang}."));
    }
    out
}

fn answer_budget(kind: AskKind, format: crate::config::AnswerFormat, local: bool) -> u32 {
    use crate::config::AnswerFormat;
    match (kind, format) {
        (_, AnswerFormat::Detailed) => {
            if local {
                2048
            } else {
                4096
            }
        }
        (AskKind::Solve, _) => {
            if local {
                1536
            } else {
                2048
            }
        }
        (_, AnswerFormat::Prompt) => {
            if local {
                1024
            } else {
                2048
            }
        }
        _ => {
            if local {
                640
            } else {
                1024
            }
        }
    }
}

pub(super) fn kind_may_shoot(kind: AskKind, llm: &crate::config::LlmConfig) -> bool {
    matches!(kind, AskKind::Solve) || (matches!(kind, AskKind::Hint) && llm.screenshot_on_hint)
}

pub(super) fn use_staged(kind: AskKind, allowed: bool, wants_image: bool) -> bool {
    matches!(kind, AskKind::Solve) && allowed && wants_image
}

pub fn build_prompt(
    system: &str,
    task: &str,
    transcript: &str,
    earlier: &str,
    images: Vec<Vec<u8>>,
    max_tokens: Option<u32>,
    tail: &str,
) -> Prompt {
    let body = if transcript.trim().is_empty() { "(nothing transcribed yet)" } else { transcript };
    let mut text = format!("{task}\n\n");
    if !earlier.is_empty() {
        text.push_str(
            "Earlier in this call you were asked and answered, oldest first and numbered; stay \
             consistent with these and build on them when the new question follows on:\n",
        );
        text.push_str(earlier);
        text.push('\n');
    }
    text.push_str(&format!("Meeting transcript, oldest first:\n{body}\n"));
    if !images.is_empty() {
        text.push_str(crate::llm::screenshot_note(images.len()));
    }
    if !tail.is_empty() {
        text.push_str(&format!("\n{tail}\n"));
    }
    Prompt { system: system.to_owned(), text, images, max_tokens, local: None, solve: false }
}
