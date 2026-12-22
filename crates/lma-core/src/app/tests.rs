use super::*;

fn prompt_of(
    system: &str,
    task: &str,
    text: &str,
    history: &[Turn],
    images: Vec<Vec<u8>>,
) -> Prompt {
    build_prompt(system, task, text, &render_history(history, HISTORY_CHARS), images, None, "")
}

fn soon(ms: u64) -> tokio::time::Instant {
    tokio::time::Instant::now() + Duration::from_millis(ms)
}

#[tokio::test]
async fn the_screenshot_is_grabbed_while_the_audio_settles() {
    let gate = Arc::new(tokio::sync::Notify::new());
    let waiting = gate.clone();
    let settle = async move { waiting.notified().await };
    let shot = async move {
        gate.notify_one();
        vec![vec![7u8]]
    };
    let out = tokio::time::timeout(Duration::from_secs(1), settle_and_shot(settle, shot))
        .await
        .expect("settle and the screenshot must run concurrently, not one after the other");
    assert_eq!(out, vec![vec![7u8]]);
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
        Ok(crate::stt::Heard { text: self.text.into(), lang: None, words: Vec::new() })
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
        Err(crate::stt::NoWhisper::FullGpu { need: 900 << 20, free: 300 << 20 }.into())
    };
    let other = || -> anyhow::Result<Box<dyn Hear>> {
        Ok(Box::new(Fake { text: "other", delay: Duration::ZERO }))
    };
    let hub = Hub::new(8);
    let mut e = or_instead(full(), &hub, other).expect("the other engine");
    assert_eq!(e.hear(&[]).unwrap().text, "other");
    let notice = hub.snapshot().notice.expect("the window says why");
    assert!(notice.contains("900 MB needed, 300 MB free"), "{notice}");

    let hub = Hub::new(8);
    let err = or_instead(full(), &hub, || anyhow::bail!("no parakeet")).err().unwrap();
    let text = format!("{err:#}");
    assert!(text.contains("no parakeet") && text.contains("no room on the GPU"), "{text}");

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
    let (lanes, heard_rx, threads) =
        start_lanes(fin, draft, None, &hub, Vec::new(), false).unwrap();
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
        journal: Arc::default(),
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
    r.until("draft", |r| r.lines() == [(64, "Рейдис упал".into(), true)]).await;
    r.until("final", |r| r.lines() == [(64, "Redis упал".into(), false)]).await;
    r.until("settled", Rig::settled).await;
    let text = r.transcript.lock().unwrap().render(1000);
    assert_eq!(text, "[00:00:01] Them: Redis упал");
}

