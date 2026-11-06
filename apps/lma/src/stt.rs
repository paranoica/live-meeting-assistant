//! Speech-to-text: one utterance of 16 kHz mono samples in, its text out.

use std::path::{Path, PathBuf};

use crate::config::SttConfig;

/// Anything that turns one utterance into text; empty text means nothing was said.
pub trait Hear: Send {
    /// # Errors
    /// Engine failures on this audio; the caller logs them and keeps listening.
    fn hear(&mut self, audio: &[f32]) -> anyhow::Result<Heard>;
}

/// One utterance as the recogniser heard it.
pub struct Heard {
    pub text: String,
    /// Two-letter code, when the engine detects the language.
    pub lang: Option<&'static str>,
}

#[cfg_attr(not(any(feature = "whisper", feature = "sherpa")), allow(dead_code))]
/// The model file or directory for `engine`: `stt.model` when set, else the default name in
/// `~/.local/share/lma/models`.
pub fn model_path(cfg: &SttConfig) -> PathBuf {
    if let Some(p) = &cfg.model {
        return p.clone();
    }
    let name = match cfg.engine.as_str() {
        "whisper" => "ggml-large-v3-turbo-q5_0.bin",
        "parakeet" => "sherpa-onnx-nemo-parakeet-tdt-0.6b-v3-int8",
        "gigaam" => "sherpa-onnx-nemo-transducer-punct-giga-am-v3-russian-2025-12-16",
        _ => "",
    };
    crate::config::Config::data_dir().join("models").join(name)
}

/// Silero's model when `stt.vad` asks for it and it is in the models directory.
pub fn vad_path(cfg: &SttConfig) -> Option<PathBuf> {
    let p = crate::config::Config::data_dir().join("models").join("silero_vad.onnx");
    (cfg.vad == "silero" && p.exists()).then_some(p)
}

/// What each recogniser runs: the final pass always, and in hybrid Parakeet's quick draft
/// before it, from `draft_model`.
pub fn passes(cfg: &SttConfig) -> (SttConfig, Option<SttConfig>) {
    if cfg.engine != "hybrid" {
        return (cfg.clone(), None);
    }
    let fin = SttConfig { engine: "whisper".into(), ..cfg.clone() };
    (fin, Some(parakeet(cfg)))
}

/// Parakeet with the settings of `cfg`, from `draft_model`.
pub fn parakeet(cfg: &SttConfig) -> SttConfig {
    SttConfig { engine: "parakeet".into(), model: cfg.draft_model.clone(), ..cfg.clone() }
}

#[cfg_attr(not(feature = "whisper"), allow(dead_code))]
/// Video memory a Whisper model takes beyond the size of its file. On a GTX 1060 turbo q5_0
/// (547 MiB) took 834 MiB and small q5_1 (181 MiB) 428 MiB; Vulkan counted ~90 MiB more free
/// than the driver did.
const GPU_OVERHEAD: u64 = 400 << 20;

#[cfg_attr(not(feature = "whisper"), allow(dead_code))]
/// Which Whisper models the GPU has room for.
#[derive(Debug, PartialEq, Eq)]
pub enum Room {
    All,
    NoDetector,
    Nothing,
}

#[cfg_attr(not(feature = "whisper"), allow(dead_code))]
/// Room for the main model and, when there is one, the language detector, given `free` bytes
/// of video memory; `None` for unknown is taken as room for all.
pub fn room(free: Option<u64>, main: u64, detector: Option<u64>) -> Room {
    let Some(free) = free else { return Room::All };
    let need = |file: u64| file + GPU_OVERHEAD;
    if free < need(main) {
        Room::Nothing
    } else if detector.is_some_and(|d| free < need(main) + need(d)) {
        Room::NoDetector
    } else {
        Room::All
    }
}

/// Whisper was not loaded: whisper.cpp aborts the whole process when the GPU runs out of
/// memory, so it is not given the chance.
#[derive(Debug)]
pub struct NoGpuRoom {
    pub need: u64,
    pub free: u64,
}

