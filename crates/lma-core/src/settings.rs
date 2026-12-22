use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::config::{
    AnswerFormat, AnswerLanguage, AnswerTone, AudioSource, Config, WaitFor, WebConfig,
};

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    pub language: Option<String>,
    pub subtitle_lines: Option<usize>,
    pub fewer_effects: Option<bool>,

    pub overlay_x: Option<i32>,
    pub overlay_y: Option<i32>,
    pub overlay_width: Option<u32>,
    pub overlay_monitor: Option<u32>,

    pub source: Option<AudioSource>,
    pub context_secs: Option<u32>,
    pub hint_window_secs: Option<u32>,
    pub hint_window_min_segments: Option<usize>,
    pub remember: Option<bool>,
    pub screenshot: Option<bool>,
    pub screenshot_on_hint: Option<bool>,
    pub max_screenshots: Option<usize>,
    pub rag: Option<bool>,
    pub embed_model: Option<String>,

    #[serde(flatten)]
    pub answers: Answers,

    pub profile: Option<String>,

    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub profiles: BTreeMap<String, Answers>,

    pub order: Option<Vec<String>>,

    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub models: BTreeMap<String, String>,

    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub images: BTreeMap<String, bool>,

    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub enabled: BTreeMap<String, bool>,

    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub think_on_solve: BTreeMap<String, bool>,

    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub custom: Vec<CustomProvider>,

    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub hotkeys: BTreeMap<String, String>,

    pub engine: Option<String>,

    pub speech_language: Option<String>,
    pub dictionaries: Option<Vec<String>>,
    pub words: Option<String>,
    pub show_drafts: Option<bool>,

    pub save_sessions: Option<bool>,

    pub record_sound: Option<bool>,
    pub phone_page: Option<bool>,
    pub wait_for: Option<WaitFor>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct CustomProvider {
    pub name: String,
    pub base_url: String,
    pub model: String,
    pub key_env: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Answers {
    pub preset: Option<String>,
    pub answer_language: Option<AnswerLanguage>,
    pub answer_format: Option<AnswerFormat>,
    pub answer_tone: Option<AnswerTone>,
    pub code_language: Option<String>,
    pub about: Option<String>,
    pub notes: Option<String>,
    pub solve_task: Option<String>,
    pub system_prompt: Option<String>,
}

impl Answers {
    fn apply(&self, llm: &mut crate::config::LlmConfig) {
        fn set<T: Clone>(to: &mut T, from: Option<&T>) {
            if let Some(v) = from {
                *to = v.clone();
            }
        }

        set(&mut llm.preset, self.preset.as_ref().filter(|p| crate::presets::known(p)));
        set(&mut llm.answer_language, self.answer_language.as_ref());
        set(&mut llm.answer_format, self.answer_format.as_ref());
        set(&mut llm.answer_tone, self.answer_tone.as_ref());
        set(&mut llm.code_language, self.code_language.as_ref());
        set(&mut llm.about, self.about.as_ref());
        set(&mut llm.notes, self.notes.as_ref());
        set(&mut llm.solve_task, self.solve_task.as_ref());
        set(&mut llm.system_prompt, self.system_prompt.as_ref());
    }
}

pub const PROFILE_NAME_CHARS: usize = 40;

impl Settings {
    pub fn answers_mut(&mut self) -> &mut Answers {
        match self.profile.clone() {
            Some(name) => self.profiles.entry(name).or_default(),
            None => &mut self.answers,
        }
    }

    pub fn answers(&self) -> &Answers {
        self.profile.as_ref().and_then(|p| self.profiles.get(p)).unwrap_or(&self.answers)
    }

    pub fn add_profile(&mut self, name: &str) -> Option<()> {
        let name = name.trim();
        let fits = !name.is_empty() && name.chars().count() <= PROFILE_NAME_CHARS;
        if !fits || self.profiles.contains_key(name) {
            return None;
        }
        self.profiles.insert(name.to_owned(), Answers::default());
        self.profile = Some(name.to_owned());
        Some(())
    }

    pub fn remove_profile(&mut self) {
        if let Some(name) = self.profile.take() {
            self.profiles.remove(&name);
        }
    }

    pub fn path(config: &Path) -> PathBuf {
        config.with_file_name("settings.toml")
    }

    pub fn load(path: &Path) -> Self {
        let Ok(text) = std::fs::read_to_string(path) else { return Self::default() };
        let mut s: Self = toml::from_str(&text).unwrap_or_else(|e| {
            tracing::warn!("{}: {e}; using the config alone", path.display());
            Self::default()
        });

        if s.profile.as_deref().is_some_and(|p| p.trim().is_empty()) {
            s.profile = None;
        }
        s.profiles.retain(|name, _| !name.trim().is_empty());
        s
    }

    pub fn save(&self, path: &Path) -> anyhow::Result<()> {
        if *self == Self::default() {
            return match std::fs::remove_file(path) {
                Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(e.into()),
                _ => Ok(()),
            };
        }
        let dir = path.parent().ok_or_else(|| anyhow::anyhow!("settings path has no parent"))?;
        std::fs::create_dir_all(dir)?;
        let tmp = path.with_extension("toml.tmp");
        std::fs::write(&tmp, toml::to_string(self)?)?;
        std::fs::rename(&tmp, path)?;
        Ok(())
    }

    pub fn web(&self, base: &Config) -> WebConfig {
        let mut web = base.web.clone();
        if let Some(on) = self.phone_page {
            web.switch(on);
        }
        web
    }

    pub fn merged(&self, base: &Config) -> anyhow::Result<Config> {
        let mut cfg = base.clone();
        self.apply(&mut cfg);
        cfg.validate()?;
        cfg.ordered_providers()?;
        Ok(cfg)
    }

    pub fn apply(&self, cfg: &mut Config) {
        fn set<T: Clone>(to: &mut T, from: Option<&T>) {
            if let Some(v) = from {
                *to = v.clone();
            }
        }
        set(&mut cfg.overlay.language, self.language.as_ref());
        set(&mut cfg.overlay.subtitle_lines, self.subtitle_lines.as_ref());
        set(&mut cfg.overlay.fewer_effects, self.fewer_effects.as_ref());
        set(&mut cfg.overlay.pos_x, self.overlay_x.as_ref());
        set(&mut cfg.overlay.pos_y, self.overlay_y.as_ref());
        set(&mut cfg.overlay.width, self.overlay_width.as_ref());
        set(&mut cfg.overlay.monitor, self.overlay_monitor.as_ref());
        set(&mut cfg.audio.source, self.source.as_ref());
        let llm = &mut cfg.llm;
        set(&mut llm.context_secs, self.context_secs.as_ref());
        set(&mut llm.hint_window_secs, self.hint_window_secs.as_ref());
        set(&mut llm.hint_window_min_segments, self.hint_window_min_segments.as_ref());
        set(&mut llm.remember, self.remember.as_ref());
        set(&mut llm.screenshot, self.screenshot.as_ref());
        set(&mut llm.screenshot_on_hint, self.screenshot_on_hint.as_ref());
        set(&mut llm.max_screenshots, self.max_screenshots.as_ref());
        set(&mut llm.rag, self.rag.as_ref());
        set(&mut llm.embed_model, self.embed_model.as_ref());
        self.answers.apply(llm);

        match self.profile.as_ref().and_then(|p| self.profiles.get(p).map(|a| (p, a))) {
            Some((name, answers)) => {
                answers.apply(llm);
                llm.profile = name.clone();
            }
            None => llm.profile.clear(),
        }
        for c in &self.custom {
            if c.name.is_empty() {
                continue;
            }
            if let Some(p) = llm.providers.iter_mut().find(|p| p.name == c.name) {
                p.base_url = Some(c.base_url.clone());
                p.model = c.model.clone();
                p.api_key_env = c.key_env.clone();
                continue;
            }
            llm.providers.push(crate::llm::ProviderConfig {
                name: c.name.clone(),
                kind: crate::llm::Kind::Openai,
                model: c.model.clone(),
                base_url: Some(c.base_url.clone()),
                api_key_env: c.key_env.clone(),
                images: false,
                max_tokens: None,
                effort: None,
                temperature: None,
                seed: None,
                fallbacks: true,
                enabled: true,
                extra_body: None,
                think_on_solve: false,
            });
        }
        set(&mut llm.order, self.order.as_ref());
        if !llm.order.is_empty() {
            for c in &self.custom {
                if !c.name.is_empty() && !llm.order.contains(&c.name) {
                    llm.order.push(c.name.clone());
                }
            }
        }
        for p in &mut llm.providers {
            set(&mut p.model, self.models.get(&p.name));
            set(&mut p.images, self.images.get(&p.name));
            set(&mut p.enabled, self.enabled.get(&p.name));
            set(&mut p.think_on_solve, self.think_on_solve.get(&p.name));
        }
        for (id, accel) in &self.hotkeys {
            cfg.hotkeys.set(id, accel.clone());
        }
        set(&mut cfg.stt.engine, self.engine.as_ref());
        set(&mut cfg.stt.language, self.speech_language.as_ref());
        set(&mut cfg.stt.dictionaries, self.dictionaries.as_ref());
        set(&mut cfg.stt.words, self.words.as_ref());
        set(&mut cfg.stt.show_drafts, self.show_drafts.as_ref());
        set(&mut cfg.session.save, self.save_sessions.as_ref());
        set(&mut cfg.session.sound, self.record_sound.as_ref());
        cfg.web = self.web(cfg);
        set(&mut cfg.llm.wait_for, self.wait_for.as_ref());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tmp(name: &str) -> PathBuf {
        std::env::temp_dir()
            .join(format!("lma-settings-{}-{name}", std::process::id()))
            .join("settings.toml")
    }

    #[test]
    fn it_lives_beside_the_config() {
        assert_eq!(
            Settings::path(Path::new("/x/lma/config.toml")),
            PathBuf::from("/x/lma/settings.toml")
        );
    }

    #[test]
    fn only_what_was_changed_overrides_the_config() {
        let mut cfg = Config::default();
        cfg.llm.providers = vec![provider("claude", "opus"), provider("ollama", "llama")];
        let base = cfg.clone();
        Settings::default().apply(&mut cfg);
        assert_eq!(format!("{cfg:?}"), format!("{base:?}"), "no changes, no difference");
        let s = Settings {
            language: Some("en".into()),
            context_secs: Some(60),
            remember: Some(false),
            answers: Answers {
                answer_format: Some(AnswerFormat::Natural),
                about: Some("backend on Go".into()),
                ..Answers::default()
            },
            order: Some(vec!["ollama".into(), "claude".into()]),
            models: [
                ("ollama".to_owned(), "qwen3".to_owned()),
                ("ghost".to_owned(), "x".to_owned()),
            ]
            .into(),
            images: [("ollama".to_owned(), false)].into(),
            engine: Some("parakeet".into()),
            source: Some(AudioSource::System),
            show_drafts: Some(false),
            wait_for: Some(WaitFor::Speculate),
            fewer_effects: Some(true),
            ..Settings::default()
        };
        s.apply(&mut cfg);
        assert!(cfg.overlay.fewer_effects && !base.overlay.fewer_effects);
        assert_eq!(cfg.overlay.language, "en");
        assert_eq!((cfg.llm.context_secs, cfg.llm.remember), (60, false));
        assert_eq!(cfg.llm.answer_format, AnswerFormat::Natural);
        assert_eq!(cfg.llm.about, "backend on Go");
        assert_eq!(cfg.llm.order, ["ollama", "claude"]);
        assert_eq!(cfg.llm.providers[1].model, "qwen3");
        assert_eq!(cfg.llm.providers[0].model, "opus", "untouched provider keeps its model");
        assert!(!cfg.llm.providers[1].images && cfg.llm.providers[0].images);
        assert_eq!(cfg.stt.engine, "parakeet");
        assert_eq!(cfg.audio.source, AudioSource::System);
        assert_eq!((cfg.stt.show_drafts, cfg.llm.wait_for), (false, WaitFor::Speculate));
        assert_eq!(cfg.llm.screenshot, base.llm.screenshot, "unset stays as configured");
        assert_eq!(cfg.stt.language, base.stt.language);
    }

    fn provider(name: &str, model: &str) -> crate::llm::ProviderConfig {
        let text = format!("name = \"{name}\"\nkind = \"openai\"\nmodel = \"{model}\"\n");
        toml::from_str(&text).unwrap()
    }

    #[test]
    fn saved_settings_come_back_and_no_changes_leave_no_file() {
        let path = tmp("rt");
        let s = Settings {
            words: Some("Иванов, LMA".into()),
            dictionaries: Some(vec!["it".into(), "med".into()]),
            answers: Answers { answer_language: Some(AnswerLanguage::Ru), ..Answers::default() },
            wait_for: Some(WaitFor::Draft),
            models: [("claude".to_owned(), "opus".to_owned())].into(),
            ..Settings::default()
        };
        s.save(&path).unwrap();
        assert_eq!(Settings::load(&path), s);
        Settings::default().save(&path).unwrap();
        assert!(!path.exists());
        assert_eq!(Settings::load(&path), Settings::default());
        Settings { remember: Some(false), ..Settings::default() }.save(&path).unwrap();
        let text = std::fs::read_to_string(&path).unwrap();
        assert_eq!(text.trim(), "remember = false", "nothing but what was changed");
        let _ = std::fs::remove_dir_all(path.parent().unwrap());
    }

    #[test]
    fn add_profile_rejects_empty_long_and_duplicate_names_and_remove_drops_the_active_one() {
        let mut s = Settings::default();
        assert_eq!(s.add_profile("Interview"), Some(()));
        assert!(s.profiles.contains_key("Interview"));
        assert_eq!(s.profile.as_deref(), Some("Interview"), "a new profile becomes active");
        assert_eq!(s.add_profile(" Interview "), None, "same name trimmed is a duplicate");
        assert_eq!(s.add_profile("   "), None, "empty after trim is refused");
        let max = "x".repeat(PROFILE_NAME_CHARS);
        assert_eq!(s.add_profile(&max), Some(()), "a name at the limit fits");
        let over = "y".repeat(PROFILE_NAME_CHARS + 1);
        assert_eq!(s.add_profile(&over), None, "one over the limit is refused");
        s.profile = Some("Interview".to_owned());
        s.remove_profile();
        assert!(!s.profiles.contains_key("Interview"));
        assert_eq!(s.profile, None);
        assert!(s.profiles.contains_key(&max), "the other profile stays");
    }

    #[test]
    fn a_rebound_hotkey_round_trips_and_applies() {
        let path = tmp("keys");
        let s = Settings {
            hotkeys: [("ask".to_owned(), "<Control><Alt>x".to_owned())].into(),
            ..Settings::default()
        };
        s.save(&path).unwrap();
        assert_eq!(Settings::load(&path), s);
        let mut cfg = Config::default();
        s.apply(&mut cfg);
        assert_eq!(cfg.hotkeys.ask, "<Control><Alt>x");
        assert_eq!(cfg.hotkeys.solve, Config::default().hotkeys.solve, "others untouched");
        let bad = Settings {
            hotkeys: [("nope".to_owned(), "x".to_owned())].into(),
            ..Settings::default()
        };
        let mut cfg2 = Config::default();
        bad.apply(&mut cfg2);
        assert_eq!(format!("{:?}", cfg2.hotkeys), format!("{:?}", Config::default().hotkeys));
        let _ = std::fs::remove_dir_all(path.parent().unwrap());
    }

    #[test]
    fn settings_that_no_longer_fit_the_config_are_refused() {
        let mut base = Config::default();
        base.llm.providers = vec![provider("claude", "opus")];
        let gone = Settings { order: Some(vec!["ollama".into()]), ..Settings::default() };
        assert!(gone.merged(&base).is_err(), "a provider removed from the config");
        let fine = Settings {
            order: Some(vec!["claude".into()]),
            remember: Some(false),
            ..Settings::default()
        };
        let cfg = fine.merged(&base).unwrap();
        assert!(!cfg.llm.remember);
        assert!(Settings::default().merged(&base).is_ok());
    }

    #[test]
    fn a_profile_lays_its_own_answers_over_the_default_ones() {
        let mut s = Settings {
            answers: Answers {
                about: Some("Go, 6 лет".into()),
                answer_language: Some(AnswerLanguage::Ru),
                ..Answers::default()
            },
            ..Settings::default()
        };
        assert_eq!(s.add_profile("  Яндекс, backend "), Some(()));
        assert_eq!(s.profile.as_deref(), Some("Яндекс, backend"));
        s.answers_mut().preset = Some("system-design".into());
        s.answers_mut().answer_language = Some(AnswerLanguage::En);
        let mut cfg = Config::default();
        s.apply(&mut cfg);
        assert_eq!(cfg.llm.preset, "system-design");
        assert_eq!(cfg.llm.answer_language, AnswerLanguage::En, "the profile's own");
        assert_eq!(cfg.llm.about, "Go, 6 лет", "unset in the profile: the default one's");
        assert_eq!(cfg.llm.profile, "Яндекс, backend");
        assert_eq!(s.answers().about, None, "the window edits the profile's own answers");
        assert_eq!(s.add_profile("Яндекс, backend"), None, "taken");
        assert_eq!(s.add_profile("  "), None);
        assert_eq!(s.add_profile(&"x".repeat(PROFILE_NAME_CHARS + 1)), None);

        let path = tmp("profiles");
        s.save(&path).unwrap();
        assert_eq!(Settings::load(&path), s, "profiles come back from the file");
        let text = std::fs::read_to_string(&path).unwrap();
        assert!(text.contains("about = \"Go, 6 лет\""), "default answers stay top-level: {text}");
        let _ = std::fs::remove_dir_all(path.parent().unwrap());

        s.remove_profile();
        assert_eq!((s.profile.as_ref(), s.profiles.len()), (None, 0));
        let mut cfg = Config::default();
        s.apply(&mut cfg);
        assert_eq!(
            (cfg.llm.preset.as_str(), cfg.llm.answer_language),
            ("interview", AnswerLanguage::Ru)
        );

        let gone = Settings { profile: Some("deleted".into()), ..s.clone() };
        let mut cfg = Config::default();
        gone.apply(&mut cfg);
        assert_eq!(cfg.llm.profile, "", "a profile that is gone means the default one");
    }

    #[test]
    fn a_settings_file_from_before_profiles_still_loads() {
        let path = tmp("old");
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, "about = \"Go\"\nanswer_format = \"natural\"\nremember = false\n")
            .unwrap();
        let s = Settings::load(&path);
        assert_eq!(s.answers.about.as_deref(), Some("Go"));
        assert_eq!(s.answers.answer_format, Some(AnswerFormat::Natural));
        assert_eq!(s.remember, Some(false));
        let _ = std::fs::remove_dir_all(path.parent().unwrap());
    }

    #[test]
    fn a_blank_profile_name_is_the_default_one_and_an_unknown_preset_is_left_out() {
        let path = tmp("blank");
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, "profile = \" \"\nremember = false\n[profiles.\"\"]\nabout = \"x\"\n[profiles.a]\npreset = \"poker\"\n").unwrap();
        let s = Settings::load(&path);
        assert_eq!(s.profile, None);
        assert_eq!(s.profiles.keys().collect::<Vec<_>>(), ["a"]);
        let s = Settings { profile: Some("a".into()), ..s };
        let cfg = s.merged(&Config::default()).expect("an unknown preset does not refuse it all");
        assert_eq!(cfg.llm.preset, "interview");
        assert!(!cfg.llm.remember);
        let _ = std::fs::remove_dir_all(path.parent().unwrap());
    }

    #[test]
    fn a_custom_provider_joins_the_providers_and_the_order_and_obeys_the_toggle() {
        let mut base = Config::default();
        base.llm.providers = vec![provider("claude", "opus")];
        base.llm.order = vec!["claude".into()];
        let s = Settings {
            custom: vec![CustomProvider {
                name: "local".into(),
                base_url: "http://127.0.0.1:8080/v1".into(),
                model: "qwen".into(),
                key_env: None,
            }],
            ..Settings::default()
        };
        let cfg = s.merged(&base).unwrap();
        let p = cfg.llm.providers.iter().find(|p| p.name == "local").expect("custom present");
        assert_eq!(p.base_url.as_deref(), Some("http://127.0.0.1:8080/v1"));
        assert!(matches!(p.kind, crate::llm::Kind::Openai));
        assert_eq!(p.model, "qwen");
        assert_eq!(p.api_key_env, None, "keyless custom stays keyless");
        assert!(p.enabled, "a freshly added custom provider is on");
        assert!(cfg.llm.order.contains(&"local".to_owned()), "name appended to the order");

        let s2 = Settings { enabled: [("local".to_owned(), false)].into(), ..s };
        let cfg2 = s2.merged(&base).unwrap();
        assert!(!cfg2.llm.providers.iter().find(|p| p.name == "local").unwrap().enabled);
        assert!(
            cfg2.active_providers().unwrap().iter().all(|p| p.name != "local"),
            "a disabled custom provider is out of the chain"
        );
    }

    #[test]
    fn a_custom_provider_with_an_existing_name_overrides_it_instead_of_dropping() {
        let mut base = Config::default();
        base.llm.providers = vec![provider("deepseek", "deepseek-chat")];
        let s = Settings {
            custom: vec![CustomProvider {
                name: "deepseek".into(),
                base_url: "https://api.deepseek.com".into(),
                model: "deepseek-flash".into(),
                key_env: Some("DEEPSEEK_API_KEY".into()),
            }],
            ..Settings::default()
        };
        let cfg = s.merged(&base).unwrap();
        let ds: Vec<_> = cfg.llm.providers.iter().filter(|p| p.name == "deepseek").collect();
        assert_eq!(ds.len(), 1, "override, not a duplicate row");
        assert_eq!(ds[0].model, "deepseek-flash", "the custom model takes effect");
        assert_eq!(ds[0].base_url.as_deref(), Some("https://api.deepseek.com"));
        assert_eq!(ds[0].api_key_env.as_deref(), Some("DEEPSEEK_API_KEY"));
    }

    #[test]
    fn a_broken_file_means_no_changes() {
        let path = tmp("bad");
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, "remember = \"maybe\"").unwrap();
        assert_eq!(Settings::load(&path), Settings::default());
        let _ = std::fs::remove_dir_all(path.parent().unwrap());
    }
}
