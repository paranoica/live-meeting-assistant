use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::Mutex;

use ashpd::desktop::global_shortcuts::{
    BindShortcutsOptions, ConfigureShortcutsOptions, GlobalShortcuts, NewShortcut,
};
use ashpd::desktop::screenshot::{ScreenshotOptions, ScreenshotProxy};
use ashpd::zbus;
use futures_util::StreamExt;
use tokio::sync::{mpsc, watch};

use crate::control::Command;

pub const APP_ID: &str = "io.github.sidepanel.App";

/// A previous app-id. Startup removes its leftover desktop entry and `cleanup` clears
/// its stored screenshot permission.
const LEGACY_APP_ID: &str = "io.github.paranoica.Lma";

static LAST_ACTIVATION_TOKEN: Mutex<Option<String>> = Mutex::new(None);

pub fn set_activation_token(token: Option<String>) {
    if let Ok(mut g) = LAST_ACTIVATION_TOKEN.lock() {
        *g = token;
    }
}

pub fn take_activation_token() -> Option<String> {
    LAST_ACTIVATION_TOKEN.lock().ok().and_then(|mut g| g.take())
}

fn applications_dir() -> anyhow::Result<PathBuf> {
    applications_dir_in(&lma_platform::paths::Paths::current())
}

pub(crate) fn applications_dir_in(paths: &lma_platform::paths::Paths) -> anyhow::Result<PathBuf> {
    let base = paths
        .data_home()
        .ok_or_else(|| anyhow::anyhow!("neither XDG_DATA_HOME nor HOME is set"))?;
    Ok(base.join("applications"))
}

fn desktop_file_path() -> anyhow::Result<PathBuf> {
    Ok(applications_dir()?.join(format!("{APP_ID}.desktop")))
}

/// Remove the desktop entry from the previous app-id. Best-effort, silent when absent.
pub fn remove_legacy_desktop() {
    if let Ok(dir) = applications_dir() {
        let legacy = dir.join(format!("{LEGACY_APP_ID}.desktop"));
        if let Err(e) = drop_file(&legacy) {
            tracing::warn!("could not remove {}: {e}", legacy.display());
        }
    }
}

pub fn ensure_desktop_file() -> anyhow::Result<PathBuf> {
    let path = desktop_file_path()?;
    let entry = desktop_entry(&std::env::current_exe()?.to_string_lossy());

    if std::fs::read_to_string(&path).ok().as_deref() != Some(entry.as_str()) {
        std::fs::create_dir_all(path.parent().expect("has parent"))?;
        std::fs::write(&path, entry)?;
        tracing::info!("wrote {}", path.display());
    }
    Ok(path)
}

fn desktop_entry(exe: &str) -> String {
    let quoted = format!("\"{}\"", exe.replace('\\', "\\\\").replace('"', "\\\""));
    format!(
        "[Desktop Entry]\nType=Application\nName={name}\nComment=Live Meeting Assistant\n\
         Exec={quoted} run\nTerminal=false\nNoDisplay=true\nCategories=Utility;\n",
        name = crate::config::BRAND
    )
}

const PORTAL_WAIT: std::time::Duration = std::time::Duration::from_secs(5);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Registration {
    Pending,
    Stalled,
    Done,
}

/// A session-bus connection that registers itself with xdg-desktop-portal in the
/// background. The portal ties every later call on the connection to the app id it
/// registered, so portal calls wait for the registration instead of racing it.
#[derive(Clone)]
pub struct Portal {
    conn: zbus::Connection,
    state: watch::Receiver<Registration>,
}

impl Portal {
    fn start(conn: zbus::Connection, stall_after: std::time::Duration) -> Self {
        let (tx, state) = watch::channel(Registration::Pending);
        let registering = conn.clone();
        tokio::spawn(async move {
            let registration = register(&registering);
            tokio::pin!(registration);
            if tokio::time::timeout(stall_after, &mut registration).await.is_err() {
                tracing::warn!(
                    "xdg-desktop-portal has not answered in {}s; hotkeys and screenshots wait \
                     for it. If it stays silent, run `systemctl --user restart \
                     xdg-desktop-portal` and restart this app",
                    stall_after.as_secs()
                );
                let _ = tx.send(Registration::Stalled);
                registration.await;
                tracing::info!("xdg-desktop-portal answered; registration done");
            }
            let _ = tx.send(Registration::Done);
        });
        Self { conn, state }
    }

