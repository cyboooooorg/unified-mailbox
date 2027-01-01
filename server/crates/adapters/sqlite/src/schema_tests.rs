//! Constraints of the phase 1 schema, checked at the SQL level.

use std::sync::atomic::{AtomicU32, Ordering};

use domain::{Priority, ProviderKind};
use sqlx::SqlitePool;

use crate::store::test_store;

pub(crate) const AT: &str = "'2026-11-25T08:30:00.000Z'";

/// A distinct `position` for each tag a test inserts.
fn tag_position() -> u32 {
    static NEXT: AtomicU32 = AtomicU32::new(1);
    NEXT.fetch_add(1, Ordering::Relaxed)
}

async fn exec(pool: &SqlitePool, sql: &str) -> Result<(), sqlx::Error> {
    sqlx::query(sql).execute(pool).await.map(|_| ())
}

async fn count(pool: &SqlitePool, table: &str) -> i64 {
    sqlx::query_scalar(&format!("SELECT count(*) FROM {table}"))
        .fetch_one(pool)
        .await
        .unwrap()
}

pub(crate) async fn account(
    pool: &SqlitePool,
    provider: &str,
    email: &str,
) -> Result<i64, sqlx::Error> {
    sqlx::query_scalar(&format!(
        "INSERT INTO accounts (provider, email, created_at) VALUES ('{provider}', '{email}', {AT}) RETURNING id"
    ))
    .fetch_one(pool)
    .await
}

/// Inserts a mail with valid defaults, each overridable as `(column, SQL literal)`.
pub(crate) async fn mail(
    pool: &SqlitePool,
    account_id: i64,
    overrides: &[(&str, &str)],
) -> Result<i64, sqlx::Error> {
    static NEXT: AtomicU32 = AtomicU32::new(1);
    let provider_id = format!("'m{}'", NEXT.fetch_add(1, Ordering::Relaxed));
    let account = account_id.to_string();
    let mut columns: Vec<(&str, &str)> = vec![
        ("account_id", &account),
        ("provider_id", &provider_id),
        ("received_at", AT),
        ("location", "'inbox'"),
        ("source", "'inbox'"),
    ];
    for (column, value) in overrides {
        match columns.iter_mut().find(|(c, _)| c == column) {
            Some(slot) => slot.1 = value,
            None => columns.push((column, value)),
        }
    }
    let names: Vec<&str> = columns.iter().map(|(c, _)| *c).collect();
    let values: Vec<&str> = columns.iter().map(|(_, v)| *v).collect();
    sqlx::query_scalar(&format!(
        "INSERT INTO mails ({}) VALUES ({}) RETURNING id",
        names.join(", "),
        values.join(", ")
    ))
    .fetch_one(pool)
    .await
}

#[tokio::test]
async fn every_provider_code_is_accepted() {
    let (store, _dir) = test_store().await;
    for kind in [
        ProviderKind::Gmail,
        ProviderKind::Outlook,
        ProviderKind::Imap,
    ] {
        account(store.write(), kind.as_code(), "alice@example.com")
            .await
            .unwrap();
    }
    assert!(
        account(store.write(), "yahoo", "alice@example.com")
            .await
            .is_err()
    );
}

#[tokio::test]
async fn every_priority_code_is_accepted() {
    let (store, _dir) = test_store().await;
    let a = account(store.write(), "gmail", "alice@example.com")
        .await
        .unwrap();
    for p in [Priority::High, Priority::Normal, Priority::Low] {
        let code = format!("'{}'", p.as_code());
        mail(store.write(), a, &[("priority", &code)])
            .await
            .unwrap();
    }
    assert!(
        mail(store.write(), a, &[("priority", "'haute'")])
            .await
            .is_err()
    );
}

#[tokio::test]
async fn unknown_codes_are_rejected() {
    let (store, _dir) = test_store().await;
    let w = store.write();
    let a = account(w, "gmail", "alice@example.com").await.unwrap();
    assert!(mail(w, a, &[("location", "'spam'")]).await.is_err());
    assert!(mail(w, a, &[("source", "'archive'")]).await.is_err());
    assert!(
        mail(w, a, &[("review", "'maybe'"), ("review_at", AT)])
            .await
            .is_err()
    );
    assert!(mail(w, a, &[("billing", "'free'")]).await.is_err());
    let audit = |actor: &str| {
        format!(
            "INSERT INTO audit (at, actor, resource, action) VALUES ({AT}, '{actor}', 'tag', 'created')"
        )
    };
    exec(w, &audit("claude")).await.unwrap();
    assert!(exec(w, &audit("robot")).await.is_err());
    let tag = |key: &str, color: &str| {
        format!(
            "INSERT INTO tags (key, position, name, name_folded, description, color, created_at) \
             VALUES ('{key}', {}, '{key}', '{key}', 'A tag', '{color}', {AT})",
            tag_position()
        )
    };
    assert!(exec(w, &tag("red", "red")).await.is_err());
    assert!(exec(w, &tag("upper", "#ABCDEF")).await.is_err());
    exec(w, &tag("lower", "#abcdef")).await.unwrap();
}

#[tokio::test]
async fn folder_path_only_with_folder_location() {
    let (store, _dir) = test_store().await;
    let w = store.write();
    let a = account(w, "gmail", "alice@example.com").await.unwrap();
    assert!(
        mail(w, a, &[("folder_path", "'Clients/Acme'")])
            .await
            .is_err()
    );
    assert!(mail(w, a, &[("location", "'folder'")]).await.is_err());
    mail(
        w,
        a,
        &[("location", "'folder'"), ("folder_path", "'Clients/Acme'")],
    )
    .await
    .unwrap();

    let sync = |location: &str, path: &str| {
        format!(
            "INSERT INTO sync_state (account_id, location, folder_path, days) \
             VALUES ({a}, '{location}', '{path}', 90)"
        )
    };
    assert!(exec(w, &sync("inbox", "Clients")).await.is_err());
    assert!(exec(w, &sync("folder", "")).await.is_err());
    exec(w, &sync("folder", "Clients")).await.unwrap();
    exec(w, &sync("inbox", "")).await.unwrap();
    assert!(
        exec(w, &sync("inbox", "")).await.is_err(),
        "one row per place"
    );
}

#[tokio::test]
async fn review_and_review_at_go_together() {
    let (store, _dir) = test_store().await;
    let w = store.write();
    let a = account(w, "gmail", "alice@example.com").await.unwrap();
    assert!(mail(w, a, &[("review", "'confirmed'")]).await.is_err());
    assert!(mail(w, a, &[("review_at", AT)]).await.is_err());
    mail(w, a, &[("review", "'confirmed'"), ("review_at", AT)])
        .await
        .unwrap();
}

#[tokio::test]
async fn spam_confidence_bounds() {
    let (store, _dir) = test_store().await;
    let w = store.write();
    let a = account(w, "gmail", "alice@example.com").await.unwrap();
    mail(w, a, &[("spam_confidence", "0")]).await.unwrap();
    mail(w, a, &[("spam_confidence", "100")]).await.unwrap();
    assert!(mail(w, a, &[("spam_confidence", "-1")]).await.is_err());
    assert!(mail(w, a, &[("spam_confidence", "101")]).await.is_err());
}

#[tokio::test]
async fn body_cut_enforced() {
    let (store, _dir) = test_store().await;
    let w = store.write();
    let a = account(w, "gmail", "alice@example.com").await.unwrap();
    let body = |n: usize| format!("'{}'", "é".repeat(n));
    mail(w, a, &[("body", &body(50_000))]).await.unwrap();
    assert!(mail(w, a, &[("body", &body(50_001))]).await.is_err());
}

#[tokio::test]
async fn duplicate_provider_id_rejected() {
    let (store, _dir) = test_store().await;
    let w = store.write();
    let a = account(w, "gmail", "alice@example.com").await.unwrap();
    mail(w, a, &[("provider_id", "'same'")]).await.unwrap();
    assert!(mail(w, a, &[("provider_id", "'same'")]).await.is_err());
}

