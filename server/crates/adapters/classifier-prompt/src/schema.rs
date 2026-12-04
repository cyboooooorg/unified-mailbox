//! The JSON schema the model's answer must follow.

use domain::{Priority, Tag};
use serde_json::{Value, json};

/// Schema of one classification: `category` is one of the tag keys, in
/// input order.
pub fn output_schema(tags: &[Tag]) -> Value {
    let keys: Vec<&str> = tags.iter().map(|tag| tag.key.as_str()).collect();
    let priorities: Vec<&str> = [Priority::High, Priority::Normal, Priority::Low]
        .into_iter()
        .map(Priority::as_code)
        .collect();
    json!({
        "type": "object",
        "additionalProperties": false,
        "required": [
            "category", "priority", "needs_reply", "is_phishing",
            "spam_confidence", "summary", "reason"
        ],
        "properties": {
            "category": { "type": "string", "enum": keys },
            "priority": { "type": "string", "enum": priorities },
            "needs_reply": { "type": "boolean" },
            "is_phishing": { "type": "boolean" },
            "spam_confidence": { "type": "integer" },
            "summary": { "type": "string" },
            "reason": { "type": "string" }
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use domain::default_tags;

    #[test]
    fn schema_enums() {
        let tags = default_tags();
        let schema = output_schema(&tags);
        let keys: Vec<&str> = tags.iter().map(|t| t.key.as_str()).collect();
        assert_eq!(schema["properties"]["category"]["type"], "string");
        assert_eq!(schema["properties"]["category"]["enum"], json!(keys));
        assert_eq!(
            schema["properties"]["priority"]["enum"],
            json!(["high", "normal", "low"])
        );
        assert_eq!(schema["required"].as_array().unwrap().len(), 7);
        assert_eq!(schema["additionalProperties"], json!(false));
        assert_eq!(schema["type"], "object");
        assert_eq!(schema["properties"]["needs_reply"]["type"], "boolean");
        assert_eq!(schema["properties"]["is_phishing"]["type"], "boolean");
        assert_eq!(schema["properties"]["spam_confidence"]["type"], "integer");
        assert_eq!(schema["properties"]["summary"]["type"], "string");
        assert_eq!(schema["properties"]["reason"]["type"], "string");
    }

    #[test]
    fn schema_category_enum_follows_a_custom_tag_list() {
        let mut tags = default_tags();
        tags.reverse();
        tags.truncate(3);
        let keys: Vec<&str> = tags.iter().map(|t| t.key.as_str()).collect();
        let default_keys: Vec<String> = default_tags()
            .iter()
            .map(|t| t.key.as_str().to_owned())
            .collect();
        assert_ne!(keys, default_keys[..3]);
        let schema = output_schema(&tags);
        assert_eq!(schema["properties"]["category"]["enum"], json!(keys));
    }
}
