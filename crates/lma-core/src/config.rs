//! `~/.config/lma/config.toml`: every setting has a default, the file is optional.

use std::path::{Path, PathBuf};

use serde::Deserialize;

use crate::llm::ProviderConfig;

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Config {
    pub audio: AudioConfig,
    pub stt: SttConfig,
    pub llm: LlmConfig,
    pub overlay: OverlayConfig,
    pub web: WebConfig,
    pub hotkeys: HotkeyConfig,
    pub session: SessionConfig,
}

/// What is kept of each meeting, in `~/.local/share/lma/sessions`.
#[derive(Debug, Clone, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct SessionConfig {
    /// What was said and the hints, as Markdown.
    pub save: bool,
    /// The sound of both channels too, as WAV (~115 MB an hour each).
    pub sound: bool,
}

impl Default for SessionConfig {
    fn default() -> Self {
        Self { save: true, sound: false }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Deserialize, serde::Serialize)]
#[serde(rename_all = "lowercase")]
pub enum AudioSource {
    /// The microphone (me) and the call's sound (them).
    #[default]
    Both,
    System,
    Mic,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct AudioConfig {
    /// Only "pipewire" is left: two capture streams, nothing in the audio graph changed. Kept
    /// so configs written before still load.
    pub mode: Option<String>,
    /// Which sounds to listen to; with `system` alone the microphone is never opened.
    pub source: AudioSource,
}

impl Default for AudioConfig {
    fn default() -> Self {
        Self { mode: None, source: AudioSource::Both }
    }
}

#[derive(Debug, Clone, Deserialize, serde::Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct SttConfig {
    /// `placeholder`, `whisper` (GPU through Vulkan), `parakeet` (ru/en, CPU) or `hybrid` (Parakeet's quick draft, then Whisper's text in its place);
    /// all but the placeholder need the matching build features.
    pub engine: String,
    /// The model file (whisper, and Whisper in hybrid) or directory (parakeet); unset
    /// uses the default name in `~/.local/share/lma/models`.
    pub model: Option<PathBuf>,
    /// Parakeet's directory in hybrid; unset uses the default name.
    pub draft_model: Option<PathBuf>,
    /// In hybrid, subtitles show the draft until Whisper's text replaces it.
    pub show_drafts: bool,
    /// Numbers the call's voices ("Them 2") with a voice print model, `nemo_en_titanet_small.onnx`
    /// in the models directory.
    pub voices: bool,
    /// How speech is cut into phrases: `silero` (a voice detector; needs the sherpa build and
    /// `silero_vad.onnx` in the models directory) or `loudness`.
    pub vad: String,
    /// Whisper on the GPU.
    pub gpu: bool,
    /// CPU threads for parakeet.
    pub threads: i32,
    pub silence_dbfs: f32,
    /// `auto` picks Russian or English per utterance.
    pub language: String,
    /// Built-in term lists that help spell domain words: `it`, `med`.
    pub dictionaries: Vec<String>,
    /// The participant's own words: project names, surnames, abbreviations.
    pub words: String,
}

fn default_engine() -> &'static str {
    match (cfg!(feature = "whisper"), cfg!(feature = "sherpa")) {
        (true, true) => "hybrid",
        (true, false) => "whisper",
        (false, true) => "parakeet",
        (false, false) => "placeholder",
    }
}

impl Default for SttConfig {
    fn default() -> Self {
        Self {
            engine: default_engine().into(),
            model: None,
            draft_model: None,
            show_drafts: true,
            vad: if cfg!(feature = "sherpa") { "silero" } else { "loudness" }.into(),
            voices: true,
            gpu: true,
            threads: 2,
            silence_dbfs: -45.0,
            language: "auto".into(),
            dictionaries: vec!["it".into()],
            words: String::new(),
        }
    }
}

