use std::path::{Path, PathBuf};

use lma_platform::paths::Paths;
use serde::Deserialize;

use crate::llm::ProviderConfig;

pub const BRAND: &str = "sidepanel";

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

#[derive(Debug, Clone, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct SessionConfig {
    pub save: bool,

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
    #[default]
    Both,
    System,
    Mic,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct AudioConfig {
    pub mode: Option<String>,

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
    pub engine: String,

    pub model: Option<PathBuf>,

    pub draft_model: Option<PathBuf>,

    pub show_drafts: bool,

    pub live: bool,

    pub voices: bool,

    pub diar: bool,

    pub diar_bin: Option<PathBuf>,

    pub diar_model: Option<PathBuf>,

    pub vad: String,

    pub gpu: bool,

    pub threads: i32,
    pub silence_dbfs: f32,

    pub language: String,

    pub dictionaries: Vec<String>,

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
            live: true,
            vad: if cfg!(feature = "sherpa") { "silero" } else { "loudness" }.into(),
            voices: true,
            diar: false,
            diar_bin: None,
            diar_model: None,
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
    pub order: Vec<String>,
    pub system_prompt: String,

    pub preset: String,

    pub task: String,

    pub solve_task: String,
    pub max_transcript_chars: usize,

    pub context_secs: u32,
    pub hint_window_secs: u32,
    pub hint_window_min_segments: usize,
    pub answer_language: AnswerLanguage,
    pub answer_format: AnswerFormat,
    pub answer_tone: AnswerTone,

    pub code_language: String,

    pub about: String,

    pub notes: String,

    pub remember: bool,

    pub wait_for: WaitFor,
    pub screenshot: bool,
    pub screenshot_on_hint: bool,
    pub solve_prefers_cloud: bool,
    pub hide_overlay_on_shot: bool,
    pub max_image_edge: u32,
    pub max_screenshots: usize,
    pub rag: bool,
    pub embed_model: String,
    pub providers: Vec<ProviderConfig>,

    #[serde(skip)]
    pub docs: crate::context::Docs,

    #[serde(skip)]
    pub profile: String,
}

pub const DEFAULT_SYSTEM_PROMPT: &str = "You are a live meeting assistant shown privately to one \
participant. You get the meeting transcript so far. Transcript lines marked Me are the \
participant, lines marked Them are the other people in the call. The transcript comes from \
speech recognition and may contain errors.";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Deserialize, serde::Serialize)]
#[serde(rename_all = "lowercase")]
pub enum AnswerLanguage {
    #[default]
    Auto,
    Ru,
    En,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Deserialize, serde::Serialize)]
#[serde(rename_all = "lowercase")]
pub enum WaitFor {
    #[default]
    Final,

    Draft,

    Speculate,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Deserialize, serde::Serialize)]
#[serde(rename_all = "lowercase")]
pub enum AnswerFormat {
    #[default]
    Brief,

    Natural,

    Detailed,

    Prompt,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Deserialize, serde::Serialize)]
#[serde(rename_all = "lowercase")]
pub enum AnswerTone {
    #[default]
    Neutral,

    Lively,

    Dry,

    Assertive,
}

impl LlmConfig {
    #[cfg(any(test, feature = "test-util"))]
    pub fn system(&self) -> String {
        self.system_with(DOC_CHARS, None)
    }

    pub fn hint_task(&self) -> &str {
        if self.task.trim().is_empty() {
            crate::presets::get(&self.preset).hint
        } else {
            &self.task
        }
    }

    pub fn solve_task(&self) -> &str {
        if self.solve_task.trim().is_empty() {
            crate::presets::get(&self.preset).solve
        } else {
            &self.solve_task
        }
    }

