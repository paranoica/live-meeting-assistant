use std::collections::VecDeque;
use std::path::Path;

use super::VadTune;
use super::utter::Utterance;

const RATE: usize = crate::audio::SAMPLE_RATE as usize;

const HISTORY: usize = RATE * 40;

// Shortest in-progress speech worth decoding for a live draft; below this there is nothing to show.
const LIVE_MIN: usize = RATE / 3;

pub struct Silero {
    vad: sherpa_onnx::VoiceActivityDetector,

    pad: usize,
    history: VecDeque<f32>,
    base: u64,

    emitted_to: u64,

    // longest un-emitted tail a live decode will look at, so a run that has not been cut yet (or
    // speech starting after a long quiet stretch) does not grow the buffer without bound
    cap: u64,
}

impl Silero {
    pub fn new(model: &Path) -> anyhow::Result<Self> {
        Self::tuned(model, VadTune::default())
    }

    pub fn tuned(model: &Path, tune: VadTune) -> anyhow::Result<Self> {
        let config = sherpa_onnx::VadModelConfig {
            silero_vad: sherpa_onnx::SileroVadModelConfig {
                model: Some(model.to_string_lossy().into_owned()),
                threshold: tune.threshold,
                min_silence_duration: tune.min_silence,
                min_speech_duration: tune.min_speech,
                window_size: 512,
                max_speech_duration: tune.max_speech,
            },
            sample_rate: RATE as i32,
            num_threads: 1,
            ..Default::default()
        };
        let vad = sherpa_onnx::VoiceActivityDetector::create(&config, 60.0).ok_or_else(|| {
            anyhow::anyhow!("cannot load the Silero VAD model {}", model.display())
        })?;
        let pad = (tune.pad_secs.max(0.0) * RATE as f32) as usize;
        let cap = ((tune.max_speech + tune.pad_secs + 1.0) * RATE as f32) as u64;
        Ok(Self {
            vad,
            pad,
            history: VecDeque::with_capacity(HISTORY),
            base: 0,
            emitted_to: 0,
            cap,
        })
    }

    // The speech being spoken right now but not yet cut into a final utterance: the un-emitted
    // tail of the history while the VAD still hears speech, capped so a long run or speech after a
    // quiet stretch does not return a huge buffer. `None` when no speech is in progress or the
    // tail is too short to bother decoding. Read-only; does not consume anything.
    pub fn in_progress(&self) -> Option<Utterance> {
        if !self.vad.detected() {
            return None;
        }
        let fed = self.base + self.history.len() as u64;
        let start = fed.saturating_sub(self.cap).max(self.emitted_to).max(self.base);
        if fed.saturating_sub(start) < LIVE_MIN as u64 {
            return None;
        }
        let at = |i: u64| usize::try_from(i - self.base).unwrap_or(0);
        Some(Utterance { start, audio: self.history.range(at(start)..).copied().collect() })
    }

    pub fn push(&mut self, samples: &[f32]) -> Vec<Utterance> {
        self.history.extend(samples);
        let over = self.history.len().saturating_sub(HISTORY);
        self.history.drain(..over);
        self.base += over as u64;
        self.vad.accept_waveform(samples);
        self.drain()
    }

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

    fn cut(&self, start: u64, end: u64, speech: &[f32]) -> Utterance {
        let fed = self.base + self.history.len() as u64;
        let pad = self.pad as u64;
        let from = start.saturating_sub(pad).max(self.base).max(self.emitted_to.min(start));
        let to = (end + pad).min(fed);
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
            assert!(a.start.abs_diff(b.start) <= RATE as u64 / 5, "{} vs {}", a.start, b.start);
        }
        let first = &out[0];
        let at = usize::try_from(first.start).unwrap();
        assert_eq!(first.audio[..100], audio[at..at + 100], "start points into the stream");
    }

    #[test]
    fn in_progress_shows_the_phrase_before_it_is_cut_and_nothing_after() {
        let (Some(m), Some(audio)) = (model(), speech()) else {
            return eprintln!("no model or recording, skipped");
        };
        let mut s = Silero::new(&m).unwrap();
        assert!(s.in_progress().is_none(), "nothing fed yet");

        // feed 5s of the first question without flushing; after the recording's lead-in the VAD
        // hears speech and the phrase is still going (it is not cut before 4s, see below)
        let part = RATE * 5;
        let cut: Vec<Utterance> = audio[..part].chunks(320).flat_map(|c| s.push(c)).collect();
        assert!(cut.is_empty(), "the phrase is not cut yet");
        let live = s.in_progress().expect("speech in progress shows a partial");
        assert!(live.audio.len() >= LIVE_MIN, "the partial carries the speech so far");
        let at = usize::try_from(live.start).unwrap();
        assert_eq!(live.audio[..100], audio[at..at + 100], "the partial points into the stream");

        s.flush();
        assert!(s.in_progress().is_none(), "after the cut no speech is in progress");
    }

    #[test]
    fn a_flush_ends_the_phrase_in_progress() {
        let (Some(m), Some(audio)) = (model(), speech()) else {
            return eprintln!("no model or recording, skipped");
        };
        let mut s = Silero::new(&m).unwrap();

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
