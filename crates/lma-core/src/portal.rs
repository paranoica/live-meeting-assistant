use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::Mutex;

use ashpd::desktop::global_shortcuts::{
    BindShortcutsOptions, ConfigureShortcutsOptions, GlobalShortcuts, NewShortcut, ShortcutsChanged,
};
use ashpd::desktop::screenshot::{ScreenshotOptions, ScreenshotProxy};
use ashpd::zbus;
use futures_util::StreamExt;
use tokio::sync::{mpsc, watch};

use crate::control::Command;
use crate::desktop::Desktop;
pub use crate::shortcuts::{APP_ID, Shortcut, Wish};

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

pub fn remove_legacy_desktop() {
    if let Ok(dir) = applications_dir() {
        let legacy = dir.join(format!("{LEGACY_APP_ID}.desktop"));
        if let Err(e) = drop_file(&legacy) {
            tracing::warn!("could not remove {}: {e}", legacy.display());
        }
    }
}

pub fn ensure_desktop_file() -> anyhow::Result<PathBuf> {
    let system = system_data_dirs(std::env::var_os("XDG_DATA_DIRS"));
    let exe = std::env::current_exe()?;
    ensure_desktop_file_in(&desktop_file_path()?, &system, &exe.to_string_lossy())
}

fn system_data_dirs(value: Option<std::ffi::OsString>) -> Vec<PathBuf> {
    let value = value.filter(|v| !v.is_empty());
    let value = value.unwrap_or_else(|| "/usr/local/share:/usr/share".into());
    std::env::split_paths(&value).filter(|p| p.is_absolute()).collect()
}

fn ensure_desktop_file_in(
    path: &std::path::Path,
    system: &[PathBuf],
    exe: &str,
) -> anyhow::Result<PathBuf> {
    let name = format!("{APP_ID}.desktop");
    if let Some(installed) = system
        .iter()
        .map(|d| d.join("applications").join(&name))
        .find(|p| p.is_file() && !same_file(p, path))
    {
        let ours = std::fs::read_to_string(path).is_ok_and(|text| written_by_us(&text));
        if ours && drop_file(path)? {
            tracing::info!("removed {}; {} is installed", path.display(), installed.display());
        }
        return Ok(installed);
    }
    let entry = desktop_entry(exe);
    if std::fs::read_to_string(path).ok().as_deref() != Some(entry.as_str()) {
        std::fs::create_dir_all(path.parent().expect("has parent"))?;
        std::fs::write(path, entry)?;
        tracing::info!("wrote {}", path.display());
    }
    Ok(path.to_path_buf())
}

fn same_file(a: &std::path::Path, b: &std::path::Path) -> bool {
    a == b || matches!((a.canonicalize(), b.canonicalize()), (Ok(x), Ok(y)) if x == y)
}

fn written_by_us(text: &str) -> bool {
    let head = desktop_entry("");
    let head = &head[..head.find("Exec=").expect("the entry has an Exec line")];
    text.starts_with(head) && text.contains("\nNoDisplay=true\n")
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

const REGISTER_TRIES: u32 = 3;
const REGISTER_GAP: std::time::Duration = std::time::Duration::from_millis(500);
const REGISTER_RETRY_WINDOW: std::time::Duration = std::time::Duration::from_secs(2);

async fn register(conn: &zbus::Connection) {
    let id: ashpd::AppID = match APP_ID.try_into() {
        Ok(id) => id,
        Err(e) => {
            tracing::warn!("portal host registration failed: {e}");
            return;
        }
    };
    let began = std::time::Instant::now();
    for attempt in 1..=REGISTER_TRIES {
        match ashpd::register_host_app_with_connection(conn.clone(), id.clone()).await {
            Ok(()) => return,
            Err(e)
                if attempt < REGISTER_TRIES
                    && worth_retrying(&e)
                    && began.elapsed() + REGISTER_GAP <= REGISTER_RETRY_WINDOW =>
            {
                tracing::debug!("portal host registration failed, retrying: {e}");
                tokio::time::sleep(REGISTER_GAP).await;
            }
            Err(e) => {
                tracing::warn!("portal host registration failed (older portal?): {e}");
                return;
            }
        }
    }
}

fn worth_retrying(e: &ashpd::Error) -> bool {
    match e {
        ashpd::Error::Portal(ashpd::PortalError::Failed(_)) => true,
        ashpd::Error::Zbus(zbus::Error::MethodError(name, ..)) => {
            name.as_str() == "org.freedesktop.portal.Error.Failed"
        }
        _ => false,
    }
}

pub fn missing(e: &anyhow::Error) -> bool {
    matches!(e.downcast_ref::<ashpd::Error>(), Some(ashpd::Error::PortalNotFound(_)))
}

pub fn denied(e: &anyhow::Error) -> bool {
    matches!(
        e.downcast_ref::<ashpd::Error>(),
        Some(ashpd::Error::Response(ashpd::desktop::ResponseError::Cancelled))
    )
}

const APPROVAL_WAIT: std::time::Duration = std::time::Duration::from_secs(4);

const REBIND_SERVICE: &str = "org.freedesktop.impl.portal.desktop.gnome";
const REBIND_PATH: &str = "/org/gnome/globalshortcuts";
const REBIND_WAIT: std::time::Duration = std::time::Duration::from_secs(5);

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
    let desktop = Desktop::current();
    shortcuts_loop(connection, desktop, store, bound_to, waiting, APPROVAL_WAIT, channels).await
}

