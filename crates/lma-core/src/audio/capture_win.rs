use lma_platform::audio_in::{Capture as Stream, Source};
use tokio::sync::mpsc;

use super::{Block, Channel, Plan};

pub struct Capture {
    _streams: Vec<Stream>,
}

impl Capture {
    pub fn start(
        plan: Plan,
        tx: mpsc::Sender<Block>,
        errors: mpsc::Sender<String>,
    ) -> anyhow::Result<Self> {
        let Plan::Streams { mic, system } = plan.clone();
        let mut streams = Vec::new();
        for (on, source, channel) in
            [(mic, Source::Mic, Channel::Mic), (system, Source::System, Channel::System)]
        {
            if !on {
                continue;
            }
            let tx = tx.clone();
            let errors = errors.clone();
            let mut dropped = 0u64;
            let stream = Stream::start(
                source,
                move |samples| {
                    if tx.try_send((channel, samples)).is_err() {
                        dropped += 1;
                        if dropped.is_power_of_two() {
                            tracing::warn!(?channel, dropped, "audio blocks dropped");
                        }
                    }
                },
                move |e| {
                    if errors.try_send(format!("audio capture failed: {e}")).is_err() {
                        tracing::error!("audio capture failed: {e}");
                    }
                },
            )?;
            streams.push(stream);
        }
        tracing::info!(?plan, "audio capture running");
        Ok(Self { _streams: streams })
    }
}

impl Drop for Capture {
    fn drop(&mut self) {
        for s in &self._streams {
            s.request_stop();
        }
    }
}