    async fn registered(&self) -> anyhow::Result<()> {
        let mut state = self.state.clone();
        state
            .wait_for(|s| *s == Registration::Done)
            .await
            .map(|_| ())
            .map_err(|_| anyhow::anyhow!("portal registration task ended"))
    }

    pub(crate) async fn usable(&self) -> bool {
        let mut state = self.state.clone();
        matches!(
            state.wait_for(|s| *s != Registration::Pending).await.map(|s| *s),
            Ok(Registration::Done)
        )
    }
}

pub async fn connect() -> anyhow::Result<Portal> {
    let conn =
        tokio::time::timeout(PORTAL_WAIT, zbus::Connection::session()).await.map_err(|_| {
            anyhow::anyhow!("the session bus did not answer in {}s", PORTAL_WAIT.as_secs())
        })??;
    Ok(Portal::start(conn, PORTAL_WAIT))
}

async fn register(conn: &zbus::Connection) {
    let result = match APP_ID.try_into() {
        Ok(id) => ashpd::register_host_app_with_connection(conn.clone(), id).await,
        Err(e) => Err(e),
    };
    if let Err(e) = result {
        tracing::warn!("portal host registration failed (older portal?): {e}");
    }
}

#[derive(Clone)]
pub struct Shortcut {
    pub id: &'static str,
    pub description: &'static str,
    pub trigger: String,
    pub command: Command,
}

/// Whether `e` is the user turning down GNOME's shortcut dialog.
pub fn denied(e: &anyhow::Error) -> bool {
    matches!(
        e.downcast_ref::<ashpd::Error>(),
        Some(ashpd::Error::Response(ashpd::desktop::ResponseError::Cancelled))
    )
}

const APPROVAL_WAIT: std::time::Duration = std::time::Duration::from_secs(4);

/// The keys the running shortcut loop should hold. Only the latest wish matters, so it
/// travels over a `watch` channel and a burst of changes cannot overflow anything.
#[derive(Clone, Default)]
pub struct Wish {
    /// Every action, unbound ones with an empty trigger.
    pub shortcuts: Vec<Shortcut>,
    /// The settings window is capturing a key, so every key is released meanwhile.
    pub suspended: bool,
}

const REBIND_SERVICE: &str = "org.freedesktop.impl.portal.desktop.gnome";
const REBIND_PATH: &str = "/org/gnome/globalshortcuts";
const REBIND_WAIT: std::time::Duration = std::time::Duration::from_secs(5);

/// Bind the wished shortcuts and forward their activations to `tx`, then follow every
/// later wish. The keys are first stored where GNOME keeps the ones a user approved, so
/// GNOME takes them without its approval dialog. `waiting(true)` fires when GNOME has not
/// answered the binding within a few seconds, which in practice means that dialog is
/// open after all; `waiting(false)` follows once the binding settles either way.
pub async fn run_shortcuts(
    connection: Portal,
    bound_to: impl Fn(BTreeMap<String, String>),
    waiting: impl Fn(bool),
    tx: mpsc::Sender<Command>,
    configure: mpsc::Receiver<()>,
    wish: watch::Receiver<Wish>,
) -> anyhow::Result<()> {
    let store = |list: &[Shortcut]| crate::gnome_keys::store_global(APP_ID, list);
    let channels = (tx, configure, wish);
    shortcuts_loop(connection, store, bound_to, waiting, APPROVAL_WAIT, channels).await
}

/// What GNOME is handed for `list`: the bound actions with their keys, or, while a key is
/// being captured or when nothing is bound, every action with none. The list is never
/// empty, because GNOME then marks the session unbound and stops releasing its keys.
fn rebind_entries(
    list: &[Shortcut],
    suspended: bool,
) -> Vec<(&'static str, &'static str, Vec<String>)> {
    let bound: Vec<_> = list.iter().filter(|s| !s.trigger.is_empty()).collect();
    if suspended || bound.is_empty() {
        list.iter().map(|s| (s.id, s.description, vec![])).collect()
    } else {
        bound.into_iter().map(|s| (s.id, s.description, vec![s.trigger.clone()])).collect()
    }
}