impl std::fmt::Display for NoGpuRoom {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "no room on the GPU for Whisper ({} MB needed, {} MB free)",
            self.need >> 20,
            self.free >> 20
        )
    }
}

impl std::error::Error for NoGpuRoom {}

#[cfg_attr(not(feature = "whisper"), allow(dead_code))]
/// Whisper small, used only to tell Russian from English when `stt.language` is `auto`; picked
/// up when it is in `~/.local/share/lma/models`.
pub fn detector_path() -> Option<PathBuf> {
    let p = crate::config::Config::data_dir().join("models").join("ggml-small-q5_1.bin");
    p.exists().then_some(p)
}

/// Loads the configured engine; slow for real models, so call it off the async runtime.
///
/// # Errors
/// When the engine is not built in or its model does not load.
pub fn engine(cfg: &SttConfig) -> anyhow::Result<Box<dyn Hear>> {
    #[cfg_attr(not(any(feature = "whisper", feature = "sherpa")), allow(unused))]
    let need = |p: &Path| {
        anyhow::ensure!(p.exists(), "speech model not found at {}; see the README", p.display());
        Ok(p.to_path_buf())
    };
    Ok(match cfg.engine.as_str() {
        "placeholder" => {
            Box::new(Placeholder { silence_dbfs: cfg.silence_dbfs, ..Placeholder::default() })
        }
        #[cfg(feature = "whisper")]
        "whisper" => {
            let path = need(&model_path(cfg))?;
            let prompt = vocabulary(&cfg.dictionaries, &cfg.words);
            let mut detector = if cfg.language == "auto" { detector_path() } else { None };
            if cfg.gpu {
                let size = |p: &Path| std::fs::metadata(p).map_or(0, |m| m.len());
                let det = detector.as_deref().map(size);
                let mut free = whisper::gpu_free();
                // Memory another program just let go of shows as free a moment later: Ollama
                // reports a model unloaded ~0.2 s before its video memory is back.
                for _ in 0..4 {
                    if room(free, size(&path), det) == Room::All {
                        break;
                    }
                    std::thread::sleep(std::time::Duration::from_millis(500));
                    free = whisper::gpu_free();
                }
                match room(free, size(&path), det) {
                    Room::All => {}
                    Room::NoDetector => {
                        tracing::warn!("no room on the GPU for the language detector");
                        detector = None;
                    }
                    Room::Nothing => {
                        let need = size(&path) + GPU_OVERHEAD;
                        return Err(NoGpuRoom { need, free: free.unwrap_or(0) }.into());
                    }
                }
            }
            let load = |detector| {
                whisper::Whisper::new(&path, detector, cfg.gpu, &cfg.language, prompt.clone())
            };
            // The detector only saves time: when it does not load, recognise without it.
            let whisper = match detector.as_deref().map(|d| load(Some(d))) {
                Some(Ok(w)) => w,
                Some(Err(e)) => {
                    tracing::warn!("language detector not loaded, going without it: {e:#}");
                    load(None)?
                }
                None => load(None)?,
            };
            Box::new(whisper)
        }
        #[cfg(feature = "sherpa")]
        "parakeet" | "gigaam" => {
            let path = need(&model_path(cfg))?;
            Box::new(sherpa::Sherpa::new(&path, cfg.threads)?)
        }
        other => {
            anyhow::bail!(
                "stt.engine {other:?} is not built into this lma (features: whisper, sherpa)"
            )
        }
    })
}

/// Reports speech-like energy instead of words, so the pipeline runs with no model at all.
pub struct Placeholder {
    pub sample_rate: u32,
    pub silence_dbfs: f32,
}

impl Default for Placeholder {
    fn default() -> Self {
        Self { sample_rate: crate::audio::SAMPLE_RATE, silence_dbfs: -45.0 }
    }
}

