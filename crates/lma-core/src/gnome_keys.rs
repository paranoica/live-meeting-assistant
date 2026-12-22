use std::process::Command as Proc;

use crate::config::Config;

const BASE: &str = "org.gnome.settings-daemon.plugins.media-keys";
const SUB: &str = "org.gnome.settings-daemon.plugins.media-keys.custom-keybinding";
const ROOT: &str = "/org/gnome/settings-daemon/plugins/media-keys/custom-keybindings";

pub struct Entry {
    pub path: String,
    pub name: String,
    pub command: String,
    pub accel: String,
}

fn path_for(id: &str) -> String {
    format!("{ROOT}/lma-{id}/")
}

fn cli(exe: Option<&std::path::Path>) -> String {
    let found = exe.and_then(|p| {
        let bin = if p.file_name()? == "lma" { p.to_path_buf() } else { p.with_file_name("lma") };
        bin.is_file().then(|| bin.to_str().map(str::to_owned)).flatten()
    });
    found.unwrap_or_else(|| "lma".to_owned())
}

fn quoted(bin: &str) -> String {
    let plain = |c: char| c.is_ascii_alphanumeric() || "/._-+".contains(c);
    if !bin.is_empty() && bin.chars().all(plain) {
        return bin.to_owned();
    }
    format!("'{}'", bin.replace('\'', "'\\''"))
}

pub fn entries(cfg: &Config) -> Vec<Entry> {
    let bin = quoted(&cli(std::env::current_exe().ok().as_deref()));
    crate::app::shortcuts(&cfg.hotkeys)
        .into_iter()
        .map(|s| Entry {
            path: path_for(s.id),
            name: format!("LMA: {}", s.description),
            command: format!("{bin} {}", s.command.name()),
            accel: s.trigger,
        })
        .collect()
}

pub fn accels(h: &crate::config::HotkeyConfig) -> Vec<(&'static str, String)> {
    crate::app::shortcuts(h).into_iter().map(|s| (s.id, s.trigger)).collect()
}

pub fn set_one(id: &str, accel: &str) -> anyhow::Result<bool> {
    let path = path_for(id);
    if !parse_list(&gget(BASE, "custom-keybindings")?).contains(&path) {
        return Ok(false);
    }
    gset(&format!("{SUB}:{path}"), "binding", &gvar_str(accel))?;
    Ok(true)
}

const GLOBAL_APP: &str = "org.gnome.settings-daemon.global-shortcuts.application";
const GLOBAL_ROOT: &str = "/org/gnome/settings-daemon/global-shortcuts";

fn global_value(list: &[crate::portal::Shortcut]) -> String {
    let items: Vec<String> = list
        .iter()
        .map(|s| {
            let keys = if s.trigger.is_empty() {
                "@as []".to_owned()
            } else {
                format!("[{}]", gvar_str(&s.trigger))
            };
            format!(
                "({}, {{'shortcuts': <{keys}>, 'description': <{}>}})",
                gvar_str(s.id),
                gvar_str(s.description)
            )
        })
        .collect();
    format!("[{}]", items.join(", "))
}

pub fn store_global(app_id: &str, list: &[crate::portal::Shortcut]) -> anyhow::Result<()> {
    anyhow::ensure!(!list.is_empty(), "no shortcuts to store");
    gset(&format!("{GLOBAL_APP}:{GLOBAL_ROOT}/{app_id}/"), "shortcuts", &global_value(list))
}

pub fn installed() -> bool {
    gget(BASE, "custom-keybindings")
        .map(|s| parse_list(&s).iter().any(|p| p.contains("/lma-")))
        .unwrap_or(false)
}

pub fn disable_all(cfg: &Config) -> anyhow::Result<()> {
    for e in entries(cfg) {
        gset(&format!("{SUB}:{}", e.path), "binding", &gvar_str(""))?;
    }
    Ok(())
}

pub fn restore(h: &crate::config::HotkeyConfig) {
    for (id, accel) in accels(h) {
        let _ = set_one(id, &accel);
    }
}

pub fn merge(current: &[String], ours: &[String]) -> Vec<String> {
    let mut out: Vec<String> = current.iter().filter(|p| !p.contains("/lma-")).cloned().collect();
    for p in ours {
        if !out.contains(p) {
            out.push(p.clone());
        }
    }
    out
}

