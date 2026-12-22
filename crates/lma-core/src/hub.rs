use std::collections::{BTreeMap, VecDeque};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use serde::Serialize;

use crate::transcript::Speaker;
use tokio::sync::broadcast;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum AskKind {
    Hint,

    Solve,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Subtitle {
    pub id: u64,
    pub who: Option<Speaker>,
    pub text: String,

    pub draft: bool,

    #[serde(skip_serializing_if = "Option::is_none")]
    pub voice: Option<u8>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Turn {
    pub id: u64,
    pub kind: AskKind,
    pub question: Option<String>,
    pub answer: String,
    pub error: Option<String>,
    pub provider: Option<String>,
    pub first_token_ms: Option<u64>,

    pub at_ms: u64,

    pub cut: bool,
}

pub const MAX_TURNS: usize = 200;

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Boot {
    pub stage: String,
    pub pct: u8,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct ViewState {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub boot: Option<Boot>,
    pub subtitles: VecDeque<Subtitle>,

    pub turns: Arc<Vec<Turn>>,

    pub notice: Option<String>,

    pub hotkeys_note: Option<String>,

    pub capture_note: Option<String>,

    pub access_note: Option<String>,

    pub asked_ms: u64,

    pub ask_seq: u64,
    pub answer: String,
    pub answering: bool,
    pub provider: Option<String>,
    pub status: String,
    pub reading: bool,
    pub staged: usize,
    pub error: Option<String>,
    pub kind: Option<AskKind>,

    pub question: Option<String>,

    pub show_question: bool,
    pub first_token_ms: Option<u64>,
    pub recording: bool,

    pub voices: u8,

    pub recorded_ms: u64,
    pub auto: bool,
    pub auto_available: bool,

    pub hotkeys: BTreeMap<String, String>,
    #[serde(skip)]
    next_turn: u64,
    #[serde(skip)]
    rec_base: Duration,
    #[serde(skip)]
    rec_since: Option<Instant>,
}

impl ViewState {
    pub fn answered_questions(&self) -> Vec<String> {
        let live = self.kind.is_some() && self.error.is_none() && !self.answer.trim().is_empty();
        self.turns
            .iter()
            .filter(|t| t.error.is_none() && !t.answer.trim().is_empty())
            .filter_map(|t| t.question.clone())
            .chain(self.question.clone().filter(|_| live))
            .collect()
    }

    fn stamped(&self) -> Self {
        let mut s = self.clone();
        let total = self.rec_base + self.rec_since.map_or(Duration::ZERO, |t| t.elapsed());
        s.recorded_ms = u64::try_from(total.as_millis()).unwrap_or(u64::MAX);
        s
    }
}

#[derive(Debug, Clone, Serialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Update {
    Snapshot { state: Box<ViewState> },
    Subtitle(Subtitle),
    AnswerStart { provider: Option<String> },
    AnswerDelta { text: String },
    AnswerEnd,
    Status { text: String },
    Reading { on: bool },
    Staged { n: usize },
    Stealth { leaked: Option<bool> },
    Error { text: String },
    Boot { boot: Option<Boot> },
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

fn reset_conversation(s: &mut ViewState) {
    Arc::make_mut(&mut s.turns).clear();
    s.answer.clear();
    s.error = None;
    s.answering = false;
    s.provider = None;
    s.kind = None;
    s.question = None;
    s.show_question = false;
    s.first_token_ms = None;
    s.status.clear();
    s.reading = false;
}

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

    pub fn subtitle(&self, sub: Subtitle) {
        let keep = self.inner.keep_subtitles;
        let mut s = self.inner.state.lock().expect("hub state lock");
        s.voices = s.voices.max(sub.voice.unwrap_or(0));
        let subs = &mut s.subtitles;
        if let Some(old) = subs.iter_mut().find(|x| x.id == sub.id) {
            if !old.draft && sub.draft {
                return;
            }
            *old = sub.clone();
        } else {
            let at = subs.iter().position(|x| x.id > sub.id).unwrap_or(subs.len());
            if at == 0 && subs.len() >= keep {
                return;
            }
            subs.insert(at, sub.clone());
            while subs.len() > keep {
                subs.pop_front();
            }
        }
        let _ = self.inner.updates.send(Update::Subtitle(sub));
        self.notify(&s.stamped());
    }

    pub fn drop_subtitle(&self, id: u64) {
        let mut s = self.inner.state.lock().expect("hub state lock");
        let before = s.subtitles.len();
        s.subtitles.retain(|x| x.id != id);
        if s.subtitles.len() == before {
            return;
        }
        let state = s.stamped();
        let _ = self.inner.updates.send(Update::Snapshot { state: Box::new(state.clone()) });
        self.notify(&state);
    }

    pub fn drop_turn(&self, id: u64) {
        let mut s = self.inner.state.lock().expect("hub state lock");
        let before = s.turns.len();
        Arc::make_mut(&mut s.turns).retain(|t| t.id != id);
        if s.turns.len() == before {
            return;
        }
        let state = s.stamped();
        let _ = self.inner.updates.send(Update::Snapshot { state: Box::new(state.clone()) });
        self.notify(&state);
    }

    pub fn drop_current(&self) {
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

    pub fn new_conversation(&self) {
        self.apply_snapshot(reset_conversation);
    }

    pub fn reset_all(&self) {
        self.apply_snapshot(|s| {
            s.subtitles.clear();
            s.voices = 0;
            reset_conversation(s);
        });
    }

    pub fn ask_begin(&self, kind: AskKind, question: Option<&str>, remember: bool) {
        self.apply_snapshot(|s| {
            if !remember {
                Arc::make_mut(&mut s.turns).clear();
            } else if let Some(prev) = s.kind
                && (!s.answer.is_empty() || s.error.is_some())
            {
                s.next_turn += 1;
                let turn = Turn {
                    id: s.next_turn,
                    kind: prev,
                    question: s.question.take(),
                    answer: std::mem::take(&mut s.answer),
                    error: s.error.clone(),
                    provider: s.provider.clone(),
                    first_token_ms: s.first_token_ms,
                    at_ms: s.asked_ms,
                    cut: s.answering,
                };
                let turns = Arc::make_mut(&mut s.turns);
                turns.push(turn);
                let over = turns.len().saturating_sub(MAX_TURNS);
                turns.drain(..over);
            }
            s.asked_ms = s.stamped().recorded_ms;
            s.ask_seq += 1;
            s.answer.clear();
            s.error = None;
            s.answering = true;
            s.provider = None;
            s.status.clear();
            s.reading = false;
            s.kind = Some(kind);
            s.question = question.map(str::to_owned);
            s.show_question = question.is_some() || kind == AskKind::Solve;
            s.first_token_ms = None;
        });
    }

    pub fn answer_again(&self, question: Option<&str>) {
        self.apply_snapshot(|s| {
            s.answer.clear();
            s.error = None;
            s.answering = true;
            s.provider = None;
            s.first_token_ms = None;
            s.question = question.map(str::to_owned);
            s.show_question = question.is_some() || s.kind == Some(AskKind::Solve);
        });
    }

    pub fn first_token(&self, ms: u64) {
        self.apply_snapshot(|s| s.first_token_ms = Some(ms));
    }

    pub fn dismiss_question(&self) {
        self.apply_snapshot(|s| s.show_question = false);
    }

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

    pub fn notice(&self, text: Option<&str>) {
        self.apply_snapshot(|s| s.notice = text.map(str::to_owned));
    }

    pub fn clear_notice_if(&self, stale: impl FnOnce(&str) -> bool) {
        let mut s = self.inner.state.lock().expect("hub state lock");
        if !s.notice.as_deref().is_some_and(stale) {
            return;
        }
        s.notice = None;
        let state = s.stamped();
        let _ = self.inner.updates.send(Update::Snapshot { state: Box::new(state.clone()) });
        drop(s);
        self.notify(&state);
    }

    pub fn hotkeys_note(&self, text: Option<&str>) {
        self.apply_snapshot(|s| s.hotkeys_note = text.map(str::to_owned));
    }

    pub fn capture_note(&self, text: Option<&str>) {
        self.apply_snapshot(|s| s.capture_note = text.map(str::to_owned));
    }

    pub fn access_note(&self, text: &str) {
        self.apply_snapshot(|s| s.access_note = Some(text.to_owned()));
    }

    pub fn clear_access_note(&self, text: &str) {
        if self.snapshot().access_note.as_deref() == Some(text) {
            self.apply_snapshot(|s| {
                s.access_note.take_if(|n| n == text);
            });
        }
    }

    pub fn status(&self, text: &str) {
        self.apply(Update::Status { text: text.to_owned() }, |s| s.status = text.to_owned());
    }

    pub fn reading(&self, on: bool) {
        self.apply(Update::Reading { on }, |s| s.reading = on);
    }

    pub fn staged(&self, n: usize) {
        self.apply(Update::Staged { n }, |s| s.staged = n);
    }

    pub fn stealth(&self, leaked: Option<bool>) {
        self.apply(Update::Stealth { leaked }, |_| {});
    }

    pub fn boot(&self, stage: &str, pct: u8) {
        let b = Boot { stage: stage.to_owned(), pct };
        self.apply(Update::Boot { boot: Some(b.clone()) }, |s| s.boot = Some(b));
    }

    pub fn boot_done(&self) {
        self.apply(Update::Boot { boot: None }, |s| s.boot = None);
    }

    pub fn error(&self, text: &str) {
        self.apply(Update::Error { text: text.to_owned() }, |s| {
            s.error = Some(text.to_owned());
            s.answering = false;
        });
    }

    fn apply(&self, update: Update, change: impl FnOnce(&mut ViewState)) {
        let mut s = self.inner.state.lock().expect("hub state lock");
        change(&mut s);
        let _ = self.inner.updates.send(update);
        self.notify(&s.stamped());
    }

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

    fn sub(id: u64, text: &str, draft: bool) -> Subtitle {
        Subtitle { id, who: None, text: text.into(), draft, voice: None }
    }

    #[test]
    fn the_count_of_voices_grows_with_the_highest_number_seen() {
        let hub = Hub::new(3);
        hub.subtitle(sub(1, "a", false));
        assert_eq!(hub.snapshot().voices, 0);
        hub.subtitle(Subtitle { voice: Some(2), ..sub(2, "b", false) });
        hub.subtitle(Subtitle { voice: Some(1), ..sub(3, "c", false) });
        assert_eq!(hub.snapshot().voices, 2);
    }

    fn lines(hub: &Hub) -> Vec<(u64, String, bool)> {
        hub.snapshot().subtitles.into_iter().map(|s| (s.id, s.text, s.draft)).collect()
    }

    #[test]
    fn the_reading_flag_toggles_on_and_off() {
        let hub = Hub::new(3);
        assert!(!hub.snapshot().reading);
        hub.reading(true);
        assert!(hub.snapshot().reading);
        hub.reading(false);
        assert!(!hub.snapshot().reading);
    }

    #[test]
    fn ask_begin_resets_a_stale_reading_flag() {
        let hub = Hub::new(3);
        hub.reading(true);
        hub.ask_begin(AskKind::Solve, None, true);
        assert!(!hub.snapshot().reading, "a new card must start without the reading mark");
    }

    #[test]
    fn clearing_the_conversation_drops_the_reading_flag() {
        let hub = Hub::new(3);
        hub.reading(true);
        hub.new_conversation();
        assert!(!hub.snapshot().reading, "a clear during a grab must not leave the mark up");
    }

    #[test]
    fn subtitles_keep_only_the_newest() {
        let hub = Hub::new(2);
        for (id, t) in [(1, "a"), (2, "b"), (3, "c")] {
            hub.subtitle(sub(id, t, false));
        }
        let texts: Vec<String> = hub.snapshot().subtitles.into_iter().map(|s| s.text).collect();
        assert_eq!(texts, ["b", "c"]);
    }

    #[test]
    fn the_final_text_replaces_the_draft_line() {
        let hub = Hub::new(3);
        hub.subtitle(sub(1, "Рейдис", true));
        hub.subtitle(sub(2, "дальше", true));
        hub.subtitle(sub(1, "Redis", false));
        assert_eq!(lines(&hub), [(1, "Redis".into(), false), (2, "дальше".into(), true)]);
        hub.subtitle(sub(1, "Рейдис", true));
        assert_eq!(lines(&hub)[0], (1, "Redis".into(), false), "a draft never undoes a fix");
    }

    #[test]
    fn a_dropped_line_goes_from_every_view() {
        let hub = Hub::new(3);
        hub.subtitle(sub(1, "a", false));
        hub.subtitle(sub(2, "b", false));
        let (_, mut rx) = hub.subscribe();
        hub.drop_subtitle(1);
        assert_eq!(lines(&hub), [(2, "b".into(), false)]);
        assert!(matches!(rx.try_recv().unwrap(), Update::Snapshot { .. }));
        hub.drop_subtitle(9);
        assert!(rx.try_recv().is_err(), "nothing to drop, nothing sent");
    }

    #[test]
    fn lines_stay_in_utterance_order() {
        let hub = Hub::new(3);
        hub.subtitle(sub(2, "two", true));
        hub.subtitle(sub(1, "one", false));
        hub.subtitle(sub(3, "three", true));
        let ids: Vec<u64> = lines(&hub).into_iter().map(|l| l.0).collect();
        assert_eq!(ids, [1, 2, 3]);
        let (_, mut rx) = hub.subscribe();
        hub.subtitle(sub(0, "too old", false));
        assert_eq!(lines(&hub).len(), 3);
        assert!(lines(&hub).iter().all(|l| l.0 != 0), "an evicted line does not come back");
        assert!(rx.try_recv().is_err(), "and the page is not told about it");
        hub.subtitle(sub(4, "four", false));
        let ids: Vec<u64> = lines(&hub).into_iter().map(|l| l.0).collect();
        assert_eq!(ids, [2, 3, 4]);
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
        hub.subtitle(sub(1, "before", false));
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
        hub.subtitle(sub(1, "a", false));
        hub.status("ok");
        hub.new_conversation();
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
        hub.ask_begin(AskKind::Solve, Some("what is 2+2?"), true);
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
        hub.ask_begin(AskKind::Solve, None, true);
        assert!(hub.snapshot().show_question, "a Solve without text still shows its bar");
        hub.dismiss_question();
        hub.new_conversation();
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

    fn answered(hub: &Hub, kind: AskKind, q: Option<&str>, a: &str) {
        hub.ask_begin(kind, q, true);
        hub.answer_start(Some("claude"));
        hub.first_token(700);
        hub.answer_delta(a);
        hub.answer_end();
    }

    #[test]
    fn the_next_ask_moves_the_answer_into_the_feed() {
        let hub = Hub::new(1);
        answered(&hub, AskKind::Hint, Some("q1"), "a1");
        answered(&hub, AskKind::Solve, None, "a2");
        hub.ask_begin(AskKind::Hint, Some("q3"), true);
        let s = hub.snapshot();
        assert_eq!(s.turns.len(), 2);
        assert_eq!(
            s.turns[0],
            Turn {
                id: 1,
                kind: AskKind::Hint,
                question: Some("q1".into()),
                answer: "a1".into(),
                error: None,
                provider: Some("claude".into()),
                first_token_ms: Some(700),
                at_ms: 0,
                cut: false,
            }
        );
        assert_eq!((s.turns[1].kind, s.turns[1].answer.as_str()), (AskKind::Solve, "a2"));
        assert_eq!((s.answer.as_str(), s.question.as_deref()), ("", Some("q3")));
    }

    #[test]
    fn nothing_to_keep_means_no_turn() {
        let hub = Hub::new(1);
        hub.ask_begin(AskKind::Hint, None, true);
        hub.ask_begin(AskKind::Hint, None, true);
        assert!(hub.snapshot().turns.is_empty(), "an ask with no answer and no error");
        hub.error("claude failed: 529");
        hub.ask_begin(AskKind::Hint, None, true);
        let s = hub.snapshot();
        assert_eq!(s.turns.len(), 1, "a failed ask is kept so the feed shows it");
        assert_eq!(s.turns[0].error.as_deref(), Some("claude failed: 529"));
    }

    #[test]
    fn without_remember_and_on_a_new_conversation_the_feed_is_empty() {
        let hub = Hub::new(1);
        answered(&hub, AskKind::Hint, Some("q1"), "a1");
        answered(&hub, AskKind::Hint, Some("q2"), "a2");
        assert_eq!(hub.snapshot().turns.len(), 1);
        hub.ask_begin(AskKind::Hint, None, false);
        assert!(hub.snapshot().turns.is_empty());
        answered(&hub, AskKind::Hint, Some("q3"), "a3");
        hub.ask_begin(AskKind::Hint, None, true);
        assert_eq!(hub.snapshot().turns.len(), 1);
        hub.new_conversation();
        let s = hub.snapshot();
        assert!(s.turns.is_empty() && s.answer.is_empty() && s.kind.is_none());
    }

    #[test]
    fn reset_all_clears_subtitles_while_new_conversation_keeps_them() {
        let hub = Hub::new(3);
        hub.subtitle(Subtitle { voice: Some(2), ..sub(1, "a", false) });
        hub.subtitle(sub(2, "b", false));
        answered(&hub, AskKind::Hint, Some("q"), "a");
        hub.ask_begin(AskKind::Hint, None, true);
        assert_eq!(hub.snapshot().turns.len(), 1);

        hub.new_conversation();
        let s = hub.snapshot();
        assert!(s.turns.is_empty() && s.answer.is_empty() && s.kind.is_none());
        assert_eq!(s.subtitles.len(), 2, "new_conversation leaves the subtitles");
        assert_eq!(s.voices, 2);

        answered(&hub, AskKind::Hint, Some("q2"), "a2");
        hub.ask_begin(AskKind::Hint, None, true);
        hub.reset_all();
        let s = hub.snapshot();
        assert!(
            s.subtitles.is_empty() && s.turns.is_empty() && s.answer.is_empty() && s.kind.is_none()
        );
        assert_eq!(s.voices, 0, "the speaker count resets too");
    }

    #[test]
    fn the_feed_keeps_the_newest_turns() {
        let hub = Hub::new(1);
        for i in 0..=MAX_TURNS + 1 {
            answered(&hub, AskKind::Hint, None, &format!("a{i}"));
        }
        hub.ask_begin(AskKind::Hint, None, true);
        let turns = hub.snapshot().turns;
        assert_eq!(turns.len(), MAX_TURNS);
        assert_eq!(turns.first().unwrap().answer, "a2");
        assert_eq!(turns.last().unwrap().answer, format!("a{}", MAX_TURNS + 1));
    }

    #[test]
    fn a_turn_remembers_when_it_was_asked() {
        let hub = Hub::new(1);
        hub.recording(true);
        std::thread::sleep(std::time::Duration::from_millis(30));
        answered(&hub, AskKind::Hint, None, "a");
        let asked = hub.snapshot().asked_ms;
        assert!(asked >= 30, "{asked}");
        hub.ask_begin(AskKind::Hint, None, true);
        assert_eq!(hub.snapshot().turns[0].at_ms, asked);
    }

    #[test]
    fn ask_seq_rises_per_ask_and_survives_a_clear() {
        let hub = Hub::new(1);
        let s0 = hub.snapshot().ask_seq;
        hub.ask_begin(AskKind::Hint, None, true);
        let s1 = hub.snapshot().ask_seq;
        assert!(s1 > s0, "a new ask bumps the id: {s0} -> {s1}");
        hub.answer_again(None);
        assert_eq!(hub.snapshot().ask_seq, s1, "restarting the same ask keeps its id");
        hub.ask_begin(AskKind::Hint, None, true);
        let s2 = hub.snapshot().ask_seq;
        assert!(s2 > s1, "the next ask bumps again: {s1} -> {s2}");
        hub.reset_all();
        hub.ask_begin(AskKind::Hint, None, true);
        assert!(hub.snapshot().ask_seq > s2, "a clear must not reset the id — asks stay distinct");
    }

    #[test]
    fn turn_ids_keep_counting_across_conversations() {
        let hub = Hub::new(1);
        for a in ["a1", "a2", "a3"] {
            answered(&hub, AskKind::Hint, None, a);
        }
        hub.ask_begin(AskKind::Hint, None, true);
        let ids: Vec<u64> = hub.snapshot().turns.iter().map(|t| t.id).collect();
        assert_eq!(ids, vec![1, 2, 3]);
        hub.new_conversation();
        answered(&hub, AskKind::Hint, None, "b1");
        hub.ask_begin(AskKind::Hint, None, true);
        assert_eq!(hub.snapshot().turns[0].id, 4, "an id is never reused");
    }

    #[test]
    fn an_answer_stopped_midway_is_marked_cut() {
        let hub = Hub::new(1);
        answered(&hub, AskKind::Hint, None, "whole");
        hub.ask_begin(AskKind::Hint, None, true);
        hub.answer_start(Some("claude"));
        hub.answer_delta("half");
        hub.ask_begin(AskKind::Hint, None, true);
        let turns = hub.snapshot().turns;
        assert_eq!((turns[0].answer.as_str(), turns[0].cut), ("whole", false));
        assert_eq!((turns[1].answer.as_str(), turns[1].cut), ("half", true));
    }

    #[test]
    fn clearing_a_notice_by_test_leaves_a_different_one() {
        let hub = Hub::new(1);
        hub.notice(Some("first"));
        hub.clear_notice_if(|n| n == "first");
        assert_eq!(hub.snapshot().notice, None);
        hub.notice(Some("second"));
        hub.clear_notice_if(|n| n == "first");
        assert_eq!(hub.snapshot().notice.as_deref(), Some("second"));
    }

    #[test]
    fn the_capture_note_outlives_the_notice_and_the_record_button() {
        let hub = Hub::new(1);
        hub.capture_note(Some("visible in screen sharing"));
        hub.notice(Some("audio stopped"));
        hub.notice(None);
        hub.clear_notice_if(|_| true);
        assert_eq!(hub.snapshot().capture_note.as_deref(), Some("visible in screen sharing"));
        assert_eq!(hub.snapshot().notice, None);
        hub.capture_note(None);
        assert_eq!(hub.snapshot().capture_note, None);
    }

    #[test]
    fn an_access_note_goes_only_when_its_own_reason_goes() {
        let hub = Hub::new(1);
        hub.access_note("no screen");
        hub.notice(Some("audio stopped"));
        hub.notice(None);
        hub.clear_access_note("no sound");
        assert_eq!(hub.snapshot().access_note.as_deref(), Some("no screen"));
        hub.access_note("no sound");
        hub.clear_access_note("no screen");
        assert_eq!(hub.snapshot().access_note.as_deref(), Some("no sound"));
        hub.clear_access_note("no sound");
        assert_eq!(hub.snapshot().access_note, None);
    }

    #[test]
    fn the_hotkeys_note_survives_clearing_the_notice() {
        let hub = Hub::new(1);
        hub.notice(Some("speech models are missing"));
        hub.hotkeys_note(Some("waiting"));
        hub.notice(None);
        assert_eq!(hub.snapshot().hotkeys_note.as_deref(), Some("waiting"));
        hub.hotkeys_note(None);
        hub.notice(Some("audio stopped"));
        assert_eq!(hub.snapshot().notice.as_deref(), Some("audio stopped"));
        assert_eq!(hub.snapshot().hotkeys_note, None);
    }

    #[test]
    fn a_notice_is_not_an_answer_error() {
        let hub = Hub::new(1);
        answered(&hub, AskKind::Hint, None, "a1");
        hub.notice(Some("audio capture stopped"));
        assert_eq!(hub.snapshot().notice.as_deref(), Some("audio capture stopped"));
        hub.ask_begin(AskKind::Hint, None, true);
        let s = hub.snapshot();
        assert_eq!(s.turns[0].error, None);
        assert_eq!(s.notice.as_deref(), Some("audio capture stopped"), "it stays until cleared");
        hub.notice(None);
        assert_eq!(hub.snapshot().notice, None);
    }

    #[test]
    fn streaming_does_not_copy_the_feed() {
        let hub = Hub::new(1);
        answered(&hub, AskKind::Hint, None, "a1");
        hub.ask_begin(AskKind::Hint, None, true);
        let before = hub.snapshot();
        hub.answer_start(Some("claude"));
        hub.answer_delta("x");
        assert!(Arc::ptr_eq(&before.turns, &hub.snapshot().turns));
    }

    #[test]
    fn subtitles_say_who_spoke_to_the_page() {
        let hub = Hub::new(2);
        let (_, mut rx) = hub.subscribe();
        hub.subtitle(Subtitle {
            id: 7,
            who: Some(Speaker::Them),
            text: "how do you deploy?".into(),
            draft: true,
            voice: None,
        });
        let json = serde_json::to_value(rx.try_recv().unwrap()).unwrap();
        assert_eq!(
            json,
            serde_json::json!({
                "type": "subtitle", "id": 7, "who": "them", "text": "how do you deploy?",
                "draft": true
            })
        );
        assert_eq!(hub.snapshot().subtitles[0].who, Some(Speaker::Them));
    }

    #[test]
    fn update_json_shape_is_tagged() {
        let json = serde_json::to_string(&Update::AnswerDelta { text: "a".into() }).unwrap();
        assert_eq!(json, r#"{"type":"answer_delta","text":"a"}"#);
    }

    #[test]
    fn only_hints_that_showed_an_answer_count_as_answered() {
        let hub = Hub::new(8);
        assert!(hub.snapshot().answered_questions().is_empty());
        hub.ask_begin(AskKind::Hint, Some("Why Rust?"), true);
        assert!(hub.snapshot().answered_questions().is_empty(), "nothing shown yet");
        hub.answer_delta("Speed.");
        assert_eq!(hub.snapshot().answered_questions(), ["Why Rust?"], "the live one counts");
        hub.ask_begin(AskKind::Hint, Some("And Go?"), true);
        hub.error("claude failed: 529");
        hub.ask_begin(AskKind::Hint, None, true);
        hub.answer_delta("Sure.");
        assert_eq!(hub.snapshot().answered_questions(), ["Why Rust?"], "a failed one does not");
    }

    #[test]
    fn asking_again_with_no_question_clears_the_old_one() {
        let hub = Hub::new(8);
        hub.ask_begin(AskKind::Hint, Some("Why Rust?"), true);
        hub.answer_again(None);
        assert_eq!(hub.snapshot().question, None);
        assert!(!hub.snapshot().show_question);
        hub.ask_begin(AskKind::Solve, None, true);
        hub.answer_again(None);
        assert!(hub.snapshot().show_question, "a Solve keeps its bar");
    }
}