impl Hear for Placeholder {
    fn hear(&mut self, audio: &[f32]) -> anyhow::Result<Heard> {
        let level = dbfs(audio);
        let text = if level < self.silence_dbfs {
            String::new()
        } else {
            let secs = audio.len() as f32 / self.sample_rate as f32;
            format!("[speech {secs:.1}s, {level:.0} dBFS]")
        };
        Ok(Heard { text, lang: None })
    }
}

#[cfg_attr(not(feature = "whisper"), allow(dead_code))]
/// Terms the recogniser should spell the way people in the field write them. Whisper takes
/// them as the text that came before the audio, so a mixed Russian and English list also
/// shows it that Latin terms stay Latin inside Russian speech.
const IT_TERMS: &str = "Созвон команды разработки: деплой, стейдж, прод, релиз, пул-реквест, \
мерж, ревью, апрув, баг, фикс, тикет, спринт, дейли, бэкенд, фронтенд, API, JSON, REST, gRPC, \
Kubernetes, Docker, CI/CD, GitHub, GitLab, Jira, Grafana, Prometheus, Kafka, Redis, PostgreSQL, \
Terraform, React, TypeScript, Python, Go, Rust.";

#[cfg_attr(not(feature = "whisper"), allow(dead_code))]
const MED_TERMS: &str = "Medical terms: ECG, troponin, myocardial infarction, tachycardia, \
dyspnea, hypertension, diabetes mellitus, anticoagulation, heparin, apixaban, enoxaparin, \
CT angiography, pulmonary embolism, saturation; ЭКГ, тахикардия, одышка, гипертензия, \
антикоагулянты, тромбоэмболия, сатурация.";

#[cfg_attr(not(feature = "whisper"), allow(dead_code))]
/// The vocabulary hint for the recogniser: the chosen built-in lists and the user's words.
pub fn vocabulary(dictionaries: &[String], words: &str) -> String {
    let mut parts: Vec<&str> = dictionaries
        .iter()
        .filter_map(|d| match d.as_str() {
            "it" => Some(IT_TERMS),
            "med" => Some(MED_TERMS),
            _ => None,
        })
        .collect();
    let words = words.trim();
    if !words.is_empty() {
        parts.push(words);
    }
    parts.join(" ")
}

#[cfg_attr(not(feature = "whisper"), allow(dead_code))]
/// Russian or English by their odds, Russian on a tie; `None` when the winner holds no more
/// than `sure` of the two odds together.
fn ru_or_en(ru: f32, en: f32, sure: f32) -> Option<&'static str> {
    let (lang, top) = if en > ru { ("en", en) } else { ("ru", ru) };
    (top > sure * (ru + en)).then_some(lang)
}

/// RMS level in dBFS; silence and empty input give negative infinity.
pub fn dbfs(samples: &[f32]) -> f32 {
    if samples.is_empty() {
        return f32::NEG_INFINITY;
    }
    let mean_sq = samples.iter().map(|s| s * s).sum::<f32>() / samples.len() as f32;
    10.0 * mean_sq.log10()
}

#[cfg(feature = "whisper")]
pub mod whisper {
    use std::path::Path;

    use anyhow::Context;
    use whisper_rs::{
        FullParams, SamplingStrategy, WhisperContext, WhisperContextParameters, WhisperState,
    };

    use super::{Hear, Heard};

    /// whisper.cpp through whisper-rs, on the GPU through Vulkan when there is one.
    pub struct Whisper {
        state: WhisperState,
        /// A small model for `auto`. Detecting the language with the main model costs a whole
        /// extra pass of its encoder (~1.2 s of the ~2.6 s on a GTX 1060); small does it in
        /// ~0.3 s.
        detector: Option<WhisperState>,
        /// `ru`, `en`, or `auto` for either.
        language: String,
        prompt: String,
        threads: i32,
    }

    /// Free video memory on the GPU whisper.cpp uses, when there is one.
    pub fn gpu_free() -> Option<u64> {
        whisper_rs::vulkan::list_devices().first().map(|d| d.vram.free as u64)
    }

