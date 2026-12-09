use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::Mutex;

use ashpd::desktop::global_shortcuts::{
    BindShortcutsOptions, ConfigureShortcutsOptions, GlobalShortcuts, NewShortcut,
};
use ashpd::desktop::screenshot::{ScreenshotOptions, ScreenshotProxy};
use ashpd::zbus;
use futures_util::StreamExt;
use tokio::sync::mpsc;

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
    let base = std::env::var_os("XDG_DATA_HOME")
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
        .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".local/share")))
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

pub async fn connect() -> anyhow::Result<zbus::Connection> {
    let conn = zbus::Connection::session().await?;
    if let Err(e) = ashpd::register_host_app_with_connection(conn.clone(), APP_ID.try_into()?).await
    {
        tracing::warn!("portal host registration failed (older portal?): {e}");
    }
    Ok(conn)
}

pub struct Shortcut {
    pub id: &'static str,
    pub description: &'static str,
    pub trigger: String,
    pub command: Command,
}

pub async fn run_shortcuts(
    conn: zbus::Connection,
    shortcuts: Vec<Shortcut>,
    bound_to: impl Fn(BTreeMap<String, String>),
    tx: mpsc::Sender<Command>,
    mut configure: mpsc::Receiver<()>,
) -> anyhow::Result<()> {
    let portal = GlobalShortcuts::with_connection(conn).await?;
    let session = portal.create_session(Default::default()).await?;
    let wanted: Vec<NewShortcut> = shortcuts
        .iter()
        .map(|s| NewShortcut::new(s.id, s.description).preferred_trigger(s.trigger.as_str()))
        .collect();
    let bound = portal
        .bind_shortcuts(&session, &wanted, None, BindShortcutsOptions::default())
        .await?
        .response()?;
    let labels = |list: &[ashpd::desktop::global_shortcuts::Shortcut]| {
        let mut labels = BTreeMap::new();
        for s in list {
            tracing::info!("shortcut {}: {}", s.id(), s.trigger_description());
            labels.insert(s.id().to_owned(), crate::i18n::accel_label(s.trigger_description()));
        }
        labels
    };
    bound_to(labels(bound.shortcuts()));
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
            Some(event) = changed.next() => bound_to(labels(event.shortcuts())),
            Some(()) = configure.recv() => {
                let options = ConfigureShortcutsOptions::default();
                if let Err(e) = portal.configure_shortcuts(&session, None, options).await {
                    tracing::warn!("cannot open GNOME's shortcut settings: {e}");
                }
            }
            else => break,
        }
    }
    drop(session);
    Ok(())
}

pub async fn screenshot(conn: &zbus::Connection) -> anyhow::Result<Vec<u8>> {
    match shoot(conn).await {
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