#[tokio::test]
async fn spam_without_sender_or_message_key() {
    let (store, _dir) = test_store().await;
    let w = store.write();
    let a = account(w, "gmail", "alice@example.com").await.unwrap();
    mail(
        w,
        a,
        &[
            ("sender", "NULL"),
            ("message_key", "NULL"),
            ("thread_id", "NULL"),
        ],
    )
    .await
    .unwrap();
}

#[tokio::test]
async fn tag_names_unique_when_folded() {
    let (store, _dir) = test_store().await;
    let w = store.write();
    let tag = |key: &str, name: &str, folded: &str| {
        format!(
            "INSERT INTO tags (key, position, name, name_folded, description, color, created_at) \
             VALUES ('{key}', {}, '{name}', '{folded}', 'A tag', '#868e96', {AT})",
            tag_position()
        )
    };
    exec(w, &tag("ecole", "École", "école")).await.unwrap();
    assert!(exec(w, &tag("ecole-2", "école", "école")).await.is_err());
    exec(w, &tag("ecole-3", "Ecole", "ecole")).await.unwrap();
}

#[tokio::test]
async fn account_delete_cascades() {
    let (store, _dir) = test_store().await;
    let w = store.write();
    let a = account(w, "gmail", "alice@example.com").await.unwrap();
    mail(w, a, &[]).await.unwrap();
    exec(
        w,
        &format!(
            "INSERT INTO muted_threads (account_id, thread_id, created_at) VALUES ({a}, 't1', {AT})"
        ),
    )
    .await
    .unwrap();
    exec(
        w,
        &format!("INSERT INTO sync_state (account_id, location, days) VALUES ({a}, 'inbox', 90)"),
    )
    .await
    .unwrap();
    exec(
        w,
        &format!(
            "INSERT INTO audit (at, actor, resource, action, account_id) VALUES ({AT}, 'device', 'setting', 'updated', {a})"
        ),
    )
    .await
    .unwrap();

    exec(w, &format!("DELETE FROM accounts WHERE id = {a}"))
        .await
        .unwrap();
    for table in ["mails", "muted_threads", "sync_state"] {
        assert_eq!(count(w, table).await, 0, "{table}");
    }
    assert_eq!(count(w, "audit").await, 1);
}

#[tokio::test]
async fn foreign_keys_enforced() {
    let (store, _dir) = test_store().await;
    assert!(mail(store.write(), 999, &[]).await.is_err());
}

#[tokio::test]
async fn lowercase_addresses_enforced() {
    let (store, _dir) = test_store().await;
    let w = store.write();
    assert!(account(w, "gmail", "Alice@example.com").await.is_err());
    let trusted =
        |p: &str| format!("INSERT INTO trusted_senders (pattern, created_at) VALUES ('{p}', {AT})");
    assert!(exec(w, &trusted("@Example.com")).await.is_err());
    exec(w, &trusted("@example.com")).await.unwrap();
}

#[tokio::test]
async fn every_settled_code_is_accepted() {
    let (store, _dir) = test_store().await;
    let w = store.write();
    let a = account(w, "gmail", "alice@example.com").await.unwrap();
    for location in ["inbox", "archive", "junk", "trash", "sent"] {
        let code = format!("'{location}'");
        mail(w, a, &[("location", &code)]).await.unwrap();
        exec(
            w,
            &format!(
                "INSERT INTO sync_state (account_id, location, days) VALUES ({a}, '{location}', 90)"
            ),
        )
        .await
        .unwrap();
    }
    for source in ["inbox", "junk", "sent"] {
        mail(w, a, &[("source", &format!("'{source}'"))])
            .await
            .unwrap();
    }
    for review in ["rescued", "confirmed"] {
        mail(
            w,
            a,
            &[("review", &format!("'{review}'")), ("review_at", AT)],
        )
        .await
        .unwrap();
    }
    for billing in ["api", "batch", "subscription"] {
        mail(w, a, &[("billing", &format!("'{billing}'"))])
            .await
            .unwrap();
    }
    for actor in ["device", "system", "claude", "rule", "mailbox"] {
        exec(
            w,
            &format!("INSERT INTO audit (at, actor, resource, action) VALUES ({AT}, '{actor}', 'tag', 'created')"),
        )
        .await
        .unwrap();
    }
}

#[tokio::test]
async fn booleans_are_zero_or_one() {
    let (store, _dir) = test_store().await;
    let w = store.write();
    let a = account(w, "gmail", "alice@example.com").await.unwrap();
    for column in [
        "dmarc_passed",
        "locked",
        "locked_remote",
        "needs_reply",
        "is_phishing",
        "is_read",
    ] {
        mail(w, a, &[(column, "1")]).await.unwrap();
        assert!(mail(w, a, &[(column, "2")]).await.is_err(), "{column}");
    }
}

#[tokio::test]
async fn audit_refuses_unknown_codes() {
    let (store, _dir) = test_store().await;
    let w = store.write();
    let insert = |actor: &str, resource: &str, action: &str, changes: &str| {
        format!(
            "INSERT INTO audit (at, actor, resource, action, changes) \
             VALUES ({AT}, '{actor}', '{resource}', '{action}', {changes})"
        )
    };
    exec(w, &insert("device", "tag", "created", "NULL"))
        .await
        .unwrap();
    exec(w, &insert("device", "tag", "created", "'{\"a\":[null,1]}'"))
        .await
        .unwrap();
    assert!(
        exec(w, &insert("user", "tag", "created", "NULL"))
            .await
            .is_err()
    );
    assert!(
        exec(w, &insert("", "tag", "created", "NULL"))
            .await
            .is_err()
    );
    assert!(
        exec(w, &insert("device", "", "created", "NULL"))
            .await
            .is_err()
    );
    assert!(exec(w, &insert("device", "tag", "", "NULL")).await.is_err());
    assert!(
        exec(w, &insert("device", "widget", "created", "NULL"))
            .await
            .is_err()
    );
    assert!(
        exec(w, &insert("device", "tag", "teleported", "NULL"))
            .await
            .is_err()
    );
    assert!(
        exec(w, &insert("device", "tag", "created", "'not json'"))
            .await
            .is_err()
    );
}

