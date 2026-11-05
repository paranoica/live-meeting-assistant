//! Shared view state: one writer API, fanned out to the overlay and the web page.

use std::collections::VecDeque;
use std::sync::{Arc, Mutex};

use serde::Serialize;
use tokio::sync::broadcast;

/// What every view renders.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct ViewState {
    pub subtitles: VecDeque<String>,
    pub answer: String,
    pub answering: bool,
    pub provider: Option<String>,
    pub status: String,
    pub error: Option<String>,
}

/// Incremental updates for the web page; a client that connects late gets `Snapshot` first.
#[derive(Debug, Clone, Serialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Update {
    Snapshot { state: ViewState },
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
        (state.clone(), self.inner.updates.subscribe())
    }

    pub fn snapshot(&self) -> ViewState {
        self.inner.state.lock().expect("hub state lock").clone()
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
        let mut s = self.inner.state.lock().expect("hub state lock");
        s.answer.clear();
        s.error = None;
        s.answering = false;
        s.provider = None;
        let _ = self.inner.updates.send(Update::Snapshot { state: s.clone() });
        self.notify(&s);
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
        self.notify(&s);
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
    fn update_json_shape_is_tagged() {
        let json = serde_json::to_string(&Update::AnswerDelta { text: "a".into() }).unwrap();
        assert_eq!(json, r#"{"type":"answer_delta","text":"a"}"#);
    }
}