/// Hand GNOME's portal new keys for the session it already holds for this app, the call
/// GNOME Settings makes after a user edits an app's shortcuts.
async fn push_rebind(
    conn: &zbus::Connection,
    list: &[Shortcut],
    suspended: bool,
) -> anyhow::Result<()> {
    use std::collections::HashMap;
    use zbus::zvariant::Value;
    let body: Vec<(&str, HashMap<&str, Value>)> = rebind_entries(list, suspended)
        .into_iter()
        .map(|(id, description, keys)| {
            let prefs = HashMap::from([
                ("description", Value::from(description)),
                ("shortcuts", Value::from(keys)),
            ]);
            (id, prefs)
        })
        .collect();
    let args = (APP_ID, body);
    let call = conn.call_method(
        Some(REBIND_SERVICE),
        REBIND_PATH,
        Some("org.gnome.GlobalShortcutsRebind"),
        "RebindShortcuts",
        &args,
    );
    tokio::time::timeout(REBIND_WAIT, call).await??;
    Ok(())
}

fn triggers(list: &[Shortcut]) -> Vec<(&str, &str)> {
    list.iter().map(|s| (s.id, s.trigger.as_str())).collect()
}

type Channels = (mpsc::Sender<Command>, mpsc::Receiver<()>, watch::Receiver<Wish>);

async fn shortcuts_loop(
    connection: Portal,
    store: impl Fn(&[Shortcut]) -> anyhow::Result<()>,
    bound_to: impl Fn(BTreeMap<String, String>),
    waiting: impl Fn(bool),
    approval_wait: std::time::Duration,
    (tx, mut configure, mut wish): Channels,
) -> anyhow::Result<()> {
    connection.registered().await?;
    let Wish { mut shortcuts, mut suspended } = wish.borrow_and_update().clone();
    if let Err(e) = store(&shortcuts) {
        tracing::warn!("could not store the shortcuts for GNOME: {e:#}");
    }
    let conn = connection.conn.clone();
    let portal = GlobalShortcuts::with_connection(connection.conn).await?;
    let wanted: Vec<NewShortcut> = shortcuts
        .iter()
        .filter(|s| !s.trigger.is_empty())
        .map(|s| NewShortcut::new(s.id, s.description).preferred_trigger(s.trigger.as_str()))
        .collect();
    let bind = async {
        let session = portal.create_session(Default::default()).await?;
        let bound = portal
            .bind_shortcuts(&session, &wanted, None, BindShortcutsOptions::default())
            .await?
            .response()?;
        anyhow::Ok((session, bound))
    };
    tokio::pin!(bind);
    let (session, bound) = match tokio::time::timeout(approval_wait, &mut bind).await {
        Ok(result) => result?,
        Err(_) => {
            tracing::info!("waiting for GNOME to approve the shortcuts");
            waiting(true);
            let result = bind.await;
            waiting(false);
            result?
        }
    };
    let labels = |list: &[ashpd::desktop::global_shortcuts::Shortcut]| {
        let mut labels = BTreeMap::new();
        for s in list.iter().filter(|s| !s.trigger_description().is_empty()) {
            tracing::info!("shortcut {}: {}", s.id(), s.trigger_description());
            labels.insert(s.id().to_owned(), crate::i18n::accel_label(s.trigger_description()));
        }
        labels
    };
    bound_to(labels(bound.shortcuts()));
    if suspended && let Err(e) = push_rebind(&conn, &shortcuts, true).await {
        tracing::warn!("GNOME did not release the shortcuts: {e:#}");
    }
    let mut activated = portal.receive_activated().await?;
    let mut changed = portal.receive_shortcuts_changed().await?;
    loop {
        tokio::select! {
            Some(event) = activated.next() => {
                let token = event
                    .options()
                    .get("activation_token")
                    .and_then(|v| v.try_clone().ok())
                    .and_then(|v| String::try_from(v).ok());
                set_activation_token(token);
                let Some(cmd) =
                    shortcuts.iter().find(|s| s.id == event.shortcut_id()).map(|s| s.command.clone())
                else {
                    continue;
                };
                if tx.send(cmd).await.is_err() {
                    break;
                }
            }
            Some(event) = changed.next() => {
                let map = labels(event.shortcuts());
                if !map.is_empty() {
                    bound_to(map);
                }
            }
            Some(()) = configure.recv() => {
                let options = ConfigureShortcutsOptions::default();
                if let Err(e) = portal.configure_shortcuts(&session, None, options).await {
                    tracing::warn!("cannot open GNOME's shortcut settings: {e}");
                }
            }
            Ok(()) = wish.changed() => {
                let next = wish.borrow_and_update().clone();
                let new_keys = triggers(&next.shortcuts) != triggers(&shortcuts);
                if new_keys {
                    if let Err(e) = store(&next.shortcuts) {
                        tracing::warn!("could not store the shortcuts for GNOME: {e:#}");
                    }
                    shortcuts = next.shortcuts;
                }
                if new_keys || next.suspended != suspended {
                    suspended = next.suspended;
                    if let Err(e) = push_rebind(&conn, &shortcuts, suspended).await {
                        tracing::warn!("GNOME did not take the shortcuts: {e:#}");
                    }
                }
            }
            else => break,
        }
    }
    drop(session);
    anyhow::bail!("the portal stopped sending shortcut events")
}

