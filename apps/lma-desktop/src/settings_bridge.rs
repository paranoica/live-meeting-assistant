use std::path::Path;

use lma_core::config::{
    AnswerFormat, AnswerLanguage, AnswerTone, AudioSource, CARD_MAX, CARD_MIN, Config, WaitFor,
};
use lma_core::page::Page;
use lma_core::qr::Qr;
use lma_core::settings::Settings;
use serde_json::{Value, json};

fn gpu_name() -> Option<String> {
    #[cfg(windows)]
    let smi = lma_platform::paths::system_dir()?.join("nvidia-smi.exe");
    #[cfg(not(windows))]
    let smi = "nvidia-smi";
    if let Ok(out) = lma_platform::process::no_window(&mut std::process::Command::new(smi))
        .args(["--query-gpu=name,memory.total", "--format=csv,noheader"])
        .output()
        && out.status.success()
    {
        let s = String::from_utf8_lossy(&out.stdout);
        if let Some(t) = s.lines().next().map(str::trim).filter(|t| !t.is_empty()) {
            let mut parts = t.splitn(2, ',').map(str::trim);
            let name = parts.next().unwrap_or(t);
            let mem = parts
                .next()
                .and_then(|m| m.trim_end_matches("MiB").trim().parse::<f64>().ok())
                .map(|mib| format!(" · {:.0} GB", mib / 1024.0))
                .unwrap_or_default();
            return Some(format!("{name}{mem}"));
        }
    }
    #[cfg(target_os = "linux")]
    if let Ok(out) = std::process::Command::new("lspci").output() {
        let s = String::from_utf8_lossy(&out.stdout);
        if let Some(name) = s
            .lines()
            .find(|l| l.contains("VGA") || l.contains("3D controller"))
            .and_then(|line| line.split(": ").nth(1))
        {
            return Some(name.trim().to_owned());
        }
    }
    None
}

fn system_info() -> &'static Value {
    static SYS: std::sync::OnceLock<Value> = std::sync::OnceLock::new();
    SYS.get_or_init(|| {
        let line = |file: &str, key: &str| {
            std::fs::read_to_string(file).ok().and_then(|s| {
                s.lines().find_map(|l| {
                    l.strip_prefix(key).map(|v| {
                        v.trim().trim_start_matches(['=', ':']).trim().trim_matches('"').to_owned()
                    })
                })
            })
        };
        let os = line("/etc/os-release", "PRETTY_NAME")
            .unwrap_or_else(|| std::env::consts::OS.to_owned());
        let cores = std::thread::available_parallelism().map_or(0, |n| n.get());
        let cpu = match line("/proc/cpuinfo", "model name") {
            Some(m) => format!("{m} · {cores} cores"),
            None => format!("{cores} cores"),
        };
        let ram = line("/proc/meminfo", "MemTotal")
            .and_then(|v| v.trim_end_matches("kB").trim().parse::<u64>().ok())
            .map(|kb| format!("{:.0} GB", kb as f64 / 1024.0 / 1024.0));
        let session = std::env::var("XDG_SESSION_TYPE").unwrap_or_default();
        json!({
            "os": os,
            "cpu": cpu,
            "ram": ram,
            "gpu": gpu_name(),
            "version": env!("CARGO_PKG_VERSION"),
            "session": session,
        })
    })
}

fn doc_status(profile: Option<&str>, doc: lma_core::context::Doc) -> Value {
    let dir = lma_core::context::dir_for(profile.unwrap_or(""));
    match lma_core::context::status(&dir, doc) {
        Some((name, chars)) => json!({ "name": name, "chars": chars }),
        None => Value::Null,
    }
}

pub fn sessions_root() -> std::path::PathBuf {
    Config::data_dir().join("sessions")
}

fn humanize_name(name: &str) -> String {
    match name.split_once('_') {
        Some((d, t)) => format!("{d} {}", t.split('-').take(2).collect::<Vec<_>>().join(":")),
        None => name.to_owned(),
    }
}

fn human_size(b: u64) -> String {
    if b >= 1 << 20 {
        format!("{:.1} MB", b as f64 / (1u64 << 20) as f64)
    } else if b >= 1 << 10 {
        format!("{} KB", b / 1024)
    } else {
        format!("{b} B")
    }
}

pub fn sessions_payload() -> String {
    Value::Array(sessions_json()).to_string()
}

fn sessions_json() -> Vec<Value> {
    lma_core::session::list(&sessions_root())
        .into_iter()
        .take(50)
        .map(|p| {
            let t = p.first.trim_start_matches('#').trim();
            let title = if t.is_empty() { p.name.clone() } else { t.to_owned() };
            json!({
                "name": p.name,
                "title": title,
                "date": humanize_name(&p.name),
                "size": human_size(p.bytes),
                "sound": p.sound,
                "live": p.live,
            })
        })
        .collect()
}

pub fn setup_json() -> String {
    use lma_core::setup::{self, Need};
    let dir = setup::models_dir();
    let models: Vec<Value> = setup::MODELS
        .iter()
        .map(|m| {
            json!({
                "name": m.name,
                "ru": m.what_ru,
                "en": m.what_en,
                "bytes": m.bytes,
                "required": m.need == Need::Required,
                "installed": setup::installed(&dir, m),
            })
        })
        .collect();
    let checks: Vec<Value> = setup::checks()
        .into_iter()
        .map(|c| json!({ "ru": c.ru, "en": c.en, "ok": c.ok }))
        .collect();
    #[cfg(target_os = "macos")]
    let granted = lma_platform::screen::allowed();
    #[cfg(not(target_os = "macos"))]
    let granted = false;
    json!({ "models": models, "checks": checks, "grant": !cfg!(windows), "granted": granted })
        .to_string()
}

