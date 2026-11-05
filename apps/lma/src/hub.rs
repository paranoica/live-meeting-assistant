//! Shared view state: one writer API, fanned out to the overlay and the web page.

use std::collections::{BTreeMap, VecDeque};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use serde::Serialize;
use tokio::sync::broadcast;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum AskKind {
    /// Help with the conversation: answer the question just asked, or sum up.
    Hint,
    /// Solve the task on the screen.
    Solve,
}

/// What every view renders.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct ViewState {
    pub subtitles: VecDeque<String>,
    pub answer: String,
    pub answering: bool,
    pub provider: Option<String>,
    pub status: String,
    pub error: Option<String>,
    pub kind: Option<AskKind>,
    /// What the current answer responds to, shown above it.
    pub question: Option<String>,
    /// The bar above the answer is shown until its × is pressed; a Solve shows it without text.
    pub show_question: bool,
    pub first_token_ms: Option<u64>,
    pub recording: bool,
    /// Recorded time as of when this state was published; views add their own clock while
    /// `recording` is true.
    pub recorded_ms: u64,
    pub auto: bool,
    pub auto_available: bool,
    /// Shortcut id to the trigger the desktop actually bound.
    pub hotkeys: BTreeMap<String, String>,
    #[serde(skip)]
    rec_base: Duration,
    #[serde(skip)]
    rec_since: Option<Instant>,
}

impl ViewState {
    /// A copy with `recorded_ms` brought up to now.
    fn stamped(&self) -> Self {
        let mut s = self.clone();
        let total = self.rec_base + self.rec_since.map_or(Duration::ZERO, |t| t.elapsed());
        s.recorded_ms = u64::try_from(total.as_millis()).unwrap_or(u64::MAX);
        s
    }
}

/// Incremental updates for the web page; a client that connects late gets `Snapshot` first.
#[derive(Debug, Clone, Serialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Update {
    Snapshot { state: Box<ViewState> },
    Subtitle { text: String },
    AnswerStart { provider: Option<String> },
    AnswerDelta { text: String },
    AnswerEnd,
    Status { text: String },
    Error { text: String },
}

type Notify = Box<dyn Fn(&ViewState) + Send + Sync>;

#[derive(Clone)]
pub struct Hub {
    inner: Arc<Inner>,
}

struct Inner {
    state: Mutex<ViewState>,
    updates: broadcast::Sender<Update>,
    notify: Mutex<Option<Notify>>,
    keep_subtitles: usize,
}

const ANSWER_CAP: usize = 64 * 1024;

impl Hub {
    pub fn new(keep_subtitles: usize) -> Self {
        let (updates, _) = broadcast::channel(512);
        Self {
            inner: Arc::new(Inner {
                state: Mutex::new(ViewState::default()),
                updates,
                notify: Mutex::new(None),
                keep_subtitles: keep_subtitles.max(1),
            }),
        }
    }

    /// Installs the overlay callback; it gets the full state after each change.
    pub fn set_notify(&self, f: impl Fn(&ViewState) + Send + Sync + 'static) {
        *self.inner.notify.lock().expect("hub notify lock") = Some(Box::new(f));
    }

    pub fn subscribe(&self) -> (ViewState, broadcast::Receiver<Update>) {
        let state = self.inner.state.lock().expect("hub state lock");
        (state.stamped(), self.inner.updates.subscribe())
    }

    pub fn snapshot(&self) -> ViewState {
        self.inner.state.lock().expect("hub state lock").stamped()
    }

    pub fn subtitle(&self, text: &str) {
        let keep = self.inner.keep_subtitles;
        self.apply(Update::Subtitle { text: text.to_owned() }, |s| {
            s.subtitles.push_back(text.to_owned());
            while s.subtitles.len() > keep {
                s.subtitles.pop_front();
            }
        });
    }

    pub fn answer_start(&self, provider: Option<&str>) {
        self.apply(Update::AnswerStart { provider: provider.map(str::to_owned) }, |s| {
            s.answer.clear();
            s.answering = true;
            s.error = None;
            s.provider = provider.map(str::to_owned);
        });
    }

    pub fn answer_delta(&self, text: &str) {
        self.apply(Update::AnswerDelta { text: text.to_owned() }, |s| {
            if s.answer.len() + text.len() <= ANSWER_CAP {
                s.answer.push_str(text);
            }
        });
    }

    pub fn answer_end(&self) {
        self.apply(Update::AnswerEnd, |s| s.answering = false);
    }

