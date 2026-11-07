//! Local models through Ollama: the ones worth offering, what is installed, pulling a new one,
//! and keeping the chosen one loaded so a Hint does not wait for it.

use std::sync::{Arc, Mutex};
use std::time::Duration;

/// A model measured on a GTX 1060 6 GB beside Whisper, on eight interview questions in Russian
/// and English with the default Hint task: the warm time to the whole answer and the share
/// answered correctly. Runs differ by about ten points.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Known {
    pub name: &'static str,
    pub secs: f32,
    pub quality: u8,
    /// Takes the screenshot for Solve.
    pub images: bool,
    pub size_gb: f32,
}

/// The default first. Whole answers beside Whisper on a GTX 1060 and the share of right ones on
/// the interview cases of `bench/hints.toml`, with a CV and a client document.
pub const CATALOG: &[Known] = &[
    Known { name: "gemma3:4b", secs: 3.0, quality: 75, images: true, size_gb: 3.3 },
    Known { name: "qwen2.5:3b", secs: 1.5, quality: 60, images: false, size_gb: 1.9 },
    Known { name: "qwen2.5:1.5b", secs: 1.5, quality: 35, images: false, size_gb: 1.0 },
    Known { name: "qwen3-vl:4b-instruct", secs: 3.0, quality: 90, images: true, size_gb: 3.3 },
];

pub fn known(name: &str) -> Option<&'static Known> {
    CATALOG.iter().find(|k| k.name == name)
}

/// Whether a provider is an Ollama server: an OpenAI-style `.../v1` base URL on Ollama's port,
/// or on any port for a provider named "ollama".
pub fn is_ollama(p: &crate::llm::ProviderConfig) -> bool {
    let Some(url) = p.base_url.as_deref().map(|u| u.trim_end_matches('/')) else { return false };
    p.kind == crate::llm::Kind::Openai
        && url.ends_with("/v1")
        && (url.ends_with(":11434/v1") || p.name == "ollama")
}

/// Ollama's own API root for a provider's `.../v1` base URL.
pub fn api_root(p: &crate::llm::ProviderConfig) -> Option<String> {
    let base = p.base_url.as_deref()?.trim_end_matches('/');
    Some(base.strip_suffix("/v1")?.to_owned())
}

/// What the settings window shows about the local server.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Status {
    /// `None` until the first answer, `Some(false)` when the server did not answer.
    pub up: Option<bool>,
    pub installed: Vec<String>,
    /// The model being pulled, and how far along it is, 0..=1.
    pub pulling: Option<(String, f32)>,
    pub error: Option<String>,
    /// Models whose `ollama show` lists vision.
    pub sees: Vec<String>,
}

/// Talks to Ollama on a thread of its own, so the window never waits for the network. One per
/// server for the whole run: a reopened settings window finds a download still going.
#[derive(Clone)]
pub struct Ollama {
    pub status: Arc<Mutex<Status>>,
    tx: std::sync::mpsc::Sender<Op>,
    changed: Arc<Mutex<Option<Changed>>>,
}

type Changed = Box<dyn Fn() + Send>;

enum Op {
    Refresh,
    Pull(String),
}

impl Ollama {
    /// The helper for the server at `root`, started on first use; asks it what is installed.
    pub fn shared(root: &str) -> Self {
        static ALL: std::sync::OnceLock<Mutex<std::collections::HashMap<String, Ollama>>> =
            std::sync::OnceLock::new();
        let mut all = ALL.get_or_init(Mutex::default).lock().expect("ollama registry lock");
        let me = all.entry(root.to_owned()).or_insert_with(|| Self::start(root.to_owned())).clone();
        me.refresh();
        me
    }

    /// Called after every change of `status`, in place of the one before.
    pub fn on_change(&self, f: impl Fn() + Send + 'static) {
        *self.changed.lock().expect("ollama callback lock") = Some(Box::new(f));
    }

