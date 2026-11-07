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
#[derive(Debug)]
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
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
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
    /// The most any GPU has free; `None` when there is no GPU at all.
    pub free: Option<u64>,
}

impl std::fmt::Display for NoGpuRoom {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self.free {
            Some(free) => write!(
                f,
                "no room on the GPU for Whisper ({} MB needed, {} MB free)",
                self.need >> 20,
                free >> 20
            ),
            None => write!(f, "no GPU for Whisper, and the CPU is too slow for it"),
        }
    }
}

/// A GPU whisper.cpp can use. `index` counts GPUs the way whisper.cpp's `gpu_device` does.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Gpu {
    pub index: i32,
    pub name: String,
    pub free: u64,
    /// Built into the processor, sharing the computer's memory.
    pub integrated: bool,
}

#[cfg_attr(not(feature = "whisper"), allow(dead_code))]
/// The GPU to load Whisper on and what fits there: a card of its own before one built into the
/// processor, whose "free" memory is the computer's, then the one with the most room.
pub fn pick_gpu(gpus: &[Gpu], main: u64, detector: Option<u64>) -> Option<(i32, Room)> {
    let mut order: Vec<&Gpu> = gpus.iter().collect();
    order.sort_by_key(|g| std::cmp::Reverse(g.free));
    // A built-in GPU is slow enough that a card of its own wins even without the detector.
    [false, true].into_iter().find_map(|integrated| {
        let of_kind = || order.iter().filter(move |g| g.integrated == integrated);
        [Room::All, Room::NoDetector].into_iter().find_map(|want| {
            of_kind().find(|g| room(Some(g.free), main, detector) == want).map(|g| (g.index, want))
        })
    })
}

/// Whisper's own time on one phrase, beyond which the CPU is no use for live subtitles: the
/// draft shows at once, but the accurate text should follow within a couple of seconds.
const CPU_FAST: f32 = 2.0;

