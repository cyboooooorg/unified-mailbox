//! Full-text search over mails, kept in step by triggers.

use sqlx::SqlitePool;

use crate::schema_tests::mail;
use crate::store::test_store;

async fn search(pool: &SqlitePool, query: &str) -> Vec<i64> {
    sqlx::query_scalar("SELECT rowid FROM mails_fts WHERE mails_fts MATCH ? ORDER BY rowid")
        .bind(query)
        .fetch_all(pool)
        .await
        .unwrap()
}

async fn exec(pool: &SqlitePool, sql: &str) {
    sqlx::query(sql).execute(pool).await.unwrap();
}

async fn account(pool: &SqlitePool) -> i64 {
    sqlx::query_scalar(
        "INSERT INTO accounts (provider, email, created_at) \
         VALUES ('gmail', 'alice@example.com', '2026-11-25T08:30:00.000Z') RETURNING id",
    )
    .fetch_one(pool)
    .await
    .unwrap()
}

async fn integrity_check(pool: &SqlitePool) {
    exec(
        pool,
        "INSERT INTO mails_fts (mails_fts, rank) VALUES ('integrity-check', 1)",
    )
    .await;
}

#[tokio::test]
async fn accents_are_ignored() {
    let (store, _dir) = test_store().await;
    let w = store.write();
    let a = account(w).await;
    let accented = mail(w, a, &[("subject", "'Équipe projet'")]).await.unwrap();
    let plain = mail(w, a, &[("subject", "'equipe'")]).await.unwrap();
    assert_eq!(search(w, "equipe").await, vec![accented, plain]);
    assert_eq!(search(w, "équipe").await, vec![accented, plain]);
}

#[tokio::test]
async fn summary_update_is_indexed() {
    let (store, _dir) = test_store().await;
    let w = store.write();
    let a = account(w).await;
    let id = mail(w, a, &[("summary", "'alpha'")]).await.unwrap();
    exec(
        w,
        &format!("UPDATE mails SET summary = 'bravo' WHERE id = {id}"),
    )
    .await;
    assert_eq!(search(w, "bravo").await, vec![id]);
    assert!(search(w, "alpha").await.is_empty());
    integrity_check(w).await;
}

#[tokio::test]
async fn non_indexed_update_keeps_matches() {
    let (store, _dir) = test_store().await;
    let w = store.write();
    let a = account(w).await;
    let id = mail(w, a, &[("subject", "'Facture'")]).await.unwrap();
    exec(w, &format!("UPDATE mails SET is_read = 1 WHERE id = {id}")).await;
    assert_eq!(search(w, "facture").await, vec![id]);
}

#[tokio::test]
async fn deleted_mail_leaves_the_index() {
    let (store, _dir) = test_store().await;
    let w = store.write();
    let a = account(w).await;
    let id = mail(w, a, &[("subject", "'Facture'")]).await.unwrap();
    exec(w, &format!("DELETE FROM mails WHERE id = {id}")).await;
    assert!(search(w, "facture").await.is_empty());
    integrity_check(w).await;
}

#[tokio::test]
async fn cascade_leaves_the_index() {
    let (store, _dir) = test_store().await;
    let w = store.write();
    let a = account(w).await;
    mail(w, a, &[("subject", "'Facture'")]).await.unwrap();
    exec(w, &format!("DELETE FROM accounts WHERE id = {a}")).await;
    assert!(search(w, "facture").await.is_empty());
    integrity_check(w).await;
}

#[tokio::test]
async fn null_columns_are_indexed_safely() {
    let (store, _dir) = test_store().await;
    let w = store.write();
    let a = account(w).await;
    let id = mail(
        w,
        a,
        &[
            ("subject", "'Gagnez'"),
            ("sender", "NULL"),
            ("sender_name", "NULL"),
            ("summary", "NULL"),
            ("message_key", "NULL"),
        ],
    )
    .await
    .unwrap();
    assert_eq!(search(w, "gagnez").await, vec![id]);
    exec(w, &format!("DELETE FROM mails WHERE id = {id}")).await;
    assert!(search(w, "gagnez").await.is_empty());
    integrity_check(w).await;
}

#[tokio::test]
async fn every_indexed_column_is_searchable() {
    let (store, _dir) = test_store().await;
    let w = store.write();
    let a = account(w).await;
    let id = mail(
        w,
        a,
        &[
            ("subject", "'one'"),
            ("sender", "'bob@example.org'"),
            ("sender_name", "'Robert'"),
            ("body", "'three'"),
            ("summary", "'four'"),
        ],
    )
    .await
    .unwrap();
    for word in ["one", "example", "robert", "three", "four"] {
        assert_eq!(search(w, word).await, vec![id], "{word}");
    }
    exec(
        w,
        &format!(
            "UPDATE mails SET subject = 'uno', sender = 'carol@example.net', sender_name = 'Carol', \
             body = 'tres', summary = 'cuatro' WHERE id = {id}"
        ),
    )
    .await;
    for word in ["one", "robert", "three", "four"] {
        assert!(search(w, word).await.is_empty(), "{word}");
    }
    for word in ["uno", "carol", "tres", "cuatro"] {
        assert_eq!(search(w, word).await, vec![id], "{word}");
    }
    integrity_check(w).await;
}

