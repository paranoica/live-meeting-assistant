//! Tells the voices on the call's side apart. Each utterance gets a voice print; a print close
//! to one heard before gets that voice's number, any other a new number.
#![cfg_attr(not(feature = "sherpa"), allow(dead_code))]

/// Shorter utterances carry too little voice to tell; they go to whoever spoke last.
pub const MIN_AUDIO: usize = crate::audio::SAMPLE_RATE as usize;
/// More voices than this in one call are taken as the closest known one.
pub const MAX_VOICES: usize = 8;

/// Makes the voice print of an utterance; `None` when it is too short to tell.
pub trait Print: Send {
    fn print(&self, audio: &[f32]) -> Option<Vec<f32>>;
}

/// Similarity above which two prints of the default model are one voice. On the bench
/// 0.3 already merged two people; above it one bilingual speaker splits in two.
pub const THRESHOLD: f32 = 0.4;

/// The voice print model when `stt.voices` is on, the build has it and the file is there.
pub fn model_path(cfg: &crate::config::SttConfig) -> Option<std::path::PathBuf> {
    let p = crate::config::Config::data_dir().join("models").join(MODEL);
    (cfg!(feature = "sherpa") && cfg.voices && p.exists()).then_some(p)
}

/// Loads the voice print model; without it voices go unnumbered.
pub fn load(model: &std::path::Path) -> Option<Box<dyn Print>> {
    #[cfg(feature = "sherpa")]
    match Voices::new(model) {
        Ok(v) => return Some(Box::new(v)),
        Err(e) => tracing::warn!("{e:#}; the call's voices are not told apart"),
    }
    #[cfg(not(feature = "sherpa"))]
    let _ = model;
    None
}

/// The default voice print model, in the models directory.
pub const MODEL: &str = "nemo_en_titanet_small.onnx";

/// The voices heard so far, as the running mean of their prints.
#[derive(Debug)]
pub struct Prints {
    known: Vec<(Vec<f32>, usize)>,
    /// Cosine similarity a print needs to count as a known voice.
    threshold: f32,
    last: Option<u8>,
}

impl Prints {
    pub fn new(threshold: f32) -> Self {
        Self { known: Vec::new(), threshold, last: None }
    }

    /// The voice number, from 1, for an utterance with this print; `None` for no print is
    /// whoever spoke last.
    pub fn place(&mut self, print: Option<&[f32]>) -> Option<u8> {
        let Some(print) = print.map(unit) else { return self.last };
        let best = self
            .known
            .iter()
            .enumerate()
            .map(|(i, (c, _))| (i, cosine(c, &print)))
            .max_by(|a, b| a.1.total_cmp(&b.1));
        let i = match best {
            Some((i, score)) if score >= self.threshold || self.known.len() >= MAX_VOICES => {
                let (c, n) = &mut self.known[i];
                *n += 1;
                let w = 1.0 / *n as f32;
                for (a, b) in c.iter_mut().zip(&print) {
                    *a += (b - *a) * w;
                }
                *c = unit(c);
                i
            }
            _ => {
                self.known.push((print, 1));
                self.known.len() - 1
            }
        };
        self.last = u8::try_from(i + 1).ok();
        self.last
    }
}

fn unit(v: &[f32]) -> Vec<f32> {
    let n = v.iter().map(|x| x * x).sum::<f32>().sqrt();
    if n == 0.0 { v.to_vec() } else { v.iter().map(|x| x / n).collect() }
}

fn cosine(a: &[f32], b: &[f32]) -> f32 {
    a.iter().zip(b).map(|(x, y)| x * y).sum()
}

/// Voice prints from a speaker-embedding model.
#[cfg(feature = "sherpa")]
pub struct Voices {
    model: sherpa_onnx::SpeakerEmbeddingExtractor,
}

#[cfg(feature = "sherpa")]
impl Print for Voices {
    fn print(&self, audio: &[f32]) -> Option<Vec<f32>> {
        Voices::print(self, audio)
    }
}

#[cfg(feature = "sherpa")]
impl Voices {
    /// # Errors
    /// When the model does not load.
    pub fn new(model: &std::path::Path) -> anyhow::Result<Self> {
        let config = sherpa_onnx::SpeakerEmbeddingExtractorConfig {
            model: Some(model.to_string_lossy().into_owned()),
            num_threads: 1,
            ..Default::default()
        };
        let model = sherpa_onnx::SpeakerEmbeddingExtractor::create(&config).ok_or_else(|| {
            anyhow::anyhow!("cannot load the voice print model {}", model.display())
        })?;
        Ok(Self { model })
    }

