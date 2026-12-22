//! The peak memory of the label listing (`tagged`), measured with
//! `dhat` in a binary of its own so no other test allocates during the
//! measure. No test reaches the network.

mod common;

use std::sync::Arc;

use application::testing::RecordingSink;
use common::*;
use domain::AccountId;
use ports::{MailConnector, MailProvider};
use serde_json::json;
use wiremock::matchers::{method, path};
use wiremock::{Mock, Request, Respond, ResponseTemplate};

#[global_allocator]
static ALLOC: dhat::Alloc = dhat::Alloc;

/// One profiler at a time, even with `--include-ignored`; an async
/// mutex because the guard is held across `.await`.
static ONE: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

/// Budget per listed id at 20,000 ids: one set per label measures
/// about 102 bytes per id; the per-mail entries and index map it
/// replaced (#160) measured about 240.
const BUDGET: usize = 150;

const PAGE: u64 = 500;

/// `pages` pages of 500 distinct Gmail-like ids (16 hex digits), page
/// `n` reached with the token `n`, the last one without a token.
struct Pages {
    pages: u64,
}

impl Respond for Pages {
    fn respond(&self, request: &Request) -> ResponseTemplate {
        let n: u64 = request
            .url
            .query_pairs()
            .find(|(k, _)| k == "pageToken")
            .map_or(0, |(_, v)| v.parse().unwrap());
        let messages: Vec<_> = (0..PAGE)
            .map(|i| json!({"id": format!("{:016x}", n * PAGE + i), "threadId": "t"}))
            .collect();
        let mut body = json!({ "messages": messages });
        if n + 1 < self.pages {
            body["nextPageToken"] = json!((n + 1).to_string());
        }
        json(200, &body.to_string())
    }
}

/// The peak of the heap during `tagged()` over `pages` pages of one tag
/// label, in bytes per listed id.
async fn peak_per_id(pages: u64) -> usize {
    let _one = ONE.lock().await;
    let env = env().await;
    mount_token(&env.server).await;
    Mock::given(method("GET"))
        .and(path("/gmail/v1/users/me/labels"))
        .respond_with(json(
            200,
            r#"{"labels":[{"id":"Label_1","name":"Mailbot/news","type":"user"}]}"#,
        ))
        .mount(&env.server)
        .await;
    Mock::given(method("GET"))
        .and(path("/gmail/v1/users/me/messages"))
        .respond_with(Pages { pages })
        .mount(&env.server)
        .await;
    let provider: Arc<dyn MailProvider> = env
        .connector
        .open(
            AccountId::new(1),
            credentials(),
            Arc::new(RecordingSink::new()),
        )
        .await
        .unwrap();

    let profiler = dhat::Profiler::builder().testing().build();
    let tagged = provider.tagged(&[]).await.unwrap();
    let peak = dhat::HeapStats::get().max_bytes;
    drop(profiler);

    let ids = usize::try_from(pages * PAGE).unwrap();
    assert!(tagged.complete);
    assert_eq!(tagged.keys.len(), 1);
    assert_eq!(tagged.keys[0].1.len(), ids);
    peak / ids
}

#[tokio::test]
async fn tagged_peak_per_id_stays_under_budget() {
    // 20,000 ids: enough to tell the shapes apart, quick under dhat.
    let per_id = peak_per_id(40).await;
    eprintln!("peak at 20,000 ids: {per_id} bytes per id");
    assert!(per_id <= BUDGET, "{per_id} bytes per id");
}

#[tokio::test]
#[ignore = "1,000,000 ids, run by hand for the PR figures"]
async fn tagged_peak_at_the_guard() {
    let per_id = peak_per_id(2_000).await;
    // 1,000,000 ids: bytes per id and MB in total are the same number.
    eprintln!("peak at the guard: {per_id} bytes per id, about {per_id} MB");
}