    impl Whisper {
        /// # Errors
        /// When the model file cannot be loaded.
        pub fn new(
            model: &Path,
            detector: Option<&Path>,
            gpu: bool,
            language: &str,
            prompt: String,
        ) -> anyhow::Result<Self> {
            let load = |model: &Path| -> anyhow::Result<WhisperState> {
                let mut params = WhisperContextParameters::default();
                params.use_gpu(gpu).flash_attn(gpu);
                let path = model.to_str().context("model path is not UTF-8")?;
                let ctx = WhisperContext::new_with_params(path, params)
                    .with_context(|| format!("load {}", model.display()))?;
                ctx.create_state().context("whisper state")
            };
            let state = load(model)?;
            let detector = detector.map(load).transpose()?;
            let threads = std::thread::available_parallelism().map_or(4, |n| n.get().min(8)) as i32;
            Ok(Self { state, detector, language: language.to_owned(), prompt, threads })
        }

        fn run(&mut self, audio: &[f32], language: &str) -> anyhow::Result<Heard> {
            let mut p = FullParams::new(SamplingStrategy::Greedy { best_of: 1 });
            p.set_language(Some(language));
            p.set_n_threads(self.threads);
            p.set_no_context(true);
            p.set_no_timestamps(true);
            p.set_suppress_blank(true);
            p.set_print_progress(false);
            p.set_print_realtime(false);
            p.set_print_special(false);
            p.set_print_timestamps(false);
            if !self.prompt.is_empty() {
                p.set_initial_prompt(&self.prompt);
            }
            self.state.full(p, audio).context("whisper")?;
            let mut text = String::new();
            for seg in self.state.as_iter() {
                text.push_str(&seg.to_str_lossy().context("segment text")?);
            }
            let lang = whisper_rs::get_lang_str(self.state.full_lang_id_from_state());
            Ok(Heard { text: text.trim().to_owned(), lang })
        }

        fn hear_either(&mut self, audio: &[f32]) -> anyhow::Result<Heard> {
            if self.language != "auto" {
                let lang = self.language.clone();
                return self.run(audio, &lang);
            }
            let threads = self.threads as usize;
            let mut lang = None;
            if let Some(d) = self.detector.as_mut() {
                let (ru, en) = ru_en_odds(d, audio, threads)?;
                lang = super::ru_or_en(ru, en, DETECTOR_SURE);
            }
            if lang.is_none() {
                let (ru, en) = ru_en_odds(&mut self.state, audio, threads)?;
                lang = super::ru_or_en(ru, en, 0.0);
            }
            self.run(audio, lang.unwrap_or("ru"))
        }
    }

    /// Below this share of the Russian and English odds the small model is not trusted and the
    /// main one decides; on our recordings it never fell under 0.9.
    const DETECTOR_SURE: f32 = 0.8;

    /// How likely the utterance is Russian and how likely English. Whisper picks among ~100
    /// languages and sometimes hears Russian as Ukrainian or Bulgarian, so only these two count.
    fn ru_en_odds(
        state: &mut WhisperState,
        audio: &[f32],
        threads: usize,
    ) -> anyhow::Result<(f32, f32)> {
        state.pcm_to_mel(audio, threads).context("whisper mel")?;
        let (_, probs) = state.lang_detect(0, threads).context("language detection")?;
        let p = |lang| {
            whisper_rs::get_lang_id(lang)
                .and_then(|id| probs.get(usize::try_from(id).ok()?).copied())
                .unwrap_or(0.0)
        };
        Ok((p("ru"), p("en")))
    }

    impl Hear for Whisper {
        fn hear(&mut self, audio: &[f32]) -> anyhow::Result<Heard> {
            self.hear_either(audio)
        }
    }
}

#[cfg(feature = "sherpa")]
pub mod sherpa {
    use std::path::Path;

    use anyhow::Context;
    use sherpa_onnx::{OfflineRecognizer, OfflineRecognizerConfig, OfflineTransducerModelConfig};

    use super::{Hear, Heard};