#[tokio::test]
async fn insert_entry_writes_json() {
    use chrono::TimeZone;
    use domain::{
        Actor, AuditAction, AuditEntry, AuditValue, Changes, Details, Resource, SystemTask,
    };
    use sqlx::Row;

    let (store, _dir) = test_store().await;
    let w = store.write();
    let at = chrono::Utc
        .with_ymd_and_hms(2026, 11, 25, 8, 30, 0)
        .unwrap();
    let entry = AuditEntry::new(
        at,
        &Actor::system(SystemTask::Cli),
        Resource::Tag,
        AuditAction::Updated,
    )
    .resource_id("tag-1")
    .changes(Changes::diff([(
        "name",
        AuditValue::from("A"),
        AuditValue::from("B"),
    )]))
    .details(Details::new().with("mails_refiled", 3_i64));
    let mut conn = w.acquire().await.unwrap();
    crate::audit::insert_entry(&mut conn, &entry).await.unwrap();
    let row = sqlx::query(
        "SELECT at, actor, actor_id, resource, resource_id, action, changes, details FROM audit",
    )
    .fetch_one(&mut *conn)
    .await
    .unwrap();
    assert_eq!(row.get::<String, _>("at"), "2026-11-25T08:30:00.000Z");
    assert_eq!(row.get::<String, _>("actor"), "system");
    assert_eq!(row.get::<String, _>("actor_id"), "cli");
    assert_eq!(row.get::<String, _>("resource"), "tag");
    assert_eq!(row.get::<String, _>("resource_id"), "tag-1");
    assert_eq!(row.get::<String, _>("action"), "updated");
    assert_eq!(row.get::<String, _>("changes"), r#"{"name":["A","B"]}"#);
    assert_eq!(row.get::<String, _>("details"), r#"{"mails_refiled":3}"#);
}

#[tokio::test]
async fn keys_reject_null_and_duplicates() {
    let (store, _dir) = test_store().await;
    let w = store.write();
    let a = account(w, "gmail", "alice@example.com").await.unwrap();
    let tag = |key: &str, folded: &str| {
        format!(
            "INSERT INTO tags (key, position, name, name_folded, description, color, created_at) \
             VALUES ({key}, {}, 'Name', '{folded}', 'A tag', '#868e96', {AT})",
            tag_position()
        )
    };
    assert!(exec(w, &tag("NULL", "n1")).await.is_err());
    exec(w, &tag("'work'", "work")).await.unwrap();
    assert!(exec(w, &tag("'work'", "work-other")).await.is_err());

    let trusted =
        |p: &str| format!("INSERT INTO trusted_senders (pattern, created_at) VALUES ({p}, {AT})");
    assert!(exec(w, &trusted("NULL")).await.is_err());
    exec(w, &trusted("'@example.com'")).await.unwrap();
    assert!(exec(w, &trusted("'@example.com'")).await.is_err());

    let muted = |thread: &str| {
        format!(
            "INSERT INTO muted_threads (account_id, thread_id, created_at) VALUES ({a}, '{thread}', {AT})"
        )
    };
    exec(w, &muted("t1")).await.unwrap();
    exec(w, &muted("t2")).await.unwrap();
    assert!(exec(w, &muted("t1")).await.is_err());

    let sync = |path: &str| {
        format!(
            "INSERT INTO sync_state (account_id, location, folder_path, days) VALUES ({a}, 'folder', '{path}', 90)"
        )
    };
    exec(w, &sync("Clients")).await.unwrap();
    exec(w, &sync("Other")).await.unwrap();
}

#[tokio::test]
async fn folder_location_needs_a_path() {
    let (store, _dir) = test_store().await;
    let w = store.write();
    let a = account(w, "gmail", "alice@example.com").await.unwrap();
    assert!(
        mail(w, a, &[("location", "'folder'"), ("folder_path", "''")])
            .await
            .is_err()
    );
}

#[tokio::test]
async fn tag_color_is_six_hex_digits() {
    let (store, _dir) = test_store().await;
    let w = store.write();
    let tag = |key: &str, color: &str| {
        format!(
            "INSERT INTO tags (key, position, name, name_folded, description, color, created_at) \
             VALUES ('{key}', {}, '{key}', '{key}', 'A tag', '{color}', {AT})",
            tag_position()
        )
    };
    assert!(exec(w, &tag("five", "#abcde")).await.is_err());
    assert!(exec(w, &tag("seven", "#abcdef0")).await.is_err());
}

#[tokio::test]
async fn timestamps_are_required() {
    let (store, _dir) = test_store().await;
    let w = store.write();
    let a = account(w, "gmail", "alice@example.com").await.unwrap();
    assert!(mail(w, a, &[("received_at", "NULL")]).await.is_err());
    assert!(
        exec(
            w,
            "INSERT INTO tags (key, position, name, name_folded, description, color, created_at) \
             VALUES ('k', 1, 'k', 'k', 'A tag', '#868e96', NULL)"
        )
        .await
        .is_err()
    );
}

#[tokio::test]
async fn tag_text_may_be_null_and_several_null_names_coexist() {
    let (store, _dir) = test_store().await;
    let w = store.write();
    exec(
        w,
        &format!("INSERT INTO tags (key, position, name, name_folded, description, color, created_at) VALUES ('work', 1, NULL, NULL, NULL, '#1971c2', {AT})"),
    )
    .await
    .unwrap();
    exec(
        w,
        &format!("INSERT INTO tags (key, position, name, name_folded, description, color, created_at) VALUES ('spam', 2, NULL, NULL, NULL, '#c92a2a', {AT})"),
    )
    .await
    .unwrap();
}

#[tokio::test]
async fn tag_name_and_folded_name_are_null_together() {
    let (store, _dir) = test_store().await;
    let w = store.write();
    let tag = |name: &str, folded: &str| {
        format!(
            "INSERT INTO tags (key, position, name, name_folded, description, color, created_at) \
             VALUES ('k', 1, {name}, {folded}, NULL, '#1971c2', {AT})"
        )
    };
    assert!(exec(w, &tag("'Work'", "NULL")).await.is_err());
    assert!(exec(w, &tag("NULL", "'work'")).await.is_err());
    exec(w, &tag("'Work'", "'work'")).await.unwrap();
}

#[tokio::test]
async fn tag_position_is_required_and_unique() {
    let (store, _dir) = test_store().await;
    let w = store.write();
    let tag = |key: &str, position: &str| {
        format!(
            "INSERT INTO tags (key, position, name, name_folded, description, color, created_at) \
             VALUES ('{key}', {position}, NULL, NULL, NULL, '#1971c2', {AT})"
        )
    };
    assert!(exec(w, &tag("a", "NULL")).await.is_err());
    exec(w, &tag("a", "1")).await.unwrap();
    assert!(exec(w, &tag("b", "1")).await.is_err());
}

#[tokio::test]
async fn classifier_spend_checks_month_and_amount() {
    let (store, _dir) = test_store().await;
    let w = store.write();
    let row = |month: &str, nano: &str| {
        format!(
            "INSERT INTO classifier_spend (month, nanodollars, updated_at) \
             VALUES ('{month}', {nano}, {AT})"
        )
    };
    assert!(exec(w, &row("2026-13x", "0")).await.is_err());
    assert!(exec(w, &row("2026-12", "-1")).await.is_err());
    exec(w, &row("2026-12", "0")).await.unwrap();
}

/// A database migrated up to `last` only, through a migrator built from
/// copies of the first migration files (same checksums as the embedded
/// ones, so `Store::open` later applies only the rest).
async fn database_at_version(dir: &tempfile::TempDir, last: i64) {
    let source = dir.path().join("migrations");
    std::fs::create_dir(&source).unwrap();
    for migration in sqlx::migrate!("./migrations").iter() {
        if migration.version <= last {
            let name = format!(
                "{:04}_{}.sql",
                migration.version,
                migration.description.replace(' ', "_")
            );
            std::fs::write(source.join(name), &*migration.sql).unwrap();
        }
    }
    let migrator = sqlx::migrate::Migrator::new(source.as_path())
        .await
        .unwrap();
    assert_eq!(migrator.iter().count() as i64, last);
    let options = sqlx::sqlite::SqliteConnectOptions::new()
        .filename(crate::store::config(dir).database)
        .create_if_missing(true)
        .foreign_keys(true);
    let pool = sqlx::sqlite::SqlitePoolOptions::new()
        .max_connections(1)
        .connect_with(options)
        .await
        .unwrap();
    migrator.run(&pool).await.unwrap();
    let a = account(&pool, "gmail", "alice@example.com").await.unwrap();
    mail(&pool, a, &[]).await.unwrap();
    exec(
        &pool,
        &format!(
            "INSERT INTO muted_threads (account_id, thread_id, created_at) VALUES ({a}, 't1', {AT})"
        ),
    )
    .await
    .unwrap();
    exec(
        &pool,
        &format!("INSERT INTO sync_state (account_id, location, days) VALUES ({a}, 'inbox', 90)"),
    )
    .await
    .unwrap();
    pool.close().await;
}

#[tokio::test]
async fn accounts_migration_keeps_dependent_rows() {
    let dir = tempfile::TempDir::new().unwrap();
    database_at_version(&dir, 7).await;
    let store = crate::store::Store::open(crate::store::config(&dir))
        .await
        .unwrap();
    let w = store.write();
    for table in ["accounts", "mails", "muted_threads", "sync_state"] {
        assert_eq!(count(w, table).await, 1, "{table}");
    }
    let (history, removing): (i64, Option<String>) =
        sqlx::query_as("SELECT history_enabled, removing_at FROM accounts")
            .fetch_one(w)
            .await
            .unwrap();
    assert_eq!(history, 0);
    assert_eq!(removing, None);
    let violations: Vec<(String,)> = sqlx::query_as("PRAGMA foreign_key_check")
        .fetch_all(w)
        .await
        .unwrap();
    assert!(violations.is_empty());
    // The references survived the rename: deleting still cascades.
    exec(w, "DELETE FROM accounts").await.unwrap();
    for table in ["mails", "muted_threads", "sync_state"] {
        assert_eq!(count(w, table).await, 0, "{table}");
    }
    store.close().await;
}

#[tokio::test]
async fn account_ids_are_not_reused() {
    let (store, _dir) = test_store().await;
    let w = store.write();
    assert_eq!(account(w, "gmail", "alice@example.com").await.unwrap(), 1);
    assert_eq!(account(w, "gmail", "bob@example.com").await.unwrap(), 2);
    exec(w, "DELETE FROM accounts WHERE id = 2").await.unwrap();
    assert_eq!(account(w, "outlook", "bob@example.com").await.unwrap(), 3);
}

#[tokio::test]
async fn account_flags_are_checked() {
    let (store, _dir) = test_store().await;
    let w = store.write();
    let a = account(w, "gmail", "alice@example.com").await.unwrap();
    exec(
        w,
        &format!("UPDATE accounts SET history_enabled = 1, removing_at = {AT} WHERE id = {a}"),
    )
    .await
    .unwrap();
    assert!(
        exec(
            w,
            &format!("UPDATE accounts SET history_enabled = 2 WHERE id = {a}")
        )
        .await
        .is_err()
    );
    assert!(
        exec(
            w,
            &format!("UPDATE accounts SET history_enabled = NULL WHERE id = {a}")
        )
        .await
        .is_err()
    );
}

#[tokio::test]
async fn audit_accepts_account_codes() {
    let (store, _dir) = test_store().await;
    let w = store.write();
    let insert = |action: &str| {
        format!(
            "INSERT INTO audit (at, actor, resource, action) VALUES ({AT}, 'device', 'account', '{action}')"
        )
    };
    for action in ["added", "reconnected", "removed", "disconnected", "updated"] {
        exec(w, &insert(action)).await.unwrap();
    }
    assert!(exec(w, &insert("teleported")).await.is_err());
}

#[tokio::test]
async fn migration_0009_keeps_audit_rows() {
    let dir = tempfile::TempDir::new().unwrap();
    database_at_version(&dir, 8).await;
    // Reopen at 8 to add one row of each earlier resource.
    let options = sqlx::sqlite::SqliteConnectOptions::new()
        .filename(crate::store::config(&dir).database)
        .foreign_keys(true);
    let pool = sqlx::sqlite::SqlitePoolOptions::new()
        .max_connections(1)
        .connect_with(options)
        .await
        .unwrap();
    let resources = [
        "tag",
        "trusted_sender",
        "device",
        "pairing_code",
        "setting",
        "audit",
        "account",
    ];
    for resource in resources {
        exec(
            &pool,
            &format!(
                "INSERT INTO audit (at, actor, resource, action, details) \
                 VALUES ({AT}, 'device', '{resource}', 'updated', '{{\"k\":1}}')"
            ),
        )
        .await
        .unwrap();
    }
    pool.close().await;

    let store = crate::store::Store::open(crate::store::config(&dir))
        .await
        .unwrap();
    let w = store.write();
    let kept: Vec<(String, Option<String>, Option<String>)> =
        sqlx::query_as("SELECT resource, details, actor_detail FROM audit ORDER BY id")
            .fetch_all(w)
            .await
            .unwrap();
    assert_eq!(kept.len(), resources.len());
    for (row, resource) in kept.iter().zip(resources) {
        assert_eq!(row.0, resource);
        assert_eq!(row.1.as_deref(), Some("{\"k\":1}"));
        assert_eq!(row.2, None);
    }
    let index_count: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM sqlite_master WHERE type = 'index' AND tbl_name = 'audit' \
         AND name LIKE 'audit\\_%' ESCAPE '\\'",
    )
    .fetch_one(w)
    .await
    .unwrap();
    assert_eq!(index_count, 4);

    // The new codes are accepted.
    for (resource, action) in [
        ("mail", "classified"),
        ("mail", "moved"),
        ("mail", "rescued"),
    ] {
        exec(
            w,
            &format!(
                "INSERT INTO audit (at, actor, resource, action, actor_detail) \
                 VALUES ({AT}, 'claude', '{resource}', '{action}', '{{\"model\":\"m\"}}')"
            ),
        )
        .await
        .unwrap();
    }
    assert!(
        exec(
            w,
            &format!(
                "INSERT INTO audit (at, actor, resource, action, actor_detail) \
                 VALUES ({AT}, 'claude', 'mail', 'moved', 'not json')"
            ),
        )
        .await
        .is_err()
    );
    store.close().await;
}

#[tokio::test]
async fn audit_accepts_lock_codes() {
    let (store, _dir) = test_store().await;
    let w = store.write();
    let insert = |action: &str| {
        format!(
            "INSERT INTO audit (at, actor, resource, action) VALUES ({AT}, 'mailbox', 'mail', '{action}')"
        )
    };
    for action in ["locked", "unlocked"] {
        exec(w, &insert(action)).await.unwrap();
    }
    assert!(exec(w, &insert("teleported")).await.is_err());
    store.close().await;
}

#[tokio::test]
async fn migration_0011_keeps_audit_rows() {
    let dir = tempfile::TempDir::new().unwrap();
    database_at_version(&dir, 10).await;
    let options = sqlx::sqlite::SqliteConnectOptions::new()
        .filename(crate::store::config(&dir).database)
        .foreign_keys(true);
    let pool = sqlx::sqlite::SqlitePoolOptions::new()
        .max_connections(1)
        .connect_with(options)
        .await
        .unwrap();
    let resources = [
        "tag",
        "trusted_sender",
        "device",
        "pairing_code",
        "setting",
        "audit",
        "account",
        "mail",
    ];
    for resource in resources {
        exec(
            &pool,
            &format!(
                "INSERT INTO audit (at, actor, resource, action, details, actor_detail) \
                 VALUES ({AT}, 'claude', '{resource}', 'updated', '{{\"k\":1}}', '{{\"model\":\"m\"}}')"
            ),
        )
        .await
        .unwrap();
    }
    pool.close().await;

    let store = crate::store::Store::open(crate::store::config(&dir))
        .await
        .unwrap();
    let w = store.write();
    let kept: Vec<(String, Option<String>, Option<String>)> =
        sqlx::query_as("SELECT resource, details, actor_detail FROM audit ORDER BY id")
            .fetch_all(w)
            .await
            .unwrap();
    assert_eq!(kept.len(), resources.len());
    for (row, resource) in kept.iter().zip(resources) {
        assert_eq!(row.0, resource);
        assert_eq!(row.1.as_deref(), Some("{\"k\":1}"));
        assert_eq!(row.2.as_deref(), Some("{\"model\":\"m\"}"));
    }
    let index_count: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM sqlite_master WHERE type = 'index' AND tbl_name = 'audit' \
         AND name LIKE 'audit\\_%' ESCAPE '\\'",
    )
    .fetch_one(w)
    .await
    .unwrap();
    assert_eq!(index_count, 4);
    exec(
        w,
        &format!(
            "INSERT INTO audit (at, actor, resource, action) VALUES ({AT}, 'mailbox', 'mail', 'locked')"
        ),
    )
    .await
    .unwrap();
    store.close().await;
}

