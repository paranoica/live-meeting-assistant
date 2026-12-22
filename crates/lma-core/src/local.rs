use std::path::Path;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Known {
    pub name: &'static str,
    pub secs: f32,
    pub quality: u8,

    pub images: bool,
    pub size_gb: f32,
}

pub const CATALOG: &[Known] = &[
    Known { name: "gemma3:4b", secs: 3.0, quality: 75, images: true, size_gb: 3.3 },
    Known { name: "qwen2.5:3b", secs: 1.5, quality: 60, images: false, size_gb: 1.9 },
    Known { name: "qwen2.5:1.5b", secs: 1.5, quality: 35, images: false, size_gb: 1.0 },
    Known { name: "qwen3-vl:4b-instruct", secs: 3.0, quality: 90, images: true, size_gb: 3.3 },
];

pub fn known(name: &str) -> Option<&'static Known> {
    CATALOG.iter().find(|k| k.name == name)
}

pub fn is_ollama(p: &crate::llm::ProviderConfig) -> bool {
    let Some(url) = p.base_url.as_deref().map(|u| u.trim_end_matches('/')) else { return false };
    p.kind == crate::llm::Kind::Openai
        && url.ends_with("/v1")
        && (url.ends_with(":11434/v1") || p.name == "ollama")
}

pub fn api_root(p: &crate::llm::ProviderConfig) -> Option<String> {
    let base = p.base_url.as_deref()?.trim_end_matches('/');
    Some(base.strip_suffix("/v1")?.to_owned())
}

pub fn embed_root(providers: &[crate::llm::ProviderConfig]) -> Option<String> {
    providers.iter().find(|p| p.enabled && is_ollama(p)).and_then(api_root)
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Status {
    pub up: Option<bool>,
    pub installed: Vec<String>,

    pub pulling: Option<(String, f32)>,
    pub error: Option<String>,

    pub sees: Vec<String>,
    pub thinks: Vec<String>,
}

#[derive(Clone)]
pub struct Ollama {
    pub status: Arc<Mutex<Status>>,
    tx: std::sync::mpsc::Sender<Op>,
    changed: Arc<Mutex<Option<Changed>>>,
    queued: Arc<std::sync::atomic::AtomicUsize>,
}

type Changed = Box<dyn Fn() + Send>;

fn registry() -> &'static Mutex<std::collections::HashMap<String, Ollama>> {
    static ALL: OnceLock<Mutex<std::collections::HashMap<String, Ollama>>> = OnceLock::new();
    ALL.get_or_init(Mutex::default)
}

fn downloading() -> bool {
    let all = registry().lock().expect("ollama registry lock");
    all.values().any(|o| {
        o.queued.load(std::sync::atomic::Ordering::SeqCst) > 0
            || o.status.lock().expect("ollama status lock").pulling.is_some()
    })
}

enum Op {
    Refresh,
    Pull(String),
}

impl Ollama {
    pub fn shared(root: &str) -> Self {
        let mut all = registry().lock().expect("ollama registry lock");
        let me = all.entry(root.to_owned()).or_insert_with(|| Self::start(root.to_owned())).clone();
        me.refresh();
        me
    }

    pub fn on_change(&self, f: impl Fn() + Send + 'static) {
        *self.changed.lock().expect("ollama callback lock") = Some(Box::new(f));
    }