#[tokio::test]
async fn insert_or_replace_keeps_the_index() {
    let (store, _dir) = test_store().await;
    let w = store.write();
    let a = account(w).await;
    mail(w, a, &[("provider_id", "'same'"), ("subject", "'Facture'")])
        .await
        .unwrap();
    exec(
        w,
        &format!(
            "INSERT OR REPLACE INTO mails (account_id, provider_id, received_at, location, source, subject) \
             VALUES ({a}, 'same', '2026-11-25T08:30:00.000Z', 'inbox', 'inbox', 'Relance')"
        ),
    )
    .await;
    assert!(search(w, "facture").await.is_empty());
    assert_eq!(search(w, "relance").await.len(), 1);
    integrity_check(w).await;
}

/// The names of the indexes and triggers on `mails`, in name order.
async fn mails_schema_names(conn: &mut sqlx::SqliteConnection) -> Vec<(String, String)> {
    sqlx::query_as(
        "SELECT type, name FROM sqlite_master \
         WHERE tbl_name = 'mails' AND type IN ('index', 'trigger') ORDER BY type, name",
    )
    .fetch_all(conn)
    .await
    .unwrap()
}

async fn search_on(conn: &mut sqlx::SqliteConnection, query: &str) -> Vec<i64> {
    sqlx::query_scalar("SELECT rowid FROM mails_fts WHERE mails_fts MATCH ? ORDER BY rowid")
        .bind(query)
        .fetch_all(conn)
        .await
        .unwrap()
}

/// 0021 rebuilds `mails` (#30): the rows keep their ids, so the external
/// content search index still points at them, and the triggers and
/// indexes come back.
#[tokio::test]
async fn rebuild_keeps_rows_and_full_text_search() {
    use std::borrow::Cow;

    use sqlx::Connection;

    let mut conn = sqlx::SqliteConnection::connect("sqlite::memory:")
        .await
        .unwrap();
    // As `Store::open` does around the migrator.
    sqlx::query("PRAGMA foreign_keys = OFF")
        .execute(&mut conn)
        .await
        .unwrap();
    let full = sqlx::migrate!("./migrations");
    let mut before_rebuild = sqlx::migrate!("./migrations");
    before_rebuild.migrations = Cow::Owned(
        full.migrations
            .iter()
            .filter(|m| m.version <= 20)
            .cloned()
            .collect(),
    );
    before_rebuild.run(&mut conn).await.unwrap();

    let a: i64 = sqlx::query_scalar(
        "INSERT INTO accounts (provider, email, created_at) \
         VALUES ('gmail', 'alice@example.test', '2026-11-25T08:30:00.000Z') RETURNING id",
    )
    .fetch_one(&mut conn)
    .await
    .unwrap();
    let insert = |provider_id: &'static str, subject: &'static str| {
        format!(
            "INSERT INTO mails (account_id, provider_id, received_at, location, source, subject) \
             VALUES ({a}, '{provider_id}', '2026-11-25T08:30:00.000Z', 'inbox', 'inbox', \
             '{subject}') RETURNING id"
        )
    };
    let quarterly: i64 = sqlx::query_scalar(&insert("q1", "Quarterly invented report"))
        .fetch_one(&mut conn)
        .await
        .unwrap();
    let other: i64 = sqlx::query_scalar(&insert("o1", "Other invented subject"))
        .fetch_one(&mut conn)
        .await
        .unwrap();
    let names_before = mails_schema_names(&mut conn).await;

    full.run(&mut conn).await.unwrap();

    let ids: Vec<i64> = sqlx::query_scalar("SELECT id FROM mails ORDER BY id")
        .fetch_all(&mut conn)
        .await
        .unwrap();
    assert_eq!(ids, vec![quarterly, other]);
    assert_eq!(search_on(&mut conn, "quarterly").await, vec![quarterly]);
    let fresh: i64 = sqlx::query_scalar(&insert("f1", "Fresh invented memo"))
        .fetch_one(&mut conn)
        .await
        .unwrap();
    assert_eq!(search_on(&mut conn, "fresh").await, vec![fresh]);
    sqlx::query("DELETE FROM mails WHERE id = ?")
        .bind(quarterly)
        .execute(&mut conn)
        .await
        .unwrap();
    assert!(search_on(&mut conn, "quarterly").await.is_empty());
    let dangling: Vec<String> =
        sqlx::query_scalar("SELECT \"table\" FROM pragma_foreign_key_check")
            .fetch_all(&mut conn)
            .await
            .unwrap();
    assert!(dangling.is_empty(), "{dangling:?}");
    // The indexes and triggers of before, plus the partial index of 0021, the
    // list's index of 0025 and the two of 0035.
    let mut expected = names_before;
    expected.push(("index".to_owned(), "mails_sent".to_owned()));
    expected.push(("index".to_owned(), "mails_list".to_owned()));
    expected.push(("index".to_owned(), "mails_to_reply".to_owned()));
    expected.push(("index".to_owned(), "mails_waiting".to_owned()));
    expected.sort();
    assert_eq!(mails_schema_names(&mut conn).await, expected);
    // The rebuilt constraint accepts the new source.
    sqlx::query(
        "INSERT INTO mails (account_id, provider_id, received_at, location, source) \
         VALUES (?, 'sent1', '2026-11-25T08:30:00.000Z', 'sent', 'sent')",
    )
    .bind(a)
    .execute(&mut conn)
    .await
    .unwrap();
    sqlx::query("INSERT INTO mails_fts (mails_fts, rank) VALUES ('integrity-check', 1)")
        .execute(&mut conn)
        .await
        .unwrap();
}