    /// A NeMo transducer (Parakeet, GigaAM) through sherpa-onnx, on the CPU.
    pub struct Sherpa {
        recognizer: OfflineRecognizer,
        /// What the model can only be: GigaAM knows Russian alone.
        lang: Option<&'static str>,
    }

    impl Sherpa {
        /// `dir` holds `encoder*.onnx`, `decoder*.onnx`, `joiner*.onnx` and `tokens.txt`.
        ///
        /// # Errors
        /// When a file is missing or the model does not load.
        pub fn new(dir: &Path, threads: i32) -> anyhow::Result<Self> {
            let find = |prefix: &str| -> anyhow::Result<String> {
                let mut names: Vec<String> = std::fs::read_dir(dir)
                    .with_context(|| dir.display().to_string())?
                    .filter_map(Result::ok)
                    .filter_map(|e| e.file_name().into_string().ok())
                    .filter(|n| n.starts_with(prefix) && n.ends_with(".onnx"))
                    .collect();
                // Prefer the int8 file when both are there.
                names.sort_by_key(|n| !n.contains("int8"));
                let name = names
                    .first()
                    .with_context(|| format!("no {prefix}*.onnx in {}", dir.display()))?;
                Ok(dir.join(name).to_string_lossy().into_owned())
            };
            let mut config = OfflineRecognizerConfig::default();
            config.model_config.transducer = OfflineTransducerModelConfig {
                encoder: Some(find("encoder")?),
                decoder: Some(find("decoder")?),
                joiner: Some(find("joiner")?),
            };
            config.model_config.tokens =
                Some(dir.join("tokens.txt").to_string_lossy().into_owned());
            config.model_config.model_type = Some("nemo_transducer".into());
            config.model_config.num_threads = threads;
            let recognizer = OfflineRecognizer::create(&config)
                .with_context(|| format!("sherpa-onnx could not load {}", dir.display()))?;
            let name = dir.to_string_lossy().to_lowercase();
            let lang = (name.contains("giga-am") || name.contains("russian")).then_some("ru");
            Ok(Self { recognizer, lang })
        }
    }

