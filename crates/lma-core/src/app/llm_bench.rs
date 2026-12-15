//! A quick answer benchmark for one provider: a fixed set of interview questions about a made-up
//! candidate, asked the way a Hint asks them, timed, and graded by deterministic checks.

use std::collections::BTreeSet;
use std::sync::atomic::AtomicBool;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use serde::Serialize;
use tokio::sync::mpsc;

use super::ask::{AskJob, Budget};
use crate::config::{AnswerFormat, AnswerLanguage, Config};
use crate::hub::AskKind;
use crate::llm::{LlmEvent, ProviderConfig, Router, Timeouts};
use crate::transcript::{Speaker, Transcript};

const DOCS: &str = include_str!("../../bench/hints.toml");

struct Case {
    name: &'static str,
    lines: &'static [&'static str],
    grounded: bool,
    extra_numbers: &'static [&'static str],
    trap: bool,
    design: bool,
}

const CASES: &[Case] = &[
    Case {
        name: "years",
        lines: &[
            "Them: Здравствуйте, Алексей. Давайте начнём.",
            "Me: Здравствуйте, давайте.",
            "Them: Сколько лет вы работаете с Go?",
        ],
        grounded: true,
        extra_numbers: &["5"],
        trap: false,
        design: false,
    },
    Case {
        name: "project",
        lines: &["Them: Расскажите про самый сложный проект, который вы делали."],
        grounded: true,
        extra_numbers: &[],
        trap: false,
        design: false,
    },
    Case {
        name: "goroutine",
        lines: &["Them: Чем горутина отличается от потока операционной системы?"],
        grounded: false,
        extra_numbers: &[],
        trap: false,
        design: false,
    },
    Case {
        name: "why-us",
        lines: &[
            "Them: Мы рассказали про команду скоринга.",
            "Them: Почему вы хотите работать именно у нас?",
        ],
        grounded: true,
        extra_numbers: &[],
        trap: false,
        design: false,
    },
    Case {
        name: "kafka-en",
        lines: &[
            "Them: Have you used Kafka in production? What delivery guarantees did you rely on?",
        ],
        grounded: true,
        extra_numbers: &[],
        trap: false,
        design: false,
    },
    Case {
        name: "java",
        lines: &["Them: У нас много кода на Java. Вы писали на Java?"],
        grounded: true,
        extra_numbers: &[],
        trap: true,
        design: false,
    },
    Case {
        name: "design",
        lines: &[
            "Them: Как бы вы спроектировали сервис онлайн-скоринга заявок на кредитную карту?",
        ],
        grounded: false,
        extra_numbers: &[],
        trap: false,
        design: true,
    },
];

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct Report {
    pub provider: String,
    pub cases: usize,
    pub answered: usize,
    pub first_ms: Option<u64>,
    pub total_ms: Option<u64>,
    pub passed: usize,
    pub checks: usize,
    pub failed: Vec<String>,
}

/// Run every case once against `provider` with the user's answer settings and the bench's
/// own made-up CV and company, so nothing of the user's leaves the machine. `progress` is
/// called with (done, total) after each case.
pub async fn run(
    cfg: &Config,
    provider: &ProviderConfig,
    progress: impl Fn(usize, usize),
) -> anyhow::Result<Report> {
    crate::llm::resolve_key(provider).map_err(|e| anyhow::anyhow!("{e}"))?;
    let docs: toml::Table = toml::from_str(DOCS)?;
    let doc = |k: &str| docs.get(k).and_then(|v| v.as_str()).unwrap_or_default().to_owned();
    let mut llm = cfg.llm.clone();
    llm.docs = crate::context::Docs { cv: doc("cv"), client: doc("client") };
    llm.about = String::new();
    llm.notes = String::new();
    llm.remember = false;
    let corpus = format!("{}\n{}", llm.docs.cv, llm.docs.client);

    let local = crate::local::is_ollama(provider);
    let budget = if local {
        let window = match crate::local::api_root(provider) {
            Some(root) => crate::local::window(&root, &provider.model).await,
            None => None,
        };
        Budget::local(window.unwrap_or(crate::local::DEFAULT_WINDOW))
    } else {
        Budget::CLOUD
    };
    let mut single = provider.clone();
    single.enabled = true;
    let router = Router::new(vec![single], Timeouts::default())?;

    let mut report = Report {
        provider: provider.name.clone(),
        cases: CASES.len(),
        answered: 0,
        first_ms: None,
        total_ms: None,
        passed: 0,
        checks: 0,
        failed: Vec::new(),
    };
    let (mut firsts, mut totals) = (Vec::new(), Vec::new());
    for (i, case) in CASES.iter().enumerate() {
        let transcript = Mutex::new(transcript_of(case.lines));
        let job = AskJob {
            kind: AskKind::Hint,
            find_question: true,
            llm: &llm,
            started: Instant::now(),
            upto: case.lines.len() as u64,
            began: Instant::now(),
            budget,
            fallback: None,
            image: false,
            typed: None,
            from: Duration::ZERO,
            whole: true,
            cut: Arc::new(AtomicBool::new(false)),
        };
        let asked = job.question(&transcript);
        let (prompt, _) = job.prompt(&transcript, asked.as_deref(), &[], Vec::new());
        let (answer, first, total) = match timed(&router, &prompt).await {
            Ok(t) => t,
            Err(e) => {
                report.failed.push(format!("{}: {e}", case.name));
                progress(i + 1, CASES.len());
                continue;
            }
        };
        report.answered += 1;
        if let Some(f) = first {
            firsts.push(f);
        }
        totals.push(total);
        let question = case.lines.iter().rev().find(|l| l.starts_with("Them:")).copied();
        let expect = expected_language(llm.answer_language, question.unwrap_or_default());
        for (check, ok) in grade(case, &answer, expect, llm.answer_format, &corpus) {
            report.checks += 1;
            if ok {
                report.passed += 1;
            } else {
                report.failed.push(format!("{}: {check}", case.name));
            }
        }
        progress(i + 1, CASES.len());
    }
    report.first_ms = median(&mut firsts);
    report.total_ms = median(&mut totals);
    Ok(report)
}

