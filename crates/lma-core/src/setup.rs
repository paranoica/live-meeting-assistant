//! Getting a new computer ready: the speech models downloaded into the models directory, and
//! the rest of what LMA leans on checked. Every step stands alone: one that fails says why and
//! the others go on, and LMA runs with whatever is there.

use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::Duration;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    File,
    /// A `.tar.bz2` holding a folder of the model's name.
    TarBz2,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Need {
    /// Without it there is no speech recognition of that kind.
    Required,
    /// It makes things better: language detection, phrase cutting, voices.
    Recommended,
}

pub struct Model {
    /// The file or folder name in the models directory.
    pub name: &'static str,
    pub what_ru: &'static str,
    pub what_en: &'static str,
    pub url: &'static str,
    /// The download's size in bytes.
    pub bytes: u64,
    /// SHA-256 of a single file; archives are checked by size and by what they hold.
    pub sha256: Option<&'static str>,
    pub kind: Kind,
    pub need: Need,
}

pub const MODELS: &[Model] = &[
    Model {
        name: "ggml-large-v3-turbo-q5_0.bin",
        what_ru: "Whisper large-v3-turbo — точный текст (видеокарта)",
        what_en: "Whisper large-v3-turbo: the accurate text (GPU)",
        url: "https://huggingface.co/ggerganov/whisper.cpp/resolve/main/ggml-large-v3-turbo-q5_0.bin",
        bytes: 574_041_195,
        sha256: Some("394221709cd5ad1f40c46e6031ca61bce88931e6e088c188294c6d5a55ffa7e2"),
        kind: Kind::File,
        need: Need::Required,
    },
    Model {
        name: "sherpa-onnx-nemo-parakeet-tdt-0.6b-v3-int8",
        what_ru: "Parakeet v3 — быстрый черновик (процессор)",
        what_en: "Parakeet v3: the quick draft (CPU)",
        url: "https://github.com/k2-fsa/sherpa-onnx/releases/download/asr-models/sherpa-onnx-nemo-parakeet-tdt-0.6b-v3-int8.tar.bz2",
        bytes: 487_170_055,
        sha256: None,
        kind: Kind::TarBz2,
        need: Need::Required,
    },
    Model {
        name: "silero_vad.onnx",
        what_ru: "Silero VAD — нарезка речи на фразы",
        what_en: "Silero VAD: cutting speech into phrases",
        url: "https://github.com/k2-fsa/sherpa-onnx/releases/download/asr-models/silero_vad.onnx",
        bytes: 643_854,
        sha256: Some("9e2449e1087496d8d4caba907f23e0bd3f78d91fa552479bb9c23ac09cbb1fd6"),
        kind: Kind::File,
        need: Need::Recommended,
    },
    Model {
        name: "ggml-small-q5_1.bin",
        what_ru: "Whisper small — быстро узнаёт язык фразы",
        what_en: "Whisper small: tells a phrase's language quickly",
        url: "https://huggingface.co/ggerganov/whisper.cpp/resolve/main/ggml-small-q5_1.bin",
        bytes: 190_085_487,
        sha256: Some("ae85e4a935d7a567bd102fe55afc16bb595bdb618e11b2fc7591bc08120411bb"),
        kind: Kind::File,
        need: Need::Recommended,
    },
    Model {
        name: "nemo_en_titanet_small.onnx",
        what_ru: "TitaNet — различает голоса собеседников",
        what_en: "TitaNet: tells the other side's voices apart",
        url: "https://github.com/k2-fsa/sherpa-onnx/releases/download/speaker-recongition-models/nemo_en_titanet_small.onnx",
        bytes: 40_257_283,
        sha256: Some("ad4a1802485d8b34c722d2a9d04249662f2ece5d28a7a039063ca22f515a789e"),
        kind: Kind::File,
        need: Need::Recommended,
    },
];

