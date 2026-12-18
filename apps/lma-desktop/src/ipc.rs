use serde::Deserialize;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum ProfileAction {
    Add,
    Switch,
    Remove,
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct NewProvider {
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub base_url: String,
    #[serde(default)]
    pub model: String,
    #[serde(default)]
    pub key: String,
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(tag = "op", rename_all = "kebab-case", deny_unknown_fields)]
pub enum SettingsMsg {
    Ready,
    Close,
    Drag,
    ResetView,
    ResetAll,
    Save { settings: serde_json::Value },
    SaveKey { var: String, key: String },
    TestProvider { name: String },
    BenchProvider { name: String },
    OpenSessions,
    OpenSession { name: String },
    DeleteSession { name: String },
    HistRefresh,
    AddProvider { provider: NewProvider },
    RemoveProvider { name: String },
    Profile { action: ProfileAction, name: String },
    PickDoc { doc: String },
    OpenRepo,
    ConfigureKeys,
    SetupStatus,
    SetupDownload,
    GrantScreenshot,
    LocalStatus,
    LocalPull { tag: String },
    LocalUse { name: String },
    Rebind { id: String, accel: String },
    KeysCapture { on: bool },
    StealthTest,
}

#[derive(Debug, Clone, PartialEq, Deserialize, serde::Serialize)]
#[serde(deny_unknown_fields)]
pub struct BenchStep {
    pub step: String,
    pub frames: u32,
    pub p50: f32,
    pub p95: f32,
    pub max: f32,
    pub over33: u32,
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(tag = "op", rename_all = "kebab-case", deny_unknown_fields)]
pub enum OverlayMsg {
    Ready,
    Rects { rects: Vec<[i32; 4]> },
    Shape { rects: Vec<[i32; 4]>, click: Vec<[i32; 4]> },
    Geom { x: i32, y: i32, w: u32 },
    DropTurn { id: u64 },
    DropSubtitle { id: u64 },
    Command { line: String },
    Bench { results: Vec<BenchStep> },
}

pub fn settings(body: &str) -> Result<SettingsMsg, String> {
    serde_json::from_str(body).map_err(|e| describe::<SettingsMsg>(body, &e))
}

pub fn overlay(body: &str) -> Result<OverlayMsg, String> {
    serde_json::from_str(body).map_err(|e| describe::<OverlayMsg>(body, &e))
}

fn known_op<T: serde::de::DeserializeOwned>(op: &str) -> bool {
    match serde_json::from_value::<T>(serde_json::json!({ "op": op })) {
        Ok(_) => true,
        Err(e) => !e.to_string().contains("unknown variant"),
    }
}

fn describe<T: serde::de::DeserializeOwned>(body: &str, e: &serde_json::Error) -> String {
    let op = serde_json::from_str::<serde_json::Value>(body)
        .ok()
        .and_then(|v| v.get("op").and_then(|o| o.as_str()).map(str::to_owned));
    let what = match e.classify() {
        serde_json::error::Category::Syntax | serde_json::error::Category::Eof => "not JSON",
        serde_json::error::Category::Data => "unknown op or bad fields",
        serde_json::error::Category::Io => "io",
    };
    match op {
        Some(op) if known_op::<T>(&op) => format!("ipc message {op:?}: {what}"),
        _ => format!("ipc message: {what}"),
    }
}

pub fn non_empty(s: &str) -> Option<String> {
    let s = s.trim();
    (!s.is_empty()).then(|| s.to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn s(v: serde_json::Value) -> SettingsMsg {
        settings(&v.to_string()).unwrap_or_else(|e| panic!("{v}: {e}"))
    }

    #[test]
    fn ipc_parses_every_settings_op() {
        let name = || "deepseek".to_owned();
        let cases = [
            (json!({"op": "ready"}), SettingsMsg::Ready),
            (json!({"op": "close"}), SettingsMsg::Close),
            (json!({"op": "drag"}), SettingsMsg::Drag),
            (json!({"op": "reset-view"}), SettingsMsg::ResetView),
            (json!({"op": "reset-all"}), SettingsMsg::ResetAll),
            (
                json!({"op": "save", "settings": {"language": "ru"}}),
                SettingsMsg::Save { settings: json!({"language": "ru"}) },
            ),
            (
                json!({"op": "save-key", "var": "DEEPSEEK_API_KEY", "key": "sk-1 2"}),
                SettingsMsg::SaveKey { var: "DEEPSEEK_API_KEY".into(), key: "sk-1 2".into() },
            ),
            (
                json!({"op": "test-provider", "name": "deepseek"}),
                SettingsMsg::TestProvider { name: name() },
            ),
            (
                json!({"op": "bench-provider", "name": "deepseek"}),
                SettingsMsg::BenchProvider { name: name() },
            ),
            (json!({"op": "open-sessions"}), SettingsMsg::OpenSessions),
            (
                json!({"op": "open-session", "name": "a b"}),
                SettingsMsg::OpenSession { name: "a b".into() },
            ),
            (
                json!({"op": "delete-session", "name": "x"}),
                SettingsMsg::DeleteSession { name: "x".into() },
            ),
            (json!({"op": "hist-refresh"}), SettingsMsg::HistRefresh),
            (
                json!({"op": "add-provider", "provider": {"name": "my", "base_url": "http://h/v1", "model": "m", "key": "k"}}),
                SettingsMsg::AddProvider {
                    provider: NewProvider {
                        name: "my".into(),
                        base_url: "http://h/v1".into(),
                        model: "m".into(),
                        key: "k".into(),
                    },
                },
            ),
            (
                json!({"op": "remove-provider", "name": "my"}),
                SettingsMsg::RemoveProvider { name: "my".into() },
            ),
            (
                json!({"op": "profile", "action": "add", "name": "Bank"}),
                SettingsMsg::Profile { action: ProfileAction::Add, name: "Bank".into() },
            ),
            (
                json!({"op": "profile", "action": "switch", "name": ""}),
                SettingsMsg::Profile { action: ProfileAction::Switch, name: String::new() },
            ),
            (
                json!({"op": "profile", "action": "remove", "name": "Bank"}),
                SettingsMsg::Profile { action: ProfileAction::Remove, name: "Bank".into() },
            ),
            (
                json!({"op": "pick-doc", "doc": "resume"}),
                SettingsMsg::PickDoc { doc: "resume".into() },
            ),
            (json!({"op": "open-repo"}), SettingsMsg::OpenRepo),
            (json!({"op": "configure-keys"}), SettingsMsg::ConfigureKeys),
            (json!({"op": "setup-status"}), SettingsMsg::SetupStatus),
            (json!({"op": "setup-download"}), SettingsMsg::SetupDownload),
            (json!({"op": "grant-screenshot"}), SettingsMsg::GrantScreenshot),
            (json!({"op": "local-status"}), SettingsMsg::LocalStatus),
            (
                json!({"op": "local-pull", "tag": "gemma3:4b"}),
                SettingsMsg::LocalPull { tag: "gemma3:4b".into() },
            ),
            (
                json!({"op": "local-use", "name": "gemma3:4b"}),
                SettingsMsg::LocalUse { name: "gemma3:4b".into() },
            ),
            (
                json!({"op": "rebind", "id": "ask", "accel": "<Control>space"}),
                SettingsMsg::Rebind { id: "ask".into(), accel: "<Control>space".into() },
            ),
            (
                json!({"op": "rebind", "id": "zoom_in", "accel": ""}),
                SettingsMsg::Rebind { id: "zoom_in".into(), accel: String::new() },
            ),
            (json!({"op": "keys-capture", "on": true}), SettingsMsg::KeysCapture { on: true }),
            (json!({"op": "keys-capture", "on": false}), SettingsMsg::KeysCapture { on: false }),
            (json!({"op": "stealth-test"}), SettingsMsg::StealthTest),
        ];
        for (wire, want) in cases {
            assert_eq!(s(wire), want);
        }
    }

    #[test]
    fn add_provider_missing_fields_are_empty_not_an_error() {
        assert_eq!(
            s(json!({"op": "add-provider", "provider": {"name": "my"}})),
            SettingsMsg::AddProvider {
                provider: NewProvider { name: "my".into(), ..Default::default() }
            }
        );
    }

    #[test]
    fn settings_rejects_unknown_malformed_and_legacy_text() {
        for bad in [
            "",
            "ready",
            "rebind ask <Control>space",
            "save-key DEEPSEEK_API_KEY sk-secret",
            "{}",
            "[]",
            r#"{"op":"nope"}"#,
            r#"{"op":"READY"}"#,
            r#"{"op":"rebind","id":"ask","accel":"x","extra":1}"#,
            r#"{"op":"save-key","var":"X","key":"k","extra":1}"#,
            r#"{"op":"rebind","id":"ask"}"#,
            r#"{"op":"keys-capture","on":"1"}"#,
            r#"{"op":"profile","action":"rename","name":"x"}"#,
            r#"{"op":"add-provider","provider":{"name":"x","token":"y"}}"#,
            r#"{"op":"ready"} trailing"#,
        ] {
            assert!(settings(bad).is_err(), "accepted {bad:?}");
        }
    }

    #[test]
    fn errors_never_echo_the_payload() {
        let secret = "sk-very-secret-123";
        for body in [
            format!("save-key DEEPSEEK_API_KEY {secret}"),
            format!(r#"{{"op":"save-key","var":"X","key":"{secret}","extra":true}}"#),
            format!(r#"{{"op":"save-key","var":"X"}}{secret}"#),
            format!(r#"{{"op":"{secret} spaced","key":"k"}}"#),
            format!(r#"{{"op":"{secret}"}}"#),
            format!(r#"{{"op":"{secret}","name":1}}"#),
        ] {
            let e = settings(&body).unwrap_err();
            assert!(!e.contains(secret), "{e}");
            assert!(!e.contains("sk-"), "{e}");
        }
        assert_eq!(
            settings(r#"{"op":"save-key","var":"X"}"#).unwrap_err(),
            "ipc message \"save-key\": unknown op or bad fields"
        );
        assert_eq!(settings("garbage").unwrap_err(), "ipc message: not JSON");
    }

    #[test]
    fn ipc_parses_every_overlay_op() {
        let o =
            |v: serde_json::Value| overlay(&v.to_string()).unwrap_or_else(|e| panic!("{v}: {e}"));
        assert_eq!(o(json!({"op": "ready"})), OverlayMsg::Ready);
        assert_eq!(
            o(json!({"op": "rects", "rects": [[0, 0, 10, 20], [-5, 3, 1, 1]]})),
            OverlayMsg::Rects { rects: vec![[0, 0, 10, 20], [-5, 3, 1, 1]] }
        );
        assert_eq!(o(json!({"op": "rects", "rects": []})), OverlayMsg::Rects { rects: vec![] });
        assert_eq!(
            o(json!({"op": "shape", "rects": [[-18, -4, 736, 300]], "click": [[0, 0, 9, 2]]})),
            OverlayMsg::Shape { rects: vec![[-18, -4, 736, 300]], click: vec![[0, 0, 9, 2]] }
        );
        assert_eq!(
            o(json!({"op": "shape", "rects": [], "click": []})),
            OverlayMsg::Shape { rects: vec![], click: vec![] }
        );
        assert!(overlay(&json!({"op": "shape", "rects": []}).to_string()).is_err());
        assert_eq!(
            o(json!({"op": "geom", "x": -1, "y": 14, "w": 640})),
            OverlayMsg::Geom { x: -1, y: 14, w: 640 }
        );
        assert_eq!(o(json!({"op": "drop-turn", "id": 7})), OverlayMsg::DropTurn { id: 7 });
        assert_eq!(o(json!({"op": "drop-subtitle", "id": 0})), OverlayMsg::DropSubtitle { id: 0 });
        assert_eq!(
            o(json!({"op": "command", "line": "question what is TLS?"})),
            OverlayMsg::Command { line: "question what is TLS?".into() }
        );
        let step = json!({"step": "zoom", "frames": 180, "p50": 16.7, "p95": 18.2, "max": 41.0, "over33": 1});
        assert_eq!(
            o(json!({"op": "bench", "results": [step]})),
            OverlayMsg::Bench {
                results: vec![BenchStep {
                    step: "zoom".into(),
                    frames: 180,
                    p50: 16.7,
                    p95: 18.2,
                    max: 41.0,
                    over33: 1,
                }]
            }
        );
    }

    #[test]
    fn overlay_rejects_out_of_range_and_malformed() {
        for bad in [
            "rects 0 0 10 10",
            "geom 1 2 3",
            r#"{"op":"geom","x":0,"y":0,"w":-5}"#,
            r#"{"op":"geom","x":0,"y":0}"#,
            r#"{"op":"geom","x":0.5,"y":0,"w":1}"#,
            r#"{"op":"geom","x":3000000000,"y":0,"w":1}"#,
            r#"{"op":"rects","rects":[[1,2,3]]}"#,
            r#"{"op":"rects","rects":[[1,2,3,4,5]]}"#,
            r#"{"op":"shape","rects":[[1,2,3]]}"#,
            r#"{"op":"shape"}"#,
            r#"{"op":"drop-turn","id":-1}"#,
            r#"{"op":"drop-turn","id":"7"}"#,
            r#"{"op":"command"}"#,
            r#"{"op":"toggle"}"#,
        ] {
            assert!(overlay(bad).is_err(), "accepted {bad:?}");
        }
    }

    fn ops(src: &str) -> Vec<String> {
        let mut out = Vec::new();
        for pat in ["op:\"", "op:'", "op: \""] {
            let mut rest = src;
            while let Some(i) = rest.find(pat) {
                let word = i > 0 && rest.as_bytes()[i - 1].is_ascii_alphanumeric();
                rest = &rest[i + pat.len()..];
                let end = rest.find(['"', '\'']).expect("closing quote");
                if !word {
                    out.push(rest[..end].to_owned());
                }
            }
        }
        out
    }

    #[test]
    fn every_op_the_pages_send_is_known() {
        let settings_ops = ops(include_str!("../ui/settings.html"));
        assert!(settings_ops.len() >= 25, "{settings_ops:?}");
        for op in &settings_ops {
            assert!(known_op::<SettingsMsg>(op), "settings.html sends unknown op {op:?}");
        }
        let overlay_ops = ops(include_str!("../ui/overlay.js"));
        for want in ["ready", "rects", "shape", "geom", "drop-turn", "drop-subtitle", "command"] {
            assert!(overlay_ops.iter().any(|o| o == want), "overlay.js no longer sends {want}");
        }
        for op in &overlay_ops {
            assert!(known_op::<OverlayMsg>(op), "overlay.js sends unknown op {op:?}");
        }
        assert!(!known_op::<SettingsMsg>("savee") && !known_op::<OverlayMsg>("toggle"));
    }

    #[test]
    fn every_overlay_button_is_a_known_command() {
        let html = include_str!("../ui/overlay.html");
        let mut n = 0;
        let mut rest = html;
        while let Some(i) = rest.find("data-cmd=\"") {
            rest = &rest[i + 10..];
            let end = rest.find('"').expect("closing quote");
            let name = &rest[..end];
            assert!(
                lma_core::control::Command::parse(name).is_some(),
                "button sends unknown command {name:?}"
            );
            n += 1;
        }
        assert!(n >= 9, "found only {n} buttons");
    }

    #[test]
    fn non_empty_trims_and_drops_blank() {
        assert_eq!(non_empty("  sk-1 "), Some("sk-1".into()));
        assert_eq!(non_empty("   "), None);
        assert_eq!(non_empty(""), None);
    }
}
