use std::path::{Path, PathBuf};
use std::process::Command;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Doc {
    Cv,
    Client,
}

impl Doc {
    pub const ALL: [Doc; 2] = [Doc::Cv, Doc::Client];

    fn stem(self) -> &'static str {
        match self {
            Doc::Cv => "cv",
            Doc::Client => "client",
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Docs {
    pub cv: String,
    pub client: String,
}

pub fn dir() -> PathBuf {
    crate::config::Config::data_dir().join("context")
}

pub fn dir_for(profile: &str) -> PathBuf {
    dir_in(&dir(), profile)
}

fn dir_in(root: &Path, profile: &str) -> PathBuf {
    if profile.is_empty() { root.to_path_buf() } else { root.join("profiles").join(slug(profile)) }
}

fn slug(name: &str) -> String {
    use sha2::Digest;
    let plain: String = name
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() { c.to_ascii_lowercase() } else { '-' })
        .collect::<String>()
        .split('-')
        .filter(|w| !w.is_empty())
        .collect::<Vec<_>>()
        .join("-");
    let hash = sha2::Sha256::digest(name.as_bytes());
    let short: String = hash.iter().take(4).map(|b| format!("{b:02x}")).collect();
    if plain.is_empty() { short } else { format!("{plain}-{short}") }
}

pub fn load_for(profile: &str) -> Docs {
    load_in(&dir(), profile)
}

fn load_in(root: &Path, profile: &str) -> Docs {
    let own = load(&dir_in(root, profile));
    if profile.is_empty() {
        return own;
    }
    let base = load(root);
    let pick = |mine: String, theirs: String| if mine.is_empty() { theirs } else { mine };
    Docs { cv: pick(own.cv, base.cv), client: pick(own.client, base.client) }
}

pub fn load(dir: &Path) -> Docs {
    let read = |d: Doc| std::fs::read_to_string(dir.join(format!("{}.txt", d.stem())));
    Docs { cv: read(Doc::Cv).unwrap_or_default(), client: read(Doc::Client).unwrap_or_default() }
}

pub fn status(dir: &Path, doc: Doc) -> Option<(String, usize)> {
    let text = std::fs::read_to_string(dir.join(format!("{}.txt", doc.stem()))).ok()?;
    let name = std::fs::read_to_string(dir.join(format!("{}.from", doc.stem())))
        .unwrap_or_default()
        .trim()
        .to_owned();
    Some((name, text.chars().count()))
}

pub fn import(dir: &Path, doc: Doc, src: &Path) -> anyhow::Result<usize> {
    let text = tidy(&extract(src)?);
    anyhow::ensure!(
        !text.is_empty(),
        "no text in {}; a scanned PDF has only pictures of it",
        src.display()
    );
    std::fs::create_dir_all(dir)?;
    let stem = doc.stem();
    let tmp = dir.join(format!("{stem}.txt.tmp"));
    std::fs::write(&tmp, &text)?;
    std::fs::rename(&tmp, dir.join(format!("{stem}.txt")))?;
    let name = src.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    std::fs::write(dir.join(format!("{stem}.from")), name)?;
    Ok(text.chars().count())
}

pub fn remove(dir: &Path, doc: Doc) -> anyhow::Result<()> {
    for ext in ["txt", "from"] {
        match std::fs::remove_file(dir.join(format!("{}.{ext}", doc.stem()))) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => return Err(e.into()),
            _ => {}
        }
    }
    Ok(())
}

fn extract(src: &Path) -> anyhow::Result<String> {
    let ext = src.extension().map(|e| e.to_string_lossy().to_lowercase()).unwrap_or_default();
    match ext.as_str() {
        "pdf" => {
            let src = std::path::absolute(src)?;
            if cfg!(target_os = "linux") {
                match Command::new("pdftotext")
                    .args(["-enc", "UTF-8", "-nopgbrk"])
                    .arg(&src)
                    .arg("-")
                    .output()
                {
                    Ok(out) => {
                        anyhow::ensure!(
                            out.status.success(),
                            "pdftotext could not read {}: {}",
                            src.display(),
                            String::from_utf8_lossy(&out.stderr).trim()
                        );
                        return Ok(String::from_utf8_lossy(&out.stdout).into_owned());
                    }
                    Err(e) if e.kind() != std::io::ErrorKind::NotFound => {
                        anyhow::bail!("pdftotext ({e}); it comes with poppler")
                    }
                    Err(_) => {}
                }
            }
            let mut cmd = Command::new(std::env::current_exe()?);
            cmd.arg(PDF_TEXT_ARG).arg(&src);
            run_bounded(cmd, PDF_LIMIT, PDF_TEXT_MAX)
                .map_err(|e| e.context(format!("could not read {}", src.display())))
        }
        "md" | "markdown" | "txt" | "text" | "" => {
            let bytes = std::fs::read(src)?;
            String::from_utf8(bytes)
                .map_err(|_| anyhow::anyhow!("{} is not UTF-8 text", src.display()))
        }
        other => anyhow::bail!(".{other} is not supported; save it as PDF or Markdown"),
    }
}

