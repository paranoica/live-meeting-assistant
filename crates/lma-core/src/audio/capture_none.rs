use tokio::sync::mpsc;

use super::{Block, Plan};

pub struct Capture(());

impl Capture {
    pub fn start(
        _plan: Plan,
        _tx: mpsc::Sender<Block>,
        _errors: mpsc::Sender<String>,
    ) -> anyhow::Result<Self> {
        anyhow::bail!("audio capture is not supported on this OS yet")
    }
}
