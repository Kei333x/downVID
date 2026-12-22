//! Migration `0005`: subscriptions of a database at version `0004` keep their data and are known
//! to have read only the first items of their feed.

#![allow(clippy::unwrap_used, reason = "test")]

use std::borrow::Cow;

use dv_core::{FormatRequest, SubscriptionId};
use dv_store::{ItemsKnown, Store};
use sqlx::migrate::Migrator;
use sqlx::sqlite::{SqliteConnectOptions, SqlitePoolOptions};

#[tokio::test]
async fn upgrade_from_0004_keeps_subscriptions() {
    let dir = std::env::temp_dir().join(format!("dv-store-mig5-{}", uuid::Uuid::now_v7()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("downvid.db");
    let all = sqlx::migrate!("./migrations");
    let old = Migrator {
        migrations: Cow::Owned(
            all.migrations
                .iter()
                .filter(|m| m.version <= 4)
                .cloned()
                .collect(),
        ),
        ..Migrator::DEFAULT
    };
    assert_eq!(old.migrations.len(), 4);
    let options = SqliteConnectOptions::new()
        .filename(&path)
        .create_if_missing(true)
        .foreign_keys(true);
    let pool = SqlitePoolOptions::new()
        .max_connections(1)
        .connect_with(options)
        .await
        .unwrap();
    old.run(&pool).await.unwrap();
    let request = FormatRequest::Audio {
        container: dv_core::Container::Mp3,
        bitrate_k: Some(320),
    };
    sqlx::query(
        "INSERT INTO subscriptions (id, url, title, request, check_every_m, last_check_at, \
         queued_total, created_at) \
         VALUES ('s1', 'https://videos.example/list', 'List', ?, 60, 1000, 4, 1)",
    )
    .bind(serde_json::to_string(&request).unwrap())
    .execute(&pool)
    .await
    .unwrap();
    sqlx::query("INSERT INTO subscription_items VALUES ('s1', 'v1', 1), ('s1', 'v2', 1)")
        .execute(&pool)
        .await
        .unwrap();
    pool.close().await;

    let store = Store::open(&path).await.unwrap();
    let id = SubscriptionId("s1".to_owned());
    let record = store.get_subscription(&id).await.unwrap().unwrap();
    assert_eq!(record.subscription.title.as_deref(), Some("List"));
    assert_eq!(record.subscription.queued_total, 4);
    assert_eq!(
        (record.retry_at, record.items_known),
        (None, ItemsKnown::First)
    );
    let ids = ["v1", "v2", "v3"].map(str::to_owned);
    assert_eq!(store.seen_among(&id, &ids).await.unwrap().len(), 2);
    // The interval still counts from the last check.
    let due_at = 1000 + 60 * 60_000;
    assert!(
        store
            .due_subscriptions(due_at - 1)
            .await
            .unwrap()
            .is_empty()
    );
    assert_eq!(store.due_subscriptions(due_at).await.unwrap(), [record]);

    for known in [ItemsKnown::Incomplete, ItemsKnown::All] {
        store.set_items_known(&id, known).await.unwrap();
        let record = store.get_subscription(&id).await.unwrap().unwrap();
        assert_eq!(record.items_known, known);
    }
    store
        .record_check(&id, 4000, None, 0, None, Some(5000))
        .await
        .unwrap();
    let due = store.due_subscriptions(5000).await.unwrap();
    assert!(due.len() == 1 && due[0].is_due(5000));
    assert!(!due[0].is_due(4999));
    // The next check goes back to the interval.
    store
        .record_check(&id, 5000, None, 0, None, None)
        .await
        .unwrap();
    assert!(store.due_subscriptions(6000).await.unwrap().is_empty());
    store.close().await;
    drop(store);
    for _ in 0..40 {
        if std::fs::remove_dir_all(&dir).is_ok() {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
}