pub fn models_dir() -> PathBuf {
    crate::config::Config::data_dir().join("models")
}

/// Whether `m` is in `dir` whole.
pub fn installed(dir: &Path, m: &Model) -> bool {
    let at = dir.join(m.name);
    match m.kind {
        Kind::File => std::fs::metadata(&at).is_ok_and(|f| f.len() == m.bytes),
        Kind::TarBz2 => {
            ["tokens.txt"].iter().all(|f| at.join(f).is_file())
                && ["encoder", "decoder", "joiner"].iter().all(|p| has_onnx(&at, p))
        }
    }
}

fn has_onnx(dir: &Path, prefix: &str) -> bool {
    std::fs::read_dir(dir).into_iter().flatten().flatten().any(|e| {
        let n = e.file_name().to_string_lossy().into_owned();
        n.starts_with(prefix) && n.ends_with(".onnx")
    })
}

/// The required models not in `dir`.
#[cfg(any(test, feature = "test-util"))]
pub fn missing_required(dir: &Path) -> Vec<&'static Model> {
    MODELS.iter().filter(|m| m.need == Need::Required && !installed(dir, m)).collect()
}

/// The speech models `cfg` runs on that are not where it looks for them, own paths included:
/// LMA opens Setup on a start with any.
pub fn missing_for(cfg: &crate::config::SttConfig) -> Vec<PathBuf> {
    let (fin, draft) = crate::stt::passes(cfg);
    [Some(fin), draft]
        .into_iter()
        .flatten()
        .filter(|c| c.engine != "placeholder")
        .map(|c| crate::stt::model_path(&c))
        .filter(|p| !p.exists())
        .collect()
}

/// Downloads `m` into `dir`, going on from a part left by a broken download, and checks it.
/// `progress` gets the bytes so far and the total.
///
/// # Errors
/// When the download fails, stalls for a minute, or what came is not the model.
pub async fn fetch(
    client: &reqwest::Client,
    dir: &Path,
    m: &Model,
    url: &str,
    mut progress: impl FnMut(u64, u64),
) -> anyhow::Result<()> {
    std::fs::create_dir_all(dir)?;
    let part = dir.join(format!("{}.part", m.name));
    // One download of a model at a time, whether from the window or `lma setup`.
    let _lock = lock(&dir.join(format!("{}.lock", m.name)))?;
    let have = std::fs::metadata(&part).map_or(0, |f| f.len());
    // A part already whole, from a run stopped while it was checked or unpacked, is checked as
    // it is; asking for the bytes after its end would only get a 416.
    if have < m.bytes {
        download(client, &part, m, url, have, &mut progress).await?;
    }
    let size = std::fs::metadata(&part)?.len();
    if size != m.bytes {
        // Too much is not a part to go on from.
        if size > m.bytes {
            let _ = std::fs::remove_file(&part);
        }
        anyhow::bail!("{}: {size} of {} bytes came", m.name, m.bytes);
    }
    if let Some(want) = m.sha256 {
        let got = sha256(&part)?;
        if got != want {
            let _ = std::fs::remove_file(&part);
            anyhow::bail!("{}: the file is not the expected one (SHA-256 {got})", m.name);
        }
    }
    match m.kind {
        Kind::File => std::fs::rename(&part, dir.join(m.name))?,
        Kind::TarBz2 => {
            let unpacked = unpack(&part, dir, m.name);
            let _ = std::fs::remove_file(&part);
            unpacked?;
        }
    }
    anyhow::ensure!(installed(dir, m), "{}: not whole after the download", m.name);
    Ok(())
}

