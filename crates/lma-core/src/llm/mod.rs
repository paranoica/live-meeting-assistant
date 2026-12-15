pub mod anthropic;
pub mod gemini;
pub mod openai;
pub mod sse;

use std::time::Duration;

use futures_util::StreamExt;
use serde::Deserialize;
use serde_json::Value;
use tokio::sync::mpsc;

use sse::{SseEvent, SseParser};

#[derive(Debug, Clone)]
pub struct Prompt {
    pub system: String,
    pub text: String,
    pub images: Vec<Vec<u8>>,

    pub max_tokens: Option<u32>,

    pub local: Option<Box<Prompt>>,

    pub solve: bool,
}

pub const SCREENSHOT_NOTE: &str =
    "\nThe attached image is a screenshot of the participant's screen right now.\n";

pub const SCREENSHOT_NOTE_MANY: &str =
    "\nThe attached images are screenshots of the participant's screen right now, oldest first.\n";

pub fn screenshot_note(count: usize) -> &'static str {
    if count > 1 { SCREENSHOT_NOTE_MANY } else { SCREENSHOT_NOTE }
}

impl Prompt {
    pub fn strip_image(&mut self) {
        self.images.clear();
        self.text = self.text.replace(SCREENSHOT_NOTE, "").replace(SCREENSHOT_NOTE_MANY, "");
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Kind {
    Anthropic,

    Openai,
    Gemini,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ProviderConfig {
    pub name: String,
    pub kind: Kind,
    pub model: String,
    #[serde(default)]
    pub base_url: Option<String>,

    #[serde(default)]
    pub api_key_env: Option<String>,
    #[serde(default = "default_true")]
    pub images: bool,
    #[serde(default)]
    pub max_tokens: Option<u32>,

    #[serde(default)]
    pub effort: Option<String>,

    #[serde(default)]
    pub temperature: Option<f32>,

    #[serde(default)]
    pub seed: Option<i64>,

    #[serde(default = "default_true")]
    pub fallbacks: bool,

    #[serde(default = "default_true")]
    pub enabled: bool,

    #[serde(default)]
    pub extra_body: Option<toml::Table>,

    /// Let the model reason before answering a Solve. Hints never do: it only delays them.
    #[serde(default)]
    pub think_on_solve: bool,
}

fn default_true() -> bool {
    true
}

#[derive(Debug)]
pub struct HttpRequest {
    pub url: String,
    pub headers: Vec<(String, String)>,
    pub body: Value,
}

#[derive(Debug, PartialEq, Eq)]
pub enum Parsed {
    Delta(String),
    Thinking,
    Done,
    Ignore,
    Error(String),
}

pub trait Dialect: Send + Sync {
    fn build(&self, cfg: &ProviderConfig, key: Option<&str>, prompt: &Prompt) -> HttpRequest;
    fn parse(&self, event: &SseEvent) -> Parsed;
    fn check(&self, cfg: &ProviderConfig, key: Option<&str>) -> HttpRequest;
}

fn dialect(kind: Kind) -> &'static dyn Dialect {
    match kind {
        Kind::Anthropic => &anthropic::Anthropic,
        Kind::Openai => &openai::OpenAi,
        Kind::Gemini => &gemini::Gemini,
    }
}

pub async fn check_connection(cfg: &ProviderConfig) -> Result<(), String> {
    let key = resolve_key(cfg).ok().flatten();
    let req = dialect(cfg.kind).check(cfg, key.as_deref());
    let client = reqwest::Client::new();
    let mut rb = client.get(&req.url);
    for (k, v) in &req.headers {
        rb = rb.header(k, v);
    }
    let resp = rb.timeout(Duration::from_secs(10)).send().await.map_err(|e| e.to_string())?;
    if resp.status().is_success() { Ok(()) } else { Err(format!("HTTP {}", resp.status())) }
}

pub(crate) fn merge_extra(body: &mut Value, extra: Option<&toml::Table>) {
    let (Some(extra), Value::Object(map)) = (extra, body) else {
        return;
    };
    for (k, v) in extra {
        if let Ok(json) = serde_json::to_value(v) {
            map.insert(k.clone(), json);
        }
    }
}

#[derive(Debug, thiserror::Error)]
pub enum LlmError {
    #[error("no provider is usable: {0}")]
    NoProvider(String),
    #[error("{provider}: {message}")]
    Provider { provider: String, message: String },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LlmEvent {
    Started { provider: String, image_sent: bool },
    Delta(String),

    Skipped { provider: String, reason: String },
}

#[derive(Debug, Clone, Copy)]
pub struct Timeouts {
    pub connect: Duration,
    pub first_byte: Duration,
    pub first_text: Duration,
    pub idle: Duration,
    pub total: Duration,
}

impl Default for Timeouts {
    fn default() -> Self {
        Self {
            connect: Duration::from_secs(10),
            first_byte: Duration::from_secs(90),
            first_text: Duration::from_secs(10),
            idle: Duration::from_secs(60),
            total: Duration::from_secs(300),
        }
    }
}

pub struct Router {
    client: reqwest::Client,
    providers: Vec<ProviderConfig>,
    timeouts: Timeouts,
}

impl Router {
    pub fn new(providers: Vec<ProviderConfig>, timeouts: Timeouts) -> anyhow::Result<Self> {
        let client = reqwest::Client::builder()
            .connect_timeout(timeouts.connect)
            .redirect(reqwest::redirect::Policy::none())
            .user_agent(concat!("lma/", env!("CARGO_PKG_VERSION")))
            .build()?;
        Ok(Self { client, providers, timeouts })
    }

    pub fn wants_image(&self) -> bool {
        self.providers.iter().any(|p| p.images && resolve_key(p).is_ok())
    }

    fn order(&self, prefer_image: bool) -> Vec<&ProviderConfig> {
        if !prefer_image {
            return self.providers.iter().collect();
        }
        let (cloud_image, rest): (Vec<_>, Vec<_>) =
            self.providers.iter().partition(|p| p.images && !crate::local::is_ollama(p));
        cloud_image.into_iter().chain(rest).collect()
    }

    pub async fn ask(
        &self,
        prompt: &Prompt,
        prefer_image: bool,
        tx: mpsc::Sender<LlmEvent>,
    ) -> Result<(), LlmError> {
        let mut reasons = Vec::new();
        let mut tried = false;
        let order = self.order(prefer_image);
        let keys: Vec<_> = order.iter().map(|cfg| resolve_key(cfg)).collect();
        for (i, cfg) in order.into_iter().enumerate() {
            let key = match &keys[i] {
                Ok(key) => key.clone(),
                Err(reason) => {
                    reasons.push(format!("{}: {reason}", cfg.name));
                    continue;
                }
            };
            let first_text =
                keys[i + 1..].iter().any(Result::is_ok).then_some(self.timeouts.first_text);
            let fallback = tried && crate::local::is_ollama(cfg);
            tried = true;
            let mut prompt = match &prompt.local {
                Some(local) if fallback => (**local).clone(),
                _ => prompt.clone(),
            };
            if !cfg.images {
                prompt.strip_image();
            }
            match self.stream_one(cfg, key.as_deref(), &prompt, &tx, first_text).await {
                Ok(()) => return Ok(()),
                Err(Failure::BeforeText(reason)) => {
                    tracing::warn!(provider = %cfg.name, %reason, "provider failed, trying next");
                    let _ = tx
                        .send(LlmEvent::Skipped {
                            provider: cfg.name.clone(),
                            reason: reason.clone(),
                        })
                        .await;
                    reasons.push(format!("{}: {reason}", cfg.name));
                }
                Err(Failure::AfterText(message)) => {
                    return Err(LlmError::Provider { provider: cfg.name.clone(), message });
                }
            }
        }
        Err(LlmError::NoProvider(if reasons.is_empty() {
            "no providers configured".into()
        } else {
            reasons.join("; ")
        }))
    }

    async fn stream_one(
        &self,
        cfg: &ProviderConfig,
        key: Option<&str>,
        prompt: &Prompt,
        tx: &mpsc::Sender<LlmEvent>,
        first_text: Option<Duration>,
    ) -> Result<(), Failure> {
        let d = dialect(cfg.kind);
        let req = d.build(cfg, key, prompt);
        if key.is_some() && !key_transport_ok(&req.url) {
            return Err(Failure::BeforeText(
                "refusing to send an API key over plain http to a non-local host".into(),
            ));
        }
        let mut builder = self.client.post(&req.url).json(&req.body);
        for (k, v) in &req.headers {
            if k.eq_ignore_ascii_case("content-type") {
                continue;
            }
            builder = builder.header(k, v);
        }
        let started = tokio::time::Instant::now();
        let text_deadline = first_text.map(|d| started + d);
        let no_text = || {
            let secs = first_text.unwrap_or_default().as_secs_f32();
            Failure::BeforeText(format!("no answer within {secs}s"))
        };
        let headers_by = text_deadline.map_or(started + self.timeouts.first_byte, |t| {
            t.min(started + self.timeouts.first_byte)
        });
        let response = tokio::time::timeout_at(headers_by, builder.send())
            .await
            .map_err(|_| match text_deadline {
                Some(t) if t <= headers_by => no_text(),
                _ => Failure::BeforeText("timed out waiting for the response".into()),
            })?
            .map_err(|e| Failure::BeforeText(redact(&e.to_string())))?;
        let status = response.status();
        if !status.is_success() {
            let body = tokio::time::timeout(Duration::from_secs(10), response.text())
                .await
                .ok()
                .and_then(Result::ok)
                .unwrap_or_default();
            return Err(Failure::BeforeText(format!("HTTP {status}: {}", error_message(&body))));
        }
        let _ = tx
            .send(LlmEvent::Started {
                provider: cfg.name.clone(),
                image_sent: !prompt.images.is_empty(),
            })
            .await;

        let mut parser = SseParser::new();
        let mut body = response.bytes_stream();
        let mut got_text = false;
        let mut alive = false;
        let fail = |got_text: bool, msg: String| {
            if got_text { Failure::AfterText(msg) } else { Failure::BeforeText(msg) }
        };
        let deadline = started + self.timeouts.total;
        loop {
            let idle_deadline = tokio::time::Instant::now() + self.timeouts.idle;
            let mut wait = idle_deadline.min(deadline);
            if let (false, Some(t)) = (alive, text_deadline) {
                wait = wait.min(t);
            }
            let next = tokio::time::timeout_at(wait, body.next()).await.map_err(|_| {
                let now = tokio::time::Instant::now();
                if now >= deadline {
                    fail(got_text, "answer took longer than the total timeout".into())
                } else if !alive && text_deadline.is_some_and(|t| now >= t) {
                    no_text()
                } else {
                    fail(got_text, "stream went silent".into())
                }
            })?;
            let events = match next {
                Some(Ok(chunk)) => parser.push(&chunk).map_err(|e| fail(got_text, e))?,
                Some(Err(e)) => return Err(fail(got_text, redact(&e.to_string()))),
                None => {
                    let last: Vec<SseEvent> = parser.finish().into_iter().collect();
                    for ev in &last {
                        if let Some(done) =
                            self.handle(d, ev, tx, &mut got_text, &mut alive).await?
                        {
                            return done;
                        }
                    }
                    return if got_text {
                        Ok(())
                    } else {
                        Err(Failure::BeforeText("stream ended without text".into()))
                    };
                }
            };
            for ev in &events {
                if let Some(done) = self.handle(d, ev, tx, &mut got_text, &mut alive).await? {
                    return done;
                }
            }
        }
    }

    async fn handle(
        &self,
        d: &dyn Dialect,
        ev: &SseEvent,
        tx: &mpsc::Sender<LlmEvent>,
        got_text: &mut bool,
        alive: &mut bool,
    ) -> Result<Option<Result<(), Failure>>, Failure> {
        match d.parse(ev) {
            Parsed::Thinking => {
                *alive = true;
                Ok(None)
            }
            Parsed::Delta(text) if !text.is_empty() => {
                *got_text = true;
                *alive = true;
                let _ = tx.send(LlmEvent::Delta(text)).await;
                Ok(None)
            }
            Parsed::Delta(_) | Parsed::Ignore => Ok(None),
            Parsed::Done if *got_text => Ok(Some(Ok(()))),
            Parsed::Done => Ok(Some(Err(Failure::BeforeText("empty answer".into())))),
            Parsed::Error(msg) if *got_text => Err(Failure::AfterText(msg)),
            Parsed::Error(msg) => Err(Failure::BeforeText(msg)),
        }
    }
}

enum Failure {
    BeforeText(String),
    AfterText(String),
}

fn key_transport_ok(url: &str) -> bool {
    let Ok(u) = url::Url::parse(url) else { return false };
    match u.scheme() {
        "https" => true,
        "http" => match u.host() {
            Some(url::Host::Domain(d)) => d == "localhost",
            Some(url::Host::Ipv4(ip)) => ip.is_loopback(),
            Some(url::Host::Ipv6(ip)) => ip.is_loopback(),
            None => false,
        },
        _ => false,
    }
}

/// Cloud models whose thinking a request can turn down for hints and keep for Solve.
/// DeepSeek switches on every model; local models report it themselves.
pub const THINK_MODELS: &[&str] =
    &["claude-haiku-5-5", "claude-sonnet-5-5", "gpt-6.1-terra", "gpt-6-luna"];

/// Whether the Solve thinking toggle changes what `p` is sent.
pub fn think_switch(p: &ProviderConfig) -> bool {
    openai::is_deepseek(p) || anthropic::lowest_thinking(p).is_some() || openai::skips_reasoning(p)
}

pub fn resolve_key(cfg: &ProviderConfig) -> Result<Option<String>, String> {
    let Some(var) = cfg.api_key_env.as_deref() else {
        return Ok(None);
    };
    match std::env::var(var) {
        Ok(v) if !v.trim().is_empty() => Ok(Some(v.trim().to_owned())),
        _ => match crate::keys::get(var) {
            Some(k) if !k.trim().is_empty() => Ok(Some(k.trim().to_owned())),
            _ => Err(format!("${var} is not set and no key is saved in the settings")),
        },
    }
}

pub(crate) fn error_message(body: &str) -> String {
    if let Ok(v) = serde_json::from_str::<Value>(body) {
        for ptr in ["/error/message", "/message", "/0/error/message"] {
            if let Some(m) = v.pointer(ptr).and_then(Value::as_str) {
                return truncate(&hide_keys(m), 300);
            }
        }
    }
    truncate(&hide_keys(body.trim()), 300)
}

fn hide_keys(s: &str) -> String {
    let looks_like_key = |w: &str| {
        let w = w.trim_matches(|c: char| !c.is_alphanumeric());
        let token = w.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'));
        let prefixed = ["sk-", "sk_", "AIza", "xai-", "gsk_"].iter().any(|p| w.starts_with(p));
        let long = w.len() >= 24
            && w.chars().any(|c| c.is_ascii_digit())
            && w.chars().any(|c| c.is_ascii_alphabetic());
        token && !w.contains("..") && (prefixed || long) || prefixed && w.contains("*")
    };
    s.split(' ')
        .map(|w| if looks_like_key(w) { "[key hidden]" } else { w })
        .collect::<Vec<_>>()
        .join(" ")
}

fn truncate(s: &str, max: usize) -> String {
    if s.chars().count() <= max {
        s.to_owned()
    } else {
        s.chars().take(max).collect::<String>() + "…"
    }
}

fn redact(s: &str) -> String {
    match s.find("key=") {
        Some(i) => {
            let end = s[i..].find(['&', ' ', ')']).map_or(s.len(), |e| i + e);
            format!("{}key=REDACTED{}", &s[..i], &s[end..])
        }
        None => s.to_owned(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn strip_image_drops_the_screenshot_and_its_sentence() {
        let mut p = Prompt {
            system: "sys".into(),
            text: format!("task\n\ntranscript{SCREENSHOT_NOTE}\ntail"),
            images: vec![vec![1, 2, 3]],
            max_tokens: None,
            local: None,
            solve: false,
        };
        p.strip_image();
        assert!(p.images.is_empty());
        assert!(!p.text.contains("screenshot"), "the screenshot sentence stayed: {:?}", p.text);
        assert!(p.text.contains("task") && p.text.contains("transcript") && p.text.contains("tail"));
    }

    #[test]
    fn screenshot_note_matches_count_and_strip_clears_either_form() {
        assert_eq!(screenshot_note(1), SCREENSHOT_NOTE);
        assert_eq!(screenshot_note(2), SCREENSHOT_NOTE_MANY);
        assert!(screenshot_note(2).contains("oldest first"));
        let mut p = Prompt {
            system: String::new(),
            text: format!("body{SCREENSHOT_NOTE_MANY}"),
            images: vec![vec![1], vec![2]],
            max_tokens: None,
            local: None,
            solve: false,
        };
        p.strip_image();
        assert!(p.images.is_empty());
        assert!(!p.text.contains("screenshot"), "{:?}", p.text);
    }

    #[test]
    fn error_message_prefers_nested_message() {
        let body = r#"{"type":"error","error":{"type":"overloaded_error","message":"Overloaded"}}"#;
        assert_eq!(error_message(body), "Overloaded");
        assert_eq!(error_message(r#"[{"error":{"message":"bad key"}}]"#), "bad key");
        assert_eq!(error_message("plain text"), "plain text");
        assert_eq!(error_message(""), "");
    }

    #[test]
    fn error_message_is_capped() {
        let long = "x".repeat(1000);
        assert_eq!(error_message(&long).chars().count(), 301);
    }

    #[test]
    fn keys_only_over_https_or_to_loopback() {
        assert!(key_transport_ok("https://api.anthropic.com/v1/messages"));
        assert!(key_transport_ok("http://127.0.0.1:11434/v1/chat/completions"));
        assert!(key_transport_ok("http://localhost:8080/v1"));
        assert!(key_transport_ok("http://[::1]:8080/v1"));
        assert!(!key_transport_ok("http://192.168.0.10:8080/v1"));
        assert!(!key_transport_ok("http://localhost.evil.example/v1"));
        assert!(!key_transport_ok("ftp://x/"));
        assert!(!key_transport_ok("not a url"));
    }

    #[test]
    fn a_key_quoted_in_an_error_is_hidden() {
        let openai = r#"{"error":{"message":"Incorrect API key provided: sk-proj-abcd****wxyz. You can find your API key at https://platform.openai.com/account/api-keys."}}"#;
        let m = error_message(openai);
        assert!(!m.contains("sk-proj") && !m.contains("wxyz"), "{m}");
        assert!(
            m.contains("Incorrect API key provided") && m.contains("platform.openai.com"),
            "{m}"
        );
        assert_eq!(hide_keys("bad key AIzaSyA1b2C3d4E5f6G7h8I9j0"), "bad key [key hidden]");
        assert_eq!(
            hide_keys("token 3f9a1c2b7d8e4f60a1b2c3d4e5f6a7b8 expired"),
            "token [key hidden] expired"
        );
        assert_eq!(
            hide_keys("model gemma3:4b not found, try again"),
            "model gemma3:4b not found, try again"
        );
        assert_eq!(hide_keys("Overloaded"), "Overloaded");
    }

    #[test]
    fn redact_hides_query_keys() {
        assert_eq!(
            redact("error for url (https://h/x?key=SECRET&alt=sse)"),
            "error for url (https://h/x?key=REDACTED&alt=sse)"
        );
        assert_eq!(redact("no key here"), "no key here");
    }

    #[test]
    fn merge_extra_adds_and_overrides_keys() {
        let mut body = serde_json::json!({"model": "a", "stream": true});
        let extra: toml::Table =
            toml::from_str("model = \"b\"\nreasoning_effort = \"low\"").unwrap();
        merge_extra(&mut body, Some(&extra));
        assert_eq!(body["model"], "b");
        assert_eq!(body["reasoning_effort"], "low");
        assert_eq!(body["stream"], true);
    }

    #[test]
    fn a_key_saved_in_the_settings_is_used_when_the_variable_is_unset() {
        let cfg = ProviderConfig {
            name: "x".into(),
            kind: Kind::Openai,
            model: "m".into(),
            base_url: None,
            api_key_env: Some("LMA_TEST_SAVED_KEY_ONLY".into()),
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
        assert!(resolve_key(&cfg).unwrap_err().contains("no key is saved"));
        crate::keys::remember_for_test("LMA_TEST_SAVED_KEY_ONLY", Some(" sk-saved "));
        assert_eq!(resolve_key(&cfg).unwrap().as_deref(), Some("sk-saved"));
        crate::keys::remember_for_test("LMA_TEST_SAVED_KEY_ONLY", Some("  "));
        assert!(resolve_key(&cfg).is_err(), "a blank saved key is no key");
        crate::keys::remember_for_test("LMA_TEST_SAVED_KEY_ONLY", None);
        let path = ProviderConfig { api_key_env: Some("PATH".into()), ..cfg };
        crate::keys::remember_for_test("PATH", Some("from-keyring"));
        assert_ne!(resolve_key(&path).unwrap().as_deref(), Some("from-keyring"), "env wins");
        crate::keys::remember_for_test("PATH", None);
    }

    #[test]
    fn missing_key_env_is_a_reason_not_a_panic() {
        let cfg = ProviderConfig {
            name: "x".into(),
            kind: Kind::Openai,
            model: "m".into(),
            base_url: None,
            api_key_env: Some("LMA_TEST_SURELY_UNSET_VAR".into()),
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
        assert!(resolve_key(&cfg).unwrap_err().contains("LMA_TEST_SURELY_UNSET_VAR"));
        let local = ProviderConfig { api_key_env: None, ..cfg };
        assert_eq!(resolve_key(&local).unwrap(), None);
    }

    mod router {
        use super::super::*;
        use axum::routing::post;

        async fn server() -> String {
            let sse = |body: &'static str| {
                move || async move { ([("content-type", "text/event-stream")], body) }
            };
            let app = axum::Router::new()
                .route(
                    "/down/chat/completions",
                    post(|| async {
                        (
                            axum::http::StatusCode::SERVICE_UNAVAILABLE,
                            r#"{"error":{"message":"overloaded"}}"#,
                        )
                    }),
                )
                .route(
                    "/ok/chat/completions",
                    post(sse("data: {\"choices\":[{\"delta\":{\"content\":\"Hel\"}}]}\n\n\
                              data: {\"choices\":[{\"delta\":{\"content\":\"lo\"}}]}\n\n\
                              data: [DONE]\n\n")),
                )
                .route(
                    "/midfail/chat/completions",
                    post(sse("data: {\"choices\":[{\"delta\":{\"content\":\"half\"}}]}\n\n\
                              data: {\"error\":{\"message\":\"boom\"}}\n\n")),
                )
                .route("/empty/chat/completions", post(sse("data: [DONE]\n\n")));
            let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let addr = l.local_addr().unwrap();
            tokio::spawn(async move { axum::serve(l, app).await.unwrap() });
            format!("http://{addr}")
        }

        fn p(name: &str, base: &str, path: &str) -> ProviderConfig {
            ProviderConfig {
                name: name.into(),
                kind: Kind::Openai,
                model: "m".into(),
                base_url: Some(format!("{base}/{path}")),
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
            }
        }

        fn names(ps: &[&ProviderConfig]) -> Vec<String> {
            ps.iter().map(|p| p.name.clone()).collect()
        }

        #[test]
        fn solve_prefers_cloud_floats_image_providers_ahead_of_ollama() {
            let text = |name: &str| {
                let mut c = p(name, "http://x", "ok");
                c.images = false;
                c
            };
            let ollama = p("ollama", "http://x", "v1");
            assert!(crate::local::is_ollama(&ollama));
            let cloud_a = p("cloud-a", "http://x", "ok");
            let cloud_b = p("cloud-b", "http://x", "ok");
            let r = Router::new(
                vec![ollama, cloud_a, text("cloud-text"), cloud_b],
                Timeouts::default(),
            )
            .unwrap();
            assert_eq!(names(&r.order(false)), ["ollama", "cloud-a", "cloud-text", "cloud-b"]);
            assert_eq!(names(&r.order(true)), ["cloud-a", "cloud-b", "ollama", "cloud-text"]);
        }

        async fn run(providers: Vec<ProviderConfig>) -> (Result<(), LlmError>, Vec<LlmEvent>) {
            run_with(providers, Timeouts::default()).await
        }

        async fn run_with(
            providers: Vec<ProviderConfig>,
            timeouts: Timeouts,
        ) -> (Result<(), LlmError>, Vec<LlmEvent>) {
            let router = Router::new(providers, timeouts).unwrap();
            let (tx, mut rx) = mpsc::channel(64);
            let prompt = Prompt {
                system: "s".into(),
                text: "t".into(),
                images: Vec::new(),
                max_tokens: None,
                local: None,
                solve: false,
            };
            let result = router.ask(&prompt, false, tx).await;
            let mut events = Vec::new();
            while let Ok(e) = rx.try_recv() {
                events.push(e);
            }
            (result, events)
        }

        #[tokio::test]
        async fn a_local_model_taking_over_gets_the_prompt_made_for_it() {
            let down = server().await;
            let seen = std::sync::Arc::new(std::sync::Mutex::new(Vec::<String>::new()));
            let s = seen.clone();
            let app = axum::Router::new().route(
                "/v1/chat/completions",
                axum::routing::post(move |body: String| {
                    s.lock().unwrap().push(body);
                    async {
                        (
                            [("content-type", "text/event-stream")],
                            "data: {\"choices\":[{\"delta\":{\"content\":\"ok\"}}]}\n\ndata: [DONE]\n\n",
                        )
                    }
                }),
            );
            let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let local = format!("http://{}", l.local_addr().unwrap());
            tokio::spawn(async move { axum::serve(l, app).await.unwrap() });
            let small = Prompt {
                system: "s".into(),
                text: "short".into(),
                images: Vec::new(),
                max_tokens: None,
                local: None,
                solve: false,
            };
            let prompt = Prompt {
                system: "s".into(),
                text: "long".into(),
                images: Vec::new(),
                max_tokens: None,
                local: Some(Box::new(small)),
                solve: false,
            };
            let ask = |providers| {
                let prompt = prompt.clone();
                async move {
                    let router = Router::new(providers, Timeouts::default()).unwrap();
                    let (tx, mut rx) = mpsc::channel(64);
                    let r = router.ask(&prompt, false, tx).await;
                    while rx.try_recv().is_ok() {}
                    r
                }
            };
            ask(vec![p("cloud", &down, "down"), p("ollama", &local, "v1")]).await.unwrap();
            ask(vec![p("ollama", &local, "v1"), p("cloud", &down, "down")]).await.unwrap();
            let seen = seen.lock().unwrap();
            assert!(seen[0].contains("\"short\"") && !seen[0].contains("\"long\""), "{}", seen[0]);
            assert!(seen[1].contains("\"long\""), "first in line: {}", seen[1]);
        }

        #[tokio::test]
        async fn failing_provider_hands_over_to_the_next() {
            let base = server().await;
            let (r, ev) = run(vec![p("a", &base, "down"), p("b", &base, "ok")]).await;
            assert!(r.is_ok());
            assert!(
                matches!(&ev[0], LlmEvent::Skipped { provider, reason } if provider == "a" && reason.contains("overloaded"))
            );
            assert_eq!(ev[1], LlmEvent::Started { provider: "b".into(), image_sent: false });
            assert_eq!(ev[2..], [LlmEvent::Delta("Hel".into()), LlmEvent::Delta("lo".into())]);
        }

        async fn slow_server() -> String {
            use axum::response::IntoResponse;
            use futures_util::StreamExt;
            fn drip(steps: Vec<(u64, &'static str)>) -> axum::response::Response {
                let body = futures_util::stream::iter(steps).then(|(ms, chunk)| async move {
                    tokio::time::sleep(Duration::from_millis(ms)).await;
                    Ok::<_, std::convert::Infallible>(chunk)
                });
                ([("content-type", "text/event-stream")], axum::body::Body::from_stream(body))
                    .into_response()
            }
            let app = axum::Router::new()
                .route(
                    "/stall/chat/completions",
                    post(|| async {
                        drip(vec![
                            (0, ": keep-alive\n\n"),
                            (1500, "data: {\"choices\":[{\"delta\":{\"content\":\"late\"}}]}\n\n"),
                            (0, "data: [DONE]\n\n"),
                        ])
                    }),
                )
                .route(
                    "/think/chat/completions",
                    post(|| async {
                        drip(vec![
                            (0, "data: {\"choices\":[{\"delta\":{\"reasoning_content\":\"hm\"}}]}\n\n"),
                            (1500, "data: {\"choices\":[{\"delta\":{\"content\":\"late\"}}]}\n\n"),
                            (0, "data: [DONE]\n\n"),
                        ])
                    }),
                )
                .route(
                    "/drip/chat/completions",
                    post(|| async {
                        drip(vec![
                            (0, "data: {\"choices\":[{\"delta\":{\"content\":\"go\"}}]}\n\n"),
                            (800, "data: {\"choices\":[{\"delta\":{\"content\":\" on\"}}]}\n\n"),
                            (0, "data: [DONE]\n\n"),
                        ])
                    }),
                );
            let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let addr = l.local_addr().unwrap();
            tokio::spawn(async move { axum::serve(l, app).await.unwrap() });
            format!("http://{addr}")
        }

        fn quick() -> Timeouts {
            Timeouts { first_text: Duration::from_millis(300), ..Timeouts::default() }
        }

        #[tokio::test]
        async fn no_text_by_the_deadline_hands_over_to_the_next() {
            let (slow, base) = (slow_server().await, server().await);
            let (r, ev) =
                run_with(vec![p("a", &slow, "stall"), p("b", &base, "ok")], quick()).await;
            assert!(r.is_ok(), "{r:?}");
            assert!(
                ev.iter()
                    .any(|e| matches!(e, LlmEvent::Skipped { provider, .. } if provider == "a")),
                "{ev:?}"
            );
            assert!(!ev.contains(&LlmEvent::Delta("late".into())), "{ev:?}");
            assert!(ev.contains(&LlmEvent::Delta("Hel".into())), "{ev:?}");
        }

        #[tokio::test]
        async fn the_last_provider_in_line_is_waited_for_past_the_deadline() {
            let slow = slow_server().await;
            let (r, ev) = run_with(vec![p("a", &slow, "stall")], quick()).await;
            assert!(r.is_ok(), "{r:?}");
            assert!(ev.contains(&LlmEvent::Delta("late".into())), "{ev:?}");
        }

        #[tokio::test]
        async fn a_keyless_provider_behind_does_not_count_as_a_fallback() {
            let slow = slow_server().await;
            let mut keyless = p("k", &slow, "stall");
            keyless.api_key_env = Some("LMA_TEST_SURELY_UNSET_VAR".into());
            let (r, ev) = run_with(vec![p("a", &slow, "stall"), keyless], quick()).await;
            assert!(r.is_ok(), "{r:?}");
            assert!(ev.contains(&LlmEvent::Delta("late".into())), "{ev:?}");
        }

        #[tokio::test]
        async fn a_model_still_reasoning_at_the_deadline_is_waited_for() {
            let (slow, base) = (slow_server().await, server().await);
            let (r, ev) =
                run_with(vec![p("a", &slow, "think"), p("b", &base, "ok")], quick()).await;
            assert!(r.is_ok(), "{r:?}");
            assert!(ev.contains(&LlmEvent::Delta("late".into())), "{ev:?}");
            assert!(
                !ev.iter()
                    .any(|e| matches!(e, LlmEvent::Started { provider, .. } if provider == "b")),
                "{ev:?}"
            );
        }

        #[tokio::test]
        async fn a_pause_after_the_first_text_does_not_hand_over() {
            let (slow, base) = (slow_server().await, server().await);
            let (r, ev) = run_with(vec![p("a", &slow, "drip"), p("b", &base, "ok")], quick()).await;
            assert!(r.is_ok(), "{r:?}");
            assert_eq!(
                ev.iter().filter(|e| matches!(e, LlmEvent::Delta(_))).cloned().collect::<Vec<_>>(),
                [LlmEvent::Delta("go".into()), LlmEvent::Delta(" on".into())]
            );
        }

        #[tokio::test]
        async fn failure_after_text_does_not_fall_back() {
            let base = server().await;
            let (r, ev) = run(vec![p("a", &base, "midfail"), p("b", &base, "ok")]).await;
            assert!(
                matches!(r, Err(LlmError::Provider { ref provider, ref message }) if provider == "a" && message == "boom")
            );
            assert!(
                !ev.iter()
                    .any(|e| matches!(e, LlmEvent::Started { provider, .. } if provider == "b"))
            );
        }

        #[tokio::test]
        async fn empty_answer_counts_as_failure() {
            let base = server().await;
            let (r, ev) = run(vec![p("a", &base, "empty"), p("b", &base, "ok")]).await;
            assert!(r.is_ok());
            assert!(matches!(&ev[1], LlmEvent::Skipped { provider, .. } if provider == "a"));
        }

        #[tokio::test]
        async fn all_failing_or_keyless_lists_every_reason() {
            let base = server().await;
            let mut keyless = p("k", &base, "ok");
            keyless.api_key_env = Some("LMA_TEST_SURELY_UNSET_VAR".into());
            let (r, _) =
                run(vec![keyless, p("a", &base, "down"), p("c", "http://127.0.0.1:9", "x")]).await;
            let msg = r.unwrap_err().to_string();
            assert!(msg.contains("k: $LMA_TEST_SURELY_UNSET_VAR is not set"), "{msg}");
            assert!(msg.contains("a: HTTP 503"), "{msg}");
            assert!(msg.contains("c: "), "{msg}");
        }

        #[tokio::test]
        async fn text_only_provider_never_receives_the_image() {
            let base = server().await;
            let mut text_only = p("b", &base, "ok");
            text_only.images = false;
            let router = Router::new(vec![text_only], Timeouts::default()).unwrap();
            assert!(!router.wants_image());
            let (tx, mut rx) = mpsc::channel(64);
            let prompt = Prompt {
                system: "s".into(),
                text: "t".into(),
                images: vec![vec![1]],
                max_tokens: None,
                local: None,
                solve: false,
            };
            router.ask(&prompt, false, tx).await.unwrap();
            assert_eq!(
                rx.recv().await.unwrap(),
                LlmEvent::Started { provider: "b".into(), image_sent: false }
            );
        }

        #[tokio::test]
        async fn no_providers_is_an_error() {
            let (r, _) = run(vec![]).await;
            assert!(r.unwrap_err().to_string().contains("no providers configured"));
        }
    }
}
