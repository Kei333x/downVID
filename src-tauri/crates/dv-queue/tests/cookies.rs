//! Cookies of sites with login in the queue.
//!
//! The fake yt-dlp records the value of `--cookies` and the content of the file it received; in
//! the `rewrite-cookies` scenario it rewrites it on exit as yt-dlp does.

#![allow(clippy::unwrap_used, reason = "test")]

mod common;

use std::path::{Path, PathBuf};

use common::{Harness, from_queued};
use dv_core::{DownloadStatus, ErrorCode};
use dv_extractor::analyze::{CookieRecord, CookieStore};
use dv_queue::QueueConfig;

use DownloadStatus as S;

/// Netscape text expected by the fake yt-dlp for the cookies saved by [`save_cookies`].
const COOKIES: &str = "# Netscape HTTP Cookie File\n# downvid saved_at=1\n.example.com\tTRUE\t/\tTRUE\t0\tSID\tsecret\n";

/// Saves as the app does (encrypted file) the cookie of [`COOKIES`] for `domain` and returns
/// the path of the encrypted file.
fn save_cookies(cookies_dir: &Path, domain: &str) -> PathBuf {
    let record = CookieRecord {
        domain: format!(".{domain}"),
        name: "SID".to_owned(),
        value: "secret".to_owned(),
        path: "/".to_owned(),
        secure: true,
        http_only: false,
        expires: None,
    };
    let store = CookieStore::new(cookies_dir);
    store.save(domain, &[record], 1).unwrap();
    let file = store.path_for(domain).unwrap();
    let bytes = std::fs::read(&file).unwrap();
    assert!(
        !bytes.windows(6).any(|w| w == b"secret"),
        "the saved file is encrypted"
    );
    file
}

/// Harness with the (empty) cookies folder and the analysis copies folder set.
async fn harness(name: &str) -> (Harness, QueueConfig, PathBuf) {
    let h = Harness::new(name, &[("FAKE_YTDLP_SCENARIO", "rewrite-cookies")]).await;
    let cookies_dir = h.root.join("cookies");
    std::fs::create_dir_all(&cookies_dir).unwrap();
    let mut config = h.config();
    config.tools.cookies_dir = Some(cookies_dir.clone());
    config.tools.temp_dir = Some(h.root.join("cookie-copies"));
    (h, config, cookies_dir)
}

/// A job that ended in error keeps its temporary folder but not the cookie copy.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn failed_job_keeps_its_folder_but_not_the_cookies() {
    let (h, config, cookies_dir) = harness("cookies-error").await;
    h.set_fake(&[("FAKE_YTDLP_SCENARIO", "private")]);
    save_cookies(&cookies_dir, "example.com");
    let queue = h.start(config).await;
    let id = queue.enqueue(h.new_download(true)).await.unwrap().id;
    h.sink.wait_status(&id, S::Error).await;

    assert_eq!(
        cookies_args(&h).unwrap().len(),
        1,
        "the download received the cookies"
    );
    assert!(h.temp_dir(&id).is_dir(), "the job folder stays");
    assert!(
        !h.temp_dir(&id).join("cookies.txt").exists(),
        "cookie copy left behind after the error"
    );
    h.sink.assert_valid_sequences(&from_queued());
    queue.shutdown().await;
}

/// When paused the folder stays for resuming, the cookie copy does not; resuming copies it again.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn paused_job_keeps_its_folder_but_not_the_cookies() {
    let (h, config, cookies_dir) = harness("cookies-pause").await;
    h.set_fake(&[
        ("FAKE_YTDLP_SCENARIO", "slow"),
        ("FAKE_YTDLP_STEPS", "200"),
        ("FAKE_YTDLP_STEP_MS", "25"),
    ]);
    save_cookies(&cookies_dir, "example.com");
    let queue = h.start(config).await;
    let id = queue.enqueue(h.new_download(true)).await.unwrap().id;
    h.sink
        .wait_until("first progress", |log| !log.progress.is_empty())
        .await;
    assert!(h.temp_dir(&id).join("cookies.txt").exists());

    queue.pause(&id).await.unwrap();
    h.sink.wait_status(&id, S::Paused).await;
    assert!(h.temp_dir(&id).is_dir(), "the job folder stays");
    assert!(
        !h.temp_dir(&id).join("cookies.txt").exists(),
        "cookie copy left behind while paused"
    );

    h.set_fake(&[("FAKE_YTDLP_SCENARIO", "ok")]);
    queue.resume(&id).await.unwrap();
    h.sink.wait_status(&id, S::Done).await;
    assert_eq!(
        cookies_args(&h).unwrap().len(),
        2,
        "resuming copies the cookies again"
    );
    assert_eq!(
        std::fs::read_to_string(h.state.join("cookies_seen")).unwrap(),
        COOKIES
    );
    h.sink.assert_valid_sequences(&from_queued());
    queue.shutdown().await;
}