    fn start(root: String) -> Self {
        let status = Arc::new(Mutex::new(Status::default()));
        let changed: Arc<Mutex<Option<Changed>>> = Arc::default();
        let (tx, rx) = std::sync::mpsc::channel::<Op>();
        let (shared, notify) = (status.clone(), changed.clone());
        let _ = std::thread::Builder::new().name("lma-ollama".into()).spawn(move || {
            let Ok(rt) = tokio::runtime::Builder::new_current_thread().enable_all().build() else {
                return;
            };
            let client = reqwest::Client::builder()
                .connect_timeout(Duration::from_secs(5))
                .build()
                .unwrap_or_default();
            let set = |f: &dyn Fn(&mut Status)| {
                f(&mut shared.lock().expect("ollama status lock"));
                if let Some(changed) = notify.lock().expect("ollama callback lock").as_ref() {
                    changed();
                }
            };
            let list = || {
                let names = rt.block_on(installed(&client, &root))?;
                let sees = rt.block_on(seeing(&client, &root, &names));
                anyhow::Ok((names, sees))
            };
            while let Ok(op) = rx.recv() {
                match op {
                    Op::Refresh => {
                        let got = list();
                        set(&|s| match &got {
                            Ok((names, sees)) => {
                                s.up = Some(true);
                                s.installed.clone_from(names);
                                s.sees.clone_from(sees);
                            }
                            Err(_) => s.up = Some(false),
                        });
                    }
                    Op::Pull(name) => {
                        if shared.lock().expect("ollama status lock").pulling.is_some() {
                            continue;
                        }
                        set(&|s| {
                            s.pulling = Some((name.clone(), 0.0));
                            s.error = None;
                        });
                        let progress = |done: f32| set(&|s| s.pulling = Some((name.clone(), done)));
                        let result = rt.block_on(pull(&client, &root, &name, progress));
                        // The list is new before the pull shows as over, so the window sees
                        // the model installed, and whether it takes images, in one change.
                        let got = list();
                        set(&|s| {
                            s.pulling = None;
                            s.error = result.as_ref().err().map(|e| format!("{name}: {e:#}"));
                            if let Ok((names, sees)) = &got {
                                s.up = Some(true);
                                s.installed.clone_from(names);
                                s.sees.clone_from(sees);
                            }
                        });
                    }
                }
            }
        });
        Self { status, tx, changed }
    }

    pub fn refresh(&self) {
        let _ = self.tx.send(Op::Refresh);
    }

    /// Ignored while another pull is going.
    pub fn pull(&self, name: &str) {
        let _ = self.tx.send(Op::Pull(name.to_owned()));
    }
}

async fn installed(client: &reqwest::Client, root: &str) -> anyhow::Result<Vec<String>> {
    let v: serde_json::Value = client
        .get(format!("{root}/api/tags"))
        .timeout(Duration::from_secs(3))
        .send()
        .await?
        .json()
        .await?;
    Ok(v["models"]
        .as_array()
        .map(|m| m.iter().filter_map(|m| m["name"].as_str().map(str::to_owned)).collect())
        .unwrap_or_default())
}

/// The installed models that take images, by their declared capabilities.
async fn seeing(client: &reqwest::Client, root: &str, names: &[String]) -> Vec<String> {
    let mut out = Vec::new();
    for name in names {
        let shown = client
            .post(format!("{root}/api/show"))
            .json(&serde_json::json!({ "model": name }))
            .timeout(Duration::from_secs(5))
            .send()
            .await;
        let Ok(resp) = shown else { continue };
        let Ok(v) = resp.json::<serde_json::Value>().await else { continue };
        if capable(&v, "vision") {
            out.push(name.clone());
        }
    }
    out
}

fn capable(show: &serde_json::Value, what: &str) -> bool {
    show["capabilities"].as_array().is_some_and(|c| c.iter().any(|c| c == what))
}

