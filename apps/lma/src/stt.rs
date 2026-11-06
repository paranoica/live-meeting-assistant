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
            Box::new(whisper::Whisper::new(&path, cfg.gpu, &cfg.language, prompt)?)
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
        /// `ru`, `en`, or `auto` for either.
        language: String,
        prompt: String,
        threads: i32,
    }

    impl Whisper {
        /// # Errors
        /// When the model file cannot be loaded.
        pub fn new(
            model: &Path,
            gpu: bool,
            language: &str,
            prompt: String,
        ) -> anyhow::Result<Self> {
            let mut params = WhisperContextParameters::default();
            params.use_gpu(gpu).flash_attn(gpu);
            let path = model.to_str().context("model path is not UTF-8")?;
            let ctx = WhisperContext::new_with_params(path, params)
                .with_context(|| format!("load {}", model.display()))?;
            let state = ctx.create_state().context("whisper state")?;
            let threads = std::thread::available_parallelism().map_or(4, |n| n.get().min(8)) as i32;
            Ok(Self { state, language: language.to_owned(), prompt, threads })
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
            // Whisper picks among ~100 languages and sometimes hears Russian as Ukrainian or
            // Bulgarian; anything but English is decoded again as Russian.
            let heard = self.run(audio, "auto")?;
            match heard.lang {
                Some("ru" | "en") | None => Ok(heard),
                Some(_) => self.run(audio, "ru"),
            }
        }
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