fn cookies_args(h: &Harness) -> Option<Vec<PathBuf>> {
    std::fs::read_to_string(h.state.join("cookies_args"))
        .ok()
        .map(|text| text.lines().map(PathBuf::from).collect())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn download_receives_a_copy_inside_the_job_folder() {
    let (h, config, cookies_dir) = harness("cookies-copy").await;
    let original = save_cookies(&cookies_dir, "example.com");
    let sealed = std::fs::read(&original).unwrap();
    let queue = h.start(config).await;

    // Without analysis: the analysis also receives (and then deletes) a copy.
    let id = queue.enqueue(h.new_download(false)).await.unwrap().id;
    h.sink.wait_status(&id, S::Done).await;

    let args = cookies_args(&h).expect("--cookies received");
    assert_eq!(args, [h.temp_dir(&id).join("cookies.txt")]);
    assert!(args[0].starts_with(h.temp_root.join(&id.0)));
    assert_ne!(args[0], original);
    // The fake read the saved cookies and then rewrote the copy: the original is intact.
    assert_eq!(
        std::fs::read_to_string(h.state.join("cookies_seen")).unwrap(),
        COOKIES
    );
    assert_eq!(std::fs::read(&original).unwrap(), sealed);
    // The analysis copy was deleted.
    let left: Vec<_> = std::fs::read_dir(h.root.join("cookie-copies"))
        .unwrap()
        .map(|entry| entry.unwrap().file_name())
        .collect();
    assert_eq!(left, ["runtime"], "only the folder for yt-dlp's own files");
    assert_eq!(h.analyses(), 1);
    h.wait_temp_removed(&id).await;
    h.sink.assert_valid_sequences(&from_queued());
    queue.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn alias_domain_uses_the_saved_file() {
    let (h, config, cookies_dir) = harness("cookies-alias").await;
    save_cookies(&cookies_dir, "youtube.com");
    let queue = h.start(config).await;
    let mut new = h.new_download(true);
    new.url = "https://youtu.be/fake0001".to_owned();
    let id = queue.enqueue(new).await.unwrap().id;
    h.sink.wait_status(&id, S::Done).await;
    assert_eq!(
        cookies_args(&h).unwrap(),
        [h.temp_dir(&id).join("cookies.txt")]
    );
    queue.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn without_a_file_no_cookies_are_passed() {
    let (h, config, cookies_dir) = harness("cookies-none").await;
    // File of another domain: it does not apply to `example.com`.
    save_cookies(&cookies_dir, "vimeo.com");
    let queue = h.start(config).await;
    let id = queue.enqueue(h.new_download(true)).await.unwrap().id;
    h.sink.wait_status(&id, S::Done).await;
    assert_eq!(h.invocations(), 1);
    assert!(cookies_args(&h).is_none(), "no --cookies expected");
    queue.shutdown().await;
}

/// Copy impossible (file locked by another process): the job fails with `WriteFailed`
/// without starting yt-dlp, never a silent download without cookies.
#[cfg(windows)]
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn failed_copy_fails_the_job_with_write_failed() {
    use std::os::windows::fs::OpenOptionsExt;

    let (h, config, cookies_dir) = harness("cookies-locked").await;
    let original = save_cookies(&cookies_dir, "example.com");
    // No sharing: reading for the copy fails while the file is open.
    let lock = std::fs::OpenOptions::new()
        .read(true)
        .share_mode(0)
        .open(&original)
        .unwrap();
    let queue = h.start(config).await;
    let id = queue.enqueue(h.new_download(true)).await.unwrap().id;
    h.sink.wait_status(&id, S::Error).await;
    drop(lock);

    let row = h.row(&id).await;
    assert_eq!(
        row.error.as_ref().map(|e| e.code),
        Some(ErrorCode::WriteFailed)
    );
    assert_eq!(h.invocations(), 0, "yt-dlp must not start");
    assert!(cookies_args(&h).is_none());
    h.sink.assert_valid_sequences(&from_queued());
    queue.shutdown().await;
}

/// Encrypted file that does not decrypt (other user or PC, damaged): the job fails asking to
/// log in again, without starting yt-dlp and without leaving copies.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn undecryptable_cookies_fail_the_job_without_running_ytdlp() {
    let (h, config, cookies_dir) = harness("cookies-undecryptable").await;
    let original = save_cookies(&cookies_dir, "example.com");
    let mut bytes = std::fs::read(&original).unwrap();
    let middle = bytes.len() / 2;
    bytes[middle] ^= 0x01;
    std::fs::write(&original, &bytes).unwrap();
    let queue = h.start(config).await;
    let id = queue.enqueue(h.new_download(true)).await.unwrap().id;
    h.sink.wait_status(&id, S::Error).await;

    let row = h.row(&id).await;
    let error = row.error.as_ref().unwrap();
    assert_eq!(error.code, ErrorCode::LoginRequired);
    assert!(
        error.message.contains("Log in to the site again"),
        "{}",
        error.message
    );
    let detail = error.detail.as_deref().unwrap_or_default();
    assert!(
        !detail.contains("secret") && !detail.contains("SID"),
        "{detail}"
    );
    assert_eq!(h.invocations(), 0, "yt-dlp must not start");
    assert!(cookies_args(&h).is_none());
    assert!(!h.temp_dir(&id).join("cookies.txt").exists());
    h.sink.assert_valid_sequences(&from_queued());
    queue.shutdown().await;
}