async fn download(
    client: &reqwest::Client,
    part: &Path,
    m: &Model,
    url: &str,
    have: u64,
    progress: &mut impl FnMut(u64, u64),
) -> anyhow::Result<()> {
    use futures_util::StreamExt;
    let mut req = client.get(url);
    if have > 0 {
        req = req.header(reqwest::header::RANGE, format!("bytes={have}-"));
    }
    let mut resp = req.send().await?;
    if resp.status() == reqwest::StatusCode::RANGE_NOT_SATISFIABLE {
        // The part does not fit the file there now: start over.
        resp = client.get(url).send().await?;
    }
    let status = resp.status();
    anyhow::ensure!(status.is_success(), "{url}: HTTP {status}");
    // A 206 must go on from exactly where the part ends; anything else starts over.
    let starts_at_end = resp
        .headers()
        .get(reqwest::header::CONTENT_RANGE)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.strip_prefix("bytes "))
        .and_then(|v| v.split('-').next())
        .and_then(|v| v.parse::<u64>().ok())
        == Some(have);
    let resumed = status == reqwest::StatusCode::PARTIAL_CONTENT && starts_at_end;
    anyhow::ensure!(
        status != reqwest::StatusCode::PARTIAL_CONTENT || resumed,
        "{url}: the server sent another part of the file than asked"
    );
    let mut file = std::fs::OpenOptions::new()
        .create(true)
        .write(true)
        .append(resumed)
        .truncate(!resumed)
        .open(part)?;
    let mut done = if resumed { have } else { 0 };
    progress(done, m.bytes);
    let mut body = resp.bytes_stream();
    loop {
        let chunk = tokio::time::timeout(Duration::from_secs(60), body.next())
            .await
            .map_err(|_| anyhow::anyhow!("{}: no data for a minute", m.name))?;
        let Some(chunk) = chunk else { break };
        let chunk = chunk?;
        done += chunk.len() as u64;
        // A server sending on and on would fill the disk before the size is checked.
        if done > m.bytes {
            drop(file);
            let _ = std::fs::remove_file(part);
            anyhow::bail!("{}: more than {} bytes came", m.name, m.bytes);
        }
        file.write_all(&chunk)?;
        progress(done, m.bytes);
    }
    file.flush()?;
    Ok(())
}

/// Holds an exclusive lock on `path` while alive; another holder means another download.
struct Lock {
    _held: std::fs::File,
    path: PathBuf,
}

impl Drop for Lock {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.path);
    }
}

fn lock(path: &Path) -> anyhow::Result<Lock> {
    use std::os::fd::AsRawFd;
    let f = std::fs::OpenOptions::new().create(true).truncate(false).write(true).open(path)?;
    // SAFETY: flock on a descriptor we own; it is released when the file closes.
    let taken = unsafe { libc::flock(f.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) } == 0;
    anyhow::ensure!(taken, "being downloaded already, by another LMA or `lma setup`");
    Ok(Lock { _held: f, path: path.to_path_buf() })
}

fn sha256(path: &Path) -> anyhow::Result<String> {
    use sha2::Digest;
    use std::io::Read;
    let mut f = std::fs::File::open(path)?;
    let mut hasher = sha2::Sha256::new();
    let mut buf = vec![0u8; 1 << 20];
    loop {
        let n = f.read(&mut buf)?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
    }
    Ok(hasher.finalize().iter().map(|b| format!("{b:02x}")).collect())
}

/// Unpacks `archive` with the system's tar into a scratch folder, then moves the model's folder
/// into place, so a broken archive never leaves half a model where LMA looks.
fn unpack(archive: &Path, dir: &Path, name: &str) -> anyhow::Result<()> {
    let scratch = dir.join(format!(".{name}.unpack"));
    let _ = std::fs::remove_dir_all(&scratch);
    std::fs::create_dir_all(&scratch)?;
    let out = std::process::Command::new("tar")
        .arg("-xjf")
        .arg(archive)
        .arg("-C")
        .arg(&scratch)
        .output()
        .map_err(|e| anyhow::anyhow!("tar ({e}); it is needed to unpack {name}"))?;
    let moved = if out.status.success() {
        let target = dir.join(name);
        let _ = std::fs::remove_dir_all(&target);
        std::fs::rename(scratch.join(name), &target)
            .map_err(|e| anyhow::anyhow!("{name} is not in the archive: {e}"))
    } else {
        Err(anyhow::anyhow!("tar: {}", String::from_utf8_lossy(&out.stderr).trim()))
    };
    let _ = std::fs::remove_dir_all(&scratch);
    moved
}