    fn start(root: String) -> Self {
        let status = Arc::new(Mutex::new(Status::default()));
        let changed: Arc<Mutex<Option<Changed>>> = Arc::default();
        let (tx, rx) = std::sync::mpsc::channel::<Op>();
        let queued = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let (shared, notify, waiting) = (status.clone(), changed.clone(), queued.clone());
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
                let (sees, thinks) = rt.block_on(abilities(&client, &root, &names));
                anyhow::Ok((names, sees, thinks))
            };
            while let Ok(op) = rx.recv() {
                match op {
                    Op::Refresh => {
                        let got = list();
                        set(&|s| match &got {
                            Ok((names, sees, thinks)) => {
                                s.up = Some(true);
                                s.installed.clone_from(names);
                                s.sees.clone_from(sees);
                                s.thinks.clone_from(thinks);
                            }
                            Err(_) => s.up = Some(false),
                        });
                    }
                    Op::Pull(name) => {
                        let _taken = Taken(&waiting);
                        if shared.lock().expect("ollama status lock").pulling.is_some() {
                            continue;
                        }
                        set(&|s| {
                            s.pulling = Some((name.clone(), 0.0));
                            s.error = None;
                        });
                        let progress = |done: f32| set(&|s| s.pulling = Some((name.clone(), done)));
                        let result = rt.block_on(pull(&client, &root, &name, progress));

                        let got = list();
                        set(&|s| {
                            s.pulling = None;
                            s.error = result.as_ref().err().map(|e| format!("{name}: {e:#}"));
                            if let Ok((names, sees, thinks)) = &got {
                                s.up = Some(true);
                                s.installed.clone_from(names);
                                s.sees.clone_from(sees);
                                s.thinks.clone_from(thinks);
                            }
                        });
                    }
                }
            }
        });
        Self { status, tx, changed, queued }
    }

    pub fn refresh(&self) {
        let _ = self.tx.send(Op::Refresh);
    }

    pub fn pull(&self, name: &str) {
        self.queued.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        if self.tx.send(Op::Pull(name.to_owned())).is_err() {
            self.queued.fetch_sub(1, std::sync::atomic::Ordering::SeqCst);
        }
    }
}

struct Taken<'a>(&'a std::sync::atomic::AtomicUsize);

impl Drop for Taken<'_> {
    fn drop(&mut self) {
        self.0.fetch_sub(1, std::sync::atomic::Ordering::SeqCst);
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

async fn abilities(
    client: &reqwest::Client,
    root: &str,
    names: &[String],
) -> (Vec<String>, Vec<String>) {
    let (mut sees, mut thinks) = (Vec::new(), Vec::new());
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
            sees.push(name.clone());
        }
        if capable(&v, "thinking") {
            thinks.push(name.clone());
        }
    }
    (sees, thinks)
}

fn capable(show: &serde_json::Value, what: &str) -> bool {
    show["capabilities"].as_array().is_some_and(|c| c.iter().any(|c| c == what))
}

