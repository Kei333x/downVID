//! Repository tests on an in-memory database.

#![allow(clippy::unwrap_used, reason = "test")]

use dv_core::{CodecPreference, Container, ProgressPhase};

use super::*;

fn new_download(url: &str) -> NewDownload {
    NewDownload {
        media_url: None,
        url: url.to_owned(),
        extractor: Some("youtube".to_owned()),
        media_id: Some("abc".to_owned()),
        title: Some("Title".to_owned()),
        uploader: Some("Author".to_owned()),
        duration_s: Some(12.5),
        thumbnail_url: Some("https://example.com/t.jpg".to_owned()),
        request: FormatRequest::Video {
            max_height: Some(1080),
            max_fps: Some(60),
            codec: CodecPreference::Av1,
            hdr: true,
            container: Container::Mp4,
        },
        quality_label: Some("1080p60 HDR".to_owned()),
        output_dir: "C:\\Video".to_owned(),
        priority: 0,
        subtitles: None,
        playlist: None,
    }
}

async fn store() -> Store {
    Store::open_in_memory().await.expect("in-memory database")
}

async fn add(store: &Store, url: &str, priority: i32, now_ms: i64) -> DownloadRow {
    let mut new = new_download(url);
    new.priority = priority;
    store.insert_download(&new, now_ms).await.expect("insert")
}

fn progress(id: &DownloadId, value: f64) -> DownloadProgress {
    DownloadProgress {
        id: id.clone(),
        progress: value,
        bytes_done: Some(500),
        bytes_total: Some(1000),
        speed_bps: Some(2048.5),
        eta_s: Some(7),
        phase: ProgressPhase::Download,
    }
}

fn user_error() -> UserError {
    UserError {
        code: ErrorCode::Network,
        message: "No network".to_owned(),
        detail: Some("ERROR: timeout".to_owned()),
    }
}

#[tokio::test]
async fn insert_and_get_round_trip() {
    let store = store().await;
    let new = new_download("https://example.com/v");
    let row = store.insert_download(&new, 1000).await.expect("insert");
    assert_eq!(row.status, DownloadStatus::Queued);
    assert_eq!(row.url, new.url);
    assert_eq!(row.title, new.title);
    assert_eq!(row.duration_s, Some(12.5));
    assert_eq!(row.request, new.request);
    assert_eq!(row.created_at, 1000);
    assert_eq!(row.attempts, 0);
    assert!(row.progress.abs() < f64::EPSILON);
    assert_eq!(row.started_at, None);
    assert_eq!(row.error, None);
    let fetched = store.get_download(&row.id).await.expect("get");
    assert_eq!(fetched, Some(row));
    let missing = store
        .get_download(&DownloadId("nope".to_owned()))
        .await
        .expect("get");
    assert_eq!(missing, None);
}

#[tokio::test]
async fn ids_are_unique_and_sortable() {
    let store = store().await;
    let a = add(&store, "a", 0, 1).await;
    let b = add(&store, "b", 0, 2).await;
    assert_ne!(a.id, b.id);
    assert_eq!(a.id.0.len(), 36);
}

#[tokio::test]
async fn format_request_variants_round_trip() {
    let store = store().await;
    let variants = [
        FormatRequest::Video {
            max_height: None,
            max_fps: None,
            codec: CodecPreference::Any,
            hdr: false,
            container: Container::Mkv,
        },
        FormatRequest::Audio {
            container: Container::Mp3,
            bitrate_k: Some(320),
        },
        FormatRequest::Exact {
            video_format_id: Some("137".to_owned()),
            audio_format_id: None,
            container: Container::Webm,
        },
    ];
    for request in variants {
        let mut new = new_download("u");
        new.request = request.clone();
        let row = store.insert_download(&new, 1).await.expect("insert");
        let read = store
            .get_download(&row.id)
            .await
            .expect("get")
            .expect("present");
        assert_eq!(read.request, request);
    }
}

#[tokio::test]
async fn pagination_over_three_pages_has_no_gaps_or_duplicates() {
    let store = store().await;
    let mut created = Vec::new();
    for i in 0..7 {
        created.push(add(&store, &format!("u{i}"), 0, i).await.id);
        // v7 ids are ordered by millisecond: make sure the ids are distinct over time
        tokio::time::sleep(std::time::Duration::from_millis(2)).await;
    }
    let mut seen = Vec::new();
    let mut cursor: Option<DownloadId> = None;
    let mut pages = 0;
    loop {
        let page = store
            .list_downloads(DownloadFilter::All, cursor.as_ref(), 3)
            .await
            .expect("list");
        pages += 1;
        assert!(page.items.len() <= 3);
        seen.extend(page.items.iter().map(|r| r.id.clone()));
        match page.next_cursor {
            Some(next) => cursor = Some(next),
            None => break,
        }
    }
    assert_eq!(pages, 3);
    created.reverse();
    assert_eq!(seen, created);
}

