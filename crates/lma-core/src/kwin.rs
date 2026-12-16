use ashpd::zbus;
use std::path::{Path, PathBuf};
use std::time::Duration;

const SERVICE: &str = "org.kde.KWin";
const PATH: &str = "/Scripting";
const INTERFACE: &str = "org.kde.kwin.Scripting";
const PLUGIN: &str = "lma-windows";
const WAIT: Duration = Duration::from_secs(3);

pub fn script(pid: u32, app_id: &str, hide: bool) -> String {
    let app = serde_json::to_string(app_id).expect("a string serializes");
    format!(
        "const PID = {pid};\n\
         const APP = {app};\n\
         const HIDE = {hide};\n\
         function own(w) {{\n\
         \x20   if (!w || w.pid !== PID || w.desktopFileName !== APP) return;\n\
         \x20   if (HIDE) w.excludeFromCapture = true;\n\
         \x20   if (String(w.caption).startsWith(\"mon=\")) {{\n\
         \x20       w.keepAbove = true;\n\
         \x20       w.onAllDesktops = true;\n\
         \x20       w.skipTaskbar = true;\n\
         \x20       w.skipPager = true;\n\
         \x20       w.skipSwitcher = true;\n\
         \x20   }}\n\
         }}\n\
         const all = workspace.windowList ? workspace.windowList() : workspace.clientList();\n\
         all.forEach(own);\n\
         (workspace.windowAdded || workspace.clientAdded).connect(own);\n"
    )
}

pub fn script_path(runtime: &Path) -> PathBuf {
    runtime.join("lma").join(format!("{PLUGIN}.js"))
}

static LOADED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

pub const NOTE_TOO_OLD: &str = "Оверлей виден при демонстрации экрана: этот KWin не умеет его скрывать (нужна Plasma 6.6 или новее), показывайте одно окно или пользуйтесь страницей на телефоне";
pub const NOTE_FAILED: &str = "Оверлей может быть виден при демонстрации экрана: KWin не принял правила окон, подробности в журнале";

#[derive(Debug)]
pub struct TooOld(pub u32, pub u32);

impl std::fmt::Display for TooOld {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "KWin {}.{} cannot hide windows from screen capture (Plasma 6.6 or newer can); \
             share a single window or use the phone page",
            self.0, self.1
        )
    }
}

impl std::error::Error for TooOld {}

pub fn note(e: &anyhow::Error) -> &'static str {
    if e.downcast_ref::<TooOld>().is_some() { NOTE_TOO_OLD } else { NOTE_FAILED }
}

pub async fn install(app_id: &str, hide: bool) -> anyhow::Result<()> {
    let runtime = lma_platform::paths::Paths::current()
        .runtime_dir()
        .ok_or_else(|| anyhow::anyhow!("XDG_RUNTIME_DIR is not set"))?;
    let conn = tokio::time::timeout(WAIT, zbus::Connection::session())
        .await
        .map_err(|_| anyhow::anyhow!("the session bus did not answer"))??;
    install_on(&conn, &script_path(&runtime), std::process::id(), app_id, hide).await
}

pub async fn install_on(
    conn: &zbus::Connection,
    file: &Path,
    pid: u32,
    app_id: &str,
    hide: bool,
) -> anyhow::Result<()> {
    apply(conn, file, pid, app_id, hide).await?;
    LOADED.store(true, std::sync::atomic::Ordering::SeqCst);
    if !hide {
        return Ok(());
    }
    let info = tokio::time::timeout(
        WAIT,
        conn.call_method(Some(SERVICE), "/KWin", Some(SERVICE), "supportInformation", &()),
    )
    .await;
    let version = match info {
        Ok(Ok(reply)) => reply.body().deserialize::<String>().ok().and_then(|t| version(&t)),
        _ => None,
    };
    match version {
        Some(v) if !hides_from_capture(v) => Err(TooOld(v.0, v.1).into()),
        _ => Ok(()),
    }
}

pub fn version(info: &str) -> Option<(u32, u32)> {
    let line = info.lines().find_map(|l| l.trim().strip_prefix("KWin version:"))?;
    let mut parts = line.trim().split('.').map(|p| p.parse::<u32>().ok());
    Some((parts.next()??, parts.next()??))
}

pub fn hides_from_capture(version: (u32, u32)) -> bool {
    version >= (6, 6)
}

pub fn unload_blocking() {
    if !LOADED.swap(false, std::sync::atomic::Ordering::SeqCst) {
        return;
    }
    let run = || {
        let Ok(rt) = tokio::runtime::Builder::new_current_thread().enable_all().build() else {
            return;
        };
        rt.block_on(async {
            let Ok(Ok(conn)) = tokio::time::timeout(WAIT, zbus::Connection::session()).await else {
                return;
            };
            let _ = unload(&conn).await;
        });
    };
    std::thread::scope(|s| {
        s.spawn(run);
    });
}

