mod common;

use axum::body::Body;
use axum::http::Response;
use common::{Harness, harness, json, pair, send_auth, send_with};
use serde_json::{Value, json};

const URI: &str = "/api/v1/tags";

async fn with_body(
    h: &Harness,
    token: &str,
    method: &str,
    uri: &str,
    body: &str,
) -> Response<Body> {
    let bearer = format!("Bearer {token}");
    send_with(
        &h.router,
        method,
        uri,
        &[
            ("authorization", &bearer),
            ("content-type", "application/json"),
        ],
        body.to_owned(),
    )
    .await
}

async fn list(h: &Harness, token: &str) -> Vec<Value> {
    let res = send_auth(&h.router, "GET", URI, token).await;
    assert_eq!(res.status(), 200);
    json(res).await.as_array().unwrap().clone()
}

#[tokio::test]
async fn list_returns_the_seeded_defaults() {
    let h = harness();
    let (_, token) = pair(&h, "Phone").await;
    let tags = list(&h, &token).await;
    assert_eq!(tags.len(), 8);
    assert_eq!(
        tags[0],
        json!({"key":"important","name":null,"description":null,
            "color":"#e8590c","is_default":true,"deletable":true,"mail_count":0})
    );
    let spam = tags.iter().find(|t| t["key"] == "spam").unwrap();
    assert_eq!(spam["deletable"], false);
}

#[tokio::test]
async fn create_returns_201_and_the_tag() {
    let h = harness();
    let (_, token) = pair(&h, "Phone").await;
    let res = with_body(
        &h,
        &token,
        "POST",
        URI,
        r#"{"name":"Travel","description":"Trips."}"#,
    )
    .await;
    assert_eq!(res.status(), 201);
    let tag = json(res).await;
    assert_eq!(tag["key"], "travel");
    assert_eq!(tag["name"], "Travel");
    assert_eq!(tag["color"], "#868e96");
    assert_eq!(tag["is_default"], false);
    assert_eq!(list(&h, &token).await.len(), 9);
}

#[tokio::test]
async fn create_records_the_calling_device() {
    let h = harness();
    let (device_id, token) = pair(&h, "Phone").await;
    let res = with_body(
        &h,
        &token,
        "POST",
        URI,
        r#"{"name":"Travel","description":"Trips."}"#,
    )
    .await;
    assert_eq!(res.status(), 201);
    let entries = h.tags.audit_entries();
    assert_eq!(entries.len(), 1);
    let actor = &entries[0].actor;
    assert_eq!(actor.id, Some(device_id.to_string()));
    assert_eq!(actor.label.as_deref(), Some("Phone"));
}

#[tokio::test]
async fn create_duplicate_name_is_409_tag_name_taken() {
    let h = harness();
    let (_, token) = pair(&h, "Phone").await;
    let body = r#"{"name":"Travel","description":"Trips."}"#;
    assert_eq!(with_body(&h, &token, "POST", URI, body).await.status(), 201);
    let res = with_body(&h, &token, "POST", URI, body).await;
    assert_eq!(res.status(), 409);
    assert_eq!(json(res).await["error"]["code"], "tag_name_taken");
}

#[tokio::test]
async fn create_empty_name_is_422_with_code_message() {
    let h = harness();
    let (_, token) = pair(&h, "Phone").await;
    let res = with_body(
        &h,
        &token,
        "POST",
        URI,
        r#"{"name":"  ","description":"Trips."}"#,
    )
    .await;
    assert_eq!(res.status(), 422);
    let body = json(res).await;
    assert_eq!(body["error"]["code"], "invalid_request");
    assert_eq!(body["error"]["message"], "tag_name_empty");
}

#[tokio::test]
async fn update_resets_a_default_with_null() {
    let h = harness();
    let (_, token) = pair(&h, "Phone").await;
    let uri = "/api/v1/tags/work";
    let res = with_body(
        &h,
        &token,
        "PUT",
        uri,
        r##"{"name":"Office","description":null,"color":"#1971c2"}"##,
    )
    .await;
    assert_eq!(res.status(), 200);
    assert_eq!(json(res).await["name"], "Office");
    let res = with_body(
        &h,
        &token,
        "PUT",
        uri,
        r##"{"name":null,"description":null,"color":"#1971c2"}"##,
    )
    .await;
    assert_eq!(res.status(), 200);
    assert!(json(res).await["name"].is_null());
}

#[tokio::test]
async fn update_with_missing_name_field_is_422() {
    let h = harness();
    let (_, token) = pair(&h, "Phone").await;
    let res = with_body(
        &h,
        &token,
        "PUT",
        "/api/v1/tags/work",
        r##"{"description":null,"color":"#1971c2"}"##,
    )
    .await;
    assert_eq!(res.status(), 422);
    assert_eq!(json(res).await["error"]["code"], "invalid_request");
}