pub fn local_json(cfg: &Config, status: Option<&lma_core::local::Status>) -> String {
    use lma_core::local;
    let Some(p) = cfg.llm.providers.iter().find(|p| local::is_ollama(p)) else {
        return json!({ "configured": false }).to_string();
    };
    let empty = local::Status::default();
    let st = status.unwrap_or(&empty);
    let mut names: Vec<String> = local::CATALOG.iter().map(|k| k.name.to_owned()).collect();
    for n in &st.installed {
        if local::known(n).is_none() {
            names.push(n.clone());
        }
    }
    if let Some((pulling, _)) = &st.pulling
        && !names.iter().any(|n| n == pulling)
    {
        names.push(pulling.clone());
    }
    let models: Vec<Value> = names
        .iter()
        .map(|n| {
            let k = local::known(n);
            json!({
                "name": n,
                "installed": st.installed.iter().any(|i| i == n),
                "current": *n == p.model,
                "size_gb": k.map(|k| k.size_gb),
                "quality": k.map(|k| k.quality),
                "vision": k.is_some_and(|k| k.images) || st.sees.iter().any(|s| s == n),
                "thinking": st.thinks.iter().any(|s| s == n),
            })
        })
        .collect();
    json!({
        "configured": true,
        "provider": p.name,
        "model": p.model,
        "images": p.images,
        "think_on_solve": p.think_on_solve,
        "up": st.up,
        "error": st.error,
        "pulling": st.pulling.as_ref().map(|(n, d)| json!({ "name": n, "pct": (d * 100.0).round() })),
        "models": models,
    })
    .to_string()
}

fn js_safe(json: String) -> String {
    if json.contains('\u{2028}') || json.contains('\u{2029}') {
        json.replace('\u{2028}', "\\u2028").replace('\u{2029}', "\\u2029")
    } else {
        json
    }
}

pub fn bench_progress_json(name: &str, done: usize, total: usize) -> String {
    js_safe(json!({ "name": name, "done": done, "total": total }).to_string())
}

pub fn bench_result_json(
    name: &str,
    result: &anyhow::Result<lma_core::app::llm_bench::Report>,
) -> String {
    let v = match result {
        Ok(report) => json!({ "name": name, "report": report }),
        Err(e) => json!({ "name": name, "error": e.to_string() }),
    };
    js_safe(v.to_string())
}

pub fn page_json(page: &Page) -> String {
    let mut v = serde_json::to_value(page).unwrap_or_default();
    if let Some(qr) = page.url().and_then(Qr::new) {
        v["qr"] = json!({ "size": qr.size(), "path": qr.path() });
    }
    js_safe(v.to_string())
}

pub fn system_preview_json(base: &Config, path: &Path) -> String {
    let settings = Settings::load(path);
    let mut cfg = settings.merged(base).unwrap_or_else(|_| base.clone());
    cfg.llm.docs = lma_core::context::load_for(&cfg.llm.profile);
    js_safe(Value::String(cfg.llm.system_with(lma_core::config::DOC_CHARS, None)).to_string())
}

