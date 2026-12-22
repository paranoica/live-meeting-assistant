use std::path::{Path, PathBuf};

use crate::config::SttConfig;

pub trait Hear: Send {
    fn hear(&mut self, audio: &[f32]) -> anyhow::Result<Heard>;
}

#[derive(Debug)]
pub struct Heard {
    pub text: String,

    pub lang: Option<&'static str>,

    pub words: Vec<(f32, String)>,
}

#[cfg_attr(not(any(feature = "whisper", feature = "sherpa")), allow(dead_code))]
pub fn model_path(cfg: &SttConfig) -> PathBuf {
    if let Some(p) = &cfg.model {
        return p.clone();
    }
    let name = match cfg.engine.as_str() {
        "whisper" => "ggml-large-v3-turbo-q5_0.bin",
        "parakeet" => "sherpa-onnx-nemo-parakeet-tdt-0.6b-v3-int8",
        _ => "",
    };
    crate::config::Config::data_dir().join("models").join(name)
}

pub fn vad_path(cfg: &SttConfig) -> Option<PathBuf> {
    let p = crate::config::Config::data_dir().join("models").join("silero_vad.onnx");
    (cfg.vad == "silero" && p.exists()).then_some(p)
}

pub fn passes(cfg: &SttConfig) -> (SttConfig, Option<SttConfig>) {
    if cfg.engine != "hybrid" {
        return (cfg.clone(), None);
    }
    let fin = SttConfig { engine: "whisper".into(), ..cfg.clone() };
    (fin, Some(parakeet(cfg)))
}

pub fn parakeet(cfg: &SttConfig) -> SttConfig {
    SttConfig { engine: "parakeet".into(), model: cfg.draft_model.clone(), ..cfg.clone() }
}

#[cfg_attr(not(feature = "whisper"), allow(dead_code))]
const GPU_OVERHEAD: u64 = 400 << 20;

#[cfg_attr(not(feature = "whisper"), allow(dead_code))]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Room {
    All,
    NoDetector,
    Nothing,
}

#[cfg_attr(not(feature = "whisper"), allow(dead_code))]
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

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum NoWhisper {
    OldCpu,
    SlowCpu,
    SlowGpu,
    FullGpu { need: u64, free: u64 },
}