#[tokio::test]
async fn update_user_tag_with_null_name_is_422() {
    let h = harness();
    let (_, token) = pair(&h, "Phone").await;
    with_body(
        &h,
        &token,
        "POST",
        URI,
        r#"{"name":"Travel","description":"Trips."}"#,
    )
    .await;
    let res = with_body(
        &h,
        &token,
        "PUT",
        "/api/v1/tags/travel",
        r##"{"name":null,"description":"Trips.","color":"#1971c2"}"##,
    )
    .await;
    assert_eq!(res.status(), 422);
    let body = json(res).await;
    assert_eq!(body["error"]["code"], "invalid_request");
    assert_eq!(body["error"]["message"], "tag_text_required");
}

#[tokio::test]
async fn unknown_or_malformed_key_is_404() {
    let h = harness();
    let (_, token) = pair(&h, "Phone").await;
    for key in ["nope", "Bad%20Key", "unknown"] {
        let uri = format!("/api/v1/tags/{key}");
        let res = with_body(
            &h,
            &token,
            "PUT",
            &uri,
            r##"{"name":"Name","description":"Text","color":"#1971c2"}"##,
        )
        .await;
        assert_eq!(res.status(), 404, "PUT {key}");
        assert_eq!(json(res).await["error"]["code"], "not_found");
        let res = send_auth(&h.router, "DELETE", &uri, &token).await;
        assert_eq!(res.status(), 404, "DELETE {key}");
        assert_eq!(json(res).await["error"]["code"], "not_found");
    }
}

#[tokio::test]
async fn delete_spam_is_409_tag_protected() {
    let h = harness();
    let (_, token) = pair(&h, "Phone").await;
    let res = send_auth(&h.router, "DELETE", "/api/v1/tags/spam", &token).await;
    assert_eq!(res.status(), 409);
    assert_eq!(json(res).await["error"]["code"], "tag_protected");
}

#[tokio::test]
async fn delete_returns_204_and_the_tag_is_gone() {
    let h = harness();
    let (_, token) = pair(&h, "Phone").await;
    let res = send_auth(
        &h.router,
        "DELETE",
        "/api/v1/tags/promotion?move_to=work",
        &token,
    )
    .await;
    assert_eq!(res.status(), 204);
    let res = send_auth(&h.router, "DELETE", "/api/v1/tags/personal", &token).await;
    assert_eq!(res.status(), 204);
    let keys: Vec<String> = list(&h, &token)
        .await
        .iter()
        .map(|t| t["key"].as_str().unwrap().to_owned())
        .collect();
    assert_eq!(keys.len(), 6);
    assert!(!keys.contains(&"promotion".to_owned()));
    assert!(!keys.contains(&"personal".to_owned()));
}

#[tokio::test]
async fn delete_with_invalid_move_to_is_422() {
    let h = harness();
    let (_, token) = pair(&h, "Phone").await;
    for target in ["nope", "promotion", "unknown"] {
        let uri = format!("/api/v1/tags/promotion?move_to={target}");
        let res = send_auth(&h.router, "DELETE", &uri, &token).await;
        assert_eq!(res.status(), 422, "{target}");
        assert_eq!(json(res).await["error"]["code"], "invalid_request");
    }
    assert_eq!(list(&h, &token).await.len(), 8);
}

#[tokio::test]
async fn delete_with_empty_move_to_is_422() {
    let h = harness();
    let (_, token) = pair(&h, "Phone").await;
    let res = send_auth(
        &h.router,
        "DELETE",
        "/api/v1/tags/promotion?move_to=",
        &token,
    )
    .await;
    assert_eq!(res.status(), 422);
    assert_eq!(json(res).await["error"]["code"], "invalid_request");
    assert_eq!(list(&h, &token).await.len(), 8);
}

#[tokio::test]
async fn every_tag_route_needs_a_token() {
    let h = harness();
    for (method, uri) in [
        ("GET", URI),
        ("POST", URI),
        ("PUT", "/api/v1/tags/work"),
        ("DELETE", "/api/v1/tags/work"),
    ] {
        let res = send_with(
            &h.router,
            method,
            uri,
            &[("content-type", "application/json")],
            "{}",
        )
        .await;
        assert_eq!(res.status(), 401, "{method} {uri}");
    }
}

#[tokio::test]
async fn delete_archive_tag_is_409_tag_in_use() {
    let h = harness();
    let (_, token) = pair(&h, "Phone").await;
    let res = send_auth(&h.router, "DELETE", "/api/v1/tags/newsletter", &token).await;
    assert_eq!(res.status(), 409);
    assert_eq!(json(res).await["error"]["code"], "tag_in_use");
    assert_eq!(list(&h, &token).await.len(), 8);
}