    pub fn system_with(&self, doc_chars: usize, note_chars: Option<usize>) -> String {
        let note_chars = note_chars.unwrap_or(usize::MAX);
        let mut lines = vec![self.system_prompt.trim_end().to_owned()];
        lines.push(
            match self.answer_language {
                AnswerLanguage::Auto => {
                    "Answer in the language of the question, or of the meeting when there is none. \
                     Do not answer in any other language."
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
            AnswerFormat::Detailed => lines.push(
                "Answer in depth: explain the reasoning, cover the main points, edge cases and \
                 trade-offs; structured and thorough."
                    .to_owned(),
            ),
            AnswerFormat::Prompt => {}
        }
        match self.answer_tone {
            AnswerTone::Neutral => {}
            AnswerTone::Lively => lines.push(
                "Keep the tone warm and lively, the way a person actually talks out loud."
                    .to_owned(),
            ),
            AnswerTone::Dry => lines.push(
                "Keep the tone dry and factual: no softening, no filler, just the point."
                    .to_owned(),
            ),
            AnswerTone::Assertive => lines.push(
                "Keep the tone confident and assertive, speaking from a position of strength."
                    .to_owned(),
            ),
        }
        let code = self.code_language.trim();
        if !code.is_empty() {
            lines.push(format!("When the answer needs code, write it in {code}."));
        }
        let about = self.about.trim();
        if !about.is_empty() {
            lines.push(format!(
                "About the participant and how they want answers:\n{}",
                crate::context::head(about, note_chars)
            ));
        }
        let notes = self.notes.trim();
        if !notes.is_empty() {
            lines.push(format!(
                "The participant's notes for this meeting; use these facts and reminders:\n{}",
                crate::context::head(notes, note_chars)
            ));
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

pub const DOC_CHARS: usize = 20_000;

pub const DEFAULT_TASK: &str = "Write what the participant (Me) can say right now in reply to \
the other side of the call (Them): in Me's own words, first person, in the language of the \
question, correct and concrete, even when the topic is outside Me's background. Facts about Me \
only from the CV and what Me said; when they show no such experience, say so honestly and name \
the closest one. Never invent numbers, percentages, dates, metrics or results; if the CV and \
notes give no figure, give none. Me's life outside work (pets, family, hobbies, free time, \
weekends, home, tastes) only from Me's documents and words; when they say nothing about it, give \
no answer to that part at all, not even \"I don't have one\" or \"nothing special\", only its own \
line \"Answer this one yourself: \" and the topic. Count years from the dates. Only the reply \
itself: no \"Me:\" label, no summary, no action items.";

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
            hint_window_secs: 120,
            hint_window_min_segments: 3,
            answer_language: AnswerLanguage::Auto,
            answer_format: AnswerFormat::Brief,
            answer_tone: AnswerTone::Neutral,
            code_language: String::new(),
            about: String::new(),
            notes: String::new(),
            remember: true,
            wait_for: WaitFor::Final,
            screenshot: true,
            screenshot_on_hint: false,
            solve_prefers_cloud: false,
            hide_overlay_on_shot: true,
            max_image_edge: 1568,
            max_screenshots: 4,
            rag: false,
            embed_model: "nomic-embed-text".to_owned(),
            providers: Vec::new(),
            docs: crate::context::Docs::default(),
            profile: String::new(),
        }
    }
}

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

pub const CARD_MIN: (u32, u32) = (600, 200);
pub const CARD_MAX: u32 = 2000;

#[derive(Debug, Clone, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct OverlayConfig {
    pub enabled: bool,

    #[serde(deserialize_with = "card_width")]
    pub width: u32,
    pub height: u32,
    pub top_margin: u32,

    pub pos_x: i32,
    pub pos_y: i32,

    pub monitor: u32,

    pub opacity: f32,
    pub font_size: f32,
    pub subtitle_lines: usize,

    pub hide_from_screencast: bool,

    pub stealth: bool,

    pub language: String,

    pub stream_fast: bool,

    pub fewer_effects: bool,

    pub window_label: String,
}

impl Default for OverlayConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            width: 640,
            height: 420,
            top_margin: 48,
            pos_x: -1,
            pos_y: 14,
            monitor: 0,
            opacity: 1.0,
            font_size: 14.0,
            subtitle_lines: 4,
            hide_from_screencast: true,
            stealth: true,
            language: "en".into(),
            stream_fast: false,
            fewer_effects: false,
            window_label: String::new(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct WebConfig {
    pub enabled: bool,

    pub bind: String,
    pub port: u16,

    pub tls: bool,
}

impl Default for WebConfig {
    fn default() -> Self {
        Self { enabled: false, bind: "127.0.0.1".into(), port: 47615, tls: true }
    }
}

impl WebConfig {
    fn loopback(&self) -> bool {
        self.bind.parse::<std::net::IpAddr>().is_ok_and(|ip| ip.is_loopback())
    }

    pub fn for_phone(&self) -> bool {
        self.enabled && !self.loopback()
    }

    pub fn switch(&mut self, on: bool) {
        self.enabled = on;
        if on && self.loopback() {
            self.bind = "auto".into();
        }
    }
}

#[derive(Debug, Clone, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct HotkeyConfig {
    pub portal: bool,
    pub watch_gnome: bool,
    pub ask: String,
    pub solve: String,
    pub add_shot: String,
    pub clear_shots: String,
    pub toggle: String,
    pub focus: String,
    pub read_mode: String,
    pub record: String,
    pub clear: String,
    pub zoom_in: String,
    pub zoom_out: String,
    pub opacity_up: String,
    pub opacity_down: String,
    pub settings: String,

    pub move_left: String,
    pub move_right: String,
    pub move_up: String,
    pub move_down: String,
    pub wider: String,
    pub narrower: String,
    pub monitor_next: String,

    pub question: String,
}

impl HotkeyConfig {
    pub fn get(&self, id: &str) -> Option<&str> {
        Some(match id {
            "ask" => &self.ask,
            "solve" => &self.solve,
            "add_shot" => &self.add_shot,
            "clear_shots" => &self.clear_shots,
            "toggle" => &self.toggle,
            "focus" => &self.focus,
            "read_mode" => &self.read_mode,
            "record" => &self.record,
            "clear" => &self.clear,
            "zoom_in" => &self.zoom_in,
            "zoom_out" => &self.zoom_out,
            "opacity_up" => &self.opacity_up,
            "opacity_down" => &self.opacity_down,
            "settings" => &self.settings,
            "move_left" => &self.move_left,
            "move_right" => &self.move_right,
            "move_up" => &self.move_up,
            "move_down" => &self.move_down,
            "wider" => &self.wider,
            "narrower" => &self.narrower,
            "monitor_next" => &self.monitor_next,
            "question" => &self.question,
            _ => return None,
        })
    }

