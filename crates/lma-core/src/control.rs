#[cfg(unix)]
use std::os::unix::fs::{DirBuilderExt, PermissionsExt};
use std::path::{Path, PathBuf};
#[cfg(any(unix, windows))]
use std::time::Duration;

#[cfg(any(unix, windows))]
use tokio::io::{AsyncBufReadExt, AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, BufReader};
#[cfg(unix)]
use tokio::net::{UnixListener, UnixStream};
use tokio::sync::{mpsc, oneshot};

pub const QUESTION_CHARS: usize = 2000;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Command {
    Ask,

    Question(String),

    PageQuestion(String),

    OpenQuestion,

    Summary,

    ReloadSpeech,
    Solve,
    SolveText(String),
    AddShot,
    ClearShots,
    StealthTest,
    Focus,
    Record,
    Auto,
    Dismiss,
    Toggle,
    Clear,

    ClearAll,
    Url,
    Status,
    Quit,
    ZoomIn,
    ZoomOut,
    OpacityUp,
    OpacityDown,
    Settings,
    ResetView,
    ReadMode,

    MoveLeft,
    MoveRight,
    MoveUp,
    MoveDown,
    Wider,
    Narrower,
    MonitorNext,

    ConfigureKeys,

    SuppressInput(bool),
}

impl Command {
    pub fn parse(s: &str) -> Option<Self> {
        if let Some(text) = s.trim().strip_prefix("question ") {
            return Self::question(text);
        }
        if let Some(text) = s.trim().strip_prefix("solve ") {
            let text = text.trim();
            if !text.is_empty() {
                return Some(Self::SolveText(text.to_owned()));
            }
        }
        Some(match s.trim() {
            "ask" | "trigger" => Self::Ask,
            "question" => Self::OpenQuestion,
            "summary" => Self::Summary,
            "reload-speech" => Self::ReloadSpeech,
            "solve" => Self::Solve,
            "add-shot" | "shot" => Self::AddShot,
            "clear-shots" => Self::ClearShots,
            "stealth-test" => Self::StealthTest,
            "focus" => Self::Focus,
            "record" => Self::Record,
            "auto" => Self::Auto,
            "dismiss" => Self::Dismiss,
            "toggle" => Self::Toggle,
            "clear" => Self::Clear,
            "clear-all" => Self::ClearAll,
            "url" => Self::Url,
            "status" => Self::Status,
            "quit" => Self::Quit,
            "zoom-in" => Self::ZoomIn,
            "zoom-out" => Self::ZoomOut,
            "opacity-up" => Self::OpacityUp,
            "opacity-down" => Self::OpacityDown,
            "settings" => Self::Settings,
            "reset-view" => Self::ResetView,
            "read-mode" => Self::ReadMode,
            "move-left" => Self::MoveLeft,
            "move-right" => Self::MoveRight,
            "move-up" => Self::MoveUp,
            "move-down" => Self::MoveDown,
            "wider" => Self::Wider,
            "narrower" => Self::Narrower,
            "monitor-next" => Self::MonitorNext,
            "configure-keys" => Self::ConfigureKeys,
            _ => return None,
        })
    }

    pub fn question(text: &str) -> Option<Self> {
        let hidden = |c: char| {
            matches!(c,
                '\u{ad}' | '\u{600}'..='\u{605}' | '\u{61c}' | '\u{6dd}' | '\u{70f}' | '\u{180e}'
                | '\u{200b}'..='\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{2060}'..='\u{206f}'
                | '\u{fe00}'..='\u{fe0f}' | '\u{feff}' | '\u{fff9}'..='\u{fffb}'
                | '\u{e0000}'..='\u{e007f}' | '\u{e0100}'..='\u{e01ef}')
        };
        let text: String = text
            .chars()
            .filter(|&c| !hidden(c))
            .map(|c| if c.is_control() { ' ' } else { c })
            .take(QUESTION_CHARS)
            .collect();
        let text = text.split_whitespace().collect::<Vec<_>>().join(" ");
        (!text.is_empty()).then_some(Self::Question(text))
    }

    pub fn wire(&self) -> String {
        match self {
            Self::Question(text) | Self::PageQuestion(text) => format!("question {text}"),
            Self::SolveText(text) => format!("solve {text}"),
            other => other.name().to_owned(),
        }
    }