#[tokio::test]
async fn exact_page_size_has_no_next_cursor() {
    let store = store().await;
    for i in 0..3 {
        add(&store, &format!("u{i}"), 0, i).await;
    }
    let page = store
        .list_downloads(DownloadFilter::All, None, 3)
        .await
        .expect("list");
    assert_eq!(page.items.len(), 3);
    assert_eq!(page.next_cursor, None);
}

#[tokio::test]
async fn every_filter_selects_its_statuses() {
    let store = store().await;
    let mut by_status = Vec::new();
    for status in DownloadStatus::ALL {
        let row = add(&store, status.as_str(), 0, 1).await;
        store
            .set_status(&row.id, status, None, 10)
            .await
            .expect("set_status");
        by_status.push((status, row.id));
    }
    for filter in [
        DownloadFilter::All,
        DownloadFilter::Active,
        DownloadFilter::Completed,
        DownloadFilter::Failed,
    ] {
        let page = store.list_downloads(filter, None, 100).await.expect("list");
        let mut got: Vec<_> = page.items.iter().map(|r| r.status).collect();
        got.sort_by_key(|s| s.as_str());
        let mut want: Vec<_> = filter.statuses().to_vec();
        want.sort_by_key(|s| s.as_str());
        assert_eq!(got, want, "filter {filter:?}");
    }
    assert_eq!(by_status.len(), 8);
}

#[tokio::test]
async fn filter_applies_together_with_cursor() {
    let store = store().await;
    let mut done = Vec::new();
    for i in 0..4 {
        let row = add(&store, &format!("u{i}"), 0, i).await;
        store
            .set_status(&row.id, DownloadStatus::Done, None, 5)
            .await
            .expect("status");
        done.push(row.id);
        add(&store, "queued", 0, i).await;
        tokio::time::sleep(std::time::Duration::from_millis(2)).await;
    }
    let first = store
        .list_downloads(DownloadFilter::Completed, None, 2)
        .await
        .expect("list");
    let second = store
        .list_downloads(DownloadFilter::Completed, first.next_cursor.as_ref(), 2)
        .await
        .expect("list");
    let mut all: Vec<_> = first
        .items
        .into_iter()
        .chain(second.items)
        .map(|r| r.id)
        .collect();
    all.sort();
    done.sort();
    assert_eq!(all, done);
    assert_eq!(second.next_cursor, None);
}

#[tokio::test]
async fn next_queued_orders_by_priority_then_age() {
    let store = store().await;
    let old_low = add(&store, "old_low", 0, 100).await;
    let new_low = add(&store, "new_low", 0, 300).await;
    let high = add(&store, "high", 5, 400).await;
    let mid_old = add(&store, "mid_old", 2, 50).await;
    let running = add(&store, "running", 9, 10).await;
    store
        .set_status(&running.id, DownloadStatus::Downloading, None, 20)
        .await
        .expect("status");
    let order: Vec<_> = store
        .next_queued(10)
        .await
        .expect("next")
        .into_iter()
        .map(|r| r.id)
        .collect();
    assert_eq!(
        order,
        vec![high.id, mid_old.id, old_low.id.clone(), new_low.id]
    );
    let limited = store.next_queued(2).await.expect("next");
    assert_eq!(limited.len(), 2);
}

#[tokio::test]
async fn started_at_is_set_once_on_first_downloading() {
    let store = store().await;
    let row = add(&store, "u", 0, 1).await;
    store
        .set_status(&row.id, DownloadStatus::Analyzing, None, 10)
        .await
        .expect("status");
    assert_eq!(get(&store, &row.id).await.started_at, None);
    store
        .set_status(&row.id, DownloadStatus::Downloading, None, 20)
        .await
        .expect("status");
    store
        .set_status(&row.id, DownloadStatus::Paused, None, 30)
        .await
        .expect("status");
    store
        .set_status(&row.id, DownloadStatus::Downloading, None, 40)
        .await
        .expect("status");
    assert_eq!(get(&store, &row.id).await.started_at, Some(20));
}

async fn get(store: &Store, id: &DownloadId) -> DownloadRow {
    store.get_download(id).await.expect("get").expect("present")
}

#[tokio::test]
async fn finished_at_set_on_end_states_and_cleared_on_queued() {
    let store = store().await;
    for status in [
        DownloadStatus::Done,
        DownloadStatus::Error,
        DownloadStatus::Canceled,
    ] {
        let row = add(&store, "u", 0, 1).await;
        store
            .set_status(&row.id, status, None, 99)
            .await
            .expect("status");
        assert_eq!(
            get(&store, &row.id).await.finished_at,
            Some(99),
            "{status:?}"
        );
        store
            .set_status(&row.id, DownloadStatus::Queued, None, 100)
            .await
            .expect("status");
        assert_eq!(get(&store, &row.id).await.finished_at, None, "{status:?}");
    }
    let row = add(&store, "u", 0, 1).await;
    store
        .set_status(&row.id, DownloadStatus::Paused, None, 5)
        .await
        .expect("status");
    assert_eq!(get(&store, &row.id).await.finished_at, None);
}