fn gvar_str(s: &str) -> String {
    format!("'{}'", s.replace('\\', "\\\\").replace('\'', "\\'"))
}

fn gvar_list(paths: &[String]) -> String {
    if paths.is_empty() {
        return "@as []".to_owned();
    }
    let items: Vec<String> = paths.iter().map(|p| gvar_str(p)).collect();
    format!("[{}]", items.join(", "))
}

fn parse_list(s: &str) -> Vec<String> {
    let s = s.trim().strip_prefix("@as ").unwrap_or(s.trim());
    let inner = s.trim().trim_start_matches('[').trim_end_matches(']');
    inner
        .split(',')
        .map(|p| p.trim().trim_matches(['\'', '"']).trim().to_owned())
        .filter(|p| !p.is_empty())
        .collect()
}

fn gset(schema: &str, key: &str, value: &str) -> anyhow::Result<()> {
    let out = Proc::new("gsettings").args(["set", schema, key, value]).output()?;
    anyhow::ensure!(
        out.status.success(),
        "gsettings set {schema} {key}: {}",
        String::from_utf8_lossy(&out.stderr).trim()
    );
    Ok(())
}

fn gget(schema: &str, key: &str) -> anyhow::Result<String> {
    let out = Proc::new("gsettings").args(["get", schema, key]).output()?;
    anyhow::ensure!(
        out.status.success(),
        "gsettings get {schema} {key}: {}",
        String::from_utf8_lossy(&out.stderr).trim()
    );
    Ok(String::from_utf8_lossy(&out.stdout).trim().to_owned())
}

pub fn apply(cfg: &Config) -> anyhow::Result<Vec<Entry>> {
    let entries = entries(cfg);
    let current = parse_list(&gget(BASE, "custom-keybindings")?);
    write(&entries, &current, false, gset)?;
    Ok(entries)
}

pub fn refresh(cfg: &Config) -> anyhow::Result<Vec<Entry>> {
    let entries = entries(cfg);
    let current = parse_list(&gget(BASE, "custom-keybindings")?);
    write(&entries, &current, true, gset)?;
    Ok(entries)
}

fn write(
    entries: &[Entry],
    current: &[String],
    keep_bindings: bool,
    mut set: impl FnMut(&str, &str, &str) -> anyhow::Result<()>,
) -> anyhow::Result<()> {
    for e in entries {
        let sub = format!("{SUB}:{}", e.path);
        set(&sub, "name", &gvar_str(&e.name))?;
        set(&sub, "command", &gvar_str(&e.command))?;
        if !keep_bindings || !current.contains(&e.path) {
            set(&sub, "binding", &gvar_str(&e.accel))?;
        }
    }
    let ours: Vec<String> = entries.iter().map(|e| e.path.clone()).collect();
    set(BASE, "custom-keybindings", &gvar_list(&merge(current, &ours)))
}

pub fn clear(cfg: &Config) -> anyhow::Result<usize> {
    let entries = entries(cfg);
    let current = parse_list(&gget(BASE, "custom-keybindings")?);
    let keep: Vec<String> = current.into_iter().filter(|p| !p.contains("/lma-")).collect();
    gset(BASE, "custom-keybindings", &gvar_list(&keep))?;
    for e in &entries {
        let _ = Proc::new("gsettings")
            .args(["reset-recursively", &format!("{SUB}:{}", e.path)])
            .output();
    }
    Ok(entries.len())
}

pub fn changed_keybinding_id(line: &str) -> Option<String> {
    let line = line.trim();
    if !line.starts_with('/') {
        return None;
    }
    let after = &line[line.find("/lma-")? + "/lma-".len()..];
    let id = &after[..after.find('/').unwrap_or(after.len())];
    (!id.is_empty()).then(|| id.to_owned())
}

pub fn labels(h: &crate::config::HotkeyConfig) -> std::collections::BTreeMap<String, String> {
    crate::app::shortcuts(h)
        .into_iter()
        .filter_map(|s| {
            let raw = gget(&format!("{SUB}:{}", path_for(s.id)), "binding").ok()?;
            let accel = raw.trim().trim_matches(['\'', '"']).to_owned();
            Some((s.id.to_owned(), crate::i18n::accel_label(&accel)))
        })
        .collect()
}