    impl Hear for Sherpa {
        fn hear(&mut self, audio: &[f32]) -> anyhow::Result<Heard> {
            let stream = self.recognizer.create_stream();
            stream.accept_waveform(crate::audio::SAMPLE_RATE as i32, audio);
            self.recognizer.decode(&stream);
            let text = stream.get_result().map(|r| r.text).unwrap_or_default();
            Ok(Heard { text: text.trim().to_owned(), lang: self.lang })
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hybrid_is_whisper_after_a_parakeet_draft_each_with_its_own_model() {
        let cfg = SttConfig {
            engine: "hybrid".into(),
            model: Some("/m/whisper.bin".into()),
            draft_model: Some("/m/parakeet".into()),
            ..SttConfig::default()
        };
        let (fin, draft) = passes(&cfg);
        let draft = draft.expect("a draft pass");
        assert_eq!((fin.engine.as_str(), fin.model), ("whisper", Some("/m/whisper.bin".into())));
        assert_eq!((draft.engine.as_str(), draft.model), ("parakeet", Some("/m/parakeet".into())));
        let one = SttConfig { engine: "whisper".into(), ..cfg };
        let (fin, draft) = passes(&one);
        assert!(draft.is_none());
        assert_eq!(fin.engine, "whisper");
    }

    #[test]
    fn whisper_loads_only_what_the_free_video_memory_holds() {
        const MB: u64 = 1 << 20;
        let (main, small) = (547 * MB, 181 * MB);
        // turbo needs 547 + 400 MB, small 181 + 400 MB more.
        assert_eq!(room(Some(947 * MB - 1), main, None), Room::Nothing);
        assert_eq!(room(Some(947 * MB), main, None), Room::All);
        assert_eq!(room(Some(947 * MB), main, Some(small)), Room::NoDetector);
        assert_eq!(room(Some(1528 * MB - 1), main, Some(small)), Room::NoDetector);
        assert_eq!(room(Some(1528 * MB), main, Some(small)), Room::All);
        assert_eq!(room(Some(0), main, Some(small)), Room::Nothing);
        assert_eq!(room(None, main, Some(small)), Room::All, "unknown: try it all");
    }

    /// Run with the GPU nearly full, e.g. a 4B model held by Ollama.
    #[cfg(feature = "whisper")]
    #[test]
    #[ignore = "needs the Whisper model and a GPU with no room left"]
    fn whisper_refuses_a_full_gpu_instead_of_aborting() {
        let cfg = SttConfig { engine: "whisper".into(), ..SttConfig::default() };
        let err = engine(&cfg).err().expect("not loaded");
        assert!(err.downcast_ref::<NoGpuRoom>().is_some(), "{err:#}");
    }

    #[test]
    fn full_scale_square_is_zero_dbfs_and_half_is_minus_six() {
        assert!(dbfs(&[1.0, -1.0, 1.0, -1.0]).abs() < 1e-4);
        assert!((dbfs(&[0.5; 8]) - (-6.0206)).abs() < 1e-3);
    }

    #[test]
    fn the_vocabulary_holds_the_chosen_lists_and_own_words() {
        let it = vocabulary(&["it".into()], "");
        assert!(
            it.contains("Kubernetes") && it.contains("пул-реквест") && !it.contains("troponin")
        );
        let both = vocabulary(&["it".into(), "med".into()], " Иванов, LMA ");
        assert!(
            both.contains("Kubernetes")
                && both.contains("troponin")
                && both.ends_with("Иванов, LMA")
        );
        assert_eq!(vocabulary(&[], "  "), "");
        assert_eq!(vocabulary(&["klingon".into()], ""), "", "an unknown list adds nothing");
    }

    #[test]
    fn language_goes_to_the_likelier_of_russian_and_english() {
        assert_eq!(ru_or_en(0.9, 0.05, 0.8), Some("ru"));
        assert_eq!(ru_or_en(0.01, 0.2, 0.8), Some("en"), "other languages took most odds");
        assert_eq!(ru_or_en(0.5, 0.5, 0.0), Some("ru"), "a tie is Russian");
    }

    #[test]
    fn an_unsure_or_silent_detector_decides_nothing() {
        assert_eq!(ru_or_en(0.6, 0.3, 0.8), None, "0.67 of the two is not sure");
        assert_eq!(ru_or_en(0.8, 0.2, 0.8), None, "exactly the threshold is not enough");
        assert_eq!(ru_or_en(0.81, 0.19, 0.8), Some("ru"));
        assert_eq!(ru_or_en(0.0, 0.0, 0.8), None);
        assert_eq!(ru_or_en(0.0, 0.0, 0.0), None, "no odds at all is never a pick");
        assert_eq!(ru_or_en(0.0, 1e-6, 0.0), Some("en"));
    }

    #[test]
    fn silence_and_empty_are_minus_infinity_and_transcribe_to_nothing() {
        assert_eq!(dbfs(&[]), f32::NEG_INFINITY);
        assert_eq!(dbfs(&[0.0; 16]), f32::NEG_INFINITY);
        let mut p = Placeholder::default();
        assert_eq!(p.hear(&[]).unwrap().text, "");
        assert_eq!(p.hear(&[0.0; 32000]).unwrap().text, "");
    }

    #[test]
    fn audible_chunk_is_reported_with_duration() {
        let mut p = Placeholder::default();
        let out = p.hear(&[0.1; 32000]).unwrap().text;
        assert_eq!(out, "[speech 2.0s, -20 dBFS]");
    }

    #[test]
    fn level_just_above_and_just_below_the_threshold() {
        // 0.5 full-scale is -6.0206 dBFS.
        let mut above = Placeholder { sample_rate: 16000, silence_dbfs: -6.03 };
        assert!(!above.hear(&[0.5; 160]).unwrap().text.is_empty());
        let mut below = Placeholder { sample_rate: 16000, silence_dbfs: -6.01 };
        assert!(below.hear(&[0.5; 160]).unwrap().text.is_empty());
    }
}