pub(crate) fn preferred_trigger(desktop: Desktop, accel: &str) -> String {
    if desktop == Desktop::Gnome {
        return accel.to_owned();
    }
    let mut parts = Vec::new();
    let mut rest = accel.trim();
    while let Some(after) = rest.strip_prefix('<') {
        let Some(end) = after.find('>') else { break };
        parts.push(match after[..end].to_ascii_lowercase().as_str() {
            "control" | "ctrl" | "primary" => "CTRL".to_owned(),
            "alt" | "mod1" => "ALT".to_owned(),
            "shift" => "SHIFT".to_owned(),
            "super" | "mod4" | "meta" | "hyper" => "LOGO".to_owned(),
            other => other.to_ascii_uppercase(),
        });
        rest = &after[end + 1..];
    }
    if !rest.is_empty() {
        parts.push(rest.to_owned());
    }
    parts.join("+")
}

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

fn hypr_labels(list: &[Shortcut]) -> BTreeMap<String, String> {
    list.iter()
        .filter(|s| crate::hypr::keys(&s.trigger).is_some())
        .map(|s| (s.id.to_owned(), crate::i18n::accel_label(&s.trigger)))
        .collect()
}

async fn hypr_bind(
    list: &[Shortcut],
    suspended: bool,
    bound_to: &impl Fn(BTreeMap<String, String>),
) {
    let pairs =
        if suspended { Vec::new() } else { crate::hypr::shortcut_binds(APP_ID, &triggers(list)) };
    match tokio::task::spawn_blocking(move || crate::hypr::set_binds(pairs)).await {
        Ok(Ok(())) if !suspended => bound_to(hypr_labels(list)),
        Ok(Ok(())) => {}
        Ok(Err(e)) => tracing::warn!("Hyprland did not take the shortcuts: {e:#}"),
        Err(e) => tracing::warn!("Hyprland shortcut task failed: {e}"),
    }
}

const ANNOUNCE_WAIT: std::time::Duration = std::time::Duration::from_millis(500);

fn session_path<T: ashpd::desktop::SessionPortal>(
    session: &ashpd::desktop::Session<T>,
) -> Option<zbus::zvariant::OwnedObjectPath> {
    use zbus::zvariant::serialized::Context;
    let ctxt = Context::new_dbus(zbus::zvariant::LE, 0);
    let data = zbus::zvariant::to_bytes_for_signature(ctxt, "o", session).ok()?;
    data.deserialize_for_signature("o").ok().map(|(path, _)| path)
}

async fn announced(
    changed: &mut (impl futures_util::Stream<Item = ShortcutsChanged> + Unpin),
    session: &ashpd::desktop::Session<GlobalShortcuts>,
) -> Option<Vec<ashpd::desktop::global_shortcuts::Shortcut>> {
    let path = session_path(session)?;
    let deadline = tokio::time::Instant::now() + ANNOUNCE_WAIT;
    loop {
        let event = tokio::time::timeout_at(deadline, changed.next()).await.ok()??;
        if event.session_handle() == path.as_ref() {
            return Some(event.shortcuts().to_vec());
        }
    }
}

type Channels = (mpsc::Sender<Command>, mpsc::Receiver<()>, watch::Receiver<Wish>);