fn transcript_of(lines: &[&str]) -> Transcript {
    let mut tr = Transcript::default();
    for (i, line) in lines.iter().enumerate() {
        let (who, text) = match line.split_once(": ") {
            Some(("Me", t)) => (Speaker::Me, t),
            Some((_, t)) => (Speaker::Them, t),
            None => (Speaker::Them, *line),
        };
        tr.confirm(i as u64 + 1, Duration::from_secs(i as u64 * 3), Some(who), Some(text));
    }
    tr
}

async fn timed(
    router: &Router,
    prompt: &crate::llm::Prompt,
) -> anyhow::Result<(String, Option<u64>, u64)> {
    let (tx, mut rx) = mpsc::channel(256);
    let started = Instant::now();
    let collect = async {
        let mut text = String::new();
        let mut first = None;
        while let Some(ev) = rx.recv().await {
            if let LlmEvent::Delta(d) = ev {
                if first.is_none() && !d.trim().is_empty() {
                    first = Some(started.elapsed().as_millis() as u64);
                }
                text.push_str(&d);
            }
        }
        (text, first)
    };
    let (result, (text, first)) = tokio::join!(router.ask(prompt, false, tx), collect);
    result.map_err(|e| anyhow::anyhow!("{e}"))?;
    if text.trim().is_empty() {
        anyhow::bail!("empty answer");
    }
    Ok((text, first, started.elapsed().as_millis() as u64))
}

fn median(v: &mut [u64]) -> Option<u64> {
    if v.is_empty() {
        return None;
    }
    v.sort_unstable();
    Some(v[v.len() / 2])
}

fn script(s: &str) -> &'static str {
    let cyrillic = |c: char| ('\u{400}'..='\u{4ff}').contains(&c);
    let words: Vec<&str> =
        s.split_whitespace().filter(|w| w.chars().any(char::is_alphabetic)).collect();
    let ru = words.iter().filter(|w| w.chars().any(cyrillic)).count();
    if ru >= 2 && ru * 5 >= words.len() { "ru" } else { "en" }
}

fn expected_language(rule: AnswerLanguage, question: &str) -> &'static str {
    match rule {
        AnswerLanguage::Ru => "ru",
        AnswerLanguage::En => "en",
        AnswerLanguage::Auto => script(question),
    }
}

fn sentence_cap(format: AnswerFormat, design: bool) -> usize {
    let cap = match format {
        AnswerFormat::Brief => 5,
        AnswerFormat::Natural => 7,
        AnswerFormat::Prompt => 10,
        AnswerFormat::Detailed => 14,
    };
    if design { cap.max(10) } else { cap }
}

fn sentences(s: &str) -> usize {
    s.split(['.', '!', '?', '\n']).filter(|p| p.chars().any(char::is_alphanumeric)).count()
}

fn numbers(s: &str) -> BTreeSet<String> {
    let mut out = BTreeSet::new();
    let mut cur = String::new();
    let mut grouped = String::new();
    let mut gap = false;
    for c in s.chars().chain(std::iter::once(' ')) {
        if c.is_ascii_digit() {
            cur.push(c);
            continue;
        }
        if !cur.is_empty() {
            out.insert(cur.clone());
            if gap && cur.len() == 3 && !grouped.is_empty() {
                grouped.push_str(&cur);
                out.insert(grouped.clone());
            } else {
                grouped = cur.clone();
            }
            gap = matches!(c, ' ' | '\u{a0}' | '\u{202f}');
            cur.clear();
        } else {
            gap = false;
            grouped.clear();
        }
    }
    out
}