#[tokio::test]
async fn mail_processing_columns_are_checked() {
    let (store, _dir) = test_store().await;
    let w = store.write();
    let a = account(w, "gmail", "alice@example.com").await.unwrap();
    let columns: [(&str, &[&str]); 3] = [
        (
            "ai_outcome",
            &[
                "classified",
                "adopted",
                "refused",
                "truncated",
                "over_budget",
                "rejected",
                "failed",
                "not_asked",
            ],
        ),
        ("action", &["none", "junk", "archive", "inbox"]),
        (
            "action_status",
            &["pending", "applied", "simulated", "failed"],
        ),
    ];
    for (column, codes) in columns {
        for code in codes {
            mail(w, a, &[(column, &format!("'{code}'"))]).await.unwrap();
        }
        assert!(
            mail(w, a, &[(column, "'bogus'")]).await.is_err(),
            "{column}"
        );
    }
    // NULL stays valid: a mail not processed yet.
    mail(w, a, &[]).await.unwrap();
}

#[tokio::test]
async fn migration_keeps_existing_sync_state_rows() {
    let dir = tempfile::TempDir::new().unwrap();
    database_at_version(&dir, 9).await;
    let store = crate::store::Store::open(crate::store::config(&dir))
        .await
        .unwrap();
    let row: (i64, i64, Option<String>) =
        sqlx::query_as("SELECT count(*), min(days), min(retry_from) FROM sync_state")
            .fetch_one(store.write())
            .await
            .unwrap();
    assert_eq!(row, (1, 90, None));
    store.close().await;
}