pub async fn unload(conn: &zbus::Connection) -> anyhow::Result<()> {
    call(conn, "unloadScript", &(PLUGIN,)).await.map(drop)
}

pub async fn apply(
    conn: &zbus::Connection,
    file: &Path,
    pid: u32,
    app_id: &str,
    hide: bool,
) -> anyhow::Result<()> {
    if let Some(dir) = file.parent() {
        std::fs::create_dir_all(dir)?;
    }
    std::fs::write(file, script(pid, app_id, hide))?;
    let path = file.to_str().ok_or_else(|| anyhow::anyhow!("script path is not UTF-8"))?;
    unload(conn).await?;
    let id: i32 = call(conn, "loadScript", &(path, PLUGIN)).await?.body().deserialize()?;
    anyhow::ensure!(id >= 0, "KWin refused the window script");
    call(conn, "start", &()).await?;
    Ok(())
}

async fn call<B>(conn: &zbus::Connection, member: &str, body: &B) -> anyhow::Result<zbus::Message>
where
    B: serde::Serialize + zbus::zvariant::DynamicType,
{
    let reply = conn.call_method(Some(SERVICE), PATH, Some(INTERFACE), member, body);
    tokio::time::timeout(WAIT, reply)
        .await
        .map_err(|_| anyhow::anyhow!("KWin did not answer {member}"))?
        .map_err(Into::into)
}

#[cfg(test)]
mod tests {
    use super::*;
    use futures_util::StreamExt;
    use std::sync::{Arc, Mutex};