#[tokio::test]
async fn delete_with_a_bad_query_string_is_422_with_the_api_error() {
    let h = harness();
    let (_, token) = pair(&h, "Phone").await;
    let res = send_auth(
        &h.router,
        "DELETE",
        "/api/v1/tags/promotion?move_to=a&move_to=b",
        &token,
    )
    .await;
    assert_eq!(res.status(), 422);
    assert_eq!(json(res).await["error"]["code"], "invalid_request");
    assert_eq!(list(&h, &token).await.len(), 8);
}

#[tokio::test]
async fn update_to_another_tags_name_is_409_tag_name_taken() {
    let h = harness();
    let (_, token) = pair(&h, "Phone").await;
    with_body(
        &h,
        &token,
        "POST",
        URI,
        r#"{"name":"Travel","description":"Trips."}"#,
    )
    .await;
    let res = with_body(
        &h,
        &token,
        "PUT",
        "/api/v1/tags/work",
        r##"{"name":"Office","description":null,"color":"#1971c2"}"##,
    )
    .await;
    assert_eq!(res.status(), 200);
    let res = with_body(
        &h,
        &token,
        "PUT",
        "/api/v1/tags/travel",
        r##"{"name":"OFFICE","description":"Trips.","color":"#1971c2"}"##,
    )
    .await;
    assert_eq!(res.status(), 409);
    assert_eq!(json(res).await["error"]["code"], "tag_name_taken");
}

#[tokio::test]
async fn update_with_an_invalid_color_is_422() {
    let h = harness();
    let (_, token) = pair(&h, "Phone").await;
    let res = with_body(
        &h,
        &token,
        "PUT",
        "/api/v1/tags/work",
        r#"{"name":"Office","description":"Text","color":"red"}"#,
    )
    .await;
    assert_eq!(res.status(), 422);
    assert_eq!(json(res).await["error"]["code"], "invalid_request");
}

#[tokio::test]
async fn update_sets_name_description_and_color_and_keeps_the_key() {
    let h = harness();
    let (_, token) = pair(&h, "Phone").await;
    let res = with_body(
        &h,
        &token,
        "PUT",
        "/api/v1/tags/work",
        r##"{"name":"Office","description":"Desk jobs.","color":"#AABBCC"}"##,
    )
    .await;
    assert_eq!(res.status(), 200);
    let tag = json(res).await;
    assert_eq!(tag["key"], "work");
    assert_eq!(tag["name"], "Office");
    assert_eq!(tag["description"], "Desk jobs.");
    assert_eq!(tag["color"], "#aabbcc");
    let stored = list(&h, &token).await;
    let work = stored.iter().find(|t| t["key"] == "work").unwrap();
    assert_eq!(work["name"], "Office");
}

#[tokio::test]
async fn identical_update_answers_200_twice_and_records_one_entry() {
    let h = harness();
    let (_, token) = pair(&h, "Phone").await;
    let body = r##"{"name":"Office","description":"Desk jobs.","color":"#aabbcc"}"##;
    for _ in 0..2 {
        let res = with_body(&h, &token, "PUT", "/api/v1/tags/work", body).await;
        assert_eq!(res.status(), 200);
        let tag = json(res).await;
        assert_eq!(tag["key"], "work");
        assert_eq!(tag["name"], "Office");
    }
    assert_eq!(h.tags.audit_entries().len(), 1);
}

#[tokio::test]
async fn update_records_the_calling_device() {
    let h = harness();
    let (device_id, token) = pair(&h, "Phone").await;
    let body = r##"{"name":"Office","description":"Desk jobs.","color":"#aabbcc"}"##;
    let res = with_body(&h, &token, "PUT", "/api/v1/tags/work", body).await;
    assert_eq!(res.status(), 200);
    let entries = h.tags.audit_entries();
    assert_eq!(entries.len(), 1);
    assert_eq!(entries[0].actor.id, Some(device_id.to_string()));
    assert_eq!(entries[0].actor.label.as_deref(), Some("Phone"));
}

#[tokio::test]
async fn delete_records_the_calling_device() {
    let h = harness();
    let (device_id, token) = pair(&h, "Phone").await;
    let res = send_auth(&h.router, "DELETE", "/api/v1/tags/personal", &token).await;
    assert_eq!(res.status(), 204);
    let entries = h.tags.audit_entries();
    assert_eq!(entries.len(), 1);
    assert_eq!(entries[0].actor.id, Some(device_id.to_string()));
    assert_eq!(entries[0].actor.label.as_deref(), Some("Phone"));
}