pub fn current_general_json(base: &Config, path: &Path) -> String {
    let settings = Settings::load(path);
    let mut cfg = settings.merged(base).unwrap_or_else(|_| base.clone());
    cfg.llm.docs = lma_core::context::load_for(&cfg.llm.profile);
    let v = json!({
        "profile": settings.profile,
        "profiles": settings.profiles.keys().collect::<Vec<_>>(),
        "language": cfg.overlay.language,
        "subtitle_lines": cfg.overlay.subtitle_lines,
        "overlay_x": cfg.overlay.pos_x,
        "overlay_y": cfg.overlay.pos_y,
        "overlay_width": cfg.overlay.width,
        "overlay_monitor": cfg.overlay.monitor,
        "source": cfg.audio.source,
        "context_secs": cfg.llm.context_secs,
        "hint_window_secs": cfg.llm.hint_window_secs,
        "hint_window_min_segments": cfg.llm.hint_window_min_segments,
        "screenshot": cfg.llm.screenshot,
        "screenshot_on_hint": cfg.llm.screenshot_on_hint,
        "max_screenshots": cfg.llm.max_screenshots,
        "rag": cfg.llm.rag,
        "embed_model": cfg.llm.embed_model,
        "remember": cfg.llm.remember,
        "fewer_effects": cfg.overlay.fewer_effects,
        "save_sessions": cfg.session.save,
        "record_sound": cfg.session.sound,
        "phone_page": settings.web(base).for_phone(),
        "engine": cfg.stt.engine,
        "show_drafts": cfg.stt.show_drafts,
        "speech_language": cfg.stt.language,
        "wait_for": cfg.llm.wait_for,
        "dictionaries": cfg.stt.dictionaries,
        "words": cfg.stt.words,
        "preset": cfg.llm.preset,
        "answer_language": cfg.llm.answer_language,
        "answer_format": cfg.llm.answer_format,
        "answer_tone": cfg.llm.answer_tone,
        "about": cfg.llm.about,
        "notes": cfg.llm.notes,
        "system_prompt": cfg.llm.system_prompt,
        "system_preview": cfg.llm.system_with(lma_core::config::DOC_CHARS, None),
        "docs": {
            "cv": doc_status(settings.profile.as_deref(), lma_core::context::Doc::Cv),
            "client": doc_status(settings.profile.as_deref(), lma_core::context::Doc::Client),
        },
        "order": cfg.llm.order,
        "hotkeys": lma_core::gnome_keys::accels(&cfg.hotkeys)
            .into_iter()
            .map(|(id, accel)| (id.to_owned(), Value::String(accel)))
            .collect::<serde_json::Map<String, Value>>(),
        "providers": cfg.llm.providers.iter().map(|p| json!({
            "name": p.name,
            "model": p.model,
            "env": p.api_key_env,
            "images": p.images,
            "enabled": p.enabled,
            "think_on_solve": p.think_on_solve,
            "deepseek": lma_core::llm::openai::is_deepseek(p),
            "think": lma_core::llm::think_switch(p),
            "think_models": lma_core::llm::THINK_MODELS
                .iter()
                .filter(|m| lma_core::llm::think_switch(&lma_core::llm::ProviderConfig {
                    model: (**m).to_owned(),
                    ..p.clone()
                }))
                .collect::<Vec<_>>(),
            "local": lma_core::local::is_ollama(p),
            "custom": settings.custom.iter().any(|c| c.name == p.name),
            "base_url": p.base_url,
            "has_key": lma_core::llm::resolve_key(p).ok().flatten().is_some(),
        })).collect::<Vec<Value>>(),
        "system": system_info(),
        "sessions": sessions_json(),
    });
    js_safe(v.to_string())
}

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
    if let Some(x) = v.get("overlay_x").and_then(Value::as_i64) {
        let x = x as i32;
        s.overlay_x = (x != base.overlay.pos_x).then_some(x);
    }
    if let Some(y) = v.get("overlay_y").and_then(Value::as_i64) {
        let y = y as i32;
        s.overlay_y = (y != base.overlay.pos_y).then_some(y);
    }
    if let Some(w) = v.get("overlay_width").and_then(Value::as_u64) {
        let w = (w as u32).clamp(CARD_MIN.0, CARD_MAX);
        s.overlay_width = (w != base.overlay.width).then_some(w);
    }
    if let Some(m) = v.get("overlay_monitor").and_then(Value::as_u64) {
        let m = m as u32;
        s.overlay_monitor = (m != base.overlay.monitor).then_some(m);
    }
    if let Some(src) = v.get("source").cloned()
        && let Ok(src) = serde_json::from_value::<AudioSource>(src)
    {
        s.source = (src != base.audio.source).then_some(src);
    }
    if let Some(secs) = v.get("context_secs").and_then(Value::as_u64) {
        let secs = secs as u32;
        s.context_secs = (secs != base.llm.context_secs).then_some(secs);
    }
    if let Some(secs) = v.get("hint_window_secs").and_then(Value::as_u64) {
        let secs = secs as u32;
        s.hint_window_secs = (secs != base.llm.hint_window_secs).then_some(secs);
    }
    if let Some(seg) = v.get("hint_window_min_segments").and_then(Value::as_u64) {
        let seg = seg as usize;
        s.hint_window_min_segments = (seg != base.llm.hint_window_min_segments).then_some(seg);
    }
    if let Some(b) = v.get("screenshot").and_then(Value::as_bool) {
        s.screenshot = (b != base.llm.screenshot).then_some(b);
    }
    if let Some(b) = v.get("screenshot_on_hint").and_then(Value::as_bool) {
        s.screenshot_on_hint = (b != base.llm.screenshot_on_hint).then_some(b);
    }
    if let Some(n) = v.get("max_screenshots").and_then(Value::as_u64) {
        let n = (n as usize).clamp(1, 10);
        s.max_screenshots = (n != base.llm.max_screenshots).then_some(n);
    }
    if let Some(b) = v.get("rag").and_then(Value::as_bool) {
        s.rag = (b != base.llm.rag).then_some(b);
    }
    if let Some(m) = v.get("embed_model").and_then(Value::as_str) {
        let m = m.trim();
        s.embed_model = (!m.is_empty() && m != base.llm.embed_model).then(|| m.to_owned());
    }
    if let Some(b) = v.get("remember").and_then(Value::as_bool) {
        s.remember = (b != base.llm.remember).then_some(b);
    }
    if let Some(b) = v.get("fewer_effects").and_then(Value::as_bool) {
        s.fewer_effects = (b != base.overlay.fewer_effects).then_some(b);
    }
    if let Some(b) = v.get("save_sessions").and_then(Value::as_bool) {
        s.save_sessions = (b != base.session.save).then_some(b);
    }
    if let Some(b) = v.get("record_sound").and_then(Value::as_bool) {
        s.record_sound = (b != base.session.sound).then_some(b);
    }
    if let Some(b) = v.get("phone_page").and_then(Value::as_bool) {
        s.phone_page = (b != base.web.for_phone()).then_some(b);
    }
    if let Some(e) = v.get("engine").and_then(Value::as_str) {
        s.engine = (e != base.stt.engine).then(|| e.to_owned());
    }
    if let Some(b) = v.get("show_drafts").and_then(Value::as_bool) {
        s.show_drafts = (b != base.stt.show_drafts).then_some(b);
    }
    if let Some(l) = v.get("speech_language").and_then(Value::as_str) {
        s.speech_language = (l != base.stt.language).then(|| l.to_owned());
    }
    if let Some(wf) = v.get("wait_for").cloned()
        && let Ok(wf) = serde_json::from_value::<WaitFor>(wf)
    {
        s.wait_for = (wf != base.llm.wait_for).then_some(wf);
    }
    if let Some(arr) = v.get("dictionaries").and_then(Value::as_array) {
        let d: Vec<String> = arr.iter().filter_map(|x| x.as_str().map(str::to_owned)).collect();
        s.dictionaries = (d != base.stt.dictionaries).then_some(d);
    }
    if let Some(w) = v.get("words").and_then(Value::as_str) {
        s.words = (w != base.stt.words).then(|| w.to_owned());
    }
    if let Some(p) = v.get("preset").and_then(Value::as_str) {
        s.answers_mut().preset = (p != base.llm.preset).then(|| p.to_owned());
    }
    if let Some(al) = v.get("answer_language").and_then(Value::as_str)
        && let Ok(al) = serde_json::from_value::<AnswerLanguage>(Value::String(al.to_owned()))
    {
        s.answers_mut().answer_language = (al != base.llm.answer_language).then_some(al);
    }
    if let Some(af) = v.get("answer_format").and_then(Value::as_str)
        && let Ok(af) = serde_json::from_value::<AnswerFormat>(Value::String(af.to_owned()))
    {
        s.answers_mut().answer_format = (af != base.llm.answer_format).then_some(af);
    }
    if let Some(at) = v.get("answer_tone").and_then(Value::as_str)
        && let Ok(at) = serde_json::from_value::<AnswerTone>(Value::String(at.to_owned()))
    {
        s.answers_mut().answer_tone = (at != base.llm.answer_tone).then_some(at);
    }
    if let Some(a) = v.get("about").and_then(Value::as_str) {
        s.answers_mut().about = (a != base.llm.about).then(|| a.to_owned());
    }
    if let Some(n) = v.get("notes").and_then(Value::as_str) {
        s.answers_mut().notes = (n != base.llm.notes).then(|| n.to_owned());
    }
    if let Some(sp) = v.get("system_prompt").and_then(Value::as_str) {
        s.answers_mut().system_prompt = (sp != base.llm.system_prompt).then(|| sp.to_owned());
    }
    if let Some(models) = v.get("models").and_then(Value::as_object) {
        for (name, mv) in models {
            let Some(m) = mv.as_str() else { continue };
            let base_model =
                base.llm.providers.iter().find(|p| &p.name == name).map(|p| p.model.as_str());
            if base_model == Some(m) {
                s.models.remove(name);
            } else {
                s.models.insert(name.clone(), m.to_owned());
            }
        }
    }
    if let Some(imgs) = v.get("images").and_then(Value::as_object) {
        for (name, iv) in imgs {
            let Some(on) = iv.as_bool() else { continue };
            let base_img = base.llm.providers.iter().find(|p| &p.name == name).map(|p| p.images);
            if base_img == Some(on) {
                s.images.remove(name);
            } else {
                s.images.insert(name.clone(), on);
            }
        }
    }
    if let Some(think) = v.get("think_on_solve").and_then(Value::as_object) {
        for (name, tv) in think {
            let Some(on) = tv.as_bool() else { continue };
            let base_on =
                base.llm.providers.iter().find(|p| &p.name == name).map(|p| p.think_on_solve);
            if base_on == Some(on) {
                s.think_on_solve.remove(name);
            } else {
                s.think_on_solve.insert(name.clone(), on);
            }
        }
    }
    if let Some(en) = v.get("enabled").and_then(Value::as_object) {
        for (name, ev) in en {
            let Some(on) = ev.as_bool() else { continue };
            let base_en = base.llm.providers.iter().find(|p| &p.name == name).map(|p| p.enabled);
            if base_en == Some(on) {
                s.enabled.remove(name);
            } else {
                s.enabled.insert(name.clone(), on);
            }
        }
    }
    if let Some(ord) = v.get("order").and_then(Value::as_array) {
        let o: Vec<String> = ord.iter().filter_map(|x| x.as_str().map(str::to_owned)).collect();
        s.order = (!o.is_empty() && o != base.llm.order).then_some(o);
    }

    s.save(path)?;
    Ok(s)
}