    #[test]
    fn an_app_id_cannot_break_out_of_the_script_string() {
        let s = script(1, "a\";workspace.x();\"", true);
        assert!(s.contains(r#"const APP = "a\";workspace.x();\"";"#), "{s}");
    }

    #[test]
    fn the_version_is_read_from_the_support_information() {
        let info = "KWin Support Information:\n\nVersion\n=======\nKWin version: 6.8.1\nQt Version: 6.11.2\n";
        assert_eq!(version(info), Some((6, 8)));
        assert_eq!(version("KWin version: 5.27.11"), Some((5, 27)));
        assert_eq!(version("KWin version: 6"), None);
        assert_eq!(version("KWin version: six.one"), None);
        assert_eq!(version("Qt Version: 6.11.2"), None);
        assert_eq!(version(""), None);
    }

    #[test]
    fn only_plasma_6_6_and_newer_can_hide_a_window_from_capture() {
        assert!(!hides_from_capture((5, 27)));
        assert!(!hides_from_capture((6, 5)));
        assert!(hides_from_capture((6, 6)));
        assert!(hides_from_capture((6, 8)));
        assert!(hides_from_capture((7, 0)));
    }

    #[test]
    fn the_script_finds_windows_on_plasma_5_and_6() {
        let s = script(1, "x", true);
        assert!(
            s.contains("workspace.windowList ? workspace.windowList() : workspace.clientList()")
        );
        assert!(s.contains("(workspace.windowAdded || workspace.clientAdded).connect(own);"));
    }

    #[test]
    fn the_script_touches_only_our_windows_and_hides_them_only_when_asked() {
        let on = script(4242, "io.github.sidepanel.App", true);
        assert!(on.contains("const PID = 4242;"));
        assert!(on.contains("const APP = \"io.github.sidepanel.App\";"));
        assert!(on.contains("w.pid !== PID || w.desktopFileName !== APP) return;"));
        assert!(on.contains("const HIDE = true;"));
        assert!(on.contains("all.forEach(own);"));
        let off = script(7, "x", false);
        assert!(off.contains("const HIDE = false;"));
        assert!(
            off.contains("w.keepAbove = true;"),
            "the overlay stays on top without stealth too"
        );
    }

    struct Bus {
        daemon: std::process::Child,
        address: String,
    }

    impl Drop for Bus {
        fn drop(&mut self) {
            let _ = self.daemon.kill();
            let _ = self.daemon.wait();
        }
    }

    fn bus() -> Option<Bus> {
        use std::io::BufRead;
        let mut daemon = std::process::Command::new("dbus-daemon")
            .args(["--session", "--nofork", "--print-address=1"])
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::null())
            .spawn()
            .ok()?;
        let mut address = String::new();
        let out = daemon.stdout.take()?;
        std::io::BufReader::new(out).read_line(&mut address).ok()?;
        Some(Bus { daemon, address: address.trim().to_owned() })
    }

    async fn connect(bus: &Bus) -> zbus::Connection {
        zbus::connection::Builder::address(bus.address.as_str()).unwrap().build().await.unwrap()
    }

    async fn fake_kwin(
        bus: &Bus,
        load_id: Option<i32>,
        kwin: &'static str,
    ) -> Arc<Mutex<Vec<String>>> {
        let conn = connect(bus).await;
        conn.request_name(SERVICE).await.unwrap();
        let calls = Arc::new(Mutex::new(Vec::new()));
        let seen = calls.clone();
        tokio::spawn(async move {
            let mut stream = zbus::MessageStream::from(&conn);
            while let Some(Ok(msg)) = stream.next().await {
                if msg.message_type() != zbus::message::Type::MethodCall {
                    continue;
                }
                let header = msg.header();
                let member = header.member().map(|m| m.to_string()).unwrap_or_default();
                let at = format!(
                    "{}:{}",
                    header.path().map(|p| p.to_string()).unwrap_or_default(),
                    header.interface().map(|i| i.to_string()).unwrap_or_default()
                );
                let args = match member.as_str() {
                    "loadScript" => {
                        let (p, n): (String, String) = msg.body().deserialize().unwrap();
                        let text = std::fs::read_to_string(&p).unwrap_or_default();
                        format!("{p}|{n}|{}", text.lines().next().unwrap_or_default())
                    }
                    "unloadScript" => msg.body().deserialize::<String>().unwrap(),
                    _ => String::new(),
                };
                seen.lock().unwrap().push(format!("{at} {member} {args}"));
                let _ = match member.as_str() {
                    "loadScript" => match load_id {
                        Some(id) => conn.reply(&header, &id).await,
                        None => continue,
                    },
                    "unloadScript" => conn.reply(&header, &false).await,
                    "supportInformation" => {
                        conn.reply(&header, &format!("Version\n=======\nKWin version: {kwin}\n"))
                            .await
                    }
                    _ => conn.reply(&header, &()).await,
                };
            }
        });
        calls
    }

    fn scratch(name: &str) -> PathBuf {
        std::env::temp_dir().join(format!("lma-kwin-{name}-{}", std::process::id()))
    }

    #[tokio::test]
    async fn the_script_is_replaced_loaded_and_started_in_that_order() {
        let Some(bus) = bus() else { return };
        let calls = fake_kwin(&bus, Some(3), "6.8.1").await;
        let dir = scratch("ok");
        let file = script_path(&dir);
        let conn = connect(&bus).await;
        apply(&conn, &file, 4242, "x", true).await.unwrap();
        let want = [
            format!("/Scripting:{INTERFACE} unloadScript {PLUGIN}"),
            format!(
                "/Scripting:{INTERFACE} loadScript {}|{PLUGIN}|const PID = 4242;",
                file.display()
            ),
            format!("/Scripting:{INTERFACE} start "),
        ];
        assert_eq!(*calls.lock().unwrap(), want);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn a_refused_script_is_an_error_and_nothing_is_started() {
        let Some(bus) = bus() else { return };
        let calls = fake_kwin(&bus, Some(-1), "6.8.1").await;
        let dir = scratch("refused");
        let conn = connect(&bus).await;
        let e = apply(&conn, &script_path(&dir), 1, "x", true).await.expect_err("refused");
        assert_eq!(note(&e), NOTE_FAILED);
        assert!(!calls.lock().unwrap().iter().any(|c| c.ends_with("start ")));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn a_kwin_that_never_answers_is_an_error_not_a_hang() {
        let Some(bus) = bus() else { return };
        let _calls = fake_kwin(&bus, None, "6.8.1").await;
        let dir = scratch("silent");
        let conn = connect(&bus).await;
        let began = std::time::Instant::now();
        let done = tokio::time::timeout(
            WAIT + Duration::from_secs(2),
            apply(&conn, &script_path(&dir), 1, "x", true),
        )
        .await;
        assert!(matches!(done, Ok(Err(_))), "{done:?}");
        assert!(began.elapsed() >= WAIT);
        let _ = std::fs::remove_dir_all(&dir);
    }

    async fn installed(
        kwin: &'static str,
        hide: bool,
    ) -> Option<(anyhow::Result<()>, Vec<String>)> {
        let bus = bus()?;
        let calls = fake_kwin(&bus, Some(1), kwin).await;
        let dir = scratch(&format!("v{kwin}{hide}"));
        let conn = connect(&bus).await;
        let done = install_on(&conn, &script_path(&dir), 1, "x", hide).await;
        let _ = std::fs::remove_dir_all(&dir);
        let got = calls.lock().unwrap().clone();
        Some((done, got))
    }

    #[tokio::test]
    async fn an_older_kwin_keeps_the_window_rules_but_says_it_cannot_hide() {
        let Some((done, calls)) = installed("6.3.6", true).await else { return };
        let e = done.expect_err("an old KWin must be reported");
        assert!(format!("{e:#}").contains("KWin 6.3 cannot hide"), "{e:#}");
        assert_eq!(note(&e), NOTE_TOO_OLD);
        assert!(calls.iter().any(|c| c.ends_with("start ")), "{calls:?}");
    }

    #[tokio::test]
    async fn a_current_kwin_or_no_stealth_is_not_reported() {
        let Some((done, _)) = installed("6.8.1", true).await else { return };
        assert!(done.is_ok(), "{done:?}");
        let (done, _) = installed("6.3.6", false).await.unwrap();
        assert!(done.is_ok(), "{done:?}");
    }
}