#[derive(Debug, Clone, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct LlmConfig {
    /// Provider names in the order they are tried; empty means file order.
    pub order: Vec<String>,
    pub system_prompt: String,
    /// The kind of call, from `presets::PRESETS`; it gives the Hint and Solve tasks.
    pub preset: String,
    /// What a Hint asks for; empty takes the preset's.
    pub task: String,
    /// What Solve asks for; empty takes the preset's.
    pub solve_task: String,
    pub max_transcript_chars: usize,
    /// Only the last this many seconds of the meeting go into an ask; 0 sends all of it.
    pub context_secs: u32,
    pub answer_language: AnswerLanguage,
    pub answer_format: AnswerFormat,
    /// "Python", "Go"...; empty lets the model pick from the task.
    pub code_language: String,
    /// Who the participant is and how they want answers, added to the system prompt.
    pub about: String,
    /// Earlier questions and answers of the conversation go into each ask until Clear.
    pub remember: bool,
    /// Which text of the last words an ask goes with.
    pub wait_for: WaitFor,
    pub screenshot: bool,
    pub max_image_edge: u32,
    pub providers: Vec<ProviderConfig>,
    /// The CV and the client's documents, imported in the settings window.
    #[serde(skip)]
    pub docs: crate::context::Docs,
    /// The profile in use, from the settings; empty is the default one.
    #[serde(skip)]
    pub profile: String,
}

pub const DEFAULT_SYSTEM_PROMPT: &str = "You are a live meeting assistant shown privately to one \
participant. You get the meeting transcript so far and, when available, a screenshot of their \
screen. Transcript lines marked Me are the participant, lines marked Them are the other \
people in the call. The transcript comes from speech recognition and may contain errors.";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Deserialize, serde::Serialize)]
#[serde(rename_all = "lowercase")]
pub enum AnswerLanguage {
    /// The language the meeting is held in.
    #[default]
    Auto,
    Ru,
    En,
}

/// With a draft recogniser running, which text of the words just said an ask is sent with.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Deserialize, serde::Serialize)]
#[serde(rename_all = "lowercase")]
pub enum WaitFor {
    /// The accurate text: up to a second or so later, one request.
    #[default]
    Final,
    /// The draft at once; terms may be misheard.
    Draft,
    /// The draft at once, asked again with the accurate text when it changed a term before
    /// the answer began. Faster, but sometimes two requests.
    Speculate,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Deserialize, serde::Serialize)]
#[serde(rename_all = "lowercase")]
pub enum AnswerFormat {
    #[default]
    Brief,
    /// A few sentences to say out loud.
    Natural,
    /// No format rule: the system prompt and "about" decide.
    Prompt,
}

impl LlmConfig {
    /// The system prompt with the answer language, format, code language, the participant's
    /// own words and their documents appended.
    #[cfg(any(test, feature = "test-util"))]
    pub fn system(&self) -> String {
        self.system_with(DOC_CHARS)
    }

    /// What a Hint asks for: the task written in the config or the settings, else the preset's.
    pub fn hint_task(&self) -> &str {
        if self.task.trim().is_empty() {
            crate::presets::get(&self.preset).hint
        } else {
            &self.task
        }
    }

    /// What Solve asks for, chosen the same way.
    pub fn solve_task(&self) -> &str {
        if self.solve_task.trim().is_empty() {
            crate::presets::get(&self.preset).solve
        } else {
            &self.solve_task
        }
    }

    /// As `system`, each document cut to `doc_chars`.
    pub fn system_with(&self, doc_chars: usize) -> String {
        let mut lines = vec![self.system_prompt.trim_end().to_owned()];
        lines.push(
            match self.answer_language {
                AnswerLanguage::Auto => {
                    "Answer in the language of the question, or of the meeting when there is none."
                }
                AnswerLanguage::Ru => {
                    "Answer in Russian; keep technical terms the way Russian speakers write them."
                }
                AnswerLanguage::En => "Answer in English.",
            }
            .to_owned(),
        );
        match self.answer_format {
            AnswerFormat::Brief => lines.push(
                "Be brief and concrete: short points, at most 5 lines, no preamble.".to_owned(),
            ),
            AnswerFormat::Natural => lines.push(
                "Answer in a few natural sentences the participant can say out loud; no lists \
                 unless asked."
                    .to_owned(),
            ),
            AnswerFormat::Prompt => {}
        }
        let code = self.code_language.trim();
        if !code.is_empty() {
            lines.push(format!("When the answer needs code, write it in {code}."));
        }
        let about = self.about.trim();
        if !about.is_empty() {
            lines.push(format!("About the participant and how they want answers:\n{about}"));
        }
        for (doc, head) in [
            (
                &self.docs.cv,
                "The participant's CV; questions about their experience are answered from it:",
            ),
            (
                &self.docs.client,
                "What the participant knows about the client company and its product; fit \
                 answers to them:",
            ),
        ] {
            let doc = doc.trim();
            if !doc.is_empty() {
                lines.push(format!("{head}\n{}", crate::context::head(doc, doc_chars)));
            }
        }
        lines.join("\n\n")
    }
}

