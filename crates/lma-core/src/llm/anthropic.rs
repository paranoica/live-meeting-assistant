use base64::Engine;
use serde_json::{Value, json};

use super::sse::SseEvent;
use super::{Dialect, HttpRequest, Kind, Parsed, Prompt, ProviderConfig, merge_extra};

pub const DEFAULT_BASE_URL: &str = "https://api.anthropic.com";
const API_VERSION: &str = "2026-10-21";
const FALLBACK_BETA: &str = "server-side-fallback-2026-07-01";
const DEFAULT_MAX_TOKENS: u32 = 8192;

pub struct Anthropic;

impl Dialect for Anthropic {
    fn build(&self, cfg: &ProviderConfig, key: Option<&str>, prompt: &Prompt) -> HttpRequest {
        let base = cfg.base_url.as_deref().unwrap_or(DEFAULT_BASE_URL).trim_end_matches('/');
        let mut content = Vec::new();
        for png in &prompt.images {
            content.push(json!({
                "type": "image",
                "source": {
                    "type": "base64",
                    "media_type": "image/png",
                    "data": base64::engine::general_purpose::STANDARD.encode(png),
                }
            }));
        }
        content.push(json!({"type": "text", "text": prompt.text}));
        let mut body = json!({
            "model": cfg.model,
            "max_tokens": cfg.max_tokens.or(prompt.max_tokens).unwrap_or(DEFAULT_MAX_TOKENS),
            "stream": true,
            "system": prompt.system,
            "messages": [{"role": "user", "content": content}],
        });
        if let Some(effort) = &cfg.effort {
            body["output_config"] = json!({"effort": effort});
        }
        let mut headers = vec![
            ("anthropic-version".to_owned(), API_VERSION.to_owned()),
            ("content-type".to_owned(), "application/json".to_owned()),
        ];

        if cfg.fallbacks && base == DEFAULT_BASE_URL {
            body["fallbacks"] = json!("default");
            headers.push(("anthropic-beta".to_owned(), FALLBACK_BETA.to_owned()));
        }
        if let Some(key) = key {
            headers.push(("x-api-key".to_owned(), key.to_owned()));
        }
        if let Some(off) = lowest_thinking(cfg)
            && !(prompt.solve && cfg.think_on_solve)
        {
            body["thinking"] = json!({ "type": off });
        }
        merge_extra(&mut body, cfg.extra_body.as_ref());
        HttpRequest { url: format!("{base}/v1/messages"), headers, body }
    }

    fn check(&self, cfg: &ProviderConfig, key: Option<&str>) -> HttpRequest {
        let base = cfg.base_url.as_deref().unwrap_or(DEFAULT_BASE_URL).trim_end_matches('/');
        let mut headers = vec![("anthropic-version".to_owned(), API_VERSION.to_owned())];
        if let Some(key) = key {
            headers.push(("x-api-key".to_owned(), key.to_owned()));
        }
        HttpRequest { url: format!("{base}/v1/models"), headers, body: Value::Null }
    }

    fn parse(&self, event: &SseEvent) -> Parsed {
        let Ok(v) = serde_json::from_str::<Value>(&event.data) else {
            return Parsed::Ignore;
        };
        match v["type"].as_str().unwrap_or_default() {
            "content_block_delta" if v["delta"]["type"] == "text_delta" => {
                Parsed::Delta(v["delta"]["text"].as_str().unwrap_or_default().to_owned())
            }
            "content_block_delta" if v["delta"]["type"] == "thinking_delta" => Parsed::Thinking,
            "message_delta" if v["delta"]["stop_reason"] == "refusal" => {
                let category =
                    v["delta"]["stop_details"]["category"].as_str().unwrap_or("unspecified");
                Parsed::Error(format!("the model declined (category: {category})"))
            }
            "message_stop" => Parsed::Done,
            "error" => Parsed::Error(format!(
                "{}: {}",
                v["error"]["type"].as_str().unwrap_or("error"),
                v["error"]["message"].as_str().unwrap_or("unknown error")
            )),
            _ => Parsed::Ignore,
        }
    }
}