const PDF_TEXT_ARG: &str = "pdf-text";
const PDF_LIMIT: std::time::Duration = std::time::Duration::from_secs(30);
const PDF_TEXT_MAX: u64 = 16 << 20;
const PDF_FILE_MAX: u64 = 256 << 20;

pub fn pdf_text_cli() -> Option<std::process::ExitCode> {
    let mut args = std::env::args_os().skip(1);
    if args.next()? != PDF_TEXT_ARG {
        return None;
    }
    Some(args.next().map_or(std::process::ExitCode::FAILURE, |src| pdf_text_main(&src)))
}

fn pdf_text_main(src: &std::ffi::OsStr) -> std::process::ExitCode {
    use std::io::Write;
    std::panic::set_hook(Box::new(|_| {}));
    match pdf_text(Path::new(src)) {
        Ok(text) => {
            let mut out = std::io::stdout().lock();
            if out.write_all(text.as_bytes()).and_then(|()| out.flush()).is_err() {
                return std::process::ExitCode::FAILURE;
            }
            std::process::ExitCode::SUCCESS
        }
        Err(e) => {
            eprintln!("{e:#}");
            std::process::ExitCode::FAILURE
        }
    }
}

fn pdf_text(src: &Path) -> anyhow::Result<String> {
    let size = std::fs::metadata(src)?.len();
    anyhow::ensure!(size <= PDF_FILE_MAX, "the PDF is over {} MB", PDF_FILE_MAX >> 20);
    let bytes = std::fs::read(src)?;
    std::panic::catch_unwind(|| pdf_extract::extract_text_from_mem(&bytes))
        .map_err(|_| anyhow::anyhow!("the PDF is damaged or uses something LMA cannot read"))?
        .map_err(|e| anyhow::anyhow!("the PDF could not be read: {e}"))
}

fn run_bounded(mut cmd: Command, limit: std::time::Duration, max: u64) -> anyhow::Result<String> {
    use std::io::Read;
    cmd.stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped());
    let mut child =
        lma_platform::process::spawn_tied(&mut cmd, lma_platform::process::OnParentDeath::Kill)?;
    let mut stdout = child.stdout.take().ok_or_else(|| anyhow::anyhow!("no output pipe"))?;
    let mut stderr = child.stderr.take().ok_or_else(|| anyhow::anyhow!("no error pipe"))?;
    let out = std::thread::spawn(move || {
        let mut buf = Vec::new();
        let _ = (&mut stdout).take(max).read_to_end(&mut buf);
        let _ = std::io::copy(&mut stdout, &mut std::io::sink());
        buf
    });
    let err = std::thread::spawn(move || {
        let mut buf = Vec::new();
        let _ = (&mut stderr).take(4096).read_to_end(&mut buf);
        let _ = std::io::copy(&mut stderr, &mut std::io::sink());
        buf
    });
    let began = std::time::Instant::now();
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break Some(status),
            Ok(None) => {}
            Err(e) => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(e.into());
            }
        }
        if began.elapsed() >= limit {
            let _ = child.kill();
            let _ = child.wait();
            break None;
        }
        std::thread::sleep(std::time::Duration::from_millis(20));
    };
    let out = out.join().unwrap_or_default();
    let err = err.join().unwrap_or_default();
    let Some(status) = status else {
        anyhow::bail!("it took longer than {} s", limit.as_secs());
    };
    if !status.success() {
        let why = String::from_utf8_lossy(&err);
        let why = why.trim().lines().last().unwrap_or("no reason given");
        anyhow::bail!("{why}");
    }
    Ok(String::from_utf8_lossy(&out).into_owned())
}

fn tidy(text: &str) -> String {
    let mut out = String::new();
    let mut blank = 0;
    for line in text.replace('\u{c}', "\n").lines() {
        let line = line.trim_end();
        if line.trim().is_empty() {
            blank += 1;
            continue;
        }
        if !out.is_empty() {
            out.push_str(if blank > 0 { "\n\n" } else { "\n" });
        }
        blank = 0;
        out.push_str(line);
    }
    out
}