/// How much of each document goes to a cloud model; a local one gets less.
pub const DOC_CHARS: usize = 20_000;

// Measured on local 1.5B-4B models (bench/hints.toml): offering "otherwise summarise and list
// action items" made them summarise right after a question, naming the participant's background
// made them refuse questions outside it, and without "only from the CV" they made up experience.
pub const DEFAULT_TASK: &str = "Write what the participant (Me) can say right now in reply to \
the other side of the call (Them): in Me's own words, first person, in the language of the \
question, correct and concrete, even when the topic is outside Me's background. Facts about Me \
only from the CV and what Me said; when they show no such experience, say so honestly and name \
the closest one. Count years from the dates. Only the reply itself: no \"Me:\" label, no \
summary, no action items. If Them asked nothing, sum up in two lines what Them said last.";

pub const DEFAULT_SOLVE_TASK: &str = "Solve the task shown on the screenshot: a coding problem, \
a test question, an error message or whatever the participant is looking at. Give the answer \
first, then a short explanation. For code, give the complete solution in one code block. Use \
the transcript only as context.";

impl Default for LlmConfig {
    fn default() -> Self {
        Self {
            order: Vec::new(),
            system_prompt: DEFAULT_SYSTEM_PROMPT.into(),
            preset: crate::presets::DEFAULT.into(),
            task: String::new(),
            solve_task: String::new(),
            max_transcript_chars: 60_000,
            context_secs: 0,
            answer_language: AnswerLanguage::Auto,
            answer_format: AnswerFormat::Brief,
            code_language: String::new(),
            about: String::new(),
            remember: true,
            wait_for: WaitFor::Final,
            screenshot: true,
            max_image_edge: 1568,
            providers: Vec::new(),
            docs: crate::context::Docs::default(),
            profile: String::new(),
        }
    }
}

/// `overlay.width` used to be a fraction of the screen; such a config gets told what changed
/// instead of a bare type error.
fn card_width<'de, D: serde::Deserializer<'de>>(d: D) -> Result<u32, D::Error> {
    #[derive(Deserialize)]
    #[serde(untagged)]
    enum Number {
        Int(i64),
        Float(f64),
    }
    match Number::deserialize(d)? {
        Number::Int(n) => u32::try_from(n).map_err(serde::de::Error::custom),
        Number::Float(f) => Err(serde::de::Error::custom(format!(
            "overlay.width is now the answer card width in pixels, e.g. 640 (got {f}, a \
             fraction of the screen from an older config)"
        ))),
    }
}

/// Smallest answer card: the toolbar is about this wide in both languages.
pub const CARD_MIN: (u32, u32) = (600, 200);
pub const CARD_MAX: u32 = 2000;

#[derive(Debug, Clone, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct OverlayConfig {
    pub enabled: bool,
    /// The answer card at zoom 1, in logical pixels: its width and the height it grows to
    /// before scrolling. The toolbar sits above it.
    #[serde(deserialize_with = "card_width")]
    pub width: u32,
    pub height: u32,
    pub top_margin: u32,
    pub opacity: f32,
    pub font_size: f32,
    pub subtitle_lines: usize,
    /// Sets `_LMA_HIDE_FROM_SCREENCAST` on the window; only a patched Mutter honours it.
    pub hide_from_screencast: bool,
    /// `auto` (from the locale), `ru` or `en`; the overlay's RU/EN switch overrides it.
    pub language: String,
}

impl Default for OverlayConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            width: 640,
            height: 420,
            top_margin: 48,
            opacity: 1.0,
            font_size: 14.0,
            subtitle_lines: 0,
            hide_from_screencast: true,
            language: "ru".into(),
        }
    }
}