#[tokio::test]
async fn migration_0012_keeps_rows() {
    let dir = tempfile::TempDir::new().unwrap();
    database_at_version(&dir, 11).await;
    let options = sqlx::sqlite::SqliteConnectOptions::new()
        .filename(crate::store::config(&dir).database)
        .foreign_keys(true);
    let pool = sqlx::sqlite::SqlitePoolOptions::new()
        .max_connections(1)
        .connect_with(options)
        .await
        .unwrap();
    let a = account(&pool, "gmail", "alice@example.test").await.unwrap();
    mail(&pool, a, &[]).await.unwrap();
    pool.close().await;

    let store = crate::store::Store::open(crate::store::config(&dir))
        .await
        .unwrap();
    let kept: Vec<Option<String>> = sqlx::query_scalar("SELECT touched_at FROM mails")
        .fetch_all(store.read())
        .await
        .unwrap();
    // The one inserted here and the one the helper seeds.
    assert_eq!(kept, vec![None, None]);
    store.close().await;
}

#[tokio::test]
async fn migration_0014_keeps_resync_rows() {
    let dir = tempfile::TempDir::new().unwrap();
    database_at_version(&dir, 13).await;
    let options = sqlx::sqlite::SqliteConnectOptions::new()
        .filename(crate::store::config(&dir).database)
        .foreign_keys(true);
    let pool = sqlx::sqlite::SqlitePoolOptions::new()
        .max_connections(1)
        .connect_with(options)
        .await
        .unwrap();
    let a = account(&pool, "gmail", "alice@example.test").await.unwrap();
    sqlx::query(
        "INSERT INTO resync (account_id, classify, started_at, inventoried_at) \
         VALUES (?, 1, '2026-12-10T09:00:00.000Z', '2026-12-10T09:05:00.000Z')",
    )
    .bind(a)
    .execute(&pool)
    .await
    .unwrap();
    pool.close().await;

    let store = crate::store::Store::open(crate::store::config(&dir))
        .await
        .unwrap();
    let row: (bool, Option<String>, Option<String>, Option<i64>) =
        sqlx::query_as("SELECT classify, started_at, inventoried_at, label_after FROM resync")
            .fetch_one(store.read())
            .await
            .unwrap();
    assert_eq!(
        row,
        (
            true,
            Some("2026-12-10T09:00:00.000Z".to_owned()),
            Some("2026-12-10T09:05:00.000Z".to_owned()),
            None
        )
    );
    store.close().await;
}

#[tokio::test]
async fn migration_0015_keeps_audit_rows_and_accepts_pruned() {
    let dir = tempfile::TempDir::new().unwrap();
    database_at_version(&dir, 14).await;
    let options = sqlx::sqlite::SqliteConnectOptions::new()
        .filename(crate::store::config(&dir).database)
        .foreign_keys(true);
    let pool = sqlx::sqlite::SqlitePoolOptions::new()
        .max_connections(1)
        .connect_with(options)
        .await
        .unwrap();
    let insert = |action: &str| {
        format!(
            "INSERT INTO audit (at, actor, resource, action, details, actor_detail) \
             VALUES ({AT}, 'mailbox', 'mail', '{action}', '{{\"k\":1}}', '{{\"model\":\"m\"}}')"
        )
    };
    let actions = ["locked", "moved", "classified"];
    for action in actions {
        exec(&pool, &insert(action)).await.unwrap();
    }
    assert!(exec(&pool, &insert("pruned")).await.is_err());
    let a = account(&pool, "gmail", "alice@example.test").await.unwrap();
    sqlx::query("INSERT INTO resync (account_id, classify, label_after) VALUES (?, 1, 4)")
        .bind(a)
        .execute(&pool)
        .await
        .unwrap();
    pool.close().await;

    let store = crate::store::Store::open(crate::store::config(&dir))
        .await
        .unwrap();
    let w = store.write();
    let kept: Vec<(String, Option<String>, Option<String>)> =
        sqlx::query_as("SELECT action, details, actor_detail FROM audit ORDER BY id")
            .fetch_all(w)
            .await
            .unwrap();
    assert_eq!(kept.len(), actions.len());
    for (row, action) in kept.iter().zip(actions) {
        assert_eq!(row.0, action);
        assert_eq!(row.1.as_deref(), Some("{\"k\":1}"));
        assert_eq!(row.2.as_deref(), Some("{\"model\":\"m\"}"));
    }
    let index_count: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM sqlite_master WHERE type = 'index' AND tbl_name = 'audit' \
         AND name LIKE 'audit\\_%' ESCAPE '\\'",
    )
    .fetch_one(w)
    .await
    .unwrap();
    assert_eq!(index_count, 4);
    exec(w, &insert("pruned")).await.unwrap();
    assert!(exec(w, &insert("teleported")).await.is_err());

    // The resync row is kept, with no prune state and a zero total.
    let row: (bool, Option<i64>, Option<String>, Option<i64>, i64) = sqlx::query_as(
        "SELECT classify, label_after, prune_status, prune_accepted, pruned_total FROM resync",
    )
    .fetch_one(w)
    .await
    .unwrap();
    assert_eq!(row, (true, Some(4), None, None, 0));
    for status in ["done", "suspended", "skipped"] {
        exec(w, &format!("UPDATE resync SET prune_status = '{status}'"))
            .await
            .unwrap();
    }
    assert!(
        exec(w, "UPDATE resync SET prune_status = 'paused'")
            .await
            .is_err()
    );
    store.close().await;
}

#[tokio::test]
async fn migration_keeps_existing_rows() {
    let dir = tempfile::TempDir::new().unwrap();
    database_at_version(&dir, 12).await;
    let options = sqlx::sqlite::SqliteConnectOptions::new()
        .filename(crate::store::config(&dir).database)
        .foreign_keys(true);
    let pool = sqlx::sqlite::SqlitePoolOptions::new()
        .max_connections(1)
        .connect_with(options)
        .await
        .unwrap();
    account(&pool, "gmail", "alice@example.test").await.unwrap();
    pool.close().await;

    let store = crate::store::Store::open(crate::store::config(&dir))
        .await
        .unwrap();
    let accounts: i64 = sqlx::query_scalar("SELECT count(*) FROM accounts")
        .fetch_one(store.read())
        .await
        .unwrap();
    // The one inserted here and the one the helper seeds.
    assert_eq!(accounts, 2);
    // The new table exists and starts empty.
    let resync: i64 = sqlx::query_scalar("SELECT count(*) FROM resync")
        .fetch_one(store.read())
        .await
        .unwrap();
    assert_eq!(resync, 0);
    store.close().await;
}

#[tokio::test]
async fn migration_0017_keeps_rejected_mails_without_a_date() {
    use chrono::{TimeZone, Utc};
    use domain::{AccountId, AiOutcome, MailId};
    use ports::MailRepository;

    let dir = tempfile::TempDir::new().unwrap();
    database_at_version(&dir, 16).await;
    let options = sqlx::sqlite::SqliteConnectOptions::new()
        .filename(crate::store::config(&dir).database)
        .foreign_keys(true);
    let pool = sqlx::sqlite::SqlitePoolOptions::new()
        .max_connections(1)
        .connect_with(options)
        .await
        .unwrap();
    let a = account(&pool, "gmail", "bob@example.test").await.unwrap();
    let rejected = mail(&pool, a, &[("ai_outcome", "'rejected'")])
        .await
        .unwrap();
    pool.close().await;

    let store = crate::store::Store::open(crate::store::config(&dir))
        .await
        .unwrap();
    let tried: Option<String> = sqlx::query_scalar("SELECT ai_tried_at FROM mails WHERE id = ?")
        .bind(rejected)
        .fetch_one(store.read())
        .await
        .unwrap();
    assert_eq!(tried, None);
    let since = Utc.with_ymd_and_hms(2026, 1, 1, 0, 0, 0).unwrap();
    let rows = store
        .label_rows(
            AccountId::new(a),
            Some(since),
            None,
            MailId::new(i64::MAX),
            10,
        )
        .await
        .unwrap();
    let seen: Vec<_> = rows
        .iter()
        .map(|r| (r.id, r.ai_outcome, r.ai_tried_at))
        .collect();
    assert_eq!(
        seen,
        [(MailId::new(rejected), Some(AiOutcome::Rejected), None)]
    );
    store.close().await;
}