pub fn watch(
    h: crate::config::HotkeyConfig,
    on_change: impl Fn(std::collections::BTreeMap<String, String>) + Send + 'static,
) {
    use std::io::{BufRead, BufReader};
    use std::process::{Command as P, Stdio};
    std::thread::spawn(move || {
        let mut child = match P::new("dconf").args(["watch", ROOT]).stdout(Stdio::piped()).spawn() {
            Ok(c) => c,
            Err(e) => {
                tracing::warn!("cannot watch GNOME shortcuts ({e}); toolbar will not auto-sync");
                return;
            }
        };
        let Some(out) = child.stdout.take() else { return };
        for line in BufReader::new(out).lines().map_while(Result::ok) {
            if changed_keybinding_id(&line).is_some() {
                on_change(labels(&h));
            }
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn entries_cover_every_action_as_lma_commands() {
        let cfg = Config::default();
        let es = entries(&cfg);
        assert_eq!(es.len(), crate::app::shortcuts(&cfg.hotkeys).len());
        let ask = es.iter().find(|e| e.path.contains("/lma-ask/")).expect("ask entry");
        assert!(ask.command.ends_with(" ask"), "command runs the `ask` action: {}", ask.command);
        assert_eq!(ask.accel, cfg.hotkeys.ask, "the config trigger is already a GNOME accel");
        assert!(ask.name.starts_with("LMA: "));
        for e in &es {
            let action = e.command.rsplit(' ').next().expect("an action word");
            assert!(crate::control::Command::parse(action).is_some(), "{}", e.command);
        }
    }

    fn bin_dir(name: &str, files: &[&str]) -> std::path::PathBuf {
        let d = std::env::temp_dir().join(format!("lma-keys-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        for f in files {
            std::fs::write(d.join(f), b"").unwrap();
        }
        d
    }

    #[test]
    fn shortcuts_written_by_the_desktop_app_call_the_cli_beside_it() {
        let d = bin_dir("beside", &["lma-desktop", "lma"]);
        let got = cli(Some(&d.join("lma-desktop")));
        assert_eq!(got, d.join("lma").to_str().unwrap());
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn shortcuts_written_by_the_cli_call_the_cli_itself() {
        let d = bin_dir("itself", &["lma"]);
        assert_eq!(cli(Some(&d.join("lma"))), d.join("lma").to_str().unwrap());
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn without_a_cli_beside_the_app_shortcuts_call_lma_from_path() {
        let d = bin_dir("alone", &["lma-desktop"]);
        assert_eq!(cli(Some(&d.join("lma-desktop"))), "lma");
        assert_eq!(cli(None), "lma");
        let _ = std::fs::remove_dir_all(&d);
    }

    fn entry(id: &str) -> Entry {
        Entry {
            path: path_for(id),
            name: format!("LMA: {id}"),
            command: format!("/usr/bin/lma {id}"),
            accel: format!("<Control><Alt>{id}"),
        }
    }

    fn written(current: &[String], keep_bindings: bool) -> Vec<(String, String, String)> {
        let mut out = Vec::new();
        let entries = [entry("ask"), entry("solve")];
        write(&entries, current, keep_bindings, |schema, key, value| {
            out.push((schema.to_owned(), key.to_owned(), value.to_owned()));
            Ok(())
        })
        .unwrap();
        out
    }

    #[test]
    fn a_refresh_rewrites_names_and_commands_but_keeps_the_users_keys() {
        let foreign = format!("{ROOT}/custom0/");
        let current = [foreign.clone(), path_for("ask")];
        let out = written(&current, true);
        let ask = format!("{SUB}:{}", path_for("ask"));
        let solve = format!("{SUB}:{}", path_for("solve"));
        let has = |schema: &str, key: &str| out.iter().any(|(s, k, _)| s == schema && k == key);
        assert!(has(&ask, "name") && has(&ask, "command"), "{out:?}");
        assert!(!has(&ask, "binding"), "the user's key for ask is overwritten: {out:?}");
        assert!(has(&solve, "binding"), "a new action gets its key: {out:?}");
        let list = &out.last().unwrap();
        assert_eq!((list.0.as_str(), list.1.as_str()), (BASE, "custom-keybindings"));
        assert_eq!(
            list.2,
            gvar_list(&[foreign, path_for("ask"), path_for("solve")]),
            "foreign entries stay and every action is listed"
        );
    }

    #[test]
    fn a_setup_writes_every_key() {
        let out = written(&[path_for("ask")], false);
        for id in ["ask", "solve"] {
            let sub = format!("{SUB}:{}", path_for(id));
            let binding = out.iter().find(|(s, k, _)| *s == sub && k == "binding");
            assert_eq!(
                binding.map(|b| b.2.clone()),
                Some(gvar_str(&format!("<Control><Alt>{id}")))
            );
        }
    }

    #[test]
    fn a_cli_path_with_spaces_or_quotes_stays_one_shell_word() {
        assert_eq!(quoted("/usr/bin/lma"), "/usr/bin/lma");
        assert_eq!(quoted("lma"), "lma");
        assert_eq!(quoted("/home/u/My Apps/lma"), "'/home/u/My Apps/lma'");
        assert_eq!(quoted("/home/u/it's/lma"), "'/home/u/it'\\''s/lma'");
        assert_eq!(quoted("/tmp/$HOME/lma"), "'/tmp/$HOME/lma'");
    }

    #[test]
    fn merge_keeps_foreign_entries_and_replaces_stale_lma_ones() {
        let foreign = "/org/gnome/settings-daemon/plugins/media-keys/custom-keybindings/custom0/";
        let stale_lma = format!("{ROOT}/lma-old/");
        let current = vec![foreign.to_owned(), stale_lma];
        let ours = vec![path_for("ask"), path_for("solve")];
        let merged = merge(&current, &ours);
        assert!(merged.contains(&foreign.to_owned()), "the user's own shortcut is kept");
        assert!(!merged.iter().any(|p| p.contains("/lma-old/")), "the stale LMA entry is dropped");
        assert!(merged.contains(&path_for("ask")) && merged.contains(&path_for("solve")));
        assert_eq!(merge(&merged, &ours), merged);
    }

    #[test]
    fn list_round_trips_through_the_gvariant_text() {
        assert_eq!(parse_list("@as []"), Vec::<String>::new());
        assert_eq!(parse_list("[]"), Vec::<String>::new());
        let paths = vec!["/a/".to_owned(), "/b/".to_owned()];
        assert_eq!(gvar_list(&paths), "['/a/', '/b/']");
        assert_eq!(parse_list(&gvar_list(&paths)), paths);
        assert_eq!(gvar_list(&[]), "@as []");
    }

    #[test]
    fn global_shortcuts_are_written_the_way_gnome_stores_them() {
        use crate::control::Command;
        use crate::portal::Shortcut;
        let list = vec![
            Shortcut {
                id: "ask",
                description: "Hint: it's now",
                trigger: "<Control><Alt>space".into(),
                command: Command::Ask,
            },
            Shortcut {
                id: "wider",
                description: "Make the overlay wider",
                trigger: String::new(),
                command: Command::Wider,
            },
        ];
        assert_eq!(
            global_value(&list),
            "[('ask', {'shortcuts': <['<Control><Alt>space']>, 'description': <'Hint: it\\'s now'>}), \
             ('wider', {'shortcuts': <@as []>, 'description': <'Make the overlay wider'>})]"
        );
    }

    #[test]
    fn an_empty_shortcut_list_is_never_stored() {
        assert!(store_global("io.example.App", &[]).is_err());
    }

    #[test]
    fn gvar_str_escapes_quotes() {
        assert_eq!(gvar_str("plain"), "'plain'");
        assert_eq!(gvar_str("it's"), "'it\\'s'");
    }

    #[test]
    fn watch_line_names_the_changed_lma_shortcut_and_ignores_the_rest() {
        let key = |id| format!("{ROOT}/lma-{id}/binding");
        assert_eq!(changed_keybinding_id(&key("solve")).as_deref(), Some("solve"));
        assert_eq!(changed_keybinding_id(&key("ask")).as_deref(), Some("ask"));
        assert_eq!(
            changed_keybinding_id(&format!("{ROOT}/lma-opacity_up/name")).as_deref(),
            Some("opacity_up")
        );
        assert_eq!(changed_keybinding_id(&format!("{ROOT}/custom0/binding")), None);
        assert_eq!(changed_keybinding_id("  '<Control><Alt>x'"), None);
        assert_eq!(changed_keybinding_id(""), None);
        for s in crate::app::shortcuts(&crate::config::HotkeyConfig::default()) {
            assert_eq!(
                changed_keybinding_id(&format!("{}binding", path_for(s.id))).as_deref(),
                Some(s.id)
            );
        }
    }
}