#[tokio::test]
async fn when_the_accurate_pass_hears_nothing_or_is_missing_the_draft_stays() {
    for fin in [fake("  ", 0), broken()] {
        let r = rig(fin, Some(fake("Да.", 30)));
        r.say(None);
        r.until("draft kept as final", |r| r.lines() == [(64, "Да.".into(), false)]).await;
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
    r.until("final", |r| r.lines() == [(64, "Argo CD".into(), false)]).await;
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

    let n = JOB_QUEUE as u64 + 3;
    r.until("the last one final from its draft", |r| {
        r.lines().last() == Some(&(n << 6, "quick".into(), false))
    })
    .await;
    assert!(r.feed.lanes.left.finals.pending.lock().unwrap().iter().all(|id| *id < n << 6));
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
    let r =
        rig(fake("Как бы вы спроектировали сокращатель ссылок?", 50), Some(fake("Как бы вы", 0)));
    r.say(Some(Speaker::Them));
    r.say(Some(Speaker::Me));
    r.until("settled", Rig::settled).await;
    let who: Vec<_> = r.hub.snapshot().subtitles.iter().map(|s| s.who).collect();
    assert_eq!(who, [Some(Speaker::Them)]);
    assert_eq!(r.transcript.lock().unwrap().len(), 1);
}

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
    let (lanes, heard_rx, _t) = start_lanes(
        fake("final", 100),
        Some(fake("draft", 0)),
        Some(Voicing::Titanet(voices)),
        &hub,
        Vec::new(),
        false,
    )
    .unwrap();
    let r = rig(fake("x", 0), None);
    let feed = Feed { lanes, hub: hub.clone(), ..r.feed.clone() };
    tokio::spawn(take_heard(heard_rx, feed.listener()));
    let left = feed.lanes.left.clone();

    let speak = |who, at: u64, secs: usize| {
        hand_over(&feed, Some(who), Duration::from_secs(at), vec![0.1; 1600 * secs]);
    };
    speak(Speaker::Them, 1, 1);
    speak(Speaker::Them, 10, 2);
    speak(Speaker::Me, 20, 3);
    settle(&left, 3 << 6, WaitFor::Final, Instant::now() + SETTLE_LIMIT).await;
    let got: Vec<_> = hub.snapshot().subtitles.iter().map(|s| (s.who, s.voice, s.draft)).collect();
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

    for draft in [None, Some(broken())] {
        let hub = Hub::new(8);
        let voices: VoiceLoad =
            (Box::new(|| Some(Box::new(ByLength) as Box<dyn crate::voices::Print>)), prints());
        let (lanes, heard_rx, _t) = start_lanes(
            fake("final", 50),
            draft,
            Some(Voicing::Titanet(voices)),
            &hub,
            Vec::new(),
            false,
        )
        .unwrap();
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
    r.until("final", |r| r.lines() == [(64, "final".into(), false)]).await;
}

#[tokio::test]
async fn an_ask_waits_for_the_text_it_was_set_to() {
    let r = rig(fake("final", 300), Some(fake("draft", 0)));
    r.say(None);
    let left = r.feed.lanes.left.clone();
    let t = Instant::now();
    settle(&left, 64, WaitFor::Draft, Instant::now() + SETTLE_LIMIT).await;
    assert!(t.elapsed() < Duration::from_millis(200), "{:?}", t.elapsed());
    assert_eq!(r.transcript.lock().unwrap().render(100), "[00:00:01] draft");
    settle(&left, 64, WaitFor::Final, Instant::now() + SETTLE_LIMIT).await;
    assert_eq!(r.transcript.lock().unwrap().render(100), "[00:00:01] final");
    r.say(None);
    let t = Instant::now();
    settle(&left, 64, WaitFor::Final, Instant::now() + SETTLE_LIMIT).await;
    assert!(t.elapsed() < Duration::from_millis(50), "words after the ask do not count");
    let alone = rig(fake("only", 100), None);
    alone.say(None);
    let left = alone.feed.lanes.left.clone();
    settle(&left, 64, WaitFor::Draft, Instant::now() + SETTLE_LIMIT).await;
    assert_eq!(alone.transcript.lock().unwrap().render(100), "[00:00:01] only");
}

#[tokio::test]
async fn an_ask_on_drafts_still_gets_words_the_draft_missed() {
    for draft in [fake("  ", 0), broken()] {
        let r = rig(fake("Kubernetes или Nomad?", 200), Some(draft));
        r.say(Some(Speaker::Them));
        let left = r.feed.lanes.left.clone();
        let upto = r.feed.last_id.load(Ordering::SeqCst);
        assert_eq!(upto, 64);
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
        start_lanes(probe(loads.clone()), None, None, &hub, threads, false).unwrap();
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
    let (_lanes, _rx, _new) = start_lanes(probe, None, None, &hub, threads, false).unwrap();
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
    assert_eq!(p, "Answer.\n\nThe question to answer now: \"Сколько лет?\"\nWrite it in Russian.");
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
        format!("Answer.\n\n{HELP_TASK}\nWrite it in Russian."),
        "a task of the user's own is kept"
    );
    let default = crate::config::DEFAULT_TASK;
    let p = pointed(default, None, true, "Them: we release daily", true);
    assert_eq!(
        p,
        format!("{default}\n\n{HELP_TASK}\nWrite it in English."),
        "the default one stays"
    );
    assert_eq!(pointed("Answer.", None, false, ru, true), "Answer.", "not looked for");
    assert_eq!(pointed(default, None, true, "", true), format!("{default}\n\n{HELP_TASK}"));
}

#[test]
fn a_hint_with_no_question_still_gives_words_to_say_never_a_summary() {
    let asked = "Them: if you have one or two points, throw them at me";
    for task in [crate::config::DEFAULT_TASK, crate::presets::get("sales").hint, "Answer."] {
        let p = pointed(task, None, true, asked, true);
        assert!(p.contains(HELP_TASK), "{p}");
        let lower = p.to_lowercase();
        assert!(!lower.contains("sum up") && !lower.contains("note what"), "{p}");
    }
    assert!(HELP_TASK.contains("first person"));
    assert!(HELP_TASK.to_lowercase().contains("never a summary"));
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
fn a_typed_question_is_the_participants_own_in_its_language() {
    let t = typed_task("  what is CAP?  ", true);
    assert!(
        t.contains("asks you directly, not the other side") && t.contains("\"what is CAP?\""),
        "{t}"
    );
    assert!(t.ends_with("Write it in English."), "{t}");
    assert!(typed_task("что такое CAP?", true).ends_with("Write it in Russian."));
    assert!(!typed_task("what is CAP?", false).contains("Write it in"), "a fixed language");
}

#[test]
fn solve_speaks_the_meeting_language_when_auto() {
    assert!(
        solve_prompt("Solve the task.", "Them: как бы вы спроектировали кэш", true)
            .ends_with("Write it in Russian."),
        "a Russian meeting anchors the answer"
    );
    assert!(
        solve_prompt("Solve the task.", "Them: how would you design a cache", true)
            .ends_with("Write it in English."),
        "an English meeting anchors the answer"
    );
    assert_eq!(
        solve_prompt("Solve the task.", "", true),
        "Solve the task.",
        "no meeting, no anchor"
    );
    assert_eq!(
        solve_prompt("Solve the task.", "Them: привет", false),
        "Solve the task.",
        "a fixed answer language is left alone"
    );
}

#[test]
fn a_detailed_answer_gets_more_room_than_a_brief_one_on_a_local_model() {
    use crate::config::AnswerFormat;
    use crate::llm::Dialect;
    let ollama = crate::llm::ProviderConfig {
        name: "ollama".into(),
        kind: crate::llm::Kind::Openai,
        model: "gemma3:4b".into(),
        base_url: Some("http://127.0.0.1:11434/v1".into()),
        api_key_env: None,
        images: false,
        max_tokens: None,
        effort: None,
        temperature: None,
        seed: None,
        fallbacks: false,
        enabled: true,
        extra_body: None,
        think_on_solve: false,
    };
    let transcript = Arc::new(Mutex::new(Transcript::default()));
    let cap = |format: AnswerFormat, budget: Budget| {
        let llm = crate::config::LlmConfig { answer_format: format, ..Default::default() };
        let job = AskJob {
            kind: AskKind::Hint,
            find_question: false,
            llm: &llm,
            started: Instant::now(),
            upto: 1,
            began: Instant::now(),
            budget,
            fallback: None,
            image: false,
            typed: None,
            from: Duration::ZERO,
            whole: false,
            cut: Arc::default(),
        };
        let (prompt, _) = job.prompt(&transcript, None, &[], Vec::new());
        crate::llm::openai::OpenAi.build(&ollama, None, &prompt).body["max_tokens"]
            .as_u64()
            .expect("ollama caps the answer")
    };
    let local = Budget::local(crate::local::DEFAULT_WINDOW);
    let brief = cap(AnswerFormat::Brief, local);
    let detailed = cap(AnswerFormat::Detailed, local);
    assert!(brief <= 768, "a brief answer stays tight: {brief}");
    assert!(detailed >= 2048, "a detailed answer is not truncated at the brief cap: {detailed}");
    assert!(detailed > brief, "detailed gets more room than brief: {detailed} vs {brief}");
    assert!(
        cap(AnswerFormat::Detailed, Budget::CLOUD) > detailed,
        "a cloud model gets more room for a detailed answer than a small local one"
    );
}

#[test]
fn a_plain_hint_grabs_the_screen_only_when_asked() {
    let mut llm = crate::config::LlmConfig::default();
    assert!(kind_may_shoot(AskKind::Solve, &llm), "solve always needs the screen");
    assert!(!kind_may_shoot(AskKind::Hint, &llm), "a conversational hint does not, by default");
    llm.screenshot_on_hint = true;
    assert!(kind_may_shoot(AskKind::Hint, &llm), "opt-in brings the screen back to hints");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_typed_question_is_asked_instead_of_the_one_heard() {
    let (router, got) = llm_server(0).await;
    let hub = Hub::new(8);
    let transcript = Arc::new(Mutex::new(Transcript::default()));
    transcript.lock().unwrap().confirm(
        1,
        Duration::from_secs(1),
        Some(Speaker::Them),
        Some("Почему вы ушли с прошлой работы?"),
    );
    let left = Left {
        finals: Arc::default(),
        drafts: Arc::default(),
        draft_up: Arc::new(AtomicBool::new(false)),
        loaded: Arc::new(AtomicBool::new(true)),
    };
    let llm = crate::config::LlmConfig::default();
    let job = AskJob {
        kind: AskKind::Hint,
        find_question: false,
        llm: &llm,
        started: Instant::now(),
        upto: 1,
        began: Instant::now(),
        budget: Budget::CLOUD,
        fallback: None,
        image: false,
        typed: Some("Как коротко объяснить CAP-теорему?".into()),
        from: Duration::ZERO,
        whole: false,
        cut: Arc::default(),
    };
    answer(job, &hub, &router, &transcript, &left, async { Vec::new() }, &|| true).await.unwrap();
    let body = got.lock().unwrap()[0].clone();
    assert!(
        body.contains("asks you directly") && body.contains("Как коротко объяснить CAP-теорему?"),
        "{body}"
    );
    assert!(!body.contains("The question to answer now"), "not the heard one: {body}");
    assert!(body.contains("Почему вы ушли с прошлой работы?"), "the meeting goes along");
    assert_eq!(hub.snapshot().question.as_deref(), Some("Как коротко объяснить CAP-теорему?"));
}

#[test]
fn only_solve_spends_the_staged_screenshots() {
    assert!(use_staged(AskKind::Solve, true, true));
    assert!(!use_staged(AskKind::Solve, false, true), "screenshots were turned off since");
    assert!(!use_staged(AskKind::Hint, true, true), "a hint leaves the stack for a later solve");
    assert!(
        !use_staged(AskKind::Solve, true, false),
        "no image-capable provider, no point sending them"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_stack_of_screenshots_all_reach_the_request() {
    let (router, got) = llm_server(0).await;
    let hub = Hub::new(8);
    let transcript = Arc::new(Mutex::new(Transcript::default()));
    transcript.lock().unwrap().confirm(
        1,
        Duration::from_secs(1),
        Some(Speaker::Them),
        Some("task"),
    );
    let left = Left {
        finals: Arc::default(),
        drafts: Arc::default(),
        draft_up: Arc::new(AtomicBool::new(false)),
        loaded: Arc::new(AtomicBool::new(true)),
    };
    let llm = crate::config::LlmConfig::default();
    let job = AskJob {
        kind: AskKind::Solve,
        find_question: false,
        llm: &llm,
        started: Instant::now(),
        upto: 1,
        began: Instant::now(),
        budget: Budget::CLOUD,
        fallback: None,
        image: true,
        typed: None,
        from: Duration::ZERO,
        whole: false,
        cut: Arc::default(),
    };
    let staged = async { vec![vec![0xffu8], vec![0x00u8]] };
    answer(job, &hub, &router, &transcript, &left, staged, &|| true).await.unwrap();
    let body = got.lock().unwrap()[0].clone();
    assert!(body.contains("data:image/png;base64,/w=="), "first staged shot missing: {body}");
    assert!(body.contains("data:image/png;base64,AA=="), "second staged shot missing: {body}");
    assert_eq!(
        body.matches("data:image/png;base64,").count(),
        2,
        "both shots, no more no less: {body}"
    );
}

#[test]
fn reply_presets_keep_their_task_and_help_me_speak_when_nothing_was_asked() {
    let sales = crate::presets::get("sales").hint;
    assert_eq!(
        pointed(sales, None, true, "Them: у нас три тарифа", true),
        format!("{sales}\n\n{HELP_TASK}\nWrite it in Russian.")
    );
    let meeting = crate::presets::get("meeting").hint;
    let p = pointed(meeting, None, true, "Them: релиз в пятницу", true);
    assert_eq!(p, format!("{meeting}\nWrite it in Russian."), "notes already: kept as it is");
}

#[test]
fn the_reply_language_anchor_is_the_last_line_and_follows_the_question_and_the_setting() {
    let transcript = Arc::new(Mutex::new(Transcript::default()));
    transcript.lock().unwrap().confirm(
        1,
        Duration::from_secs(1),
        Some(Speaker::Them),
        Some("Почему вы ушли с прошлой работы?"),
    );
    fn job(llm: &crate::config::LlmConfig, typed: Option<String>) -> AskJob<'_> {
        AskJob {
            kind: AskKind::Hint,
            find_question: true,
            llm,
            started: Instant::now(),
            upto: 1,
            began: Instant::now(),
            budget: Budget::CLOUD,
            fallback: None,
            image: false,
            typed,
            from: Duration::ZERO,
            whole: false,
            cut: Arc::default(),
        }
    }
    let ends_with = |p: &Prompt, s: &str| p.text.trim_end().ends_with(s);

    let auto = crate::config::LlmConfig::default();
    let (ru, _) = job(&auto, None).prompt(
        &transcript,
        Some("Почему вы ушли с прошлой работы?"),
        &[],
        Vec::new(),
    );
    assert!(ends_with(&ru, "Reply in Russian."), "Russian question, Auto:\n{}", ru.text);

    let (en, _) =
        job(&auto, Some("How does the GC work?".into())).prompt(&transcript, None, &[], Vec::new());
    assert!(ends_with(&en, "Reply in English."), "English question, Auto:\n{}", en.text);

    let forced = crate::config::LlmConfig {
        answer_language: crate::config::AnswerLanguage::Ru,
        ..Default::default()
    };
    let (f, _) = job(&forced, Some("How does the GC work?".into())).prompt(
        &transcript,
        None,
        &[],
        Vec::new(),
    );
    assert!(
        ends_with(&f, "Reply in Russian."),
        "English question but answer_language=Ru:\n{}",
        f.text
    );

    let english = crate::config::LlmConfig { preset: "english".into(), ..Default::default() };
    let asked = Some("Почему вы ушли с прошлой работы?");
    let (e, _) = job(&english, None).prompt(&transcript, asked, &[], Vec::new());
    assert!(ends_with(&e, "Reply in English."), "English preset, Russian question:\n{}", e.text);
    let typed = Some("Как работает GC?".into());
    let (t, _) = job(&english, typed).prompt(&transcript, None, &[], Vec::new());
    assert!(ends_with(&t, "Reply in Russian."), "a typed question keeps its own:\n{}", t.text);
}

#[test]
fn the_image_budget_follows_the_real_screenshot_not_the_intent() {
    let transcript = Arc::new(Mutex::new(Transcript::default()));
    transcript.lock().unwrap().confirm(
        1,
        Duration::from_secs(1),
        Some(Speaker::Them),
        Some("расскажите про ваш опыт"),
    );
    let llm = crate::config::LlmConfig {
        docs: crate::context::Docs { cv: "x".repeat(3000), client: String::new() },
        ..Default::default()
    };
    let job = AskJob {
        kind: AskKind::Solve,
        find_question: false,
        llm: &llm,
        started: Instant::now(),
        upto: 1,
        began: Instant::now(),
        budget: Budget::local(1800),
        fallback: None,
        image: true,
        typed: None,
        from: Duration::ZERO,
        whole: false,
        cut: Arc::default(),
    };
    let (with_image, _, _) = job.compose(job.budget, &transcript, None, "", 1);
    let (no_image, _, _) = job.compose(job.budget, &transcript, None, "", 0);
    let (two_images, _, _) = job.compose(job.budget, &transcript, None, "", 2);
    assert!(
        no_image.chars().count() > with_image.chars().count(),
        "a None grab must free the image budget back to the docs: no_image={}, with_image={}",
        no_image.chars().count(),
        with_image.chars().count()
    );
    assert!(
        with_image.chars().count() > two_images.chars().count(),
        "each extra screenshot reserves another image's worth of budget: one={}, two={}",
        with_image.chars().count(),
        two_images.chars().count()
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn asks_read_the_session_and_a_summary_the_whole_of_it() {
    let (router, got) = llm_server(0).await;
    let hub = Hub::new(8);
    let transcript = Arc::new(Mutex::new(Transcript::default()));
    {
        let mut tr = transcript.lock().unwrap();
        tr.confirm(1, Duration::from_secs(1), Some(Speaker::Them), Some("прошлый созвон"));
        tr.confirm(2, Duration::from_secs(100), Some(Speaker::Them), Some("начало нового"));
        tr.confirm(3, Duration::from_secs(400), Some(Speaker::Them), Some("конец нового"));
    }
    let left = Left {
        finals: Arc::default(),
        drafts: Arc::default(),
        draft_up: Arc::new(AtomicBool::new(false)),
        loaded: Arc::new(AtomicBool::new(true)),
    };
    let llm = crate::config::LlmConfig { context_secs: 60, ..Default::default() };

    let started = Instant::now() - Duration::from_secs(410);
    let ask = |whole: bool, cut: Arc<AtomicBool>| AskJob {
        kind: AskKind::Hint,
        find_question: false,
        llm: &llm,
        started,
        upto: 3,
        began: Instant::now(),
        budget: Budget::CLOUD,
        fallback: None,
        image: false,
        typed: Some("Подведи итог".into()),
        from: Duration::from_secs(50),
        whole,
        cut,
    };
    let cut = Arc::new(AtomicBool::new(false));
    answer(
        ask(false, cut.clone()),
        &hub,
        &router,
        &transcript,
        &left,
        async { Vec::new() },
        &|| true,
    )
    .await
    .unwrap();
    answer(
        ask(true, cut.clone()),
        &hub,
        &router,
        &transcript,
        &left,
        async { Vec::new() },
        &|| true,
    )
    .await
    .unwrap();
    let bodies = got.lock().unwrap().clone();
    assert!(
        !bodies[0].contains("начало нового") && bodies[0].contains("конец нового"),
        "the last minute"
    );
    assert!(
        bodies[1].contains("начало нового") && bodies[1].contains("конец нового"),
        "all of the session"
    );
    assert!(
        !bodies.iter().any(|b| b.contains("прошлый созвон")),
        "nothing from before the session"
    );
    assert!(!cut.load(Ordering::Relaxed));
    let small = crate::config::LlmConfig { max_transcript_chars: 1000, ..Default::default() };
    {
        let mut tr = transcript.lock().unwrap();
        for i in 0..60u64 {
            tr.confirm(
                10 + i,
                Duration::from_secs(200 + i),
                Some(Speaker::Them),
                Some(&"слово ".repeat(5)),
            );
        }
    }
    let job = AskJob { llm: &small, ..ask(true, cut.clone()) };
    answer(job, &hub, &router, &transcript, &left, async { Vec::new() }, &|| true).await.unwrap();
    assert!(cut.load(Ordering::Relaxed), "a meeting too long for the budget is marked cut");
}

#[test]
fn a_local_prompt_gives_the_transcript_what_the_rest_leaves() {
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
            typed: None,
            from: Duration::ZERO,
            whole: false,
            cut: Arc::default(),
        };
        answer(job, &hub, &router, &transcript, &left, async { Vec::new() }, &|| true)
            .await
            .unwrap();
        let body: serde_json::Value = serde_json::from_str(&got.lock().unwrap()[0]).unwrap();
        let text = |i: usize| body["messages"][i]["content"].as_str().unwrap().to_owned();
        let (system, user) = (text(0), text(1));
        let all = system.chars().count() + user.chars().count();
        assert!(system.contains("Иван, Go 6 лет") && system.contains("Клиент: банк"));
        assert!(user.trim_end().ends_with("Reply in Russian."), "anchor is last: {user}");
        let (before, _) = user.rsplit_once("Reply in Russian.").unwrap();
        assert!(
            before.trim_end().ends_with("Сколько лет вы пишете на Go?"),
            "the question is the last content before the anchor: {user}"
        );
        if budget == local {
            assert!(all <= local.total.unwrap(), "{all} characters for a local model");
            assert!(user.contains("earlier part of the meeting omitted"));
            assert!(user.chars().count() > local.floor);
        } else {
            assert!(all > 40_000, "a cloud model gets it all: {all}");
        }
    }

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
        typed: None,
        from: Duration::ZERO,
        whole: false,
        cut: Arc::default(),
    };
    let (prompt, _) = job.prompt(&transcript, None, &[], Vec::new());
    let size = |p: &Prompt| p.system.chars().count() + p.text.chars().count();
    let small = prompt.local.as_deref().expect("a local variant");
    assert!(size(&prompt) > 40_000 && size(small) <= 7_884, "{} {}", size(&prompt), size(small));
    assert!(small.text.trim_end().ends_with("Reply in Russian."));
    let (before, _) = small.text.rsplit_once("Reply in Russian.").unwrap();
    assert!(before.trim_end().ends_with("Сколько лет вы пишете на Go?"));
    assert!(small.local.is_none());
}

#[test]
fn a_huge_about_is_trimmed_so_a_local_model_still_fits() {
    let transcript = Arc::new(Mutex::new(Transcript::default()));
    transcript.lock().unwrap().confirm(
        0,
        Duration::from_secs(0),
        Some(Speaker::Them),
        Some("Сколько лет вы пишете на Go?"),
    );
    let llm =
        crate::config::LlmConfig { about: "о себе ".repeat(10_000), ..Default::default() };
    let local = Budget::local(4096);
    let job = AskJob {
        kind: AskKind::Hint,
        find_question: false,
        llm: &llm,
        started: Instant::now(),
        upto: 0,
        began: Instant::now(),
        budget: local,
        fallback: None,
        image: false,
        typed: None,
        from: Duration::ZERO,
        whole: false,
        cut: Arc::default(),
    };
    let (prompt, _) = job.prompt(&transcript, None, &[], Vec::new());
    assert!(
        prompt.system.chars().count() < llm.about.chars().count(),
        "a huge about is trimmed, not sent whole: {} chars",
        prompt.system.chars().count()
    );
    let size = prompt.system.chars().count() + prompt.text.chars().count();
    assert!(size <= 7_884, "the prompt still fits a local model: {size} characters");
    assert!(
        prompt.text.contains("Сколько лет вы пишете на Go?"),
        "the question survives: {}",
        prompt.text
    );
}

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

        #[serde(default)]
        preset: Option<String>,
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
    let system = llm.system_with(budget.docs, None);
    for model in models.split(',') {
        let mut provider: crate::llm::ProviderConfig = toml::from_str(&format!(
            "name = \"ollama\"\nkind = \"openai\"\nmodel = \"{model}\"\nbase_url = \"http://127.0.0.1:11434/v1\"\n"
        ))
        .unwrap();
        provider.images = false;
        let router = Router::new(vec![provider], Timeouts::default()).unwrap();
        let warm = Prompt {
            system: system.clone(),
            text: "hi".into(),
            images: Vec::new(),
            max_tokens: None,
            local: None,
            solve: false,
        };
        let (tx, mut rx) = mpsc::channel(64);
        let drain = async { while rx.recv().await.is_some() {} };
        let (r, ()) = tokio::join!(router.ask(&warm, false, tx), drain);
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
            let mut case_llm = llm.clone();
            case_llm.preset = case.preset.clone().unwrap_or_else(|| crate::presets::DEFAULT.into());
            let only = std::env::var("LMA_HINT_PRESETS").ok();
            if only.is_some_and(|o| !o.split(',').any(|p| p == case_llm.preset)) {
                continue;
            }
            let task = pointed(case_llm.hint_task(), tr.last_question(3), true, &recent, true);
            let used = system.chars().count() + task.chars().count();
            let text =
                tr.render_since(budget.transcript(used, llm.max_transcript_chars), Duration::ZERO);
            let prompt = build_prompt(&system, &task, &text, "", Vec::new(), None, "");
            let (tx, mut rx) = mpsc::channel(64);
            let t = Instant::now();
            let ask = router.ask(&prompt, false, tx);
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
        temperature: None,
        seed: None,
        fallbacks: true,
        enabled: true,
        extra_body: None,
        think_on_solve: false,
    };
    (Router::new(vec![provider], Timeouts::default()).unwrap(), got)
}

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
        typed: None,
        from: Duration::ZERO,
        whole: false,
        cut: Arc::default(),
    };
    let result =
        answer(job, &hub, &router, &transcript, &left, async { Vec::new() }, &|| true).await;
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
        journal: Arc::default(),
    };
    tokio::spawn(take_heard(heard_rx, feed.listener()));
    Core {
        router: Arc::new(
            Router::new(cfg.ordered_providers().unwrap(), Timeouts::default()).unwrap(),
        ),
        base: cfg.clone(),
        cfg,
        keys_tx: None,
        keys_wish: None,
        config_path: "/nonexistent/config.toml".into(),
        hub,
        shell: None,
        transcript: feed.transcript.clone(),
        portal: None,
        page: watch::channel(Page::Off).1,
        web_wish: None,
        asking: None,
        ask_gen: Arc::default(),
        shots: Arc::default(),
        probing: Arc::default(),
        rag: Arc::default(),
        session_from: Duration::ZERO,
        audio: None,
        feed,
        stt_threads,
        warming: None,
        warmed: None,
        windows: Arc::default(),
        ollama: crate::local::Server::start(),
        paused: false,
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn suppress_input_toggles_the_pause_flag() {
    let mut cfg = Config::default();
    cfg.stt.engine = "placeholder".into();
    let mut c = core(cfg);
    assert!(!c.paused, "not paused by default");
    assert_eq!(c.handle(Command::SuppressInput(true)), "ok");
    assert!(c.paused);
    c.handle(Command::SuppressInput(false));
    assert!(!c.paused);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_typed_hint_question_respects_the_screenshot_setting() {
    let mut cfg = Config::default();
    cfg.stt.engine = "placeholder".into();
    cfg.llm.screenshot = true;
    cfg.llm.screenshot_on_hint = false;
    cfg.llm.providers = vec![crate::llm::ProviderConfig {
        name: "mock".into(),
        kind: crate::llm::Kind::Openai,
        model: "m".into(),
        base_url: Some("http://127.0.0.1:1/x".into()),
        api_key_env: None,
        images: true,
        max_tokens: None,
        effort: None,
        temperature: None,
        seed: None,
        fallbacks: true,
        enabled: true,
        extra_body: None,
        think_on_solve: false,
    }];
    let mut c = core(cfg);
    assert!(c.router.wants_image(), "precondition: an image-capable provider is configured");

    let (_state, mut rx) = c.hub.subscribe();
    c.handle(Command::Question("ping".into()));

    let mut began = false;
    let mut read_screen = false;
    while let Ok(Ok(u)) = tokio::time::timeout(Duration::from_secs(3), rx.recv()).await {
        match u {
            crate::hub::Update::Reading { on: true } => read_screen = true,
            crate::hub::Update::Snapshot { .. } => began = true,
            crate::hub::Update::AnswerEnd | crate::hub::Update::Error { .. } => break,
            _ => {}
        }
    }
    assert!(began, "the typed question should have started an ask");
    assert!(!read_screen, "a typed hint with screenshot_on_hint off must not read the screen");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn warm_keeps_the_model_for_a_bounded_time_not_forever() {
    use axum::routing::post;
    let seen = Arc::new(Mutex::new(serde_json::Value::Null));
    let cap = seen.clone();
    let app = axum::Router::new().route(
        "/api/generate",
        post(move |body: String| {
            let cap = cap.clone();
            async move {
                *cap.lock().unwrap() = serde_json::from_str(&body).unwrap();
                "{}"
            }
        }),
    );
    let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = l.local_addr().unwrap().port();
    tokio::spawn(async move { axum::serve(l, app).await.unwrap() });
    crate::local::warm(&format!("http://127.0.0.1:{port}"), "gemma3:4b").await.unwrap();
    let ka = seen.lock().unwrap()["keep_alive"].clone();
    assert_ne!(
        ka,
        serde_json::json!(-1),
        "warm must not pin the model forever: a forced kill must let ollama drop it"
    );
    assert_eq!(
        ka,
        serde_json::json!(crate::local::WARM_KEEP_ALIVE),
        "warm uses the bounded keep-alive"
    );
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
                    seen.lock().unwrap().push(format!("{what} {}", v["model"].as_str().unwrap()));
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
    ollama.enabled = true;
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

#[tokio::test]
async fn turning_screenshots_off_drops_the_ones_already_staged() {
    let mut base = Config::default();
    base.stt.engine = "placeholder".into();
    base.llm.screenshot = true;
    let mut core = core(base);
    core.shots.lock().unwrap().push(vec![1], 3);
    core.hub.staged(1);
    core.apply_settings(&Settings { remember: Some(false), ..Settings::default() });
    assert_eq!(core.shots.lock().unwrap().len(), 1, "another setting leaves them alone");
    core.apply_settings(&Settings { screenshot: Some(false), ..Settings::default() });
    assert_eq!(core.shots.lock().unwrap().len(), 0);
    assert_eq!(core.hub.snapshot().staged, 0);
}

#[tokio::test]
async fn documents_are_embedded_by_the_first_ollama_in_the_users_order() {
    let ollama = |name: &str, host: &str| -> crate::llm::ProviderConfig {
        serde_json::from_value(serde_json::json!({
            "name": name, "kind": "openai", "model": "m", "enabled": true,
            "base_url": format!("http://{host}:11434/v1"),
        }))
        .unwrap()
    };
    let mut base = Config::default();
    base.stt.engine = "placeholder".into();
    base.llm.providers = vec![ollama("far", "10.0.0.9"), ollama("near", "127.0.0.1")];
    base.llm.order = vec!["near".into(), "far".into()];
    let mut core = core(base);
    assert_eq!(core.embed_at().as_deref(), Some("http://127.0.0.1:11434"));
    core.cfg.llm.order = vec!["far".into()];
    assert_eq!(core.embed_at().as_deref(), Some("http://10.0.0.9:11434"));
}

#[tokio::test]
async fn the_phone_page_switch_works_even_when_other_settings_are_invalid() {
    let mut base = Config::default();
    base.stt.engine = "placeholder".into();
    let mut core = core(base);
    let (wish, wishes) = watch::channel(core.cfg.web.clone());
    core.web_wish = Some(wish);
    let bad =
        |on| Settings { speech_language: Some("de".into()), phone_page: on, ..Settings::default() };
    core.apply_settings(&bad(Some(true)));
    assert!(wishes.borrow().for_phone());
    core.apply_settings(&bad(None));
    assert!(!wishes.borrow().enabled);
    core.apply_settings(&Settings { phone_page: Some(true), ..Settings::default() });
    assert!(wishes.borrow().for_phone());
}

fn prints() -> Arc<Mutex<crate::voices::Prints>> {
    Arc::new(Mutex::new(crate::voices::Prints::new(crate::voices::THRESHOLD)))
}

fn loud() -> (Cutter, Cutter) {
    (Cutter::new(-45.0, None), Cutter::new(-45.0, None))
}

fn silero_model() -> Option<std::path::PathBuf> {
    let p = crate::config::Config::data_dir().join("models/silero_vad.onnx");
    p.exists().then_some(p)
}

fn interview_ru() -> Option<Vec<f32>> {
    let home = std::env::var_os("HOME")?;
    let wav = std::path::Path::new(&home).join("lma-bench/interview_ru.wav");
    crate::bench::read_wav(&std::fs::read(wav).ok()?).ok()
}

#[tokio::test]
async fn live_text_shows_a_draft_while_speaking_then_the_final_replaces_it() {
    let (Some(sv), Some(audio)) = (silero_model(), interview_ru()) else {
        return eprintln!("no silero model or recording, skipped");
    };
    let r = rig(fake("x", 0), None);
    let hub = r.hub.clone();
    let (lanes, heard_rx, _t) =
        start_lanes(fake("ФИНАЛ", 0), Some(fake("черновик", 0)), None, &hub, Vec::new(), true)
            .unwrap();
    let feed = Feed { lanes, ..r.feed.clone() };
    tokio::spawn(take_heard(heard_rx, feed.listener()));
    let left = feed.lanes.left.clone();
    let last_id = feed.last_id.clone();
    let mic = Cutter::new(-45.0, Some(&sv));
    let system = Cutter::new(-45.0, Some(&sv));
    let (tx, rx) = mpsc::channel::<Block>(64);
    let (flush, flush_rx) = mpsc::channel(1);
    tokio::spawn(pipeline(rx, flush_rx, true, (mic, system), feed));

    let rate = SAMPLE_RATE as usize;
    for chunk in audio[rate * 4..rate * 9].chunks(1600) {
        tx.send((Channel::System, chunk.to_vec())).await.unwrap();
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    r.until("a live draft appears while speaking", |r| {
        r.lines().iter().any(|(_, t, draft)| *draft && t == "черновик")
    })
    .await;
    let draft_id = r.lines().iter().find(|(_, t, d)| *d && t == "черновик").unwrap().0;

    let (ack, done) = oneshot::channel();
    flush.send(ack).await.unwrap();
    done.await.unwrap();
    let upto = last_id.load(Ordering::SeqCst);
    settle(&left, upto, WaitFor::Final, Instant::now() + Duration::from_secs(2)).await;
    r.until("the final replaces the draft on the same id", |r| {
        r.lines().iter().any(|(id, t, d)| *id == draft_id && !*d && t == "ФИНАЛ")
    })
    .await;
    let n = r.lines().iter().filter(|(id, _, _)| *id == draft_id).count();
    assert_eq!(n, 1, "the draft became the final, not a second line: {:?}", r.lines());
}

#[tokio::test]
async fn stopping_capture_mid_draft_finalises_the_grey_draft() {
    let (Some(sv), Some(audio)) = (silero_model(), interview_ru()) else {
        return eprintln!("no silero model or recording, skipped");
    };
    let r = rig(fake("x", 0), None);
    let hub = r.hub.clone();
    let (lanes, heard_rx, _t) =
        start_lanes(fake("ФИНАЛ", 0), Some(fake("черновик", 0)), None, &hub, Vec::new(), true)
            .unwrap();
    let feed = Feed { lanes, ..r.feed.clone() };
    tokio::spawn(take_heard(heard_rx, feed.listener()));
    let left = feed.lanes.left.clone();
    let last_id = feed.last_id.clone();
    let mic = Cutter::new(-45.0, Some(&sv));
    let system = Cutter::new(-45.0, Some(&sv));
    let (tx, rx) = mpsc::channel::<Block>(64);
    let (_flush, flush_rx) = mpsc::channel(1);
    tokio::spawn(pipeline(rx, flush_rx, true, (mic, system), feed));

    let rate = SAMPLE_RATE as usize;
    for chunk in audio[rate * 4..rate * 9].chunks(1600) {
        tx.send((Channel::System, chunk.to_vec())).await.unwrap();
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    r.until("a live draft appears while speaking", |r| {
        r.lines().iter().any(|(_, t, draft)| *draft && t == "черновик")
    })
    .await;
    let draft_id = r.lines().iter().find(|(_, t, d)| *d && t == "черновик").unwrap().0;

    drop(tx);
    let upto = last_id.load(Ordering::SeqCst);
    settle(&left, upto, WaitFor::Final, Instant::now() + Duration::from_secs(2)).await;
    r.until("the stopped draft is finalised, not left grey", |r| {
        r.lines().iter().any(|(id, t, d)| *id == draft_id && !*d && t == "ФИНАЛ")
    })
    .await;
    assert!(
        !r.lines().iter().any(|(_, _, d)| *d),
        "no grey draft is left hanging after capture stops: {:?}",
        r.lines()
    );
}

#[tokio::test]
async fn a_live_partial_that_looks_like_an_echo_does_not_drop_the_real_final() {
    let hub = Hub::new(8);
    let transcript = Arc::new(Mutex::new(Transcript::default()));
    let (commands, _asks) = mpsc::channel(4);
    let left = Left {
        finals: Arc::default(),
        drafts: Arc::default(),
        draft_up: Arc::new(AtomicBool::new(true)),
        loaded: Arc::new(AtomicBool::new(true)),
    };
    let listener = Listener {
        hub: hub.clone(),
        transcript: transcript.clone(),
        commands,
        auto: Arc::new(AtomicBool::new(false)),
        show_drafts: Arc::new(AtomicBool::new(true)),
        left,
        journal: Arc::default(),
        live: false,
    };
    let (tx, rx) = mpsc::channel::<Msg>(16);
    tokio::spawn(take_heard(rx, listener));

    let heard = |pass, id, who, at: u64, end: u64, text: &str| {
        Msg::Heard(Heard {
            pass,
            id,
            who,
            at: Duration::from_millis(at),
            end: Duration::from_millis(end),
            text: Some(text.into()),
            words: Vec::new(),
            promote: false,
        })
    };
    let them = Some(Speaker::Them);
    let me = Some(Speaker::Me);
    tx.send(heard(Pass::Final, 64, them, 10_000, 13_000, "расскажите о своём опыте работы"))
        .await
        .unwrap();
    tx.send(heard(Pass::Draft, 128, me, 11_000, 12_500, "расскажите о своём опыте")).await.unwrap();
    let answer = "мой стаж это бэкенд на расте три года";
    tx.send(heard(Pass::Final, 128, me, 11_000, 13_000, answer)).await.unwrap();

    for _ in 0..300 {
        if transcript.lock().unwrap().text_of(128) == Some(answer) {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    let tr = transcript.lock().unwrap();
    assert_eq!(
        tr.text_of(128),
        Some(answer),
        "an early echo-looking partial must not suppress the real answer: {:?}",
        tr.render(10_000)
    );
}

#[test]
fn live_text_grows_only_on_agreement_and_never_shrinks() {
    let mut st = (Vec::new(), Vec::new());
    assert_eq!(stabilise(&mut st, "я"), "", "one decode is not yet trusted");
    assert_eq!(stabilise(&mut st, "я не"), "я", "'я' agreed across two decodes");
    assert_eq!(stabilise(&mut st, "я не знаю"), "я не");
    assert_eq!(stabilise(&mut st, "я не знал"), "я не");
    assert_eq!(stabilise(&mut st, "я не знал об"), "я не знал");
}

#[test]
fn live_text_never_flips_an_already_shown_word() {
    let mut st = (Vec::new(), Vec::new());
    assert_eq!(stabilise(&mut st, "один два"), "");
    assert_eq!(stabilise(&mut st, "один два"), "один два", "committed after two agreeing decodes");
    assert_eq!(stabilise(&mut st, "один три четыре"), "один два", "a revision is not shown");
    assert_eq!(
        stabilise(&mut st, "один три четыре"),
        "один два",
        "a shown word is frozen, never flipped to the revision"
    );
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
        start_lanes(fake("a", 0), Some(fake("b", 0)), None, &hub, Vec::new(), false).unwrap();
    let (commands, _) = mpsc::channel(1);
    let listener = Listener {
        hub,
        transcript: Arc::new(Mutex::new(Transcript::default())),
        commands,
        auto: Arc::new(AtomicBool::new(false)),
        show_drafts: Arc::new(AtomicBool::new(true)),
        left: lanes.left.clone(),
        journal: Arc::default(),
        live: false,
    };
    let listening = tokio::spawn(take_heard(heard_rx, listener));
    drop(lanes);
    tokio::time::timeout(Duration::from_secs(2), listening)
        .await
        .expect("the listener ends once its recognisers have nothing to take")
        .unwrap();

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

#[tokio::test]
async fn the_meeting_is_written_to_the_session_as_it_is_said() {
    let root = std::env::temp_dir().join(format!("lma-journal-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    let journal = crate::session::Journal::start(&root, true, Duration::ZERO).unwrap();
    let dir = journal.dir().to_path_buf();
    let r = rig(fake("x", 0), None);
    let (lanes, heard_rx, _t) =
        start_recognisers(&placeholder(), &r.hub, &prints(), Vec::new()).unwrap();
    let feed = Feed { lanes, journal: Arc::new(Mutex::new(Some(journal))), ..r.feed.clone() };
    tokio::spawn(take_heard(heard_rx, feed.listener()));
    let (tx, rx) = mpsc::channel::<Block>(64);
    let (_flush, flush_rx) = mpsc::channel(1);
    tokio::spawn(pipeline(rx, flush_rx, true, loud(), feed.clone()));
    let speech: Vec<f32> = (0..16_000).map(|i| 0.1 * (i as f32 * 0.07).sin()).collect();
    for block in [speech.clone(), vec![0.0; 16_000]] {
        tx.send((Channel::System, block)).await.unwrap();
    }
    let mut text = String::new();
    for _ in 0..200 {
        text = std::fs::read_to_string(dir.join("transcript.md")).unwrap_or_default();
        if !text.is_empty() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert!(text.starts_with("[00:00:0") && text.contains("**Them:** [speech 1."), "{text}");
    assert_eq!(text.matches("**Them:**").count(), 1, "one line for one utterance: {text}");
    feed.journal.lock().unwrap().take().unwrap().finish();
    let sound = std::fs::read(dir.join("system.wav")).unwrap();
    assert_eq!(sound.len(), 44 + 32_000 * 2, "both blocks of the call's sound");
    let _ = std::fs::remove_dir_all(&root);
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
fn gnome_gets_every_action_even_unbound_ones() {
    let h = crate::config::HotkeyConfig::default();
    let all = all_shortcuts(&h);
    let wider = all.iter().find(|s| s.id == "wider").expect("an unbound action is still listed");
    assert_eq!((wider.trigger.as_str(), wider.command.clone()), ("", Command::Wider));
    let bound = shortcuts(&h);
    assert!(bound.iter().all(|s| !s.trigger.is_empty()), "the bound list keeps only set keys");
    assert_eq!(all.iter().filter(|s| !s.trigger.is_empty()).count(), bound.len());
    let mut ids: Vec<_> = all.iter().map(|s| s.id).collect();
    let listed = ids.len();
    ids.sort();
    ids.dedup();
    assert_eq!(ids.len(), listed, "ids are unique");
}

#[test]
fn no_default_hotkey_takes_a_key_from_call_apps_or_gnome() {
    let taken = [
        ("Google Meet", ["c", "h"].as_slice()),
        (
            "Microsoft Teams",
            ["a", "b", "c", "e", "f", "k", "l", "m", "p", "r", "t", "u", "x", "z", "Return"]
                .as_slice(),
        ),
        ("Slack", ["q", "r", "t"].as_slice()),
        (
            "GNOME",
            ["Left", "Right", "Up", "Down", "Tab", "Escape", "Delete", "BackSpace"].as_slice(),
        ),
    ];
    let h = crate::config::HotkeyConfig::default();
    let bound = shortcuts(&h);
    assert!(bound.len() >= 12, "every default action keeps a key");
    for s in &bound {
        let key = s
            .trigger
            .strip_prefix("<Control><Alt>")
            .unwrap_or_else(|| panic!("{} is not Ctrl+Alt", s.id));
        for (app, keys) in taken {
            assert!(!keys.contains(&key), "{} uses Ctrl+Alt+{key}, which {app} already uses", s.id);
        }
    }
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
        ("question", Command::OpenQuestion, "<Control><Alt>i"),
        ("read_mode", Command::ReadMode, "<Control><Alt>j"),
    ] {
        let s = list.iter().find(|s| s.id == id).unwrap_or_else(|| panic!("{id} missing"));
        assert_eq!((s.command.clone(), s.trigger.as_str()), (cmd, trigger));
    }
    let mut unique = ids.clone();
    unique.sort_unstable();
    unique.dedup();
    assert_eq!(unique.len(), ids.len());
}

#[test]
fn unbound_actions_are_left_out_and_binding_one_adds_it() {
    let def = shortcuts(&crate::config::HotkeyConfig::default());
    for id in
        ["move_left", "move_right", "move_up", "move_down", "wider", "narrower", "monitor_next"]
    {
        assert!(def.iter().all(|s| s.id != id), "{id} should be unbound by default");
    }
    let cleared = crate::config::HotkeyConfig { focus: String::new(), ..Default::default() };
    assert!(shortcuts(&cleared).iter().all(|s| s.id != "focus"));
    let bound = crate::config::HotkeyConfig {
        move_left: "<Control><Alt><Shift>Left".into(),
        ..Default::default()
    };
    let s = shortcuts(&bound).into_iter().find(|s| s.id == "move_left").expect("move_left bound");
    assert_eq!((s.command, s.trigger.as_str()), (Command::MoveLeft, "<Control><Alt><Shift>Left"));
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
    let p = prompt_of("sys", "task", "[00:00:01] hi", &history, Vec::new());
    let at = |s: &str| p.text.find(s).unwrap_or_else(|| panic!("{s} missing in {}", p.text));
    assert!(at("what is a thread?") < at("a light process"));
    assert!(at("a light process") < at("two pointers"));
    assert!(at("two pointers") < at("[00:00:01] hi"));
    let none = prompt_of("sys", "task", "[00:00:01] hi", &[], Vec::new());
    assert!(!none.text.contains("Earlier"), "{}", none.text);
}

#[test]
fn prompt_history_keeps_every_question_and_trims_the_old_answer() {
    let old = "o".repeat(HISTORY_CHARS);
    let history =
        [turn(AskKind::Hint, Some("old q"), &old), turn(AskKind::Hint, Some("new q"), "new a")];
    let p = prompt_of("sys", "task", "t", &history, Vec::new());
    assert!(p.text.contains("new a"), "the newest answer is kept in full");
    assert!(p.text.contains("old q"), "the old question stays in the thread");
    assert!(!p.text.contains(&old), "the old answer that does not fit is trimmed, not kept whole");
    let failed = Turn { error: Some("boom".into()), ..turn(AskKind::Hint, Some("q"), "") };
    let p = prompt_of("sys", "task", "t", &[failed], Vec::new());
    assert!(!p.text.contains("Earlier"), "a turn with no answer adds nothing");
}

#[test]
fn a_long_newest_answer_is_shortened_not_dropped() {
    let long = format!("step one {}", "x".repeat(HISTORY_CHARS));
    let history = [turn(AskKind::Hint, Some("older"), "short"), turn(AskKind::Solve, None, &long)];
    let p = prompt_of("sys", "task", "t", &history, Vec::new());
    assert!(p.text.contains("step one"), "the answer a follow-up is about must be there");
    assert!(p.text.chars().count() < HISTORY_CHARS + 400, "{}", p.text.chars().count());
}

#[test]
fn a_turn_too_long_to_fit_is_trimmed_but_its_question_still_comes() {
    let huge = "h".repeat(HISTORY_CHARS);
    let history = [
        turn(AskKind::Hint, Some("oldest"), "kept"),
        turn(AskKind::Hint, Some("middle"), &huge),
        turn(AskKind::Hint, Some("newest"), "also kept"),
    ];
    let p = prompt_of("sys", "task", "t", &history, Vec::new());
    assert!(
        p.text.contains("\"newest\"")
            && p.text.contains("\"oldest\"")
            && p.text.contains("\"middle\""),
        "every question stays in the thread: {}",
        p.text
    );
    assert!(!p.text.contains(&huge), "the oversized answer is trimmed to a stub");
    assert!(p.text.contains("also kept"), "the recent answers are kept in full");
}

#[test]
fn a_cut_answer_says_so() {
    let cut = Turn { cut: true, ..turn(AskKind::Hint, Some("q"), "half an ans") };
    let p = prompt_of("sys", "task", "t", &[cut], Vec::new());
    assert!(p.text.contains("half an ans") && p.text.contains("cut off"), "{}", p.text);
    let whole = prompt_of("sys", "task", "t", &[turn(AskKind::Hint, None, "a")], Vec::new());
    assert!(!whole.text.contains("cut off"));
}

#[test]
fn prompt_marks_empty_transcript_and_image() {
    let p = prompt_of("sys", "task", "  ", &[], vec![vec![1]]);
    assert!(p.text.contains("(nothing transcribed yet)"));
    assert!(p.text.contains("screenshot"));
    let q = prompt_of("sys", "task", "[00:00:01] hi", &[], Vec::new());
    assert!(q.text.contains("[00:00:01] hi"));
    assert!(!q.text.contains("screenshot"));
    assert_eq!(q.system, "sys");
}

#[test]
fn only_a_solve_prompt_is_marked_as_a_solve() {
    let transcript = Arc::new(Mutex::new(Transcript::default()));
    let llm = crate::config::LlmConfig::default();
    let local = Budget::local(crate::local::DEFAULT_WINDOW);
    for (kind, want) in [(AskKind::Hint, false), (AskKind::Solve, true)] {
        let job = AskJob {
            kind,
            find_question: false,
            llm: &llm,
            started: Instant::now(),
            upto: 1,
            began: Instant::now(),
            budget: Budget::CLOUD,
            fallback: Some(local),
            image: false,
            typed: None,
            from: Duration::ZERO,
            whole: false,
            cut: Arc::default(),
        };
        let (prompt, _) = job.prompt(&transcript, None, &[], Vec::new());
        assert_eq!(prompt.solve, want, "{kind:?}");
        assert_eq!(prompt.local.expect("fallback prompt").solve, want, "{kind:?} fallback");
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_fallback_ollama_is_kept_serving_without_loading_its_model() {
    use axum::routing::{get, post};
    let calls = Arc::new(Mutex::new(Vec::<String>::new()));
    let (asked, warmed) = (calls.clone(), calls.clone());
    let app = axum::Router::new()
        .route(
            "/api/version",
            get(move || async move {
                asked.lock().unwrap().push("version".into());
                "{}"
            }),
        )
        .route(
            "/api/generate",
            post(move || async move {
                warmed.lock().unwrap().push("generate".into());
                "{}"
            }),
        );
    let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = l.local_addr().unwrap().port();
    tokio::spawn(async move { axum::serve(l, app).await.unwrap() });
    let mut base = Config::load(std::path::Path::new("/nonexistent/lma/config.toml")).unwrap();
    base.stt.engine = "placeholder".into();
    base.llm.order = vec!["openai".into(), "ollama".into()];
    for p in base.llm.providers.iter_mut() {
        p.enabled = p.name == "openai" || p.name == "ollama";
        if p.name == "openai" {
            p.api_key_env = None;
        }
        if p.name == "ollama" {
            p.base_url = Some(format!("http://127.0.0.1:{port}/v1"));
        }
    }
    let mut app = core(base);
    assert_eq!(local_model(&app.cfg), None, "the cloud provider answers first");
    app.warm_local();
    for _ in 0..300 {
        if !calls.lock().unwrap().is_empty() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert_eq!(*calls.lock().unwrap(), ["version"], "served, but the model stays off the GPU");
    app.apply_settings(&Settings {
        order: Some(vec!["ollama".into(), "openai".into()]),
        ..Settings::default()
    });
    for _ in 0..300 {
        if calls.lock().unwrap().iter().any(|c| c == "generate") {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert!(
        calls.lock().unwrap().iter().any(|c| c == "generate"),
        "moved to the top, the model is loaded"
    );

    let mut none = app.cfg.clone();
    for p in none.llm.providers.iter_mut() {
        p.enabled = p.name == "openai";
    }
    calls.lock().unwrap().clear();
    let mut bare = core(none);
    bare.warm_local();
    tokio::time::sleep(Duration::from_millis(400)).await;
    assert!(calls.lock().unwrap().is_empty(), "no local provider, no server");
}

#[test]
fn a_disabled_ollama_at_the_top_is_neither_warmed_nor_budgeted_for() {
    let mut cfg = Config::load(std::path::Path::new("/nonexistent/lma/config.toml")).unwrap();
    assert!(cfg.llm.providers.iter().any(|p| p.name == "ollama"));
    cfg.llm.order = vec!["ollama".into(), "openai".into()];
    for p in cfg.llm.providers.iter_mut() {
        p.enabled = p.name == "openai";
        if p.name == "openai" {
            p.api_key_env = None;
        }
    }
    let windows = std::collections::HashMap::new();
    assert_eq!(local_model(&cfg), None, "the router never asks a disabled Ollama");
    assert_eq!(budgets(&cfg, &windows), (Budget::CLOUD, None));
    for p in cfg.llm.providers.iter_mut() {
        p.enabled = p.name == "ollama" || p.name == "openai";
    }
    assert_eq!(local_model(&cfg).map(|(_, m)| m), Some("gemma3:4b".to_owned()));
    let (first, after) = budgets(&cfg, &windows);
    assert_eq!(first, Budget::local(crate::local::DEFAULT_WINDOW));
    assert_eq!(after, None);
}

#[cfg(unix)]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn turning_ollama_off_stops_the_server_the_app_started() {
    let dir = std::env::temp_dir().join(format!("lma-off-{}", std::process::id()));
    let Some((exe, root)) = crate::local::tests::fake_serve(&dir) else { return };
    let mut base = Config::load(std::path::Path::new("/nonexistent/lma/config.toml")).unwrap();
    base.stt.engine = "placeholder".into();
    base.llm.order = vec!["openai".into(), "ollama".into()];
    for p in base.llm.providers.iter_mut() {
        p.enabled = p.name == "openai" || p.name == "ollama";
        if p.name == "openai" {
            p.api_key_env = None;
        }
        if p.name == "ollama" {
            p.base_url = Some(format!("{root}/v1"));
        }
    }
    let mut app = core(base);
    app.ollama = crate::local::Server::start_with(Some(exe));
    app.warm_local();
    let pid_file = dir.join("pid");
    let mut pid = None;
    for _ in 0..500 {
        pid = std::fs::read_to_string(&pid_file).ok().and_then(|s| s.trim().parse::<i32>().ok());
        if pid.is_some() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    let pid = pid.expect("the fallback server was started");
    assert!(crate::local::tests::lives(pid));

    let began = std::time::Instant::now();
    app.apply_settings(&Settings {
        enabled: [("ollama".to_owned(), false)].into(),
        ..Settings::default()
    });
    assert!(began.elapsed() < Duration::from_secs(1), "settings do not wait for the server");
    let mut gone = false;
    for _ in 0..400 {
        if !crate::local::tests::lives(pid) {
            gone = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    let _ = std::fs::remove_dir_all(&dir);
    assert!(gone, "no Ollama left in the settings, so the app's own server is stopped");
}

#[cfg(unix)]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_start_asked_for_before_a_release_starts_nothing() {
    let dir = std::env::temp_dir().join(format!("lma-lease-{}", std::process::id()));
    let Some((exe, root)) = crate::local::tests::fake_serve(&dir) else { return };
    let server = crate::local::Server::start_with(Some(exe));
    let stale = server.lease();
    server.release();
    assert!(server.ensure_leased(stale, &root).await.is_err(), "a start from before is refused");
    assert!(!dir.join("pid").exists(), "and no server was spawned");
    assert!(server.ensure_leased(server.lease(), &root).await.unwrap(), "a fresh one still starts");
    let s = server.clone();
    tokio::task::spawn_blocking(move || s.stop()).await.unwrap();
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn quit_lets_the_core_close_the_session_before_the_shell_exits() {
    let mut cfg = Config::default();
    cfg.stt.engine = "placeholder".into();
    let mut c = core(cfg);
    let (tx, mut rx) = mpsc::unbounded_channel();
    c.shell = Some(tx);
    let asked = Instant::now();
    assert_eq!(c.handle(Command::Quit), "ok bye");
    assert!(rx.try_recv().is_err(), "the shell must wait for the core to close the session");
    let late = tokio::time::timeout(Duration::from_secs(8), rx.recv()).await;
    assert!(matches!(late, Ok(Some(ShellEvent::Quit))), "a stuck core still lets the app close");
    let waited = asked.elapsed();
    assert!(waited >= Duration::from_secs(4), "a core that shuts down in time decides: {waited:?}");
}

#[test]
fn a_captured_frame_becomes_a_png_with_the_same_pixels() {
    let frame = lma_platform::screen::Frame {
        left: -1920,
        top: 0,
        width: 3,
        height: 2,
        rgba: vec![
            255, 0, 0, 255, 0, 255, 0, 255, 0, 0, 255, 255, //
            1, 2, 3, 255, 250, 251, 252, 255, 0, 0, 0, 255,
        ],
    };
    let png = frame_png(frame).unwrap();
    let img = image::load_from_memory_with_format(&png, image::ImageFormat::Png).unwrap().to_rgb8();
    assert_eq!(img.dimensions(), (3, 2));
    assert_eq!(img.get_pixel(0, 0).0, [255, 0, 0], "the first pixel");
    assert_eq!(img.get_pixel(2, 0).0, [0, 0, 255]);
    assert_eq!(img.get_pixel(0, 1).0, [1, 2, 3]);
    assert_eq!(img.get_pixel(2, 1).0, [0, 0, 0], "the last pixel");
    let short =
        lma_platform::screen::Frame { left: 0, top: 0, width: 3, height: 2, rgba: vec![0; 23] };
    assert!(frame_png(short).is_err(), "a frame shorter than its size is refused");
}

#[tokio::test]
async fn two_shots_at_once_hide_and_show_the_overlay_in_turn() {
    let (ui, mut rx) = mpsc::unbounded_channel::<ShellEvent>();
    let take = || tokio::time::sleep(Duration::from_millis(60));
    tokio::join!(
        ask::covered_while(Some(&ui), ask::Cover::HideOverlay, take()),
        ask::covered_while(Some(&ui), ask::Cover::HideOverlay, take())
    );
    let mut seen = Vec::new();
    while let Ok(e) = rx.try_recv() {
        seen.push(format!("{e:?}"));
    }
    assert_eq!(seen, ["ShotHide", "ShotShow", "ShotHide", "ShotShow"]);
}

#[tokio::test]
async fn a_plain_shot_waits_while_another_one_has_the_overlay_hidden() {
    let (ui, _rx) = mpsc::unbounded_channel::<ShellEvent>();
    let busy = std::sync::atomic::AtomicUsize::new(0);
    let most = std::sync::atomic::AtomicUsize::new(0);
    let take = || async {
        let now = busy.fetch_add(1, Ordering::SeqCst) + 1;
        most.fetch_max(now, Ordering::SeqCst);
        tokio::time::sleep(Duration::from_millis(100)).await;
        busy.fetch_sub(1, Ordering::SeqCst);
    };
    let plain = async {
        tokio::time::sleep(Duration::from_millis(160)).await;
        ask::covered_while(None, ask::Cover::Plain, take()).await
    };
    tokio::join!(ask::covered_while(Some(&ui), ask::Cover::HideOverlay, take()), plain);
    assert_eq!(most.load(Ordering::SeqCst), 1, "the two captures overlapped");
    assert_eq!(busy.load(Ordering::SeqCst), 0);
}

#[tokio::test]
async fn a_stealth_probe_shows_the_overlay_only_in_its_own_turn() {
    let (ui, mut rx) = mpsc::unbounded_channel::<ShellEvent>();
    let probe = async {
        tokio::time::sleep(Duration::from_millis(20)).await;
        ask::covered_while(Some(&ui), ask::Cover::ShowProbe, async {}).await
    };
    tokio::join!(
        ask::covered_while(
            Some(&ui),
            ask::Cover::HideOverlay,
            tokio::time::sleep(Duration::from_millis(80))
        ),
        probe
    );
    let mut seen = Vec::new();
    while let Ok(e) = rx.try_recv() {
        seen.push(format!("{e:?}"));
    }
    assert_eq!(seen, ["ShotHide", "ShotShow", "StealthProbe(true)", "StealthProbe(false)"]);
}

#[tokio::test]
async fn the_probe_captures_only_after_the_overlay_had_time_to_show() {
    let (ui, mut rx) = mpsc::unbounded_channel::<ShellEvent>();
    let watcher = tokio::spawn(async move {
        let mut shown = None;
        while let Some(e) = rx.recv().await {
            if matches!(e, ShellEvent::StealthProbe(true)) {
                shown = Some(std::time::Instant::now());
            }
        }
        shown
    });
    let taken =
        ask::covered_while(Some(&ui), ask::Cover::ShowProbe, async { std::time::Instant::now() })
            .await;
    drop(ui);
    let shown = watcher.await.unwrap().expect("the probe never showed the overlay");
    let waited = taken.saturating_duration_since(shown);
    assert!(waited >= Duration::from_millis(190), "captured {waited:?} after showing");
}

#[tokio::test]
async fn a_probe_cut_short_still_hides_the_overlay_again() {
    let (ui, mut rx) = mpsc::unbounded_channel::<ShellEvent>();
    let probe = tokio::spawn(async move {
        ask::covered_while(
            Some(&ui),
            ask::Cover::ShowProbe,
            tokio::time::sleep(Duration::from_secs(30)),
        )
        .await
    });
    let first = tokio::time::timeout(Duration::from_secs(10), rx.recv()).await.unwrap();
    assert_eq!(format!("{first:?}"), "Some(StealthProbe(true))");
    probe.abort();
    let next = tokio::time::timeout(Duration::from_secs(10), rx.recv()).await.unwrap();
    assert_eq!(format!("{next:?}"), "Some(StealthProbe(false))");
    assert!(tokio::time::timeout(Duration::from_secs(1), rx.recv()).await.unwrap().is_none());
}

#[tokio::test]
async fn a_lone_shot_without_hiding_sends_nothing_to_the_shell() {
    let (ui, mut rx) = mpsc::unbounded_channel::<ShellEvent>();
    assert_eq!(ask::covered_while(None, ask::Cover::HideOverlay, async { 7 }).await, 7);
    drop(ui);
    assert!(rx.recv().await.is_none());
}

#[test]
fn hotkey_notes_send_the_user_to_gnome_only_on_gnome() {
    use crate::desktop::Desktop;
    let (waiting, denied, failed) = hotkey_notes(Desktop::Gnome);
    assert!([waiting, denied, failed].iter().all(|n| n.contains("GNOME")));
    for desktop in [Desktop::Kde, Desktop::Hyprland, Desktop::Other] {
        let (waiting, denied, failed) = hotkey_notes(desktop);
        assert!(
            [waiting, denied, failed]
                .iter()
                .all(|n| !n.contains("GNOME") && n.starts_with("Хоткеи")),
            "{desktop:?}"
        );
    }
}

#[test]
fn a_question_already_hinted_is_dropped_once_they_went_on_and_kept_otherwise() {
    let llm = crate::config::LlmConfig::default();
    let job = |typed: Option<String>| AskJob {
        kind: AskKind::Hint,
        find_question: true,
        llm: &llm,
        started: Instant::now(),
        upto: 3,
        began: Instant::now(),
        budget: Budget::CLOUD,
        fallback: None,
        image: false,
        typed,
        from: Duration::ZERO,
        whole: false,
        cut: Arc::default(),
    };
    let q = "Do you have experience with Kubernetes?";
    let transcript = Mutex::new(Transcript::default());
    transcript.lock().unwrap().confirm(1, Duration::from_secs(1), Some(Speaker::Them), Some(q));
    let hinted = [q.to_owned()];
    let other = ["Why Rust?".to_owned()];
    assert_eq!(job(None).open_question(&transcript, &[]).as_deref(), Some(q));
    assert_eq!(job(None).open_question(&transcript, &hinted).as_deref(), Some(q), "pressed again");
    transcript.lock().unwrap().confirm(
        2,
        Duration::from_secs(9),
        Some(Speaker::Me),
        Some("Some, our services ran on EKS and I scaled the workers by queue length."),
    );
    assert_eq!(job(None).open_question(&transcript, &hinted).as_deref(), Some(q), "only I spoke");
    transcript.lock().unwrap().confirm(
        3,
        Duration::from_secs(20),
        Some(Speaker::Them),
        Some("Okay, great. Sebastian, anything from your side? No? Good."),
    );
    assert_eq!(job(None).open_question(&transcript, &hinted), None, "answered, and they went on");
    assert_eq!(job(None).open_question(&transcript, &other).as_deref(), Some(q), "never hinted");
    let typed = job(Some(q.to_owned())).open_question(&transcript, &hinted);
    assert_eq!(typed.as_deref(), Some(q), "a typed question is the user's own");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_second_hint_sees_the_first_and_does_not_answer_its_question_again() {
    let q = "Do you have experience with Kubernetes?";
    let left = Left {
        finals: Arc::default(),
        drafts: Arc::default(),
        draft_up: Arc::new(AtomicBool::new(false)),
        loaded: Arc::new(AtomicBool::new(true)),
    };
    let llm = crate::config::LlmConfig::default();
    let job = |upto: u64| AskJob {
        kind: AskKind::Hint,
        find_question: true,
        llm: &llm,
        started: Instant::now(),
        upto,
        began: Instant::now(),
        budget: Budget::CLOUD,
        fallback: None,
        image: false,
        typed: None,
        from: Duration::ZERO,
        whole: false,
        cut: Arc::default(),
    };
    let asked = || {
        let tr = Arc::new(Mutex::new(Transcript::default()));
        tr.lock().unwrap().confirm(1, Duration::from_secs(1), Some(Speaker::Them), Some(q));
        tr
    };

    let (router, got) = llm_server(0).await;
    let hub = Hub::new(8);
    let transcript = asked();
    answer(job(1), &hub, &router, &transcript, &left, async { Vec::new() }, &|| true)
        .await
        .unwrap();
    let first = got.lock().unwrap()[0].clone();
    assert!(first.contains("The question to answer now") && first.contains(q), "{first}");
    transcript.lock().unwrap().confirm(
        2,
        Duration::from_secs(20),
        Some(Speaker::Them),
        Some("Okay, great. Sebastian, anything from your side? No? Good."),
    );
    answer(job(2), &hub, &router, &transcript, &left, async { Vec::new() }, &|| true)
        .await
        .unwrap();
    let body = got.lock().unwrap()[1].clone();
    assert!(body.contains("Hello"), "the earlier hint goes along: {body}");
    assert!(!body.contains("The question to answer now"), "answered, and they went on: {body}");
    assert!(body.contains("Me asked for help"), "{body}");
    assert_eq!(hub.snapshot().question, None, "the card does not show the old question");

    let (router, got) = llm_server(0).await;
    let hub = Hub::new(8);
    let transcript = asked();
    answer(job(1), &hub, &router, &transcript, &left, async { Vec::new() }, &|| true)
        .await
        .unwrap();
    answer(job(1), &hub, &router, &transcript, &left, async { Vec::new() }, &|| true)
        .await
        .unwrap();
    let again = got.lock().unwrap()[1].clone();
    assert!(again.contains("The question to answer now"), "pressed again at once: {again}");
    assert!(again.contains("Hello"), "{again}");
}

#[test]
fn the_english_preset_keeps_english_when_nothing_was_asked() {
    let english = crate::presets::get("english").hint;
    let p = pointed(english, None, true, "Me: так, секунду, сейчас скажу", true);
    assert!(p.contains(HELP_TASK), "{p}");
    assert!(!p.contains("Write it in"), "{p}");
    let other = crate::presets::get("interview").hint;
    assert!(pointed(other, None, true, "Me: так, секунду", true).ends_with("Write it in Russian."));
}