#[tokio::test]
async fn error_is_saved_and_cleared_by_other_states() {
    let store = store().await;
    let row = add(&store, "u", 0, 1).await;
    let error = user_error();
    store
        .set_status(&row.id, DownloadStatus::Error, Some(&error), 10)
        .await
        .expect("status");
    let failed = get(&store, &row.id).await;
    assert_eq!(failed.status, DownloadStatus::Error);
    assert_eq!(failed.error, Some(error.clone()));
    store
        .set_status(&row.id, DownloadStatus::Queued, Some(&error), 11)
        .await
        .expect("status");
    assert_eq!(get(&store, &row.id).await.error, None);
}

#[tokio::test]
async fn error_without_detail_round_trips_for_every_code() {
    let store = store().await;
    for code in [
        ErrorCode::Geo,
        ErrorCode::Private,
        ErrorCode::AgeRestricted,
        ErrorCode::LoginRequired,
        ErrorCode::RateLimited,
        ErrorCode::Network,
    ] {
        let row = add(&store, "u", 0, 1).await;
        let error = UserError {
            code,
            message: "m".to_owned(),
            detail: None,
        };
        store
            .set_status(&row.id, DownloadStatus::Error, Some(&error), 2)
            .await
            .expect("status");
        assert_eq!(get(&store, &row.id).await.error, Some(error));
    }
}

#[tokio::test]
async fn error_code_is_stored_as_camel_case_json() {
    let store = store().await;
    let row = add(&store, "u", 0, 1).await;
    let error = UserError {
        code: ErrorCode::AgeRestricted,
        message: "m".to_owned(),
        detail: None,
    };
    store
        .set_status(&row.id, DownloadStatus::Error, Some(&error), 2)
        .await
        .expect("status");
    let raw: String = sqlx::query_scalar("SELECT error_code FROM downloads WHERE id = ?")
        .bind(&row.id.0)
        .fetch_one(&store.pool)
        .await
        .expect("query");
    assert_eq!(raw, "ageRestricted");
}

#[tokio::test]
async fn done_sets_progress_to_one_and_queued_clears_speed() {
    let store = store().await;
    let row = add(&store, "u", 0, 1).await;
    store
        .set_progress(&progress(&row.id, 0.4))
        .await
        .expect("progress");
    store
        .set_status(&row.id, DownloadStatus::Done, None, 5)
        .await
        .expect("status");
    assert!((get(&store, &row.id).await.progress - 1.0).abs() < f64::EPSILON);

    let other = add(&store, "u2", 0, 1).await;
    store
        .set_progress(&progress(&other.id, 0.4))
        .await
        .expect("progress");
    store
        .set_status(&other.id, DownloadStatus::Queued, None, 5)
        .await
        .expect("status");
    let queued = get(&store, &other.id).await;
    assert_eq!(queued.speed_bps, None);
    assert_eq!(queued.eta_s, None);
    assert!((queued.progress - 0.4).abs() < f64::EPSILON);
}

#[tokio::test]
async fn set_status_unknown_id_is_not_found() {
    let store = store().await;
    let id = DownloadId("x".to_owned());
    let result = store.set_status(&id, DownloadStatus::Done, None, 1).await;
    assert!(matches!(result, Err(StoreError::NotFound(found)) if found == id));
}

#[tokio::test]
async fn progress_is_saved() {
    let store = store().await;
    let row = add(&store, "u", 0, 1).await;
    store
        .set_progress(&progress(&row.id, 0.5))
        .await
        .expect("progress");
    let read = get(&store, &row.id).await;
    assert!((read.progress - 0.5).abs() < f64::EPSILON);
    assert_eq!(read.bytes_done, Some(500));
    assert_eq!(read.bytes_total, Some(1000));
    assert_eq!(read.speed_bps, Some(2048.5));
    assert_eq!(read.eta_s, Some(7));
}

#[tokio::test]
async fn progress_unknown_id_is_not_found() {
    let store = store().await;
    let result = store
        .set_progress(&progress(&DownloadId("x".to_owned()), 0.1))
        .await;
    assert!(matches!(result, Err(StoreError::NotFound(_))));
}