#[cfg_attr(not(feature = "whisper"), allow(dead_code))]
fn cpu_fast_enough(secs: f32) -> bool {
    secs <= CPU_FAST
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
        "whisper" if worker::outside() => Box::new(worker::Remote::start(cfg)?),
        #[cfg(feature = "whisper")]
        "whisper" => {
            let path = need(&model_path(cfg))?;
            let prompt = vocabulary(&cfg.dictionaries, &cfg.words);
            let mut detector = if cfg.language == "auto" { detector_path() } else { None };
            let mut device = None;
            if cfg.gpu {
                let size = |p: &Path| std::fs::metadata(p).map_or(0, |m| m.len());
                let (main, det) = (size(&path), detector.as_deref().map(size));
                let mut gpus = whisper::gpus();
                let mut choice = pick_gpu(&gpus, main, det);
                // Memory another program just let go of shows as free a moment later: Ollama
                // reports a model unloaded ~0.2 s before its video memory is back.
                for _ in 0..4 {
                    if gpus.is_empty() || choice.is_some_and(|(_, r)| r == Room::All) {
                        break;
                    }
                    std::thread::sleep(std::time::Duration::from_millis(500));
                    gpus = whisper::gpus();
                    choice = pick_gpu(&gpus, main, det);
                }
                match choice {
                    Some((i, Room::All)) => device = Some(i),
                    Some((i, _)) => {
                        tracing::warn!("no room on the GPU for the language detector");
                        detector = None;
                        device = Some(i);
                    }
                    None => {
                        let free = gpus.iter().map(|g| g.free).max();
                        let no_room = NoGpuRoom { need: main + GPU_OVERHEAD, free };
                        let secs = whisper::cpu_secs(&path);
                        if !cpu_fast_enough(secs) {
                            return Err(no_room.into());
                        }
                        tracing::warn!(
                            "{no_room}; Whisper runs on the CPU (~{secs:.1} s a phrase)"
                        );
                    }
                }
            }
            let load = |detector| {
                whisper::Whisper::new(&path, detector, device, &cfg.language, prompt.clone())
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
/// The processor's model name, to tell one computer's measurements from another's.
fn cpu_name() -> String {
    std::fs::read_to_string("/proc/cpuinfo")
        .ok()
        .and_then(|t| {
            t.lines()
                .find(|l| l.starts_with("model name"))
                .and_then(|l| l.split_once(':'))
                .map(|(_, v)| v.trim().to_owned())
        })
        .unwrap_or_else(|| format!("{} cpu", std::env::consts::ARCH))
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

    /// The GPUs whisper.cpp can use, through whichever backend it was built with (Vulkan,
    /// CUDA, Metal).
    pub fn gpus() -> Vec<super::Gpu> {
        use whisper_rs::whisper_rs_sys as sys;
        let mut out = Vec::new();
        // SAFETY: ggml's device registry is built once and lives as long as the program; the
        // pointers it hands out stay valid.
        unsafe {
            for i in 0..sys::ggml_backend_dev_count() {
                let dev = sys::ggml_backend_dev_get(i);
                let kind = sys::ggml_backend_dev_type(dev);
                let integrated = kind == sys::ggml_backend_dev_type_GGML_BACKEND_DEVICE_TYPE_IGPU;
                if kind != sys::ggml_backend_dev_type_GGML_BACKEND_DEVICE_TYPE_GPU && !integrated {
                    continue;
                }
                let (mut free, mut total) = (0usize, 0usize);
                sys::ggml_backend_dev_memory(dev, &mut free, &mut total);
                let described = sys::ggml_backend_dev_description(dev);
                let name = if described.is_null() {
                    format!("GPU {}", out.len())
                } else {
                    std::ffi::CStr::from_ptr(described).to_string_lossy().into_owned()
                };
                let index = i32::try_from(out.len()).unwrap_or(i32::MAX);
                out.push(super::Gpu { index, name, free: free as u64, integrated });
            }
        }
        out
    }

    /// How long `model` takes on this computer's CPU for one phrase, measured once and kept in
    /// the data directory by processor and model.
    pub fn cpu_secs(model: &Path) -> f32 {
        let file = crate::config::Config::data_dir().join("cpu-speed.toml");
        let key = format!(
            "{} | {} | {}",
            super::cpu_name(),
            model.file_name().map(|n| n.to_string_lossy()).unwrap_or_default(),
            std::fs::metadata(model).map_or(0, |m| m.len())
        );
        let mut known: std::collections::BTreeMap<String, f32> = std::fs::read_to_string(&file)
            .ok()
            .and_then(|t| toml::from_str(&t).ok())
            .unwrap_or_default();
        if let Some(secs) = known.get(&key) {
            return *secs;
        }
        let began = std::time::Instant::now();
        let measured =
            Whisper::new(model, None, None, "en", String::new()).and_then(|mut w| w.probe());
        let secs = match measured {
            Ok(secs) => secs,
            Err(e) => {
                tracing::warn!("Whisper not measured on the CPU: {e:#}");
                return f32::INFINITY;
            }
        };
        tracing::info!(secs, total = began.elapsed().as_secs_f32(), "Whisper measured on the CPU");
        known.insert(key, secs);
        if let Ok(text) = toml::to_string(&known) {
            let _ = std::fs::create_dir_all(crate::config::Config::data_dir());
            let _ = std::fs::write(&file, text);
        }
        secs
    }

    impl Whisper {
        /// # Errors
        /// When the model file cannot be loaded.
        /// `device` is the GPU to load on, counted as in `gpus`; `None` loads on the CPU.
        pub fn new(
            model: &Path,
            detector: Option<&Path>,
            device: Option<i32>,
            language: &str,
            prompt: String,
        ) -> anyhow::Result<Self> {
            let gpu = device.is_some();
            let load = |model: &Path| -> anyhow::Result<WhisperState> {
                let mut params = WhisperContextParameters::default();
                params.use_gpu(gpu).flash_attn(gpu).gpu_device(device.unwrap_or(0));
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

        /// Roughly what one phrase takes, from a pass over a tenth of Whisper's 30 s window:
        /// the encoder costs the same on any phrase and is most of the time on a CPU, and a
        /// whole window takes ~10.5 times a tenth (35 s against 3.3 s on an i7-7700K).
        fn probe(&mut self) -> anyhow::Result<f32> {
            const SCALE: f32 = 10.5;
            let began = std::time::Instant::now();
            let mut p = FullParams::new(SamplingStrategy::Greedy { best_of: 1 });
            p.set_language(Some("en"));
            p.set_n_threads(self.threads);
            p.set_no_context(true);
            p.set_print_progress(false);
            p.set_single_segment(true);
            p.set_max_tokens(1);
            p.set_audio_ctx(150);
            let silence = vec![0.0; crate::audio::SAMPLE_RATE as usize];
            self.state.full(p, &silence).context("Whisper on the CPU")?;
            Ok(began.elapsed().as_secs_f32() * SCALE)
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

/// Whisper in a process of its own: whisper.cpp ends the whole process on a failed assertion or
/// a GPU out of memory, and then only the worker goes. The worker loads the model, checks the
/// GPU's room and answers one utterance at a time over its stdin and stdout.
#[cfg(feature = "whisper")]
pub mod worker {
    use std::io::{BufRead, BufReader, Write};
    use std::process::{Child, ChildStdin, Command, Stdio};
    use std::sync::atomic::{AtomicBool, Ordering};

    use anyhow::Context;
    use serde::{Deserialize, Serialize};

    use super::{Hear, Heard, NoGpuRoom};
    use crate::config::SttConfig;

    static INSIDE: AtomicBool = AtomicBool::new(false);

    /// Whether Whisper is to be loaded in a worker rather than right here. Tests have no
    /// `lma` binary to start, so they load it in place.
    pub fn outside() -> bool {
        !INSIDE.load(Ordering::Relaxed) && !cfg!(test)
    }

    #[derive(Debug, Serialize, Deserialize)]
    #[serde(tag = "kind", rename_all = "snake_case")]
    enum Reply {
        Ready,
        Heard { text: String, lang: Option<String> },
        Failed { error: String },
        NoRoom { need: u64, free: Option<u64> },
    }

    /// Whisper's worker stopped and could not be started again; the drafts stay as the text.
    #[derive(Debug)]
    pub struct Stopped(pub String);

    impl std::fmt::Display for Stopped {
        fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            write!(f, "Whisper stopped: {}", self.0)
        }
    }

    impl std::error::Error for Stopped {}

    /// `lma stt-worker`: the config as the first line of stdin, then utterances as a
    /// little-endian sample count and that many f32 samples, each answered with a JSON line.
    ///
    /// # Errors
    /// When stdin or stdout fail.
    pub fn serve() -> anyhow::Result<()> {
        INSIDE.store(true, Ordering::Relaxed);
        serve_on(BufReader::new(std::io::stdin().lock()), std::io::stdout().lock())
    }

    fn serve_on(mut input: impl BufRead, mut out: impl Write) -> anyhow::Result<()> {
        let mut line = String::new();
        input.read_line(&mut line)?;
        let cfg: SttConfig = serde_json::from_str(&line).context("worker config")?;
        let mut engine = match super::engine(&cfg) {
            Ok(e) => {
                send(&mut out, &Reply::Ready)?;
                e
            }
            Err(e) => {
                let reply = match e.downcast_ref::<NoGpuRoom>() {
                    Some(n) => Reply::NoRoom { need: n.need, free: n.free },
                    None => Reply::Failed { error: format!("{e:#}") },
                };
                return send(&mut out, &reply);
            }
        };
        loop {
            let mut len = [0u8; 4];
            match input.read_exact(&mut len) {
                Err(e) if e.kind() == std::io::ErrorKind::UnexpectedEof => return Ok(()),
                r => r?,
            }
            let mut bytes = vec![0u8; u32::from_le_bytes(len) as usize * 4];
            input.read_exact(&mut bytes)?;
            let audio: Vec<f32> = bytes
                .chunks_exact(4)
                .map(|c| f32::from_le_bytes([c[0], c[1], c[2], c[3]]))
                .collect();
            let reply = match engine.hear(&audio) {
                Ok(h) => Reply::Heard { text: h.text, lang: h.lang.map(str::to_owned) },
                Err(e) => Reply::Failed { error: format!("{e:#}") },
            };
            send(&mut out, &reply)?;
        }
    }

    fn send(out: &mut impl Write, reply: &Reply) -> anyhow::Result<()> {
        writeln!(out, "{}", serde_json::to_string(reply)?)?;
        out.flush()?;
        Ok(())
    }

    fn receive(from: &mut impl BufRead) -> anyhow::Result<Reply> {
        let mut line = String::new();
        anyhow::ensure!(from.read_line(&mut line)? > 0, "the worker closed its output");
        Ok(serde_json::from_str(&line)?)
    }

    /// Loading takes a few seconds, measuring the CPU once ~40 s on a slow one.
    const LOAD_LIMIT: std::time::Duration = std::time::Duration::from_secs(120);

    /// The binary as it was when LMA started: once a rebuild or an upgrade replaces it,
    /// `current_exe` names a deleted file.
    fn own_exe() -> std::io::Result<std::path::PathBuf> {
        static EXE: std::sync::OnceLock<Option<std::path::PathBuf>> = std::sync::OnceLock::new();
        EXE.get_or_init(|| std::env::current_exe().ok())
            .clone()
            .ok_or_else(|| std::io::Error::other("cannot tell where the lma binary is"))
    }

    /// Notes the binary's path; call at start, before anything can replace it.
    pub fn remember_exe() {
        let _ = own_exe();
    }

    struct Proc {
        child: Child,
        stdin: ChildStdin,
        /// Replies, read on a thread of their own so a hung worker can be timed out.
        replies: std::sync::mpsc::Receiver<anyhow::Result<Reply>>,
    }

    impl Drop for Proc {
        fn drop(&mut self) {
            let _ = self.child.kill();
            let _ = self.child.wait();
        }
    }

    impl Proc {
        fn start(exe: &std::path::Path, cfg: &SttConfig) -> anyhow::Result<Self> {
            let mut cmd = Command::new(exe);
            cmd.arg("stt-worker")
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .stderr(Stdio::inherit());
            #[cfg(target_os = "linux")]
            {
                use std::os::unix::process::CommandExt;
                // SAFETY: prctl is async-signal-safe and touches nothing of the parent's.
                unsafe {
                    cmd.pre_exec(|| {
                        // A worker stuck in the GPU driver goes with LMA.
                        if libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGKILL) == -1 {
                            return Err(std::io::Error::last_os_error());
                        }
                        Ok(())
                    });
                }
            }
            let mut child = cmd.spawn().context("start the Whisper worker")?;
            let stdin = child.stdin.take().context("worker stdin")?;
            let stdout = child.stdout.take().context("worker stdout")?;
            let (tx, replies) = std::sync::mpsc::channel();
            std::thread::Builder::new().name("lma-stt-replies".into()).spawn(move || {
                let mut from = BufReader::new(stdout);
                loop {
                    let reply = receive(&mut from);
                    let last = reply.is_err();
                    if tx.send(reply).is_err() || last {
                        return;
                    }
                }
            })?;
            let mut p = Self { child, stdin, replies };
            writeln!(p.stdin, "{}", serde_json::to_string(cfg)?)?;
            p.stdin.flush()?;
            match p.wait_reply(LOAD_LIMIT) {
                Ok(Reply::Ready) => Ok(p),
                Ok(Reply::NoRoom { need, free }) => Err(NoGpuRoom { need, free }.into()),
                Ok(Reply::Failed { error }) => Err(anyhow::anyhow!(error)),
                Ok(other) => Err(anyhow::anyhow!("the worker said {other:?} before it was ready")),
                Err(e) => Err(e.context(p.end())),
            }
        }

        fn wait_reply(&self, limit: std::time::Duration) -> anyhow::Result<Reply> {
            use std::sync::mpsc::RecvTimeoutError;
            match self.replies.recv_timeout(limit) {
                Ok(reply) => reply,
                Err(RecvTimeoutError::Timeout) => {
                    anyhow::bail!("no answer from the worker in {} s", limit.as_secs())
                }
                Err(RecvTimeoutError::Disconnected) => {
                    anyhow::bail!("the worker closed its output")
                }
            }
        }

        fn ask(&mut self, audio: &[f32]) -> anyhow::Result<Reply> {
            let len = u32::try_from(audio.len()).context("utterance too long")?;
            let mut bytes = Vec::with_capacity(4 + audio.len() * 4);
            bytes.extend(len.to_le_bytes());
            for s in audio {
                bytes.extend(s.to_le_bytes());
            }
            self.stdin.write_all(&bytes)?;
            self.stdin.flush()?;
            // Even on a CPU a phrase is done in a few times its length.
            let secs = audio.len() as f64 / f64::from(crate::audio::SAMPLE_RATE);
            self.wait_reply(std::time::Duration::from_secs_f64(30.0 + 3.0 * secs))
        }

        /// Stops the worker, alive or not, and says how it ended.
        fn end(&mut self) -> String {
            let _ = self.child.kill();
            match self.child.wait() {
                Ok(status) => format!("the Whisper worker ended ({status})"),
                Err(e) => format!("the Whisper worker is gone ({e})"),
            }
        }
    }

    /// Whisper through a worker; started again once if it dies.
    pub struct Remote {
        exe: std::path::PathBuf,
        cfg: SttConfig,
        proc: Option<Proc>,
        restarted: bool,
    }

    impl Remote {
        /// # Errors
        /// As loading Whisper in place would, `NoGpuRoom` included.
        pub fn start(cfg: &SttConfig) -> anyhow::Result<Self> {
            Self::start_with(own_exe()?, cfg)
        }

        fn start_with(exe: std::path::PathBuf, cfg: &SttConfig) -> anyhow::Result<Self> {
            let proc = Some(Proc::start(&exe, cfg)?);
            Ok(Self { exe, cfg: cfg.clone(), proc, restarted: false })
        }
    }

    impl Hear for Remote {
        fn hear(&mut self, audio: &[f32]) -> anyhow::Result<Heard> {
            if self.proc.is_none() {
                if self.restarted {
                    return Err(Stopped("it could not be started again".into()).into());
                }
                self.restarted = true;
                tracing::warn!("starting the Whisper worker again");
                let started = Proc::start(&self.exe, &self.cfg);
                self.proc = Some(started.map_err(|e| Stopped(format!("{e:#}")))?);
            }
            let p = self.proc.as_mut().expect("started above");
            match p.ask(audio) {
                Ok(Reply::Heard { text, lang }) => {
                    let lang = lang
                        .and_then(|l| whisper_rs::get_lang_id(&l))
                        .and_then(whisper_rs::get_lang_str);
                    Ok(Heard { text, lang })
                }
                Ok(Reply::Failed { error }) => Err(anyhow::anyhow!(error)),
                // Out of step, timed out or dead: whichever, it is not to be trusted again.
                other => {
                    let e = match other {
                        Ok(r) => anyhow::anyhow!("the worker said {r:?}"),
                        Err(e) => e,
                    };
                    let why = p.end();
                    self.proc = None;
                    Err(e.context(why))
                }
            }
        }
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        #[test]
        fn replies_survive_the_trip_as_one_line_each() {
            let mut buf = Vec::new();
            send(&mut buf, &Reply::Heard { text: "привет\nмир".into(), lang: Some("ru".into()) })
                .unwrap();
            send(&mut buf, &Reply::NoRoom { need: 1, free: None }).unwrap();
            assert_eq!(
                buf.iter().filter(|&&b| b == b'\n').count(),
                2,
                "a newline in text is escaped"
            );
            let mut r = std::io::Cursor::new(buf);
            assert!(
                matches!(receive(&mut r).unwrap(), Reply::Heard { text, .. } if text == "привет\nмир")
            );
            assert!(matches!(receive(&mut r).unwrap(), Reply::NoRoom { need: 1, free: None }));
            assert!(receive(&mut r).is_err(), "closed output");
        }

        #[test]
        fn a_worker_answers_each_utterance_and_ends_with_its_input() {
            let mut input = Vec::new();
            let cfg = SttConfig { engine: "placeholder".into(), ..SttConfig::default() };
            input.extend(serde_json::to_string(&cfg).unwrap().bytes());
            input.push(b'\n');
            for audio in [vec![0.0f32; 1600], vec![0.5; 16_000]] {
                input.extend((audio.len() as u32).to_le_bytes());
                input.extend(audio.iter().flat_map(|s| s.to_le_bytes()));
            }
            let mut out = Vec::new();
            serve_on(std::io::Cursor::new(input), &mut out).unwrap();
            let mut r = std::io::Cursor::new(out);
            assert!(matches!(receive(&mut r).unwrap(), Reply::Ready));
            assert!(
                matches!(receive(&mut r).unwrap(), Reply::Heard { text, .. } if text.is_empty()),
                "silence"
            );
            assert!(
                matches!(receive(&mut r).unwrap(), Reply::Heard { text, .. } if text.starts_with("[speech 1.0s"))
            );
            assert!(receive(&mut r).is_err(), "nothing after the input ends");
        }

        #[test]
        fn a_worker_that_cannot_load_says_why_and_stops() {
            let cfg = SttConfig {
                engine: "whisper".into(),
                model: Some("/nowhere/model.bin".into()),
                ..SttConfig::default()
            };
            let input = format!("{}\n", serde_json::to_string(&cfg).unwrap());
            let mut out = Vec::new();
            serve_on(std::io::Cursor::new(input), &mut out).unwrap();
            let reply = receive(&mut std::io::Cursor::new(out)).unwrap();
            assert!(
                matches!(&reply, Reply::Failed { error } if error.contains("/nowhere/model.bin")),
                "{reply:?}"
            );
        }

        /// The built `lma` as a worker that hangs: the ask times out and the worker goes.
        #[test]
        #[ignore = "needs a release build and the Whisper model; takes ~35 s"]
        fn a_hung_worker_is_timed_out_and_ended() {
            let exe = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("target/release/lma");
            let cfg = SttConfig { engine: "whisper".into(), ..SttConfig::default() };
            let mut w = Remote::start_with(exe, &cfg).unwrap();
            let pid = w.proc.as_ref().unwrap().child.id();
            Command::new("kill").args(["-STOP", &pid.to_string()]).status().unwrap();
            let began = std::time::Instant::now();
            let e = format!("{:#}", w.hear(&[0.0; 16_000]).unwrap_err());
            assert!(e.contains("no answer from the worker in 33 s"), "{e}");
            assert!(began.elapsed().as_secs() < 40);
            assert!(!std::path::Path::new(&format!("/proc/{pid}")).exists(), "killed and reaped");
        }

        /// The built `lma` as a worker, killed the way whisper.cpp's abort kills it.
        #[test]
        #[ignore = "needs a release build, the Whisper model and ~/lma-bench recordings"]
        fn a_worker_that_dies_is_started_again_once_and_then_given_up() {
            let exe = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("target/release/lma");
            let home = std::path::PathBuf::from(std::env::var_os("HOME").unwrap());
            let wav = std::fs::read(home.join("lma-bench/interview_ru.wav")).unwrap();
            let audio = crate::bench::read_wav(&wav).unwrap();
            let phrase = &audio[..crate::audio::SAMPLE_RATE as usize * 6];
            let cfg = SttConfig { engine: "whisper".into(), ..SttConfig::default() };
            let mut w = Remote::start_with(exe, &cfg).unwrap();
            let abort = |w: &Remote| {
                let pid = w.proc.as_ref().unwrap().child.id().to_string();
                Command::new("kill").args(["-ABRT", &pid]).status().unwrap();
                std::thread::sleep(std::time::Duration::from_millis(300));
            };
            let first = w.hear(phrase).unwrap().text;
            assert!(!first.is_empty());
            abort(&w);
            let e = format!("{:#}", w.hear(phrase).unwrap_err());
            assert!(e.contains("ended"), "{e}");
            assert_eq!(w.hear(phrase).unwrap().text, first, "started again");
            abort(&w);
            assert!(w.hear(phrase).is_err());
            let e = w.hear(phrase).unwrap_err();
            assert!(e.downcast_ref::<Stopped>().is_some(), "given up: {e:#}");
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

    #[test]
    fn whisper_goes_to_a_card_of_its_own_with_room_before_a_built_in_one() {
        const MB: u64 = 1 << 20;
        let gpu = |index, free: u64, integrated| Gpu {
            index,
            name: format!("gpu{index}"),
            free: free * MB,
            integrated,
        };
        let (main, small) = (547 * MB, 181 * MB);
        assert_eq!(pick_gpu(&[], main, Some(small)), None, "no GPU");
        let both = [gpu(0, 3000, true), gpu(1, 1000, false), gpu(2, 2000, false)];
        assert_eq!(pick_gpu(&both, main, Some(small)), Some((2, Room::All)), "most room");
        let tight = [gpu(0, 16000, true), gpu(1, 1000, false)];
        assert_eq!(
            pick_gpu(&tight, main, Some(small)),
            Some((1, Room::NoDetector)),
            "own card first"
        );
        let full = [gpu(0, 16000, true), gpu(1, 500, false)];
        assert_eq!(
            pick_gpu(&full, main, Some(small)),
            Some((0, Room::All)),
            "built-in when the card is full"
        );
        assert_eq!(pick_gpu(&[gpu(0, 900, false)], main, None), None, "947 MB needed");
        assert!(cpu_fast_enough(CPU_FAST) && !cpu_fast_enough(CPU_FAST + 0.1));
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