pub fn head(text: &str, max: usize) -> std::borrow::Cow<'_, str> {
    if text.chars().count() <= max {
        return text.into();
    }
    let cut = text.char_indices().nth(max).map_or(text.len(), |(i, _)| i);
    let kept = &text[..cut];
    let end = match kept.rfind('\n') {
        Some(i) if i > cut / 2 => i,
        _ => cut,
    };
    format!("{}\n[…the rest is cut for length]", kept[..end].trim_end()).into()
}

fn percent_decode(rest: &str) -> Option<Vec<u8>> {
    let bytes = rest.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' {
            let hex = std::str::from_utf8(bytes.get(i + 1..i + 3)?).ok()?;
            out.push(u8::from_str_radix(hex, 16).ok()?);
            i += 3;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    Some(out)
}

pub fn windows_path_from_uri(uri: &str) -> Option<String> {
    let rest = uri.strip_prefix("file://")?;
    let rest = match rest.strip_prefix("//") {
        Some(unc) => unc.strip_prefix('/').unwrap_or(unc),
        None => rest,
    };
    let (host, path) = match rest.find('/') {
        Some(i) => (&rest[..i], &rest[i..]),
        None => (rest, ""),
    };
    let path = String::from_utf8(percent_decode(path)?).ok()?;
    let host = String::from_utf8(percent_decode(host)?).ok()?;
    let b = path.as_bytes();
    if host.is_empty() || host.eq_ignore_ascii_case("localhost") {
        let drive = b.len() >= 3 && b[0] == b'/' && b[1].is_ascii_alphabetic() && b[2] == b':';
        if !drive || (b.len() > 3 && b[3] != b'/') {
            return None;
        }
        let tail = if b.len() == 3 { "\\" } else { &path[3..] };
        return Some(format!("{}{}", &path[1..3], tail.replace('/', "\\")));
    }
    let named = host.bytes().all(|c| c.is_ascii_alphanumeric() || b"-._".contains(&c));
    if !named || host.bytes().all(|c| c == b'.') || path.len() <= 1 {
        return None;
    }
    Some(format!("\\\\{host}{}", path.replace('/', "\\")))
}

pub fn from_uri(uri: &str) -> Option<PathBuf> {
    #[cfg(unix)]
    {
        use std::os::unix::ffi::OsStringExt;
        let out = percent_decode(uri.strip_prefix("file://")?)?;
        Some(PathBuf::from(std::ffi::OsString::from_vec(out)))
    }
    #[cfg(windows)]
    return windows_path_from_uri(uri).map(PathBuf::from);
    #[cfg(not(any(unix, windows)))]
    String::from_utf8(percent_decode(uri.strip_prefix("file://")?)?).ok().map(PathBuf::from)
}

#[cfg(not(target_os = "linux"))]
pub async fn choose(_title: &str) -> anyhow::Result<Option<PathBuf>> {
    anyhow::bail!("the file picker is not available on this OS yet")
}

#[cfg(target_os = "linux")]
pub async fn choose(title: &str) -> anyhow::Result<Option<PathBuf>> {
    use ashpd::desktop::file_chooser::{FileFilter, SelectedFiles};
    let picked = SelectedFiles::open_file()
        .title(title)
        .modal(false)
        .filter(FileFilter::new("PDF, Markdown, text").glob("*.pdf").glob("*.md").glob("*.txt"))
        .send()
        .await?
        .response();
    match picked {
        Ok(files) => Ok(files.uris().first().and_then(|u| from_uri(u.as_str()))),
        Err(ashpd::Error::Response(ashpd::desktop::ResponseError::Cancelled)) => Ok(None),
        Err(e) => Err(e.into()),
    }
}

pub type Outcome = (Doc, Result<Option<usize>, String>);

#[derive(Clone, Default)]
pub struct Importer {
    pub last: std::sync::Arc<std::sync::Mutex<Option<Outcome>>>,
    pub busy: std::sync::Arc<std::sync::atomic::AtomicBool>,
}