#[derive(Debug, Clone, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct WebConfig {
    pub enabled: bool,
    /// `auto` picks this machine's address on the local network.
    pub bind: String,
    pub port: u16,
    /// HTTPS with a self-signed certificate kept in `~/.local/share/lma/tls`.
    pub tls: bool,
}

impl Default for WebConfig {
    fn default() -> Self {
        Self { enabled: true, bind: "auto".into(), port: 47615, tls: true }
    }
}

#[derive(Debug, Clone, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct HotkeyConfig {
    pub portal: bool,
    pub ask: String,
    pub solve: String,
    pub toggle: String,
    pub focus: String,
    pub record: String,
    pub clear: String,
    pub zoom_in: String,
    pub zoom_out: String,
    pub opacity_up: String,
    pub opacity_down: String,
    pub settings: String,
    /// Opens a window to type a question to the model in.
    pub question: String,
}

impl Default for HotkeyConfig {
    fn default() -> Self {
        Self {
            portal: true,
            ask: "<Control><Alt>space".into(),
            solve: "<Control><Alt>s".into(),
            toggle: "<Control><Alt>h".into(),
            focus: "<Control><Alt>f".into(),
            record: "<Control><Alt>r".into(),
            clear: "<Control><Alt>c".into(),
            zoom_in: "<Control><Alt>equal".into(),
            zoom_out: "<Control><Alt>minus".into(),
            opacity_up: "<Control><Alt>bracketright".into(),
            opacity_down: "<Control><Alt>bracketleft".into(),
            settings: "<Control><Alt>comma".into(),
            question: "<Control><Alt>Return".into(),
        }
    }
}

