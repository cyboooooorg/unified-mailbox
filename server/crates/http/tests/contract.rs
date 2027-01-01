use http_api::openapi;
use serde_json::{Value, json};

#[test]
fn contract_is_current() {
    let committed: Value = serde_json::from_str(
        &std::fs::read_to_string(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../../api/openapi.json"
        ))
        .expect("api/openapi.json exists; run: mise run openapi"),
    )
    .expect("api/openapi.json is JSON");
    assert_eq!(
        committed,
        serde_json::to_value(openapi()).unwrap(),
        "api/openapi.json is stale; run: mise run openapi"
    );
}

#[test]
fn public_routes_declare_no_security() {
    let doc = serde_json::to_value(openapi()).unwrap();
    assert_eq!(doc["security"], json!([{"bearer": []}]));
    assert_eq!(
        doc["components"]["securitySchemes"]["bearer"]["scheme"],
        "bearer"
    );
    assert_eq!(
        doc["paths"]["/api/v1/health"]["get"]["security"],
        json!([{}])
    );
    assert_eq!(
        doc["paths"]["/api/v1/pairing"]["post"]["security"],
        json!([{}])
    );
    for path in [
        "/api/v1/mail-views/document",
        "/api/v1/mail-views/image",
        "/api/v1/attachments/download",
    ] {
        assert_eq!(doc["paths"][path]["get"]["security"], json!([{}]), "{path}");
    }
}

#[test]
fn error_codes_are_an_enum_in_the_contract() {
    let doc = serde_json::to_value(openapi()).unwrap();
    assert_eq!(
        doc["components"]["schemas"]["ErrorCode"]["enum"],
        json!([
            "invalid_pairing_code",
            "unauthorized",
            "not_found",
            "method_not_allowed",
            "payload_too_large",
            "unsupported_media_type",
            "invalid_request",
            "tag_name_taken",
            "tag_protected",
            "tag_in_use",
            "trusted_sender_exists",
            "trusted_sender_from_config",
            "provider_not_configured",
            "provider_uses_password",
            "login_refused",
            "server_unsupported",
            "provider_unavailable",
            "account_exists",
            "account_removing",
            "confirmation_required",
            "formatted_view_refused",
            "mail_missing",
            "move_already_undone",
            "no_conversation",
            "mail_sent",
            "sender_not_verified",
            "unknown_tag",
            "attachment_not_found",
            "attachment_too_large",
            "attachment_not_downloadable",
            "internal"
        ])
    );
}

#[test]
fn contract_is_user_facing() {
    let doc = serde_json::to_value(openapi()).unwrap();
    let mut ids = Vec::new();
    for (path, item) in doc["paths"].as_object().unwrap() {
        for (method, op) in item.as_object().unwrap() {
            ids.push(format!("{method} {path} {}", op["operationId"]));
        }
    }
    ids.sort();
    assert_eq!(
        ids,
        [
            r#"delete /api/v1/accounts/{id} "remove_account""#,
            r#"delete /api/v1/devices/{id} "revoke_device""#,
            r#"delete /api/v1/tags/{key} "delete_tag""#,
            r#"delete /api/v1/trusted-senders/{pattern} "remove_trusted_sender""#,
            r#"get /api/v1/accounts "list_accounts""#,
            r#"get /api/v1/attachments/download "download_attachment""#,
            r#"get /api/v1/audit "list_audit""#,
            r#"get /api/v1/classifier/status "get_classifier_status""#,
            r#"get /api/v1/codes "list_codes""#,
            r#"get /api/v1/conversations "list_conversations""#,
            r#"get /api/v1/devices "list_devices""#,
            r#"get /api/v1/events "stream_events""#,
            r#"get /api/v1/folders "list_mail_folders""#,
            r#"get /api/v1/health "get_health""#,
            r#"get /api/v1/jobs "list_jobs""#,
            r#"get /api/v1/jobs/{id} "get_job""#,
            r#"get /api/v1/mail-views/document "get_mail_document""#,
            r#"get /api/v1/mail-views/image "get_mail_image""#,
            r#"get /api/v1/mails "list_mails""#,
            r#"get /api/v1/mails/archive-sender "count_sender_to_archive""#,
            r#"get /api/v1/mails/counts "count_mails""#,
            r#"get /api/v1/mails/senders "count_senders""#,
            r#"get /api/v1/mails/{id} "get_mail""#,
            r#"get /api/v1/mails/{id}/attachments "list_attachments""#,
            r#"get /api/v1/mails/{id}/conversation "get_conversation""#,
            r#"get /api/v1/mails/{id}/trust-sender "preview_trust_sender""#,
            r#"get /api/v1/settings/language "get_language""#,
            r#"get /api/v1/settings/mode "get_mode""#,
            r#"get /api/v1/sync "get_sync""#,
            r#"get /api/v1/tags "list_tags""#,
            r#"get /api/v1/trusted-senders "list_trusted_senders""#,
            r#"post /api/v1/accounts/connect "connect_account""#,
            r#"post /api/v1/accounts/imap "connect_imap_account""#,
            r#"post /api/v1/accounts/{id}/reconnect "reconnect_account""#,
            r#"post /api/v1/accounts/{id}/reconnect/imap "reconnect_imap_account""#,
            r#"post /api/v1/devices/pairing-codes "create_pairing_code""#,
            r#"post /api/v1/mails/archive-sender "archive_sender""#,
            r#"post /api/v1/mails/confirm-spam "confirm_spam""#,
            r#"post /api/v1/mails/leave-out "leave_out_mails""#,
            r#"post /api/v1/mails/lock "lock_mails""#,
            r#"post /api/v1/mails/move "move_mails""#,
            r#"post /api/v1/mails/moves/{job_id}/undo "undo_move""#,
            r#"post /api/v1/mails/read "mark_mails_read""#,
            r#"post /api/v1/mails/settle "settle_mails""#,
            r#"post /api/v1/mails/{id}/attachment-links "create_attachment_link""#,
            r#"post /api/v1/mails/{id}/trust-sender "trust_sender""#,
            r#"post /api/v1/mails/{id}/view "open_mail_view""#,
            r#"post /api/v1/pairing "pair_device""#,
            r#"post /api/v1/sync "request_sync""#,
            r#"post /api/v1/sync/resync "request_resync""#,
            r#"post /api/v1/sync/watch "watch_mails""#,
            r#"post /api/v1/tags "create_tag""#,
            r#"post /api/v1/trusted-senders "add_trusted_sender""#,
            r#"put /api/v1/accounts/{id}/history "set_account_history""#,
            r#"put /api/v1/mails/{id}/lock "lock_mail""#,
            r#"put /api/v1/mails/{id}/mute "mute_mail""#,
            r#"put /api/v1/mails/{id}/phishing "flag_phishing""#,
            r#"put /api/v1/mails/{id}/read "mark_mail_read""#,
            r#"put /api/v1/mails/{id}/tag "correct_tag""#,
            r#"put /api/v1/settings/language "set_language""#,
            r#"put /api/v1/settings/mode "set_mode""#,
            r#"put /api/v1/sync/paused "set_sync_paused""#,
            r#"put /api/v1/tags/{key} "update_tag""#,
        ]
    );
    assert!(!doc.to_string().contains("Debug"));
    let required = doc["components"]["schemas"]["DeviceDto"]["required"]
        .as_array()
        .unwrap();
    assert!(required.iter().any(|f| f == "last_seen_at"));
    let required = doc["components"]["schemas"]["AccountDto"]["required"]
        .as_array()
        .unwrap();
    for field in ["last_error", "last_sync_at", "prune"] {
        assert!(required.iter().any(|f| f == field), "{field}");
    }
}