/// Pulls a model, reporting the share downloaded; Ollama streams one JSON object per line.
async fn pull(
    client: &reqwest::Client,
    root: &str,
    name: &str,
    progress: impl Fn(f32),
) -> anyhow::Result<()> {
    use futures_util::StreamExt;
    // A pull that stops moving for this long is taken as stuck.
    const STALL: Duration = Duration::from_secs(60);
    let resp = client
        .post(format!("{root}/api/pull"))
        .json(&serde_json::json!({ "model": name, "stream": true }))
        .send()
        .await?;
    let status = resp.status();
    if !status.is_success() {
        let body = tokio::time::timeout(STALL, resp.text()).await.ok().and_then(Result::ok);
        anyhow::bail!("HTTP {status}: {}", crate::llm::error_message(&body.unwrap_or_default()));
    }
    let mut body = resp.bytes_stream();
    let mut line = Vec::new();
    let check = |line: &[u8]| -> anyhow::Result<()> {
        let v: serde_json::Value = serde_json::from_slice(line).unwrap_or_default();
        if let Some(e) = v["error"].as_str() {
            anyhow::bail!("{e}");
        }
        if let (Some(done), Some(total)) = (v["completed"].as_f64(), v["total"].as_f64())
            && total > 0.0
        {
            progress((done / total) as f32);
        }
        Ok(())
    };
    loop {
        let chunk = tokio::time::timeout(STALL, body.next())
            .await
            .map_err(|_| anyhow::anyhow!("no progress for {} s", STALL.as_secs()))?;
        let Some(chunk) = chunk else { break };
        for b in chunk? {
            if b == b'\n' {
                check(&line)?;
                line.clear();
            } else {
                line.push(b);
            }
        }
    }
    if !line.is_empty() {
        check(&line)?;
    }
    Ok(())
}

/// Loads `model` into memory and keeps it there for `keep`; an empty prompt only loads.
///
/// # Errors
/// When the server does not answer or does not know the model.
pub async fn warm(root: &str, model: &str, keep: Duration) -> anyhow::Result<()> {
    let resp = reqwest::Client::new()
        .post(format!("{root}/api/generate"))
        .json(&serde_json::json!({ "model": model, "keep_alive": format!("{}s", keep.as_secs()) }))
        .timeout(Duration::from_secs(120))
        .send()
        .await?;
    anyhow::ensure!(resp.status().is_success(), "HTTP {}", resp.status());
    Ok(())
}

/// The longest answer a local model is let give, in tokens; the prompt gets the rest.
pub const ANSWER_TOKENS: u32 = 512;

/// The window Ollama gives a model unless its server is told otherwise.
pub const DEFAULT_WINDOW: usize = 4096;

/// The window in tokens `model` was loaded with, while it is loaded.
pub async fn window(root: &str, model: &str) -> Option<usize> {
    #[derive(serde::Deserialize)]
    struct Ps {
        models: Vec<Loaded>,
    }
    #[derive(serde::Deserialize)]
    struct Loaded {
        name: String,
        context_length: Option<usize>,
    }
    let ps: Ps = reqwest::Client::new()
        .get(format!("{root}/api/ps"))
        .timeout(Duration::from_secs(5))
        .send()
        .await
        .ok()?
        .json()
        .await
        .ok()?;
    ps.models.into_iter().find(|m| m.name == model)?.context_length.filter(|&n| n > 0)
}

/// The window LMA's own request would load `model` with: its Modelfile's `num_ctx`, else
/// Ollama's default.
pub async fn configured_window(root: &str, model: &str) -> usize {
    let shown: Option<serde_json::Value> = async {
        reqwest::Client::new()
            .post(format!("{root}/api/show"))
            .json(&serde_json::json!({ "model": model }))
            .timeout(Duration::from_secs(5))
            .send()
            .await
            .ok()?
            .json()
            .await
            .ok()
    }
    .await;
    shown
        .as_ref()
        .and_then(|v| v["parameters"].as_str())
        .and_then(num_ctx)
        .unwrap_or(DEFAULT_WINDOW)
}