#[tokio::test]
async fn media_info_is_updated() {
    let store = store().await;
    let mut new = new_download("u");
    new.title = None;
    new.extractor = None;
    let row = store.insert_download(&new, 1).await.expect("insert");
    let info = MediaInfoUpdate {
        extractor: Some("vimeo".to_owned()),
        media_id: Some("9".to_owned()),
        title: Some("T".to_owned()),
        uploader: Some("U".to_owned()),
        duration_s: Some(3.0),
        thumbnail_url: Some("https://x/y.png".to_owned()),
        media_url: Some("https://cdn.x/ep.mp4".to_owned()),
    };
    assert_eq!(store.media_url(&row.id).await.expect("before"), None);
    store.set_media_info(&row.id, &info).await.expect("info");
    assert_eq!(
        store.media_url(&row.id).await.expect("after"),
        info.media_url
    );
    let read = get(&store, &row.id).await;
    assert_eq!(read.extractor, info.extractor);
    assert_eq!(read.media_id, info.media_id);
    assert_eq!(read.title, info.title);
    assert_eq!(read.uploader, info.uploader);
    assert_eq!(read.duration_s, info.duration_s);
    assert_eq!(read.thumbnail_url, info.thumbnail_url);
    let missing = store
        .set_media_info(&DownloadId("x".to_owned()), &info)
        .await;
    assert!(matches!(missing, Err(StoreError::NotFound(_))));
    let missing = store.media_url(&DownloadId("x".to_owned())).await;
    assert!(matches!(missing, Err(StoreError::NotFound(_))));

    // Retry: the found video is to be looked for again, but nothing is lost meanwhile.
    let before = store.media_url(&row.id).await.expect("url");
    let title = get(&store, &row.id).await.title;
    assert!(before.is_some() && title.is_some());
    let to_replace = async || store.media_to_replace(&row.id).await.expect("replace");
    assert_eq!(to_replace().await, None);
    assert!(store.search_page_again(&row.id).await.expect("again"));
    assert_eq!(to_replace().await, before);
    assert_eq!(store.media_url(&row.id).await.expect("url"), before);
    assert_eq!(get(&store, &row.id).await.title, title);
    store.keep_found_media(&row.id).await.expect("keep");
    assert_eq!(to_replace().await, None);
    // Without a found video there is nothing to look for.
    let plain = add(&store, "plain", 0, 1).await;
    assert!(!store.search_page_again(&plain.id).await.expect("plain"));
}

#[tokio::test]
async fn output_path_is_saved() {
    let store = store().await;
    let row = add(&store, "u", 0, 1).await;
    store
        .set_output_path(&row.id, "C:\\Video\\a.mp4")
        .await
        .expect("path");
    assert_eq!(
        get(&store, &row.id).await.output_path.as_deref(),
        Some("C:\\Video\\a.mp4")
    );
    let missing = store
        .set_output_path(&DownloadId("x".to_owned()), "p")
        .await;
    assert!(matches!(missing, Err(StoreError::NotFound(_))));
}

#[tokio::test]
async fn attempts_increment_and_return_new_value() {
    let store = store().await;
    let row = add(&store, "u", 0, 1).await;
    assert_eq!(store.increment_attempts(&row.id).await.expect("inc"), 1);
    assert_eq!(store.increment_attempts(&row.id).await.expect("inc"), 2);
    assert_eq!(get(&store, &row.id).await.attempts, 2);
    let missing = store.increment_attempts(&DownloadId("x".to_owned())).await;
    assert!(matches!(missing, Err(StoreError::NotFound(_))));
}

#[tokio::test]
async fn reset_attempts_brings_the_counter_back_to_zero() {
    let store = store().await;
    let row = add(&store, "u", 0, 1).await;
    store.increment_attempts(&row.id).await.expect("inc");
    store.reset_attempts(&row.id).await.expect("reset");
    assert_eq!(get(&store, &row.id).await.attempts, 0);
    assert_eq!(store.increment_attempts(&row.id).await.expect("inc"), 1);
    let missing = store.reset_attempts(&DownloadId("x".to_owned())).await;
    assert!(matches!(missing, Err(StoreError::NotFound(_))));
}

#[tokio::test]
async fn delete_reports_whether_the_row_existed() {
    let store = store().await;
    let row = add(&store, "u", 0, 1).await;
    assert!(store.delete_download(&row.id).await.expect("delete"));
    assert!(!store.delete_download(&row.id).await.expect("delete"));
    assert_eq!(store.get_download(&row.id).await.expect("get"), None);
}

