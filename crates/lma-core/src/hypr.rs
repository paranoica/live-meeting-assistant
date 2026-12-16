use std::io::{BufRead, Read, Write};
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::Duration;

const WAIT: Duration = Duration::from_secs(2);
const OVERLAY_TITLE: &str = "mon=.*";
const BINDS: &str = "sidepanel_binds";

pub const NOTE_NO_PLUGIN: &str = "Оверлей виден при демонстрации экрана: Hyprland работает без плагина sidepanel-stealth, поставьте его или пользуйтесь страницей на телефоне";
pub const NOTE_FAILED: &str = "Оверлей может быть виден при демонстрации экрана: Hyprland не принял правила окон, подробности в журнале";

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Desired {
    pub app_id: String,
    pub hide: bool,
    pub binds: Vec<(String, String)>,
    pub clickable: bool,
}

pub struct Hypr {
    dir: PathBuf,
    pid: u32,
    desired: Mutex<Desired>,
    sent: Mutex<Option<(String, bool)>>,
}

static HYPR: std::sync::OnceLock<Hypr> = std::sync::OnceLock::new();

pub fn socket_dir() -> Option<PathBuf> {
    let runtime = std::env::var_os("XDG_RUNTIME_DIR")?;
    let sig = std::env::var("HYPRLAND_INSTANCE_SIGNATURE").ok()?;
    if sig.is_empty() || sig.contains('/') || sig.starts_with('.') {
        return None;
    }
    Some(Path::new(&runtime).join("hypr").join(sig))
}

pub fn request(dir: &Path, command: &str) -> anyhow::Result<String> {
    let mut stream = UnixStream::connect(dir.join(".socket.sock"))?;
    stream.set_read_timeout(Some(WAIT))?;
    stream.set_write_timeout(Some(WAIT))?;
    stream.write_all(command.as_bytes())?;
    let mut reply = String::new();
    stream.read_to_string(&mut reply)?;
    Ok(reply)
}

pub fn eval(dir: &Path, lua: &str) -> anyhow::Result<()> {
    let reply = request(dir, &format!("/eval {lua}"))?;
    anyhow::ensure!(reply.trim() == "ok", "Hyprland refused the Lua: {}", reply.trim());
    Ok(())
}