/// `num_ctx` from the parameters `/api/show` lists, one "name value" a line.
fn num_ctx(parameters: &str) -> Option<usize> {
    parameters.lines().find_map(|l| {
        let mut words = l.split_whitespace();
        (words.next() == Some("num_ctx")).then(|| words.next()?.parse().ok()).flatten()
    })
}

/// Takes `model` out of memory now.
///
/// # Errors
/// When the server does not answer.
pub async fn unload(root: &str, model: &str) -> anyhow::Result<()> {
    reqwest::Client::new()
        .post(format!("{root}/api/generate"))
        .json(&serde_json::json!({ "model": model, "keep_alive": 0 }))
        .timeout(Duration::from_secs(5))
        .send()
        .await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn provider(base: Option<&str>) -> crate::llm::ProviderConfig {
        let mut text = "name = \"x\"\nkind = \"openai\"\nmodel = \"m\"\n".to_owned();
        if let Some(b) = base {
            text.push_str(&format!("base_url = \"{b}\"\n"));
        }
        toml::from_str(&text).unwrap()
    }

    #[test]
    fn an_ollama_provider_is_known_by_its_port_and_its_api_root_found() {
        let p = provider(Some("http://127.0.0.1:11434/v1"));
        assert!(is_ollama(&p));
        assert_eq!(api_root(&p).as_deref(), Some("http://127.0.0.1:11434"));
        assert!(is_ollama(&provider(Some("http://localhost:11434/v1/"))));
        assert!(!is_ollama(&provider(Some("https://api.deepseek.com"))));
        assert!(!is_ollama(&provider(None)));
        let named = |base: &str| {
            let mut p = provider(Some(base));
            p.name = "ollama".into();
            p
        };
        assert!(is_ollama(&named("http://127.0.0.1:8080/v1")), "OLLAMA_HOST on another port");
        assert!(!is_ollama(&named("https://api.example.com")));
    }

    #[test]
    fn the_catalog_has_each_model_once_and_the_default_in_it() {
        let mut names: Vec<_> = CATALOG.iter().map(|k| k.name).collect();
        names.sort_unstable();
        names.dedup();
        assert_eq!(names.len(), CATALOG.len());
        let default = crate::config::Config::default();
        let ollama = default.llm.providers.iter().find(|p| is_ollama(p));
        if let Some(p) = ollama {
            assert!(known(&p.model).is_some(), "{}", p.model);
        }
    }

    #[test]
    fn vision_comes_from_the_declared_capabilities() {
        let v = serde_json::json!({"capabilities": ["completion", "vision"]});
        assert!(capable(&v, "vision"));
        assert!(!capable(&serde_json::json!({"capabilities": ["completion"]}), "vision"));
        assert!(!capable(&serde_json::json!({}), "vision"));
    }

    /// An Ollama stand-in that streams a pull and lists one model.
    async fn fake_ollama() -> String {
        use axum::routing::{get, post};
        let app = axum::Router::new()
            .route(
                "/api/pull",
                post(|body: String| async move {
                    use axum::http::StatusCode;
                    if body.contains("missing") {
                        let e = r#"{"error":"pull model manifest: file does not exist"}"#;
                        return (StatusCode::NOT_FOUND, e);
                    }
                    if body.contains("tail") {
                        return (
                            StatusCode::OK,
                            "{\"status\":\"pulling\"}\n{\"error\":\"disk full\"}",
                        );
                    }
                    (
                        StatusCode::OK,
                        "{\"status\":\"pulling\",\"completed\":50,\"total\":100}\n\
                         {\"status\":\"pulling\",\"completed\":100,\"total\":100}\n\
                         {\"status\":\"success\"}\n",
                    )
                }),
            )
            .route("/api/tags", get(|| async { r#"{"models":[{"name":"gemma3:4b"}]}"# }))
            .route(
                "/api/show",
                post(|body: String| async move {
                    if body.contains("big:14b") {
                        r#"{"parameters":"num_ctx 32768\nstop \"x\""}"#
                    } else {
                        r#"{"capabilities":["completion","vision"]}"#
                    }
                }),
            )
            .route(
                "/api/ps",
                get(|| async {
                    r#"{"models":[{"name":"qwen2.5:3b","context_length":8192},
                       {"name":"gemma3:4b","context_length":0},{"name":"old:1b"}]}"#
                }),
            );
        let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = l.local_addr().unwrap();
        tokio::spawn(async move { axum::serve(l, app).await.unwrap() });
        format!("http://{addr}")
    }

    #[test]
    fn a_modelfile_can_set_the_window() {
        assert_eq!(
            num_ctx("stop \"<end>\"\nnum_ctx                        16384\ntop_k 40"),
            Some(16384)
        );
        assert_eq!(num_ctx("stop \"<end>\"\ntemperature 1"), None);
        assert_eq!(num_ctx("num_ctx lots"), None);
        assert_eq!(num_ctx(""), None);
    }

    #[tokio::test]
    async fn a_model_not_kept_loaded_is_counted_with_its_modelfiles_window() {
        let root = fake_ollama().await;
        assert_eq!(configured_window(&root, "big:14b").await, 32768, "set in its Modelfile");
        let loaded_elsewhere = configured_window(&root, "qwen2.5:3b").await;
        assert_eq!(loaded_elsewhere, DEFAULT_WINDOW, "not another client's window from /api/ps");
        assert_eq!(configured_window("http://127.0.0.1:9", "x").await, DEFAULT_WINDOW, "no server");
    }

    #[tokio::test]
    async fn the_window_is_the_loaded_models_own() {
        let root = fake_ollama().await;
        assert_eq!(window(&root, "qwen2.5:3b").await, Some(8192));
        assert_eq!(window(&root, "qwen2.5:1.5b").await, None, "not loaded");
        assert_eq!(window(&root, "gemma3:4b").await, None, "zero is no answer");
        assert_eq!(window(&root, "old:1b").await, None, "an Ollama without the field");
        assert_eq!(window("http://127.0.0.1:9", "qwen2.5:3b").await, None, "no server");
    }

    #[tokio::test]
    async fn a_pull_reports_progress_and_the_model_then_shows_as_installed() {
        let root = fake_ollama().await;
        let seen = Arc::new(Mutex::new(Vec::new()));
        let s = seen.clone();
        pull(&reqwest::Client::new(), &root, "gemma3:4b", move |p| s.lock().unwrap().push(p))
            .await
            .unwrap();
        assert_eq!(*seen.lock().unwrap(), [0.5, 1.0]);
        let ollama = Ollama::start(root.clone());
        ollama.pull("gemma3:4b");
        for _ in 0..200 {
            let st = ollama.status.lock().unwrap().clone();
            if st.pulling.is_none() && !st.sees.is_empty() {
                assert_eq!(st.installed, ["gemma3:4b"]);
                assert_eq!(st.sees, ["gemma3:4b"]);
                assert_eq!(st.up, Some(true));
                return;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        panic!("{:?}", ollama.status.lock().unwrap());
    }

    #[tokio::test]
    async fn a_failed_pull_says_why() {
        let root = fake_ollama().await;
        let c = reqwest::Client::new();
        let e = pull(&c, &root, "missing:1b", |_| {}).await.unwrap_err().to_string();
        assert!(e.contains("404") && e.contains("file does not exist"), "{e}");
        let e = pull(&c, &root, "tail:1b", |_| {}).await.unwrap_err().to_string();
        assert_eq!(e, "disk full", "an error on the last line, with no newline after it");
    }

    #[tokio::test]
    async fn a_server_that_is_down_shows_as_down() {
        let ollama = Ollama::start("http://127.0.0.1:9".into());
        ollama.refresh();
        for _ in 0..400 {
            if ollama.status.lock().unwrap().up.is_some() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        assert_eq!(ollama.status.lock().unwrap().up, Some(false));
    }
}
