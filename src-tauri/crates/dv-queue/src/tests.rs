//! Queue unit tests that use the `#[cfg(test)]` hooks of `job.rs` to cause a panic in a job's
//! task. No yt-dlp is needed: the given binary does not exist, so normal jobs fail immediately
//! with `Unknown`.

#![allow(clippy::unwrap_used, reason = "test")]

use std::sync::Mutex;

use dv_core::{Container, FormatRequest};

use super::*;
use crate::job::test_hooks;

const WAIT: Duration = Duration::from_secs(20);

#[derive(Default)]
struct Sink {
    statuses: Mutex<Vec<(DownloadId, DownloadStatus, Option<ErrorCode>)>>,
    removed: Mutex<Vec<DownloadId>>,
    changed: Notify,
}

impl Sink {
    fn statuses_of(&self, id: &DownloadId) -> Vec<DownloadStatus> {
        self.statuses
            .lock()
            .unwrap()
            .iter()
            .filter(|(i, _, _)| i == id)
            .map(|(_, s, _)| *s)
            .collect()
    }

    fn last_error(&self, id: &DownloadId) -> Option<ErrorCode> {
        self.statuses
            .lock()
            .unwrap()
            .iter()
            .rev()
            .find(|(i, _, _)| i == id)
            .and_then(|(_, _, code)| *code)
    }

    async fn wait_status(&self, id: &DownloadId, status: DownloadStatus) {
        let deadline = tokio::time::Instant::now() + WAIT;
        loop {
            let notified = self.changed.notified();
            tokio::pin!(notified);
            notified.as_mut().enable();
            if self.statuses_of(id).last() == Some(&status) {
                return;
            }
            assert!(
                tokio::time::timeout_at(deadline, notified).await.is_ok(),
                "timeout: {id} in {status:?}, seen {:?}",
                self.statuses_of(id)
            );
        }
    }
}

impl EventSink for Sink {
    fn added(&self, _row: &DownloadRow) {}

    fn removed(&self, id: &DownloadId) {
        self.removed.lock().unwrap().push(id.clone());
        self.changed.notify_waiters();
    }

    fn status(
        &self,
        id: &DownloadId,
        status: DownloadStatus,
        error: Option<&UserError>,
        _notice: Option<DownloadNotice>,
        _will_retry: bool,
    ) {
        self.statuses
            .lock()
            .unwrap()
            .push((id.clone(), status, error.map(|e| e.code)));
        self.changed.notify_waiters();
    }

    fn progress(&self, _progress: &DownloadProgress) {}
}

/// Deletes the test's temporary folder even if the test fails.
struct TempDirGuard(PathBuf);