#[tokio::test]
async fn migration_0019_keeps_resync_rows_without_a_walked_mark() {
    let dir = tempfile::TempDir::new().unwrap();
    database_at_version(&dir, 18).await;
    let options = sqlx::sqlite::SqliteConnectOptions::new()
        .filename(crate::store::config(&dir).database)
        .foreign_keys(true);
    let pool = sqlx::sqlite::SqlitePoolOptions::new()
        .max_connections(1)
        .connect_with(options)
        .await
        .unwrap();
    let a = account(&pool, "gmail", "alice@example.test").await.unwrap();
    sqlx::query(
        "INSERT INTO resync (account_id, started_at, label_after) \
         VALUES (?, '2026-12-17T09:00:00.000Z', 4)",
    )
    .bind(a)
    .execute(&pool)
    .await
    .unwrap();
    pool.close().await;

    let store = crate::store::Store::open(crate::store::config(&dir))
        .await
        .unwrap();
    let row: (Option<i64>, Option<i64>) =
        sqlx::query_as("SELECT label_after, label_walked FROM resync")
            .fetch_one(store.read())
            .await
            .unwrap();
    assert_eq!(row, (Some(4), None));
    store.close().await;
}

#[tokio::test]
async fn migration_0020_adds_an_empty_failure_mark() {
    let dir = tempfile::TempDir::new().unwrap();
    database_at_version(&dir, 19).await;
    let options = sqlx::sqlite::SqliteConnectOptions::new()
        .filename(crate::store::config(&dir).database)
        .foreign_keys(true);
    let pool = sqlx::sqlite::SqlitePoolOptions::new()
        .max_connections(1)
        .connect_with(options)
        .await
        .unwrap();
    let a = account(&pool, "gmail", "alice@example.test").await.unwrap();
    sqlx::query(
        "INSERT INTO resync (account_id, started_at, label_after) \
         VALUES (?, '2026-12-17T09:00:00.000Z', 4)",
    )
    .bind(a)
    .execute(&pool)
    .await
    .unwrap();
    pool.close().await;

    let store = crate::store::Store::open(crate::store::config(&dir))
        .await
        .unwrap();
    let row: (Option<i64>,) = sqlx::query_as("SELECT label_after FROM resync")
        .fetch_one(store.read())
        .await
        .unwrap();
    assert_eq!(row, (Some(4),));
    let marks: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM resync_label_failed")
        .fetch_one(store.read())
        .await
        .unwrap();
    assert_eq!(marks, 0);
    store.close().await;
}

#[tokio::test]
async fn migration_0022_adds_history_columns() {
    let (store, _dir) = test_store().await;
    let id = account(store.write(), "gmail", "a@example.test")
        .await
        .unwrap();
    let row: (Option<String>, Option<String>, Option<String>, i64) = sqlx::query_as(
        "SELECT history_run_at, history_done_at, history_error, history_indexed \
         FROM accounts WHERE id = ?",
    )
    .bind(id)
    .fetch_one(store.read())
    .await
    .unwrap();
    assert_eq!(row, (None, None, None, 0));
}

#[tokio::test]
async fn migration_0023_keeps_pending_mails_due_at_once() {
    use chrono::{TimeZone, Utc};
    use domain::{AccountId, MailId};
    use ports::MailRepository;

    let dir = tempfile::TempDir::new().unwrap();
    database_at_version(&dir, 22).await;
    let options = sqlx::sqlite::SqliteConnectOptions::new()
        .filename(crate::store::config(&dir).database)
        .foreign_keys(true);
    let pool = sqlx::sqlite::SqlitePoolOptions::new()
        .max_connections(1)
        .connect_with(options)
        .await
        .unwrap();
    let a = account(&pool, "gmail", "bob@example.test").await.unwrap();
    let pending = mail(
        &pool,
        a,
        &[
            ("category", "'work'"),
            ("action", "'archive'"),
            ("action_status", "'pending'"),
        ],
    )
    .await
    .unwrap();
    pool.close().await;

    let store = crate::store::Store::open(crate::store::config(&dir))
        .await
        .unwrap();
    let now = Utc.with_ymd_and_hms(2026, 12, 23, 0, 0, 0).unwrap();
    let rows = store.pending(AccountId::new(a), now).await.unwrap();
    let seen: Vec<_> = rows.iter().map(|r| (r.id, r.attempts)).collect();
    assert_eq!(seen, [(MailId::new(pending), 0)]);
    store.close().await;
}

#[tokio::test]
async fn migration_0024_keeps_a_run_in_progress_unblocked() {
    use domain::{AccountId, MailId};
    use ports::ResyncRepository;

    let dir = tempfile::TempDir::new().unwrap();
    database_at_version(&dir, 23).await;
    let options = sqlx::sqlite::SqliteConnectOptions::new()
        .filename(crate::store::config(&dir).database)
        .foreign_keys(true);
    let pool = sqlx::sqlite::SqlitePoolOptions::new()
        .max_connections(1)
        .connect_with(options)
        .await
        .unwrap();
    let a = account(&pool, "gmail", "bob@example.test").await.unwrap();
    mail(&pool, a, &[("locked", "1")]).await.unwrap();
    sqlx::query(
        "INSERT INTO resync (account_id, started_at, label_after) \
         VALUES (?, '2026-12-24T09:00:00.000Z', 4)",
    )
    .bind(a)
    .execute(&pool)
    .await
    .unwrap();
    pool.close().await;

    let store = crate::store::Store::open(crate::store::config(&dir))
        .await
        .unwrap();
    let state = store.get(AccountId::new(a)).await.unwrap();
    assert_eq!(state.label_after, Some(MailId::new(4)));
    assert_eq!(state.label_blocked, None);
    let tries: i64 = sqlx::query_scalar("SELECT lock_tries FROM mails")
        .fetch_one(store.read())
        .await
        .unwrap();
    assert_eq!(tries, 0);
    store.close().await;
}

#[tokio::test]
async fn migration_0032_gives_the_actions_to_claude_and_keeps_the_audit() {
    let dir = tempfile::TempDir::new().unwrap();
    database_at_version(&dir, 31).await;
    let options = sqlx::sqlite::SqliteConnectOptions::new()
        .filename(crate::store::config(&dir).database)
        .foreign_keys(true);
    let pool = sqlx::sqlite::SqlitePoolOptions::new()
        .max_connections(1)
        .connect_with(options)
        .await
        .unwrap();
    let a = account(&pool, "gmail", "bob@example.test").await.unwrap();
    let acted = [("action", "'archive'"), ("action_status", "'applied'")];
    mail(&pool, a, &acted).await.unwrap();
    mail(&pool, a, &[("provider_id", "'m2'")]).await.unwrap();
    let audit = |action: &str| {
        format!(
            "INSERT INTO audit (at, actor, resource, resource_id, action) \
             VALUES ('2026-12-29T09:00:00.000Z', 'system', 'mail', '1', '{action}')"
        )
    };
    exec(&pool, &audit("locked")).await.unwrap();
    assert!(exec(&pool, &audit("muted")).await.is_err());
    pool.close().await;

    let store = crate::store::Store::open(crate::store::config(&dir))
        .await
        .unwrap();
    let origins: Vec<Option<String>> =
        sqlx::query_scalar("SELECT action_origin FROM mails ORDER BY id")
            .fetch_all(store.read())
            .await
            .unwrap();
    // The first one came with the database.
    assert_eq!(origins, [None, Some("claude_decision".to_owned()), None]);
    for action in ["muted", "unmuted"] {
        exec(store.write(), &audit(action)).await.unwrap();
    }
    assert_eq!(count(store.read(), "audit").await, 3);
    store.close().await;
}