/// The least thinking `cfg`'s model accepts, for requests that should not think.
pub(crate) fn lowest_thinking(cfg: &ProviderConfig) -> Option<&'static str> {
    if cfg.kind != Kind::Anthropic || matches!(cfg.effort.as_deref(), Some("xhigh" | "max")) {
        return None;
    }
    match cfg.model.as_str() {
        "claude-haiku-5-5" => Some("disabled"),
        "claude-sonnet-5-5" => Some("between_tools"),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::llm::Kind;

    fn cfg() -> ProviderConfig {
        ProviderConfig {
            name: "claude".into(),
            kind: Kind::Anthropic,
            model: "claude-opus-5-5".into(),
            base_url: None,
            api_key_env: Some("ANTHROPIC_API_KEY".into()),
            images: true,
            max_tokens: None,
            effort: Some("low".into()),
            temperature: None,
            seed: None,
            fallbacks: true,
            enabled: true,
            extra_body: None,
            think_on_solve: false,
        }
    }

    fn ev(data: &str) -> SseEvent {
        SseEvent { event: None, data: data.into() }
    }

    fn header<'a>(r: &'a HttpRequest, name: &str) -> Option<&'a str> {
        r.headers.iter().find(|(k, _)| k == name).map(|(_, v)| v.as_str())
    }

    #[test]
    fn request_carries_image_before_text_and_required_headers() {
        let p = Prompt {
            system: "sys".into(),
            text: "hi".into(),
            images: vec![vec![1, 2, 3]],
            max_tokens: None,
            local: None,
            solve: false,
        };
        let r = Anthropic.build(&cfg(), Some("k"), &p);
        assert_eq!(r.url, "https://api.anthropic.com/v1/messages");
        assert_eq!(header(&r, "x-api-key"), Some("k"));
        assert_eq!(header(&r, "anthropic-version"), Some("2026-10-21"));
        assert_eq!(header(&r, "anthropic-beta"), Some("server-side-fallback-2026-07-01"));
        let content = &r.body["messages"][0]["content"];
        assert_eq!(content[0]["type"], "image");
        assert_eq!(content[0]["source"]["data"], "AQID");
        assert_eq!(content[1]["text"], "hi");
        assert_eq!(r.body["system"], "sys");
        assert_eq!(r.body["stream"], true);
        assert_eq!(r.body["fallbacks"], "default");
        assert_eq!(r.body["output_config"]["effort"], "low");
        assert!(r.body.get("temperature").is_none());
    }

    fn ask(solve: bool) -> Prompt {
        Prompt {
            system: String::new(),
            text: "q".into(),
            images: Vec::new(),
            max_tokens: None,
            local: None,
            solve,
        }
    }

    fn claude(model: &str, think: bool) -> ProviderConfig {
        ProviderConfig { model: model.into(), think_on_solve: think, ..cfg() }
    }

    #[test]
    fn haiku_and_sonnet_answer_hints_with_the_least_thinking_their_api_allows() {
        for (model, off) in
            [("claude-haiku-5-5", "disabled"), ("claude-sonnet-5-5", "between_tools")]
        {
            for think in [false, true] {
                let hint = Anthropic.build(&claude(model, think), Some("k"), &ask(false)).body;
                assert_eq!(hint["thinking"], json!({"type": off}), "{model}");
            }
            let solve_off = Anthropic.build(&claude(model, false), Some("k"), &ask(true)).body;
            assert_eq!(solve_off["thinking"], json!({"type": off}), "{model}");
            let solve_on = Anthropic.build(&claude(model, true), Some("k"), &ask(true)).body;
            assert!(solve_on.get("thinking").is_none(), "{model}: Solve keeps adaptive thinking");
        }
    }

    #[test]
    fn opus_and_high_effort_requests_get_no_thinking_field() {
        let opus = Anthropic.build(&claude("claude-opus-5-5", false), Some("k"), &ask(false)).body;
        assert!(opus.get("thinking").is_none(), "Opus cannot turn thinking off");
        for model in ["claude-sonnet-5-5", "claude-haiku-5-5"] {
            for effort in ["xhigh", "max"] {
                let c = ProviderConfig { effort: Some(effort.into()), ..claude(model, false) };
                let body = Anthropic.build(&c, Some("k"), &ask(false)).body;
                assert!(body.get("thinking").is_none(), "{model} at {effort}");
            }
        }
        let high =
            ProviderConfig { effort: Some("high".into()), ..claude("claude-haiku-5-5", false) };
        let body = Anthropic.build(&high, Some("k"), &ask(false)).body;
        assert_eq!(body["thinking"], json!({"type": "disabled"}), "high effort still allows it");
    }

    #[test]
    fn several_images_each_become_a_block_before_the_text() {
        let p = Prompt {
            system: "sys".into(),
            text: "hi".into(),
            images: vec![vec![1, 2, 3], vec![4, 5, 6]],
            max_tokens: None,
            local: None,
            solve: false,
        };
        let r = Anthropic.build(&cfg(), Some("k"), &p);
        let content = &r.body["messages"][0]["content"];
        assert_eq!(content[0]["type"], "image");
        assert_eq!(content[0]["source"]["data"], "AQID");
        assert_eq!(content[1]["type"], "image");
        assert_eq!(content[1]["source"]["data"], "BAUG");
        assert_eq!(content[2]["type"], "text");
        assert_eq!(content[2]["text"], "hi");
        assert!(content[3].is_null());
    }

    #[test]
    fn no_image_means_text_only_and_custom_base_drops_fallbacks() {
        let mut c = cfg();
        c.base_url = Some("http://proxy.local/".into());
        c.effort = None;
        let p = Prompt {
            system: String::new(),
            text: "t".into(),
            images: Vec::new(),
            max_tokens: None,
            local: None,
            solve: false,
        };
        let r = Anthropic.build(&c, None, &p);
        assert_eq!(r.url, "http://proxy.local/v1/messages");
        assert_eq!(r.body["messages"][0]["content"].as_array().unwrap().len(), 1);
        assert!(r.body.get("fallbacks").is_none());
        assert!(r.body.get("output_config").is_none());
        assert_eq!(header(&r, "anthropic-beta"), None);
        assert_eq!(header(&r, "x-api-key"), None);
    }

    #[test]
    fn a_configured_temperature_is_never_sent_to_anthropic() {
        let p = Prompt {
            system: "s".into(),
            text: "t".into(),
            images: Vec::new(),
            max_tokens: None,
            local: None,
            solve: false,
        };
        let r = Anthropic.build(
            &ProviderConfig { temperature: Some(0.5), seed: Some(7), ..cfg() },
            Some("k"),
            &p,
        );
        assert!(r.body.get("temperature").is_none(), "temperature/top_p 400 on the current API");
        assert!(r.body.get("top_p").is_none());
        assert!(r.body.get("seed").is_none());
    }

    #[test]
    fn parses_the_documented_stream() {
        let stream = [
            r#"{"type":"message_start","message":{"id":"msg_1"}}"#,
            r#"{"type":"content_block_start","index":0,"content_block":{"type":"thinking","thinking":""}}"#,
            r#"{"type":"content_block_delta","index":0,"delta":{"type":"thinking_delta","thinking":"hmm"}}"#,
            r#"{"type":"content_block_delta","index":1,"delta":{"type":"text_delta","text":"Hello"}}"#,
            r#"{"type":"ping"}"#,
            r#"{"type":"message_delta","delta":{"stop_reason":"end_turn"},"usage":{"output_tokens":12}}"#,
            r#"{"type":"message_stop"}"#,
        ];
        let got: Vec<Parsed> = stream.iter().map(|d| Anthropic.parse(&ev(d))).collect();
        assert_eq!(
            got,
            vec![
                Parsed::Ignore,
                Parsed::Ignore,
                Parsed::Thinking,
                Parsed::Delta("Hello".into()),
                Parsed::Ignore,
                Parsed::Ignore,
                Parsed::Done
            ]
        );
    }

    #[test]
    fn error_and_refusal_events_are_errors() {
        let e = Anthropic.parse(&ev(
            r#"{"type":"error","error":{"type":"overloaded_error","message":"Overloaded"}}"#,
        ));
        assert_eq!(e, Parsed::Error("overloaded_error: Overloaded".into()));
        let r = Anthropic.parse(&ev(
            r#"{"type":"message_delta","delta":{"stop_reason":"refusal","stop_details":{"category":"cyber"}}}"#,
        ));
        assert_eq!(r, Parsed::Error("the model declined (category: cyber)".into()));
    }

    #[test]
    fn garbage_is_ignored() {
        assert_eq!(Anthropic.parse(&ev("not json")), Parsed::Ignore);
        assert_eq!(Anthropic.parse(&ev("{}")), Parsed::Ignore);
    }
}
