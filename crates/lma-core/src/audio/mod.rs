pub mod utter;
#[cfg(feature = "sherpa")]
pub mod vad;

#[cfg(target_os = "linux")]
mod pipewire;
#[cfg(any(windows, target_os = "macos"))]
#[path = "capture_win.rs"]
mod pipewire;
#[cfg(not(any(target_os = "linux", windows, target_os = "macos")))]
#[path = "capture_none.rs"]
mod pipewire;

pub use pipewire::Capture;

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
        Self { threshold: 0.5, min_silence: 0.45, min_speech: 0.25, max_speech: 8.0, pad_secs: 0.2 }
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

    pub fn in_progress(&self) -> Option<utter::Utterance> {
        match self {
            Self::Loud(_) => None,
            #[cfg(feature = "sherpa")]
            Self::Silero(v) => v.in_progress(),
        }
    }
}