#[tokio::test]
async fn recover_after_restart_requeues_or_pauses_running_jobs() {
    for resume in [true, false] {
        let store = store().await;
        let mut running = Vec::new();
        for status in [
            DownloadStatus::Analyzing,
            DownloadStatus::Downloading,
            DownloadStatus::Postprocessing,
        ] {
            let row = add(&store, "u", 0, 1).await;
            store
                .set_status(&row.id, status, None, 2)
                .await
                .expect("status");
            store
                .set_progress(&progress(&row.id, 0.3))
                .await
                .expect("progress");
            running.push(row.id);
        }
        let untouched: Vec<_> = {
            let mut ids = Vec::new();
            for status in [
                DownloadStatus::Queued,
                DownloadStatus::Paused,
                DownloadStatus::Done,
                DownloadStatus::Error,
                DownloadStatus::Canceled,
            ] {
                let row = add(&store, "u", 0, 1).await;
                store
                    .set_status(&row.id, status, None, 2)
                    .await
                    .expect("status");
                ids.push((row.id, status));
            }
            ids
        };
        let changed = store.recover_after_restart(resume).await.expect("recover");
        assert_eq!(changed, 3);
        let expected = if resume {
            DownloadStatus::Queued
        } else {
            DownloadStatus::Paused
        };
        for id in running {
            let row = get(&store, &id).await;
            assert_eq!(row.status, expected);
            assert_eq!(row.speed_bps, None);
            assert_eq!(row.eta_s, None);
        }
        for (id, status) in untouched {
            assert_eq!(get(&store, &id).await.status, status);
        }
        assert_eq!(store.recover_after_restart(resume).await.expect("again"), 0);
    }
}

#[tokio::test]
async fn settings_round_trip_and_overwrite() {
    let store = store().await;
    assert_eq!(store.get_setting::<u32>("k").await.expect("get"), None);
    store.set_setting("k", &5_u32).await.expect("set");
    assert_eq!(store.get_setting::<u32>("k").await.expect("get"), Some(5));
    store.set_setting("k", &vec!["a", "b"]).await.expect("set");
    assert_eq!(
        store.get_setting::<Vec<String>>("k").await.expect("get"),
        Some(vec!["a".to_owned(), "b".to_owned()])
    );
}

#[tokio::test]
async fn setting_with_wrong_type_is_a_json_error() {
    let store = store().await;
    store.set_setting("k", &"text").await.expect("set");
    let result = store.get_setting::<u32>("k").await;
    assert!(matches!(result, Err(StoreError::Json(_))));
}

async fn corrupt(store: &Store, column: &str, value: &str) -> DownloadId {
    let row = add(store, "u", 0, 1).await;
    sqlx::query(&format!("UPDATE downloads SET {column} = ? WHERE id = ?"))
        .bind(value)
        .bind(&row.id.0)
        .execute(&store.pool)
        .await
        .expect("update");
    row.id
}

#[tokio::test]
async fn unknown_status_is_corrupt() {
    let store = store().await;
    let id = corrupt(&store, "status", "weird").await;
    let result = store.get_download(&id).await;
    assert!(matches!(result, Err(StoreError::Corrupt(msg)) if msg.contains("weird")));
    let list = store.list_downloads(DownloadFilter::All, None, 10).await;
    assert!(
        list.is_ok(),
        "the list filters by known status: the corrupt row is excluded"
    );
}

#[tokio::test]
async fn unknown_error_code_is_corrupt() {
    let store = store().await;
    let id = corrupt(&store, "error_code", "bogus").await;
    let result = store.get_download(&id).await;
    assert!(matches!(result, Err(StoreError::Corrupt(msg)) if msg.contains("bogus")));
}

#[tokio::test]
async fn invalid_request_json_is_corrupt() {
    let store = store().await;
    let id = corrupt(&store, "request", "{not json").await;
    let result = store.get_download(&id).await;
    assert!(matches!(result, Err(StoreError::Corrupt(_))));
}

#[tokio::test]
async fn corrupt_row_does_not_block_list_or_next_queued() {
    let store = store().await;
    let first = add(&store, "a", 0, 1).await;
    let bad = corrupt(&store, "request", "{not json").await;
    let third = add(&store, "c", 0, 3).await;

    let list = store
        .list_downloads(DownloadFilter::All, None, 10)
        .await
        .expect("the list skips the corrupt row");
    let mut ids: Vec<_> = list.items.iter().map(|r| r.id.clone()).collect();
    ids.sort();
    let mut expected = vec![first.id.clone(), third.id.clone()];
    expected.sort();
    assert_eq!(ids, expected);
    assert!(!ids.contains(&bad));

    let queued = store.next_queued(10).await.expect("next_queued");
    let queued_ids: Vec<_> = queued.iter().map(|r| r.id.clone()).collect();
    assert_eq!(queued_ids, [first.id, third.id]);
}

#[tokio::test]
async fn corrupt_row_does_not_cut_the_list_short() {
    let store = store().await;
    let mut readable = Vec::new();
    for _ in 0..3 {
        readable.push(add(&store, "u", 0, 1).await.id);
    }
    corrupt(&store, "request", "{not json").await;
    // A page (the newest rows but one) made only of unreadable rows.
    corrupt(&store, "request", "{not json").await;
    for _ in 0..2 {
        readable.push(add(&store, "u", 0, 1).await.id);
    }

    let mut listed = Vec::new();
    let mut cursor = None;
    for _ in 0..10 {
        let page = store
            .list_downloads(DownloadFilter::All, cursor.as_ref(), 2)
            .await
            .expect("page");
        listed.extend(page.items.into_iter().map(|row| row.id));
        cursor = page.next_cursor;
        if cursor.is_none() {
            break;
        }
    }
    assert_eq!(cursor, None, "the pages end");
    readable.reverse();
    assert_eq!(listed, readable);
}