#[tokio::test]
async fn migration_0033_corrects_no_mail_and_keeps_the_audit() {
    let dir = tempfile::TempDir::new().unwrap();
    database_at_version(&dir, 32).await;
    let options = sqlx::sqlite::SqliteConnectOptions::new()
        .filename(crate::store::config(&dir).database)
        .foreign_keys(true);
    let pool = sqlx::sqlite::SqlitePoolOptions::new()
        .max_connections(1)
        .connect_with(options)
        .await
        .unwrap();
    let a = account(&pool, "gmail", "bob@example.test").await.unwrap();
    mail(&pool, a, &[("category", "'work'")]).await.unwrap();
    let audit = |action: &str| {
        format!(
            "INSERT INTO audit (at, actor, resource, resource_id, action) \
             VALUES ('2026-12-29T09:00:00.000Z', 'system', 'mail', '1', '{action}')"
        )
    };
    exec(&pool, &audit("locked")).await.unwrap();
    assert!(exec(&pool, &audit("corrected")).await.is_err());
    pool.close().await;

    let store = crate::store::Store::open(crate::store::config(&dir))
        .await
        .unwrap();
    let corrected = "SELECT COUNT(*) FROM mails \
                     WHERE corrected_at IS NOT NULL OR corrected_from IS NOT NULL";
    let corrected: i64 = sqlx::query_scalar(corrected)
        .fetch_one(store.read())
        .await
        .unwrap();
    assert_eq!(corrected, 0);
    let actions = [
        "corrected",
        "phishing_flagged",
        "phishing_cleared",
        "spam_confirmed",
        "spam_unconfirmed",
    ];
    for action in actions {
        exec(store.write(), &audit(action)).await.unwrap();
    }
    assert_eq!(count(store.read(), "audit").await, 6);
    store.close().await;
}

#[tokio::test]
async fn migration_0034_leaves_no_mail_out_and_keeps_the_audit() {
    let dir = tempfile::TempDir::new().unwrap();
    database_at_version(&dir, 33).await;
    let options = sqlx::sqlite::SqliteConnectOptions::new()
        .filename(crate::store::config(&dir).database)
        .foreign_keys(true);
    let pool = sqlx::sqlite::SqlitePoolOptions::new()
        .max_connections(1)
        .connect_with(options)
        .await
        .unwrap();
    let a = account(&pool, "gmail", "bob@example.test").await.unwrap();
    mail(&pool, a, &[("category", "'work'")]).await.unwrap();
    let audit = |action: &str| {
        format!(
            "INSERT INTO audit (at, actor, resource, resource_id, action) \
             VALUES ('2026-12-29T09:00:00.000Z', 'system', 'mail', '1', '{action}')"
        )
    };
    exec(&pool, &audit("spam_unconfirmed")).await.unwrap();
    assert!(exec(&pool, &audit("left_out")).await.is_err());
    pool.close().await;

    let store = crate::store::Store::open(crate::store::config(&dir))
        .await
        .unwrap();
    let marks: Vec<i64> = sqlx::query_scalar("SELECT left_out FROM mails")
        .fetch_all(store.read())
        .await
        .unwrap();
    // The one of `database_at_version`, and the one above.
    assert_eq!(marks, [0, 0]);
    for action in ["left_out", "counted_again"] {
        exec(store.write(), &audit(action)).await.unwrap();
    }
    assert_eq!(count(store.read(), "audit").await, 3);
    store.close().await;
}

#[tokio::test]
async fn migration_0035_settles_no_mail_and_keeps_the_audit() {
    let dir = tempfile::TempDir::new().unwrap();
    database_at_version(&dir, 34).await;
    let options = sqlx::sqlite::SqliteConnectOptions::new()
        .filename(crate::store::config(&dir).database)
        .foreign_keys(true);
    let pool = sqlx::sqlite::SqlitePoolOptions::new()
        .max_connections(1)
        .connect_with(options)
        .await
        .unwrap();
    let a = account(&pool, "gmail", "bob@example.test").await.unwrap();
    mail(&pool, a, &[("category", "'work'")]).await.unwrap();
    let audit = |action: &str| {
        format!(
            "INSERT INTO audit (at, actor, resource, resource_id, action) \
             VALUES ('2026-12-29T09:00:00.000Z', 'system', 'mail', '1', '{action}')"
        )
    };
    exec(&pool, &audit("counted_again")).await.unwrap();
    assert!(exec(&pool, &audit("settled")).await.is_err());
    pool.close().await;

    let store = crate::store::Store::open(crate::store::config(&dir))
        .await
        .unwrap();
    let marks: Vec<i64> = sqlx::query_scalar("SELECT settled FROM mails")
        .fetch_all(store.read())
        .await
        .unwrap();
    // The one of `database_at_version`, and the one above.
    assert_eq!(marks, [0, 0]);
    for action in ["settled", "unsettled"] {
        exec(store.write(), &audit(action)).await.unwrap();
    }
    assert_eq!(count(store.read(), "audit").await, 3);
    store.close().await;
}

/// The write connection of a database left at an older version.
async fn raw_pool(dir: &tempfile::TempDir) -> SqlitePool {
    sqlx::sqlite::SqlitePoolOptions::new()
        .max_connections(1)
        .connect_with(
            sqlx::sqlite::SqliteConnectOptions::new()
                .filename(crate::store::config(dir).database)
                .foreign_keys(true),
        )
        .await
        .unwrap()
}

/// Runs the migrations up to `last` on `pool`, with foreign keys off as
/// `Store::open` does.
async fn migrate_to(pool: &SqlitePool, last: i64) {
    let mut migrator = sqlx::migrate!("./migrations");
    migrator.migrations = migrator
        .migrations
        .iter()
        .filter(|m| m.version <= last)
        .cloned()
        .collect::<Vec<_>>()
        .into();
    exec(pool, "PRAGMA foreign_keys = OFF").await.unwrap();
    migrator.run(pool).await.unwrap();
    exec(pool, "PRAGMA foreign_keys = ON").await.unwrap();
}

/// Every row of `mails`, a `(column, SQL literal)` for each of its values.
async fn mail_rows(pool: &SqlitePool) -> Vec<Vec<(String, String)>> {
    let columns: Vec<String> = sqlx::query_scalar("SELECT name FROM pragma_table_info('mails')")
        .fetch_all(pool)
        .await
        .unwrap();
    let mut rows = Vec::new();
    for column in columns {
        let values: Vec<String> =
            sqlx::query_scalar(&format!("SELECT quote({column}) FROM mails ORDER BY id"))
                .fetch_all(pool)
                .await
                .unwrap();
        rows.resize(values.len(), Vec::new());
        for (row, value) in rows.iter_mut().zip(values) {
            row.push((column.clone(), value));
        }
    }
    rows
}

/// The definitions of `mails`, its indexes and its triggers, without
/// comments nor spaces.
async fn mails_schema(pool: &SqlitePool) -> Vec<(String, String)> {
    let rows: Vec<(String, String)> = sqlx::query_as(
        "SELECT name, sql FROM sqlite_master \
         WHERE tbl_name = 'mails' AND sql IS NOT NULL ORDER BY name",
    )
    .fetch_all(pool)
    .await
    .unwrap();
    rows.into_iter()
        .map(|(name, sql)| {
            let code: String = sql
                .lines()
                .map(|line| line.split("--").next().unwrap_or_default())
                .collect();
            (name, code.split_whitespace().collect())
        })
        .collect()
}

