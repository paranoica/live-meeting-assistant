use base64::Engine;
use serde_json::{Value, json};

use super::sse::SseEvent;
use super::{Dialect, HttpRequest, Parsed, Prompt, ProviderConfig, merge_extra};

pub const DEFAULT_BASE_URL: &str = "https://api.openai.com/v1";

pub struct OpenAi;

impl Dialect for OpenAi {
    fn build(&self, cfg: &ProviderConfig, key: Option<&str>, prompt: &Prompt) -> HttpRequest {
        let base = cfg.base_url.as_deref().unwrap_or(DEFAULT_BASE_URL).trim_end_matches('/');
        let user = if prompt.images.is_empty() {
            json!(prompt.text)
        } else {
            let mut parts = vec![json!({"type": "text", "text": prompt.text})];
            for png in &prompt.images {
                parts.push(json!({"type": "image_url", "image_url": {
                    "url": format!(
                        "data:image/png;base64,{}",
                        base64::engine::general_purpose::STANDARD.encode(png)
                    )
                }}));
            }
            json!(parts)
        };
        let mut messages = Vec::new();
        if !prompt.system.is_empty() {
            messages.push(json!({"role": "system", "content": prompt.system}));
        }
        messages.push(json!({"role": "user", "content": user}));
        let mut body = json!({"model": cfg.model, "stream": true, "messages": messages});

        let local = crate::local::is_ollama(cfg).then_some(crate::local::ANSWER_TOKENS);
        if let Some(max) = cfg.max_tokens.or(prompt.max_tokens).or(local) {
            body["max_tokens"] = json!(max);
        }
        if let Some(temp) = cfg.temperature {
            body["temperature"] = json!(temp);
        }
        if let Some(seed) = cfg.seed {
            body["seed"] = json!(seed);
        }
        let think = prompt.solve && cfg.think_on_solve;
        if is_deepseek(cfg) {
            body["thinking"] = json!({"type": if think { "enabled" } else { "disabled" }});
        }
        if !think && (skips_reasoning(cfg) || local.is_some()) {
            body["reasoning_effort"] = json!("none");
        }
        merge_extra(&mut body, cfg.extra_body.as_ref());
        let mut headers = vec![("content-type".to_owned(), "application/json".to_owned())];
        if let Some(key) = key {
            headers.push(("authorization".to_owned(), format!("Bearer {key}")));
        }
        HttpRequest { url: format!("{base}/chat/completions"), headers, body }
    }

    fn check(&self, cfg: &ProviderConfig, key: Option<&str>) -> HttpRequest {
        let base = cfg.base_url.as_deref().unwrap_or(DEFAULT_BASE_URL).trim_end_matches('/');
        let mut headers: Vec<(String, String)> = Vec::new();
        if let Some(key) = key {
            headers.push(("authorization".to_owned(), format!("Bearer {key}")));
        }
        HttpRequest { url: format!("{base}/models"), headers, body: Value::Null }
    }

    fn parse(&self, event: &SseEvent) -> Parsed {
        let data = event.data.trim();
        if data == "[DONE]" {
            return Parsed::Done;
        }
        let Ok(v) = serde_json::from_str::<Value>(data) else {
            return Parsed::Ignore;
        };
        if let Some(msg) = v.pointer("/error/message").and_then(Value::as_str) {
            return Parsed::Error(msg.to_owned());
        }
        let choice = &v["choices"][0];
        if choice["finish_reason"] == "content_filter" {
            return Parsed::Error("the provider filtered the answer".into());
        }
        let delta = &choice["delta"];
        let content = delta["content"].as_str();
        if let Some(text) = content.filter(|t| !t.is_empty()) {
            return Parsed::Delta(text.to_owned());
        }
        let thinking = ["reasoning_content", "reasoning"]
            .iter()
            .any(|k| delta[k].as_str().is_some_and(|t| !t.is_empty()));
        match content {
            _ if thinking => Parsed::Thinking,
            Some(text) => Parsed::Delta(text.to_owned()),
            None => Parsed::Ignore,
        }
    }
}

/// DeepSeek reasons before it answers unless told not to; other OpenAI-compatible servers
/// may reject the field, so it goes to DeepSeek alone.
pub fn is_deepseek(cfg: &ProviderConfig) -> bool {
    cfg.base_url
        .as_deref()
        .and_then(|u| reqwest::Url::parse(u).ok())
        .is_some_and(|u| u.host_str() == Some("api.deepseek.com"))
}

