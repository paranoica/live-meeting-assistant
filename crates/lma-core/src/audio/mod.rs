pub mod utter;
#[cfg(feature = "sherpa")]
pub mod vad;

use std::thread::JoinHandle;

use pipewire as pw;
use pw::spa;
use pw::spa::pod::Pod;
use tokio::sync::mpsc;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Channel {
    Mic,
    System,
}

pub const SAMPLE_RATE: u32 = 16_000;

#[derive(Debug, Clone)]
pub enum Plan {
    Streams { mic: bool, system: bool },
}

pub type Block = (Channel, Vec<f32>);

pub struct Capture {
    quit: Option<pw::channel::Sender<()>>,
    thread: Option<JoinHandle<()>>,
}

impl Capture {
    pub fn start(
        plan: Plan,
        tx: mpsc::Sender<Block>,
        errors: mpsc::Sender<String>,
    ) -> anyhow::Result<Self> {
        let (quit_tx, quit_rx) = pw::channel::channel::<()>();
        let thread = std::thread::Builder::new().name("lma-pipewire".into()).spawn(move || {
            if let Err(e) = run(&plan, &tx, quit_rx) {
                let _ = errors.blocking_send(format!("audio capture failed: {e}"));
            }
        })?;
        Ok(Self { quit: Some(quit_tx), thread: Some(thread) })
    }
}

