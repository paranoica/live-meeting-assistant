//! Cuts a live stream into utterances with Silero VAD, which tells a voice from other sound
//! where the loudness cutter only tells loud from quiet.

use std::collections::VecDeque;
use std::path::Path;

use super::utter::Utterance;

const RATE: usize = crate::audio::SAMPLE_RATE as usize;
/// Room kept before and after the detected speech, so the first and last syllables survive.
const PAD: usize = RATE / 5;
/// Recent audio kept to cut the padded utterance from.
const HISTORY: usize = RATE * 40;

pub struct Silero {
    vad: sherpa_onnx::VoiceActivityDetector,
    /// The newest `HISTORY` samples; `base` is the stream index of the first one.
    history: VecDeque<f32>,
    base: u64,
    /// Where the last utterance's padding ended; the next one's padding starts no earlier.
    emitted_to: u64,
}

impl Silero {
    /// # Errors
    /// When the model does not load.
    pub fn new(model: &Path) -> anyhow::Result<Self> {
        let config = sherpa_onnx::VadModelConfig {
            silero_vad: sherpa_onnx::SileroVadModelConfig {
                model: Some(model.to_string_lossy().into_owned()),
                threshold: 0.5,
                min_silence_duration: 0.5,
                min_speech_duration: 0.25,
                window_size: 512,
                max_speech_duration: 15.0,
            },
            sample_rate: RATE as i32,
            num_threads: 1,
            ..Default::default()
        };
        let vad = sherpa_onnx::VoiceActivityDetector::create(&config, 60.0).ok_or_else(|| {
            anyhow::anyhow!("cannot load the Silero VAD model {}", model.display())
        })?;
        Ok(Self { vad, history: VecDeque::with_capacity(HISTORY), base: 0, emitted_to: 0 })
    }

    /// Feeds samples; returns the utterances that ended in them.
    pub fn push(&mut self, samples: &[f32]) -> Vec<Utterance> {
        self.history.extend(samples);
        let over = self.history.len().saturating_sub(HISTORY);
        self.history.drain(..over);
        self.base += over as u64;
        self.vad.accept_waveform(samples);
        self.drain()
    }

    /// Ends the utterance in progress now, so a Hint can use what was just said.
    pub fn flush(&mut self) -> Vec<Utterance> {
        self.vad.flush();
        self.drain()
    }

    fn drain(&mut self) -> Vec<Utterance> {
        let mut out = Vec::new();
        while let Some(seg) = self.vad.front() {
            let start = u64::try_from(seg.start()).unwrap_or(0);
            let end = start + seg.samples().len() as u64;
            let u = self.cut(start, end, seg.samples());
            self.emitted_to = self.emitted_to.max(u.start + u.audio.len() as u64);
            out.push(u);
            self.vad.pop();
        }
        out
    }

    /// The utterance with its padding, from the kept audio where it reaches that far.
    fn cut(&self, start: u64, end: u64, speech: &[f32]) -> Utterance {
        let fed = self.base + self.history.len() as u64;
        let from = start.saturating_sub(PAD as u64).max(self.base).max(self.emitted_to.min(start));
        let to = (end + PAD as u64).min(fed);
        if from > start || to < end {
            return Utterance { start, audio: speech.to_vec() };
        }
        let at = |i: u64| usize::try_from(i - self.base).unwrap_or(0);
        Utterance { start: from, audio: self.history.range(at(from)..at(to)).copied().collect() }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn model() -> Option<std::path::PathBuf> {
        let p = crate::config::Config::data_dir().join("models/silero_vad.onnx");
        p.exists().then_some(p)
    }

    /// One of our recordings, when it is on this machine.
    fn speech() -> Option<Vec<f32>> {
        let home = std::env::var_os("HOME")?;
        let wav = std::path::Path::new(&home).join("lma-bench/interview_ru.wav");
        crate::bench::read_wav(&std::fs::read(wav).ok()?).ok()
    }

    fn feed(s: &mut Silero, audio: &[f32], block: usize) -> Vec<Utterance> {
        let mut out: Vec<Utterance> = audio.chunks(block).flat_map(|c| s.push(c)).collect();
        out.extend(s.flush());
        out
    }

    #[test]
    fn a_steady_tone_or_noise_is_not_speech() {
        let Some(m) = model() else { return eprintln!("no silero_vad.onnx, skipped") };
        let tone: Vec<f32> = (0..RATE * 3).map(|i| 0.3 * (i as f32 * 0.07).sin()).collect();
        let mut x = 1u32;
        let noise: Vec<f32> = (0..RATE * 3)
            .map(|_| {
                x = x.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                (x >> 8) as f32 / (1 << 24) as f32 * 0.4 - 0.2
            })
            .collect();
        for (name, audio) in [("tone", tone), ("noise", noise)] {
            let mut s = Silero::new(&m).unwrap();
            assert!(feed(&mut s, &audio, 320).is_empty(), "{name} was taken for speech");
        }
    }

    #[test]
    fn eight_questions_read_with_pauses_come_out_as_eight_utterances() {
        let (Some(m), Some(audio)) = (model(), speech()) else {
            return eprintln!("no model or recording, skipped");
        };
        let mut s = Silero::new(&m).unwrap();
        let out = feed(&mut s, &audio, 320);
        assert_eq!(out.len(), 8, "{:?}", out.iter().map(|u| u.start).collect::<Vec<_>>());
        for pair in out.windows(2) {
            assert!(pair[0].start + pair[0].audio.len() as u64 <= pair[1].start, "overlap");
        }
        // A monologue longer than the 15 s limit is cut with no pause between the pieces.
        let long: Vec<f32> = audio.iter().copied().cycle().take(audio.len() * 2).collect();
        let mut s = Silero::new(&m).unwrap();
        let pieces = feed(&mut s, &long, 320);
        for pair in pieces.windows(2) {
            assert!(pair[0].start + pair[0].audio.len() as u64 <= pair[1].start, "seam overlap");
        }
        let mut again = Silero::new(&m).unwrap();
        let other = feed(&mut again, &audio, 4096);
        assert_eq!(other.len(), out.len());
        for (a, b) in out.iter().zip(&other) {
            // Silero looks at 32 ms windows, and big blocks move a cut by a few of them.
            assert!(a.start.abs_diff(b.start) <= RATE as u64 / 5, "{} vs {}", a.start, b.start);
        }
        let first = &out[0];
        let at = usize::try_from(first.start).unwrap();
        assert_eq!(first.audio[..100], audio[at..at + 100], "start points into the stream");
    }

    #[test]
    fn a_flush_ends_the_phrase_in_progress() {
        let (Some(m), Some(audio)) = (model(), speech()) else {
            return eprintln!("no model or recording, skipped");
        };
        let mut s = Silero::new(&m).unwrap();
        // The first question starts at about 2.5 s and lasts about 3 s; stop in the middle.
        let cut = RATE * 4;
        let before: Vec<Utterance> = audio[..cut].chunks(320).flat_map(|c| s.push(c)).collect();
        assert!(before.is_empty(), "still speaking");
        let now = s.flush();
        assert_eq!(now.len(), 1);
        assert!(now[0].start as usize + now[0].audio.len() <= cut);
        let rest: Vec<Utterance> = audio[cut..].chunks(320).flat_map(|c| s.push(c)).collect();
        let flushed_to = now[0].start + now[0].audio.len() as u64;
        assert!(
            rest.iter().all(|u| u.start >= flushed_to),
            "no sample of the flushed speech comes out again"
        );
    }
}