pub fn lua_str(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 2);
    out.push('"');
    for c in s.chars() {
        match c {
            '\\' => out.push_str("\\\\"),
            '"' => out.push_str("\\\""),
            c if (c as u32) < 0x20 || c == '\u{7f}' => out.push_str(&format!("\\{:03}", c as u32)),
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

pub fn regex_literal(s: &str) -> String {
    let mut out = String::with_capacity(s.len() * 2);
    for c in s.chars() {
        if "\\.^$|?*+()[]{}".contains(c) {
            out.push('\\');
        }
        out.push(c);
    }
    out
}

pub fn rules(app_id: &str, hide: bool) -> String {
    let class = lua_str(&regex_literal(app_id));
    let title = lua_str(OVERLAY_TITLE);
    format!(
        "hl.window_rule({{ name = \"sidepanel-windows\", match = {{ class = {class} }}, no_screen_share = {hide} }})\n\
         hl.window_rule({{ name = \"sidepanel-overlay\", match = {{ class = {class}, title = {title} }}, \
         float = true, pin = true, move = \"0 0\", size = \"monitor_w monitor_h\", border_size = 0, \
         rounding = 0, no_shadow = true, no_anim = true, no_blur = true, no_focus = true }})\n"
    )
}

pub fn keys(accel: &str) -> Option<String> {
    let mut parts = Vec::new();
    let mut rest = accel.trim();
    while let Some(after) = rest.strip_prefix('<') {
        let end = after.find('>')?;
        parts.push(match after[..end].to_ascii_lowercase().as_str() {
            "control" | "ctrl" | "primary" => "CTRL",
            "alt" | "mod1" => "ALT",
            "shift" => "SHIFT",
            "super" | "mod4" | "meta" | "hyper" => "SUPER",
            _ => return None,
        });
        rest = &after[end + 1..];
    }
    if rest.is_empty() || !rest.chars().all(|c| c.is_ascii_alphanumeric() || c == '_') {
        return None;
    }
    parts.push(rest);
    Some(parts.join(" + "))
}

pub fn binds(binds: &[(String, String)]) -> String {
    let mut lua =
        format!("for _, b in ipairs({BINDS} or {{}}) do b:remove() end\n{BINDS} = {{}}\n");
    for (combo, global) in binds {
        lua.push_str(&format!(
            "table.insert({BINDS}, hl.bind({}, hl.dsp.global({})))\n",
            lua_str(combo),
            lua_str(global)
        ));
    }
    lua
}

pub fn shortcut_binds(app_id: &str, list: &[(&str, &str)]) -> Vec<(String, String)> {
    list.iter().filter_map(|(id, accel)| Some((keys(accel)?, format!("{app_id}:{id}")))).collect()
}

pub fn overlay_address(clients: &str, pid: u32) -> Option<String> {
    let list: Vec<serde_json::Value> = serde_json::from_str(clients).ok()?;
    list.iter()
        .find(|c| {
            c["pid"].as_u64() == Some(pid as u64)
                && c["title"].as_str().is_some_and(|t| t.starts_with("mon="))
        })
        .and_then(|c| c["address"].as_str())
        .filter(|a| a.starts_with("0x") && a[2..].chars().all(|c| c.is_ascii_hexdigit()))
        .map(str::to_owned)
}

pub fn focus_lua(address: &str, clickable: bool) -> String {
    let window = lua_str(&format!("address:{address}"));
    let value = if clickable { "0" } else { "1" };
    format!(
        "hl.dispatch(hl.dsp.window.set_prop({{ window = {window}, prop = \"no_focus\", value = \"{value}\" }}))\n"
    )
}

pub fn disable_lua(app_id: &str) -> String {
    let class = lua_str(&regex_literal(app_id));
    format!(
        "{}hl.window_rule({{ name = \"sidepanel-windows\", match = {{ class = {class} }}, enabled = false }})\n\
         hl.window_rule({{ name = \"sidepanel-overlay\", match = {{ class = {class} }}, enabled = false }})\n",
        binds(&[])
    )
}

pub const PLUGIN: &str = "sidepanel-stealth";

pub fn plugin_listed(list: &str) -> bool {
    serde_json::from_str::<Vec<serde_json::Value>>(list)
        .is_ok_and(|l| l.iter().any(|p| p["name"].as_str() == Some(PLUGIN)))
}

pub fn plugin_loaded() -> bool {
    socket_dir()
        .and_then(|dir| request(&dir, "j/plugin list").ok())
        .is_some_and(|list| plugin_listed(&list))
}

pub fn reloaded(line: &str) -> bool {
    line.trim_end() == "configreloaded>>"
}

pub fn opened_overlay(line: &str, app_id: &str) -> bool {
    let Some(rest) = line.trim_end().strip_prefix("openwindow>>") else { return false };
    let Some((_address, rest)) = rest.split_once(',') else { return false };
    rest.contains(&format!(",{app_id},mon="))
}

impl Hypr {
    pub fn new(dir: PathBuf, pid: u32, app_id: &str, hide: bool) -> Self {
        let desired = Desired { app_id: app_id.to_owned(), hide, ..Desired::default() };
        Hypr { dir, pid, desired: Mutex::new(desired), sent: Mutex::new(None) }
    }

    fn desired(&self) -> std::sync::MutexGuard<'_, Desired> {
        self.desired.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn sending(&self) -> std::sync::MutexGuard<'_, Option<(String, bool)>> {
        self.sent.lock().unwrap_or_else(|e| e.into_inner())
    }

    pub fn hidden(&self) -> bool {
        self.desired().hide
    }

    pub fn install(&self) -> anyhow::Result<()> {
        let _sent = self.sending();
        let d = self.desired().clone();
        eval(&self.dir, &format!("{}{}", rules(&d.app_id, d.hide), binds(&d.binds)))
    }

    pub fn set_binds(&self, list: Vec<(String, String)>) -> anyhow::Result<()> {
        self.desired().binds = list;
        let _sent = self.sending();
        let list = self.desired().binds.clone();
        eval(&self.dir, &binds(&list))
    }

    pub fn want_clickable(&self, on: bool) {
        self.desired().clickable = on;
    }

    fn sync_locked(&self, sent: &mut Option<(String, bool)>) -> anyhow::Result<()> {
        let clients = request(&self.dir, "j/clients")?;
        let Some(address) = overlay_address(&clients, self.pid) else {
            return Ok(());
        };
        let clickable = self.desired().clickable;
        if sent.as_ref() == Some(&(address.clone(), clickable)) {
            return Ok(());
        }
        eval(&self.dir, &focus_lua(&address, clickable))?;
        *sent = Some((address, clickable));
        Ok(())
    }

    pub fn sync_focus(&self) -> anyhow::Result<()> {
        let mut sent = self.sending();
        self.sync_locked(&mut sent)
    }

    pub fn reapply(&self, hide: bool) -> anyhow::Result<()> {
        self.desired().hide = hide;
        let mut sent = self.sending();
        *sent = None;
        let d = self.desired().clone();
        eval(&self.dir, &format!("{}{}", rules(&d.app_id, d.hide), binds(&d.binds)))?;
        self.sync_locked(&mut sent)
    }

    pub fn unload(&self) {
        let _sent = self.sending();
        let app_id = self.desired().app_id.clone();
        let _ = eval(&self.dir, &disable_lua(&app_id));
    }

    pub fn watch(&'static self, on_reload: impl Fn(&Hypr) + Send + 'static) -> anyhow::Result<()> {
        let stream = UnixStream::connect(self.dir.join(".socket2.sock"))?;
        let app_id = self.desired().app_id.clone();
        std::thread::Builder::new().name("hypr-events".into()).spawn(move || {
            for line in std::io::BufReader::new(stream).lines() {
                let Ok(line) = line else { break };
                if reloaded(&line) {
                    on_reload(self);
                } else if opened_overlay(&line, &app_id)
                    && let Err(e) = self.sync_focus()
                {
                    tracing::warn!("Hyprland focus: {e:#}");
                }
            }
        })?;
        Ok(())
    }
}

pub fn install(app_id: &str, hide: bool) -> anyhow::Result<&'static Hypr> {
    let dir =
        socket_dir().ok_or_else(|| anyhow::anyhow!("HYPRLAND_INSTANCE_SIGNATURE is not set"))?;
    if let Some(hypr) = HYPR.get() {
        hypr.install()?;
        return Ok(hypr);
    }
    let hypr = Hypr::new(dir, std::process::id(), app_id, hide);
    hypr.install()?;
    Ok(HYPR.get_or_init(|| hypr))
}