#[test]
fn event_schema_is_a_tagged_one_of() {
    let doc = serde_json::to_value(openapi()).unwrap();
    assert_eq!(
        doc["components"]["schemas"]["EventDto"]["discriminator"],
        serde_json::json!({"propertyName": "type"})
    );
    let variants = doc["components"]["schemas"]["EventDto"]["oneOf"]
        .as_array()
        .expect("EventDto is a oneOf");
    let mut types: Vec<&str> = variants
        .iter()
        .map(|v| {
            assert!(
                v["required"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .any(|f| f == "type"),
                "{v}"
            );
            v["properties"]["type"]["enum"][0].as_str().unwrap()
        })
        .collect();
    types.sort();
    assert_eq!(
        types,
        [
            "accounts_changed",
            "classifier_budget",
            "codes_changed",
            "device_paired",
            "device_revoked",
            "job",
            "mails_changed",
            "resync",
            "settings_changed",
            "sync_changed",
            "tags_changed",
            "trusted_senders_changed"
        ]
    );
    let events = &doc["paths"]["/api/v1/events"]["get"]["responses"]["200"]["content"];
    assert!(events.get("text/event-stream").is_some(), "{events}");
}

#[test]
fn nullable_language_keeps_its_description_on_the_property() {
    let doc = serde_json::to_value(openapi()).unwrap();
    let language = &doc["components"]["schemas"]["LanguageSettingDto"]["properties"]["language"];
    let description = language["description"]
        .as_str()
        .unwrap_or_else(|| panic!("no description on the property: {language}"));
    assert!(
        description.contains("`null` until the user chooses one"),
        "{description}"
    );
    let branches = language["oneOf"].as_array().expect("language is a oneOf");
    assert!(branches.iter().any(|b| b["type"] == "null"), "{language}");
}

/// utoipa 5 puts the doc comment of an `Option` of a `$ref` on the `$ref`
/// branch of its `oneOf`, where generated clients drop it (#81).
#[test]
fn no_one_of_branch_carries_a_description_beside_a_ref() {
    fn walk(value: &serde_json::Value, path: &str, found: &mut Vec<String>) {
        match value {
            Value::Object(map) => {
                for branch in map
                    .get("oneOf")
                    .and_then(Value::as_array)
                    .into_iter()
                    .flatten()
                {
                    if branch.get("$ref").is_some() && branch.get("description").is_some() {
                        found.push(format!("{path}: {branch}"));
                    }
                }
                for (key, child) in map {
                    walk(child, &format!("{path}/{key}"), found);
                }
            }
            Value::Array(items) => {
                for (i, child) in items.iter().enumerate() {
                    walk(child, &format!("{path}/{i}"), found);
                }
            }
            _ => {}
        }
    }
    let doc = serde_json::to_value(openapi()).unwrap();
    let mut found = Vec::new();
    walk(&doc, "", &mut found);
    assert!(
        found.is_empty(),
        "descriptions lost on a $ref branch; put `inline` on the field:\n{}",
        found.join("\n")
    );
}

#[test]
fn resync_body_is_optional_and_not_nullable() {
    let doc = serde_json::to_value(openapi()).unwrap();
    let body = &doc["paths"]["/api/v1/sync/resync"]["post"]["requestBody"];
    assert_eq!(
        body["content"]["application/json"]["schema"],
        json!({"$ref": "#/components/schemas/ResyncRequest"})
    );
    assert_ne!(body["required"], json!(true));
}