    pub fn set(&mut self, id: &str, accel: String) -> bool {
        let slot = match id {
            "ask" => &mut self.ask,
            "solve" => &mut self.solve,
            "add_shot" => &mut self.add_shot,
            "clear_shots" => &mut self.clear_shots,
            "toggle" => &mut self.toggle,
            "focus" => &mut self.focus,
            "read_mode" => &mut self.read_mode,
            "record" => &mut self.record,
            "clear" => &mut self.clear,
            "zoom_in" => &mut self.zoom_in,
            "zoom_out" => &mut self.zoom_out,
            "opacity_up" => &mut self.opacity_up,
            "opacity_down" => &mut self.opacity_down,
            "settings" => &mut self.settings,
            "move_left" => &mut self.move_left,
            "move_right" => &mut self.move_right,
            "move_up" => &mut self.move_up,
            "move_down" => &mut self.move_down,
            "wider" => &mut self.wider,
            "narrower" => &mut self.narrower,
            "monitor_next" => &mut self.monitor_next,
            "question" => &mut self.question,
            _ => return false,
        };
        *slot = accel;
        true
    }
}

impl Default for HotkeyConfig {
    fn default() -> Self {
        Self {
            portal: true,
            watch_gnome: false,
            ask: if cfg!(target_os = "macos") {
                "<Control><Alt>slash".into()
            } else {
                "<Control><Alt>space".into()
            },
            solve: "<Control><Alt>s".into(),
            add_shot: "<Control><Alt>d".into(),
            clear_shots: String::new(),
            toggle: "<Control><Alt>v".into(),
            focus: "<Control><Alt>g".into(),
            read_mode: "<Control><Alt>j".into(),
            record: "<Control><Alt>o".into(),
            clear: "<Control><Alt>n".into(),
            zoom_in: "<Control><Alt>equal".into(),
            zoom_out: "<Control><Alt>minus".into(),
            opacity_up: "<Control><Alt>bracketright".into(),
            opacity_down: "<Control><Alt>bracketleft".into(),
            settings: "<Control><Alt>comma".into(),
            move_left: String::new(),
            move_right: String::new(),
            move_up: String::new(),
            move_down: String::new(),
            wider: String::new(),
            narrower: String::new(),
            monitor_next: String::new(),
            question: "<Control><Alt>i".into(),
        }
    }
}

impl Config {
    pub fn data_dir() -> PathBuf {
        Self::data_dir_in(&Paths::current())
    }

    pub fn data_dir_in(paths: &Paths) -> PathBuf {
        paths.data_home().unwrap_or_else(|| PathBuf::from(".")).join(BRAND)
    }

    pub fn default_path() -> PathBuf {
        Self::default_path_in(&Paths::current())
    }