    /// The print of an utterance, or `None` when it is too short to tell.
    pub fn print(&self, audio: &[f32]) -> Option<Vec<f32>> {
        if audio.len() < MIN_AUDIO {
            return None;
        }
        let stream = self.model.create_stream()?;
        stream.accept_waveform(crate::audio::SAMPLE_RATE as i32, audio);
        stream.input_finished();
        if !self.model.is_ready(&stream) {
            return None;
        }
        self.model.compute(&stream)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn v(x: f32, y: f32) -> Vec<f32> {
        vec![x, y]
    }

    #[test]
    fn close_prints_are_one_voice_and_far_ones_a_new_one() {
        let mut p = Prints::new(0.8);
        assert_eq!(p.place(Some(&v(1.0, 0.0))), Some(1));
        assert_eq!(p.place(Some(&v(0.95, 0.1))), Some(1));
        assert_eq!(p.place(Some(&v(0.0, 1.0))), Some(2));
        assert_eq!(p.place(Some(&v(0.9, 0.05))), Some(1), "the first voice again");
        assert_eq!(p.place(None), Some(1), "too short to tell: whoever spoke last");
        assert_eq!(p.place(Some(&v(0.1, 1.0))), Some(2));
        assert_eq!(p.place(None), Some(2));
    }

    #[test]
    fn before_anyone_is_heard_a_short_utterance_has_no_voice() {
        let mut p = Prints::new(0.8);
        assert_eq!(p.place(None), None);
    }

    #[test]
    fn a_crowded_call_reuses_the_closest_voice() {
        let mut p = Prints::new(0.999);
        for i in 0..MAX_VOICES {
            let a = i as f32 * 0.3;
            assert_eq!(p.place(Some(&v(a.cos(), a.sin()))), u8::try_from(i + 1).ok());
        }
        assert_eq!(p.place(Some(&v(1.0, 0.01))), Some(1), "no ninth voice");
    }

    /// The labelled voices of sherpa-onnx's speaker-recognition test data and our
    /// own recordings, interleaved like turns in a call. Prints how alike prints of one voice
    /// and of different voices are, and per threshold which utterances got which number.
    /// `LMA_VOICE_MODEL` picks the model file in the models directory.
    #[cfg(feature = "sherpa")]
    #[test]
    #[ignore = "needs the voice print models and ~/lma-bench recordings"]
    fn bench_voices() {
        use std::collections::BTreeMap;
        let home = std::path::PathBuf::from(std::env::var_os("HOME").unwrap());
        let models = crate::config::Config::data_dir().join("models");
        let model = models.join(std::env::var("LMA_VOICE_MODEL").unwrap_or_else(|_| MODEL.into()));
        let wav = |p: &std::path::Path| crate::bench::read_wav(&std::fs::read(p).unwrap()).unwrap();
        let mut turns: Vec<(String, String, Vec<f32>)> = Vec::new();
        let sr = home.join("lma-bench/voices/sr-data");
        for dir in ["enroll", "test", "test/3d-speaker"] {
            for e in std::fs::read_dir(sr.join(dir)).unwrap().flatten() {
                let p = e.path();
                if p.extension().is_some_and(|x| x == "wav") {
                    let file = p.file_stem().unwrap().to_string_lossy().into_owned();
                    let who = file.split(['-', '_']).next().unwrap().to_owned();
                    turns.push((who, file, wav(&p)));
                }
            }
        }
        let mut cut = crate::audio::Cutter::new(-45.0, Some(&models.join("silero_vad.onnx")));
        let own = wav(&home.join("lma-bench/interview_ru.wav"));
        let mut mine: Vec<_> = own.chunks(320).flat_map(|c| cut.push(c)).collect();
        mine.extend(cut.flush());
        turns.extend(mine.into_iter().map(|u| ("owner".into(), "owner".into(), u.audio)));
        let mut x = 7u64;
        for i in (1..turns.len()).rev() {
            x = x.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1);
            turns.swap(i, (x >> 33) as usize % (i + 1));
        }
        let probe = Voices::new(&model).unwrap();
        let prints: Vec<_> =
            turns.iter().filter_map(|(w, _, a)| probe.print(a).map(|p| (w, unit(&p)))).collect();
        let (mut same, mut other) = (Vec::new(), Vec::new());
        for (i, (wa, pa)) in prints.iter().enumerate() {
            for (wb, pb) in &prints[i + 1..] {
                if wa == wb { same.push(cosine(pa, pb)) } else { other.push(cosine(pa, pb)) }
            }
        }
        let mean = |v: &[f32]| v.iter().sum::<f32>() / v.len().max(1) as f32;
        println!(
            "{}: same voice mean {:.2}, different voices mean {:.2} max {:.2}",
            model.display(),
            mean(&same),
            mean(&other),
            other.iter().copied().fold(f32::MIN, f32::max)
        );
        for threshold in [0.3, 0.4, 0.5] {
            let voices = Voices::new(&model).unwrap();
            let mut prints = Prints::new(threshold);
            let mut seen = BTreeMap::<Option<u8>, BTreeMap<String, usize>>::new();
            for (who, file, audio) in &turns {
                let label = if who.starts_with("speaker") { file.clone() } else { who.clone() };
                let print = voices.print(audio);
                let who = prints.place(print.as_deref());
                *seen.entry(who).or_default().entry(label).or_default() += 1;
            }
            println!("threshold {threshold}: {} voices", seen.len());
            for (v, names) in &seen {
                println!("  {v:?}: {names:?}");
            }
        }
    }
}