    pub fn name(&self) -> &'static str {
        match self {
            Self::Ask => "ask",
            Self::Question(_) | Self::PageQuestion(_) => "question",
            Self::OpenQuestion => "question",
            Self::Summary => "summary",
            Self::ReloadSpeech => "reload-speech",
            Self::Solve | Self::SolveText(_) => "solve",
            Self::AddShot => "add-shot",
            Self::ClearShots => "clear-shots",
            Self::StealthTest => "stealth-test",
            Self::Focus => "focus",
            Self::Record => "record",
            Self::Auto => "auto",
            Self::Dismiss => "dismiss",
            Self::Toggle => "toggle",
            Self::Clear => "clear",
            Self::ClearAll => "clear-all",
            Self::Url => "url",
            Self::Status => "status",
            Self::Quit => "quit",
            Self::ZoomIn => "zoom-in",
            Self::ZoomOut => "zoom-out",
            Self::OpacityUp => "opacity-up",
            Self::OpacityDown => "opacity-down",
            Self::Settings => "settings",
            Self::ResetView => "reset-view",
            Self::ReadMode => "read-mode",
            Self::MoveLeft => "move-left",
            Self::MoveRight => "move-right",
            Self::MoveUp => "move-up",
            Self::MoveDown => "move-down",
            Self::Wider => "wider",
            Self::Narrower => "narrower",
            Self::MonitorNext => "monitor-next",
            Self::ConfigureKeys => "configure-keys",
            Self::SuppressInput(_) => "suppress-input",
        }
    }
}

pub type Request = (Command, oneshot::Sender<String>);

#[cfg(windows)]
pub fn socket_path() -> anyhow::Result<PathBuf> {
    let base = lma_platform::paths::Paths::current()
        .data_home()
        .ok_or_else(|| anyhow::anyhow!("LOCALAPPDATA is not set"))?;
    Ok(base.join(crate::config::BRAND).join("control-pipe"))
}

#[cfg(windows)]
const PIPE_PREFIX: &str = r"\\.\pipe\sidepanel-control-";

#[cfg(windows)]
fn read_pipe_name(path: &Path) -> Option<String> {
    let text = std::fs::read_to_string(path).ok()?;
    let name = text.trim();
    let tail = name.strip_prefix(PIPE_PREFIX)?;
    let plain = !tail.is_empty() && tail.len() < 200 && !tail.contains(['\\', '/']);
    plain.then(|| name.to_owned())
}