#[tokio::test]
async fn unreadable_head_of_the_queue_does_not_block_the_rest() {
    let store = store().await;
    // More than one batch of the search for readable rows.
    for _ in 0..250 {
        corrupt(&store, "request", "{not json").await;
    }
    let first = add(&store, "a", 0, 2).await.id;
    corrupt(&store, "request", "{not json").await;
    let second = add(&store, "b", 0, 3).await.id;
    let third = add(&store, "c", 0, 4).await.id;

    let ids = |rows: Vec<DownloadRow>| rows.into_iter().map(|r| r.id).collect::<Vec<_>>();
    let one = store.next_queued(1).await.expect("next_queued");
    assert_eq!(ids(one), std::slice::from_ref(&first));
    let two = store.next_queued(2).await.expect("next_queued");
    assert_eq!(ids(two), [first.clone(), second.clone()]);
    let all = store.next_queued(50).await.expect("next_queued");
    assert_eq!(ids(all), [first, second, third]);
    assert!(store.next_queued(0).await.expect("none").is_empty());
}

#[tokio::test]
async fn bulk_pause_and_resume_equal_the_single_statements() {
    let store = store().await;
    let error = UserError {
        code: ErrorCode::Network,
        message: "m".to_owned(),
        detail: Some("d".to_owned()),
    };
    // Two identical rows for each starting state: one goes through the single statements.
    for (from, to) in [
        (DownloadStatus::Queued, DownloadStatus::Paused),
        (DownloadStatus::Paused, DownloadStatus::Queued),
    ] {
        let mut pair = Vec::new();
        for _ in 0..2 {
            let id = add(&store, "u", 3, 1).await.id;
            store
                .set_status(&id, DownloadStatus::Error, Some(&error), 5)
                .await
                .expect("error");
            store.increment_attempts(&id).await.expect("attempts");
            store
                .set_progress(&progress(&id, 0.5))
                .await
                .expect("progress");
            sqlx::query("UPDATE downloads SET status = ? WHERE id = ?")
                .bind(from.as_str())
                .bind(&id.0)
                .execute(&store.pool)
                .await
                .expect("starting state");
            pair.push(id);
        }
        let skip = std::slice::from_ref(&pair[0]);
        let changed = if to == DownloadStatus::Paused {
            store.pause_queued(skip).await.expect("pause")
        } else {
            store.reset_attempts(&pair[0]).await.expect("reset");
            store.resume_paused(skip).await.expect("resume")
        };
        assert_eq!(changed, pair[1..]);
        store
            .set_status(&pair[0], to, None, 9)
            .await
            .expect("single");
        let mut single = store
            .get_download(&pair[0])
            .await
            .expect("get")
            .expect("row");
        let bulk = store
            .get_download(&pair[1])
            .await
            .expect("get")
            .expect("row");
        single.id = bulk.id.clone();
        assert_eq!(bulk, single);
        for id in &pair {
            store.delete_download(id).await.expect("delete");
        }
    }
}

/// `(running, waiting for a retry)` as an exit leaves them, plus one paused and one failed that
/// are not in the list.
async fn interrupted(store: &Store) -> (Interrupted, [DownloadId; 4]) {
    let error = UserError {
        code: ErrorCode::Network,
        message: "m".to_owned(),
        detail: None,
    };
    let mut ids = Vec::new();
    for (status, error) in [
        (DownloadStatus::Paused, None),
        (DownloadStatus::Error, Some(&error)),
        (DownloadStatus::Paused, None),
        (DownloadStatus::Error, Some(&error)),
    ] {
        let id = add(store, "https://example.com/v", 0, 1).await.id;
        store.increment_attempts(&id).await.expect("attempts");
        store
            .set_status(&id, status, error, 2)
            .await
            .expect("status");
        ids.push(id);
    }
    let list = Interrupted {
        running: vec![ids[0].clone()],
        retries: vec![ids[1].clone()],
    };
    store.save_interrupted(&list).await.expect("save");
    (list, ids.try_into().expect("four"))
}

async fn statuses(store: &Store, ids: &[DownloadId]) -> Vec<DownloadStatus> {
    let mut found = Vec::new();
    for id in ids {
        found.push(get(store, id).await.status);
    }
    found
}

