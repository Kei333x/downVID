//! Migration `0003`: from a database already at version `0002` (with data) to subscriptions.

use std::borrow::Cow;

use dv_core::{CodecPreference, Container, FormatRequest, NewSubscription};
use dv_store::Store;
use sqlx::migrate::Migrator;
use sqlx::sqlite::{SqliteConnectOptions, SqlitePoolOptions};

fn new_sub() -> NewSubscription {
    NewSubscription {
        url: "https://www.youtube.com/@channel".to_owned(),
        request: FormatRequest::Video {
            max_height: None,
            max_fps: None,
            codec: CodecPreference::Any,
            hdr: false,
            container: Container::Mp4,
        },
        subtitles: None,
        output_dir: None,
        check_every_m: 60,
        download_latest: 0,
        skip_shorts: false,
        skip_live: false,
    }
}

#[tokio::test]
async fn upgrade_from_0002_keeps_downloads_and_enables_subscriptions() {
    let dir = std::env::temp_dir().join(format!("dv-store-mig-{}", uuid::Uuid::now_v7()));
    std::fs::create_dir_all(&dir).expect("temporary folder");
    let path = dir.join("downvid.db");

    // "Old" database: only migrations 0001 and 0002, plus one row in `downloads`.
    let all = sqlx::migrate!("./migrations");
    let old = Migrator {
        migrations: Cow::Owned(
            all.migrations
                .iter()
                .filter(|m| m.version <= 2)
                .cloned()
                .collect(),
        ),
        ..Migrator::DEFAULT
    };
    assert_eq!(old.migrations.len(), 2);
    let options = SqliteConnectOptions::new()
        .filename(&path)
        .create_if_missing(true)
        .foreign_keys(true);
    let pool = SqlitePoolOptions::new()
        .max_connections(1)
        .connect_with(options)
        .await
        .expect("pool");
    old.run(&pool).await.expect("old migrations");
    let request = serde_json::to_string(&new_sub().request).expect("json");
    sqlx::query(
        "INSERT INTO downloads (id, url, request, output_dir, status, created_at) \
         VALUES ('d1', 'https://example.com/v', ?, 'C:/Video', 'done', 1)",
    )
    .bind(request)
    .execute(&pool)
    .await
    .expect("test row");
    pool.close().await;

    // Opening with the current code: applies only 0003.
    let store = Store::open(&path).await.expect("migration 0003");
    let kept = store
        .get_download(&dv_core::DownloadId("d1".to_owned()))
        .await
        .expect("get")
        .expect("the download survives the migration");
    assert_eq!(kept.url, "https://example.com/v");

    let record = store
        .insert_subscription(&new_sub(), 7)
        .await
        .expect("insert after the migration");
    assert_eq!(record.subscription.created_at, 7);
    assert_eq!(store.list_subscriptions().await.expect("list").len(), 1);
    store.close().await;
    drop(store);

    for _ in 0..40 {
        if std::fs::remove_dir_all(&dir).is_ok() {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
}