/// 0037 rebuilds `mails` (#302): apart from AUTOINCREMENT the table, its
/// indexes and its triggers are the same, no value moves to another column,
/// and the moves of a mail, which reference it, stay.
#[tokio::test]
async fn migration_0037_keeps_the_mails_and_their_moves() {
    let dir = tempfile::TempDir::new().unwrap();
    database_at_version(&dir, 36).await;
    let pool = raw_pool(&dir).await;
    let a = account(&pool, "gmail", "bob@example.test").await.unwrap();
    // Every column with a value that is not its default; those that hold
    // the same type each have their own, or differ in the second mail.
    let full = mail(
        &pool,
        a,
        &[
            ("message_key", "'<key@example.test>'"),
            ("thread_id", "'thread'"),
            ("received_at", "'2026-12-01T00:00:00.000Z'"),
            ("sender", "'carol@example.test'"),
            ("sender_name", "'Carol'"),
            ("recipients", "'[\"bob@example.test\"]'"),
            ("subject", "'Quarterly invented report'"),
            ("dmarc_passed", "1"),
            ("body", "'An invented body'"),
            ("location", "'folder'"),
            ("folder_path", "'Projects'"),
            ("source", "'junk'"),
            ("is_read", "1"),
            ("locked", "1"),
            ("gone_since", "'2026-12-02T00:00:00.000Z'"),
            ("review", "'rescued'"),
            ("review_at", "'2026-12-03T00:00:00.000Z'"),
            ("category", "'work'"),
            ("priority", "'high'"),
            ("needs_reply", "1"),
            ("spam_confidence", "12"),
            ("summary", "'An invented summary'"),
            ("reason", "'An invented reason'"),
            ("classified_at", "'2026-12-04T00:00:00.000Z'"),
            ("model", "'a-model'"),
            ("input_tokens", "101"),
            ("output_tokens", "102"),
            ("billing", "'batch'"),
            ("ai_outcome", "'classified'"),
            ("action", "'archive'"),
            ("action_status", "'pending'"),
            ("touched_at", "'2026-12-05T00:00:00.000Z'"),
            ("ai_tried_at", "'2026-12-06T00:00:00.000Z'"),
            ("action_attempts", "3"),
            ("action_retry_at", "'2026-12-07T00:00:00.000Z'"),
            ("lock_tries", "4"),
            ("read_set_at", "'2026-12-08T00:00:00.000Z'"),
            ("read_asked_at", "'2026-12-09T00:00:00.000Z'"),
            ("moved_at", "'2026-12-10T00:00:00.000Z'"),
            ("lock_changed_at", "'2026-12-11T00:00:00.000Z'"),
            ("action_origin", "'mute'"),
            ("corrected_from", "'personal'"),
            ("corrected_at", "'2026-12-12T00:00:00.000Z'"),
            ("left_out", "1"),
        ],
    )
    .await
    .unwrap();
    // The flags: one per mail, so that two of them swapped show.
    for flag in [
        "locked_remote",
        "is_phishing",
        "settled",
        "needs_reply",
        "locked",
        "dmarc_passed",
    ] {
        mail(&pool, a, &[(flag, "1")]).await.unwrap();
    }
    for sql in [
        format!(
            "INSERT INTO jobs (id, kind, status, created_at) VALUES (1, 'move', 'succeeded', {AT})"
        ),
        "INSERT INTO move_jobs (job_id, target) VALUES (1, 'archive')".to_owned(),
        format!(
            "INSERT INTO mail_moves (job_id, mail_id, state, from_location) \
             VALUES (1, {full}, 'moved', 'inbox')"
        ),
    ] {
        exec(&pool, &sql).await.unwrap();
    }
    let rows = mail_rows(&pool).await;
    // The first mail of `database_at_version` holds only defaults: a column
    // that no mail fills would not show that it was left out of the copy.
    for (index, (column, default)) in rows[0].iter().enumerate() {
        assert!(
            rows.iter().any(|row| row[index].1 != *default),
            "no mail fills {column}"
        );
    }
    let schema = mails_schema(&pool).await;

    migrate_to(&pool, 37).await;

    assert_eq!(mail_rows(&pool).await, rows);
    let rebuilt: Vec<(String, String)> = mails_schema(&pool)
        .await
        .into_iter()
        .map(|(name, sql)| (name, sql.replace("PRIMARYKEYAUTOINCREMENT", "PRIMARYKEY")))
        .collect();
    assert_eq!(rebuilt, schema);
    let moves: Vec<i64> = sqlx::query_scalar("SELECT mail_id FROM mail_moves")
        .fetch_all(&pool)
        .await
        .unwrap();
    assert_eq!(moves, [full]);
    // The reference still names the rebuilt table: the move goes with its mail.
    exec(&pool, &format!("DELETE FROM mails WHERE id = {full}"))
        .await
        .unwrap();
    assert_eq!(count(&pool, "mail_moves").await, 0);
    // The ids go on after the mails copied, even once they are deleted.
    let last = i64::try_from(rows.len()).unwrap();
    exec(&pool, "DELETE FROM mails").await.unwrap();
    assert_eq!(mail(&pool, a, &[]).await.unwrap(), last + 1);
    pool.close().await;
}

/// A mail deleted before 0037 keeps its id as well, wherever it is still
/// written, even when no mail is left.
#[tokio::test]
async fn migration_0037_gives_no_id_still_written_somewhere() {
    let audit = |resource: &str| {
        format!(
            "INSERT INTO audit (at, actor, resource, resource_id, action) \
             VALUES ({AT}, 'system', '{resource}', '70', 'updated')"
        )
    };
    let resync = |column: &str| format!("INSERT INTO resync (account_id, {column}) VALUES (1, 70)");
    for (left, next) in [
        (audit("mail").replace("'updated'", "'pruned'"), 71),
        // The id of something else says nothing of the mails.
        (audit("account"), 1),
        (resync("label_after"), 71),
        (resync("label_walked"), 71),
        (resync("label_blocked_mail"), 71),
        (
            "INSERT INTO resync_label_failed (account_id, mail_id) VALUES (1, 70)".to_owned(),
            71,
        ),
    ] {
        let dir = tempfile::TempDir::new().unwrap();
        database_at_version(&dir, 36).await;
        let pool = raw_pool(&dir).await;
        exec(&pool, "DELETE FROM mails").await.unwrap();
        exec(&pool, &left).await.unwrap();
        pool.close().await;

        let store = crate::store::Store::open(crate::store::config(&dir))
            .await
            .unwrap();
        assert_eq!(mail(store.write(), 1, &[]).await.unwrap(), next, "{left}");
        store.close().await;
    }
}

#[tokio::test]
async fn the_id_of_a_deleted_mail_is_not_given_again() {
    let (store, _dir) = test_store().await;
    let w = store.write();
    let a = account(w, "gmail", "alice@example.com").await.unwrap();
    mail(w, a, &[]).await.unwrap();
    let newest = mail(w, a, &[]).await.unwrap();
    exec(w, &format!("DELETE FROM mails WHERE id = {newest}"))
        .await
        .unwrap();
    assert_eq!(mail(w, a, &[]).await.unwrap(), newest + 1);
    // Nor when they all go, as with the account.
    exec(w, "DELETE FROM mails").await.unwrap();
    assert_eq!(mail(w, a, &[]).await.unwrap(), newest + 2);
}

#[tokio::test]
async fn migration_0038_keeps_the_moves_with_no_sender_trusted() {
    let dir = tempfile::TempDir::new().unwrap();
    database_at_version(&dir, 37).await;
    let pool = raw_pool(&dir).await;
    for sql in [
        "INSERT INTO jobs (id, kind, status, created_at) \
         VALUES (1, 'mails_move', 'succeeded', '2026-12-29T09:00:00.000Z')",
        "INSERT INTO move_jobs (job_id, target) VALUES (1, 'junk')",
    ] {
        exec(&pool, sql).await.unwrap();
    }
    migrate_to(&pool, 38).await;
    let kept: Vec<(i64, String, Option<String>)> =
        sqlx::query_as("SELECT job_id, target, trusted FROM move_jobs")
            .fetch_all(&pool)
            .await
            .unwrap();
    assert_eq!(kept, [(1, "junk".to_owned(), None)]);
    pool.close().await;
}