async fn pull(
    client: &reqwest::Client,
    root: &str,
    name: &str,
    progress: impl Fn(f32),
) -> anyhow::Result<()> {
    use futures_util::StreamExt;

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

pub const WARM_KEEP_ALIVE: &str = "10m";

pub async fn warm(root: &str, model: &str) -> anyhow::Result<()> {
    let resp = reqwest::Client::new()
        .post(format!("{root}/api/generate"))
        .json(&serde_json::json!({ "model": model, "keep_alive": WARM_KEEP_ALIVE }))
        .timeout(Duration::from_secs(120))
        .send()
        .await?;
    anyhow::ensure!(resp.status().is_success(), "HTTP {}", resp.status());
    Ok(())
}

pub const ANSWER_TOKENS: u32 = 512;

pub const DEFAULT_WINDOW: usize = 4096;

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

fn num_ctx(parameters: &str) -> Option<usize> {
    parameters.lines().find_map(|l| {
        let mut words = l.split_whitespace();
        (words.next() == Some("num_ctx")).then(|| words.next()?.parse().ok()).flatten()
    })
}

struct Served(std::process::Child);

impl Drop for Served {
    fn drop(&mut self) {
        #[cfg(unix)]
        unsafe {
            libc::kill(self.0.id() as libc::pid_t, libc::SIGTERM);
        }
        #[cfg(not(unix))]
        let _ = self.0.kill();
        for _ in 0..50 {
            if matches!(self.0.try_wait(), Ok(Some(_))) {
                return;
            }
            std::thread::sleep(Duration::from_millis(100));
        }
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

enum Request {
    Ensure(String, u64, tokio::sync::oneshot::Sender<anyhow::Result<bool>>),
    Stop(Option<std::sync::mpsc::Sender<()>>),
}

#[derive(Clone)]
pub struct Server {
    tx: std::sync::mpsc::Sender<Request>,
    epoch: std::sync::Arc<std::sync::atomic::AtomicU64>,
}

impl Server {
    pub fn start() -> Self {
        Self::start_with(None)
    }

    pub(crate) fn start_with(exe: Option<std::path::PathBuf>) -> Self {
        let (tx, rx) = std::sync::mpsc::channel::<Request>();
        let epoch = std::sync::Arc::new(std::sync::atomic::AtomicU64::new(0));
        let current = epoch.clone();
        let spawned = std::thread::Builder::new().name("lma-ollama".into()).spawn(move || {
            let Ok(rt) = tokio::runtime::Builder::new_current_thread().enable_all().build() else {
                return;
            };
            let mut own: Option<(String, Served)> = None;
            let mut releasing = false;
            loop {
                let next = if releasing {
                    rx.recv_timeout(Duration::from_millis(500))
                } else {
                    rx.recv().map_err(|_| std::sync::mpsc::RecvTimeoutError::Disconnected)
                };
                match next {
                    Ok(Request::Ensure(_, lease, reply))
                        if lease < current.load(std::sync::atomic::Ordering::SeqCst) =>
                    {
                        let _ = reply.send(Err(anyhow::anyhow!("the local server was released")));
                    }
                    Ok(Request::Ensure(root, _, reply)) => {
                        releasing = false;
                        let _ = reply.send(rt.block_on(keep_up(&mut own, &root, exe.as_deref())));
                    }
                    Ok(Request::Stop(None)) => releasing = true,
                    Ok(Request::Stop(Some(done))) => {
                        releasing = false;
                        own = None;
                        let _ = done.send(());
                    }
                    Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {}
                    Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => break,
                }
                if releasing && !(own.is_some() && downloading()) {
                    releasing = false;
                    own = None;
                }
            }
        });
        if let Err(e) = spawned {
            tracing::warn!("no thread for the local server: {e}");
        }
        Self { tx, epoch }
    }

    pub fn lease(&self) -> u64 {
        self.epoch.load(std::sync::atomic::Ordering::SeqCst)
    }

    pub async fn ensure(&self, root: &str) -> anyhow::Result<bool> {
        self.ensure_leased(self.lease(), root).await
    }

    pub async fn ensure_leased(&self, lease: u64, root: &str) -> anyhow::Result<bool> {
        let (reply, answer) = tokio::sync::oneshot::channel();
        self.tx
            .send(Request::Ensure(root.to_owned(), lease, reply))
            .map_err(|_| anyhow::anyhow!("the local server's thread is gone"))?;
        answer.await.map_err(|_| anyhow::anyhow!("the local server's thread is gone"))?
    }

    pub fn release(&self) {
        self.epoch.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        let _ = self.tx.send(Request::Stop(None));
    }

    pub fn stop(&self) {
        let (done, wait) = std::sync::mpsc::channel();
        if self.tx.send(Request::Stop(Some(done))).is_ok() {
            let _ = wait.recv_timeout(Duration::from_secs(8));
        }
    }
}

async fn keep_up(
    own: &mut Option<(String, Served)>,
    root: &str,
    exe: Option<&Path>,
) -> anyhow::Result<bool> {
    if own.as_mut().is_some_and(|(r, s)| r != root || matches!(s.0.try_wait(), Ok(Some(_)))) {
        *own = None;
    }
    if answers(root).await {
        return Ok(false);
    }
    *own = None;
    local_addr(root).ok_or_else(|| {
        anyhow::anyhow!("Ollama at {root} does not answer and is not on this computer")
    })?;
    let exe = match exe {
        Some(e) => e.to_path_buf(),
        None => find_ollama().ok_or_else(|| {
            anyhow::anyhow!("Ollama does not answer at {root} and is not installed (no `ollama`)")
        })?,
    };
    let served = start_at(root, &exe, Duration::from_secs(15)).await?;
    *own = Some((root.to_owned(), served));
    Ok(true)
}

pub(crate) fn ollama_log_in(paths: &lma_platform::paths::Paths) -> std::path::PathBuf {
    paths
        .state_home()
        .unwrap_or_else(std::env::temp_dir)
        .join(crate::config::BRAND)
        .join("ollama.log")
}

async fn start_at(root: &str, exe: &Path, limit: Duration) -> anyhow::Result<Served> {
    let addr = local_addr(root).ok_or_else(|| {
        anyhow::anyhow!("Ollama at {root} does not answer and is not on this computer")
    })?;
    let log = ollama_log_in(&lma_platform::paths::Paths::current());
    if let Some(dir) = log.parent() {
        let _ = std::fs::create_dir_all(dir);
    }

    let big = std::fs::metadata(&log).is_ok_and(|m| m.len() > 5 << 20);
    let out = std::fs::OpenOptions::new()
        .create(true)
        .append(!big)
        .write(true)
        .truncate(big)
        .open(&log)?;
    let mut cmd = std::process::Command::new(exe);
    cmd.arg("serve")
        .env("OLLAMA_HOST", format!("http://{addr}"))
        .env("OLLAMA_KEEP_ALIVE", "-1")
        .stdin(std::process::Stdio::null())
        .stdout(out.try_clone()?)
        .stderr(out);
    let mut served = Served(lma_platform::process::spawn_tied(
        &mut cmd,
        lma_platform::process::OnParentDeath::Term,
    )?);
    let began = std::time::Instant::now();
    while began.elapsed() < limit {
        tokio::time::sleep(Duration::from_millis(250)).await;
        if let Ok(Some(status)) = served.0.try_wait() {
            anyhow::bail!("ollama serve ended ({status}); see {}", log.display());
        }
        if answers(root).await {
            return Ok(served);
        }
    }
    anyhow::bail!("ollama serve did not answer in {} s; see {}", limit.as_secs(), log.display())
}

async fn answers(root: &str) -> bool {
    let sent = reqwest::Client::new()
        .get(format!("{root}/api/version"))
        .timeout(Duration::from_secs(2))
        .send()
        .await;
    sent.is_ok_and(|r| r.status().is_success())
}

fn local_addr(root: &str) -> Option<String> {
    let rest = root.strip_prefix("http://")?;
    let addr = rest.split('/').next()?;
    let host = match addr.strip_prefix('[') {
        Some(v6) => &addr[..v6.find(']')? + 2],
        None => addr.rsplit_once(':').map_or(addr, |(h, _)| h),
    };
    matches!(host, "127.0.0.1" | "localhost" | "[::1]").then(|| addr.to_owned())
}

pub(crate) fn find_ollama() -> Option<std::path::PathBuf> {
    let mut path: Vec<std::path::PathBuf> =
        std::env::var_os("PATH").map(|p| std::env::split_paths(&p).collect()).unwrap_or_default();
    if cfg!(target_os = "macos") {
        path.extend(
            ["/opt/homebrew/bin", "/Applications/Ollama.app/Contents/Resources"]
                .map(std::path::PathBuf::from),
        );
    }
    let places = ollama_places(
        path,
        lma_platform::paths::Paths::current().user_bin(),
        std::env::var_os("LOCALAPPDATA").map(std::path::PathBuf::from),
        cfg!(windows),
    );
    places.into_iter().find(|p| p.is_file())
}

fn ollama_places(
    path: Vec<std::path::PathBuf>,
    user_bin: Option<std::path::PathBuf>,
    local_app_data: Option<std::path::PathBuf>,
    windows: bool,
) -> Vec<std::path::PathBuf> {
    let mut dirs = path;
    if windows {
        dirs.extend(local_app_data.map(|d| d.join("Programs").join("Ollama")));
        return dirs.into_iter().map(|d| d.join("ollama.exe")).collect();
    }
    dirs.extend(user_bin);
    dirs.extend(["/usr/local/bin", "/usr/bin"].map(std::path::PathBuf::from));
    dirs.into_iter().map(|d| d.join("ollama")).collect()
}

pub async fn unload(root: &str, model: &str) -> anyhow::Result<()> {
    reqwest::Client::new()
        .post(format!("{root}/api/generate"))
        .json(&serde_json::json!({ "model": model, "keep_alive": 0 }))
        .timeout(Duration::from_secs(5))
        .send()
        .await?;
    Ok(())
}

static EXIT_TARGETS: OnceLock<Vec<(String, String)>> = OnceLock::new();

pub fn set_exit_targets(targets: Vec<(String, String)>) {
    let _ = EXIT_TARGETS.set(targets);
}

pub fn unload_all_blocking() {
    let Some(targets) = EXIT_TARGETS.get() else { return };
    if targets.is_empty() {
        return;
    }
    let run = || {
        let Ok(rt) = tokio::runtime::Builder::new_current_thread().enable_all().build() else {
            return;
        };
        rt.block_on(async {
            for (root, model) in targets {
                let _ = tokio::time::timeout(Duration::from_secs(2), unload(root, model)).await;
            }
        });
    };
    if tokio::runtime::Handle::try_current().is_ok() {
        std::thread::scope(|s| {
            s.spawn(run);
        });
    } else {
        run();
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use std::path::PathBuf;

    #[test]
    fn documents_are_embedded_only_by_an_ollama_that_is_on() {
        let p = |name: &str, host: &str, enabled: bool| -> crate::llm::ProviderConfig {
            serde_json::from_value(serde_json::json!({
                "name": name, "kind": "openai", "model": "m", "enabled": enabled,
                "base_url": format!("http://{host}/v1"),
            }))
            .unwrap()
        };
        let far = p("far", "10.0.0.9:11434", false);
        let near = p("near", "127.0.0.1:11434", true);
        let cloud = p("cloud", "api.example.com", true);
        assert_eq!(embed_root(&[far.clone(), cloud.clone()]), None);
        let root = embed_root(&[cloud, far, near]);
        assert_eq!(root.as_deref(), Some("http://127.0.0.1:11434"));
    }

    #[test]
    fn on_windows_ollama_is_looked_for_as_an_exe_on_path_and_where_its_installer_puts_it() {
        let path = vec![PathBuf::from("winbin")];
        let places = ollama_places(path, None, Some(PathBuf::from("appdata")), true);
        assert_eq!(
            places,
            vec![
                PathBuf::from("winbin/ollama.exe"),
                PathBuf::from("appdata/Programs/Ollama/ollama.exe"),
            ]
        );
    }

    #[test]
    fn on_linux_ollama_is_looked_for_on_path_in_the_user_bin_and_the_system_bins() {
        let path = vec![PathBuf::from("/opt/x")];
        let places = ollama_places(
            path,
            Some(PathBuf::from("/h/.local/bin")),
            Some("appdata".into()),
            false,
        );
        assert_eq!(
            places,
            ["/opt/x/ollama", "/h/.local/bin/ollama", "/usr/local/bin/ollama", "/usr/bin/ollama"]
                .map(PathBuf::from)
                .to_vec()
        );
    }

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
            .route("/api/version", get(|| async { r#"{"version":"0.0.0"}"# }))
            .route("/api/tags", get(|| async { r#"{"models":[{"name":"gemma3:4b"}]}"# }))
            .route(
                "/api/show",
                post(|body: String| async move {
                    if body.contains("big:14b") {
                        r#"{"parameters":"num_ctx 32768\nstop \"x\""}"#
                    } else if body.contains("qwen3:4b") {
                        r#"{"capabilities":["completion","thinking"]}"#
                    } else if body.contains("broken") {
                        "not json"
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
    fn a_server_is_started_only_on_this_computer() {
        assert_eq!(local_addr("http://127.0.0.1:11434"), Some("127.0.0.1:11434".into()));
        assert_eq!(local_addr("http://localhost:11500"), Some("localhost:11500".into()));
        assert_eq!(local_addr("http://[::1]:11434"), Some("[::1]:11434".into()));
        assert_eq!(local_addr("http://[::1]"), Some("[::1]".into()));
        assert_eq!(local_addr("http://localhost"), Some("localhost".into()));
        assert_eq!(local_addr("http://192.168.1.5:11434"), None, "another machine");
        assert_eq!(local_addr("https://ollama.example.com"), None);
        assert_eq!(local_addr("http://127.0.0.1.evil.com:11434"), None);
    }

    #[tokio::test]
    async fn a_server_already_up_is_left_alone() {
        let root = fake_ollama().await;
        assert!(!Server::start().ensure(&root).await.unwrap());
        let e = Server::start().ensure("http://10.255.255.1:9").await.unwrap_err();
        assert!(format!("{e:#}").contains("not on this computer"), "{e:#}");
    }

    #[cfg(unix)]
    pub(crate) fn lives(pid: i32) -> bool {
        unsafe { libc::kill(pid, 0) == 0 }
    }

    #[cfg(unix)]
    pub(crate) fn fake_serve(dir: &Path) -> Option<(std::path::PathBuf, String)> {
        if std::process::Command::new("python3").arg("--version").output().is_err() {
            return None;
        }
        std::fs::create_dir_all(dir.join("api")).unwrap();
        std::fs::write(dir.join("api/version"), "{}").unwrap();
        let port = std::net::TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port();
        let exe = dir.join("ollama");
        std::fs::write(
            &exe,
            format!(
                "#!/bin/sh\necho $$ > {0}/pid\ncd {0} && exec python3 -m http.server {port} --bind 127.0.0.1\n",
                dir.display()
            ),
        )
        .unwrap();
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&exe, std::fs::Permissions::from_mode(0o755)).unwrap();
        Some((exe, format!("http://127.0.0.1:{port}")))
    }

    #[cfg(unix)]
    #[tokio::test(flavor = "multi_thread")]
    async fn a_release_waits_for_a_download_and_a_new_start_cancels_it() {
        let dir = std::env::temp_dir().join(format!("lma-pull-{}", std::process::id()));
        let Some((exe, root)) = fake_serve(&dir) else { return };
        let server = Server::start_with(Some(exe));
        assert!(server.ensure(&root).await.unwrap());
        let pid: i32 = std::fs::read_to_string(dir.join("pid")).unwrap().trim().parse().unwrap();
        let alive = || lives(pid);
        let gone_within = |ms: u64| {
            let alive = &alive;
            async move {
                for _ in 0..ms / 50 {
                    if !alive() {
                        return true;
                    }
                    tokio::time::sleep(Duration::from_millis(50)).await;
                }
                false
            }
        };
        let status = Ollama::shared(&root).status;
        status.lock().unwrap().pulling = Some(("gemma3:4b".into(), 0.4));

        server.release();
        assert!(!gone_within(1500).await, "a download in progress keeps the server");
        let again = server.ensure_leased(server.lease(), &root).await.unwrap();
        assert!(!again, "turned back on: the same server, not a second one");
        status.lock().unwrap().pulling = None;
        assert!(!gone_within(2500).await, "turned back on before the download ended: kept");

        status.lock().unwrap().pulling = Some(("gemma3:4b".into(), 0.9));
        server.release();
        assert!(!gone_within(1500).await);
        status.lock().unwrap().pulling = None;
        assert!(gone_within(3000).await, "stopped once the download is over");

        assert!(server.ensure(&root).await.unwrap());
        let pid: i32 = std::fs::read_to_string(dir.join("pid")).unwrap().trim().parse().unwrap();
        let alive = || lives(pid);
        let queued = Ollama::shared(&root).queued;
        queued.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        server.release();
        tokio::time::sleep(Duration::from_millis(1500)).await;
        assert!(alive(), "a download clicked but not yet started also keeps it");
        queued.fetch_sub(1, std::sync::atomic::Ordering::SeqCst);
        let mut gone = false;
        for _ in 0..60 {
            if !alive() {
                gone = true;
                break;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        assert!(gone);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[cfg(unix)]
    #[tokio::test(flavor = "multi_thread")]
    async fn the_server_lma_started_outlives_the_thread_that_asked_and_comes_back_when_it_dies() {
        let dir = std::env::temp_dir().join(format!("lma-keep-{}", std::process::id()));
        let Some((exe, root)) = fake_serve(&dir) else { return };
        let server = Server::start_with(Some(exe));

        let (s, r) = (server.clone(), root.clone());
        let started = std::thread::spawn(move || {
            let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
            rt.block_on(s.ensure(&r)).unwrap()
        })
        .join()
        .unwrap();
        assert!(started);
        tokio::time::sleep(Duration::from_millis(500)).await;
        assert!(answers(&root).await, "still up after the asking thread ended");
        assert!(!server.ensure(&root).await.unwrap(), "up already: not started twice");
        let pid: i32 = std::fs::read_to_string(dir.join("pid")).unwrap().trim().parse().unwrap();
        unsafe { libc::kill(pid, libc::SIGKILL) };
        tokio::time::sleep(Duration::from_millis(300)).await;
        assert!(server.ensure(&root).await.unwrap(), "started again after it died");
        let pid: i32 = std::fs::read_to_string(dir.join("pid")).unwrap().trim().parse().unwrap();
        let s = server.clone();
        tokio::task::spawn_blocking(move || s.stop()).await.unwrap();
        assert!(!lives(pid), "stopped with LMA");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn a_start_that_never_answers_gives_up_and_leaves_nothing() {
        let dir = std::env::temp_dir().join(format!("lma-quiet-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let exe = dir.join("ollama");
        std::fs::write(&exe, "#!/bin/sh\nexec sleep 30\n").unwrap();
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&exe, std::fs::Permissions::from_mode(0o755)).unwrap();
        let port = std::net::TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port();
        let e = start_at(&format!("http://127.0.0.1:{port}"), &exe, Duration::from_millis(600))
            .await
            .err()
            .unwrap();
        assert!(format!("{e:#}").contains("did not answer"), "{e:#}");
        let quick = dir.join("quick");
        std::fs::write(&quick, "#!/bin/sh\nexit 3\n").unwrap();
        std::fs::set_permissions(&quick, std::fs::Permissions::from_mode(0o755)).unwrap();
        let e = start_at(&format!("http://127.0.0.1:{port}"), &quick, Duration::from_secs(5))
            .await
            .err()
            .unwrap();
        assert!(format!("{e:#}").contains("ended (exit status: 3)"), "{e:#}");
        let _ = std::fs::remove_dir_all(&dir);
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
    async fn vision_and_thinking_come_from_what_each_model_declares() {
        let root = fake_ollama().await;
        let names: Vec<String> =
            ["gemma3:4b", "qwen3:4b", "broken:1b"].iter().map(|n| (*n).to_owned()).collect();
        let (sees, thinks) = abilities(&reqwest::Client::new(), &root, &names).await;
        assert_eq!(sees, ["gemma3:4b"]);
        assert_eq!(thinks, ["qwen3:4b"]);
        let (sees, thinks) = abilities(&reqwest::Client::new(), &root, &[]).await;
        assert!(sees.is_empty() && thinks.is_empty());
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
