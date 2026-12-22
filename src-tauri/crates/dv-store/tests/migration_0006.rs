//! Migration `0006`: downloads of a database at version `0005` keep their data and have no notice.

#![allow(clippy::unwrap_used, reason = "test")]

use std::borrow::Cow;

use dv_core::{DownloadId, DownloadNotice, DownloadStatus};
use dv_store::Store;
use sqlx::migrate::Migrator;
use sqlx::sqlite::{SqliteConnectOptions, SqlitePoolOptions};

#[tokio::test]
async fn upgrade_from_0005_keeps_downloads() {
    let dir = std::env::temp_dir().join(format!("dv-store-mig6-{}", uuid::Uuid::now_v7()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("downvid.db");
    let all = sqlx::migrate!("./migrations");
    let old = Migrator {
        migrations: Cow::Owned(
            all.migrations
                .iter()
                .filter(|m| m.version <= 5)
                .cloned()
                .collect(),
        ),
        ..Migrator::DEFAULT
    };
    assert_eq!(old.migrations.len(), 5);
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
    sqlx::query(
        "INSERT INTO downloads (id, url, title, request, output_dir, status, created_at, \
         media_url) \
         VALUES ('d1', 'https://page.example/ep', 'Episode', ?, 'out', 'done', 1, \
         'https://cdn.example/ep.mp4')",
    )
    .bind(r#"{"mode":"audio","container":"mp3","bitrateK":320}"#)
    .execute(&pool)
    .await
    .unwrap();
    pool.close().await;

    let store = Store::open(&path).await.unwrap();
    let id = DownloadId("d1".to_owned());
    let row = store.get_download(&id).await.unwrap().unwrap();
    assert_eq!(row.title.as_deref(), Some("Episode"));
    assert_eq!(row.status, DownloadStatus::Done);
    assert_eq!(row.notice, None);
    assert_eq!(
        store.media_url(&id).await.unwrap().as_deref(),
        Some("https://cdn.example/ep.mp4")
    );
    store
        .set_notice(&id, DownloadNotice::NoSound)
        .await
        .unwrap();
    let row = store.get_download(&id).await.unwrap().unwrap();
    assert_eq!(row.notice, Some(DownloadNotice::NoSound));
    store.close().await;
    drop(store);
    for _ in 0..40 {
        if std::fs::remove_dir_all(&dir).is_ok() {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
}