pub async fn screenshot(portal: &Portal) -> anyhow::Result<Vec<u8>> {
    if !portal.usable().await {
        anyhow::bail!("xdg-desktop-portal is not answering");
    }
    match shoot(&portal.conn).await {
        Ok(bytes) => Ok(bytes),
        Err(first) => {
            tracing::debug!("registered screenshot failed: {first:#}");
            let plain = zbus::Connection::session().await?;
            shoot(&plain).await.map_err(|e| {
                anyhow::anyhow!("{e:#}; run `lma setup` once to allow LMA screenshots")
            })
        }
    }
}

async fn shoot(conn: &zbus::Connection) -> anyhow::Result<Vec<u8>> {
    let portal = ScreenshotProxy::with_connection(conn.clone()).await?;
    let response = portal
        .screenshot(None, ScreenshotOptions::default().set_interactive(false).set_modal(false))
        .await?
        .response()?;
    let uri = url::Url::parse(response.uri().as_str())?;
    anyhow::ensure!(uri.scheme() == "file", "screenshot portal returned a non-file URI");
    let path =
        uri.to_file_path().map_err(|()| anyhow::anyhow!("screenshot URI is not a local path"))?;
    let bytes = tokio::fs::read(&path).await?;
    remove_if_ours(&path);
    Ok(bytes)
}

pub async fn grant_screenshot() -> anyhow::Result<()> {
    let conn = zbus::Connection::session().await?;
    conn.call_method(
        Some("org.freedesktop.impl.portal.PermissionStore"),
        "/org/freedesktop/impl/portal/PermissionStore",
        Some("org.freedesktop.impl.portal.PermissionStore"),
        "SetPermission",
        &("screenshot", true, "screenshot", APP_ID, vec!["yes"]),
    )
    .await?;
    Ok(())
}

async fn revoke_screenshot_for(app_id: &str) -> anyhow::Result<()> {
    let conn = zbus::Connection::session().await?;
    conn.call_method(
        Some("org.freedesktop.impl.portal.PermissionStore"),
        "/org/freedesktop/impl/portal/PermissionStore",
        Some("org.freedesktop.impl.portal.PermissionStore"),
        "SetPermission",
        &("screenshot", true, "screenshot", app_id, vec!["no"]),
    )
    .await?;
    Ok(())
}

pub async fn revoke_screenshot() -> anyhow::Result<()> {
    revoke_screenshot_for(APP_ID).await
}

fn drop_file(path: &std::path::Path) -> std::io::Result<bool> {
    match std::fs::remove_file(path) {
        Ok(()) => Ok(true),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(false),
        Err(e) => Err(e),
    }
}

fn drop_desktop_entry(path: &std::path::Path) {
    match drop_file(path) {
        Ok(true) => println!("removed desktop entry {}", path.display()),
        Ok(false) => println!("no desktop entry to remove ({})", path.display()),
        Err(e) => {
            tracing::warn!("could not remove {}: {e}", path.display());
            println!("could not remove desktop entry {}: {e}", path.display());
        }
    }
}