pub fn get() -> Option<&'static Hypr> {
    HYPR.get()
}

pub fn set_binds(list: Vec<(String, String)>) -> anyhow::Result<()> {
    get()
        .ok_or_else(|| anyhow::anyhow!("the Hyprland window rules are not installed"))?
        .set_binds(list)
}

pub fn unload_blocking() {
    if let Some(h) = get() {
        h.unload();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::net::UnixListener;
    use std::sync::Arc;

    #[test]
    fn lua_strings_cannot_be_broken_out_of() {
        assert_eq!(lua_str("plain"), "\"plain\"");
        assert_eq!(lua_str("a\"b"), "\"a\\\"b\"");
        assert_eq!(lua_str("a\\"), "\"a\\\\\"");
        assert_eq!(lua_str("a\nb\0"), "\"a\\010b\\000\"");
        assert_eq!(lua_str("\u{7f}"), "\"\\127\"");
        assert_eq!(lua_str(""), "\"\"");
        assert_eq!(lua_str("Настройки"), "\"Настройки\"");
    }

    #[test]
    fn the_app_id_matches_itself_and_nothing_wider() {
        assert_eq!(regex_literal("io.github.sidepanel.App"), r"io\.github\.sidepanel\.App");
        assert_eq!(regex_literal(r"a+b(c)|[d]{2}^$?*\"), r"a\+b\(c\)\|\[d\]\{2\}\^\$\?\*\\");
        assert_eq!(regex_literal(""), "");
    }

    #[test]
    fn the_rules_float_and_pin_only_the_overlay_and_hide_only_when_asked() {
        let on = rules("io.github.sidepanel.App", true);
        let class = r#"class = "io\\.github\\.sidepanel\\.App""#;
        let windows = on.lines().find(|l| l.contains("\"sidepanel-windows\"")).unwrap();
        assert!(windows.contains(class), "{windows}");
        assert!(windows.contains("no_screen_share = true"), "{windows}");
        assert!(!windows.contains("float") && !windows.contains("pin"), "{windows}");
        let overlay = on.lines().find(|l| l.contains("\"sidepanel-overlay\"")).unwrap();
        assert!(
            overlay.contains(&format!(r#"match = {{ {class}, title = "mon=.*" }}"#)),
            "{overlay}"
        );
        for effect in [
            "float = true",
            "pin = true",
            "move = \"0 0\"",
            "size = \"monitor_w monitor_h\"",
            "border_size = 0",
            "no_focus = true",
        ] {
            assert!(overlay.contains(effect), "{effect} missing: {overlay}");
        }
        let off = rules("io.github.sidepanel.App", false);
        assert!(off.contains("no_screen_share = false"));
        assert!(!off.contains("no_screen_share = true"));
        assert!(off.contains("pin = true"), "the overlay stays usable without stealth");
    }

    #[test]
    fn gtk_accelerators_become_hyprland_key_combos() {
        assert_eq!(keys("<Control><Alt>space").as_deref(), Some("CTRL + ALT + space"));
        assert_eq!(keys("<Primary><Shift>F2").as_deref(), Some("CTRL + SHIFT + F2"));
        assert_eq!(keys("<Super>a").as_deref(), Some("SUPER + a"));
        assert_eq!(keys("<Control><Alt>comma").as_deref(), Some("CTRL + ALT + comma"));
        assert_eq!(keys("F9").as_deref(), Some("F9"));
        assert_eq!(keys("<Hyper>KP_Enter").as_deref(), Some("SUPER + KP_Enter"));
        assert_eq!(keys(""), None);
        assert_eq!(keys("<Control>"), None);
        assert_eq!(keys("<Control"), None);
        assert_eq!(keys("<Bogus>a"), None);
        assert_eq!(keys("<Control>a\"b"), None);
        assert_eq!(keys("<Control>a + b"), None);
    }

    #[test]
    fn shortcuts_bind_to_the_portal_names_and_skip_unbound_ones() {
        let got = shortcut_binds(
            "io.github.sidepanel.App",
            &[("ask", "<Control><Alt>space"), ("clear", ""), ("solve", "<Control><Alt>s")],
        );
        assert_eq!(
            got,
            vec![
                ("CTRL + ALT + space".to_owned(), "io.github.sidepanel.App:ask".to_owned()),
                ("CTRL + ALT + s".to_owned(), "io.github.sidepanel.App:solve".to_owned()),
            ]
        );
        assert!(shortcut_binds("x", &[]).is_empty());
    }

    #[test]
    fn rebinding_removes_the_previous_binds_first() {
        let lua = binds(&[("CTRL + ALT + J".into(), "io.github.sidepanel.App:read_mode".into())]);
        let lines: Vec<_> = lua.lines().collect();
        assert_eq!(lines[0], "for _, b in ipairs(sidepanel_binds or {}) do b:remove() end");
        assert_eq!(lines[1], "sidepanel_binds = {}");
        assert_eq!(
            lines[2],
            r#"table.insert(sidepanel_binds, hl.bind("CTRL + ALT + J", hl.dsp.global("io.github.sidepanel.App:read_mode")))"#
        );
        assert_eq!(lines.len(), 3);
        assert_eq!(binds(&[]).lines().count(), 2, "an empty list still clears the old binds");
    }

    #[test]
    fn the_overlay_is_found_by_our_pid_and_its_title() {
        let clients = r#"[
            {"address": "0xaaa", "pid": 7, "title": "mon=0"},
            {"address": "0xbbb", "pid": 42, "title": "Настройки"},
            {"address": "0xccc", "pid": 42, "title": "mon=1"},
            {"address": "0xddd", "pid": 42, "title": "mon=2"}
        ]"#;
        assert_eq!(overlay_address(clients, 42).as_deref(), Some("0xccc"));
        assert_eq!(overlay_address(clients, 7).as_deref(), Some("0xaaa"));
        assert_eq!(overlay_address(clients, 9), None);
        assert_eq!(
            overlay_address(r#"[{"address": "0x1 x", "pid": 1, "title": "mon=0"}]"#, 1),
            None
        );
        assert_eq!(overlay_address(r#"[{"address": "abc", "pid": 1, "title": "mon=0"}]"#, 1), None);
        assert_eq!(overlay_address("not json", 1), None);
        assert_eq!(overlay_address("[]", 1), None);
    }

    #[test]
    fn focus_turns_no_focus_off_and_passthrough_turns_it_on() {
        assert_eq!(
            focus_lua("0xabc", true),
            "hl.dispatch(hl.dsp.window.set_prop({ window = \"address:0xabc\", prop = \"no_focus\", value = \"0\" }))\n"
        );
        assert!(focus_lua("0xabc", false).contains("value = \"1\""));
    }

    #[test]
    fn the_stealth_plugin_is_recognised_by_its_exact_name() {
        let list = r#"[
{
    "name": "hyprexpo",
    "author": "Vaxry",
    "handle": "5f1",
    "version": "1.0",
    "description": "x"
},
{
    "name": "sidepanel-stealth",
    "author": "sidepanel maintainers",
    "handle": "7a2",
    "version": "0.1",
    "description": "y"
}]"#;
        assert!(plugin_listed(list));
        assert!(!plugin_listed("[]"));
        assert!(!plugin_listed("no plugins loaded"));
        assert!(!plugin_listed(r#"[{"name": "sidepanel-stealth-old"}]"#));
        assert!(!plugin_listed(r#"[{"name": "Sidepanel-Stealth"}]"#));
        assert!(!plugin_listed(r#"[{"description": "sidepanel-stealth"}]"#));
    }

    #[test]
    fn only_a_config_reload_event_triggers_a_reapply() {
        assert!(reloaded("configreloaded>>"));
        assert!(reloaded("configreloaded>>\r"));
        assert!(!reloaded("activewindow>>kitty,x"));
        assert!(!reloaded("configreloaded>>x"));
        assert!(!reloaded(""));
    }

    struct Scratch(PathBuf);

    impl Scratch {
        fn new() -> Self {
            static N: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
            let n = N.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            let d = std::env::temp_dir().join(format!("lma-hypr-{}-{n}", std::process::id()));
            let _ = std::fs::remove_dir_all(&d);
            std::fs::create_dir_all(&d).unwrap();
            Scratch(d)
        }

        fn path(&self) -> &Path {
            &self.0
        }
    }

    impl Drop for Scratch {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    struct Fake {
        dir: Scratch,
        seen: Arc<Mutex<Vec<String>>>,
    }

    fn fake(reply: impl Fn(&str) -> String + Send + 'static) -> Fake {
        let dir = Scratch::new();
        let listener = UnixListener::bind(dir.path().join(".socket.sock")).unwrap();
        let seen = Arc::new(Mutex::new(Vec::new()));
        let log = seen.clone();
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                let Ok(mut s) = stream else { break };
                let mut buf = vec![0u8; 1 << 16];
                let n = s.read(&mut buf).unwrap_or(0);
                let cmd = String::from_utf8_lossy(&buf[..n]).into_owned();
                let answer = reply(&cmd);
                log.lock().unwrap().push(cmd);
                let _ = s.write_all(answer.as_bytes());
            }
        });
        Fake { dir, seen }
    }

    #[test]
    fn an_eval_error_is_reported_and_ok_passes() {
        let f = fake(|cmd| if cmd.contains("boom") { "error: boom".into() } else { "ok".into() });
        assert!(eval(f.dir.path(), "x = 1").is_ok());
        let e = eval(f.dir.path(), "boom()").unwrap_err().to_string();
        assert!(e.contains("error: boom"), "{e}");
        assert_eq!(f.seen.lock().unwrap()[0], "/eval x = 1");
    }

    struct Compositor {
        fake: Fake,
        clients: Arc<Mutex<String>>,
        hypr: Hypr,
    }

    const PID: u32 = 4242;

    fn compositor(overlay: Option<&str>) -> Compositor {
        let clients = Arc::new(Mutex::new(String::new()));
        let list = clients.clone();
        let fake =
            fake(
                move |cmd| {
                    if cmd == "j/clients" { list.lock().unwrap().clone() } else { "ok".into() }
                },
            );
        let c = Compositor {
            hypr: Hypr::new(fake.dir.path().to_owned(), PID, "io.github.sidepanel.App", true),
            fake,
            clients,
        };
        c.show(overlay);
        c
    }

    impl Compositor {
        fn show(&self, overlay: Option<&str>) {
            *self.clients.lock().unwrap() = match overlay {
                Some(a) => format!(
                    r#"[{{"address": "0xbeef", "pid": 1, "title": "mon=0"}}, {{"address": "{a}", "pid": {PID}, "title": "mon=0"}}]"#
                ),
                None => "[]".into(),
            };
        }

        fn sent(&self) -> Vec<String> {
            std::mem::take(&mut *self.fake.seen.lock().unwrap())
        }

        fn focus_evals(&self) -> Vec<String> {
            self.sent().into_iter().filter(|c| c.contains("set_prop")).collect()
        }
    }

    #[test]
    fn a_reload_reapplies_rules_binds_and_the_focus_of_our_overlay() {
        let c = compositor(Some("0xfeed"));
        c.hypr
            .set_binds(vec![("CTRL + ALT + J".into(), "io.github.sidepanel.App:read_mode".into())])
            .unwrap();
        c.hypr.want_clickable(true);
        c.sent();
        c.hypr.reapply(true).unwrap();
        let seen = c.sent();
        assert_eq!(seen.len(), 3, "{seen:?}");
        assert!(seen[0].starts_with("/eval hl.window_rule("));
        assert!(seen[0].contains("no_screen_share = true"));
        assert!(seen[0].contains("hl.dsp.global(\"io.github.sidepanel.App:read_mode\")"));
        assert_eq!(seen[1], "j/clients");
        assert!(
            seen[2].contains("address:0xfeed") && seen[2].contains("value = \"0\""),
            "{}",
            seen[2]
        );
        c.hypr.reapply(false).unwrap();
        let again = c.sent();
        assert!(again[0].contains("no_screen_share = false"), "the plugin went away");
        assert_eq!(
            again.len(),
            3,
            "a reload resends the focus even when it did not change: {again:?}"
        );
    }

    #[test]
    fn focus_is_sent_once_per_overlay_window_and_value() {
        let c = compositor(Some("0xa1"));
        c.hypr.want_clickable(true);
        c.hypr.sync_focus().unwrap();
        assert_eq!(c.focus_evals().len(), 1);
        c.hypr.sync_focus().unwrap();
        assert!(c.focus_evals().is_empty(), "nothing changed");
        c.hypr.want_clickable(false);
        c.hypr.sync_focus().unwrap();
        let off = c.focus_evals();
        assert_eq!(off.len(), 1);
        assert!(off[0].contains("address:0xa1") && off[0].contains("value = \"1\""), "{}", off[0]);
        c.show(Some("0xa2"));
        c.hypr.sync_focus().unwrap();
        let fresh = c.focus_evals();
        assert_eq!(fresh.len(), 1, "a re-created overlay window gets the state again");
        assert!(fresh[0].contains("address:0xa2"), "{}", fresh[0]);
    }

    #[test]
    fn focus_waits_for_the_overlay_window_to_appear() {
        let c = compositor(None);
        c.hypr.want_clickable(true);
        c.hypr.sync_focus().unwrap();
        assert!(c.focus_evals().is_empty());
        c.show(Some("0xc0"));
        c.hypr.sync_focus().unwrap();
        assert_eq!(c.focus_evals().len(), 1, "a missing window is not remembered as done");
    }

    #[test]
    fn the_latest_wish_wins_whatever_order_the_syncs_run_in() {
        let c = compositor(Some("0xd0"));
        c.hypr.want_clickable(true);
        c.hypr.want_clickable(false);
        c.hypr.sync_focus().unwrap();
        c.hypr.sync_focus().unwrap();
        let sent = c.focus_evals();
        assert_eq!(sent.len(), 1, "{sent:?}");
        assert!(sent[0].contains("value = \"1\""));
    }

    #[test]
    fn install_sends_the_rules_with_any_binds_already_known() {
        let c = compositor(None);
        c.hypr.install().unwrap();
        let first = c.sent();
        assert_eq!(first.len(), 1);
        assert!(
            first[0].contains("sidepanel-overlay") && first[0].contains("sidepanel_binds = {}")
        );
        c.hypr
            .set_binds(vec![("CTRL + ALT + s".into(), "io.github.sidepanel.App:solve".into())])
            .unwrap();
        c.hypr.install().unwrap();
        let seen = c.sent();
        assert!(seen[0].starts_with("/eval for _, b in ipairs(sidepanel_binds"), "{}", seen[0]);
        assert!(
            seen[0].contains(
                "hl.bind(\"CTRL + ALT + s\", hl.dsp.global(\"io.github.sidepanel.App:solve\"))"
            ),
            "{}",
            seen[0]
        );
        assert!(seen[1].contains("io.github.sidepanel.App:solve"), "{}", seen[1]);
    }

    #[test]
    fn a_refused_rule_stops_before_touching_the_window() {
        let f = fake(|_| "error: nope".into());
        let h = Hypr::new(f.dir.path().to_owned(), PID, "io.github.sidepanel.App", true);
        assert!(h.reapply(true).is_err());
        assert_eq!(f.seen.lock().unwrap().len(), 1);
    }

    #[test]
    fn unloading_clears_the_binds_and_disables_both_rules() {
        let c = compositor(None);
        c.hypr.unload();
        let seen = c.sent();
        assert_eq!(seen.len(), 1);
        assert!(seen[0].contains("b:remove()"));
        assert!(!seen[0].contains("table.insert"));
        assert_eq!(seen[0].matches("enabled = false").count(), 2, "{}", seen[0]);
    }

    #[test]
    fn only_our_overlay_opening_triggers_a_focus_sync() {
        let app = "io.github.sidepanel.App";
        assert!(opened_overlay("openwindow>>55d0a1,1,io.github.sidepanel.App,mon=0", app));
        assert!(opened_overlay("openwindow>>55d0a1,1,io.github.sidepanel.App,mon=1 a,b", app));
        assert!(opened_overlay(
            "openwindow>>55d0a1,special:a,b,io.github.sidepanel.App,mon=0",
            app
        ));
        assert!(!opened_overlay("openwindow>>55d0a1,1,io.github.sidepanel.App,Настройки", app));
        assert!(!opened_overlay("openwindow>>55d0a1,1,io.github.sidepanel.App.x,mon=0", app));
        assert!(!opened_overlay("openwindow>>55d0a1,1,kitty,mon=0", app));
        assert!(!opened_overlay("closewindow>>55d0a1", app));
        assert!(!opened_overlay("openwindow>>55d0a1,1", app));
        assert!(!opened_overlay("", app));
    }

    #[test]
    fn a_compositor_that_never_answers_times_out() {
        let dir = Scratch::new();
        let listener = UnixListener::bind(dir.path().join(".socket.sock")).unwrap();
        let hold = std::thread::spawn(move || {
            let (s, _) = listener.accept().unwrap();
            std::thread::sleep(Duration::from_secs(4));
            drop(s);
        });
        let started = std::time::Instant::now();
        assert!(request(dir.path(), "j/clients").is_err());
        assert!(started.elapsed() < Duration::from_secs(3), "{:?}", started.elapsed());
        hold.join().unwrap();
    }

    #[test]
    fn a_missing_socket_is_an_error_not_a_hang() {
        let dir = Scratch::new();
        assert!(request(dir.path(), "j/version").is_err());
    }
}
