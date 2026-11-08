//! Local control socket: `lma ask`, `lma toggle` and friends talk to the running instance.

use std::os::unix::fs::{DirBuilderExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::time::Duration;

use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::{UnixListener, UnixStream};
use tokio::sync::{mpsc, oneshot};

/// The longest typed question, in characters.
pub const QUESTION_CHARS: usize = 2000;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Command {
    Ask,
    /// A question the participant typed, answered with the meeting as context.
    Question(String),
    /// The same from the phone page: no screenshot goes with it, so a leaked page address
    /// cannot read this screen.
    PageQuestion(String),
    /// Opens the window to type a question in.
    OpenQuestion,
    /// Sums up the meeting so far, into the session's summary.md too.
    Summary,
    /// Loads the speech models again, after new ones were downloaded.
    ReloadSpeech,
    Solve,
    Focus,
    Record,
    Auto,
    Dismiss,
    Toggle,
    Clear,
    /// Clears everything — the subtitles too, not just the conversation.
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
    /// Opens GNOME's dialog for LMA's shortcuts; sent by the settings window.
    ConfigureKeys,
}

impl Command {
    pub fn parse(s: &str) -> Option<Self> {
        if let Some(text) = s.trim().strip_prefix("question ") {
            return Self::question(text);
        }
        Some(match s.trim() {
            "ask" | "trigger" => Self::Ask,
            "question" => Self::OpenQuestion,
            "summary" => Self::Summary,
            "reload-speech" => Self::ReloadSpeech,
            "solve" => Self::Solve,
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
            "configure-keys" => Self::ConfigureKeys,
            _ => return None,
        })
    }

    /// A typed question, on one line, without control characters and cut to
    /// `QUESTION_CHARS`; `None` when nothing is left.
    pub fn question(text: &str) -> Option<Self> {
        // Format characters (direction overrides, zero-width ones, soft hyphens, tags) would
        // make it show other than it reads.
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

    /// The command as one line of the socket protocol.
    pub fn wire(&self) -> String {
        match self {
            Self::Question(text) | Self::PageQuestion(text) => format!("question {text}"),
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
            Self::Solve => "solve",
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
            Self::ConfigureKeys => "configure-keys",
        }
    }
}

/// A command plus the channel its one-line reply goes back on.
pub type Request = (Command, oneshot::Sender<String>);

/// `$XDG_RUNTIME_DIR/lma/control.sock`. There is no /tmp fallback: a shared directory would
/// let another local user pre-create the path.
///
/// # Errors
/// When `XDG_RUNTIME_DIR` is unset or relative.
pub fn socket_path() -> anyhow::Result<PathBuf> {
    let base = std::env::var_os("XDG_RUNTIME_DIR")
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
        .ok_or_else(|| {
        anyhow::anyhow!("XDG_RUNTIME_DIR is not set; run LMA inside a desktop session")
    })?;
    Ok(base.join("lma").join("control.sock"))
}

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

/// Binds the socket, refusing when another instance answers on it.
///
/// # Errors
/// When another instance runs or the path cannot be prepared.
pub async fn bind(path: &Path) -> anyhow::Result<UnixListener> {
    let dir = path.parent().ok_or_else(|| anyhow::anyhow!("socket path has no parent"))?;
    std::fs::DirBuilder::new().recursive(true).mode(0o700).create(dir)?;
    check_private_dir(dir)?;
    std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700))?;
    if path.exists() {
        if UnixStream::connect(path).await.is_ok() {
            anyhow::bail!("another LMA instance is running ({})", path.display());
        }
        std::fs::remove_file(path)?;
    }
    let listener = UnixListener::bind(path)?;
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600))?;
    Ok(listener)
}

/// Accepts connections forever, one command per connection.
pub async fn serve(listener: UnixListener, tx: mpsc::Sender<Request>) {
    let uid = unsafe { libc::getuid() };
    loop {
        let stream = match listener.accept().await {
            Ok((stream, _)) => stream,
            Err(e) => {
                // Persistent errors such as EMFILE would otherwise spin this loop.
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
            let _ = tokio::time::timeout(Duration::from_secs(5), handle(stream, tx)).await;
        });
    }
}

async fn handle(stream: UnixStream, tx: mpsc::Sender<Request>) -> std::io::Result<()> {
    let (r, mut w) = stream.into_split();
    let mut line = String::new();
    // A typed question in UTF-8 is up to four bytes a character.
    let mut reader = BufReader::new(r).take(QUESTION_CHARS as u64 * 4 + 64);
    reader.read_line(&mut line).await?;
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

/// Client side: sends one command and returns the reply line.
///
/// # Errors
/// When no instance is running or it does not answer in time.
pub async fn send(path: &Path, cmd: Command) -> anyhow::Result<String> {
    let mut stream = UnixStream::connect(path)
        .await
        .map_err(|e| anyhow::anyhow!("LMA is not running ({}): {e}", path.display()))?;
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
        for c in [
            Command::Ask,
            Command::Solve,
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

    #[tokio::test]
    async fn client_reports_when_nothing_runs() {
        let err = send(Path::new("/nonexistent/lma.sock"), Command::Status).await.unwrap_err();
        assert!(err.to_string().contains("not running"));
    }
}