impl Drop for TempDirGuard {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

async fn start(name: &str) -> (TempDirGuard, Queue, Arc<Sink>, Store) {
    let temp_root =
        std::env::temp_dir().join(format!("dv-queue-unit-{name}-{}", std::process::id()));
    let guard = TempDirGuard(temp_root.clone());
    let mut config = QueueConfig::new(
        temp_root,
        AnalyzeTools {
            yt_dlp: PathBuf::from("dv-queue-yt-dlp-nonexistent.exe"),
            deno: None,
            ffmpeg: None,
            proxy: None,
            cookies_dir: None,
            temp_dir: None,
        },
    );
    config.max_concurrent = 1;
    config.retry_delay = |_, _| None;
    let store = Store::open_in_memory().await.unwrap();
    let sink = Arc::new(Sink::default());
    let queue = Queue::start(store.clone(), config, sink.clone())
        .await
        .unwrap();
    (guard, queue, sink, store)
}

fn download(url: &str) -> NewDownload {
    NewDownload {
        media_url: None,
        url: url.to_owned(),
        extractor: None,
        media_id: None,
        title: Some("Title".to_owned()),
        uploader: None,
        duration_s: None,
        thumbnail_url: None,
        request: FormatRequest::Audio {
            container: Container::Mp3,
            bitrate_k: None,
        },
        quality_label: None,
        output_dir: std::env::temp_dir().display().to_string(),
        priority: 0,
        subtitles: None,
        playlist: None,
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn panic_in_the_job_becomes_an_unknown_error_and_frees_the_slot() {
    let (_dir, queue, sink, store) = start("panic-execute").await;
    let url = format!("https://example.com/v{}", test_hooks::PANIC_IN_EXECUTE);
    let broken = queue.enqueue(download(&url)).await.unwrap().id;
    let next = queue
        .enqueue(download("https://example.com/v"))
        .await
        .unwrap()
        .id;

    sink.wait_status(&broken, DownloadStatus::Error).await;
    assert_eq!(sink.last_error(&broken), Some(ErrorCode::Unknown));
    let row = store.get_download(&broken).await.unwrap().unwrap();
    assert_eq!(row.status, DownloadStatus::Error);
    assert!(
        row.error
            .and_then(|e| e.detail)
            .is_some_and(|d| d.contains("internal error"))
    );
    // With a single slot, the second job starts: the first one's entry was removed.
    sink.wait_status(&next, DownloadStatus::Error).await;
    tokio::time::timeout(WAIT, queue.remove(&broken, false))
        .await
        .expect("remove must not block")
        .unwrap();
    queue.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn task_dead_before_finish_does_not_block_remove() {
    let (_dir, queue, sink, store) = start("panic-remove").await;
    let url = format!("https://example.com/v{}", test_hooks::PANIC_BEFORE_FINISH);
    let id = queue.enqueue(download(&url)).await.unwrap().id;
    sink.wait_status(&id, DownloadStatus::Downloading).await;

    tokio::time::timeout(WAIT, queue.remove(&id, false))
        .await
        .expect("remove must not run forever")
        .unwrap();
    assert!(store.get_download(&id).await.unwrap().is_none());
    assert_eq!(*sink.removed.lock().unwrap(), std::slice::from_ref(&id));
    // The job has a valid final state before removal.
    let statuses = sink.statuses_of(&id);
    assert_eq!(statuses.first(), Some(&DownloadStatus::Downloading));
    assert!(matches!(
        statuses.last(),
        Some(DownloadStatus::Error | DownloadStatus::Canceled)
    ));
    queue.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn task_dead_before_finish_does_not_keep_its_slot() {
    let (_dir, queue, sink, store) = start("panic-slot").await;
    let url = format!("https://example.com/v{}", test_hooks::PANIC_BEFORE_FINISH);
    let dead = queue.enqueue(download(&url)).await.unwrap().id;
    let next = queue
        .enqueue(download("https://example.com/v"))
        .await
        .unwrap()
        .id;

    // The orphan entry is closed with an error and the second job starts in its slot.
    sink.wait_status(&dead, DownloadStatus::Error).await;
    sink.wait_status(&next, DownloadStatus::Error).await;
    assert_eq!(
        sink.statuses_of(&dead),
        [DownloadStatus::Downloading, DownloadStatus::Error]
    );
    assert_eq!(
        store.get_download(&dead).await.unwrap().unwrap().status,
        DownloadStatus::Error
    );
    queue.shutdown().await;
}

#[test]
fn temp_dir_guard_removes_the_directory_on_drop() {
    let dir = std::env::temp_dir().join(format!("dv-queue-guard-{}", std::process::id()));
    std::fs::create_dir_all(dir.join("sub")).unwrap();
    std::fs::write(dir.join("sub").join("f.txt"), b"x").unwrap();
    drop(TempDirGuard(dir.clone()));
    assert!(!dir.exists());
}

#[test]
fn default_file_name_is_the_one_of_the_settings() {
    let tools = AnalyzeTools {
        yt_dlp: PathBuf::new(),
        deno: None,
        ffmpeg: None,
        proxy: None,
        cookies_dir: None,
        temp_dir: None,
    };
    assert_eq!(
        QueueConfig::new("temp", tools).filename_template,
        dv_core::settings::DEFAULT_FILENAME_TEMPLATE
    );
}