    pub fn clear_answer(&self) {
        self.apply_snapshot(|s| {
            s.answer.clear();
            s.error = None;
            s.answering = false;
            s.provider = None;
            s.kind = None;
            s.question = None;
            s.show_question = false;
            s.first_token_ms = None;
        });
    }

    /// A new ask replaces the previous answer, its card and its question.
    pub fn ask_begin(&self, kind: AskKind, question: Option<&str>) {
        self.apply_snapshot(|s| {
            s.answer.clear();
            s.error = None;
            s.answering = true;
            s.provider = None;
            s.kind = Some(kind);
            s.question = question.map(str::to_owned);
            s.show_question = question.is_some() || kind == AskKind::Solve;
            s.first_token_ms = None;
        });
    }

    pub fn first_token(&self, ms: u64) {
        self.apply_snapshot(|s| s.first_token_ms = Some(ms));
    }

    pub fn dismiss_question(&self) {
        self.apply_snapshot(|s| s.show_question = false);
    }

    /// Starts or stops the recording clock; repeating the current state changes nothing.
    pub fn recording(&self, on: bool) {
        self.apply_snapshot(|s| {
            match (on, s.rec_since) {
                (true, None) => s.rec_since = Some(Instant::now()),
                (false, Some(t)) => {
                    s.rec_base += t.elapsed();
                    s.rec_since = None;
                }
                _ => {}
            }
            s.recording = on;
        });
    }

    pub fn set_auto(&self, on: bool, available: bool) {
        self.apply_snapshot(|s| {
            s.auto = on;
            s.auto_available = available;
        });
    }

    pub fn set_hotkeys(&self, hotkeys: BTreeMap<String, String>) {
        self.apply_snapshot(|s| s.hotkeys = hotkeys);
    }

    pub fn status(&self, text: &str) {
        self.apply(Update::Status { text: text.to_owned() }, |s| s.status = text.to_owned());
    }

    pub fn error(&self, text: &str) {
        self.apply(Update::Error { text: text.to_owned() }, |s| {
            s.error = Some(text.to_owned());
            s.answering = false;
        });
    }

    /// Changes the state and publishes it under one lock, so subscribers never see an update
    /// twice (once in a snapshot, once as a delta) and the overlay gets states in order. Both
    /// sends are non-blocking.
    fn apply(&self, update: Update, change: impl FnOnce(&mut ViewState)) {
        let mut s = self.inner.state.lock().expect("hub state lock");
        change(&mut s);
        let _ = self.inner.updates.send(update);
        self.notify(&s.stamped());
    }

    /// For changes too rare to deserve their own update type: the page gets the whole state.
    fn apply_snapshot(&self, change: impl FnOnce(&mut ViewState)) {
        let mut s = self.inner.state.lock().expect("hub state lock");
        change(&mut s);
        let state = s.stamped();
        let _ = self.inner.updates.send(Update::Snapshot { state: Box::new(state.clone()) });
        self.notify(&state);
    }