#[cfg(windows)]
async fn open_pipe(
    name: &str,
) -> std::io::Result<tokio::net::windows::named_pipe::NamedPipeClient> {
    const PIPE_BUSY: i32 = 231;
    let began = std::time::Instant::now();
    loop {
        match tokio::net::windows::named_pipe::ClientOptions::new().open(name) {
            Err(e)
                if e.raw_os_error() == Some(PIPE_BUSY)
                    && began.elapsed() < Duration::from_secs(2) =>
            {
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
            other => return other,
        }
    }
}

#[cfg(not(windows))]
pub fn socket_path() -> anyhow::Result<PathBuf> {
    socket_path_in(&lma_platform::paths::Paths::current())
}

#[cfg(not(windows))]
pub(crate) fn socket_path_in(paths: &lma_platform::paths::Paths) -> anyhow::Result<PathBuf> {
    let base = paths.runtime_dir().ok_or_else(|| {
        anyhow::anyhow!("XDG_RUNTIME_DIR is not set; run LMA inside a desktop session")
    })?;
    Ok(base.join("lma").join("control.sock"))
}

#[cfg(unix)]
pub type Listener = UnixListener;

#[cfg(windows)]
pub struct Listener {
    name: std::ffi::OsString,
    guard: lma_platform::pipe::OwnerOnly,
    next: tokio::net::windows::named_pipe::NamedPipeServer,
    lock: std::fs::File,
}

#[cfg(windows)]
fn pipe_instance(
    name: &std::ffi::OsStr,
    guard: &lma_platform::pipe::OwnerOnly,
    first: bool,
) -> std::io::Result<tokio::net::windows::named_pipe::NamedPipeServer> {
    let mut opts = tokio::net::windows::named_pipe::ServerOptions::new();
    opts.first_pipe_instance(first).reject_remote_clients(true);
    unsafe { opts.create_with_security_attributes_raw(name, guard.attributes()) }
}

#[derive(Debug, thiserror::Error)]
#[error("another LMA instance is running ({0})")]
pub struct AnotherInstance(pub String);

pub struct Serving {
    path: PathBuf,
    task: Option<tokio::task::JoinHandle<()>>,
}

impl Serving {
    pub fn start(listener: Listener, path: &Path, tx: mpsc::Sender<Request>) -> Self {
        Self { path: path.to_owned(), task: Some(tokio::spawn(serve(listener, tx))) }
    }

    pub fn close(&mut self) {
        if let Some(task) = self.task.take() {
            let _ = std::fs::remove_file(&self.path);
            task.abort();
        }
    }
}

impl Drop for Serving {
    fn drop(&mut self) {
        self.close();
    }
}

pub async fn running(path: &Path) -> bool {
    let reply = tokio::time::timeout(Duration::from_secs(2), send(path, Command::Status)).await;
    matches!(reply, Ok(Ok(r)) if r.starts_with("ok "))
}

#[cfg(windows)]
pub async fn bind(path: &Path) -> anyhow::Result<Listener> {
    use std::os::windows::fs::OpenOptionsExt;
    use std::os::windows::io::AsRawHandle;
    const SHARING_VIOLATION: i32 = 32;
    let dir = path.parent().ok_or_else(|| anyhow::anyhow!("pipe name file has no parent"))?;
    std::fs::create_dir_all(dir)?;
    let lock = std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .share_mode(0)
        .open(path.with_extension("lock"))
        .map_err(|e| match e.raw_os_error() {
            Some(SHARING_VIOLATION) => AnotherInstance(path.display().to_string()).into(),
            _ => anyhow::anyhow!("command pipe lock: {e}"),
        })?;
    if let Some(old) = read_pipe_name(path)
        && let Ok(client) = open_pipe(&old).await
        && lma_platform::pipe::owned_by_me(client.as_raw_handle())
    {
        return Err(AnotherInstance(path.display().to_string()).into());
    }
    let guard = lma_platform::pipe::OwnerOnly::new()?;
    let secret = crate::web::new_token();
    let name = format!("{PIPE_PREFIX}{}-{}", lma_platform::pipe::user_sid()?, &secret[..32]);
    let next = pipe_instance(name.as_ref(), &guard, true)
        .map_err(|e| anyhow::anyhow!("command pipe: {e}"))?;
    let tmp = path.with_extension("new");
    std::fs::write(&tmp, &name)?;
    std::fs::rename(&tmp, path)?;
    Ok(Listener { name: name.into(), guard, next, lock })
}

#[cfg(windows)]
pub async fn serve(listener: Listener, tx: mpsc::Sender<Request>) {
    use std::os::windows::io::AsRawHandle;
    let Listener { name, guard, mut next, lock: _held } = listener;
    loop {
        let connected = next.connect().await;
        let stream = loop {
            match pipe_instance(&name, &guard, false) {
                Ok(fresh) => break std::mem::replace(&mut next, fresh),
                Err(e) => {
                    tracing::warn!("command pipe: no new instance: {e}");
                    tokio::time::sleep(Duration::from_millis(200)).await;
                }
            }
        };
        if let Err(e) = connected {
            tracing::warn!("command pipe connect: {e}");
            continue;
        }
        let pipe = stream.as_raw_handle() as usize;
        let mine = move || {
            let ok = lma_platform::pipe::client_is_mine(pipe as std::os::windows::io::RawHandle);
            if !ok {
                tracing::warn!("command pipe: refused a client of another user");
            }
            ok
        };
        let tx = tx.clone();
        tokio::spawn(async move {
            let _ = tokio::time::timeout(Duration::from_secs(5), handle(stream, tx, mine)).await;
        });
    }
}

#[cfg(windows)]
pub async fn send(path: &Path, cmd: Command) -> anyhow::Result<String> {
    use std::os::windows::io::AsRawHandle;
    let name = read_pipe_name(path)
        .ok_or_else(|| anyhow::anyhow!("LMA is not running ({} names no pipe)", path.display()))?;
    let stream = open_pipe(&name)
        .await
        .map_err(|e| anyhow::anyhow!("LMA is not running ({}): {e}", path.display()))?;
    anyhow::ensure!(
        lma_platform::pipe::owned_by_me(stream.as_raw_handle()),
        "the command pipe named in {} is held by another user",
        path.display()
    );
    exchange(stream, cmd).await
}

#[cfg(not(any(unix, windows)))]
pub struct Listener(());

#[cfg(not(any(unix, windows)))]
pub async fn bind(_path: &Path) -> anyhow::Result<Listener> {
    anyhow::bail!("the command channel is not supported on this OS yet")
}

#[cfg(not(any(unix, windows)))]
pub async fn serve(_listener: Listener, _tx: mpsc::Sender<Request>) {}

#[cfg(not(any(unix, windows)))]
pub async fn send(_path: &Path, _cmd: Command) -> anyhow::Result<String> {
    anyhow::bail!("the command channel is not supported on this OS yet")
}

#[cfg(unix)]
fn check_private_dir(dir: &Path) -> anyhow::Result<()> {
    use std::os::unix::fs::MetadataExt;
    let meta = std::fs::symlink_metadata(dir)?;
    anyhow::ensure!(meta.file_type().is_dir(), "{} is not a plain directory", dir.display());
    anyhow::ensure!(
        meta.uid() == unsafe { libc::getuid() },
        "{} belongs to another user",
        dir.display()
    );
    Ok(())
}

#[cfg(unix)]
pub async fn bind(path: &Path) -> anyhow::Result<Listener> {
    let dir = path.parent().ok_or_else(|| anyhow::anyhow!("socket path has no parent"))?;
    std::fs::DirBuilder::new().recursive(true).mode(0o700).create(dir)?;
    check_private_dir(dir)?;
    std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700))?;
    if path.exists() {
        if UnixStream::connect(path).await.is_ok() {
            return Err(AnotherInstance(path.display().to_string()).into());
        }
        std::fs::remove_file(path)?;
    }
    let listener = UnixListener::bind(path)?;
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600))?;
    Ok(listener)
}