impl Config {
    /// Where LMA keeps its own files (the page certificate).
    pub fn data_dir() -> PathBuf {
        std::env::var_os("XDG_DATA_HOME")
            .map(PathBuf::from)
            .filter(|p| p.is_absolute())
            .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".local/share")))
            .unwrap_or_else(|| PathBuf::from("."))
            .join("lma")
    }

    /// Default config file location.
    pub fn default_path() -> PathBuf {
        let base = std::env::var_os("XDG_CONFIG_HOME")
            .map(PathBuf::from)
            .filter(|p| p.is_absolute())
            .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".config")))
            .unwrap_or_else(|| PathBuf::from("."));
        base.join("lma").join("config.toml")
    }

    /// Loads the file when it exists, otherwise the defaults with built-in providers.
    ///
    /// # Errors
    /// A parse or validation error with the file path in it.
    pub fn load(path: &Path) -> anyhow::Result<Self> {
        let mut cfg: Config = match std::fs::read_to_string(path) {
            Ok(text) => {
                toml::from_str(&text).map_err(|e| anyhow::anyhow!("{}: {e}", path.display()))?
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Config::default(),
            Err(e) => return Err(anyhow::anyhow!("{}: {e}", path.display())),
        };
        if cfg.llm.providers.is_empty() {
            cfg.llm.providers = builtin_providers();
        }
        cfg.validate()?;
        Ok(cfg)
    }

    /// Providers in the order they should be tried.
    ///
    /// # Errors
    /// When `order` names a provider that is not defined.
    pub fn ordered_providers(&self) -> anyhow::Result<Vec<ProviderConfig>> {
        if self.llm.order.is_empty() {
            return Ok(self.llm.providers.clone());
        }
        self.llm
            .order
            .iter()
            .map(|name| {
                self.llm
                    .providers
                    .iter()
                    .find(|p| &p.name == name)
                    .cloned()
                    .ok_or_else(|| anyhow::anyhow!("llm.order names unknown provider {name:?}"))
            })
            .collect()
    }

    /// # Errors
    /// When a value is out of range or names something that does not exist.
    pub fn validate(&self) -> anyhow::Result<()> {
        anyhow::ensure!(
            crate::presets::known(&self.llm.preset),
            "llm.preset {:?} is not one of {}",
            self.llm.preset,
            crate::presets::PRESETS.iter().map(|p| p.id).collect::<Vec<_>>().join(", ")
        );
        anyhow::ensure!(
            self.stt.silence_dbfs.is_finite() && (-120.0..=0.0).contains(&self.stt.silence_dbfs),
            "stt.silence_dbfs must be a number in -120..=0"
        );
        anyhow::ensure!(
            (CARD_MIN.1..=CARD_MAX).contains(&self.overlay.height),
            "overlay.height must be {}..={CARD_MAX}",
            CARD_MIN.1
        );
        anyhow::ensure!(
            self.overlay.font_size.is_finite() && (6.0..=96.0).contains(&self.overlay.font_size),
            "overlay.font_size must be 6..=96"
        );
        anyhow::ensure!(self.overlay.subtitle_lines <= 20, "overlay.subtitle_lines must be <= 20");
        anyhow::ensure!(self.llm.max_image_edge >= 64, "llm.max_image_edge must be >= 64");
        let mut named = std::collections::HashSet::new();
        for name in &self.llm.order {
            anyhow::ensure!(named.insert(name), "llm.order names {name:?} twice");
        }
        if let Some(mode) = self.audio.mode.as_deref() {
            anyhow::ensure!(
                mode == "pipewire",
                "audio.mode {mode:?} is gone: LMA always captures through PipeWire now; remove \
                 the line"
            );
        }
        anyhow::ensure!(
            ["placeholder", "whisper", "parakeet", "hybrid"].contains(&self.stt.engine.as_str()),
            "stt.engine must be placeholder, whisper, parakeet or hybrid"
        );
        anyhow::ensure!(
            ["silero", "loudness"].contains(&self.stt.vad.as_str()),
            "stt.vad must be silero or loudness"
        );
        anyhow::ensure!(
            ["auto", "ru", "en"].contains(&self.stt.language.as_str()),
            "stt.language must be auto, ru or en"
        );
        anyhow::ensure!((1..=32).contains(&self.stt.threads), "stt.threads must be 1..=32");
        anyhow::ensure!(
            (CARD_MIN.0..=CARD_MAX).contains(&self.overlay.width),
            "overlay.width must be {}..={CARD_MAX} pixels",
            CARD_MIN.0
        );
        anyhow::ensure!(
            (0.2..=1.0).contains(&self.overlay.opacity),
            "overlay.opacity must be 0.2..=1"
        );
        anyhow::ensure!(
            ["auto", "ru", "en"].contains(&self.overlay.language.as_str()),
            "overlay.language must be \"auto\", \"ru\" or \"en\""
        );
        anyhow::ensure!(
            self.llm.max_transcript_chars >= 1000,
            "llm.max_transcript_chars must be >= 1000"
        );
        let mut seen = std::collections::HashSet::new();
        for p in &self.llm.providers {
            anyhow::ensure!(seen.insert(&p.name), "provider {:?} is defined twice", p.name);
            anyhow::ensure!(!p.model.trim().is_empty(), "provider {:?} has no model", p.name);
        }
        self.ordered_providers()?;
        Ok(())
    }
}

/// Used when the config file defines no providers. Only Claude has a model preset; the
/// others need a model name in the config file because their line-ups change often.
fn builtin_providers() -> Vec<ProviderConfig> {
    vec![
        ProviderConfig {
            name: "claude".into(),
            kind: crate::llm::Kind::Anthropic,
            model: "claude-opus-5-5".into(),
            base_url: None,
            api_key_env: Some("ANTHROPIC_API_KEY".into()),
            images: true,
            max_tokens: None,
            effort: Some("low".into()),
            fallbacks: true,
            extra_body: None,
        },
        // Without a key, answers come from a local model; see crate::local for the choice.
        ProviderConfig {
            name: "ollama".into(),
            kind: crate::llm::Kind::Openai,
            model: crate::local::CATALOG[0].name.into(),
            base_url: Some("http://127.0.0.1:11434/v1".into()),
            api_key_env: None,
            images: crate::local::CATALOG[0].images,
            max_tokens: None,
            effort: None,
            fallbacks: true,
            extra_body: None,
        },
    ]
}