pub fn save_geom(base: &Config, path: &Path, x: i32, y: i32, w: u32) -> anyhow::Result<Settings> {
    let w = w.clamp(CARD_MIN.0, CARD_MAX);
    let mut s = Settings::load(path);
    s.overlay_x = (x != base.overlay.pos_x).then_some(x);
    s.overlay_y = (y != base.overlay.pos_y).then_some(y);
    s.overlay_width = (w != base.overlay.width).then_some(w);
    s.save(path)?;
    Ok(s)
}

pub fn save_monitor(base: &Config, path: &Path, monitor: u32) -> anyhow::Result<Settings> {
    let mut s = Settings::load(path);
    s.overlay_monitor = (monitor != base.overlay.monitor).then_some(monitor);
    s.save(path)?;
    Ok(s)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tmp(name: &str) -> std::path::PathBuf {
        std::env::temp_dir()
            .join(format!("lma-bridge-{}-{name}", std::process::id()))
            .join("settings.toml")
    }

    #[test]
    fn save_monitor_stores_delta_and_drops_default() {
        let base = Config::default();
        let path = tmp("monitor");
        let s = save_monitor(&base, &path, 1).unwrap();
        assert_eq!(s.overlay_monitor, Some(1));
        assert_eq!(s.merged(&base).unwrap().overlay.monitor, 1);
        let s2 = save_monitor(&base, &path, base.overlay.monitor).unwrap();
        assert_eq!(s2.overlay_monitor, None);
    }

    #[test]
    fn save_geom_stores_deltas_clamps_width_and_drops_defaults() {
        let base = Config::default();
        let path = tmp("geom");

        let s = save_geom(&base, &path, 120, 40, 9000).unwrap();
        assert_eq!(s.overlay_x, Some(120));
        assert_eq!(s.overlay_y, Some(40));
        assert_eq!(s.overlay_width, Some(CARD_MAX));
        let cfg = s.merged(&base).unwrap();
        assert_eq!((cfg.overlay.pos_x, cfg.overlay.pos_y, cfg.overlay.width), (120, 40, CARD_MAX));

        let s2 =
            save_geom(&base, &path, base.overlay.pos_x, base.overlay.pos_y, base.overlay.width)
                .unwrap();
        assert_eq!(s2.overlay_x, None);
        assert_eq!(s2.overlay_y, None);
        assert_eq!(s2.overlay_width, None);

        let s3 = save_geom(&base, &path, -1, 14, 10).unwrap();
        assert_eq!(s3.overlay_width, Some(CARD_MIN.0));
    }

    #[test]
    fn speech_fields_round_trip_and_only_changes_are_stored() {
        let base = Config::default();
        let path = tmp("speech");
        let page = json!({
            "engine": "parakeet",
            "show_drafts": !base.stt.show_drafts,
            "speech_language": "ru",
            "wait_for": "speculate",
            "dictionaries": ["it", "med"],
            "words": "LMA, Иванов",
        })
        .to_string();
        let s = save_general(&base, &path, &page).unwrap();
        assert_eq!(s.engine.as_deref(), Some("parakeet"));
        assert_eq!(s.show_drafts, Some(!base.stt.show_drafts));
        assert_eq!(s.speech_language.as_deref(), Some("ru"));
        assert_eq!(s.wait_for, Some(WaitFor::Speculate));
        assert_eq!(s.dictionaries, Some(vec!["it".to_owned(), "med".to_owned()]));
        assert_eq!(s.words.as_deref(), Some("LMA, Иванов"));

        let same = json!({ "engine": base.stt.engine, "words": base.stt.words }).to_string();
        let s2 = save_general(&base, &path, &same).unwrap();
        assert_eq!(
            (s2.engine, s2.words),
            (None, None),
            "a value equal to the config is not an override"
        );
        let _ = std::fs::remove_dir_all(path.parent().unwrap());
    }

    #[test]
    fn answers_fields_round_trip_and_defaults_are_not_stored() {
        let base = Config::default();
        let path = tmp("answers");
        let page = json!({ "preset": "sales", "answer_language": "ru", "answer_format": "detailed", "answer_tone": "assertive", "about": "Go backend, 5 years", "notes": "Incident 03.12: fixed" })
            .to_string();
        let s = save_general(&base, &path, &page).unwrap();
        assert_eq!(s.answers.preset.as_deref(), Some("sales"));
        assert_eq!(s.answers.answer_language, Some(AnswerLanguage::Ru));
        assert_eq!(s.answers.answer_format, Some(AnswerFormat::Detailed));
        assert_eq!(s.answers.answer_tone, Some(AnswerTone::Assertive));
        assert_eq!(s.answers.about.as_deref(), Some("Go backend, 5 years"));
        assert_eq!(s.answers.notes.as_deref(), Some("Incident 03.12: fixed"));

        let same = json!({ "preset": base.llm.preset, "answer_format": "brief", "answer_tone": "neutral", "notes": base.llm.notes })
            .to_string();
        let s2 = save_general(&base, &path, &same).unwrap();
        assert_eq!(
            (s2.answers.preset, s2.answers.answer_format, s2.answers.answer_tone, s2.answers.notes),
            (None, None, None, None)
        );
        let _ = std::fs::remove_dir_all(path.parent().unwrap());
    }

    fn prov(name: &str, model: &str) -> lma_core::llm::ProviderConfig {
        serde_json::from_value(json!({ "name": name, "kind": "openai", "model": model })).unwrap()
    }

    #[test]
    fn provider_models_and_order_round_trip() {
        let mut base = Config::default();
        base.llm.providers = vec![prov("claude", "opus"), prov("ollama", "gemma")];
        base.llm.order = vec!["claude".into(), "ollama".into()];
        let path = tmp("models");
        let page =
            json!({ "models": { "claude": "sonnet" }, "order": ["ollama", "claude"] }).to_string();
        let s = save_general(&base, &path, &page).unwrap();
        assert_eq!(s.models.get("claude").map(String::as_str), Some("sonnet"));
        assert_eq!(s.order, Some(vec!["ollama".to_owned(), "claude".to_owned()]));

        let same = json!({ "models": { "claude": "opus" } }).to_string();
        let s2 = save_general(&base, &path, &same).unwrap();
        assert_eq!(s2.models.get("claude"), None, "a model equal to the config is not an override");
        let _ = std::fs::remove_dir_all(path.parent().unwrap());
    }

    #[test]
    fn bench_payloads_carry_what_the_page_reads() {
        let p: Value = serde_json::from_str(&bench_progress_json("deepseek", 3, 7)).unwrap();
        assert_eq!(p, json!({ "name": "deepseek", "done": 3, "total": 7 }));

        let report = lma_core::app::llm_bench::Report {
            provider: "deepseek".into(),
            model: "deepseek-flash".into(),
            cases: 7,
            answered: 6,
            first_ms: Some(400),
            total_ms: Some(1300),
            passed: 20,
            checks: 22,
            failed: vec!["java: \u{2028}x".into()],
        };
        let raw = bench_result_json("deepseek", &Ok(report));
        assert!(!raw.contains('\u{2028}'), "line separators are escaped for evaluate_script");
        let r: Value = serde_json::from_str(&raw).unwrap();
        assert_eq!(r["name"], "deepseek");
        assert_eq!(r["report"]["first_ms"], 400);
        assert_eq!(r["report"]["answered"], 6);
        assert_eq!(r["report"]["model"], "deepseek-flash");
        assert_eq!(r["report"]["failed"][0], "java: \u{2028}x");
        assert!(r.get("error").is_none());

        let e: Value =
            serde_json::from_str(&bench_result_json("x", &Err(anyhow::anyhow!("no key")))).unwrap();
        assert_eq!(e, json!({ "name": "x", "error": "no key" }));
    }

    #[test]
    fn thinking_on_solve_round_trips_applies_and_defaults_off() {
        let mut base = Config::default();
        base.llm.providers = vec![prov("deepseek", "deepseek-flash"), prov("claude", "opus")];
        assert!(!base.llm.providers[0].think_on_solve, "thinking starts off");
        let path = tmp("think");
        let page = json!({ "think_on_solve": { "deepseek": true, "claude": false } }).to_string();
        let s = save_general(&base, &path, &page).unwrap();
        assert_eq!(s.think_on_solve.get("deepseek"), Some(&true));
        assert_eq!(
            s.think_on_solve.get("claude"),
            None,
            "a value equal to the config is not stored"
        );
        let mut cfg = base.clone();
        s.apply(&mut cfg);
        assert!(cfg.llm.providers[0].think_on_solve);
        assert!(!cfg.llm.providers[1].think_on_solve);
        let v: Value = serde_json::from_str(&current_general_json(&base, &path)).unwrap();
        assert_eq!(v["providers"][0]["think_on_solve"], true, "the page reads the stored value");
        assert_eq!(v["providers"][0]["deepseek"], false, "no DeepSeek base url in this test");
        let off = json!({ "think_on_solve": { "deepseek": false } }).to_string();
        let s2 = save_general(&base, &path, &off).unwrap();
        assert_eq!(
            s2.think_on_solve.get("deepseek"),
            None,
            "turning it off again drops the override"
        );
        let _ = std::fs::remove_dir_all(path.parent().unwrap());
    }

    #[test]
    fn provider_images_flag_round_trips_and_applies() {
        let mut base = Config::default();
        base.llm.providers = vec![prov("claude", "opus"), prov("gemini", "2.5")];
        let def = base.llm.providers[0].images;
        let path = tmp("images");
        let page = json!({ "images": { "claude": !def, "gemini": def } }).to_string();
        let s = save_general(&base, &path, &page).unwrap();
        assert_eq!(s.images.get("claude"), Some(&!def), "a changed flag is stored");
        assert_eq!(s.images.get("gemini"), None, "a flag equal to the config is not stored");
        let mut cfg = base.clone();
        s.apply(&mut cfg);
        assert_eq!(cfg.llm.providers[0].images, !def, "apply flips the provider's images flag");
        assert_eq!(cfg.llm.providers[1].images, def, "the untouched provider keeps its flag");
        let _ = std::fs::remove_dir_all(path.parent().unwrap());
    }

    #[test]
    fn provider_enabled_flag_round_trips_and_applies() {
        let mut base = Config::default();
        base.llm.providers = vec![prov("claude", "opus"), prov("gemini", "2.5")];
        let on = base.llm.providers[0].enabled;
        let path = tmp("enabled");
        let page = json!({ "enabled": { "claude": !on, "gemini": on } }).to_string();
        let s = save_general(&base, &path, &page).unwrap();
        assert_eq!(s.enabled.get("claude"), Some(&!on), "a changed flag is stored");
        assert_eq!(s.enabled.get("gemini"), None, "a flag equal to the config is not stored");
        let mut cfg = base.clone();
        s.apply(&mut cfg);
        assert_eq!(cfg.llm.providers[0].enabled, !on, "apply flips the provider's enabled flag");
        assert_eq!(cfg.llm.providers[1].enabled, on, "the untouched provider keeps its flag");
        let _ = std::fs::remove_dir_all(path.parent().unwrap());
    }

    #[test]
    fn local_json_merges_the_catalog_with_the_installed_snapshot() {
        use lma_core::local;
        let mut base = Config::default();
        let ollama: lma_core::llm::ProviderConfig = serde_json::from_value(json!({
            "name": "ollama", "kind": "openai", "model": "gemma3:4b",
            "base_url": "http://localhost:11434/v1"
        }))
        .unwrap();
        base.llm.providers = vec![prov("claude", "opus"), ollama];
        let st = local::Status {
            up: Some(true),
            installed: vec!["gemma3:4b".into()],
            pulling: None,
            error: None,
            sees: vec!["gemma3:4b".into()],
            thinks: vec!["qwen3:4b".into()],
        };
        let v: Value = serde_json::from_str(&local_json(&base, Some(&st))).unwrap();
        assert_eq!(v["configured"], true);
        assert_eq!(v["up"], true);
        assert_eq!(v["provider"], "ollama");
        let models = v["models"].as_array().unwrap();
        assert_eq!(models.len(), local::CATALOG.len());
        let gemma = models.iter().find(|m| m["name"] == "gemma3:4b").unwrap();
        assert_eq!(gemma["installed"], true);
        assert_eq!(gemma["current"], true);
        assert_eq!(gemma["vision"], true);
        assert_eq!(gemma["thinking"], false, "gemma3 declares no thinking");
        assert!(gemma["size_gb"].is_number());
        assert_eq!(v["images"], true, "the local provider's own screenshot flag, on by default");
        assert_eq!(v["think_on_solve"], false);
        let other = models.iter().find(|m| m["name"] == "qwen2.5:3b").unwrap();
        assert_eq!(
            other["installed"], false,
            "a catalog model that is not pulled reads as missing"
        );

        let mut no_local = Config::default();
        no_local.llm.providers = vec![prov("claude", "opus")];
        let v2: Value = serde_json::from_str(&local_json(&no_local, None)).unwrap();
        assert_eq!(v2["configured"], false);

        let pulling = local::Status {
            up: Some(true),
            installed: vec![],
            pulling: Some(("qwen3:8b".into(), 0.4)),
            error: None,
            sees: vec![],
            thinks: vec!["qwen3:8b".into()],
        };
        let v3: Value = serde_json::from_str(&local_json(&base, Some(&pulling))).unwrap();
        let row = v3["models"].as_array().unwrap().iter().find(|m| m["name"] == "qwen3:8b");
        assert!(row.is_some(), "the pulling custom tag shows up");
        assert_eq!(row.unwrap()["installed"], false);
        assert_eq!(row.unwrap()["thinking"], true);
    }

    #[test]
    fn current_json_previews_the_assembled_system_prompt() {
        let base = Config::default();
        let path = tmp("preview");
        let mut s = Settings::default();
        s.profiles.insert(
            "P".into(),
            lma_core::settings::Answers {
                system_prompt: Some("CUSTOM PROMPT LINE".into()),
                about: Some("Dmitry builds voice agents".into()),
                ..Default::default()
            },
        );
        s.profile = Some("P".into());
        s.save(&path).unwrap();
        let v: Value = serde_json::from_str(&current_general_json(&base, &path)).unwrap();
        let prev = v["system_preview"].as_str().expect("system_preview present");
        assert!(
            prev.starts_with("CUSTOM PROMPT LINE"),
            "preview starts with the custom prompt: {prev}"
        );
        assert!(
            prev.contains("Dmitry builds voice agents"),
            "the about text is in the preview: {prev}"
        );
        let _ = std::fs::remove_dir_all(path.parent().unwrap());
    }

    #[test]
    fn preview_json_escapes_line_separators_for_evaluate_script() {
        let base = Config::default();
        let path = tmp("lsep");
        let mut s = Settings::default();
        s.profiles.insert(
            "P".into(),
            lma_core::settings::Answers {
                system_prompt: Some("LINE\u{2028}SEP\u{2029}END".into()),
                ..Default::default()
            },
        );
        s.profile = Some("P".into());
        s.save(&path).unwrap();
        let prev = system_preview_json(&base, &path);
        assert!(
            !prev.contains('\u{2028}') && !prev.contains('\u{2029}'),
            "raw line separators would break evaluate_script: {prev:?}"
        );
        assert!(
            prev.contains("\\u2028") && prev.contains("\\u2029"),
            "separators are escaped: {prev}"
        );
        let gj = current_general_json(&base, &path);
        assert!(
            !gj.contains('\u{2028}') && !gj.contains('\u{2029}'),
            "the general payload escapes separators too"
        );
        let _ = std::fs::remove_dir_all(path.parent().unwrap());
    }

    #[test]
    fn current_json_lists_the_configured_providers() {
        let mut base = Config::default();
        base.llm.providers = vec![prov("claude", "opus")];
        let v: Value = serde_json::from_str(&current_general_json(&base, &tmp("prov"))).unwrap();
        let ps = v["providers"].as_array().unwrap();
        assert_eq!(ps.len(), 1);
        assert_eq!(ps[0]["name"], "claude");
        assert_eq!(ps[0]["model"], "opus");
        assert_eq!(ps[0]["has_key"], false);
    }

    #[test]
    fn save_general_stores_changed_general_fields_and_drops_unchanged_ones() {
        let base = Config::default();
        let path = tmp("general");
        let other_lang = if base.overlay.language == "ru" { "en" } else { "ru" };
        let flip_src = if base.audio.source == AudioSource::Mic {
            AudioSource::System
        } else {
            AudioSource::Mic
        };
        let page = json!({
            "language": other_lang,
            "subtitle_lines": base.overlay.subtitle_lines + 1,
            "source": serde_json::to_value(flip_src).unwrap(),
            "context_secs": base.llm.context_secs + 15,
            "hint_window_secs": base.llm.hint_window_secs + 60,
            "hint_window_min_segments": base.llm.hint_window_min_segments + 1,
            "screenshot": !base.llm.screenshot,
            "screenshot_on_hint": !base.llm.screenshot_on_hint,
            "max_screenshots": base.llm.max_screenshots + 1,
            "rag": !base.llm.rag,
            "embed_model": "mxbai-embed-large",
            "remember": !base.llm.remember,
            "fewer_effects": !base.overlay.fewer_effects,
            "save_sessions": !base.session.save,
            "record_sound": !base.session.sound,
            "phone_page": !base.web.for_phone(),
        })
        .to_string();
        let s = save_general(&base, &path, &page).unwrap();
        assert_eq!(s.language.as_deref(), Some(other_lang));
        assert_eq!(s.subtitle_lines, Some(base.overlay.subtitle_lines + 1));
        assert_eq!(s.source, Some(flip_src));
        assert_eq!(s.context_secs, Some(base.llm.context_secs + 15));
        assert_eq!(s.hint_window_secs, Some(base.llm.hint_window_secs + 60));
        assert_eq!(s.hint_window_min_segments, Some(base.llm.hint_window_min_segments + 1));
        assert_eq!(s.screenshot, Some(!base.llm.screenshot));
        assert_eq!(s.screenshot_on_hint, Some(!base.llm.screenshot_on_hint));
        assert_eq!(s.max_screenshots, Some(base.llm.max_screenshots + 1));
        assert_eq!(s.rag, Some(!base.llm.rag));
        assert_eq!(s.embed_model.as_deref(), Some("mxbai-embed-large"));
        assert_eq!(s.remember, Some(!base.llm.remember));
        assert_eq!(s.fewer_effects, Some(!base.overlay.fewer_effects));
        assert_eq!(s.save_sessions, Some(!base.session.save));
        assert_eq!(s.record_sound, Some(!base.session.sound));
        assert_eq!(s.phone_page, Some(!base.web.for_phone()));
        assert!(s.merged(&base).unwrap().web.for_phone(), "the switch opens it to the network");

        let same = json!({
            "language": base.overlay.language,
            "subtitle_lines": base.overlay.subtitle_lines,
            "source": serde_json::to_value(base.audio.source).unwrap(),
            "context_secs": base.llm.context_secs,
            "hint_window_secs": base.llm.hint_window_secs,
            "hint_window_min_segments": base.llm.hint_window_min_segments,
            "screenshot": base.llm.screenshot,
            "screenshot_on_hint": base.llm.screenshot_on_hint,
            "max_screenshots": base.llm.max_screenshots,
            "rag": base.llm.rag,
            "embed_model": base.llm.embed_model,
            "remember": base.llm.remember,
            "fewer_effects": base.overlay.fewer_effects,
            "save_sessions": base.session.save,
            "record_sound": base.session.sound,
            "phone_page": base.web.for_phone(),
        })
        .to_string();
        let s2 = save_general(&base, &path, &same).unwrap();
        assert_eq!(s2, Settings::default(), "nothing equal to the config is stored");
        let _ = std::fs::remove_dir_all(path.parent().unwrap());
    }

    #[test]
    fn the_page_state_carries_a_code_only_with_a_link() {
        let url = "https://192.168.0.7:47615/?t=abc".to_owned();
        let on = Page::On { url: url.clone(), fingerprint: Some("AB:CD".into()) };
        let v: Value = serde_json::from_str(&page_json(&on)).unwrap();
        assert_eq!((&v["state"], &v["url"]), (&json!("on"), &json!(url)));
        assert_eq!(v["fingerprint"], "AB:CD");
        assert_eq!(v["qr"]["size"], 29);
        assert!(v["qr"]["path"].as_str().unwrap().starts_with("M0 0h1v1h-1z"));
        for (page, state) in [(Page::Off, "off"), (Page::Offline, "offline")] {
            let v: Value = serde_json::from_str(&page_json(&page)).unwrap();
            assert_eq!(v, json!({ "state": state }));
        }
    }

    fn ui_bound_keys(html: &str) -> Vec<String> {
        let mut keys = Vec::new();
        for attr in ["data-set=\"", "data-range=\"", "data-sel=\""] {
            let mut rest = html;
            while let Some(i) = rest.find(attr) {
                rest = &rest[i + attr.len()..];
                if let Some(end) = rest.find('"') {
                    keys.push(rest[..end].to_owned());
                    rest = &rest[end + 1..];
                }
            }
        }
        keys.sort();
        keys.dedup();
        keys
    }

    #[test]
    fn the_phone_switch_shows_the_truth_when_other_settings_do_not_fit_the_config() {
        let mut base = Config::default();
        base.llm.providers = vec![prov("claude", "opus")];
        let path = tmp("phone-unmerged");
        for on in [true, false] {
            let s = Settings {
                order: Some(vec!["gone".into()]),
                phone_page: Some(on),
                ..Settings::default()
            };
            assert!(s.merged(&base).is_err());
            s.save(&path).unwrap();
            let v: Value = serde_json::from_str(&current_general_json(&base, &path)).unwrap();
            assert_eq!(v["phone_page"], on);
        }
        let _ = std::fs::remove_dir_all(path.parent().unwrap());
    }

    #[test]
    fn current_general_json_carries_every_key_the_ui_reads() {
        let mut base = Config::default();
        base.llm.providers = vec![prov("claude", "opus")];
        let v: Value =
            serde_json::from_str(&current_general_json(&base, &tmp("contract"))).unwrap();

        let html = include_str!(concat!(env!("CARGO_MANIFEST_DIR"), "/ui/settings.html"));
        let bound = ui_bound_keys(html);
        assert!(
            bound.len() >= 15,
            "settings.html parsed to only {} bound keys; the path or the parser is wrong",
            bound.len()
        );
        for key in &bound {
            assert!(
                v.get(key).is_some(),
                "a settings control binds `{key}`, but current_general_json never emits it, so the \
                 UI shows a default and saves nothing (the bug screenshot_on_hint once had)"
            );
        }
        for key in [
            "language",
            "about",
            "system_prompt",
            "order",
            "hotkeys",
            "providers",
            "docs",
            "system",
            "sessions",
            "profile",
            "profiles",
        ] {
            assert!(v.get(key).is_some(), "the load payload is missing `{key}`");
        }
        assert!(v["hotkeys"]["ask"].is_string(), "hotkeys carry a per-action accel");
        assert!(v["providers"][0]["images"].is_boolean(), "a provider carries its images flag");
        assert_eq!(v["providers"][0]["think"], false, "a made-up model cannot switch thinking");
        assert!(v["providers"][0]["think_models"].is_array());
    }

    #[test]
    fn each_provider_lists_the_models_its_own_settings_can_switch() {
        let mut base = Config::default();
        let p = |v: Value| -> lma_core::llm::ProviderConfig { serde_json::from_value(v).unwrap() };
        let sonnet = |name: &str, effort: &str| {
            p(
                json!({ "name": name, "kind": "anthropic", "model": "claude-sonnet-5-5", "effort": effort }),
            )
        };
        let max = sonnet("claude-max", "max");
        let proxied = p(json!({ "name": "proxy", "kind": "openai", "model": "gpt-6-luna",
            "base_url": "https://openrouter.ai/api/v1" }));
        let openai = p(json!({ "name": "openai", "kind": "openai", "model": "gpt-6.2-sol" }));
        base.llm.providers = vec![sonnet("claude", "low"), max, proxied, openai];
        let v: Value =
            serde_json::from_str(&current_general_json(&base, &tmp("think-models"))).unwrap();
        let list = |i: usize| -> Vec<String> {
            v["providers"][i]["think_models"]
                .as_array()
                .unwrap()
                .iter()
                .map(|m| m.as_str().unwrap().to_owned())
                .collect()
        };
        assert_eq!(list(0), ["claude-haiku-5-5", "claude-sonnet-5-5"]);
        assert_eq!(v["providers"][0]["think"], true);
        assert!(list(1).is_empty(), "max effort cannot lower thinking");
        assert_eq!(v["providers"][1]["think"], false);
        assert!(list(2).is_empty(), "a proxy is not api.openai.com");
        assert_eq!(list(3), ["gpt-6.1-terra", "gpt-6-luna"]);
        assert!(v["docs"].get("cv").is_some() && v["docs"].get("client").is_some());
        assert!(v["system"]["version"].is_string());
    }

    #[test]
    fn human_size_crosses_the_unit_boundaries() {
        assert_eq!(human_size(0), "0 B");
        assert_eq!(human_size(1023), "1023 B");
        assert_eq!(human_size(1024), "1 KB");
        assert_eq!(human_size((1 << 20) - 1), "1023 KB");
        assert_eq!(human_size(1 << 20), "1.0 MB");
        assert_eq!(human_size(3 << 20), "3.0 MB");
    }

    #[test]
    fn current_json_carries_the_effective_speech_config() {
        let base = Config::default();
        let v: Value = serde_json::from_str(&current_general_json(&base, &tmp("cur"))).unwrap();
        assert_eq!(v["engine"], base.stt.engine);
        assert_eq!(v["speech_language"], base.stt.language);
        assert_eq!(v["show_drafts"], base.stt.show_drafts);
        assert_eq!(v["wait_for"], "final");
    }

    #[test]
    fn setup_json_lists_every_model_with_the_fields_the_ui_reads() {
        let v: Value = serde_json::from_str(&setup_json()).unwrap();
        let models = v["models"].as_array().expect("models array");
        assert_eq!(models.len(), lma_core::setup::MODELS.len());
        for m in models {
            assert!(m["name"].is_string());
            assert!(m["bytes"].is_u64());
            assert!(m["installed"].is_boolean());
            assert!(m["required"].is_boolean());
            assert!(m["ru"].is_string() && m["en"].is_string());
        }
        let required = models.iter().filter(|m| m["required"] == true).count();
        let want = lma_core::setup::MODELS
            .iter()
            .filter(|m| m.need == lma_core::setup::Need::Required)
            .count();
        assert_eq!(required, want);
        assert!(v["checks"].as_array().is_some_and(|c| !c.is_empty()));
        assert_eq!(v["grant"], !cfg!(windows), "Windows has no screenshot grant");
        assert!(v["granted"].is_boolean());
    }
}
