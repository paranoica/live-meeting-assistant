use base64::Engine;
use serde_json::{Value, json};

use super::sse::SseEvent;
use super::{Dialect, HttpRequest, Parsed, Prompt, ProviderConfig, merge_extra};

pub const DEFAULT_BASE_URL: &str = "https://generativelanguage.googleapis.com/v1beta";

pub struct Gemini;

impl Dialect for Gemini {
    fn build(&self, cfg: &ProviderConfig, key: Option<&str>, prompt: &Prompt) -> HttpRequest {
        let base = cfg.base_url.as_deref().unwrap_or(DEFAULT_BASE_URL).trim_end_matches('/');
        let mut parts = vec![json!({"text": prompt.text})];
        for png in &prompt.images {
            parts.push(json!({"inline_data": {
                "mime_type": "image/png",
                "data": base64::engine::general_purpose::STANDARD.encode(png),
            }}));
        }
        let mut body = json!({"contents": [{"role": "user", "parts": parts}]});
        if !prompt.system.is_empty() {
            body["systemInstruction"] = json!({"parts": [{"text": prompt.system}]});
        }
        let mut gc = serde_json::Map::new();
        if let Some(max) = cfg.max_tokens.or(prompt.max_tokens) {
            gc.insert("maxOutputTokens".into(), json!(max));
        }
        if let Some(temp) = cfg.temperature {
            gc.insert("temperature".into(), json!(temp));
        }
        if let Some(seed) = cfg.seed {
            gc.insert("seed".into(), json!(seed));
        }
        if !gc.is_empty() {
            body["generationConfig"] = Value::Object(gc);
        }
        merge_extra(&mut body, cfg.extra_body.as_ref());
        let mut headers = vec![("content-type".to_owned(), "application/json".to_owned())];

        if let Some(key) = key {
            headers.push(("x-goog-api-key".to_owned(), key.to_owned()));
        }
        HttpRequest {
            url: format!("{base}/models/{}:streamGenerateContent?alt=sse", cfg.model),
            headers,
            body,
        }
    }

    fn check(&self, cfg: &ProviderConfig, key: Option<&str>) -> HttpRequest {
        let base = cfg.base_url.as_deref().unwrap_or(DEFAULT_BASE_URL).trim_end_matches('/');
        let mut headers: Vec<(String, String)> = Vec::new();
        if let Some(key) = key {
            headers.push(("x-goog-api-key".to_owned(), key.to_owned()));
        }
        HttpRequest { url: format!("{base}/models"), headers, body: Value::Null }
    }