impl Importer {
    pub fn import(
        &self,
        dir: PathBuf,
        doc: Doc,
        path: Option<PathBuf>,
        title: String,
        done: impl FnOnce() + Send + 'static,
    ) {
        use std::sync::atomic::Ordering;
        if self.busy.swap(true, Ordering::SeqCst) {
            return;
        }
        let (last, busy) = (self.last.clone(), self.busy.clone());
        let spawned = std::thread::Builder::new().name("lma-docs".into()).spawn(move || {
            let path = match path {
                Some(p) => Ok(Some(p)),
                None => tokio::runtime::Builder::new_current_thread()
                    .enable_all()
                    .build()
                    .map_err(anyhow::Error::from)
                    .and_then(|rt| rt.block_on(choose(&title))),
            };
            let outcome = match path {
                Ok(Some(p)) => import(&dir, doc, &p).map(Some).map_err(|e| format!("{e:#}")),
                Ok(None) => Ok(None),
                Err(e) => Err(format!("file chooser: {e:#}")),
            };
            *last.lock().expect("import outcome lock") = Some((doc, outcome));
            busy.store(false, Ordering::SeqCst);
            done();
        });
        if spawned.is_err() {
            self.busy.store(false, Ordering::SeqCst);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scratch(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("lma-context-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    #[test]
    fn text_is_kept_tidy_with_one_blank_line_at_most() {
        assert_eq!(tidy("  a  \n\n\n\nb\u{c}c\n\n"), "  a\n\nb\nc");
        assert_eq!(tidy("\n\n  \n"), "");
        assert_eq!(tidy("one"), "one");
    }

    #[test]
    fn a_markdown_cv_is_imported_shown_and_forgotten() {
        let d = scratch("md");
        let src = d.join("Мой CV.md");
        std::fs::write(&src, "# Иван\n\n\n\nGo, 6 лет  \n").unwrap();
        let store = d.join("store");
        assert_eq!(import(&store, Doc::Cv, &src).unwrap(), "# Иван\n\nGo, 6 лет".chars().count());
        assert_eq!(load(&store).cv, "# Иван\n\nGo, 6 лет");
        assert_eq!(load(&store).client, "", "the other document is untouched");
        assert_eq!(status(&store, Doc::Cv), Some(("Мой CV.md".into(), 17)));
        assert_eq!(status(&store, Doc::Client), None);
        std::fs::remove_file(&src).unwrap();
        assert_eq!(load(&store).cv, "# Иван\n\nGo, 6 лет", "kept after the original goes");
        remove(&store, Doc::Cv).unwrap();
        assert_eq!(load(&store), Docs::default());
        remove(&store, Doc::Cv).unwrap();
        let _ = std::fs::remove_dir_all(&d);
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn a_pdf_gives_its_text() {
        let d = scratch("pdf");
        let src = d.join("cv.pdf");
        std::fs::write(&src, tiny_pdf("Backend developer, Go")).unwrap();
        import(&d, Doc::Client, &src).unwrap();
        assert_eq!(load(&d).client, "Backend developer, Go");
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn what_holds_no_text_is_refused_and_the_old_document_stays() {
        let d = scratch("bad");
        let good = d.join("cv.txt");
        std::fs::write(&good, "Go").unwrap();
        import(&d.join("s"), Doc::Cv, &good).unwrap();
        let blank = d.join("blank.md");
        std::fs::write(&blank, "\n \n").unwrap();
        let binary = d.join("photo.txt");
        std::fs::write(&binary, [0xff, 0xfe, 0x00]).unwrap();
        let word = d.join("cv.docx");
        std::fs::write(&word, "PK").unwrap();
        let broken = d.join("broken.pdf");
        std::fs::write(&broken, "not a pdf").unwrap();
        let missing = std::fs::read(d.join("gone.md")).unwrap_err().to_string();
        let missing = missing.split(" (os error").next().unwrap().to_owned();
        for (src, says) in [
            (&blank, "no text"),
            (&binary, "not UTF-8"),
            (&word, ".docx is not supported"),
            (&broken, "pdftotext"),
            (&d.join("gone.md"), missing.as_str()),
        ] {
            if src == &broken && cfg!(not(target_os = "linux")) {
                continue;
            }
            let e = format!("{:#}", import(&d.join("s"), Doc::Cv, src).unwrap_err());
            assert!(e.contains(says), "{src:?}: {e}");
        }
        assert_eq!(load(&d.join("s")).cv, "Go");
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn each_profile_has_a_folder_of_its_own_whatever_its_name() {
        assert_eq!(dir_for(""), dir());
        let a = dir_for("Яндекс, backend");
        let b = dir_for("Яндекс, frontend");
        let c = dir_for("Acme Corp");
        assert!(a != b && b != c && a.starts_with(dir().join("profiles")));
        assert!(c.file_name().unwrap().to_string_lossy().starts_with("acme-corp-"));
        assert_eq!(dir_for("Acme Corp"), c, "the same name, the same folder");
        assert!(!dir_for("../../etc").to_string_lossy().contains(".."), "no way out of the store");
    }

    #[test]
    fn a_profile_without_its_own_document_takes_the_default_ones() {
        let root = scratch("profiles");
        std::fs::write(root.join("cv.txt"), "CV из основного").unwrap();
        std::fs::write(root.join("client.txt"), "Клиент основной").unwrap();
        let mine = dir_in(&root, "Яндекс");
        std::fs::create_dir_all(&mine).unwrap();
        std::fs::write(mine.join("client.txt"), "Клиент профиля").unwrap();
        let got = load_in(&root, "Яндекс");
        assert_eq!(got.cv, "CV из основного", "none of its own: the default one's");
        assert_eq!(got.client, "Клиент профиля", "its own wins");
        assert_eq!(load_in(&root, "").client, "Клиент основной");
        assert_eq!(load_in(&root, "Другой"), load(&root), "an empty profile is the default");
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn a_long_document_is_cut_at_a_line_end_with_a_mark() {
        assert_eq!(head("short", 5), "short");
        let text = "первая строка\nвторая строка\nтретья";
        assert_eq!(head(text, 20), "первая строка\n[…the rest is cut for length]");
        assert_eq!(head("абвгдежзик", 4), "абвг\n[…the rest is cut for length]", "no line end");
        assert_eq!(head("", 0), "");
    }

    #[test]
    fn a_windows_file_uri_becomes_a_drive_or_share_path() {
        let w = windows_path_from_uri;
        assert_eq!(
            w("file:///C:/Users/me/%D0%9C%D0%BE%D0%B9%20CV.pdf").as_deref(),
            Some(r"C:\Users\me\Мой CV.pdf")
        );
        assert_eq!(w("file:///d:/a.md").as_deref(), Some(r"d:\a.md"));
        assert_eq!(w("file:///C:").as_deref(), Some(r"C:\"));
        assert_eq!(w("file:///C:/").as_deref(), Some(r"C:\"));
        assert_eq!(w("file://localhost/C:/x.txt").as_deref(), Some(r"C:\x.txt"));
        assert_eq!(
            w("file://server/share/dir/a.pdf").as_deref(),
            Some(r"\\server\share\dir\a.pdf")
        );
        assert_eq!(w("file:///home/me/a.pdf"), None);
        assert_eq!(w("file:///C:x"), None);
        assert_eq!(w("file:///"), None);
        assert_eq!(w("file://server"), None);
        assert_eq!(w("file:///C:/a%2"), None);
        assert_eq!(w("file:///C:/a%FF"), None);
        assert_eq!(w("https://x/C:/y.pdf"), None);
        assert_eq!(w("file:////srv/share/a.pdf").as_deref(), Some(r"\\srv\share\a.pdf"));
        assert_eq!(w("file://///srv/share/a.pdf").as_deref(), Some(r"\\srv\share\a.pdf"));
        assert_eq!(w("file://my-pc.lan/s/a.pdf").as_deref(), Some(r"\\my-pc.lan\s\a.pdf"));
        assert_eq!(w("file://C:/x.pdf"), None);
        assert_eq!(w("file://./pipe/foo"), None);
        assert_eq!(w("file://../s/a"), None);
        assert_eq!(w("file://%3F/C:/a"), None);
        assert_eq!(w("file://a%2Fb/s/a"), None);
        assert_eq!(w("file:////C:/x"), None);
    }

    #[cfg(unix)]
    #[test]
    fn a_file_uri_becomes_its_path() {
        assert_eq!(
            from_uri("file:///home/me/%D0%9C%D0%BE%D0%B9%20CV.pdf"),
            Some(PathBuf::from("/home/me/Мой CV.pdf"))
        );
        assert_eq!(from_uri("file:///a/b.md"), Some(PathBuf::from("/a/b.md")));
        assert_eq!(from_uri("file:///a%2"), None, "a cut escape");
        assert_eq!(from_uri("file:///a%zz"), None);
        assert_eq!(from_uri("https://x/y.pdf"), None);
    }

    #[test]
    fn the_built_in_reader_gets_cyrillic_and_latin_text_from_a_pdf() {
        let src = Path::new(env!("CARGO_MANIFEST_DIR")).join("testdata/cv-ru.pdf");
        let text = pdf_text(&src).unwrap();
        assert!(text.contains("Резюме: Иван Петров"), "{text:?}");
        assert!(text.contains("Backend developer, Go и Rust"), "{text:?}");
        assert!(text.contains("Опыт работы: пять лет"), "{text:?}");
        let d = scratch("pdf-ascii");
        let plain = d.join("plain.pdf");
        std::fs::write(&plain, tiny_pdf("Backend developer, Go")).unwrap();
        assert!(pdf_text(&plain).unwrap().contains("Backend developer, Go"));
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn a_damaged_or_fake_pdf_is_an_error_not_a_crash() {
        let d = scratch("pdf-bad");
        let whole = tiny_pdf("Backend developer, Go");
        let cases: [(&str, Vec<u8>); 4] = [
            ("empty", Vec::new()),
            ("words", b"not a pdf".to_vec()),
            ("cut", whole[..whole.len() / 2].to_vec()),
            ("header only", b"%PDF-1.7\n%%EOF\n".to_vec()),
        ];
        for (name, bytes) in cases {
            let src = d.join("x.pdf");
            std::fs::write(&src, bytes).unwrap();
            assert!(pdf_text(&src).is_err(), "{name}");
        }
        assert!(pdf_text(&d.join("gone.pdf")).is_err(), "a missing file");
        let _ = std::fs::remove_dir_all(&d);
    }

    #[cfg(unix)]
    fn sh(script: &str) -> Command {
        let mut cmd = Command::new("sh");
        cmd.args(["-c", script]);
        cmd
    }

    #[cfg(unix)]
    #[test]
    fn a_reader_process_gives_its_output_or_its_last_complaint() {
        let limit = std::time::Duration::from_secs(10);
        assert_eq!(run_bounded(sh("printf 'Резюме\nGo'"), limit, 1024).unwrap(), "Резюме\nGo");
        assert_eq!(run_bounded(sh("true"), limit, 1024).unwrap(), "");
        let e = run_bounded(sh("echo first >&2; echo 'bad xref' >&2; exit 1"), limit, 1024)
            .unwrap_err()
            .to_string();
        assert_eq!(e, "bad xref");
        let e = run_bounded(sh("exit 3"), limit, 1024).unwrap_err().to_string();
        assert_eq!(e, "no reason given");
    }

    #[cfg(unix)]
    #[test]
    fn a_reader_that_hangs_is_killed_at_the_limit() {
        let began = std::time::Instant::now();
        let e = run_bounded(sh("exec sleep 20"), std::time::Duration::from_millis(300), 1024)
            .unwrap_err()
            .to_string();
        assert!(e.contains("longer than"), "{e}");
        assert!(began.elapsed() < std::time::Duration::from_secs(5), "{:?}", began.elapsed());
    }

    #[cfg(unix)]
    #[test]
    fn a_reader_with_endless_output_is_cut_at_the_cap_without_stalling() {
        let began = std::time::Instant::now();
        let out = run_bounded(
            sh("head -c 3000000 /dev/zero | tr '\\0' a"),
            std::time::Duration::from_secs(10),
            1000,
        )
        .unwrap();
        assert_eq!(out.len(), 1000);
        assert!(out.chars().all(|c| c == 'a'));
        assert!(began.elapsed() < std::time::Duration::from_secs(5), "{:?}", began.elapsed());
    }

    fn tiny_pdf(text: &str) -> Vec<u8> {
        let stream = format!("BT /F1 12 Tf 72 720 Td ({text}) Tj ET");
        let objects = [
            "<< /Type /Catalog /Pages 2 0 R >>".to_owned(),
            "<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_owned(),
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Contents 4 0 R \
             /Resources << /Font << /F1 5 0 R >> >> >>"
                .to_owned(),
            format!("<< /Length {} >>\nstream\n{stream}\nendstream", stream.len()),
            "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>".to_owned(),
        ];
        let mut pdf = b"%PDF-1.4\n".to_vec();
        let mut offsets = Vec::new();
        for (i, o) in objects.iter().enumerate() {
            offsets.push(pdf.len());
            pdf.extend(format!("{} 0 obj\n{o}\nendobj\n", i + 1).bytes());
        }
        let xref = pdf.len();
        pdf.extend(format!("xref\n0 {}\n0000000000 65535 f \n", objects.len() + 1).bytes());
        for off in offsets {
            pdf.extend(format!("{off:010} 00000 n \n").bytes());
        }
        pdf.extend(
            format!(
                "trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF\n",
                objects.len() + 1
            )
            .bytes(),
        );
        pdf
    }
}
