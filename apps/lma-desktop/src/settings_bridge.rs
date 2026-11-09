//! Bridge between the settings page (`ui/settings.html`) and the `Settings` layer.
//!
//! The page shows effective values (the config with `settings.toml` laid over it) and sends back
//! only the General pane for now. A field equal to the config's own value is left out of
//! `settings.toml`, so the file stays just the user's changes.

use std::path::Path;

use lma_core::config::{AudioSource, Config};
use lma_core::settings::Settings;
use serde_json::{Value, json};

/// Current effective General-pane values as JSON for `window.__lmaSettings.load(...)`.
pub fn current_general_json(base: &Config, path: &Path) -> String {
    let cfg = Settings::load(path).merged(base).unwrap_or_else(|_| base.clone());
    json!({
        "language": cfg.overlay.language,
        "subtitle_lines": cfg.overlay.subtitle_lines,
        "source": cfg.audio.source,
        "context_secs": cfg.llm.context_secs,
        "screenshot": cfg.llm.screenshot,
        "remember": cfg.llm.remember,
        "save_sessions": cfg.session.save,
        "record_sound": cfg.session.sound,
    })
    .to_string()
}

/// Lay the page's General values over the existing `settings.toml` and write it back. Returns the
/// full `Settings` so the running app can apply it. A value equal to the config default clears its
/// override.
///
/// # Errors
/// When the JSON is malformed or the file cannot be written.
pub fn save_general(base: &Config, path: &Path, page: &str) -> anyhow::Result<Settings> {
    let v: Value = serde_json::from_str(page)?;
    let mut s = Settings::load(path);

    if let Some(lang) = v.get("language").and_then(Value::as_str) {
        s.language = (lang != base.overlay.language).then(|| lang.to_owned());
    }
    if let Some(n) = v.get("subtitle_lines").and_then(Value::as_u64) {
        let n = n as usize;
        s.subtitle_lines = (n != base.overlay.subtitle_lines).then_some(n);
    }
    if let Some(src) = v.get("source").cloned() {
        if let Ok(src) = serde_json::from_value::<AudioSource>(src) {
            s.source = (src != base.audio.source).then_some(src);
        }
    }
    if let Some(secs) = v.get("context_secs").and_then(Value::as_u64) {
        let secs = secs as u32;
        s.context_secs = (secs != base.llm.context_secs).then_some(secs);
    }
    if let Some(b) = v.get("screenshot").and_then(Value::as_bool) {
        s.screenshot = (b != base.llm.screenshot).then_some(b);
    }
    if let Some(b) = v.get("remember").and_then(Value::as_bool) {
        s.remember = (b != base.llm.remember).then_some(b);
    }
    if let Some(b) = v.get("save_sessions").and_then(Value::as_bool) {
        s.save_sessions = (b != base.session.save).then_some(b);
    }
    if let Some(b) = v.get("record_sound").and_then(Value::as_bool) {
        s.record_sound = (b != base.session.sound).then_some(b);
    }

    s.save(path)?;
    Ok(s)
}