impl std::fmt::Display for NoWhisper {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::OldCpu => write!(f, "this processor has no AVX2, which Whisper needs"),
            Self::SlowCpu => write!(f, "no GPU for Whisper, and the CPU is too slow for it"),
            Self::SlowGpu => write!(f, "the built-in graphics is too slow for Whisper"),
            Self::FullGpu { need, free } => write!(
                f,
                "no room on the GPU for Whisper ({} MB needed, {} MB free)",
                need >> 20,
                free >> 20
            ),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Gpu {
    pub index: i32,
    pub name: String,
    pub free: u64,

    pub integrated: bool,
}

#[cfg_attr(not(feature = "whisper"), allow(dead_code))]
pub fn pick_gpu(gpus: &[Gpu], main: u64, detector: Option<u64>) -> Option<(i32, Room)> {
    let mut order: Vec<&Gpu> = gpus.iter().collect();
    order.sort_by_key(|g| std::cmp::Reverse(g.free));

    [false, true].into_iter().find_map(|integrated| {
        let of_kind = || order.iter().filter(move |g| g.integrated == integrated);
        [Room::All, Room::NoDetector].into_iter().find_map(|want| {
            of_kind().find(|g| room(Some(g.free), main, detector) == want).map(|g| (g.index, want))
        })
    })
}

const FAST_ENOUGH: f32 = 2.0;

#[cfg_attr(not(feature = "whisper"), allow(dead_code))]
fn fast_enough(secs: f32) -> bool {
    secs <= FAST_ENOUGH
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Pace {
    Live,
    Offline,
}

#[cfg_attr(not(feature = "whisper"), allow(dead_code))]
fn worth_waiting(gpus: &[Gpu], choice: Option<(i32, Room)>) -> bool {
    let Some((index, room)) = choice else { return !gpus.is_empty() };
    let built_in = |g: &Gpu| g.integrated;
    let chosen_built_in = gpus.iter().any(|g| g.index == index && built_in(g));
    room != Room::All || (chosen_built_in && !gpus.iter().all(built_in))
}

#[cfg_attr(not(feature = "whisper"), allow(dead_code))]
fn place(
    gpus: &[Gpu],
    choice: Option<(i32, Room)>,
    main: u64,
    pace: Pace,
    gpu_secs: impl FnOnce(&Gpu) -> f32,
    cpu_secs: impl FnOnce() -> f32,
) -> Result<Option<(i32, Room)>, NoWhisper> {
    let why = match choice {
        Some((index, _)) => {
            let measured = gpus
                .iter()
                .find(|g| g.index == index && g.integrated)
                .filter(|_| pace == Pace::Live);
            if measured.is_none_or(|g| fast_enough(gpu_secs(g))) {
                return Ok(choice);
            }
            NoWhisper::SlowGpu
        }
        None => match gpus.iter().map(|g| g.free).max() {
            Some(free) => NoWhisper::FullGpu { need: main + GPU_OVERHEAD, free },
            None => NoWhisper::SlowCpu,
        },
    };
    if fast_enough(cpu_secs()) { Ok(None) } else { Err(why) }
}

#[cfg_attr(not(feature = "whisper"), allow(dead_code))]
pub fn cpu_runs_whisper() -> bool {
    #[cfg(target_arch = "x86_64")]
    return is_x86_feature_detected!("avx2")
        && is_x86_feature_detected!("fma")
        && is_x86_feature_detected!("f16c")
        && is_x86_feature_detected!("bmi2");
    #[cfg(not(target_arch = "x86_64"))]
    true
}

impl std::error::Error for NoWhisper {}

#[cfg_attr(not(feature = "whisper"), allow(dead_code))]
pub fn detector_path() -> Option<PathBuf> {
    let p = crate::config::Config::data_dir().join("models").join("ggml-small-q5_1.bin");
    p.exists().then_some(p)
}

pub fn engine(cfg: &SttConfig) -> anyhow::Result<Box<dyn Hear>> {
    engine_at(cfg, Pace::Live)
}

#[cfg_attr(not(feature = "whisper"), allow(unused_variables))]
pub fn engine_at(cfg: &SttConfig, pace: Pace) -> anyhow::Result<Box<dyn Hear>> {
    #[cfg_attr(not(any(feature = "whisper", feature = "sherpa")), allow(unused))]
    let need = |p: &Path| {
        anyhow::ensure!(
            p.exists(),
            "speech model not found at {}; Settings, Setup downloads it",
            p.display()
        );
        Ok(p.to_path_buf())
    };
    Ok(match cfg.engine.as_str() {
        "placeholder" => {
            Box::new(Placeholder { silence_dbfs: cfg.silence_dbfs, ..Placeholder::default() })
        }
        #[cfg(feature = "whisper")]
        "whisper" if worker::outside() => Box::new(worker::Remote::start(cfg, pace)?),
        #[cfg(feature = "whisper")]
        "whisper" => {
            let path = need(&model_path(cfg))?;
            if !cpu_runs_whisper() {
                return Err(NoWhisper::OldCpu.into());
            }
            let prompt = vocabulary(&cfg.dictionaries, &cfg.words);
            let mut detector = if cfg.language == "auto" { detector_path() } else { None };
            let mut device = None;
            if cfg.gpu {
                let size = |p: &Path| std::fs::metadata(p).map_or(0, |m| m.len());
                let (main, det) = (size(&path), detector.as_deref().map(size));
                let mut gpus = whisper::gpus();
                let mut choice = pick_gpu(&gpus, main, det);

                for _ in 0..4 {
                    if !worth_waiting(&gpus, choice) {
                        break;
                    }
                    std::thread::sleep(std::time::Duration::from_millis(500));
                    gpus = whisper::gpus();
                    choice = pick_gpu(&gpus, main, det);
                }
                let heard_twice = cfg.language == "auto"
                    && (det.is_none() || choice.is_some_and(|(_, r)| r != Room::All));
                let encodes = if heard_twice { 2.0 } else { 1.0 };
                let placed = place(
                    &gpus,
                    choice,
                    main,
                    pace,
                    |g| whisper::gpu_secs(&path, g) * encodes,
                    || whisper::cpu_secs(&path),
                )?;
                match placed {
                    Some((i, room)) => {
                        device = Some(i);
                        if room != Room::All {
                            tracing::warn!("no room on the GPU for the language detector");
                            detector = None;
                        }
                    }
                    None => tracing::warn!("Whisper runs on the CPU"),
                }
            }
            let load = |detector| {
                whisper::Whisper::new(&path, detector, device, &cfg.language, prompt.clone())
            };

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
        "parakeet" => {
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
        Ok(Heard { text, lang: None, words: Vec::new() })
    }
}

#[cfg_attr(not(feature = "whisper"), allow(dead_code))]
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
fn ru_or_en(ru: f32, en: f32, sure: f32) -> Option<&'static str> {
    let (lang, top) = if en > ru { ("en", en) } else { ("ru", ru) };
    (top > sure * (ru + en)).then_some(lang)
}

pub fn dbfs(samples: &[f32]) -> f32 {
    if samples.is_empty() {
        return f32::NEG_INFINITY;
    }
    let mean_sq = samples.iter().map(|s| s * s).sum::<f32>() / samples.len() as f32;
    10.0 * mean_sq.log10()
}

pub fn gpu_count() -> usize {
    #[cfg(feature = "whisper")]
    return whisper::gpus().len();
    #[cfg(not(feature = "whisper"))]
    0
}

#[cfg(feature = "whisper")]
pub mod whisper {
    use std::path::Path;

    use anyhow::Context;
    use whisper_rs::{
        FullParams, SamplingStrategy, WhisperContext, WhisperContextParameters, WhisperState,
    };

    use super::{Hear, Heard};

    pub struct Whisper {
        state: WhisperState,

        detector: Option<WhisperState>,

        language: String,
        prompt: String,
        threads: i32,
    }

    pub fn gpus() -> Vec<super::Gpu> {
        use whisper_rs::whisper_rs_sys as sys;
        let mut out = Vec::new();
        if !super::cpu_runs_whisper() {
            return out;
        }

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

    pub fn cpu_secs(model: &Path) -> f32 {
        measured_once(&super::cpu_name(), model, || {
            Whisper::new(model, None, None, "en", String::new())?.probe(150, 10.5)
        })
    }

    pub fn gpu_secs(model: &Path, gpu: &super::Gpu) -> f32 {
        measured_once(&gpu.name, model, || {
            let mut w = Whisper::new(model, None, Some(gpu.index), "en", String::new())?;
            let cold = w.probe(0, 1.4)?;
            anyhow::ensure!(cold <= 10.0 * super::FAST_ENOUGH, "the first run took {cold:.0} s");
            w.probe(0, 1.4)
        })
    }

    fn measured_once(
        name: &str,
        model: &Path,
        measure: impl FnOnce() -> anyhow::Result<f32>,
    ) -> f32 {
        let file = crate::config::Config::data_dir().join("cpu-speed.toml");
        let key = format!(
            "{name} | {} | {}",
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
        let secs = match measure() {
            Ok(secs) => secs,
            Err(e) => {
                tracing::warn!("Whisper not measured on {name}: {e:#}");
                return f32::INFINITY;
            }
        };
        tracing::info!(on = name, secs, total = began.elapsed().as_secs_f32(), "Whisper measured");
        known.insert(key, secs);
        if let Ok(text) = toml::to_string(&known) {
            let _ = std::fs::create_dir_all(crate::config::Config::data_dir());
            let _ = std::fs::write(&file, text);
        }
        secs
    }

    impl Whisper {
        pub fn new(
            model: &Path,
            detector: Option<&Path>,
            device: Option<i32>,
            language: &str,
            prompt: String,
        ) -> anyhow::Result<Self> {
            whisper_rs::install_logging_hooks();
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

        fn probe(&mut self, audio_ctx: i32, scale: f32) -> anyhow::Result<f32> {
            let began = std::time::Instant::now();
            let mut p = FullParams::new(SamplingStrategy::Greedy { best_of: 1 });
            p.set_language(Some("en"));
            p.set_n_threads(self.threads);
            p.set_no_context(true);
            p.set_print_progress(false);
            p.set_single_segment(true);
            p.set_max_tokens(1);
            p.set_audio_ctx(audio_ctx);
            let silence = vec![0.0; crate::audio::SAMPLE_RATE as usize];
            self.state.full(p, &silence).context("Whisper speed probe")?;
            Ok(began.elapsed().as_secs_f32() * scale)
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
            Ok(Heard { text: text.trim().to_owned(), lang, words: Vec::new() })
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

    const DETECTOR_SURE: f32 = 0.8;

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

#[cfg(feature = "whisper")]
pub mod worker {
    use std::io::{BufRead, BufReader, Write};
    use std::process::{Child, ChildStdin, Command, Stdio};
    use std::sync::atomic::{AtomicBool, Ordering};

    use anyhow::Context;
    use serde::{Deserialize, Serialize};

    use super::{Hear, Heard, NoWhisper, Pace};
    use crate::config::SttConfig;

    static INSIDE: AtomicBool = AtomicBool::new(false);

    pub fn outside() -> bool {
        !INSIDE.load(Ordering::Relaxed) && !cfg!(test)
    }

    #[derive(Debug, Serialize, Deserialize)]
    #[serde(tag = "kind", rename_all = "snake_case")]
    enum Reply {
        Ready,
        Heard { text: String, lang: Option<String> },
        Failed { error: String },
        NoWhisper { why: NoWhisper },
    }

    #[derive(Debug)]
    pub struct Stopped(pub String);

    impl std::fmt::Display for Stopped {
        fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            write!(f, "Whisper stopped: {}", self.0)
        }
    }

    impl std::error::Error for Stopped {}

    pub fn serve() -> anyhow::Result<()> {
        INSIDE.store(true, Ordering::Relaxed);
        serve_on(BufReader::new(std::io::stdin().lock()), std::io::stdout().lock())
    }

    fn serve_on(mut input: impl BufRead, mut out: impl Write) -> anyhow::Result<()> {
        let mut line = String::new();
        input.read_line(&mut line)?;
        let (cfg, pace): (SttConfig, Pace) =
            serde_json::from_str(&line).context("worker config")?;
        let mut engine = match super::engine_at(&cfg, pace) {
            Ok(e) => {
                send(&mut out, &Reply::Ready)?;
                e
            }
            Err(e) => {
                let reply = match e.downcast_ref::<NoWhisper>() {
                    Some(why) => Reply::NoWhisper { why: *why },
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

    const LOAD_LIMIT: std::time::Duration = std::time::Duration::from_secs(120);

    fn own_exe() -> std::io::Result<std::path::PathBuf> {
        static EXE: std::sync::OnceLock<Option<std::path::PathBuf>> = std::sync::OnceLock::new();
        EXE.get_or_init(|| std::env::current_exe().ok())
            .clone()
            .ok_or_else(|| std::io::Error::other("cannot tell where the lma binary is"))
    }

    pub fn remember_exe() {
        let _ = own_exe();
    }

    struct Proc {
        child: Child,
        stdin: ChildStdin,

        replies: std::sync::mpsc::Receiver<anyhow::Result<Reply>>,
    }

    impl Drop for Proc {
        fn drop(&mut self) {
            let _ = self.child.kill();
            let _ = self.child.wait();
        }
    }

    impl Proc {
        fn start(exe: &std::path::Path, cfg: &SttConfig, pace: Pace) -> anyhow::Result<Self> {
            let mut cmd = Command::new(exe);
            cmd.arg("stt-worker")
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .stderr(lma_platform::process::shared_stderr());
            let mut child = lma_platform::process::spawn_tied(
                &mut cmd,
                lma_platform::process::OnParentDeath::Kill,
            )
            .context("start the Whisper worker")?;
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
            writeln!(p.stdin, "{}", serde_json::to_string(&(cfg, pace))?)?;
            p.stdin.flush()?;
            match p.wait_reply(LOAD_LIMIT) {
                Ok(Reply::Ready) => Ok(p),
                Ok(Reply::NoWhisper { why }) => Err(why.into()),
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

            let secs = audio.len() as f64 / f64::from(crate::audio::SAMPLE_RATE);
            self.wait_reply(std::time::Duration::from_secs_f64(30.0 + 3.0 * secs))
        }

        fn end(&mut self) -> String {
            let _ = self.child.kill();
            match self.child.wait() {
                Ok(status) => format!("the Whisper worker ended ({status})"),
                Err(e) => format!("the Whisper worker is gone ({e})"),
            }
        }
    }

    pub struct Remote {
        exe: std::path::PathBuf,
        cfg: SttConfig,
        pace: Pace,
        proc: Option<Proc>,
        restarted: bool,
    }

    impl Remote {
        pub fn start(cfg: &SttConfig, pace: Pace) -> anyhow::Result<Self> {
            Self::start_with(own_exe()?, cfg, pace)
        }

        fn start_with(
            exe: std::path::PathBuf,
            cfg: &SttConfig,
            pace: Pace,
        ) -> anyhow::Result<Self> {
            let proc = Some(Proc::start(&exe, cfg, pace)?);
            Ok(Self { exe, cfg: cfg.clone(), pace, proc, restarted: false })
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
                let started = Proc::start(&self.exe, &self.cfg, self.pace);
                self.proc = Some(started.map_err(|e| Stopped(format!("{e:#}")))?);
            }
            let p = self.proc.as_mut().expect("started above");
            match p.ask(audio) {
                Ok(Reply::Heard { text, lang }) => {
                    let lang = lang
                        .and_then(|l| whisper_rs::get_lang_id(&l))
                        .and_then(whisper_rs::get_lang_str);
                    Ok(Heard { text, lang, words: Vec::new() })
                }
                Ok(Reply::Failed { error }) => Err(anyhow::anyhow!(error)),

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
            let full = NoWhisper::FullGpu { need: 900 << 20, free: 300 << 20 };
            send(&mut buf, &Reply::NoWhisper { why: full }).unwrap();
            assert_eq!(
                buf.iter().filter(|&&b| b == b'\n').count(),
                2,
                "a newline in text is escaped"
            );
            let mut r = std::io::Cursor::new(buf);
            assert!(
                matches!(receive(&mut r).unwrap(), Reply::Heard { text, .. } if text == "привет\nмир")
            );
            assert!(matches!(receive(&mut r).unwrap(), Reply::NoWhisper { why } if why == full));
            assert!(receive(&mut r).is_err(), "closed output");
        }

        #[test]
        fn a_worker_answers_each_utterance_and_ends_with_its_input() {
            let mut input = Vec::new();
            let cfg = SttConfig { engine: "placeholder".into(), ..SttConfig::default() };
            input.extend(serde_json::to_string(&(&cfg, Pace::Live)).unwrap().bytes());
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
            let input = format!("{}\n", serde_json::to_string(&(&cfg, Pace::Live)).unwrap());
            let mut out = Vec::new();
            serve_on(std::io::Cursor::new(input), &mut out).unwrap();
            let reply = receive(&mut std::io::Cursor::new(out)).unwrap();
            assert!(
                matches!(&reply, Reply::Failed { error } if error.contains("/nowhere/model.bin")),
                "{reply:?}"
            );
        }

        #[test]
        #[ignore = "needs a release build and the Whisper model; takes ~35 s"]
        fn a_hung_worker_is_timed_out_and_ended() {
            let exe = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("target/release/lma");
            let cfg = SttConfig { engine: "whisper".into(), ..SttConfig::default() };
            let mut w = Remote::start_with(exe, &cfg, Pace::Live).unwrap();
            let pid = w.proc.as_ref().unwrap().child.id();
            Command::new("kill").args(["-STOP", &pid.to_string()]).status().unwrap();
            let began = std::time::Instant::now();
            let e = format!("{:#}", w.hear(&[0.0; 16_000]).unwrap_err());
            assert!(e.contains("no answer from the worker in 33 s"), "{e}");
            assert!(began.elapsed().as_secs() < 40);
            assert!(!std::path::Path::new(&format!("/proc/{pid}")).exists(), "killed and reaped");
        }

        #[test]
        #[ignore = "needs a release build, the Whisper model and ~/lma-bench recordings"]
        fn a_worker_that_dies_is_started_again_once_and_then_given_up() {
            let exe = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("target/release/lma");
            let home = std::path::PathBuf::from(std::env::var_os("HOME").unwrap());
            let wav = std::fs::read(home.join("lma-bench/interview_ru.wav")).unwrap();
            let audio = crate::bench::read_wav(&wav).unwrap();
            let phrase = &audio[..crate::audio::SAMPLE_RATE as usize * 6];
            let cfg = SttConfig { engine: "whisper".into(), ..SttConfig::default() };
            let mut w = Remote::start_with(exe, &cfg, Pace::Live).unwrap();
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

    pub struct Sherpa {
        recognizer: OfflineRecognizer,
    }

    impl Sherpa {
        pub fn new(dir: &Path, threads: i32) -> anyhow::Result<Self> {
            let find = |prefix: &str| -> anyhow::Result<String> {
                let mut names: Vec<String> = std::fs::read_dir(dir)
                    .with_context(|| dir.display().to_string())?
                    .filter_map(Result::ok)
                    .filter_map(|e| e.file_name().into_string().ok())
                    .filter(|n| n.starts_with(prefix) && n.ends_with(".onnx"))
                    .collect();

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
            Ok(Self { recognizer })
        }
    }

    impl Hear for Sherpa {
        fn hear(&mut self, audio: &[f32]) -> anyhow::Result<Heard> {
            let stream = self.recognizer.create_stream();
            stream.accept_waveform(crate::audio::SAMPLE_RATE as i32, audio);
            self.recognizer.decode(&stream);
            let Some(r) = stream.get_result() else {
                return Ok(Heard { text: String::new(), lang: None, words: Vec::new() });
            };
            let words =
                r.timestamps.as_deref().map(|ts| words_of(&r.tokens, ts)).unwrap_or_default();
            Ok(Heard { text: strip_unk(&r.text), lang: None, words })
        }
    }

    pub(crate) fn strip_unk(text: &str) -> String {
        text.replace("<unk>", " ").split_whitespace().collect::<Vec<_>>().join(" ")
    }

    pub(crate) fn words_of(tokens: &[String], timestamps: &[f32]) -> Vec<(f32, String)> {
        let mut words: Vec<(f32, String)> = Vec::new();
        for (tok, &t) in tokens.iter().zip(timestamps) {
            let piece = tok.trim_start_matches(['\u{2581}', ' ']);
            if piece == "<unk>" || piece.is_empty() {
                continue;
            }
            let opens = tok.starts_with('\u{2581}') || tok.starts_with(' ');
            if opens || words.is_empty() {
                words.push((t, piece.to_owned()));
            } else {
                words.last_mut().expect("a word is open").1.push_str(piece);
            }
        }
        words
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        #[test]
        fn tokens_group_into_timed_words() {
            let tokens: Vec<String> =
                [" Ра", "с", "ска", "жи", "те", " не", "м", "ного", " о", " себе", "."]
                    .iter()
                    .map(|s| s.to_string())
                    .collect();
            let ts = [2.16, 2.4, 2.56, 2.72, 2.88, 3.04, 3.12, 3.28, 3.44, 3.6, 3.76];
            let words = words_of(&tokens, &ts);
            assert_eq!(
                words,
                vec![
                    (2.16, "Расскажите".to_owned()),
                    (3.04, "немного".to_owned()),
                    (3.44, "о".to_owned()),
                    (3.6, "себе.".to_owned()),
                ]
            );
            let joined: Vec<&str> = words.iter().map(|(_, w)| w.as_str()).collect();
            assert_eq!(joined.join(" "), strip_unk("Расскажите немного о себе."));
        }

        #[test]
        fn unk_tokens_are_dropped_from_words() {
            let tokens: Vec<String> = [" a", "<unk>", " b"].iter().map(|s| s.to_string()).collect();
            let words = words_of(&tokens, &[0.0, 0.5, 1.0]);
            assert_eq!(words, vec![(0.0, "a".to_owned()), (1.0, "b".to_owned())]);
        }

        #[test]
        #[ignore = "needs the parakeet model and ~/lma-bench recordings; prints timings"]
        fn parakeet_decode_latency_by_buffer_length() {
            let rate = crate::audio::SAMPLE_RATE as usize;
            let dir = crate::config::Config::data_dir()
                .join("models")
                .join("sherpa-onnx-nemo-parakeet-tdt-0.6b-v3-int8");
            let home = std::path::PathBuf::from(std::env::var_os("HOME").unwrap());
            if !dir.exists() {
                return eprintln!("no parakeet model at {}, skipped", dir.display());
            }
            const STEP: f32 = 0.7;
            const MAX: f32 = 7.0;
            let mut sherpa = Sherpa::new(&dir, 2).expect("parakeet loads");
            let _ = sherpa.hear(&vec![0.0; rate / 2]);

            for clip in ["interview_en", "interview_ru"] {
                let path = home.join(format!("lma-bench/{clip}.wav"));
                let Ok(bytes) = std::fs::read(&path) else {
                    eprintln!("no {}, skipped", path.display());
                    continue;
                };
                let audio = crate::bench::read_wav(&bytes).unwrap();
                let from = (2.0 * rate as f32) as usize;
                let window = &audio[from..(from + (MAX * rate as f32) as usize).min(audio.len())];
                eprintln!("\n== {clip}: parakeet decode vs buffer length (2 threads, CPU) ==");
                let mut cumulative = 0u128;
                let mut secs = STEP;
                while secs <= MAX + 1e-3 {
                    let n = ((secs * rate as f32) as usize).min(window.len());
                    let t = std::time::Instant::now();
                    let _ = sherpa.hear(&window[..n]).unwrap();
                    let ms = t.elapsed().as_millis();
                    cumulative += ms;
                    eprintln!(
                        "  buffer {secs:>4.1}s -> decode {ms:>5} ms  (RTF {:.2})",
                        ms as f32 / (secs * 1000.0)
                    );
                    secs += STEP;
                }
                eprintln!(
                    "  re-decoding every {STEP}s over a {MAX}s utterance: {cumulative} ms of CPU \
                     total; one final {MAX}s decode alone is the last row above"
                );
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(feature = "sherpa")]
    #[test]
    fn unk_tokens_are_dropped_from_recognised_text() {
        use super::sherpa::strip_unk;
        assert_eq!(strip_unk("как работает <unk> рукопожатие"), "как работает рукопожатие");
        assert_eq!(strip_unk("<unk>"), "");
        assert_eq!(strip_unk("  hello   world  "), "hello world");
        assert_eq!(strip_unk("<unk> <unk> ok"), "ok");
    }

    #[cfg(all(feature = "whisper", target_arch = "x86_64"))]
    #[test]
    fn whisper_is_built_for_any_avx2_processor_and_not_for_the_build_machine() {
        if !cpu_runs_whisper() {
            return;
        }
        let info = unsafe {
            std::ffi::CStr::from_ptr(whisper_rs::whisper_rs_sys::whisper_print_system_info())
        }
        .to_string_lossy();
        for on in ["AVX = 1", "AVX2 = 1", "FMA = 1", "F16C = 1", "BMI2 = 1"] {
            assert!(info.contains(on), "{on} is missing: {info}");
        }
        assert!(!info.contains("AVX512 = 1"), "{info}");
        assert_eq!(option_env!("GGML_NATIVE"), Some("OFF"));
    }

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
    }

    fn gpu(index: i32, free: u64, integrated: bool) -> Gpu {
        Gpu { index, name: format!("gpu{index}"), free: free << 20, integrated }
    }

    #[test]
    fn built_in_graphics_is_measured_and_must_keep_up_with_speech() {
        let own = [gpu(1, 8000, true)];
        let chosen = Some((1, Room::All));
        let at = |secs, cpu| place(&own, chosen, 0, Pace::Live, |_| secs, || cpu);
        assert_eq!(at(2.0, 99.0), Ok(chosen));
        assert_eq!(at(2.1, 99.0), Err(NoWhisper::SlowGpu));
        assert_eq!(at(f32::INFINITY, 99.0), Err(NoWhisper::SlowGpu), "could not be measured");
        assert_eq!(at(2.1, 1.9), Ok(None), "a fast processor takes over");
        let offline = place(&own, chosen, 0, Pace::Offline, |_| panic!("measured"), || 99.0);
        assert_eq!(offline, Ok(chosen), "a finished call can wait");
    }

    #[test]
    fn a_card_of_its_own_is_never_measured() {
        let both = [gpu(0, 8000, true), gpu(1, 4000, false)];
        for room in [Room::All, Room::NoDetector] {
            let placed =
                place(&both, Some((1, room)), 0, Pace::Live, |_| panic!("gpu"), || panic!("cpu"));
            assert_eq!(placed, Ok(Some((1, room))));
        }
    }

    #[test]
    fn without_a_usable_gpu_the_processor_decides() {
        let at = |gpus: &[Gpu], cpu| place(gpus, None, 0, Pace::Live, |_| panic!("gpu"), || cpu);
        assert_eq!(at(&[], 2.0), Ok(None));
        assert_eq!(at(&[], 2.1), Err(NoWhisper::SlowCpu));
        let full = NoWhisper::FullGpu { need: GPU_OVERHEAD, free: 300 << 20 };
        assert_eq!(at(&[gpu(0, 300, false)], 2.1), Err(full));
    }

    #[test]
    fn a_full_card_gets_time_before_built_in_graphics_takes_over() {
        let both = [gpu(0, 8000, true), gpu(1, 100, false)];
        assert!(worth_waiting(&both, Some((0, Room::All))));
        assert!(!worth_waiting(&both, Some((1, Room::All))));
        assert!(worth_waiting(&both, Some((1, Room::NoDetector))));
        assert!(worth_waiting(&both, None));
        assert!(!worth_waiting(&both[..1], Some((0, Room::All))), "nothing else to wait for");
        assert!(!worth_waiting(&[], None));
    }

    #[cfg(feature = "whisper")]
    #[test]
    #[ignore = "needs the Whisper model and a GPU with no room left"]
    fn whisper_refuses_a_full_gpu_instead_of_aborting() {
        let cfg = SttConfig { engine: "whisper".into(), ..SttConfig::default() };
        let err = engine(&cfg).err().expect("not loaded");
        assert!(err.downcast_ref::<NoWhisper>().is_some(), "{err:#}");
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
        let mut above = Placeholder { sample_rate: 16000, silence_dbfs: -6.03 };
        assert!(!above.hear(&[0.5; 160]).unwrap().text.is_empty());
        let mut below = Placeholder { sample_rate: 16000, silence_dbfs: -6.01 };
        assert!(below.hear(&[0.5; 160]).unwrap().text.is_empty());
    }
}
