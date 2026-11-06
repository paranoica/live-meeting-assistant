//! Audio capture: the microphone and the system output as separate 16 kHz mono streams.

pub mod utter;
#[cfg(feature = "sherpa")]
pub mod vad;
pub mod virtual_sink;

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

/// Which streams to open.
#[derive(Debug, Clone)]
pub enum Plan {
    /// The default source (mic) and/or the monitor of the default sink (system output).
    Streams { mic: bool, system: bool },
    /// The monitor of one named sink (the virtual mix).
    SinkMonitor(String),
}

/// A block of samples from one stream.
pub type Block = (Channel, Vec<f32>);

/// Owns the PipeWire thread; dropping it stops capture and joins the thread.
pub struct Capture {
    quit: Option<pw::channel::Sender<()>>,
    thread: Option<JoinHandle<()>>,
}

impl Capture {
    /// Starts capture on a dedicated PipeWire thread.
    ///
    /// # Errors
    /// When the thread cannot be spawned. Connection failures inside the thread are reported
    /// through `errors`.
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
                streams.push(open(&core, Channel::Mic, None, tx)?);
            }
            if *system {
                streams.push(open(&core, Channel::System, Some(None), tx)?);
            }
        }
        Plan::SinkMonitor(sink) => {
            streams.push(open(&core, Channel::Mic, Some(Some(sink.as_str())), tx)?);
        }
    }
    tracing::info!(?plan, "audio capture running");
    mainloop.run();
    drop(streams);
    Ok(())
}

/// `monitor`: `None` captures a source; `Some(None)` the default sink's monitor;
/// `Some(Some(name))` the monitor of that sink.
fn open(
    core: &pw::core::CoreRc,
    channel: Channel,
    monitor: Option<Option<&str>>,
    tx: &mpsc::Sender<Block>,
) -> anyhow::Result<(pw::stream::StreamRc, pw::stream::StreamListener<StreamData>)> {
    let mut props = pw::properties::properties! {
        *pw::keys::MEDIA_TYPE => "Audio",
        *pw::keys::MEDIA_CATEGORY => "Capture",
        *pw::keys::MEDIA_ROLE => "Communication",
        *pw::keys::APP_NAME => "LMA",
        *pw::keys::NODE_NAME => match channel { Channel::Mic => "lma-mic", Channel::System => "lma-system" },
    };
    if let Some(target) = monitor {
        props.insert(*pw::keys::STREAM_CAPTURE_SINK, "true");
        if let Some(name) = target {
            props.insert(*pw::keys::TARGET_OBJECT, name);
        }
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

/// 16 kHz mono F32LE; PipeWire's adapter converts from whatever the device runs at.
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

/// Cuts one stream into utterances: Silero VAD when it is built in and its model is there,
/// loudness otherwise.
pub enum Cutter {
    Loud(utter::Utterer),
    #[cfg(feature = "sherpa")]
    Silero(Box<vad::Silero>),
}

impl Cutter {
    /// `silero` is the model path when `stt.vad` asks for it.
    pub fn new(silence_dbfs: f32, silero: Option<&std::path::Path>) -> Self {
        #[cfg(feature = "sherpa")]
        if let Some(model) = silero {
            match vad::Silero::new(model) {
                Ok(v) => return Self::Silero(Box::new(v)),
                Err(e) => tracing::warn!("{e:#}; cutting speech by loudness"),
            }
        }
        #[cfg(not(feature = "sherpa"))]
        let _ = silero;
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
}
