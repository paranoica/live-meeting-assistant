//! xdg-desktop-portal: global shortcuts and screenshots, the Wayland-safe way to get both.

use std::collections::BTreeMap;
use std::path::PathBuf;

use ashpd::desktop::global_shortcuts::{
    BindShortcutsOptions, ConfigureShortcutsOptions, GlobalShortcuts, NewShortcut,
};
use ashpd::desktop::screenshot::{ScreenshotOptions, ScreenshotProxy};
use ashpd::zbus;
use futures_util::StreamExt;
use tokio::sync::mpsc;

use crate::control::Command;

pub const APP_ID: &str = "io.github.paranoica.Lma";

/// The portal identifies host (unsandboxed) apps by a desktop file; without one GNOME refuses
/// GlobalShortcuts. Writes it to `~/.local/share/applications` when missing.
///
/// # Errors
/// When the file cannot be written.
pub fn ensure_desktop_file() -> anyhow::Result<PathBuf> {
    let base = std::env::var_os("XDG_DATA_HOME")
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
        .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".local/share")))
        .ok_or_else(|| anyhow::anyhow!("neither XDG_DATA_HOME nor HOME is set"))?;
    let path = base.join("applications").join(format!("{APP_ID}.desktop"));
    let entry = desktop_entry(&std::env::current_exe()?.to_string_lossy());
    // Rewritten when the binary moved (e.g. from target/ to ~/.local/bin).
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
        "[Desktop Entry]\nType=Application\nName=LMA\nComment=Linux Meeting Assistant\n\
         Exec={quoted} run\nTerminal=false\nNoDisplay=true\nCategories=Utility;\n"
    )
}

/// One session-bus connection registered under the app id, shared by all portal calls; the
/// portal matches the registration to the D-Bus sender.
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

/// Binds the shortcuts, reports the triggers the desktop actually bound (the user may change
/// them in GNOME's dialog, now or later from the settings window) and forwards activations as
/// commands until the session ends. Each message on `configure` opens GNOME's dialog again.
///
/// # Errors
/// When the portal has no GlobalShortcuts or the user declines the binding.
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

/// Takes a full-screen screenshot without the interactive dialog and returns PNG bytes.
///
/// GNOME keeps screenshot permission per app id and will only ask while the app has focus,
/// which an overlay never has. The registered connection is tried first (works after
/// `lma setup`), then a plain connection, which GNOME treats as an unsandboxed host app.
///
/// # Errors
/// When both attempts fail or the file cannot be read.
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

/// Grants LMA's app id the screenshot permission in the portal permission store, the same
/// entry GNOME's "allow" dialog would write. Run only from `lma setup`.
///
/// # Errors
/// When the permission store is unreachable.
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

/// GNOME's portal saves every screenshot into the Pictures folder. LMA only needs the bytes,
/// so the file it caused is removed, but only when it has the portal's fresh-screenshot shape:
/// nothing else is ever deleted.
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