/// How downloading for the settings window goes.
#[derive(Debug, Clone, Default)]
pub struct Progress {
    pub running: bool,
    /// The model coming now, and how far: bytes so far and in all.
    pub now: Option<(&'static str, u64, u64)>,
    /// What failed, by model, to show and to try again.
    pub failed: Vec<String>,
}

/// Downloads every model not in place, on a thread of its own, one after another.
#[derive(Clone, Default)]
pub struct Downloader {
    pub state: std::sync::Arc<std::sync::Mutex<Progress>>,
}

impl Downloader {
    /// `redraw` runs when there is something new to show, a few times a second at most;
    /// `got_some` once at the end when at least one model came, to load speech again.
    pub fn start(
        &self,
        redraw: impl Fn() + Send + 'static,
        got_some: impl FnOnce() + Send + 'static,
    ) {
        {
            let mut st = self.state.lock().expect("setup lock");
            if st.running {
                return;
            }
            st.running = true;
            st.failed.clear();
        }
        let state = self.state.clone();
        let spawned = std::thread::Builder::new().name("lma-setup".into()).spawn(move || {
            let Ok(rt) = tokio::runtime::Builder::new_current_thread().enable_all().build() else {
                return;
            };
            let dir = models_dir();
            let client = reqwest::Client::new();
            let mut shown = std::time::Instant::now();
            let mut came = false;
            for m in MODELS.iter().filter(|m| !installed(&dir, m)) {
                let got = rt.block_on(fetch(&client, &dir, m, m.url, |done, total| {
                    state.lock().expect("setup lock").now = Some((m.name, done, total));
                    if shown.elapsed() > Duration::from_millis(250) {
                        shown = std::time::Instant::now();
                        redraw();
                    }
                }));
                match got {
                    Ok(()) => came = true,
                    Err(e) => state.lock().expect("setup lock").failed.push(format!("{e:#}")),
                }
            }
            let mut st = state.lock().expect("setup lock");
            st.running = false;
            st.now = None;
            drop(st);
            if came {
                got_some();
            }
            redraw();
        });
        if spawned.is_err() {
            self.state.lock().expect("setup lock").running = false;
        }
    }
}

/// One thing LMA leans on, and whether it is there.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Check {
    pub ru: &'static str,
    pub en: &'static str,
    pub ok: bool,
    /// What to do when it is not.
    pub fix: &'static str,
}

fn on_path(name: &str) -> bool {
    std::env::var_os("PATH")
        .map(|p| std::env::split_paths(&p).any(|d| d.join(name).is_file()))
        .unwrap_or(false)
        || std::env::var_os("HOME")
            .is_some_and(|h| Path::new(&h).join(".local/bin").join(name).is_file())
}