    fn parse(&self, event: &SseEvent) -> Parsed {
        let Ok(v) = serde_json::from_str::<Value>(&event.data) else {
            return Parsed::Ignore;
        };
        if let Some(msg) = v.pointer("/error/message").and_then(Value::as_str) {
            return Parsed::Error(msg.to_owned());
        }
        if let Some(reason) = v.pointer("/promptFeedback/blockReason").and_then(Value::as_str) {
            return Parsed::Error(format!("the prompt was blocked ({reason})"));
        }
        let candidate = &v["candidates"][0];
        let parts = candidate["content"]["parts"].as_array().map(Vec::as_slice).unwrap_or_default();
        let text: String = parts
            .iter()
            .filter(|p| p["thought"] != true)
            .filter_map(|p| p["text"].as_str())
            .collect();
        if !text.is_empty() {
            return Parsed::Delta(text);
        }
        if parts.iter().any(|p| p["thought"] == true) {
            return Parsed::Thinking;
        }
        match candidate["finishReason"].as_str() {
            Some("SAFETY" | "PROHIBITED_CONTENT" | "BLOCKLIST") => {
                Parsed::Error("the provider blocked the answer".into())
            }
            _ => Parsed::Ignore,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::llm::Kind;

    fn cfg() -> ProviderConfig {
        ProviderConfig {
            name: "gemini".into(),
            kind: Kind::Gemini,
            model: "gemini-flash".into(),
            base_url: None,
            api_key_env: Some("GEMINI_API_KEY".into()),
            images: true,
            max_tokens: Some(512),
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
    fn request_uses_header_key_and_inline_image() {
        let p = Prompt {
            system: "s".into(),
            text: "q".into(),
            images: vec![vec![1]],
            max_tokens: None,
            local: None,
            solve: false,
        };
        let r = Gemini.build(&cfg(), Some("secret"), &p);
        assert_eq!(
            r.url,
            "https://generativelanguage.googleapis.com/v1beta/models/gemini-flash:streamGenerateContent?alt=sse"
        );
        assert!(!r.url.contains("secret"));
        assert!(r.headers.contains(&("x-goog-api-key".into(), "secret".into())));
        assert_eq!(
            r.body["contents"][0]["parts"][0]["text"], "q",
            "Gemini reads text before image"
        );
        assert_eq!(r.body["contents"][0]["parts"][1]["inline_data"]["data"], "AQ==");
        assert_eq!(r.body["systemInstruction"]["parts"][0]["text"], "s");
        assert_eq!(r.body["generationConfig"]["maxOutputTokens"], 512);
    }

    #[test]
    fn several_images_follow_the_text_as_their_own_parts() {
        let p = Prompt {
            system: "s".into(),
            text: "q".into(),
            images: vec![vec![1], vec![2]],
            max_tokens: None,
            local: None,
            solve: false,
        };
        let r = Gemini.build(&cfg(), Some("secret"), &p);
        let parts = &r.body["contents"][0]["parts"];
        assert_eq!(parts[0]["text"], "q");
        assert_eq!(parts[1]["inline_data"]["data"], "AQ==");
        assert_eq!(parts[2]["inline_data"]["data"], "Ag==");
        assert!(parts[3].is_null());
    }

    #[test]
    fn sampling_settings_join_the_generation_config_when_set() {
        let p = Prompt {
            system: "s".into(),
            text: "q".into(),
            images: Vec::new(),
            max_tokens: None,
            local: None,
            solve: false,
        };
        let r = Gemini.build(
            &ProviderConfig { temperature: Some(0.5), seed: Some(7), ..cfg() },
            Some("k"),
            &p,
        );
        assert_eq!(r.body["generationConfig"]["temperature"], 0.5);
        assert_eq!(r.body["generationConfig"]["seed"], 7);
        assert_eq!(r.body["generationConfig"]["maxOutputTokens"], 512);
        let r = Gemini.build(&cfg(), Some("k"), &p);
        assert!(r.body["generationConfig"].get("temperature").is_none(), "unset is not sent");
        assert!(r.body["generationConfig"].get("seed").is_none(), "unset is not sent");
    }

    #[test]
    fn parses_text_skips_thoughts_and_reports_blocks() {
        assert_eq!(
            Gemini.parse(&ev(
                r#"{"candidates":[{"content":{"parts":[{"text":"plan","thought":true},{"text":"Hi"},{"text":"!"}]}}]}"#
            )),
            Parsed::Delta("Hi!".into())
        );
        assert_eq!(
            Gemini.parse(&ev(
                r#"{"candidates":[{"content":{"parts":[{"text":"plan","thought":true}]}}]}"#
            )),
            Parsed::Thinking
        );
        assert_eq!(
            Gemini.parse(&ev(r#"{"candidates":[{"content":{"parts":[]},"finishReason":"STOP"}]}"#)),
            Parsed::Ignore
        );
        assert_eq!(
            Gemini.parse(&ev(r#"{"candidates":[{"finishReason":"SAFETY"}]}"#)),
            Parsed::Error("the provider blocked the answer".into())
        );
        assert_eq!(
            Gemini.parse(&ev(r#"{"promptFeedback":{"blockReason":"OTHER"}}"#)),
            Parsed::Error("the prompt was blocked (OTHER)".into())
        );
        assert_eq!(
            Gemini.parse(&ev(r#"{"error":{"code":400,"message":"API key not valid"}}"#)),
            Parsed::Error("API key not valid".into())
        );
    }
}
