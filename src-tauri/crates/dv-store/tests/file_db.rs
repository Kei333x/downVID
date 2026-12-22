//! Opening from a file: reopening and migration not reapplied.

use dv_core::{CodecPreference, Container, DownloadStatus, FormatRequest, NewDownload};
use dv_store::Store;

#[tokio::test]
async fn reopening_keeps_data_and_does_not_reapply_migrations() {
    let dir = std::env::temp_dir().join(format!("dv-store-test-{}", uuid::Uuid::now_v7()));
    std::fs::create_dir_all(&dir).expect("temporary folder");
    let path = dir.join("downvid.db");

    let store = Store::open(&path).await.expect("first open");
    let new = NewDownload {
        media_url: None,
        url: "https://example.com/v".to_owned(),
        extractor: None,
        media_id: None,
        title: Some("Persistent".to_owned()),
        uploader: None,
        duration_s: None,
        thumbnail_url: None,
        request: FormatRequest::Video {
            max_height: None,
            max_fps: None,
            codec: CodecPreference::Any,
            hdr: false,
            container: Container::Mp4,
        },
        quality_label: None,
        output_dir: "C:\\Video".to_owned(),
        priority: 0,
        subtitles: None,
        playlist: None,
    };
    let row = store.insert_download(&new, 42).await.expect("insert");
    store.set_setting("language", &"it").await.expect("setting");
    store.close().await;
    drop(store);

    let reopened = Store::open(&path).await.expect("reopen");
    let read = reopened
        .get_download(&row.id)
        .await
        .expect("get")
        .expect("still present");
    assert_eq!(read.title.as_deref(), Some("Persistent"));
    assert_eq!(read.status, DownloadStatus::Queued);
    assert_eq!(
        reopened
            .get_setting::<String>("language")
            .await
            .expect("get"),
        Some("it".to_owned())
    );
    // If the migration were reapplied, `CREATE TABLE` would already fail in `open`;
    // besides, the inserted row would be the only one and not duplicated.
    let page = reopened
        .list_downloads(dv_core::DownloadFilter::All, None, 10)
        .await
        .expect("list");
    assert_eq!(page.items.len(), 1);
    reopened.close().await;
    drop(reopened);

    // On Windows the sqlite threads release the file shortly after `close`: the cleanup (which
    // is not what the test is about) retries for a while and then leaves the temporary folder.
    for _ in 0..40 {
        if std::fs::remove_dir_all(&dir).is_ok() {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
}