/// How many GPUs whisper.cpp sees, asked of a child `lma gpus`: the driver is loaded there,
/// where a failed assertion or a hang in it cannot take LMA down. `None` when it did not say.
fn gpu_count() -> Option<usize> {
    let exe = std::env::current_exe().ok()?;
    let mut child = std::process::Command::new(exe)
        .arg("gpus")
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::null())
        .spawn()
        .ok()?;
    for _ in 0..100 {
        if let Ok(Some(_)) = child.try_wait() {
            let mut out = String::new();
            use std::io::Read;
            child.stdout.take()?.read_to_string(&mut out).ok()?;
            return out.trim().parse().ok();
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    let _ = child.kill();
    let _ = child.wait();
    None
}

/// What the computer has for LMA besides the models.
pub fn checks() -> Vec<Check> {
    let runtime = std::env::var_os("XDG_RUNTIME_DIR").map(PathBuf::from).unwrap_or_default();
    let gpu = gpu_count().is_some_and(|n| n > 0);
    vec![
        Check {
            ru: "PipeWire — звук микрофона и звонка",
            en: "PipeWire: the microphone and the call's sound",
            ok: runtime.join("pipewire-0").exists(),
            fix: "install pipewire and pipewire-pulse, log in again",
        },
        Check {
            ru: "Видеокарта для Whisper (Vulkan)",
            en: "A GPU for Whisper (Vulkan)",
            ok: gpu,
            fix: "install the Vulkan driver (vulkan-radeon, vulkan-intel or nvidia-utils); without it Parakeet alone recognises",
        },
        Check {
            ru: "pdftotext — CV и документы в PDF",
            en: "pdftotext: CV and documents as PDF",
            ok: on_path("pdftotext"),
            fix: "install poppler; Markdown and text work without it",
        },
        Check {
            ru: "Ollama — ответы без ключа API",
            en: "Ollama: answers without an API key",
            ok: on_path("ollama"),
            fix: "install Ollama (ollama.com); with an API key it is not needed",
        },
        Check {
            ru: "Портал рабочего стола — скриншоты и горячие клавиши",
            en: "The desktop portal: screenshots and shortcuts",
            ok: runtime.join("bus").exists() && on_path("xdg-desktop-portal")
                || Path::new("/usr/lib/xdg-desktop-portal").exists(),
            fix: "install xdg-desktop-portal and xdg-desktop-portal-gnome",
        },
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scratch(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("lma-setup-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    fn sha_of(bytes: &[u8]) -> String {
        use sha2::Digest;
        sha2::Sha256::digest(bytes).iter().map(|b| format!("{b:02x}")).collect()
    }

    /// Serves `body` at /m, honouring Range; with `cut`, the first full answer stops halfway.
    async fn server(body: Vec<u8>, cut: bool) -> String {
        use axum::http::{HeaderMap, StatusCode};
        let body = std::sync::Arc::new(body);
        let first = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(cut));
        let app = axum::Router::new().route(
            "/m",
            axum::routing::get(move |headers: HeaderMap| {
                let (body, first) = (body.clone(), first.clone());
                async move {
                    let from = headers
                        .get("range")
                        .and_then(|v| v.to_str().ok())
                        .and_then(|v| v.strip_prefix("bytes="))
                        .and_then(|v| v.trim_end_matches('-').parse::<usize>().ok());
                    let len = body.len();
                    match from {
                        Some(n) if n >= len => {
                            (StatusCode::RANGE_NOT_SATISFIABLE, HeaderMap::new(), Vec::new())
                        }
                        Some(n) => {
                            let mut h = HeaderMap::new();
                            let range = format!("bytes {n}-{}/{len}", len - 1);
                            h.insert("content-range", range.parse().unwrap());
                            (StatusCode::PARTIAL_CONTENT, h, body[n..].to_vec())
                        }
                        None if first.swap(false, std::sync::atomic::Ordering::SeqCst) => {
                            (StatusCode::OK, HeaderMap::new(), body[..len / 2].to_vec())
                        }
                        None => (StatusCode::OK, HeaderMap::new(), body.to_vec()),
                    }
                }
            }),
        );
        let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = l.local_addr().unwrap();
        tokio::spawn(async move { axum::serve(l, app).await.unwrap() });
        format!("http://{addr}/m")
    }

    fn model(name: &'static str, body: &[u8], sha: Option<&'static str>, kind: Kind) -> Model {
        Model {
            name,
            what_ru: "",
            what_en: "",
            url: "",
            bytes: body.len() as u64,
            sha256: sha,
            kind,
            need: Need::Required,
        }
    }

    #[tokio::test]
    async fn a_broken_download_goes_on_from_where_it_stopped_and_is_checked() {
        let dir = scratch("resume");
        let body: Vec<u8> = (0..100_000u32).map(|i| (i % 251) as u8).collect();
        let sha: &'static str = Box::leak(sha_of(&body).into_boxed_str());
        let m = model("m.bin", &body, Some(sha), Kind::File);
        let url = server(body.clone(), true).await;
        let c = reqwest::Client::new();
        let e = fetch(&c, &dir, &m, &url, |_, _| {}).await.unwrap_err();
        assert!(format!("{e:#}").contains("50000 of 100000"), "{e:#}");
        assert!(!installed(&dir, &m));
        let mut seen = Vec::new();
        fetch(&c, &dir, &m, &url, |d, t| seen.push((d, t))).await.unwrap();
        assert_eq!(seen.first(), Some(&(50_000, 100_000)), "went on from the half it had");
        assert_eq!(seen.last(), Some(&(100_000, 100_000)));
        assert_eq!(std::fs::read(dir.join("m.bin")).unwrap(), body);
        assert!(installed(&dir, &m) && !dir.join("m.bin.part").exists());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn a_part_already_whole_is_checked_without_asking_again() {
        let dir = scratch("whole");
        let body = b"0123456789".to_vec();
        let sha: &'static str = Box::leak(sha_of(&body).into_boxed_str());
        let m = model("m.bin", &body, Some(sha), Kind::File);
        std::fs::write(dir.join("m.bin.part"), &body).unwrap();
        // Nothing listens here: a request would fail.
        fetch(&reqwest::Client::new(), &dir, &m, "http://127.0.0.1:9/m", |_, _| {}).await.unwrap();
        assert!(installed(&dir, &m));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn a_part_that_does_not_fit_the_file_any_more_starts_over() {
        let dir = scratch("416");
        let body = b"new and shorter".to_vec();
        let mut m = model("m.bin", &body, None, Kind::File);
        let url = server(body.clone(), false).await;
        // A part longer than the file now there: the server says 416.
        std::fs::write(dir.join("m.bin.part"), vec![b'x'; 40]).unwrap();
        m.bytes = 60;
        let e = fetch(&reqwest::Client::new(), &dir, &m, &url, |_, _| {}).await.unwrap_err();
        assert!(format!("{e:#}").contains("15 of 60"), "{e:#}");
        assert_eq!(std::fs::read(dir.join("m.bin.part")).unwrap(), body, "started over");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn a_server_sending_more_than_the_model_is_cut_off_and_nothing_kept() {
        let dir = scratch("over");
        let mut m = model("m.bin", b"0123", None, Kind::File);
        m.bytes = 4;
        let url = server(b"0123456789".to_vec(), false).await;
        let e = fetch(&reqwest::Client::new(), &dir, &m, &url, |_, _| {}).await.unwrap_err();
        assert!(format!("{e:#}").contains("more than 4 bytes"), "{e:#}");
        assert!(!dir.join("m.bin.part").exists());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn a_model_is_downloaded_by_one_at_a_time() {
        let dir = scratch("lock");
        let held = lock(&dir.join("m.bin.lock")).unwrap();
        let m = model("m.bin", b"x", None, Kind::File);
        let e = fetch(&reqwest::Client::new(), &dir, &m, "http://127.0.0.1:9/m", |_, _| {})
            .await
            .unwrap_err();
        assert!(format!("{e:#}").contains("already"), "{e:#}");
        drop(held);
        assert!(lock(&dir.join("m.bin.lock")).is_ok(), "free again once the first is done");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn a_file_that_is_not_the_model_is_refused_and_not_kept() {
        let dir = scratch("sha");
        let body = b"not the model".to_vec();
        let m = model("m.bin", &body, Some("00"), Kind::File);
        let url = server(body, false).await;
        let e = fetch(&reqwest::Client::new(), &dir, &m, &url, |_, _| {}).await.unwrap_err();
        assert!(format!("{e:#}").contains("not the expected one"), "{e:#}");
        assert!(!dir.join("m.bin").exists() && !dir.join("m.bin.part").exists());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn an_archive_is_unpacked_into_its_folder_only_when_whole() {
        let dir = scratch("tar");
        let src = scratch("tar-src");
        let model_dir = src.join("parakeet");
        std::fs::create_dir_all(&model_dir).unwrap();
        for f in ["encoder.int8.onnx", "decoder.int8.onnx", "joiner.int8.onnx", "tokens.txt"] {
            std::fs::write(model_dir.join(f), f).unwrap();
        }
        let archive = src.join("p.tar.bz2");
        let ok = std::process::Command::new("tar")
            .arg("-cjf")
            .arg(&archive)
            .arg("-C")
            .arg(&src)
            .arg("parakeet")
            .status()
            .unwrap();
        assert!(ok.success());
        let body = std::fs::read(&archive).unwrap();
        let m = model("parakeet", &body, None, Kind::TarBz2);
        let url = server(body, false).await;
        fetch(&reqwest::Client::new(), &dir, &m, &url, |_, _| {}).await.unwrap();
        assert!(installed(&dir, &m));
        assert!(!dir.join(".parakeet.unpack").exists() && !dir.join("parakeet.part").exists());

        let broken = model("parakeet2", b"not bz2", None, Kind::TarBz2);
        let url = server(b"not bz2".to_vec(), false).await;
        let e = fetch(&reqwest::Client::new(), &dir, &broken, &url, |_, _| {}).await.unwrap_err();
        assert!(format!("{e:#}").contains("tar"), "{e:#}");
        assert!(!dir.join("parakeet2").exists(), "no half a model where LMA looks");
        let _ = std::fs::remove_dir_all(&dir);
        let _ = std::fs::remove_dir_all(&src);
    }

    #[test]
    fn the_first_start_asks_for_the_required_models_only() {
        let dir = scratch("missing");
        let names: Vec<_> = missing_required(&dir).iter().map(|m| m.name).collect();
        assert_eq!(
            names,
            ["ggml-large-v3-turbo-q5_0.bin", "sherpa-onnx-nemo-parakeet-tdt-0.6b-v3-int8"]
        );
        std::fs::write(dir.join("ggml-large-v3-turbo-q5_0.bin"), b"short").unwrap();
        assert_eq!(missing_required(&dir).len(), 2, "a file of the wrong size is not the model");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_start_asks_for_setup_only_for_the_models_its_engine_runs_on() {
        let cfg = |engine: &str, model: Option<&str>| crate::config::SttConfig {
            engine: engine.into(),
            model: model.map(PathBuf::from),
            draft_model: Some("/nowhere/parakeet".into()),
            ..crate::config::SttConfig::default()
        };
        assert!(missing_for(&cfg("placeholder", None)).is_empty());
        let own = std::env::temp_dir().join(format!("lma-own-{}.bin", std::process::id()));
        std::fs::write(&own, b"x").unwrap();
        assert!(
            missing_for(&cfg("whisper", Some(own.to_str().unwrap()))).is_empty(),
            "its own file"
        );
        assert_eq!(
            missing_for(&cfg("hybrid", Some(own.to_str().unwrap()))),
            [PathBuf::from("/nowhere/parakeet")]
        );
        assert_eq!(
            missing_for(&cfg("whisper", Some("/nowhere/w.bin"))),
            [PathBuf::from("/nowhere/w.bin")]
        );
        let _ = std::fs::remove_file(&own);
    }

    #[test]
    fn the_models_here_are_the_ones_in_the_catalogue() {
        let dir = models_dir();
        if !dir.exists() {
            return;
        }
        for m in MODELS.iter().filter(|m| dir.join(m.name).exists()) {
            assert!(installed(&dir, m), "{} is here but does not match its size", m.name);
        }
    }
}
