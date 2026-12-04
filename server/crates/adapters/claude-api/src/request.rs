//! The Messages API request: body and headers, built without I/O.

use classifier_prompt::{output_schema, render, system_prompt};
use ports::{ClassifyRequest, Secret};
use reqwest::header::{CONTENT_TYPE, HeaderMap, HeaderName, HeaderValue};
use serde_json::{Value, json};

use crate::ClaudeApiConfig;

const MAX_TOKENS: u32 = 4096;
const API_VERSION: &str = "2026-10-21";
const FALLBACK_BETA: &str = "server-side-fallback-2026-07-01";

/// The JSON body. No `temperature` and no `thinking`; `fallbacks` only
/// for a model that has a stronger model to retry with.
pub(crate) fn request_body(config: &ClaudeApiConfig, request: &ClassifyRequest) -> Value {
    let mut body = json!({
        "model": config.model.as_str(),
        "max_tokens": MAX_TOKENS,
        "system": [{
            "type": "text",
            "text": system_prompt(&request.tags, request.language),
            "cache_control": {"type": "ephemeral"},
        }],
        "messages": [{
            "role": "user",
            "content": render(&request.mail, config.max_body_chars),
        }],
        "output_config": {
            "effort": config.effort.as_str(),
            "format": {"type": "json_schema", "schema": output_schema(&request.tags)},
        },
    });
    if config.model.has_fallback() {
        body["fallbacks"] = json!("default");
    }
    body
}

/// The request headers; the key is marked sensitive so it stays out of
/// any debug output.
pub(crate) fn headers(config: &ClaudeApiConfig, key: &Secret) -> HeaderMap {
    let mut map = HeaderMap::new();
    // An unusable key (control characters) yields an empty value: the API
    // then answers 401 and the caller reports an authentication error.
    let mut value =
        HeaderValue::from_str(key.expose()).unwrap_or_else(|_| HeaderValue::from_static(""));
    value.set_sensitive(true);
    map.insert(HeaderName::from_static("x-api-key"), value);
    map.insert(
        HeaderName::from_static("anthropic-version"),
        HeaderValue::from_static(API_VERSION),
    );
    map.insert(CONTENT_TYPE, HeaderValue::from_static("application/json"));
    if config.model.has_fallback() {
        map.insert(
            HeaderName::from_static("anthropic-beta"),
            HeaderValue::from_static(FALLBACK_BETA),
        );
    }
    map
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{ClaudeModel, DEFAULT_BASE_URL, DEFAULT_TIMEOUT, Effort};
    use chrono::{TimeZone, Utc};
    use classifier_prompt::MaxBodyChars;
    use domain::{EmailAddress, Language, default_tags};
    use ports::MailToClassify;

    const KEY: &str = "test-key-not-real";

    fn config(model: ClaudeModel) -> ClaudeApiConfig {
        ClaudeApiConfig {
            api_key: Some(Secret::new(KEY.to_string())),
            model,
            effort: Effort::DEFAULT,
            max_body_chars: MaxBodyChars::DEFAULT,
            base_url: DEFAULT_BASE_URL.parse().unwrap(),
            timeout: DEFAULT_TIMEOUT,
        }
    }

    fn request() -> ClassifyRequest {
        ClassifyRequest {
            mail: MailToClassify {
                sender: Some(EmailAddress::parse("alice@example.com").unwrap()),
                sender_name: Some("Alice".into()),
                recipients: vec![EmailAddress::parse("bob@example.com").unwrap()],
                received_at: Utc.with_ymd_and_hms(2026, 3, 1, 8, 5, 0).unwrap(),
                subject: "Hello".into(),
                has_unsubscribe: false,
                body: "Invented body.".into(),
            },
            tags: default_tags(),
            language: Language::En,
        }
    }

    #[test]
    fn haiku_body_has_no_fallback() {
        let body = request_body(&config(ClaudeModel::Haiku55), &request());
        assert_eq!(body["model"], "claude-haiku-5-5");
        assert!(body.get("fallbacks").is_none());
        assert_eq!(body["output_config"]["effort"], "low");
        assert_eq!(body["max_tokens"], 4096);
        assert!(body.get("temperature").is_none());
        assert!(body.get("thinking").is_none());
    }

    #[test]
    fn opus_body_has_fallback() {
        let body = request_body(&config(ClaudeModel::Opus55), &request());
        assert_eq!(body["fallbacks"], "default");
        assert_eq!(body["model"], "claude-opus-5-5");
    }

    #[test]
    fn body_uses_prompt_crate() {
        let req = request();
        let cfg = config(ClaudeModel::Haiku55);
        let body = request_body(&cfg, &req);
        assert_eq!(body["system"][0]["type"], "text");
        assert_eq!(
            body["system"][0]["text"],
            system_prompt(&req.tags, req.language)
        );
        assert_eq!(body["system"][0]["cache_control"]["type"], "ephemeral");
        assert_eq!(body["messages"][0]["role"], "user");
        assert_eq!(
            body["messages"][0]["content"],
            render(&req.mail, cfg.max_body_chars)
        );
        assert_eq!(body["output_config"]["format"]["type"], "json_schema");
        assert_eq!(
            body["output_config"]["format"]["schema"],
            output_schema(&req.tags)
        );
    }

    #[test]
    fn headers_for_haiku_and_opus() {
        let key = Secret::new(KEY.to_string());
        let haiku = headers(&config(ClaudeModel::Haiku55), &key);
        assert_eq!(haiku["anthropic-version"], "2026-10-21");
        assert_eq!(haiku["content-type"], "application/json");
        assert_eq!(haiku["x-api-key"], KEY);
        assert!(haiku["x-api-key"].is_sensitive());
        assert!(haiku.get("anthropic-beta").is_none());

        let opus = headers(&config(ClaudeModel::Opus55), &key);
        assert_eq!(opus["anthropic-beta"], "server-side-fallback-2026-07-01");
    }

    #[test]
    fn key_with_control_character_does_not_panic_and_stays_sensitive() {
        let key = Secret::new("bad\u{7f}key".to_string());
        let map = headers(&config(ClaudeModel::Haiku55), &key);
        assert!(map["x-api-key"].is_sensitive());
        assert!(map.contains_key("anthropic-version"));
    }

    #[test]
    fn config_debug_hides_key() {
        let shown = format!("{:?}", config(ClaudeModel::Haiku55));
        assert!(!shown.contains(KEY));
    }
}