#[tokio::test]
async fn interrupted_downloads_are_queued_again_once() {
    use DownloadStatus as S;
    let store = store().await;
    let (list, ids) = interrupted(&store).await;
    assert_eq!(store.take_interrupted(true).await.expect("take"), list);
    assert_eq!(
        statuses(&store, &ids).await,
        [S::Queued, S::Queued, S::Paused, S::Error]
    );
    let retried = get(&store, &ids[1]).await;
    assert_eq!((retried.error, retried.finished_at), (None, None));
    assert_eq!(retried.attempts, 1);
    assert!(store.take_interrupted(true).await.expect("take").is_empty());

    let (list, ids) = interrupted(&store).await;
    // In the meantime the user has canceled one and retried the other.
    store
        .set_status(&ids[0], S::Canceled, None, 3)
        .await
        .expect("cancel");
    store
        .set_status(&ids[1], S::Done, None, 3)
        .await
        .expect("done");
    assert_eq!(store.take_interrupted(true).await.expect("take"), list);
    assert_eq!(statuses(&store, &ids[..2]).await, [S::Canceled, S::Done]);

    let (list, ids) = interrupted(&store).await;
    assert_eq!(store.take_interrupted(false).await.expect("take"), list);
    assert_eq!(statuses(&store, &ids[..2]).await, [S::Paused, S::Error]);
    assert!(store.take_interrupted(true).await.expect("take").is_empty());
}

#[tokio::test]
async fn interrupted_downloads_survive_a_failed_start() {
    use DownloadStatus as S;
    let store = store().await;
    let (list, ids) = interrupted(&store).await;
    // Fails on the second of the two updates.
    sqlx::query(
        "CREATE TRIGGER broken BEFORE UPDATE ON downloads WHEN OLD.status = 'error' \
         BEGIN SELECT RAISE(ABORT, 'broken'); END",
    )
    .execute(&store.pool)
    .await
    .expect("trigger");
    assert!(store.take_interrupted(true).await.is_err());
    assert_eq!(statuses(&store, &ids[..2]).await, [S::Paused, S::Error]);
    sqlx::query("DROP TRIGGER broken")
        .execute(&store.pool)
        .await
        .expect("drop");
    assert_eq!(store.take_interrupted(true).await.expect("take"), list);
    assert_eq!(statuses(&store, &ids[..2]).await, [S::Queued, S::Queued]);
}

#[tokio::test]
async fn unreadable_list_of_interrupted_downloads_is_forgotten() {
    let store = store().await;
    store
        .set_setting("queue.interrupted", &"text")
        .await
        .expect("set");
    assert!(store.take_interrupted(true).await.is_err());
    assert!(store.take_interrupted(true).await.expect("take").is_empty());
}

#[tokio::test]
async fn output_of_another_download_is_recognised() {
    let store = store().await;
    let a = add(&store, "a", 0, 1).await.id;
    let b = add(&store, "b", 0, 1).await.id;
    store
        .set_output_path(&a, r"C:\Video\x.mp4")
        .await
        .expect("set");
    let of_another = |id, path| store.is_output_of_another(id, path);
    assert!(of_another(&b, r"c:\video\X.mp4").await.expect("query"));
    assert!(!of_another(&a, r"C:\Video\x.mp4").await.expect("query"));
    store.clear_output_path(&a).await.expect("clear");
    assert!(!of_another(&b, r"C:\Video\x.mp4").await.expect("query"));
}

fn subtitles_request() -> SubtitleRequest {
    SubtitleRequest {
        languages: vec!["it".to_owned(), "en".to_owned()],
        automatic: true,
        mode: dv_core::SubtitleMode::Embed,
    }
}

fn playlist_item(index: u32) -> NewDownload {
    let mut new = new_download(&format!("https://example.com/v{index}"));
    new.subtitles = Some(subtitles_request());
    new.playlist = Some(PlaylistRef {
        title: "My playlist".to_owned(),
        index,
        count: 120,
    });
    new
}

#[tokio::test]
async fn subtitles_and_playlist_round_trip() {
    let store = store().await;
    let row = store.insert_download(&playlist_item(7), 10).await.unwrap();
    let read = store.get_download(&row.id).await.unwrap().unwrap();
    for r in [&row, &read] {
        assert_eq!(r.subtitles, Some(subtitles_request()));
        assert_eq!(
            r.playlist,
            Some(PlaylistRef {
                title: "My playlist".to_owned(),
                index: 7,
                count: 120
            })
        );
    }
    let plain = add(&store, "https://example.com/x", 0, 11).await;
    assert_eq!(plain.subtitles, None);
    assert_eq!(plain.playlist, None);
}

#[tokio::test]
async fn insert_downloads_keeps_order_and_returns_all_rows() {
    let store = store().await;
    let news: Vec<NewDownload> = (1..=40).map(playlist_item).collect();
    let rows = store.insert_downloads(&news, 5).await.unwrap();
    assert_eq!(rows.len(), 40);
    for (i, row) in rows.iter().enumerate() {
        let expected = u32::try_from(i + 1).unwrap();
        assert_eq!(row.playlist.as_ref().unwrap().index, expected);
        assert_eq!(row.url, format!("https://example.com/v{expected}"));
    }
    let page = store
        .list_downloads(DownloadFilter::All, None, 100)
        .await
        .unwrap();
    assert_eq!(page.items.len(), 40);
    assert!(store.insert_downloads(&[], 5).await.unwrap().is_empty());
}