    fn notify(&self, state: &ViewState) {
        if let Some(f) = self.inner.notify.lock().expect("hub notify lock").as_ref() {
            f(state);
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicUsize, Ordering};

    use super::*;

    #[test]
    fn subtitles_keep_only_the_newest() {
        let hub = Hub::new(2);
        for t in ["a", "b", "c"] {
            hub.subtitle(t);
        }
        assert_eq!(hub.snapshot().subtitles, VecDeque::from(vec!["b".into(), "c".into()]));
    }

    #[test]
    fn an_answer_resets_the_previous_one_and_error() {
        let hub = Hub::new(2);
        hub.answer_start(Some("x"));
        hub.answer_delta("old");
        hub.error("boom");
        hub.answer_start(Some("y"));
        hub.answer_delta("He");
        hub.answer_delta("llo");
        let s = hub.snapshot();
        assert_eq!(s.answer, "Hello");
        assert!(s.answering);
        assert_eq!(s.error, None);
        assert_eq!(s.provider.as_deref(), Some("y"));
        hub.answer_end();
        assert!(!hub.snapshot().answering);
    }

    #[test]
    fn subscribers_get_updates_in_order_and_late_ones_get_state() {
        let hub = Hub::new(3);
        hub.subtitle("before");
        let (state, mut rx) = hub.subscribe();
        assert_eq!(state.subtitles.len(), 1);
        hub.answer_start(None);
        hub.answer_delta("x");
        assert!(matches!(rx.try_recv().unwrap(), Update::AnswerStart { .. }));
        assert!(matches!(rx.try_recv().unwrap(), Update::AnswerDelta { text } if text == "x"));
    }

    #[test]
    fn notify_fires_on_every_change() {
        let hub = Hub::new(1);
        let n = Arc::new(AtomicUsize::new(0));
        let c = n.clone();
        hub.set_notify(move |_| {
            c.fetch_add(1, Ordering::SeqCst);
        });
        hub.subtitle("a");
        hub.status("ok");
        hub.clear_answer();
        assert_eq!(n.load(Ordering::SeqCst), 3);
    }

    #[test]
    fn answer_is_capped() {
        let hub = Hub::new(1);
        hub.answer_start(None);
        let chunk = "x".repeat(ANSWER_CAP);
        hub.answer_delta(&chunk);
        hub.answer_delta("y");
        assert_eq!(hub.snapshot().answer.len(), ANSWER_CAP);
    }

    #[test]
    fn recording_clock_runs_only_while_recording() {
        let hub = Hub::new(1);
        assert!(!hub.snapshot().recording);
        assert_eq!(hub.snapshot().recorded_ms, 0);
        hub.recording(true);
        std::thread::sleep(std::time::Duration::from_millis(40));
        let running = hub.snapshot();
        assert!(running.recording);
        assert!(running.recorded_ms >= 40, "{}", running.recorded_ms);
        hub.recording(false);
        let stopped = hub.snapshot().recorded_ms;
        assert!(stopped >= 40);
        std::thread::sleep(std::time::Duration::from_millis(30));
        assert_eq!(hub.snapshot().recorded_ms, stopped);
        hub.recording(false);
        assert_eq!(hub.snapshot().recorded_ms, stopped, "a second stop changes nothing");
        hub.recording(true);
        std::thread::sleep(std::time::Duration::from_millis(20));
        assert!(hub.snapshot().recorded_ms >= stopped + 20, "the clock adds up across runs");
    }

    #[test]
    fn an_ask_sets_kind_and_question_and_clear_drops_them() {
        let hub = Hub::new(1);
        hub.answer_start(Some("x"));
        hub.answer_delta("old");
        hub.first_token(900);
        hub.ask_begin(AskKind::Solve, Some("what is 2+2?"));
        let s = hub.snapshot();
        assert_eq!(s.kind, Some(AskKind::Solve));
        assert_eq!(s.question.as_deref(), Some("what is 2+2?"));
        assert_eq!(s.answer, "");
        assert!(s.answering);
        assert_eq!(s.first_token_ms, None);
        assert_eq!(s.provider, None);
        hub.first_token(1234);
        assert_eq!(hub.snapshot().first_token_ms, Some(1234));
        assert!(hub.snapshot().show_question);
        hub.dismiss_question();
        assert!(!hub.snapshot().show_question);
        assert_eq!(hub.snapshot().kind, Some(AskKind::Solve), "the card keeps its kind");
        hub.ask_begin(AskKind::Solve, None);
        assert!(hub.snapshot().show_question, "a Solve without text still shows its bar");
        hub.dismiss_question();
        hub.clear_answer();
        let s = hub.snapshot();
        assert_eq!((s.kind, s.question, s.first_token_ms), (None, None, None));
        assert!(!s.show_question);
    }

    #[test]
    fn rare_changes_reach_late_and_live_subscribers_as_snapshots() {
        let hub = Hub::new(1);
        let (_, mut rx) = hub.subscribe();
        hub.set_hotkeys([("ask".to_owned(), "Ctrl+Alt+Space".to_owned())].into());
        hub.set_auto(true, false);
        match rx.try_recv().unwrap() {
            Update::Snapshot { state } => assert_eq!(state.hotkeys["ask"], "Ctrl+Alt+Space"),
            other => panic!("{other:?}"),
        }
        match rx.try_recv().unwrap() {
            Update::Snapshot { state } => assert!(state.auto && !state.auto_available),
            other => panic!("{other:?}"),
        }
        let json = serde_json::to_value(hub.snapshot()).unwrap();
        assert!(json.get("rec_since").is_none(), "clock internals stay private");
        assert_eq!(json["kind"], serde_json::Value::Null);
    }

    #[test]
    fn update_json_shape_is_tagged() {
        let json = serde_json::to_string(&Update::AnswerDelta { text: "a".into() }).unwrap();
        assert_eq!(json, r#"{"type":"answer_delta","text":"a"}"#);
    }
}