impl Drop for Capture {
    fn drop(&mut self) {
        if let Some(q) = self.quit.take() {
            let _ = q.send(());
        }
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

struct StreamData {
    channel: Channel,
    tx: mpsc::Sender<Block>,
    dropped: u64,
}

fn run(
    plan: &Plan,
    tx: &mpsc::Sender<Block>,
    quit: pw::channel::Receiver<()>,
) -> anyhow::Result<()> {
    pw::init();
    let mainloop = pw::main_loop::MainLoopRc::new(None)?;
    let context = pw::context::ContextRc::new(&mainloop, None)?;
    let core = context.connect_rc(None)?;
    let _quit = quit.attach(mainloop.loop_(), {
        let mainloop = mainloop.clone();
        move |()| mainloop.quit()
    });

    let mut streams = Vec::new();
    match plan {
        Plan::Streams { mic, system } => {
            if *mic {
                streams.push(open(&core, Channel::Mic, false, tx)?);
            }
            if *system {
                streams.push(open(&core, Channel::System, true, tx)?);
            }
        }
    }
    tracing::info!(?plan, "audio capture running");
    mainloop.run();
    drop(streams);
    Ok(())
}

fn open(
    core: &pw::core::CoreRc,
    channel: Channel,
    monitor: bool,
    tx: &mpsc::Sender<Block>,
) -> anyhow::Result<(pw::stream::StreamRc, pw::stream::StreamListener<StreamData>)> {
    let mut props = pw::properties::properties! {
        *pw::keys::MEDIA_TYPE => "Audio",
        *pw::keys::MEDIA_CATEGORY => "Capture",
        *pw::keys::MEDIA_ROLE => "Communication",
        *pw::keys::APP_NAME => "LMA",
        *pw::keys::NODE_NAME => match channel { Channel::Mic => "lma-mic", Channel::System => "lma-system" },
    };
    if monitor {
        props.insert(*pw::keys::STREAM_CAPTURE_SINK, "true");
    }
    let stream = pw::stream::StreamRc::new(core.clone(), "lma-capture", props)?;
    let listener = stream
        .add_local_listener_with_user_data(StreamData { channel, tx: tx.clone(), dropped: 0 })
        .state_changed(|_, data, old, new| {
            tracing::debug!(channel = ?data.channel, ?old, ?new, "capture stream state");
        })
        .process(|stream, data| {
            let Some(mut buffer) = stream.dequeue_buffer() else { return };
            let datas = buffer.datas_mut();
            let Some(first) = datas.first_mut() else { return };
            let size = usize::try_from(first.chunk().size()).unwrap_or(0);
            let Some(bytes) = first.data() else { return };
            let bytes = &bytes[..size.min(bytes.len())];
            if bytes.is_empty() {
                return;
            }
            let samples: Vec<f32> = bytes
                .chunks_exact(4)
                .map(|b| f32::from_le_bytes([b[0], b[1], b[2], b[3]]))
                .collect();
            if data.tx.try_send((data.channel, samples)).is_err() {
                data.dropped += 1;
                if data.dropped.is_power_of_two() {
                    tracing::warn!(channel = ?data.channel, dropped = data.dropped, "audio blocks dropped");
                }
            }
        })
        .register()?;

    let pod = format_pod()?;
    let mut params = [Pod::from_bytes(&pod).ok_or_else(|| anyhow::anyhow!("bad format pod"))?];
    stream.connect(
        spa::utils::Direction::Input,
        None,
        pw::stream::StreamFlags::AUTOCONNECT | pw::stream::StreamFlags::MAP_BUFFERS,
        &mut params,
    )?;
    Ok((stream, listener))
}

fn format_pod() -> anyhow::Result<Vec<u8>> {
    let mut info = spa::param::audio::AudioInfoRaw::new();
    info.set_format(spa::param::audio::AudioFormat::F32LE);
    info.set_rate(SAMPLE_RATE);
    info.set_channels(1);
    let obj = spa::pod::Object {
        type_: spa::utils::SpaTypes::ObjectParamFormat.as_raw(),
        id: spa::param::ParamType::EnumFormat.as_raw(),
        properties: info.into(),
    };
    let (cursor, _) = spa::pod::serialize::PodSerializer::serialize(
        std::io::Cursor::new(Vec::new()),
        &spa::pod::Value::Object(obj),
    )
    .map_err(|e| anyhow::anyhow!("serialize format pod: {e:?}"))?;
    Ok(cursor.into_inner())
}

// Silero VAD knobs, exposed so the STT benchmark can sweep endpointing (stutter/pause tuning).
// `max_speech` caps how long a run of speech grows before it is cut even without a pause, and
// `min_silence` is how long a pause must last to end a line. Live text shows the words as they are
// spoken, so a final no longer has to arrive early: the cap and the pause are kept loose enough
// that continuous speech stays one coherent line instead of being chopped mid-thought. The
// benchmark passes its own tune, so sweeps are unaffected.
#[derive(Clone, Copy, Debug)]
pub struct VadTune {
    pub threshold: f32,
    pub min_silence: f32,
    pub min_speech: f32,
    pub max_speech: f32,
    pub pad_secs: f32,
}

impl Default for VadTune {
    fn default() -> Self {
        Self {
            threshold: 0.5,
            min_silence: 0.45,
            min_speech: 0.25,
            max_speech: 12.0,
            pad_secs: 0.2,
        }
    }
}

pub enum Cutter {
    Loud(utter::Utterer),
    #[cfg(feature = "sherpa")]
    Silero(Box<vad::Silero>),
}

impl Cutter {
    pub fn new(silence_dbfs: f32, silero: Option<&std::path::Path>) -> Self {
        Self::tuned(silence_dbfs, silero, VadTune::default())
    }

    pub fn tuned(silence_dbfs: f32, silero: Option<&std::path::Path>, tune: VadTune) -> Self {
        #[cfg(feature = "sherpa")]
        if let Some(model) = silero {
            match vad::Silero::tuned(model, tune) {
                Ok(v) => return Self::Silero(Box::new(v)),
                Err(e) => tracing::warn!("{e:#}; cutting speech by loudness"),
            }
        }
        #[cfg(not(feature = "sherpa"))]
        let _ = (silero, tune);
        Self::Loud(utter::Utterer::new(silence_dbfs))
    }

    pub fn push(&mut self, samples: &[f32]) -> Vec<utter::Utterance> {
        match self {
            Self::Loud(u) => u.push(samples),
            #[cfg(feature = "sherpa")]
            Self::Silero(v) => v.push(samples),
        }
    }

    pub fn flush(&mut self) -> Vec<utter::Utterance> {
        match self {
            Self::Loud(u) => u.flush().into_iter().collect(),
            #[cfg(feature = "sherpa")]
            Self::Silero(v) => v.flush(),
        }
    }

    pub fn is_silero(&self) -> bool {
        !matches!(self, Self::Loud(_))
    }

    // The speech being spoken right now but not yet cut, for a live draft. Only the Silero cutter
    // tracks this; the loudness fallback has no in-progress view and returns None.
    pub fn in_progress(&self) -> Option<utter::Utterance> {
        match self {
            Self::Loud(_) => None,
            #[cfg(feature = "sherpa")]
            Self::Silero(v) => v.in_progress(),
        }
    }
}