pub const EXAMPLE: &str = include_str!("../config.example.toml");

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(text: &str) -> anyhow::Result<Config> {
        let dir = std::env::temp_dir().join(format!("lma-cfg-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        static N: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
        let n = N.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        let path = dir.join(format!("{n}.toml"));
        std::fs::write(&path, text).unwrap();
        let out = Config::load(&path);
        let _ = std::fs::remove_file(&path);
        out
    }

    #[test]
    fn hybrid_is_the_default_when_both_engines_are_built_and_asks_wait_for_whisper() {
        let cfg = Config::default();
        if cfg!(all(feature = "whisper", feature = "sherpa")) {
            assert_eq!(cfg.stt.engine, "hybrid");
        }
        assert_eq!(cfg.llm.wait_for, WaitFor::Final);
        assert!(cfg.stt.show_drafts);
        let cfg = parse(
            "[stt]\nengine = \"hybrid\"\ndraft_model = \"/m/p\"\nshow_drafts = false\n\
             [llm]\nwait_for = \"speculate\"\n",
        )
        .unwrap();
        assert_eq!(cfg.stt.draft_model, Some(PathBuf::from("/m/p")));
        assert_eq!((cfg.stt.show_drafts, cfg.llm.wait_for), (false, WaitFor::Speculate));
        assert!(parse("[llm]\nwait_for = \"later\"\n").is_err());
        assert!(parse("[stt]\nengine = \"hybird\"\n").is_err());
    }

    #[test]
    fn a_hint_asks_for_the_answer_not_a_summary_of_the_meeting() {
        let task = LlmConfig::default().hint_task().to_owned();
        assert!(task.contains("no summary, no action items"), "{task}");
        assert!(!task.contains("list open action items"), "{task}");
        assert!(task.contains("only from the CV") && task.contains("say so honestly"), "{task}");
        assert!(task.contains("first person") && task.contains("no \"Me:\" label"), "{task}");
    }

    #[test]
    fn the_tasks_come_from_the_preset_unless_written_out() {
        let mut llm = LlmConfig::default();
        assert_eq!(llm.hint_task(), DEFAULT_TASK);
        assert_eq!(llm.solve_task(), DEFAULT_SOLVE_TASK);
        llm.preset = "meeting".into();
        assert_eq!(llm.hint_task(), crate::presets::get("meeting").hint);
        llm.task = "  ".into();
        assert_eq!(llm.hint_task(), crate::presets::get("meeting").hint, "blank is unset");
        llm.task = "Answer like a pirate.".into();
        llm.solve_task = "Explain the error.".into();
        assert_eq!(
            (llm.hint_task(), llm.solve_task()),
            ("Answer like a pirate.", "Explain the error.")
        );
        assert!(parse("[llm]\npreset = \"sales\"\n").is_ok());
        let e = parse("[llm]\npreset = \"poker\"\n").unwrap_err().to_string();
        assert!(e.contains("interview") && e.contains("sales"), "lists the known ones: {e}");
    }

    #[test]
    fn missing_file_gives_defaults_with_claude_then_a_local_model() {
        let cfg = Config::load(Path::new("/nonexistent/lma/config.toml")).unwrap();
        assert_eq!(cfg.audio.mode, None);
        let p = &cfg.llm.providers;
        assert_eq!(p.len(), 2);
        assert_eq!(p[0].model, "claude-opus-5-5");
        assert!(crate::local::is_ollama(&p[1]) && p[1].api_key_env.is_none(), "no key needed");
        assert_eq!(p[1].model, "gemma3:4b");
    }

    #[test]
    fn the_shipped_example_parses_and_orders_providers() {
        let cfg = parse(EXAMPLE).unwrap();
        let order: Vec<String> =
            cfg.ordered_providers().unwrap().into_iter().map(|p| p.name).collect();
        assert_eq!(order.first().map(String::as_str), Some("claude"));
        assert!(order.contains(&"deepseek".to_owned()));
    }

    #[test]
    fn the_system_prompt_carries_the_answer_settings() {
        let mut llm = LlmConfig::default();
        let s = llm.system();
        assert!(s.starts_with(DEFAULT_SYSTEM_PROMPT));
        assert!(s.contains("language of the question"), "{s}");
        assert!(s.contains("at most 5"), "{s}");
        assert!(!s.contains("About the participant") && !s.contains("write it in"));
        llm.answer_language = AnswerLanguage::Ru;
        llm.answer_format = AnswerFormat::Natural;
        llm.code_language = "Go".into();
        llm.about = "backend, 5 years".into();
        let s = llm.system();
        assert!(s.contains("in Russian") && !s.contains("language of the question"), "{s}");
        assert!(s.contains("say out loud") && !s.contains("at most 5"), "{s}");
        assert!(s.contains("write it in Go"), "{s}");
        assert!(s.contains("backend, 5 years"), "{s}");
        llm.answer_format = AnswerFormat::Prompt;
        llm.code_language = "  ".into();
        let s = llm.system();
        assert!(
            !s.contains("at most 5") && !s.contains("say out loud") && !s.contains("write it in")
        );
    }

    #[test]
    fn the_documents_go_into_the_system_prompt_cut_to_the_budget() {
        let mut llm = LlmConfig::default();
        assert!(!llm.system().contains("CV"), "no documents, no headings");
        llm.docs.cv = "Go, 6 years\nKafka".into();
        llm.docs.client = "  \n ".into();
        let s = llm.system();
        assert!(s.ends_with("The participant's CV; questions about their experience are answered from it:\nGo, 6 years\nKafka"), "{s}");
        assert!(!s.contains("client company"), "a blank document is left out");
        llm.docs.client = "Acme sells payments".into();
        // At 12 the CV is cut at its line end, the one-line client text mid-word.
        let s = llm.system_with(12);
        assert!(s.contains("from it:\nGo, 6 years\n[…the rest is cut for length]"), "{s}");
        assert!(s.contains("its product; fit answers to them:\nAcme sells p\n[…"), "{s}");
        assert!(s.find("CV;").unwrap() < s.find("client company").unwrap());
    }

    #[test]
    fn a_config_written_for_the_pipewire_mode_still_loads_and_virtual_sink_says_why_not() {
        assert!(parse("[audio]\nmode = \"pipewire\"\nsource = \"mic\"\n").is_ok());
        let e = parse("[audio]\nmode = \"virtual-sink\"\n").unwrap_err().to_string();
        assert!(e.contains("always captures through PipeWire"), "{e}");
    }

    #[test]
    fn unknown_keys_and_bad_values_are_rejected() {
        assert!(parse("[audio]\nmod = \"pipewire\"\n").is_err());
        assert!(parse("[audio]\nsource = \"speakers\"\n").is_err());
        assert!(parse("[stt]\nengine = \"vosk\"\n").is_err());
        assert!(parse("[stt]\nlanguage = \"de\"\n").is_err());
        assert!(parse("[audio]\nsink_name = \"lma_mix\"\n").is_err(), "the null sink is gone");
        assert!(parse("[stt]\nengine = \"gigaam\"\n").is_err());
        assert!(parse("[llm]\norder = [\"ghost\"]\n").is_err());
        let old = parse("[overlay]\nwidth = 0.5\n").unwrap_err().to_string();
        assert!(old.contains("pixels"), "an older config says what changed: {old}");
        assert!(parse("[overlay]\nwidth = 599\n").is_err());
        assert!(parse("[overlay]\nwidth = 600\nheight = 200\n").is_ok());
        assert!(parse("[overlay]\nheight = 199\n").is_err());
        assert!(parse("[overlay]\nlanguage = \"de\"\n").is_err());
        assert!(parse("[overlay]\nopacity = 0.1\n").is_err());
        assert!(parse("[overlay]\nheight = 0\n").is_err());
        assert!(parse("[overlay]\nfont_size = nan\n").is_err());
        assert!(parse("[stt]\nsilence_dbfs = nan\n").is_err());
        assert!(parse("[llm]\norder = [\"claude\", \"claude\"]\n").is_err());
    }

    #[test]
    fn duplicate_provider_names_are_rejected() {
        let text = "[[llm.providers]]\nname=\"a\"\nkind=\"openai\"\nmodel=\"m\"\n\
                    [[llm.providers]]\nname=\"a\"\nkind=\"gemini\"\nmodel=\"m\"\n";
        assert!(parse(text).unwrap_err().to_string().contains("twice"));
    }

    #[test]
    fn stt_threads_bounds_are_inclusive() {
        assert!(parse("[stt]\nthreads = 1\n").is_ok());
        assert!(parse("[stt]\nthreads = 32\n").is_ok());
        assert!(parse("[stt]\nthreads = 0\n").is_err());
        assert!(parse("[stt]\nthreads = 33\n").is_err());
    }
}