    pub fn default_path_in(paths: &Paths) -> PathBuf {
        paths.config_home().unwrap_or_else(|| PathBuf::from(".")).join(BRAND).join("config.toml")
    }

    pub fn load(path: &Path) -> anyhow::Result<Self> {
        let mut cfg: Config = match std::fs::read_to_string(path) {
            Ok(text) => {
                toml::from_str(&text).map_err(|e| anyhow::anyhow!("{}: {e}", path.display()))?
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Config::default(),
            Err(e) => return Err(anyhow::anyhow!("{}: {e}", path.display())),
        };
        let configured = std::mem::take(&mut cfg.llm.providers);
        let mut seen = std::collections::HashSet::new();
        for p in &configured {
            anyhow::ensure!(seen.insert(&p.name), "provider {:?} is defined twice", p.name);
        }
        cfg.llm.providers = overlay_on_builtins(configured);
        cfg.validate()?;
        Ok(cfg)
    }

    pub fn active_providers(&self) -> anyhow::Result<Vec<ProviderConfig>> {
        Ok(self.ordered_providers()?.into_iter().filter(|p| p.enabled).collect())
    }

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
        anyhow::ensure!(
            (1..=10).contains(&self.llm.max_screenshots),
            "llm.max_screenshots must be between 1 and 10"
        );
        anyhow::ensure!(
            !self.llm.rag || !self.llm.embed_model.trim().is_empty(),
            "llm.embed_model must be set when llm.rag is on"
        );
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

fn overlay_on_builtins(configured: Vec<ProviderConfig>) -> Vec<ProviderConfig> {
    let mut out = builtin_providers();
    for c in configured {
        match out.iter_mut().find(|b| b.name == c.name) {
            Some(slot) => *slot = c,
            None => out.push(c),
        }
    }
    out
}

fn builtin_providers() -> Vec<ProviderConfig> {
    let cloud =
        |name: &str, kind, model: &str, env: &str, base: Option<&str>, images| ProviderConfig {
            name: name.into(),
            kind,
            model: model.into(),
            base_url: base.map(str::to_owned),
            api_key_env: Some(env.into()),
            images,
            max_tokens: None,
            effort: None,
            temperature: None,
            seed: None,
            fallbacks: true,
            enabled: false,
            extra_body: None,
            think_on_solve: false,
        };
    use crate::llm::Kind::{Anthropic, Gemini, Openai};
    vec![
        ProviderConfig {
            effort: Some("low".into()),
            ..cloud("claude", Anthropic, "claude-opus-5-5", "ANTHROPIC_API_KEY", None, true)
        },
        cloud("openai", Openai, "gpt-6.2-sol", "OPENAI_API_KEY", None, true),
        cloud("gemini", Gemini, "gemini-3.8-flash", "GEMINI_API_KEY", None, true),
        cloud(
            "deepseek",
            Openai,
            "deepseek-flash",
            "DEEPSEEK_API_KEY",
            Some("https://api.deepseek.com"),
            true,
        ),
        cloud("grok", Openai, "grok-4.3", "XAI_API_KEY", Some("https://api.x.ai/v1"), true),
        ProviderConfig {
            name: "ollama".into(),
            kind: Openai,
            model: crate::local::CATALOG[0].name.into(),
            base_url: Some("http://127.0.0.1:11434/v1".into()),
            api_key_env: None,
            images: crate::local::CATALOG[0].images,
            max_tokens: None,
            effort: None,
            temperature: None,
            seed: None,
            fallbacks: true,
            enabled: false,
            extra_body: None,
            think_on_solve: false,
        },
    ]
}

pub fn migrate_brand_dirs() {
    for base in Paths::current().brand_bases() {
        migrate_one_dir(&base);
    }
}

fn migrate_one_dir(base: &Path) {
    let old = base.join("lma");
    let new = base.join(BRAND);
    if !new.exists()
        && old.exists()
        && let Err(e) = std::fs::rename(&old, &new)
    {
        tracing::warn!("could not move {} to {}: {e}", old.display(), new.display());
    }
}

pub const EXAMPLE: &str = include_str!("../config.example.toml");

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(target_os = "linux")]
    fn env_of(pairs: &[(&str, &str)]) -> Paths {
        let map: std::collections::HashMap<String, std::ffi::OsString> =
            pairs.iter().map(|(k, v)| (k.to_string(), (*v).into())).collect();
        Paths::from_lookup(|k| map.get(k).cloned())
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn paths_linux_byte_identical() {
        let home = env_of(&[("HOME", "/home/u"), ("XDG_RUNTIME_DIR", "/run/user/1000")]);
        assert_eq!(Config::data_dir_in(&home), PathBuf::from("/home/u/.local/share/sidepanel"));
        assert_eq!(
            Config::default_path_in(&home),
            PathBuf::from("/home/u/.config/sidepanel/config.toml")
        );
        assert_eq!(
            crate::local::ollama_log_in(&home),
            PathBuf::from("/home/u/.local/state/sidepanel/ollama.log")
        );
        assert_eq!(
            crate::portal::applications_dir_in(&home).unwrap(),
            PathBuf::from("/home/u/.local/share/applications")
        );
        assert_eq!(
            crate::control::socket_path_in(&home).unwrap(),
            PathBuf::from("/run/user/1000/lma/control.sock")
        );
        assert_eq!(home.user_bin(), Some(PathBuf::from("/home/u/.local/bin")));
        assert_eq!(
            home.brand_bases(),
            vec![
                PathBuf::from("/home/u/.config"),
                PathBuf::from("/home/u/.local/share"),
                PathBuf::from("/home/u/.local/state"),
            ]
        );

        let xdg = env_of(&[
            ("HOME", "/home/u"),
            ("XDG_CONFIG_HOME", "/cfg"),
            ("XDG_DATA_HOME", "/data"),
            ("XDG_STATE_HOME", "/state"),
            ("XDG_RUNTIME_DIR", "/rt"),
        ]);
        assert_eq!(Config::data_dir_in(&xdg), PathBuf::from("/data/sidepanel"));
        assert_eq!(Config::default_path_in(&xdg), PathBuf::from("/cfg/sidepanel/config.toml"));
        assert_eq!(crate::local::ollama_log_in(&xdg), PathBuf::from("/state/sidepanel/ollama.log"));
        assert_eq!(
            crate::portal::applications_dir_in(&xdg).unwrap(),
            PathBuf::from("/data/applications")
        );
        assert_eq!(
            crate::control::socket_path_in(&xdg).unwrap(),
            PathBuf::from("/rt/lma/control.sock")
        );
        assert_eq!(
            xdg.brand_bases(),
            vec![PathBuf::from("/cfg"), PathBuf::from("/data"), PathBuf::from("/state")]
        );

        let relative = env_of(&[
            ("HOME", "/home/u"),
            ("XDG_CONFIG_HOME", "cfg"),
            ("XDG_DATA_HOME", "data"),
            ("XDG_STATE_HOME", "state"),
            ("XDG_RUNTIME_DIR", "rt"),
        ]);
        assert_eq!(Config::data_dir_in(&relative), PathBuf::from("/home/u/.local/share/sidepanel"));
        assert_eq!(
            Config::default_path_in(&relative),
            PathBuf::from("/home/u/.config/sidepanel/config.toml")
        );
        assert_eq!(
            crate::local::ollama_log_in(&relative),
            PathBuf::from("/home/u/.local/state/sidepanel/ollama.log")
        );
        assert!(crate::control::socket_path_in(&relative).is_err());
        assert_eq!(
            crate::portal::applications_dir_in(&relative).unwrap(),
            PathBuf::from("/home/u/.local/share/applications")
        );
        assert_eq!(relative.brand_bases(), home.brand_bases());
        assert_eq!(relative.user_bin(), Some(PathBuf::from("/home/u/.local/bin")));

        let empty = env_of(&[
            ("HOME", ""),
            ("XDG_CONFIG_HOME", ""),
            ("XDG_DATA_HOME", ""),
            ("XDG_STATE_HOME", ""),
            ("XDG_RUNTIME_DIR", ""),
        ]);
        assert_eq!(Config::data_dir_in(&empty), PathBuf::from(".local/share/sidepanel"));
        assert_eq!(Config::default_path_in(&empty), PathBuf::from(".config/sidepanel/config.toml"));
        assert_eq!(
            crate::local::ollama_log_in(&empty),
            PathBuf::from(".local/state/sidepanel/ollama.log")
        );
        assert_eq!(
            crate::portal::applications_dir_in(&empty).unwrap(),
            PathBuf::from(".local/share/applications")
        );
        assert!(crate::control::socket_path_in(&empty).is_err());
        assert_eq!(empty.user_bin(), Some(PathBuf::from(".local/bin")));

        let bare = env_of(&[]);
        assert_eq!(Config::data_dir_in(&bare), PathBuf::from("./sidepanel"));
        assert_eq!(Config::default_path_in(&bare), PathBuf::from("./sidepanel/config.toml"));
        assert_eq!(
            crate::local::ollama_log_in(&bare),
            std::env::temp_dir().join("sidepanel/ollama.log")
        );
        assert!(crate::portal::applications_dir_in(&bare).is_err());
        assert!(crate::control::socket_path_in(&bare).is_err());
        assert_eq!(bare.user_bin(), None);
        assert!(bare.brand_bases().is_empty());
    }

    #[test]
    fn the_thinking_toggle_works_exactly_where_a_request_can_switch_it() {
        let providers = builtin_providers();
        let with = |name: &str, model: &str| {
            let mut p = providers.iter().find(|p| p.name == name).unwrap().clone();
            p.model = model.into();
            crate::llm::think_switch(&p)
        };
        for (name, model) in [
            ("claude", "claude-haiku-5-5"),
            ("claude", "claude-sonnet-5-5"),
            ("openai", "gpt-6.1-terra"),
            ("openai", "gpt-6-luna"),
            ("deepseek", "deepseek-flash"),
            ("deepseek", "deepseek-v4-pro"),
        ] {
            assert!(with(name, model), "{model}");
        }
        for (name, model) in [
            ("claude", "claude-opus-5-5"),
            ("openai", "gpt-6.2-sol"),
            ("openai", "gpt-6.3-astra"),
            ("gemini", "gemini-3.8-flash"),
            ("grok", "grok-4.3"),
        ] {
            assert!(!with(name, model), "{model}");
        }
        for model in crate::llm::THINK_MODELS {
            assert!(
                with("claude", model) || with("openai", model),
                "{model} is switchable somewhere"
            );
        }
    }

    #[test]
    fn default_cloud_models_are_the_ones_providers_serve_today() {
        let providers = builtin_providers();
        let model = |name: &str| {
            providers.iter().find(|p| p.name == name).map(|p| p.model.clone()).unwrap()
        };
        assert_eq!(model("claude"), "claude-opus-5-5");
        assert_eq!(model("openai"), "gpt-6.2-sol");
        assert_eq!(model("gemini"), "gemini-3.8-flash");
        assert_eq!(model("deepseek"), "deepseek-flash");
        assert_eq!(model("grok"), "grok-4.3");
        let images = |name: &str| providers.iter().find(|p| p.name == name).unwrap().images;
        assert!(images("deepseek") && images("grok"), "both now take screenshots");
    }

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
    fn the_hint_never_falls_back_to_a_summary_and_leaves_personal_life_to_me() {
        assert!(!DEFAULT_TASK.contains("sum up"), "{DEFAULT_TASK}");
        assert!(DEFAULT_TASK.contains("pets, family, hobbies"), "{DEFAULT_TASK}");
        assert!(DEFAULT_TASK.contains("\"Answer this one yourself: \""), "{DEFAULT_TASK}");
        assert!(DEFAULT_TASK.contains("not even \"I don't have one\""), "{DEFAULT_TASK}");
    }

    #[test]
    fn the_system_prompt_does_not_promise_a_screenshot() {
        let sys = DEFAULT_SYSTEM_PROMPT.to_lowercase();
        assert!(!sys.contains("screenshot"), "always-sent prompt must not promise a screen: {sys}");
        assert!(!sys.contains("screen"), "{sys}");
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
        let names: Vec<&str> = p.iter().map(|p| p.name.as_str()).collect();
        assert_eq!(names, ["claude", "openai", "gemini", "deepseek", "grok", "ollama"]);
        assert_eq!(p[0].model, "claude-opus-5-5");
        let ollama = p.last().unwrap();
        assert!(crate::local::is_ollama(ollama) && ollama.api_key_env.is_none(), "no key needed");
        assert_eq!(ollama.model, "gemma3:4b");
    }

    #[test]
    fn a_config_provider_overlays_the_builtins_instead_of_replacing_them() {
        let cfg = parse(
            "[[llm.providers]]\nname = \"deepseek\"\nkind = \"openai\"\nmodel = \"deepseek-flash\"\n\
             base_url = \"https://api.deepseek.com\"\nimages = true\n\
             [[llm.providers]]\nname = \"ollama\"\nkind = \"openai\"\nmodel = \"gemma3:4b\"\n\
             base_url = \"http://127.0.0.1:11434/v1\"\n",
        )
        .unwrap();
        let names: Vec<&str> = cfg.llm.providers.iter().map(|p| p.name.as_str()).collect();
        assert_eq!(
            names,
            ["claude", "openai", "gemini", "deepseek", "grok", "ollama"],
            "the builtins survive; a config entry overlays its namesake"
        );
        let deepseek = cfg.llm.providers.iter().find(|p| p.name == "deepseek").unwrap();
        assert_eq!(deepseek.model, "deepseek-flash", "the config entry overrides the builtin");
        assert!(deepseek.images, "and carries its own images flag");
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
    fn the_shipped_example_shows_the_real_defaults() {
        let mut cfg = parse(EXAMPLE).unwrap();
        let def = parse("").unwrap();
        let names: Vec<_> = def.llm.providers.iter().map(|p| p.name.clone()).collect();
        assert_eq!(cfg.llm.order, names);
        cfg.llm.order.clear();
        if cfg!(target_os = "macos") {
            assert_eq!(cfg.hotkeys.ask, "<Control><Alt>space");
            cfg.hotkeys.ask = def.hotkeys.ask.clone();
        }
        let lines = |c: &Config| format!("{c:#?}").lines().map(str::to_owned).collect::<Vec<_>>();
        for (example, default) in lines(&cfg).iter().zip(&lines(&def)) {
            assert_eq!(example, default);
        }
        assert_eq!(lines(&cfg).len(), lines(&def).len());
    }

    #[test]
    fn active_providers_keeps_only_the_enabled_ones_in_order() {
        let def = Config::default();
        assert!(
            def.active_providers().unwrap().is_empty(),
            "a fresh install ships every provider off"
        );
        assert_eq!(
            def.ordered_providers().unwrap().len(),
            def.llm.providers.len(),
            "but they are all still listed for the UI"
        );
        let cfg = parse(
            "[llm]\norder = [\"claude\", \"deepseek\", \"ollama\"]\n\
             [[llm.providers]]\nname = \"claude\"\nkind = \"anthropic\"\nmodel = \"opus\"\nenabled = true\n\
             [[llm.providers]]\nname = \"deepseek\"\nkind = \"openai\"\nmodel = \"chat\"\nenabled = false\n\
             [[llm.providers]]\nname = \"ollama\"\nkind = \"openai\"\nmodel = \"gemma\"\nenabled = true\n",
        )
        .unwrap();
        let active: Vec<String> =
            cfg.active_providers().unwrap().into_iter().map(|p| p.name).collect();
        assert_eq!(active, ["claude", "ollama"], "the disabled provider is dropped, order kept");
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
        llm.answer_format = AnswerFormat::Detailed;
        let s = llm.system();
        assert!(
            s.contains("in depth") && !s.contains("say out loud") && !s.contains("at most 5"),
            "{s}"
        );
        llm.answer_format = AnswerFormat::Prompt;
        llm.code_language = "  ".into();
        let s = llm.system();
        assert!(
            !s.contains("at most 5")
                && !s.contains("say out loud")
                && !s.contains("in depth")
                && !s.contains("write it in")
        );
    }

    #[test]
    fn the_answer_tone_adds_one_clause_and_neutral_adds_none() {
        let mut llm = LlmConfig::default();
        assert_eq!(llm.answer_tone, AnswerTone::Neutral);
        let neutral = llm.system();
        assert!(!neutral.contains("the tone"), "{neutral}");

        llm.answer_tone = AnswerTone::Lively;
        assert!(llm.system().contains("warm and lively"), "{}", llm.system());

        llm.answer_tone = AnswerTone::Dry;
        let dry = llm.system();
        assert!(dry.contains("dry and factual") && !dry.contains("warm and lively"), "{dry}");

        llm.answer_tone = AnswerTone::Assertive;
        assert!(llm.system().contains("confident and assertive"), "{}", llm.system());
    }

    #[test]
    fn notes_go_into_the_system_prompt_between_about_and_the_documents() {
        let mut llm = LlmConfig::default();
        assert!(!llm.system().contains("notes for this meeting"), "no notes, no heading");
        llm.notes = "  \n ".into();
        assert!(!llm.system().contains("notes for this meeting"), "blank notes are left out");
        llm.about = "backend, 5 years".into();
        llm.notes = "Incident 03.12: fixed overnight".into();
        llm.docs.cv = "Go, 6 years".into();
        let s = llm.system();
        assert!(
            s.contains(
                "The participant's notes for this meeting; use these facts and reminders:\nIncident 03.12: fixed overnight"
            ),
            "{s}"
        );
        let about = s.find("About the participant").unwrap();
        let notes = s.find("notes for this meeting").unwrap();
        let cv = s.find("The participant's CV").unwrap();
        assert!(about < notes && notes < cv, "order is about, then notes, then documents: {s}");
    }

    #[test]
    fn about_and_notes_are_cut_to_the_note_budget_only_when_one_is_given() {
        let llm = LlmConfig {
            about: format!("backend {}", "x".repeat(200)),
            notes: format!("incident {}", "y".repeat(200)),
            ..Default::default()
        };

        let whole = llm.system_with(DOC_CHARS, None);
        assert!(whole.contains(&llm.about), "no cap keeps about whole: {whole}");
        assert!(whole.contains(&llm.notes), "no cap keeps notes whole: {whole}");

        let cut = llm.system_with(DOC_CHARS, Some(20));
        let about_head = format!("backend {}", "x".repeat(12));
        let notes_head = format!("incident {}", "y".repeat(11));
        assert!(
            cut.contains(&format!(
                "how they want answers:\n{about_head}\n[…the rest is cut for length]"
            )),
            "{cut}"
        );
        assert!(
            cut.contains(&format!(
                "facts and reminders:\n{notes_head}\n[…the rest is cut for length]"
            )),
            "{cut}"
        );
        assert!(!cut.contains(&llm.about) && !cut.contains(&llm.notes), "both trimmed: {cut}");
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

        let s = llm.system_with(12, None);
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
    fn stealth_is_on_by_default_and_can_be_turned_off() {
        assert!(OverlayConfig::default().stealth, "stealth must default on: never ship visible");
        assert!(Config::default().overlay.stealth);
        assert!(!parse("[overlay]\nstealth = false\n").unwrap().overlay.stealth);
        assert!(parse("[overlay]\nstealth = \"no\"\n").is_err(), "stealth is a bool");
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
    fn the_phone_page_is_off_until_switched_on() {
        let mut web = Config::default().web;
        assert!(!web.enabled && !web.for_phone());
        web.switch(true);
        assert_eq!((web.enabled, web.bind.as_str(), web.for_phone()), (true, "auto", true));
        web.switch(false);
        assert!(!web.enabled && !web.for_phone());
        let mut own = parse("[web]\nenabled = true\nbind = \"192.168.7.7\"\n").unwrap().web;
        own.switch(true);
        assert_eq!(own.bind, "192.168.7.7", "an address of the user's choice stays");
        let local = parse("[web]\nenabled = true\n").unwrap().web;
        assert!(local.enabled && !local.for_phone(), "a phone cannot reach loopback");
    }

    #[test]
    fn the_web_server_binds_loopback_by_default() {
        assert_eq!(WebConfig::default().bind, "127.0.0.1");
        assert_eq!(Config::default().web.bind, "127.0.0.1");
        assert_eq!(parse("[web]\nbind = \"auto\"\n").unwrap().web.bind, "auto");
    }

    #[test]
    fn migrate_one_dir_renames_only_when_old_alone_exists() {
        let root = std::env::temp_dir().join(format!("lma-migrate-{}", std::process::id()));

        let base = root.join("old-only");
        std::fs::create_dir_all(base.join("lma")).unwrap();
        std::fs::write(base.join("lma").join("config.toml"), b"x").unwrap();
        migrate_one_dir(&base);
        assert!(!base.join("lma").exists(), "old dir is gone after the move");
        assert!(base.join(BRAND).join("config.toml").exists(), "contents moved to the brand dir");

        let base = root.join("new-present");
        std::fs::create_dir_all(base.join("lma")).unwrap();
        std::fs::create_dir_all(base.join(BRAND)).unwrap();
        migrate_one_dir(&base);
        assert!(base.join("lma").exists(), "a present brand dir leaves the old one untouched");
        assert!(base.join(BRAND).exists());

        let base = root.join("neither");
        std::fs::create_dir_all(&base).unwrap();
        migrate_one_dir(&base);
        assert!(!base.join("lma").exists());
        assert!(!base.join(BRAND).exists(), "nothing is created when there is nothing to move");

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn stt_threads_bounds_are_inclusive() {
        assert!(parse("[stt]\nthreads = 1\n").is_ok());
        assert!(parse("[stt]\nthreads = 32\n").is_ok());
        assert!(parse("[stt]\nthreads = 0\n").is_err());
        assert!(parse("[stt]\nthreads = 33\n").is_err());
    }
}