#[cfg(unix)]
pub async fn serve(listener: Listener, tx: mpsc::Sender<Request>) {
    let uid = unsafe { libc::getuid() };
    loop {
        let stream = match listener.accept().await {
            Ok((stream, _)) => stream,
            Err(e) => {
                tracing::warn!("control socket accept: {e}");
                tokio::time::sleep(Duration::from_millis(200)).await;
                continue;
            }
        };
        let peer_ok = stream.peer_cred().map(|c| c.uid() == uid).unwrap_or(false);
        if !peer_ok {
            tracing::warn!("control socket: refused a peer with another uid");
            continue;
        }
        let tx = tx.clone();
        tokio::spawn(async move {
            let _ = tokio::time::timeout(Duration::from_secs(5), handle(stream, tx, || true)).await;
        });
    }
}

#[cfg(any(unix, windows))]
async fn handle<S: AsyncRead + AsyncWrite>(
    stream: S,
    tx: mpsc::Sender<Request>,
    allowed: impl FnOnce() -> bool,
) -> std::io::Result<()> {
    let (r, mut w) = tokio::io::split(stream);
    let mut line = String::new();

    let mut reader = BufReader::new(r).take(QUESTION_CHARS as u64 * 4 + 64);
    if reader.read_line(&mut line).await? == 0 {
        return Ok(());
    }
    if !allowed() {
        return Ok(());
    }
    let reply = match Command::parse(&line) {
        Some(cmd) => {
            let (otx, orx) = oneshot::channel();
            if tx.send((cmd, otx)).await.is_err() {
                "err shutting down".to_owned()
            } else {
                orx.await.unwrap_or_else(|_| "err no reply".into())
            }
        }
        None => "err unknown command".to_owned(),
    };
    w.write_all(reply.as_bytes()).await?;
    w.write_all(b"\n").await?;
    w.shutdown().await
}

#[cfg(unix)]
pub async fn send(path: &Path, cmd: Command) -> anyhow::Result<String> {
    let stream = UnixStream::connect(path)
        .await
        .map_err(|e| anyhow::anyhow!("LMA is not running ({}): {e}", path.display()))?;
    exchange(stream, cmd).await
}