async fn shortcuts_loop(
    connection: Portal,
    desktop: Desktop,
    store: impl Fn(&[Shortcut]) -> anyhow::Result<()>,
    bound_to: impl Fn(BTreeMap<String, String>),
    waiting: impl Fn(bool),
    approval_wait: std::time::Duration,
    (tx, mut configure, mut wish): Channels,
) -> anyhow::Result<()> {
    connection.registered().await?;
    let Wish { mut shortcuts, mut suspended } = wish.borrow_and_update().clone();
    let gnome = desktop == Desktop::Gnome;
    if gnome && let Err(e) = store(&shortcuts) {
        tracing::warn!("could not store the shortcuts for GNOME: {e:#}");
    }
    let conn = connection.conn.clone();
    let portal = GlobalShortcuts::with_connection(connection.conn).await?;
    let hyprland = desktop == Desktop::Hyprland;
    let wanted: Vec<NewShortcut> = shortcuts
        .iter()
        .filter(|s| hyprland || !s.trigger.is_empty())
        .map(|s| {
            let trigger = preferred_trigger(desktop, &s.trigger);
            NewShortcut::new(s.id, s.description).preferred_trigger(trigger.as_str())
        })
        .collect();
    let (session, bound) = {
        let mut early = portal.receive_shortcuts_changed().await?;
        let bind = async {
            let session = portal.create_session(Default::default()).await?;
            let answer = portal
                .bind_shortcuts(&session, &wanted, None, BindShortcutsOptions::default())
                .await
                .and_then(|request| request.response());
            let bound = match answer {
                Ok(bound) => bound.shortcuts().to_vec(),
                Err(e) if gnome => match announced(&mut early, &session).await {
                    Some(list) => {
                        tracing::info!("GNOME bound the shortcuts but answered with a failure");
                        list
                    }
                    None => return Err(e.into()),
                },
                Err(e) => return Err(e.into()),
            };
            anyhow::Ok((session, bound))
        };
        tokio::pin!(bind);
        match tokio::time::timeout(approval_wait, &mut bind).await {
            Ok(result) => result?,
            Err(_) => {
                tracing::info!("waiting for the desktop to approve the shortcuts");
                waiting(true);
                let result = bind.await;
                waiting(false);
                result?
            }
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
    bound_to(labels(&bound));
    if hyprland {
        hypr_bind(&shortcuts, suspended, &bound_to).await;
    }
    if gnome
        && suspended
        && let Err(e) = push_rebind(&conn, &shortcuts, true).await
    {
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
                    tracing::warn!("cannot open the desktop's shortcut settings: {e}");
                }
            }
            Ok(()) = wish.changed() => {
                let next = wish.borrow_and_update().clone();
                let new_keys = triggers(&next.shortcuts) != triggers(&shortcuts);
                if new_keys {
                    if gnome && let Err(e) = store(&next.shortcuts) {
                        tracing::warn!("could not store the shortcuts for GNOME: {e:#}");
                    }
                    shortcuts = next.shortcuts;
                }
                if new_keys || next.suspended != suspended {
                    suspended = next.suspended;
                    if gnome && let Err(e) = push_rebind(&conn, &shortcuts, suspended).await {
                        tracing::warn!("GNOME did not take the shortcuts: {e:#}");
                    }
                    if hyprland {
                        hypr_bind(&shortcuts, suspended, &bound_to).await;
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

    struct Dirs(PathBuf);

    impl Dirs {
        fn new(name: &str) -> Self {
            let root =
                std::env::temp_dir().join(format!("lma-entry-{name}-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&root);
            std::fs::create_dir_all(root.join("home/applications")).unwrap();
            std::fs::create_dir_all(root.join("usr/applications")).unwrap();
            Self(root)
        }
        fn user(&self) -> PathBuf {
            self.0.join("home/applications").join(format!("{APP_ID}.desktop"))
        }
        fn system(&self) -> Vec<PathBuf> {
            vec![self.0.join("nowhere"), self.0.join("usr")]
        }
        fn install(&self) -> PathBuf {
            let p = self.0.join("usr/applications").join(format!("{APP_ID}.desktop"));
            std::fs::write(&p, "[Desktop Entry]\nName=sidepanel\nExec=lma-desktop\n").unwrap();
            p
        }
    }

    impl Drop for Dirs {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn without_an_installed_launcher_the_hidden_entry_is_written() {
        let d = Dirs::new("none");
        let got = ensure_desktop_file_in(&d.user(), &d.system(), "/opt/lma/lma-desktop").unwrap();
        assert_eq!(got, d.user());
        assert_eq!(
            std::fs::read_to_string(d.user()).unwrap(),
            desktop_entry("/opt/lma/lma-desktop")
        );
    }

    #[test]
    fn an_installed_launcher_is_not_hidden_behind_a_user_entry() {
        let d = Dirs::new("installed");
        let installed = d.install();
        let got = ensure_desktop_file_in(&d.user(), &d.system(), "/usr/bin/lma-desktop").unwrap();
        assert_eq!(got, installed);
        assert!(!d.user().exists(), "a hidden user entry would shadow the menu launcher");
    }

    #[test]
    fn our_old_hidden_entry_goes_once_the_launcher_is_installed() {
        let d = Dirs::new("upgrade");
        std::fs::write(d.user(), desktop_entry("/home/u/.local/bin/lma-desktop")).unwrap();
        let installed = d.install();
        assert_eq!(
            ensure_desktop_file_in(&d.user(), &d.system(), "/usr/bin/x").unwrap(),
            installed
        );
        assert!(!d.user().exists());
    }

    #[test]
    fn an_entry_the_user_wrote_is_left_alone() {
        let d = Dirs::new("custom");
        let own =
            "[Desktop Entry]\nType=Application\nName=My sidepanel\nExec=lma-desktop --config x\n";
        std::fs::write(d.user(), own).unwrap();
        d.install();
        ensure_desktop_file_in(&d.user(), &d.system(), "/usr/bin/x").unwrap();
        assert_eq!(std::fs::read_to_string(d.user()).unwrap(), own);
    }

    #[test]
    fn the_users_own_data_dir_listed_as_a_system_dir_is_not_an_installed_launcher() {
        let d = Dirs::new("listed");
        std::os::unix::fs::symlink(d.0.join("home"), d.0.join("linked")).unwrap();
        let mut system = vec![d.0.join("home/"), d.0.join("linked")];
        system.extend(d.system());
        for _ in 0..3 {
            let got = ensure_desktop_file_in(&d.user(), &system, "/opt/lma/lma-desktop").unwrap();
            assert_eq!(got, d.user());
            assert!(d.user().is_file(), "the entry must survive every start");
        }
    }

    #[test]
    fn the_system_dirs_come_from_the_environment_or_the_spec_default() {
        let dirs = |v: Option<&str>| system_data_dirs(v.map(Into::into));
        assert_eq!(
            dirs(None),
            vec![PathBuf::from("/usr/local/share"), PathBuf::from("/usr/share")]
        );
        assert_eq!(dirs(Some("")), dirs(None));
        assert_eq!(dirs(Some("/a:relative:/b")), vec![PathBuf::from("/a"), PathBuf::from("/b")]);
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
        Refuse(&'static str, std::time::Duration),
        NoSuchInterface,
    }

    const PORTAL_FAILED: &str = "org.freedesktop.portal.Error.Failed";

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
                    } else if member == "Get" {
                        msg.body().deserialize::<(String, String)>().unwrap_or_default().0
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
                        Answer::Refuse(name, delay) => {
                            tokio::spawn(async move {
                                tokio::time::sleep(delay).await;
                                let _ = conn.reply_error(&msg.header(), name, &"refused").await;
                            });
                        }
                        Answer::NoSuchInterface => {
                            let name = "org.freedesktop.DBus.Error.InvalidArgs";
                            let text = format!("No such interface \u{201c}{interface}\u{201d}");
                            let _ = conn.reply_error(&msg.header(), name, &text).await;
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
            Desktop::Gnome,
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
        let run = shortcuts_loop(portal, Desktop::Gnome, no_store, |_| {}, waiting, STALL, chans);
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

    #[test]
    fn hyprland_labels_name_only_the_keys_that_were_bound() {
        let mut list = sample();
        list.push(Shortcut {
            id: "odd",
            description: "Odd",
            trigger: "<Bogus>x".into(),
            command: Command::Wider,
        });
        let labels = hypr_labels(&list);
        assert_eq!(labels.len(), 1, "{labels:?}");
        assert_eq!(labels["ask"], crate::i18n::accel_label("<Control><Alt>space"));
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

    #[test]
    fn gnome_gets_its_own_accelerators_and_other_desktops_the_shortcuts_spec() {
        assert_eq!(preferred_trigger(Desktop::Gnome, "<Control><Alt>space"), "<Control><Alt>space");
        assert_eq!(preferred_trigger(Desktop::Kde, "<Control><Alt>space"), "CTRL+ALT+space");
        assert_eq!(preferred_trigger(Desktop::Other, "<Primary><Shift>F2"), "CTRL+SHIFT+F2");
        assert_eq!(preferred_trigger(Desktop::Hyprland, "<Super>a"), "LOGO+a");
        assert_eq!(preferred_trigger(Desktop::Kde, "<Control><Alt>comma"), "CTRL+ALT+comma");
        assert_eq!(preferred_trigger(Desktop::Kde, "F9"), "F9");
        assert_eq!(preferred_trigger(Desktop::Kde, ""), "");
    }

    #[tokio::test]
    async fn outside_gnome_the_keys_are_not_written_to_gnome_settings() {
        let Some(bus) = PrivateBus::start() else {
            eprintln!("skipped: dbus-daemon is not installed");
            return;
        };
        let calls = bus.fake_portal(|_, _| NOW).await;
        let portal = Portal::start(bus.connect().await, STALL);
        let log = calls.clone();
        let store = move |_: &[Shortcut]| {
            log.lock().unwrap().push("store".to_owned());
            anyhow::Ok(())
        };
        let (chans, _keep) = channels(sample());
        let run =
            tokio::spawn(shortcuts_loop(portal, Desktop::Kde, store, |_| {}, |_| {}, STALL, chans));
        let deadline = std::time::Instant::now() + STALL * 20;
        while called(&calls, "CreateSession").is_none() && std::time::Instant::now() < deadline {
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
        run.abort();

        assert!(called(&calls, "CreateSession").is_some(), "got {:?}", calls.lock().unwrap());
        assert!(called(&calls, "store").is_none(), "stored on KDE: {:?}", calls.lock().unwrap());
    }

    #[tokio::test]
    async fn a_registration_refused_at_first_is_tried_again() {
        let Some(bus) = PrivateBus::start() else {
            eprintln!("skipped: dbus-daemon is not installed");
            return;
        };
        let refusals = std::sync::Arc::new(std::sync::atomic::AtomicU32::new(1));
        let left = refusals.clone();
        let calls = bus
            .fake_portal(move |member, _| {
                let first = member == "Register"
                    && left
                        .fetch_update(
                            std::sync::atomic::Ordering::SeqCst,
                            std::sync::atomic::Ordering::SeqCst,
                            |n| n.checked_sub(1),
                        )
                        .is_ok();
                if first { Answer::Refuse(PORTAL_FAILED, std::time::Duration::ZERO) } else { NOW }
            })
            .await;
        let portal = Portal::start(bus.connect().await, std::time::Duration::from_secs(30));

        assert!(portal.usable().await);
        let registers = calls.lock().unwrap().iter().filter(|m| *m == "Register").count();
        assert_eq!(registers, 2, "got {:?}", calls.lock().unwrap());
    }

    #[tokio::test]
    async fn a_portal_that_keeps_refusing_is_asked_a_bounded_number_of_times() {
        let Some(bus) = PrivateBus::start() else {
            eprintln!("skipped: dbus-daemon is not installed");
            return;
        };
        let calls = bus
            .fake_portal(|member, _| {
                if member == "Register" {
                    Answer::Refuse(PORTAL_FAILED, std::time::Duration::ZERO)
                } else {
                    NOW
                }
            })
            .await;
        let portal = Portal::start(bus.connect().await, std::time::Duration::from_secs(30));

        assert!(portal.usable().await, "a refusal still ends the registration");
        let registers = calls.lock().unwrap().iter().filter(|m| *m == "Register").count();
        assert_eq!(registers, REGISTER_TRIES as usize, "got {:?}", calls.lock().unwrap());
    }

    async fn registers_sent(answer: impl Fn(&str, &str) -> Answer + Send + 'static) -> usize {
        let Some(bus) = PrivateBus::start() else {
            eprintln!("skipped: dbus-daemon is not installed");
            return usize::MAX;
        };
        let calls = bus.fake_portal(answer).await;
        let portal = Portal::start(bus.connect().await, std::time::Duration::from_secs(30));
        assert!(portal.usable().await, "a refusal still ends the registration");
        calls.lock().unwrap().iter().filter(|m| *m == "Register").count()
    }

    #[tokio::test]
    async fn a_portal_without_the_registry_is_not_asked_again() {
        let unknown = "org.freedesktop.DBus.Error.UnknownMethod";
        let sent = registers_sent(move |member, _| {
            if member == "Register" {
                Answer::Refuse(unknown, std::time::Duration::ZERO)
            } else {
                NOW
            }
        })
        .await;
        assert!(sent == 1 || sent == usize::MAX, "sent {sent}");
    }

    #[tokio::test]
    async fn a_refusal_that_came_late_is_not_retried_past_the_window() {
        let late = REGISTER_RETRY_WINDOW - REGISTER_GAP + std::time::Duration::from_millis(100);
        let sent = registers_sent(move |member, _| {
            if member == "Register" { Answer::Refuse(PORTAL_FAILED, late) } else { NOW }
        })
        .await;
        assert!(sent == 1 || sent == usize::MAX, "sent {sent}");
    }

    type Options = std::collections::HashMap<String, zbus::zvariant::OwnedValue>;

    #[derive(Clone, Copy, PartialEq)]
    enum BindReply {
        Granted,
        Gnome48(u32),
        Foreign,
        Refused,
    }

    async fn shortcuts_failure(answer: fn(&str, &str) -> Answer) -> Option<anyhow::Error> {
        let bus = PrivateBus::start()?;
        let _calls = bus.fake_portal(answer).await;
        let portal = Portal::start(bus.connect().await, STALL);
        let (chans, _keep) = channels(sample());
        let no_store = |_: &[Shortcut]| anyhow::Ok(());
        let run = shortcuts_loop(portal, Desktop::Gnome, no_store, |_| {}, |_| {}, STALL, chans);
        let out = tokio::time::timeout(STALL * 10, run).await.expect("the loop gave up in time");
        Some(out.expect_err("no shortcuts portal to bind with"))
    }

    #[tokio::test]
    async fn a_desktop_without_the_shortcuts_portal_reads_as_missing() {
        let answer = |member: &str, interface: &str| {
            if member.starts_with("Get") && interface == "org.freedesktop.portal.GlobalShortcuts" {
                Answer::NoSuchInterface
            } else {
                NOW
            }
        };
        let Some(e) = shortcuts_failure(answer).await else {
            eprintln!("skipped: dbus-daemon is not installed");
            return;
        };
        assert!(missing(&e), "{e:#}");
        assert!(!denied(&e), "{e:#}");
    }

    #[tokio::test]
    async fn a_shortcuts_portal_that_fails_is_not_missing() {
        let answer = |member: &str, _: &str| {
            if member == "CreateSession" { Answer::Fail(std::time::Duration::ZERO) } else { NOW }
        };
        let Some(e) = shortcuts_failure(answer).await else {
            eprintln!("skipped: dbus-daemon is not installed");
            return;
        };
        assert!(!missing(&e), "{e:#}");
    }

    async fn fake_shortcuts_portal(bus: &PrivateBus) -> std::sync::Arc<Mutex<Vec<String>>> {
        fake_shortcuts_portal_with(bus, BindReply::Granted).await
    }

    async fn fake_shortcuts_portal_with(
        bus: &PrivateBus,
        reply: BindReply,
    ) -> std::sync::Arc<Mutex<Vec<String>>> {
        use zbus::zvariant::{ObjectPath, Value};
        let conn = bus.connect().await;
        conn.request_name("org.freedesktop.portal.Desktop").await.unwrap();
        conn.request_name(REBIND_SERVICE).await.unwrap();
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
                let sender = header
                    .sender()
                    .map(|s| s.trim_start_matches(':').replace('.', "_"))
                    .unwrap_or_default();
                let field = |o: &Options, key: &str| {
                    o.get(key)
                        .and_then(|v| String::try_from(v.try_clone().ok()?).ok())
                        .unwrap_or_default()
                };
                let token = |o: &Options| field(o, "handle_token");
                let request = |token: String| {
                    format!("/org/freedesktop/portal/desktop/request/{sender}/{token}")
                };
                let mut results: std::collections::HashMap<&str, Value> = Default::default();
                let mut code = 0u32;
                let mut bound_session = None;
                let path = match member.as_str() {
                    "CreateSession" => {
                        let (options,): (Options,) = msg.body().deserialize().unwrap();
                        let session = format!(
                            "/org/freedesktop/portal/desktop/session/{sender}/{}",
                            field(&options, "session_handle_token")
                        );
                        results.insert("session_handle", Value::from(session));
                        Some(request(token(&options)))
                    }
                    "BindShortcuts" => {
                        type Body = (
                            zbus::zvariant::OwnedObjectPath,
                            Vec<(String, Options)>,
                            String,
                            Options,
                        );
                        let (session, list, _, options): Body = msg.body().deserialize().unwrap();
                        let mut granted = Vec::new();
                        for (id, o) in &list {
                            let trigger = o
                                .get("preferred_trigger")
                                .and_then(|v| String::try_from(v.try_clone().ok()?).ok())
                                .unwrap_or_default();
                            seen.lock().unwrap().push(format!("bind {id} {trigger}"));
                            let description = o
                                .get("description")
                                .and_then(|v| String::try_from(v.try_clone().ok()?).ok())
                                .unwrap_or_default();
                            granted.push((id.clone(), description, format!("Press {trigger}")));
                        }
                        let granted = || {
                            granted
                                .iter()
                                .map(|(id, description, shown)| {
                                    let mut o: std::collections::HashMap<&str, Value> =
                                        Default::default();
                                    o.insert("description", Value::from(description.clone()));
                                    o.insert("trigger_description", Value::from(shown.clone()));
                                    (id.clone(), o)
                                })
                                .collect::<Vec<_>>()
                        };
                        let announce = match reply {
                            BindReply::Granted => {
                                results.insert("shortcuts", Value::new(granted()));
                                None
                            }
                            BindReply::Gnome48(garbage) => {
                                code = garbage;
                                bound_session = Some(session.clone());
                                Some(session)
                            }
                            BindReply::Foreign => {
                                code = 2;
                                let other = "/org/freedesktop/portal/desktop/session/x/other";
                                Some(zbus::zvariant::OwnedObjectPath::try_from(other).unwrap())
                            }
                            BindReply::Refused => {
                                code = 2;
                                None
                            }
                        };
                        if let Some(session) = announce {
                            let _ = conn
                                .emit_signal(
                                    header.sender().map(|n| n.as_str()),
                                    "/org/freedesktop/portal/desktop",
                                    "org.freedesktop.portal.GlobalShortcuts",
                                    "ShortcutsChanged",
                                    &(&session, granted()),
                                )
                                .await;
                        }
                        Some(request(token(&options)))
                    }
                    other => {
                        seen.lock().unwrap().push(other.to_owned());
                        None
                    }
                };
                match path {
                    Some(path) => {
                        let object = ObjectPath::try_from(path.as_str()).unwrap();
                        let _ = conn.reply(&header, &object).await;
                        let _ = conn
                            .emit_signal(
                                header.sender().map(|n| n.as_str()),
                                object,
                                "org.freedesktop.portal.Request",
                                "Response",
                                &(code, results),
                            )
                            .await;
                        if let Some(session) = bound_session {
                            tokio::time::sleep(std::time::Duration::from_millis(100)).await;
                            let none: std::collections::HashMap<&str, Value> = Default::default();
                            let _ = conn
                                .emit_signal(
                                    header.sender().map(|n| n.as_str()),
                                    "/org/freedesktop/portal/desktop",
                                    "org.freedesktop.portal.GlobalShortcuts",
                                    "Activated",
                                    &(&session, "ask", 0u64, none),
                                )
                                .await;
                        }
                    }
                    None => {
                        let _ = conn.reply(&header, &()).await;
                    }
                }
            }
        });
        calls
    }

    async fn run_until(
        desktop: Desktop,
        suspended: bool,
        done: impl Fn(&[String]) -> bool,
    ) -> Option<Vec<String>> {
        let bus = PrivateBus::start()?;
        let calls = fake_shortcuts_portal(&bus).await;
        let portal = Portal::start(bus.connect().await, STALL);
        let (chans, keep) = channels(sample());
        keep.2.send_replace(Wish { shortcuts: sample(), suspended });
        let no_store = |_: &[Shortcut]| anyhow::Ok(());
        let run =
            tokio::spawn(shortcuts_loop(portal, desktop, no_store, |_| {}, |_| {}, STALL, chans));
        let deadline = std::time::Instant::now() + STALL * 20;
        while !done(&calls.lock().unwrap()) && std::time::Instant::now() < deadline {
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
        tokio::time::sleep(STALL).await;
        run.abort();
        drop(keep);
        let got = calls.lock().unwrap().clone();
        Some(got)
    }

    type Fired = (Option<Command>, Vec<BTreeMap<String, String>>, Option<String>);

    async fn bind_answered(desktop: Desktop, reply: BindReply) -> Option<Fired> {
        let bus = PrivateBus::start()?;
        let _calls = fake_shortcuts_portal_with(&bus, reply).await;
        let portal = Portal::start(bus.connect().await, STALL);
        let (chans, mut keep) = channels(sample());
        let labels: std::sync::Arc<Mutex<Vec<BTreeMap<String, String>>>> = Default::default();
        let seen = labels.clone();
        let bound_to = move |l: BTreeMap<String, String>| seen.lock().unwrap().push(l);
        let no_store = |_: &[Shortcut]| anyhow::Ok(());
        let run =
            tokio::spawn(shortcuts_loop(portal, desktop, no_store, bound_to, |_| {}, STALL, chans));
        let fired = tokio::time::timeout(STALL * 10, keep.0.recv()).await.ok().flatten();
        let failed = if run.is_finished() {
            run.await.ok().and_then(|r| r.err()).map(|e| format!("{e:#}"))
        } else {
            run.abort();
            None
        };
        let got = labels.lock().unwrap().clone();
        Some((fired, got, failed))
    }

    #[tokio::test]
    async fn keys_gnome_48_bound_but_answered_as_failed_still_fire() {
        for garbage in [2, 1, 7] {
            let Some((fired, labels, failed)) =
                bind_answered(Desktop::Gnome, BindReply::Gnome48(garbage)).await
            else {
                eprintln!("skipped: dbus-daemon is not installed");
                return;
            };
            assert_eq!(fired, Some(Command::Ask), "code {garbage}, failed: {failed:?}");
            assert_eq!(labels.len(), 1, "code {garbage}: {labels:?}");
            assert_eq!(labels[0]["ask"], crate::i18n::accel_label("Press <Control><Alt>space"));
            assert!(failed.is_none(), "code {garbage}: {failed:?}");
        }
    }

    #[tokio::test]
    async fn a_change_notice_for_another_session_does_not_count_as_bound() {
        let Some((fired, labels, failed)) = bind_answered(Desktop::Gnome, BindReply::Foreign).await
        else {
            eprintln!("skipped: dbus-daemon is not installed");
            return;
        };
        assert_eq!(fired, None);
        assert!(labels.is_empty(), "{labels:?}");
        assert!(failed.is_some(), "another session's notice was taken as ours");
    }

    #[tokio::test]
    async fn a_failed_answer_without_a_change_notice_stays_a_failure() {
        let Some((fired, labels, failed)) = bind_answered(Desktop::Gnome, BindReply::Refused).await
        else {
            eprintln!("skipped: dbus-daemon is not installed");
            return;
        };
        assert_eq!(fired, None);
        assert!(labels.is_empty(), "{labels:?}");
        assert!(failed.is_some(), "the loop kept running after a refusal");
    }

    #[tokio::test]
    async fn only_gnome_reads_a_failed_answer_after_a_change_notice_as_bound() {
        let Some((fired, labels, failed)) =
            bind_answered(Desktop::Kde, BindReply::Gnome48(2)).await
        else {
            eprintln!("skipped: dbus-daemon is not installed");
            return;
        };
        assert_eq!(fired, None);
        assert!(labels.is_empty(), "{labels:?}");
        assert!(failed.is_some(), "KDE took a failed answer as bound");
    }

    #[tokio::test]
    async fn a_granted_binding_fires_without_the_gnome_48_path() {
        let Some((_, labels, failed)) = bind_answered(Desktop::Gnome, BindReply::Granted).await
        else {
            eprintln!("skipped: dbus-daemon is not installed");
            return;
        };
        assert!(failed.is_none(), "{failed:?}");
        assert_eq!(labels.len(), 1, "{labels:?}");
        assert!(labels[0].contains_key("ask"), "{labels:?}");
    }

    fn bound(calls: &[String]) -> Vec<&str> {
        calls.iter().filter(|c| c.starts_with("bind ")).map(String::as_str).collect()
    }

    #[tokio::test]
    async fn the_portal_is_asked_for_each_desktops_own_key_form() {
        let any_bind = |c: &[String]| !bound(c).is_empty();
        let Some(kde) = run_until(Desktop::Kde, false, any_bind).await else {
            eprintln!("skipped: dbus-daemon is not installed");
            return;
        };
        assert_eq!(bound(&kde), vec!["bind ask CTRL+ALT+space"], "{kde:?}");
        let gnome = run_until(Desktop::Gnome, false, any_bind).await.unwrap();
        assert_eq!(bound(&gnome), vec!["bind ask <Control><Alt>space"], "{gnome:?}");
    }

    #[tokio::test]
    async fn hyprland_registers_unbound_shortcuts_so_a_later_key_can_fire_them() {
        let any_bind = |c: &[String]| !bound(c).is_empty();
        let Some(hypr) = run_until(Desktop::Hyprland, false, any_bind).await else {
            eprintln!("skipped: dbus-daemon is not installed");
            return;
        };
        assert_eq!(bound(&hypr), vec!["bind ask CTRL+ALT+space", "bind wider "], "{hypr:?}");
    }

    #[tokio::test]
    async fn paused_keys_are_handed_back_through_gnome_only_on_gnome() {
        let rebound = |c: &[String]| c.iter().any(|m| m == "RebindShortcuts");
        let Some(gnome) = run_until(Desktop::Gnome, true, rebound).await else {
            eprintln!("skipped: dbus-daemon is not installed");
            return;
        };
        assert!(rebound(&gnome), "GNOME was not asked: {gnome:?}");
        let kde = run_until(Desktop::Kde, true, rebound).await.unwrap();
        assert!(!bound(&kde).is_empty(), "the binding never ran: {kde:?}");
        assert!(!rebound(&kde), "GNOME's rebind was called on KDE: {kde:?}");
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
        let run = tokio::spawn(shortcuts_loop(
            portal,
            Desktop::Gnome,
            store,
            |_| {},
            |_| {},
            STALL,
            chans,
        ));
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