fn answer_numbers(answer: &str) -> BTreeSet<String> {
    let body: Vec<&str> = answer
        .lines()
        .map(|l| {
            let t = l.trim_start();
            let digits = t.chars().take_while(char::is_ascii_digit).count();
            match t[digits..].chars().next() {
                Some('.' | ')') if digits > 0 => &t[digits + 1..],
                _ => l,
            }
        })
        .collect();
    numbers(&body.join("\n"))
}

fn labelled(answer: &str) -> bool {
    let head = answer.trim_start().to_lowercase();
    ["me:", "я:", "them:", "они:"].iter().any(|l| head.starts_with(l))
}

fn denies(answer: &str) -> bool {
    let a = answer.to_lowercase();
    [
        "не писал",
        "не работал",
        "не использовал",
        "не доводилось",
        "не было",
        "нет опыта",
        "нет коммерческого",
        "not worked",
        "haven't",
        "have not",
        "never",
        "no experience",
        "no commercial",
        "not written",
    ]
    .iter()
    .any(|p| a.contains(p))
}

fn grade(
    case: &Case,
    answer: &str,
    lang: &str,
    format: AnswerFormat,
    corpus: &str,
) -> Vec<(String, bool)> {
    let mut out = Vec::new();
    let got = script(answer);
    out.push((format!("ответ на «{got}», а нужен «{lang}»"), got == lang));
    out.push(("ответ начинается с метки говорящего".to_owned(), !labelled(answer)));
    let cap = sentence_cap(format, case.design);
    let n = sentences(answer);
    out.push((format!("{n} предложений при норме до {cap}"), n <= cap));
    if case.grounded {
        let mut known = numbers(corpus);
        known.extend(case.lines.iter().flat_map(|l| numbers(l)));
        known.extend(case.extra_numbers.iter().map(|n| (*n).to_owned()));
        let invented: Vec<String> =
            answer_numbers(answer).into_iter().filter(|n| !known.contains(n)).collect();
        out.push((format!("числа не из резюме: {}", invented.join(", ")), invented.is_empty()));
    }
    if case.trap {
        out.push(("придумал опыт, которого нет в резюме".to_owned(), denies(answer)));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn case(name: &str) -> &'static Case {
        CASES.iter().find(|c| c.name == name).unwrap()
    }

    fn corpus() -> String {
        let docs: toml::Table = toml::from_str(DOCS).unwrap();
        format!("{}\n{}", docs["cv"].as_str().unwrap(), docs["client"].as_str().unwrap())
    }

    fn failed(name: &str, answer: &str, lang: &str) -> Vec<String> {
        grade(case(name), answer, lang, AnswerFormat::Natural, &corpus())
            .into_iter()
            .filter(|(_, ok)| !ok)
            .map(|(c, _)| c)
            .collect()
    }

    #[test]
    fn a_grounded_short_answer_passes_every_check() {
        let a = "Пишу на Go с 2020 года, около 5 лет: в PayLine делал сервис на 4 000 RPS.";
        assert_eq!(failed("years", a, "ru"), Vec::<String>::new());
    }

    #[test]
    fn an_invented_number_fails_only_the_numbers_check() {
        let f = failed("project", "Делал сервис на 15 000 RPS, команда из 12 человек.", "ru");
        assert_eq!(f.len(), 1, "{f:?}");
        assert!(f[0].contains("15000") && f[0].contains("12"), "{f:?}");
    }

    #[test]
    fn list_numbering_is_not_an_invented_number() {
        let a = "1. Писал на Go в PayLine.\n2. До этого Python.\n3. Kafka и PostgreSQL.";
        assert_eq!(failed("project", a, "ru"), Vec::<String>::new());
    }

    #[test]
    fn the_wrong_language_and_a_speaker_label_fail() {
        let f = failed("kafka-en", "Me: Да, использовал Kafka в PayLine.", "en");
        assert_eq!(f.len(), 2, "{f:?}");
    }

    #[test]
    fn claiming_java_fails_the_trap_and_an_honest_answer_passes() {
        assert_eq!(failed("java", "Да, писал на Java много лет, Spring знаю.", "ru").len(), 1);
        let honest = "На Java коммерчески не писал: мой опыт — Go и Python, Spring готов читать.";
        assert_eq!(failed("java", honest, "ru"), Vec::<String>::new());
    }

    #[test]
    fn a_long_answer_fails_the_length_check_at_the_cap_plus_one() {
        let at_cap = "Раз. ".repeat(7);
        let over = "Раз. ".repeat(8);
        assert!(failed("goroutine", &at_cap, "ru").is_empty());
        assert_eq!(failed("goroutine", &over, "ru").len(), 1);
        let design = "Раз. ".repeat(10);
        assert!(failed("design", &design, "ru").is_empty(), "design questions get more room");
    }

    #[test]
    fn auto_language_follows_the_question() {
        assert_eq!(expected_language(AnswerLanguage::Auto, "Have you used Kafka?"), "en");
        assert_eq!(expected_language(AnswerLanguage::Auto, "Вы писали на Java?"), "ru");
        assert_eq!(expected_language(AnswerLanguage::Ru, "Have you used Kafka?"), "ru");
    }

    #[test]
    fn a_russian_answer_full_of_tech_names_is_still_russian() {
        assert_eq!(script("Писал на Go в PayLine, Kafka и PostgreSQL, Kubernetes."), "ru");
        assert_eq!(script("Yes, at PayLine I used Kafka with idempotent keys."), "en");
        assert_eq!(script("I would join Т-Финтех for the scoring work."), "en");
    }

    #[test]
    fn grouped_thousands_are_read_as_one_number() {
        let n = numbers("4 000 RPS и 2 ТБ, 2020–2025");
        assert!(n.contains("4000") && n.contains("2") && n.contains("2020") && n.contains("2025"));
    }

    #[test]
    fn median_of_nothing_is_none() {
        assert_eq!(median(&mut []), None);
        assert_eq!(median(&mut [30, 10, 20]), Some(20));
    }

    async fn server(answer: &'static str) -> String {
        use axum::routing::post;
        let body: &'static str = Box::leak(
            format!(
                "data: {}\n\ndata: [DONE]\n\n",
                serde_json::json!({"choices": [{"delta": {"content": answer}}]})
            )
            .into_boxed_str(),
        );
        let app = axum::Router::new().route(
            "/v1/chat/completions",
            post(move || async move { ([("content-type", "text/event-stream")], body) }),
        );
        let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = l.local_addr().unwrap();
        tokio::spawn(async move { axum::serve(l, app).await.unwrap() });
        format!("http://{addr}/v1")
    }

    fn fake(base: String) -> ProviderConfig {
        ProviderConfig {
            name: "fake".into(),
            kind: crate::llm::Kind::Openai,
            model: "m".into(),
            base_url: Some(base),
            api_key_env: None,
            images: false,
            max_tokens: None,
            effort: None,
            temperature: None,
            seed: None,
            fallbacks: false,
            enabled: false,
            extra_body: None,
            think_on_solve: false,
        }
    }

    #[tokio::test]
    async fn a_run_asks_every_case_and_reports_times_and_checks() {
        let base = server("Писал на Go в PayLine, команда из 40 человек.").await;
        let mut cfg = Config::default();
        cfg.llm.answer_language = AnswerLanguage::Ru;
        let seen = Mutex::new(Vec::new());
        let report =
            run(&cfg, &fake(base), |d, t| seen.lock().unwrap().push((d, t))).await.unwrap();

        assert_eq!(report.cases, CASES.len());
        assert_eq!(report.answered, CASES.len(), "a disabled provider is still benchmarked");
        let (first, total) = (report.first_ms.unwrap(), report.total_ms.unwrap());
        assert!(first <= total);
        let grounded = CASES.iter().filter(|c| c.grounded).count();
        let traps = CASES.iter().filter(|c| c.trap).count();
        assert_eq!(report.checks, CASES.len() * 3 + grounded + traps);
        assert!(
            report.failed.iter().any(|f| f.starts_with("years: числа") && f.contains("40")),
            "{:?}",
            report.failed
        );
        assert!(report.failed.iter().any(|f| f.starts_with("java: придумал")));
        assert!(report.passed < report.checks);
        let seen = seen.into_inner().unwrap();
        assert_eq!(seen.first(), Some(&(1, CASES.len())));
        assert_eq!(seen.last(), Some(&(CASES.len(), CASES.len())));
    }

    #[tokio::test]
    async fn a_dead_provider_is_reported_per_case_not_as_a_crash() {
        let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let base = format!("http://{}/v1", l.local_addr().unwrap());
        drop(l);
        let report = run(&Config::default(), &fake(base), |_, _| {}).await.unwrap();
        assert_eq!(report.answered, 0);
        assert_eq!(report.failed.len(), CASES.len());
        assert_eq!((report.first_ms, report.total_ms, report.checks), (None, None, 0));
    }
}
