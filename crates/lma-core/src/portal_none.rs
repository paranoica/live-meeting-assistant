use std::collections::BTreeMap;
use std::path::PathBuf;

use tokio::sync::{mpsc, watch};

use crate::control::Command;
pub use crate::shortcuts::{APP_ID, Shortcut, Wish};

const UNSUPPORTED: &str = "desktop portals are not available on this OS";

pub fn set_activation_token(_token: Option<String>) {}

pub fn take_activation_token() -> Option<String> {
    None
}

pub fn remove_legacy_desktop() {}

pub fn ensure_desktop_file() -> anyhow::Result<PathBuf> {
    anyhow::bail!(UNSUPPORTED)
}

#[derive(Clone)]
pub struct Portal(());

impl Portal {
    pub(crate) async fn usable(&self) -> bool {
        cfg!(windows)
    }
}

pub async fn connect() -> anyhow::Result<Portal> {
    anyhow::ensure!(cfg!(windows), UNSUPPORTED);
    Ok(Portal(()))
}

pub fn denied(_e: &anyhow::Error) -> bool {
    false
}

pub fn missing(_e: &anyhow::Error) -> bool {
    false
}

pub async fn run_shortcuts(
    _connection: Portal,
    _bound_to: impl Fn(BTreeMap<String, String>),
    _waiting: impl Fn(bool),
    _tx: mpsc::Sender<Command>,
    _configure: mpsc::Receiver<()>,
    _wish: watch::Receiver<Wish>,
) -> anyhow::Result<()> {
    anyhow::bail!(UNSUPPORTED)
}

pub async fn screenshot(_portal: &Portal) -> anyhow::Result<Vec<u8>> {
    tokio::task::spawn_blocking(|| crate::app::frame_png(lma_platform::screen::capture()?)).await?
}

pub async fn grant_screenshot() -> anyhow::Result<()> {
    anyhow::ensure!(cfg!(windows), UNSUPPORTED);
    Ok(())
}

pub async fn revoke_screenshot() -> anyhow::Result<()> {
    anyhow::ensure!(cfg!(windows), UNSUPPORTED);
    Ok(())
}

pub async fn cleanup() {}