#[cfg(any(unix, windows))]
async fn exchange<S: AsyncRead + AsyncWrite + Unpin>(
    mut stream: S,
    cmd: Command,
) -> anyhow::Result<String> {
    stream.write_all(format!("{}\n", cmd.wire()).as_bytes()).await?;
    let mut reply = String::new();
    tokio::time::timeout(Duration::from_secs(10), BufReader::new(stream).read_line(&mut reply))
        .await
        .map_err(|_| anyhow::anyhow!("LMA did not answer"))??;
    Ok(reply.trim_end().to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(unix)]
    fn tmp_sock(name: &str) -> PathBuf {
        std::env::temp_dir().join(format!("lma-test-{}-{name}", std::process::id())).join("c.sock")
    }

    #[test]
    fn parse_known_and_unknown() {
        assert_eq!(Command::parse("ask\n"), Some(Command::Ask));
        assert_eq!(Command::parse("trigger"), Some(Command::Ask));
        assert_eq!(Command::parse(" quit "), Some(Command::Quit));
        for (word, cmd) in [
            ("zoom-in", Command::ZoomIn),
            ("zoom-out", Command::ZoomOut),
            ("opacity-up", Command::OpacityUp),
            ("opacity-down", Command::OpacityDown),
            ("settings", Command::Settings),
            ("reset-view", Command::ResetView),
            ("read-mode", Command::ReadMode),
        ] {
            assert_eq!(cmd.name(), word);
            assert_eq!(Command::parse(word), Some(cmd));
        }
        assert_eq!(Command::parse("zoom"), None);
        assert_eq!(Command::parse(""), None);
        assert_eq!(Command::parse("ASK"), None);
        assert_eq!(Command::parse("ask; rm -rf ~"), None);
    }

    #[test]
    fn a_typed_question_is_one_clean_line_within_its_limit() {
        let q = |s: &str| Command::question(s);
        assert_eq!(q("  как дела? "), Some(Command::Question("как дела?".into())));
        assert_eq!(
            q("a\nb\tc\u{7}d"),
            Some(Command::Question("a b c d".into())),
            "control characters"
        );
        assert_eq!(
            q("ab\u{202e}cd\u{200b}e"),
            Some(Command::Question("abcde".into())),
            "hidden ones"
        );
        assert_eq!(
            q("a\u{e0041}\u{e0042}b\u{ad}c\u{fe0f}"),
            Some(Command::Question("abc".into())),
            "tags, soft hyphen, variation selector"
        );
        assert_eq!(q(" \n\t "), None);
        assert_eq!(q(""), None);
        let long = "я".repeat(QUESTION_CHARS + 50);
        let Some(Command::Question(cut)) = q(&long) else { panic!() };
        assert_eq!(cut.chars().count(), QUESTION_CHARS);
        assert_eq!(Command::parse("question"), Some(Command::OpenQuestion));
        assert_eq!(Command::parse("question  что такое CAP? "), q("что такое CAP?"));
        assert_eq!(Command::parse("question "), Some(Command::OpenQuestion), "nothing typed");
        let wire = Command::Question("что такое CAP?".into()).wire();
        assert_eq!(wire, "question что такое CAP?");
        assert_eq!(Command::parse(&wire), q("что такое CAP?"), "the line comes back as it went");
        assert_eq!(Command::Ask.wire(), "ask");
        assert_eq!(Command::parse("solve"), Some(Command::Solve));
        assert_eq!(Command::parse("shot"), Some(Command::AddShot), "the short alias works");
        for c in [
            Command::Ask,
            Command::Solve,
            Command::AddShot,
            Command::ClearShots,
            Command::StealthTest,
            Command::Focus,
            Command::Record,
            Command::Auto,
            Command::Dismiss,
            Command::Toggle,
            Command::Clear,
            Command::ClearAll,
            Command::Url,
            Command::Status,
            Command::Quit,
        ] {
            assert_eq!(Command::parse(c.name()), Some(c));
        }
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn round_trip_and_permissions() {
        let path = tmp_sock("rt");
        let listener = bind(&path).await.unwrap();
        let mode = std::fs::metadata(&path).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o600);
        let dir_mode =
            std::fs::metadata(path.parent().unwrap()).unwrap().permissions().mode() & 0o777;
        assert_eq!(dir_mode, 0o700);
        let (tx, mut rx) = mpsc::channel::<Request>(4);
        tokio::spawn(serve(listener, tx));
        tokio::spawn(async move {
            while let Some((cmd, reply)) = rx.recv().await {
                let _ = reply.send(format!("ok {}", cmd.name()));
            }
        });
        assert_eq!(send(&path, Command::Ask).await.unwrap(), "ok ask");
        let mut raw = UnixStream::connect(&path).await.unwrap();
        raw.write_all(b"format-disk\n").await.unwrap();
        let mut reply = String::new();
        BufReader::new(raw).read_line(&mut reply).await.unwrap();
        assert_eq!(reply.trim(), "err unknown command");
        let _ = std::fs::remove_dir_all(path.parent().unwrap());
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn second_instance_is_refused_and_stale_socket_is_replaced() {
        let path = tmp_sock("dup");
        let first = bind(&path).await.unwrap();
        assert!(bind(&path).await.unwrap_err().to_string().contains("another LMA instance"));
        drop(first);
        assert!(path.exists(), "a dropped listener leaves a stale file behind");
        assert!(bind(&path).await.is_ok());
        let _ = std::fs::remove_dir_all(path.parent().unwrap());
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn a_symlinked_socket_dir_is_refused() {
        let base = std::env::temp_dir().join(format!("lma-test-{}-link", std::process::id()));
        let target = base.join("elsewhere");
        std::fs::create_dir_all(&target).unwrap();
        let link = base.join("lma");
        let _ = std::fs::remove_file(&link);
        std::os::unix::fs::symlink(&target, &link).unwrap();
        let err = bind(&link.join("c.sock")).await.unwrap_err();
        assert!(err.to_string().contains("not a plain directory"), "{err}");
        let _ = std::fs::remove_dir_all(&base);
    }

    #[cfg(any(unix, windows))]
    #[tokio::test]
    async fn a_live_instance_is_seen_and_a_dead_or_missing_one_is_not() {
        #[cfg(unix)]
        let path = tmp_sock("alive");
        #[cfg(windows)]
        let path = tmp_pipe("alive");
        assert!(!running(&path).await, "nothing was ever started");
        let listener = bind(&path).await.unwrap();
        let (tx, mut rx) = mpsc::channel::<Request>(4);
        let server = tokio::spawn(serve(listener, tx));
        let answers = tokio::spawn(async move {
            while let Some((cmd, reply)) = rx.recv().await {
                let _ = reply.send(format!("ok {}", cmd.name()));
            }
        });
        assert!(running(&path).await, "a serving instance answers");
        server.abort();
        answers.abort();
        let _ = server.await;
        let _ = answers.await;
        tokio::time::sleep(Duration::from_millis(100)).await;
        assert!(!running(&path).await, "a stopped instance leaves only a stale entry");
        let err = bind(&path).await.map(drop);
        assert!(err.is_ok(), "the stale entry does not block a restart: {err:?}");
        let _ = std::fs::remove_dir_all(path.parent().unwrap());
    }

    #[cfg(any(unix, windows))]
    #[tokio::test]
    async fn an_instance_that_only_refuses_or_drops_requests_is_not_running() {
        #[cfg(unix)]
        let path = tmp_sock("dying");
        #[cfg(windows)]
        let path = tmp_pipe("dying");
        let listener = bind(&path).await.unwrap();
        let (tx, mut rx) = mpsc::channel::<Request>(4);
        let _serving = Serving::start(listener, &path, tx);
        let answers = tokio::spawn(async move {
            let mut n = 0;
            while let Some((_, reply)) = rx.recv().await {
                n += 1;
                match n {
                    1 => drop(reply),
                    2 => drop(reply.send("err shutting down".into())),
                    _ => drop(reply.send("ok listening".into())),
                }
            }
        });
        assert!(!running(&path).await, "a request that is never answered");
        assert!(!running(&path).await, "an instance on its way out");
        assert!(running(&path).await, "a working instance");
        answers.abort();
        let _ = std::fs::remove_dir_all(path.parent().unwrap());
    }

    #[cfg(any(unix, windows))]
    #[tokio::test]
    async fn a_closed_or_dropped_server_frees_its_name_for_the_next_start() {
        #[cfg(unix)]
        let path = tmp_sock("closing");
        #[cfg(windows)]
        let path = tmp_pipe("closing");
        for close in [true, false] {
            let listener = bind(&path).await.unwrap();
            let (tx, mut rx) = mpsc::channel::<Request>(4);
            let mut serving = Serving::start(listener, &path, tx);
            let answers = tokio::spawn(async move {
                while let Some((_, reply)) = rx.recv().await {
                    let _ = reply.send("ok listening".into());
                }
            });
            assert!(running(&path).await);
            if close {
                serving.close();
            } else {
                drop(serving);
            }
            assert!(!path.exists(), "the name is gone at once (close={close})");
            assert!(!running(&path).await, "close={close}");
            let mut next = bind(&path).await;
            for _ in 0..20 {
                if next.is_ok() {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(50)).await;
                next = bind(&path).await;
            }
            assert!(next.is_ok(), "a new start binds (close={close}): {:?}", next.err());
            drop(next);
            answers.abort();
            let _ = std::fs::remove_file(&path);
        }
        let _ = std::fs::remove_dir_all(path.parent().unwrap());
    }

    #[cfg(any(unix, windows))]
    #[tokio::test]
    async fn a_client_refused_after_its_request_gets_no_reply_and_the_core_sees_nothing() {
        for allowed in [false, true] {
            let (ours, theirs) = tokio::io::duplex(1024);
            let (tx, mut rx) = mpsc::channel::<Request>(4);
            let served = tokio::spawn(handle(theirs, tx, move || allowed));
            let (r, mut w) = tokio::io::split(ours);
            w.write_all(b"quit\n").await.unwrap();
            if allowed {
                let (cmd, reply) = rx.recv().await.expect("an allowed client reaches the core");
                assert_eq!(cmd, Command::Quit);
                reply.send("ok bye".into()).unwrap();
            }
            tokio::time::timeout(Duration::from_secs(2), served)
                .await
                .expect("the server waited on the core for a refused client")
                .unwrap()
                .unwrap();
            let mut answer = String::new();
            BufReader::new(r).read_line(&mut answer).await.unwrap();
            if allowed {
                assert_eq!(answer, "ok bye\n");
            } else {
                assert_eq!(answer, "", "a refused client is told nothing");
                assert!(rx.try_recv().is_err(), "a refused request never reaches the core");
            }
        }
    }

    #[cfg(any(unix, windows))]
    #[tokio::test]
    async fn a_client_that_leaves_without_a_word_is_not_checked_or_answered() {
        let (ours, theirs) = tokio::io::duplex(1024);
        let (tx, mut rx) = mpsc::channel::<Request>(4);
        let checked = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let seen = checked.clone();
        let served = tokio::spawn(handle(theirs, tx, move || {
            seen.store(true, std::sync::atomic::Ordering::SeqCst);
            true
        }));
        drop(ours);
        tokio::time::timeout(Duration::from_secs(2), served).await.unwrap().unwrap().unwrap();
        assert!(!checked.load(std::sync::atomic::Ordering::SeqCst));
        assert!(rx.try_recv().is_err());
    }

    #[cfg(any(unix, windows))]
    #[tokio::test]
    async fn a_refused_start_is_typed_as_another_instance() {
        #[cfg(unix)]
        let path = tmp_sock("typed");
        #[cfg(windows)]
        let path = tmp_pipe("typed");
        let _first = bind(&path).await.unwrap();
        let err = bind(&path).await.map(drop).unwrap_err();
        assert!(err.downcast_ref::<AnotherInstance>().is_some(), "{err:#}");
        let _ = std::fs::remove_dir_all(path.parent().unwrap());
    }

    #[cfg(windows)]
    fn tmp_pipe(name: &str) -> PathBuf {
        std::env::temp_dir()
            .join(format!("lma-test-{}-{name}", std::process::id()))
            .join("control-pipe")
    }

    #[cfg(windows)]
    #[tokio::test]
    async fn pipe_round_trip_many_clients_and_garbage() {
        use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
        let path = tmp_pipe("rt");
        let listener = bind(&path).await.unwrap();
        let (tx, mut rx) = mpsc::channel::<Request>(4);
        tokio::spawn(serve(listener, tx));
        tokio::spawn(async move {
            while let Some((cmd, reply)) = rx.recv().await {
                let _ = reply.send(format!("ok {}", cmd.name()));
            }
        });
        assert_eq!(send(&path, Command::Ask).await.unwrap(), "ok ask");
        let all = (0..12).map(|_| {
            let path = path.clone();
            tokio::spawn(async move { send(&path, Command::Status).await })
        });
        for h in all.collect::<Vec<_>>() {
            assert_eq!(h.await.unwrap().unwrap(), "ok status");
        }
        let name = read_pipe_name(&path).unwrap();
        let mut raw = tokio::net::windows::named_pipe::ClientOptions::new().open(&name).unwrap();
        raw.write_all(b"format-disk\n").await.unwrap();
        let mut reply = String::new();
        BufReader::new(raw).read_line(&mut reply).await.unwrap();
        assert_eq!(reply.trim(), "err unknown command");
        let _ = std::fs::remove_dir_all(path.parent().unwrap());
    }

    #[cfg(windows)]
    #[tokio::test]
    async fn a_second_pipe_server_is_refused_and_a_restart_gets_a_new_name() {
        let path = tmp_pipe("dup");
        let first = bind(&path).await.unwrap();
        let first_name = read_pipe_name(&path).unwrap();
        let err = bind(&path).await.err().expect("a second server must be refused");
        assert!(err.to_string().contains("another LMA instance"), "{err}");
        assert!(!err.to_string().contains(&first_name[PIPE_PREFIX.len()..]), "{err}");
        assert_eq!(read_pipe_name(&path).unwrap(), first_name, "the refused start left the file");
        drop(first);
        let _second = bind(&path).await.unwrap();
        assert_ne!(read_pipe_name(&path).unwrap(), first_name);
        let _ = std::fs::remove_dir_all(path.parent().unwrap());
    }

    #[cfg(windows)]
    #[tokio::test]
    async fn only_one_server_runs_even_when_the_name_file_is_lost_or_both_start_at_once() {
        let path = tmp_pipe("lock");
        let first = bind(&path).await.unwrap();
        for lost in [None, Some("garbage"), Some(r"\\.\pipe\sidepanel-control-x")] {
            match lost {
                None => std::fs::remove_file(&path).unwrap(),
                Some(text) => std::fs::write(&path, text).unwrap(),
            }
            let err = bind(&path).await.err().expect("a second server must be refused");
            assert!(err.to_string().contains("another LMA instance"), "{err}");
        }
        drop(first);
        let again = bind(&path).await.expect("the lock goes with the server");
        drop(again);

        let race = tmp_pipe("race");
        for _ in 0..20 {
            let (a, b) = tokio::join!(bind(&race), bind(&race));
            assert!(a.is_ok() != b.is_ok(), "exactly one of two starts wins");
            let alive = a.or(b).unwrap();
            let name = read_pipe_name(&race).expect("the winner's name is on file");
            assert!(open_pipe(&name).await.is_ok(), "the file names the live pipe");
            drop(alive);
        }
        let _ = std::fs::remove_dir_all(path.parent().unwrap());
        let _ = std::fs::remove_dir_all(race.parent().unwrap());
    }

    #[cfg(windows)]
    #[tokio::test]
    async fn the_pipe_name_is_unguessable_and_lives_in_the_users_data() {
        let base = lma_platform::paths::Paths::current().data_home().unwrap();
        assert_eq!(socket_path().unwrap(), base.join("sidepanel").join("control-pipe"));
        let path = tmp_pipe("name");
        let _l = bind(&path).await.unwrap();
        let name = read_pipe_name(&path).unwrap();
        let sid = lma_platform::pipe::user_sid().unwrap();
        let tail = name.strip_prefix(&format!("{PIPE_PREFIX}{sid}-")).unwrap();
        assert_eq!(tail.len(), 32, "{name}");
        assert!(tail.bytes().all(|b| b.is_ascii_hexdigit()), "{name}");
        let _ = std::fs::remove_dir_all(path.parent().unwrap());
    }

    #[cfg(windows)]
    #[tokio::test]
    async fn pipe_client_reports_when_nothing_runs() {
        let path = tmp_pipe("nobody");
        let _ = std::fs::remove_dir_all(path.parent().unwrap());
        let err = send(&path, Command::Status).await.unwrap_err();
        assert!(err.to_string().contains("not running"), "{err}");
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        for body in [
            format!("{PIPE_PREFIX}gone-0000"),
            String::from(r"\\.\pipe\someone-else"),
            String::from(r"C:\Windows\win.ini"),
            format!("{PIPE_PREFIX}..\\x"),
            String::new(),
        ] {
            std::fs::write(&path, &body).unwrap();
            let err = send(&path, Command::Status).await.unwrap_err();
            assert!(err.to_string().contains("not running"), "{body}: {err}");
        }
        let _ = std::fs::remove_dir_all(path.parent().unwrap());
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn client_reports_when_nothing_runs() {
        let err = send(Path::new("/nonexistent/lma.sock"), Command::Status).await.unwrap_err();
        assert!(err.to_string().contains("not running"));
    }
}