/// OpenAI models that accept `reasoning_effort: "none"`.
pub(crate) fn skips_reasoning(cfg: &ProviderConfig) -> bool {
    let base = cfg.base_url.as_deref().unwrap_or(DEFAULT_BASE_URL);
    let host = reqwest::Url::parse(base).ok().and_then(|u| u.host_str().map(str::to_owned));
    cfg.kind == super::Kind::Openai
        && host.as_deref() == Some("api.openai.com")
        && matches!(cfg.model.as_str(), "gpt-6.1-terra" | "gpt-6-luna")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::llm::Kind;

    fn cfg() -> ProviderConfig {
        ProviderConfig {
            name: "deepseek".into(),
            kind: Kind::Openai,
            model: "deepseek-chat".into(),
            base_url: Some("https://api.deepseek.com/".into()),
            api_key_env: Some("DEEPSEEK_API_KEY".into()),
            images: false,
            max_tokens: Some(1000),
            effort: None,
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

    #[test]
    fn text_only_request_is_a_plain_string_with_bearer_auth() {
        let p = Prompt {
            system: "s".into(),
            text: "q".into(),
            images: Vec::new(),
            max_tokens: None,
            local: None,
            solve: false,
        };
        let r = OpenAi.build(&cfg(), Some("k"), &p);
        assert_eq!(r.url, "https://api.deepseek.com/chat/completions");
        assert!(r.headers.contains(&("authorization".into(), "Bearer k".into())));
        assert_eq!(r.body["messages"][0]["role"], "system");
        assert_eq!(r.body["messages"][1]["content"], "q");
        assert_eq!(r.body["max_tokens"], 1000);
    }

    #[test]
    fn sampling_settings_go_into_the_body_only_when_set() {
        let p = Prompt {
            system: "s".into(),
            text: "q".into(),
            images: Vec::new(),
            max_tokens: None,
            local: None,
            solve: false,
        };
        let r = OpenAi.build(
            &ProviderConfig { temperature: Some(0.5), seed: Some(7), ..cfg() },
            None,
            &p,
        );
        assert_eq!(r.body["temperature"], 0.5);
        assert_eq!(r.body["seed"], 7);
        let r = OpenAi.build(&cfg(), None, &p);
        assert!(r.body.get("temperature").is_none(), "unset temperature is not sent");
        assert!(r.body.get("seed").is_none(), "unset seed is not sent");
    }

    #[test]
    fn a_local_model_answers_within_the_room_left_for_it() {
        let p = Prompt {
            system: String::new(),
            text: "q".into(),
            images: Vec::new(),
            max_tokens: None,
            local: None,
            solve: false,
        };
        let ollama = ProviderConfig {
            base_url: Some("http://127.0.0.1:11434/v1".into()),
            max_tokens: None,
            ..cfg()
        };
        let r = OpenAi.build(&ollama, None, &p);
        assert_eq!(r.body["max_tokens"], crate::local::ANSWER_TOKENS);
        let r = OpenAi.build(&ProviderConfig { max_tokens: Some(64), ..ollama }, None, &p);
        assert_eq!(r.body["max_tokens"], 64, "the config's own limit wins");
    }

    #[test]
    fn image_goes_as_data_url_and_empty_system_is_dropped() {
        let p = Prompt {
            system: String::new(),
            text: "q".into(),
            images: vec![vec![0xff]],
            max_tokens: None,
            local: None,
            solve: false,
        };
        let r =
            OpenAi.build(&ProviderConfig { base_url: None, max_tokens: None, ..cfg() }, None, &p);
        assert_eq!(r.url, "https://api.openai.com/v1/chat/completions");
        let user = &r.body["messages"][0];
        assert_eq!(user["role"], "user");
        assert_eq!(user["content"][1]["image_url"]["url"], "data:image/png;base64,/w==");
        assert!(r.body.get("max_tokens").is_none());
        assert!(!r.headers.iter().any(|(k, _)| k == "authorization"));
    }

    #[test]
    fn several_images_follow_the_text_in_order() {
        let p = Prompt {
            system: String::new(),
            text: "q".into(),
            images: vec![vec![0xff], vec![0x00]],
            max_tokens: None,
            local: None,
            solve: false,
        };
        let r = OpenAi.build(&cfg(), Some("k"), &p);
        let content = &r.body["messages"][0]["content"];
        assert_eq!(content[0]["text"], "q");
        assert_eq!(content[1]["image_url"]["url"], "data:image/png;base64,/w==");
        assert_eq!(content[2]["image_url"]["url"], "data:image/png;base64,AA==");
        assert!(content[3].is_null());
    }

    #[test]
    fn parses_deltas_done_and_errors() {
        assert_eq!(
            OpenAi.parse(&ev(r#"{"choices":[{"delta":{"content":"Hi"}}]}"#)),
            Parsed::Delta("Hi".into())
        );
        assert_eq!(
            OpenAi.parse(&ev(r#"{"choices":[{"delta":{"role":"assistant"}}]}"#)),
            Parsed::Ignore
        );
        assert_eq!(
            OpenAi.parse(&ev(r#"{"choices":[{"delta":{"reasoning_content":"..."}}]}"#)),
            Parsed::Thinking
        );
        assert_eq!(
            OpenAi.parse(&ev(r#"{"choices":[{"delta":{"reasoning":"..."}}]}"#)),
            Parsed::Thinking
        );
        assert_eq!(
            OpenAi.parse(&ev(r#"{"choices":[{"delta":{"content":"","reasoning":"..."}}]}"#)),
            Parsed::Thinking
        );
        assert_eq!(
            OpenAi.parse(&ev(r#"{"choices":[{"delta":{"content":"","reasoning_content":""}}]}"#)),
            Parsed::Delta(String::new())
        );
        assert_eq!(OpenAi.parse(&ev("[DONE]")), Parsed::Done);
        assert_eq!(
            OpenAi.parse(&ev(r#"{"error":{"message":"Insufficient Balance"}}"#)),
            Parsed::Error("Insufficient Balance".into())
        );
        assert_eq!(OpenAi.parse(&ev(r#"{"choices":[]}"#)), Parsed::Ignore);
    }

    fn ask(solve: bool) -> Prompt {
        Prompt {
            system: "s".into(),
            text: "q".into(),
            images: Vec::new(),
            max_tokens: None,
            local: None,
            solve,
        }
    }

    #[test]
    fn deepseek_answers_hints_without_thinking_even_with_the_toggle_on() {
        let on = ProviderConfig { think_on_solve: true, ..cfg() };
        for c in [cfg(), on] {
            let body = OpenAi.build(&c, Some("k"), &ask(false)).body;
            assert_eq!(body["thinking"], serde_json::json!({"type": "disabled"}));
        }
    }

    #[test]
    fn deepseek_thinks_on_a_solve_only_when_the_toggle_is_on() {
        let off = OpenAi.build(&cfg(), Some("k"), &ask(true)).body;
        assert_eq!(off["thinking"], serde_json::json!({"type": "disabled"}));
        let on = ProviderConfig { think_on_solve: true, ..cfg() };
        let body = OpenAi.build(&on, Some("k"), &ask(true)).body;
        assert_eq!(body["thinking"], serde_json::json!({"type": "enabled"}));
    }

    #[test]
    fn other_openai_compatible_providers_get_no_thinking_field() {
        for base in
            ["https://api.openai.com/v1", "http://127.0.0.1:11434/v1", "https://api.x.ai/v1"]
        {
            let c = ProviderConfig { base_url: Some(base.into()), think_on_solve: true, ..cfg() };
            for solve in [false, true] {
                let body = OpenAi.build(&c, Some("k"), &ask(solve)).body;
                assert!(body.get("thinking").is_none(), "{base} must not get a thinking field");
            }
        }
    }

    fn openai(model: &str, base: Option<&str>) -> ProviderConfig {
        ProviderConfig {
            name: "openai".into(),
            model: model.into(),
            base_url: base.map(str::to_owned),
            ..cfg()
        }
    }

    #[test]
    fn openai_models_that_can_skip_reasoning_skip_it_on_hints() {
        for model in ["gpt-6.1-terra", "gpt-6-luna"] {
            for base in [None, Some("https://api.openai.com/v1/")] {
                let c = openai(model, base);
                assert_eq!(
                    OpenAi.build(&c, Some("k"), &ask(false)).body["reasoning_effort"],
                    "none"
                );
                assert_eq!(
                    OpenAi.build(&c, Some("k"), &ask(true)).body["reasoning_effort"],
                    "none"
                );
                let on = ProviderConfig { think_on_solve: true, ..c };
                assert_eq!(
                    OpenAi.build(&on, Some("k"), &ask(false)).body["reasoning_effort"],
                    "none"
                );
                let solve = OpenAi.build(&on, Some("k"), &ask(true)).body;
                assert!(solve.get("reasoning_effort").is_none(), "Solve keeps the default effort");
            }
        }
    }

    #[test]
    fn models_that_cannot_skip_reasoning_get_no_effort_field() {
        for c in [
            openai("gpt-6.2-sol", None),
            openai("gpt-6.3-astra", None),
            openai("gpt-6.1-terra", Some("https://openrouter.ai/api/v1")),
            openai("grok-4.3", Some("https://api.x.ai/v1")),
            cfg(),
        ] {
            let body = OpenAi.build(&c, Some("k"), &ask(false)).body;
            assert!(body.get("reasoning_effort").is_none(), "{} {:?}", c.model, c.base_url);
        }
    }

    #[test]
    fn a_local_model_never_thinks_on_hints_and_thinks_on_solve_only_when_asked() {
        let local = |think| ProviderConfig {
            name: "ollama".into(),
            model: "qwen3:4b".into(),
            base_url: Some("http://127.0.0.1:11434/v1".into()),
            think_on_solve: think,
            ..cfg()
        };
        for think in [false, true] {
            let hint = OpenAi.build(&local(think), None, &ask(false)).body;
            assert_eq!(hint["reasoning_effort"], "none");
        }
        assert_eq!(OpenAi.build(&local(false), None, &ask(true)).body["reasoning_effort"], "none");
        let solve = OpenAi.build(&local(true), None, &ask(true)).body;
        assert!(solve.get("reasoning_effort").is_none(), "the model's own default decides");
    }

    #[test]
    fn extra_body_still_overrides_the_thinking_field() {
        let mut extra = toml::Table::new();
        extra.insert("thinking".into(), toml::Value::String("custom".into()));
        let c = ProviderConfig { extra_body: Some(extra), ..cfg() };
        assert_eq!(OpenAi.build(&c, Some("k"), &ask(true)).body["thinking"], "custom");
    }
}