/// Undo what `lma setup` left behind: the desktop entry and the standing screenshot
/// permission, for the current and the previous app-id. Best-effort, so one failure
/// does not stop the others; the permission is revoked only here, never on shutdown.
pub async fn cleanup() {
    match applications_dir() {
        Ok(dir) => {
            drop_desktop_entry(&dir.join(format!("{APP_ID}.desktop")));
            drop_desktop_entry(&dir.join(format!("{LEGACY_APP_ID}.desktop")));
        }
        Err(e) => {
            tracing::warn!("desktop entry path: {e:#}");
            println!("skipped desktop entries: {e:#}");
        }
    }
    for app_id in [APP_ID, LEGACY_APP_ID] {
        match revoke_screenshot_for(app_id).await {
            Ok(()) => println!("revoked the screenshot permission for {app_id}"),
            Err(e) => {
                tracing::warn!("could not revoke screenshot permission for {app_id}: {e:#}");
                println!("could not revoke the screenshot permission for {app_id}: {e:#}");
            }
        }
    }
}

fn remove_if_ours(path: &std::path::Path) {
    let fresh = std::fs::metadata(path)
        .and_then(|m| m.modified())
        .ok()
        .and_then(|t| t.elapsed().ok())
        .is_some_and(|age| age.as_secs() < 30);
    let name = path.file_name().and_then(|n| n.to_str()).unwrap_or_default();
    if fresh
        && name.starts_with("Screenshot")
        && name.ends_with(".png")
        && let Err(e) = std::fs::remove_file(path)
    {
        tracing::debug!("could not remove {}: {e}", path.display());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn desktop_entry_quotes_the_path() {
        let e = desktop_entry("/home/u/my apps/lma");
        assert!(e.contains("Exec=\"/home/u/my apps/lma\" run\n"));
        assert!(e.starts_with("[Desktop Entry]\n"));
        let tricky = desktop_entry("/x/\"q\"");
        assert!(tricky.contains("Exec=\"/x/\\\"q\\\"\" run"));
    }

    #[test]
    fn cleanup_removes_the_desktop_file_and_is_a_no_op_when_absent() {
        let dir = std::env::temp_dir().join(format!("lma-cleanup-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join(format!("{APP_ID}.desktop"));
        std::fs::write(&path, b"x").unwrap();
        assert!(drop_file(&path).unwrap(), "an existing entry is removed");
        assert!(!path.exists());
        assert!(!drop_file(&path).unwrap(), "a second run finds nothing to remove");
        let _ = std::fs::remove_dir_all(&dir);
    }

    const STALL: std::time::Duration = std::time::Duration::from_millis(300);
    const NOW: Answer = Answer::After(std::time::Duration::ZERO);

    enum Answer {
        After(std::time::Duration),
        Never,
        Fail(std::time::Duration),
    }

    struct PrivateBus {
        daemon: std::process::Child,
        address: String,
    }

    impl PrivateBus {
        fn start() -> Option<Self> {
            use std::io::BufRead;
            let daemon = std::process::Command::new("dbus-daemon")
                .args(["--session", "--nofork", "--print-address=1"])
                .stdout(std::process::Stdio::piped())
                .stderr(std::process::Stdio::null())
                .spawn()
                .ok()?;
            let mut bus = Self { daemon, address: String::new() };
            let stdout = bus.daemon.stdout.take()?;
            std::io::BufReader::new(stdout).read_line(&mut bus.address).ok()?;
            bus.address = bus.address.trim().to_owned();
            (!bus.address.is_empty()).then_some(bus)
        }

        async fn connect(&self) -> zbus::Connection {
            zbus::connection::Builder::address(self.address.as_str())
                .unwrap()
                .build()
                .await
                .unwrap()
        }

        async fn fake_portal(
            &self,
            answer: impl Fn(&str, &str) -> Answer + Send + 'static,
        ) -> std::sync::Arc<Mutex<Vec<String>>> {
            let conn = self.connect().await;
            conn.request_name("org.freedesktop.portal.Desktop").await.unwrap();
            let calls = std::sync::Arc::new(Mutex::new(Vec::new()));
            let seen = calls.clone();
            tokio::spawn(async move {
                let mut stream = zbus::MessageStream::from(&conn);
                while let Some(Ok(msg)) = stream.next().await {
                    if msg.message_type() != zbus::message::Type::MethodCall {
                        continue;
                    }
                    let header = msg.header();
                    let member = header.member().map(|m| m.to_string()).unwrap_or_default();
                    let interface = if member == "GetAll" {
                        msg.body().deserialize::<String>().unwrap_or_default()
                    } else {
                        header.interface().map(|i| i.to_string()).unwrap_or_default()
                    };
                    let answer = answer(&member, &interface);
                    seen.lock().unwrap().push(member);
                    let conn = conn.clone();
                    match answer {
                        Answer::Never => {}
                        Answer::After(delay) => {
                            tokio::spawn(async move {
                                tokio::time::sleep(delay).await;
                                let _ = conn.reply(&msg.header(), &()).await;
                            });
                        }
                        Answer::Fail(delay) => {
                            tokio::spawn(async move {
                                tokio::time::sleep(delay).await;
                                let name = "org.freedesktop.DBus.Error.Failed";
                                let _ = conn.reply_error(&msg.header(), name, &"refused").await;
                            });
                        }
                    }
                }
            });
            calls
        }
    }

    impl Drop for PrivateBus {
        fn drop(&mut self) {
            let _ = self.daemon.kill();
            let _ = self.daemon.wait();
        }
    }

    fn called(calls: &Mutex<Vec<String>>, member: &str) -> Option<usize> {
        calls.lock().unwrap().iter().position(|m| m == member)
    }

    #[tokio::test]
    async fn a_silent_portal_is_reported_as_stalled_and_screenshots_give_up() {
        let Some(bus) = PrivateBus::start() else {
            eprintln!("skipped: dbus-daemon is not installed");
            return;
        };
        let _calls = bus.fake_portal(|_, _| Answer::Never).await;
        let portal = Portal::start(bus.connect().await, STALL);

        let started = std::time::Instant::now();
        let shot = tokio::time::timeout(STALL * 4, screenshot(&portal)).await;

        assert!(shot.is_ok(), "a screenshot must not wait on a silent portal past the stall");
        assert!(shot.unwrap().is_err());
        assert!(started.elapsed() >= STALL, "gave up before the stall: {:?}", started.elapsed());
    }

    #[tokio::test]
    async fn a_slow_portal_still_gets_the_registration() {
        let Some(bus) = PrivateBus::start() else {
            eprintln!("skipped: dbus-daemon is not installed");
            return;
        };
        let calls = bus.fake_portal(|_, _| Answer::After(STALL)).await;
        let portal = Portal::start(bus.connect().await, STALL);

        assert!(!portal.usable().await, "first reported as stalled");
        let done = tokio::time::timeout(STALL * 10, portal.registered()).await;

        assert!(matches!(done, Ok(Ok(()))), "registration finishes once the portal answers");
        assert!(called(&calls, "Register").is_some(), "got {:?}", calls.lock().unwrap());
        assert!(portal.usable().await, "usable after a late answer");
    }

    #[tokio::test]
    async fn an_answering_portal_registers_without_a_stall() {
        let Some(bus) = PrivateBus::start() else {
            eprintln!("skipped: dbus-daemon is not installed");
            return;
        };
        let calls = bus.fake_portal(|_, _| NOW).await;
        let portal = Portal::start(bus.connect().await, std::time::Duration::from_secs(30));

        assert!(portal.usable().await);
        assert!(called(&calls, "Register").is_some(), "got {:?}", calls.lock().unwrap());
    }

    #[tokio::test]
    async fn shortcuts_wait_for_the_registration() {
        let Some(bus) = PrivateBus::start() else {
            eprintln!("skipped: dbus-daemon is not installed");
            return;
        };
        let calls = bus
            .fake_portal(|_, interface| {
                let registry = interface == "org.freedesktop.host.portal.Registry";
                if registry { Answer::After(STALL) } else { NOW }
            })
            .await;
        let portal = Portal::start(bus.connect().await, STALL);
        let no_store = |_: &[Shortcut]| anyhow::Ok(());

        let run = tokio::spawn(shortcuts_loop(
            portal,
            no_store,
            |_| {},
            |_| {},
            STALL,
            channels(vec![]).0,
        ));
        let deadline = std::time::Instant::now() + STALL * 20;
        while called(&calls, "CreateSession").is_none() && std::time::Instant::now() < deadline {
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
        run.abort();

        let register = called(&calls, "Register").expect("Register was sent");
        let create = called(&calls, "CreateSession").expect("CreateSession was sent");
        assert!(register < create, "shortcuts went first: {:?}", calls.lock().unwrap());
    }

    async fn waiting_signals(
        answer: impl Fn(&str, &str) -> Answer + Send + 'static,
    ) -> Option<Vec<bool>> {
        let bus = PrivateBus::start()?;
        let _calls = bus.fake_portal(answer).await;
        let portal = Portal::start(bus.connect().await, STALL);
        let seen = std::sync::Arc::new(Mutex::new(Vec::new()));
        let record = seen.clone();
        let waiting = move |on| record.lock().unwrap().push(on);
        let no_store = |_: &[Shortcut]| anyhow::Ok(());
        let (chans, _keep) = channels(vec![]);
        let run = shortcuts_loop(portal, no_store, |_| {}, waiting, STALL, chans);
        let _ = tokio::time::timeout(STALL * 4, run).await;
        let signals = seen.lock().unwrap().clone();
        Some(signals)
    }

    #[tokio::test]
    async fn a_binding_gnome_has_not_answered_is_reported_as_waiting() {
        let Some(signals) =
            waiting_signals(
                |member, _| if member == "CreateSession" { Answer::Never } else { NOW },
            )
            .await
        else {
            eprintln!("skipped: dbus-daemon is not installed");
            return;
        };
        assert_eq!(signals, [true]);
    }

    #[tokio::test]
    async fn a_binding_that_settles_at_once_is_never_reported_as_waiting() {
        let Some(signals) = waiting_signals(|member, _| {
            if member == "CreateSession" { Answer::Fail(std::time::Duration::ZERO) } else { NOW }
        })
        .await
        else {
            eprintln!("skipped: dbus-daemon is not installed");
            return;
        };
        assert_eq!(signals, Vec::<bool>::new());
    }

    #[tokio::test]
    async fn a_late_answer_ends_the_waiting() {
        let Some(signals) = waiting_signals(|member, _| match member {
            "CreateSession" => Answer::Fail(STALL * 2),
            _ => NOW,
        })
        .await
        else {
            eprintln!("skipped: dbus-daemon is not installed");
            return;
        };
        assert_eq!(signals, [true, false]);
    }

    fn sample() -> Vec<Shortcut> {
        vec![
            Shortcut {
                id: "ask",
                description: "Hint",
                trigger: "<Control><Alt>space".into(),
                command: Command::Ask,
            },
            Shortcut {
                id: "wider",
                description: "Wider",
                trigger: String::new(),
                command: Command::Wider,
            },
        ]
    }

    type Kept = (mpsc::Receiver<Command>, mpsc::Sender<()>, watch::Sender<Wish>);

    fn channels(shortcuts: Vec<Shortcut>) -> (Channels, Kept) {
        let (tx, rx) = mpsc::channel(1);
        let (configure_tx, configure_rx) = mpsc::channel(1);
        let (wish_tx, wish_rx) = watch::channel(Wish { shortcuts, suspended: false });
        ((tx, configure_rx, wish_rx), (rx, configure_tx, wish_tx))
    }

    #[test]
    fn a_rebind_hands_gnome_the_bound_keys_and_a_capture_frees_them_all() {
        let live = rebind_entries(&sample(), false);
        assert_eq!(live, vec![("ask", "Hint", vec!["<Control><Alt>space".to_owned()])]);
        let paused = rebind_entries(&sample(), true);
        assert_eq!(paused, vec![("ask", "Hint", vec![]), ("wider", "Wider", vec![])]);
        let mut none = sample();
        none[0].trigger.clear();
        assert_eq!(
            rebind_entries(&none, false),
            vec![("ask", "Hint", vec![]), ("wider", "Wider", vec![])],
            "with nothing bound GNOME still gets every action, never an empty list"
        );
    }

    type Rebound =
        (String, Vec<(String, std::collections::HashMap<String, zbus::zvariant::OwnedValue>)>);

    #[tokio::test]
    async fn a_rebind_goes_to_gnomes_portal_for_this_app() {
        let Some(bus) = PrivateBus::start() else {
            eprintln!("skipped: dbus-daemon is not installed");
            return;
        };
        let gnome = bus.connect().await;
        gnome.request_name(REBIND_SERVICE).await.unwrap();
        let got: std::sync::Arc<Mutex<Vec<(String, String, Rebound)>>> = Default::default();
        let seen = got.clone();
        tokio::spawn(async move {
            let mut stream = zbus::MessageStream::from(&gnome);
            while let Some(Ok(msg)) = stream.next().await {
                if msg.message_type() != zbus::message::Type::MethodCall {
                    continue;
                }
                let header = msg.header();
                let path = header.path().map(|p| p.to_string()).unwrap_or_default();
                let member = header.member().map(|m| m.to_string()).unwrap_or_default();
                if let Ok(body) = msg.body().deserialize::<Rebound>() {
                    seen.lock().unwrap().push((path, member, body));
                }
                let _ = gnome.reply(&msg.header(), &()).await;
            }
        });

        push_rebind(&bus.connect().await, &sample(), false).await.unwrap();
        push_rebind(&bus.connect().await, &sample(), true).await.unwrap();

        let got = got.lock().unwrap();
        assert_eq!(got.len(), 2, "both calls arrived");
        let (path, member, (app, list)) = &got[0];
        assert_eq!(
            (path.as_str(), member.as_str(), app.as_str()),
            (REBIND_PATH, "RebindShortcuts", APP_ID)
        );
        let keys = |list: &Vec<(
            String,
            std::collections::HashMap<String, zbus::zvariant::OwnedValue>,
        )>| {
            list.iter()
                .map(|(id, m)| {
                    let keys: Vec<String> = m["shortcuts"].try_clone().unwrap().try_into().unwrap();
                    let desc: String = m["description"].try_clone().unwrap().try_into().unwrap();
                    (id.clone(), desc, keys)
                })
                .collect::<Vec<_>>()
        };
        assert_eq!(
            keys(list),
            vec![("ask".to_owned(), "Hint".to_owned(), vec!["<Control><Alt>space".to_owned()])]
        );
        let (_, _, (_, paused)) = &got[1];
        assert_eq!(keys(paused).len(), 2, "a capture names every action");
        assert!(keys(paused).iter().all(|(_, _, k)| k.is_empty()), "a capture frees every key");
    }

    #[tokio::test]
    async fn the_keys_are_stored_before_gnome_is_asked_so_no_dialog_opens() {
        let Some(bus) = PrivateBus::start() else {
            eprintln!("skipped: dbus-daemon is not installed");
            return;
        };
        let calls = bus.fake_portal(|_, _| NOW).await;
        let portal = Portal::start(bus.connect().await, STALL);
        let log = calls.clone();
        let stored: std::sync::Arc<Mutex<Vec<Vec<String>>>> = Default::default();
        let keep = stored.clone();
        let store = move |list: &[Shortcut]| {
            log.lock().unwrap().push("store".to_owned());
            keep.lock().unwrap().push(list.iter().map(|s| s.id.to_owned()).collect());
            anyhow::Ok(())
        };
        let (chans, _keep) = channels(sample());
        let run = tokio::spawn(shortcuts_loop(portal, store, |_| {}, |_| {}, STALL, chans));
        let deadline = std::time::Instant::now() + STALL * 20;
        while called(&calls, "CreateSession").is_none() && std::time::Instant::now() < deadline {
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
        run.abort();

        let store_at = called(&calls, "store").expect("the keys were stored");
        let create = called(&calls, "CreateSession").expect("CreateSession was sent");
        assert!(store_at < create, "stored after asking: {:?}", calls.lock().unwrap());
        assert_eq!(*stored.lock().unwrap(), vec![vec!["ask".to_owned(), "wider".to_owned()]]);
    }

    #[test]
    fn only_fresh_portal_screenshots_are_removed() {
        let dir = std::env::temp_dir().join(format!("lma-shot-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let ours = dir.join("Screenshot From 2026-11-05 10-00-00.png");
        let other = dir.join("holiday.png");
        std::fs::write(&ours, b"x").unwrap();
        std::fs::write(&other, b"x").unwrap();
        remove_if_ours(&ours);
        remove_if_ours(&other);
        assert!(!ours.exists());
        assert!(other.exists());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