#[tokio::test]
async fn insert_downloads_is_all_or_nothing() {
    let store = store().await;
    let mut bad = playlist_item(3);
    bad.playlist.as_mut().unwrap().index = 0;
    let news = vec![playlist_item(1), playlist_item(2), bad];
    let err = store.insert_downloads(&news, 5).await.unwrap_err();
    assert!(matches!(err, StoreError::Invalid(_)), "{err:?}");
    let mut empty_url = playlist_item(4);
    empty_url.url = "  ".to_owned();
    let err = store
        .insert_downloads(&[playlist_item(1), empty_url], 5)
        .await
        .unwrap_err();
    assert!(matches!(err, StoreError::Invalid(_)), "{err:?}");
    let page = store
        .list_downloads(DownloadFilter::All, None, 100)
        .await
        .unwrap();
    assert!(page.items.is_empty());
}

#[tokio::test]
async fn invalid_subtitles_json_is_corrupt() {
    let store = store().await;
    let id = corrupt(&store, "subtitles", "{not json").await;
    let result = store.get_download(&id).await;
    assert!(matches!(result, Err(StoreError::Corrupt(_))));
}

#[tokio::test]
async fn incomplete_playlist_columns_are_corrupt() {
    let store = store().await;
    let id = corrupt(&store, "playlist_title", "Title only").await;
    let result = store.get_download(&id).await;
    assert!(matches!(result, Err(StoreError::Corrupt(_))));
}

#[tokio::test]
async fn migration_0002_upgrades_a_database_with_only_0001() {
    let options = SqliteConnectOptions::from_str("sqlite::memory:").unwrap();
    let pool = SqlitePoolOptions::new()
        .max_connections(1)
        .idle_timeout(None)
        .max_lifetime(None)
        .connect_with(options)
        .await
        .unwrap();
    let mut migrator = sqlx::migrate!("./migrations");
    migrator.migrations = std::borrow::Cow::Owned(
        migrator
            .migrations
            .iter()
            .filter(|m| m.version == 1)
            .cloned()
            .collect(),
    );
    migrator.run(&pool).await.unwrap();
    let request = serde_json::to_string(&new_download("x").request).unwrap();
    sqlx::query(
        "INSERT INTO downloads (id, url, request, output_dir, status, created_at) \
         VALUES ('old', 'https://example.com/old', ?, 'C:\\Video', 'queued', 1)",
    )
    .bind(request)
    .execute(&pool)
    .await
    .unwrap();

    let store = Store::migrate(pool).await.unwrap();
    let old = store
        .get_download(&DownloadId("old".to_owned()))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(old.subtitles, None);
    assert_eq!(old.playlist, None);
    let fresh = store.insert_download(&playlist_item(1), 2).await.unwrap();
    assert!(fresh.playlist.is_some() && fresh.subtitles.is_some());
}

#[tokio::test]
async fn found_video_address_is_stored_with_a_new_download() {
    let store = store().await;
    let mut new = new_download("https://page.example/ep1");
    new.media_url = Some("https://cdn.example/ep1.mp4".to_owned());
    let row = store.insert_download(&new, 1).await.expect("insert");
    assert_eq!(row.url, new.url);
    assert_eq!(store.media_url(&row.id).await.expect("read"), new.media_url);

    new.media_url = Some("  ".to_owned());
    let blank = store.insert_download(&new, 2).await;
    assert!(matches!(blank, Err(StoreError::Invalid(_))), "{blank:?}");
}

#[tokio::test]
async fn notice_is_saved_and_cleared_when_queued_again() {
    let store = store().await;
    let row = add(&store, "https://example.com/v", 0, 1).await;
    assert_eq!(row.notice, None);
    store
        .set_notice(&row.id, DownloadNotice::NoSound)
        .await
        .expect("notice");
    store
        .set_status(&row.id, DownloadStatus::Done, None, 2)
        .await
        .expect("done");
    assert_eq!(
        get(&store, &row.id).await.notice,
        Some(DownloadNotice::NoSound)
    );
    store
        .set_status(&row.id, DownloadStatus::Queued, None, 3)
        .await
        .expect("queued");
    assert_eq!(get(&store, &row.id).await.notice, None);

    let missing = store
        .set_notice(&DownloadId("x".to_owned()), DownloadNotice::NoSound)
        .await;
    assert!(matches!(missing, Err(StoreError::NotFound(_))));
}

#[tokio::test]
async fn unknown_notice_reads_as_none() {
    let store = store().await;
    let row = add(&store, "https://example.com/v", 0, 1).await;
    sqlx::query("UPDATE downloads SET notice = 'fromAFutureVersion'")
        .execute(&store.pool)
        .await
        .expect("update");
    assert_eq!(get(&store, &row.id).await.notice, None);
}
