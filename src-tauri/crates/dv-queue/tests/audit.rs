//! Fixes from the audits with the fake yt-dlp: phase with subtitles,
//! `will_retry` in status events, final file outside the download folder.
//!
//! Each test finally checks that the sequence of `status` events of every job is allowed
//! by `transition`.

#![allow(clippy::unwrap_used, reason = "test")]

mod common;

use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use common::{Harness, from_queued, streams};
use dv_core::{Container, DownloadNotice, DownloadStatus, ErrorCode, FormatRequest, ProgressPhase};

use DownloadStatus as S;

/// With subtitles yt-dlp converts the `.vtt` (`DVPP SubtitlesConvertor`, `before_dl` stage)
/// before downloading the video: the job stays in `Downloading` and the video's progress arrives.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn subtitle_conversion_before_the_video_keeps_the_download_phase() {
    let h = Harness::new(
        "subs-phase",
        &[
            ("FAKE_YTDLP_SCENARIO", "slow"),
            ("FAKE_YTDLP_SUBS", "1"),
            ("FAKE_YTDLP_STEPS", "10"),
            ("FAKE_YTDLP_STEP_MS", "20"),
        ],
    )
    .await;
    let queue = h.start(h.config()).await;
    let id = queue.enqueue(h.new_download(true)).await.unwrap().id;

    h.sink.wait_status(&id, S::Done).await;
    assert_eq!(
        h.sink.statuses_of(&id),
        [S::Downloading, S::Postprocessing, S::Done]
    );
    let (download, postprocessing_at) = h.sink.with(|log| {
        let download: Vec<_> = log
            .progress
            .iter()
            .filter(|(_, p)| p.phase == ProgressPhase::Download)
            .cloned()
            .collect();
        let at = log
            .statuses
            .iter()
            .find(|e| e.status == S::Postprocessing)
            .map(|e| e.at)
            .unwrap();
        (download, at)
    });
    let partial = download
        .iter()
        .filter(|(_, p)| p.progress > 0.0 && p.progress < 1.0)
        .count();
    assert!(partial >= 3, "partial progress: {download:?}");
    // The switch to post-processing arrives after the download's last progress.
    let last_download = download.last().unwrap().0;
    assert!(postprocessing_at >= last_download);
    h.sink.assert_valid_sequences(&from_queued());
    queue.shutdown().await;
}

/// After the subtitle conversion the stall check stays active.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn stall_after_subtitle_conversion_is_detected() {
    let h = Harness::new(
        "subs-stall",
        &[("FAKE_YTDLP_SCENARIO", "hang"), ("FAKE_YTDLP_SUBS", "1")],
    )
    .await;
    let mut config = h.config();
    config.stall_timeout = Duration::from_millis(1500);
    let queue = h.start(config).await;
    let id = queue.enqueue(h.new_download(true)).await.unwrap().id;

    h.sink.wait_status(&id, S::Error).await;
    h.assert_no_processes();
    assert_eq!(h.sink.statuses_of(&id), [S::Downloading, S::Error]);
    let row = h.row(&id).await;
    assert_eq!(row.error.as_ref().map(|e| e.code), Some(ErrorCode::Network));
    // Before the stall the stream's progress has arrived, in the download phase.
    let phases: Vec<_> = h
        .sink
        .with(|log| log.progress.iter().map(|(_, p)| p.phase).collect());
    assert!(!phases.is_empty());
    assert!(phases.iter().all(|p| *p == ProgressPhase::Download));
    h.sink.assert_valid_sequences(&from_queued());
    queue.shutdown().await;
}

/// At most two automatic retries, with short waits.
fn two_quick_retries(code: ErrorCode, attempts: u32) -> Option<Duration> {
    (code.is_retryable() && attempts <= 2).then_some(Duration::from_millis(20))
}

/// `will_retry` is true only for the `Error`s after which an automatic retry starts.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn error_events_say_whether_an_automatic_retry_follows() {
    let h = Harness::new(
        "will-retry",
        &[
            ("FAKE_YTDLP_SCENARIO", "fail-network-then-ok"),
            ("FAKE_YTDLP_FAILS", "5"),
        ],
    )
    .await;
    let mut config = h.config();
    config.retry_delay = two_quick_retries;
    let queue = h.start(config).await;
    let id = queue.enqueue(h.new_download(true)).await.unwrap().id;

    h.sink.wait_count(&id, S::Error, 3).await;
    // The last error is final: no further attempt.
    assert_eq!(h.sink.wait_settled(&id).await, S::Error);
    assert_eq!(h.invocations(), 3);
    let events: Vec<_> = h.sink.with(|log| {
        log.statuses
            .iter()
            .filter(|e| e.id == id)
            .map(|e| (e.status, e.will_retry))
            .collect()
    });
    assert_eq!(
        events,
        [
            (S::Downloading, false),
            (S::Error, true),
            (S::Queued, false),
            (S::Downloading, false),
            (S::Error, true),
            (S::Queued, false),
            (S::Downloading, false),
            (S::Error, false),
        ]
    );
    h.sink.assert_valid_sequences(&from_queued());
    queue.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn non_retryable_error_has_no_pending_retry() {
    let h = Harness::new("will-retry-private", &[("FAKE_YTDLP_SCENARIO", "private")]).await;
    let mut config = h.config();
    config.retry_delay = common::fast_retry;
    let queue = h.start(config).await;
    let id = queue.enqueue(h.new_download(true)).await.unwrap().id;

    h.sink.wait_status(&id, S::Error).await;
    let last = h
        .sink
        .with(|log| log.statuses.iter().rfind(|e| e.id == id).cloned().unwrap());
    assert_eq!(
        last.error.as_ref().map(|e| e.code),
        Some(ErrorCode::Private)
    );
    assert!(!last.will_retry);
    h.sink.assert_valid_sequences(&from_queued());
    queue.shutdown().await;
}

/// `<folder>\..\<name>`: the final file name, relative to `-P`, that escapes the folder.
fn escaping_name(name: &str) -> String {
    format!("..{}{name}", std::path::MAIN_SEPARATOR)
}

/// A `DVFILE` outside the download folder (e.g. `%(uploader)s` evaluating to `..`): the file
/// is deleted, the job fails with `WriteFailed` and the path is not saved.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn final_file_outside_the_download_folder_is_rejected() {
    let name = escaping_name("escaped.mp4");
    let h = Harness::new(
        "escape",
        &[
            ("FAKE_YTDLP_SCENARIO", "ok"),
            ("FAKE_YTDLP_FINAL_NAME", &name),
        ],
    )
    .await;
    let queue = h.start(h.config()).await;
    let id = queue.enqueue(h.new_download(true)).await.unwrap().id;

    h.sink.wait_status(&id, S::Error).await;
    // The fake yt-dlp really wrote the file outside the folder and finished on its own.
    assert_eq!(h.completed(), 1);
    let escaped = h.output.parent().unwrap().join("escaped.mp4");
    assert!(!escaped.exists(), "file left behind: {}", escaped.display());
    let row = h.row(&id).await;
    let error = row.error.expect("saved error");
    assert_eq!(error.code, ErrorCode::WriteFailed);
    assert_eq!(error.message, "File path outside the download folder");
    assert_eq!(row.output_path, None);
    assert_eq!(
        h.sink.statuses_of(&id),
        [S::Downloading, S::Postprocessing, S::Error]
    );
    h.sink.assert_valid_sequences(&from_queued());
    queue.shutdown().await;
}

/// For a playlist item the expected folder is the playlist's subfolder: a file in the
/// download folder, but outside the subfolder, is rejected.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn playlist_item_outside_its_subfolder_is_rejected() {
    let name = escaping_name("escaped.mp4");
    let h = Harness::new(
        "escape-playlist",
        &[
            ("FAKE_YTDLP_SCENARIO", "ok"),
            ("FAKE_YTDLP_FINAL_NAME", &name),
        ],
    )
    .await;
    let queue = h.start(h.config()).await;
    let mut new = h.new_download(true);
    new.playlist = Some(dv_core::PlaylistRef {
        title: "List".to_owned(),
        index: 1,
        count: 1,
    });
    let id = queue.enqueue(new).await.unwrap().id;

    h.sink.wait_status(&id, S::Error).await;
    assert!(!h.output.join("escaped.mp4").exists());
    let row = h.row(&id).await;
    assert_eq!(row.error.map(|e| e.code), Some(ErrorCode::WriteFailed));
    assert_eq!(row.output_path, None);
    h.sink.assert_valid_sequences(&from_queued());
    queue.shutdown().await;
}

/// A path with `.` and `..` that stays inside the folder is accepted (normalized).
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn final_file_with_dots_inside_the_folder_is_accepted() {
    let sep = std::path::MAIN_SEPARATOR;
    let name = format!("sub{sep}.{sep}..{sep}inside.mp4");
    let h = Harness::new(
        "dots-inside",
        &[
            ("FAKE_YTDLP_SCENARIO", "ok"),
            ("FAKE_YTDLP_FINAL_NAME", &name),
        ],
    )
    .await;
    std::fs::create_dir_all(h.output.join("sub")).unwrap();
    let queue = h.start(h.config()).await;
    let id = queue.enqueue(h.new_download(true)).await.unwrap().id;

    h.sink.wait_status(&id, S::Done).await;
    assert!(h.output.join("inside.mp4").exists());
    let row = h.row(&id).await;
    assert!(row.output_path.is_some());
    h.sink.assert_valid_sequences(&from_queued());
    queue.shutdown().await;
}

/// Files existing before the job, one outside and one inside the download folder, and the
/// `DVFILE` lines on stderr that point to them (text that on stderr may come from a site).
fn stderr_decoys(h: &Harness) -> (PathBuf, PathBuf, String) {
    std::fs::create_dir_all(&h.output).unwrap();
    let outside = h.root.join("victim.mp4");
    let inside = h.output.join("decoy.mp4");
    std::fs::write(&outside, b"outside").unwrap();
    std::fs::write(&inside, b"inside").unwrap();
    let lines = format!("DVFILE {}|DVFILE {}", outside.display(), inside.display());
    (outside, inside, lines)
}

/// A `DVFILE` on stderr is not the final path: no deletion outside the folder,
/// `output_path` stays the one from stdout, outcome unchanged.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn stderr_final_path_lines_are_ignored() {
    let h = Harness::new("stderr-dvfile", &[]).await;
    let (outside, inside, lines) = stderr_decoys(&h);
    h.set_fake(&[("FAKE_YTDLP_SCENARIO", "ok"), ("FAKE_YTDLP_STDERR", &lines)]);
    let queue = h.start(h.config()).await;
    let id = queue.enqueue(h.new_download(true)).await.unwrap().id;

    h.sink.wait_status(&id, S::Done).await;
    assert_eq!(
        h.sink.statuses_of(&id),
        [S::Downloading, S::Postprocessing, S::Done]
    );
    assert_eq!(std::fs::read(&outside).unwrap(), b"outside");
    assert_eq!(std::fs::read(&inside).unwrap(), b"inside");
    let row = h.row(&id).await;
    assert_eq!(row.error, None);
    let expected = h
        .output
        .join("Fake Video [fake0001].mp4")
        .display()
        .to_string();
    assert_eq!(row.output_path, Some(expected));
    h.sink.assert_valid_sequences(&from_queued());
    queue.shutdown().await;
}

/// A `DVPROG` on stderr is not progress: yt-dlp prints it only on stdout. The fake lines
/// (recognizable speed, stream already complete) never reach the progress events.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn stderr_progress_lines_are_ignored() {
    const FAKE_SPEED: f64 = 7_777_777.0;
    let lines = format!(
        "DVPROG {{\"status\": \"finished\", \"downloaded_bytes\": 999, \"total_bytes\": 999, \
         \"filename\": \"Other [x].f999.mp4\", \"speed\": {FAKE_SPEED}, \"eta\": 0}}"
    );
    let h = Harness::new(
        "stderr-dvprog",
        &[
            ("FAKE_YTDLP_SCENARIO", "hang"),
            ("FAKE_YTDLP_STDERR", &lines),
        ],
    )
    .await;
    let queue = h.start(h.config()).await;
    let id = queue.enqueue(h.new_download(true)).await.unwrap().id;

    // The fake prints the line on stderr, waits, then a real progress (1 byte) on stdout.
    h.sink
        .wait_until("first progress", |log| {
            log.progress.iter().any(|(_, p)| p.id == id)
        })
        .await;
    queue.pause(&id).await.unwrap();
    h.sink.wait_status(&id, S::Paused).await;

    let progress: Vec<_> = h.sink.with(|log| {
        log.progress
            .iter()
            .filter(|(_, p)| p.id == id)
            .map(|(_, p)| p.clone())
            .collect()
    });
    assert!(!progress.is_empty());
    for p in &progress {
        assert_ne!(p.speed_bps, Some(FAKE_SPEED), "{p:?}");
        assert!(p.progress < 0.5, "{p:?}");
        assert_eq!(p.phase, ProgressPhase::Download, "{p:?}");
    }
    assert_eq!(h.sink.statuses_of(&id), [S::Downloading, S::Paused]);
    h.sink.assert_valid_sequences(&from_queued());
    queue.shutdown().await;
}

/// A `DVFILE` on stderr inside the folder does not turn into `Done` a download terminated by
/// us (pause) before the end. Only the line inside the folder: the one outside would make
/// the job fail for another reason and hide this one.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn stderr_final_path_does_not_complete_a_paused_download() {
    let h = Harness::new("stderr-dvfile-pause", &[]).await;
    let (outside, inside, _) = stderr_decoys(&h);
    let lines = format!("DVFILE {}", inside.display());
    h.set_fake(&[
        ("FAKE_YTDLP_SCENARIO", "hang"),
        ("FAKE_YTDLP_STDERR", &lines),
    ]);
    let queue = h.start(h.config()).await;
    let id = queue.enqueue(h.new_download(true)).await.unwrap().id;

    // The fake prints the lines on stderr and waits before the first progress on stdout.
    h.sink
        .wait_until("first progress", |log| {
            log.progress.iter().any(|(_, p)| p.id == id)
        })
        .await;
    queue.pause(&id).await.unwrap();
    h.sink.wait_status(&id, S::Paused).await;

    assert_eq!(h.sink.statuses_of(&id), [S::Downloading, S::Paused]);
    assert_eq!(std::fs::read(&outside).unwrap(), b"outside");
    assert_eq!(std::fs::read(&inside).unwrap(), b"inside");
    let row = h.row(&id).await;
    assert_eq!(row.status, S::Paused);
    assert_eq!(row.output_path, None);
    assert_eq!(row.error, None);
    h.sink.assert_valid_sequences(&from_queued());
    queue.shutdown().await;
}

/// Sets the file's dates to an hour ago: a file that already existed before the job.
fn make_old(path: &Path) {
    let old = SystemTime::now() - Duration::from_secs(3600);
    let times = std::fs::FileTimes::new().set_modified(old);
    #[cfg(windows)]
    let times = std::os::windows::fs::FileTimesExt::set_created(times, old);
    let file = std::fs::File::options().write(true).open(path).unwrap();
    file.set_times(times).unwrap();
}

/// `DVFILE` (stdout) outside the folder on a file present before the job (yt-dlp does not
/// download it again and points to it anyway): the job fails as usual, but the file is not deleted.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn preexisting_file_outside_the_folder_is_not_deleted() {
    let name = escaping_name("existing.mp4");
    let h = Harness::new(
        "escape-existing",
        &[
            ("FAKE_YTDLP_SCENARIO", "ok"),
            ("FAKE_YTDLP_FINAL_NAME", &name),
            ("FAKE_YTDLP_KEEP_EXISTING", "1"),
        ],
    )
    .await;
    let existing = h.root.join("existing.mp4");
    std::fs::write(&existing, b"original").unwrap();
    make_old(&existing);
    let queue = h.start(h.config()).await;
    let id = queue.enqueue(h.new_download(true)).await.unwrap().id;

    h.sink.wait_status(&id, S::Error).await;
    assert_eq!(h.completed(), 1);
    assert_eq!(std::fs::read(&existing).unwrap(), b"original");
    let row = h.row(&id).await;
    assert_eq!(row.error.map(|e| e.code), Some(ErrorCode::WriteFailed));
    assert_eq!(row.output_path, None);
    h.sink.assert_valid_sequences(&from_queued());
    queue.shutdown().await;
}

const FINAL_FILE: &str = "Fake Video [fake0001].mp4";
/// What ffprobe says of a file that it cannot read.
const REFUSED: &str = ">&2 echo moov atom not found\r\nexit 1";

/// yt-dlp does not download again a final file that exists: an unreadable one left in place would
/// make every retry fail.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn unreadable_file_is_deleted_so_that_retry_can_succeed() {
    let good = streams(&["video", "audio"], "mp4", "5.0");
    for (name, answer) in [
        ("refused", REFUSED.to_owned()),
        ("no-streams", "echo {}".to_owned()),
        ("zero-duration", streams(&["video", "audio"], "mp4", "0")),
    ] {
        let h = Harness::new(name, &[("FAKE_YTDLP_KEEP_EXISTING", "1")]).await;
        let mut config = h.config();
        config.ffprobe = Some(h.fake_ffprobe(&answer));
        let queue = h.start(config).await;
        let id = queue.enqueue(h.new_download(true)).await.unwrap().id;

        h.sink.wait_status(&id, S::Error).await;
        let file = h.output.join(FINAL_FILE);
        assert!(!file.exists(), "{name}: unreadable file left in place");
        let row = h.row(&id).await;
        let error = row.error.expect("error");
        assert_eq!(error.code, ErrorCode::FfmpegFailed, "{name}");
        assert!(error.message.contains("Retry"), "{name}: {error:?}");
        assert_eq!(row.output_path, None, "{name}");

        h.fake_ffprobe(&good);
        queue.retry(&id).await.unwrap();
        h.sink.wait_status(&id, S::Done).await;
        assert_eq!(
            h.row(&id).await.output_path,
            Some(file.display().to_string())
        );
        h.sink.assert_valid_sequences(&from_queued());
        queue.shutdown().await;
    }
}

/// A readable file that is not what was asked for would come back the same: it is kept, and the
/// message does not promise that a retry helps.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn readable_file_that_does_not_match_the_request_is_kept() {
    let h = Harness::new("mismatch", &[("FAKE_YTDLP_KEEP_EXISTING", "1")]).await;
    let file = h.output.join(FINAL_FILE);
    let path = Some(file.display().to_string());
    let exact = |video: Option<&str>, audio: Option<&str>| FormatRequest::Exact {
        video_format_id: video.map(str::to_owned),
        audio_format_id: audio.map(str::to_owned),
        container: Container::Mp4,
    };
    let preset = h.new_download(true).request;
    let mut config = h.config();
    config.ffprobe = Some(h.fake_ffprobe("exit 1"));
    let queue = h.start(config).await;
    for (request, kinds, container) in [
        (preset.clone(), &["audio"][..], "mp4"),
        (exact(Some("1"), Some("2")), &["video"][..], "mp4"),
        (exact(None, Some("2")), &["video", "audio"][..], "mp4"),
        (preset, &["video", "audio"][..], "ogg"),
    ] {
        h.fake_ffprobe(&streams(kinds, container, "5.0"));
        let mut new = h.new_download(true);
        new.request = request;
        let id = queue.enqueue(new).await.unwrap().id;
        h.sink.wait_status(&id, S::Error).await;
        let first = h.row(&id).await;
        assert!(file.exists(), "{first:?}");
        assert_eq!(first.output_path, path);
        let error = first.error.expect("error");
        assert_eq!(error.code, ErrorCode::FfmpegFailed);
        assert!(!error.message.contains("Retry"), "{}", error.message);
        assert!(error.message.contains("kept"), "{}", error.message);
        let written = std::fs::metadata(&file).unwrap().modified().unwrap();

        // Neither downloaded again nor lost.
        queue.retry(&id).await.unwrap();
        h.sink
            .wait_until("second failure", |log| log.count(&id, S::Error) == 2)
            .await;
        let second = h.row(&id).await;
        assert_eq!(second.error, Some(error));
        assert_eq!(second.output_path, path);
        assert_eq!(
            std::fs::metadata(&file).unwrap().modified().unwrap(),
            written
        );
        queue.remove(&id, true).await.unwrap();
        assert!(!file.exists());
    }
    h.sink.assert_valid_sequences(&from_queued());
    queue.shutdown().await;
}

/// An unreadable file is deleted only if this download created it: not one that was there before,
/// nor one that belongs to another completed download.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn unreadable_file_of_someone_else_is_kept() {
    let h = Harness::new("rejected-other", &[("FAKE_YTDLP_KEEP_EXISTING", "1")]).await;
    let file = h.output.join(FINAL_FILE);
    let path = Some(file.display().to_string());

    // Completed by another download, a moment ago (no verification configured).
    let queue = h.start(h.config()).await;
    let first = queue.enqueue(h.new_download(true)).await.unwrap().id;
    h.sink.wait_status(&first, S::Done).await;
    queue.shutdown().await;
    let mut config = h.config();
    config.ffprobe = Some(h.fake_ffprobe(REFUSED));
    let queue = h.start(config).await;
    let second = queue.enqueue(h.new_download(true)).await.unwrap().id;
    h.sink.wait_status(&second, S::Error).await;
    assert!(file.exists(), "file of another download deleted");

    // Older than the download, with no other row that refers to it.
    queue.remove(&first, false).await.unwrap();
    make_old(&file);
    let third = queue.enqueue(h.new_download(true)).await.unwrap().id;
    h.sink.wait_status(&third, S::Error).await;
    assert!(file.exists(), "file older than the download deleted");
    let row = h.row(&third).await;
    assert_eq!(row.output_path, path);
    let message = row.error.expect("error").message;
    assert!(message.contains("delete it"), "{message}");
    h.sink.assert_valid_sequences(&from_queued());
    queue.shutdown().await;
}

/// ffprobe that crashes, or that cannot run, says nothing about the file: it is not deleted.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn unverified_file_is_kept() {
    let h = Harness::new("unverified", &[]).await;
    for ffprobe in [
        h.root.join("ffprobe-nonexistent.exe"),
        h.fake_ffprobe("exit -1073741819"),
    ] {
        let mut config = h.config();
        config.ffprobe = Some(ffprobe);
        let queue = h.start(config).await;
        let id = queue.enqueue(h.new_download(true)).await.unwrap().id;
        h.sink.wait_status(&id, S::Error).await;
        let row = h.row(&id).await;
        assert!(Path::new(&row.output_path.expect("path kept")).exists());
        let message = row.error.expect("error").message;
        assert!(!message.contains("is not valid"), "{message}");
        queue.shutdown().await;
    }
    h.sink.assert_valid_sequences(&from_queued());
}

/// Only the first video of an address that turns out to be a list is downloaded: it must not look
/// like a complete download. The file stays.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn only_the_first_video_of_a_list_is_not_a_success() {
    let h = Harness::new("truncated", &[("FAKE_YTDLP_LIST_COUNT", "3")]).await;
    let mut config = h.config();
    config.retry_delay = dv_core::state::auto_retry_delay;
    let queue = h.start(config).await;
    let id = queue.enqueue(h.new_download(true)).await.unwrap().id;
    h.sink.wait_status(&id, S::Error).await;
    let row = h.row(&id).await;
    let error = row.error.expect("error");
    assert_eq!(error.code, ErrorCode::Unsupported);
    assert!(error.message.contains("3 videos"), "{}", error.message);
    assert!(Path::new(&row.output_path.expect("path kept")).exists());
    assert!(
        h.sink
            .with(|log| log.statuses.iter().all(|e| !e.will_retry))
    );

    // The analysis has already told these apart.
    let mut item = h.new_download(true);
    item.url.push_str("#downvid-item=1");
    let item = queue.enqueue(item).await.unwrap().id;
    h.sink.wait_status(&item, S::Done).await;
    // A list of one video is complete.
    h.set_fake(&[("FAKE_YTDLP_LIST_COUNT", "1")]);
    let single = queue.enqueue(h.new_download(true)).await.unwrap().id;
    h.sink.wait_status(&single, S::Done).await;
    h.sink.assert_valid_sequences(&from_queued());
    queue.shutdown().await;
}

/// A video chosen among those of one page, without a title: the analysis of the page gives the
/// list again.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn untitled_video_of_a_page_takes_its_data_from_the_list() {
    const PAGE: &str = "https://posts.example/p/1";
    let h = Harness::new(
        "page-item",
        &[
            ("FAKE_YTDLP_ANALYZE", "page"),
            ("FAKE_YTDLP_LIST_COUNT", "2"),
        ],
    )
    .await;
    let mut config = h.config();
    config.max_concurrent = 1;
    let queue = h.start(config).await;
    for (item, title, media_id) in [(1, "Post (1)", "clip-1"), (2, "Second clip", "clip-2")] {
        let mut new = h.new_download(false);
        new.url = format!("{PAGE}#downvid-item={item}");
        let id = queue.enqueue(new).await.unwrap().id;
        h.sink.wait_status(&id, S::Done).await;
        let row = h.row(&id).await;
        assert_eq!(row.title.as_deref(), Some(title));
        assert_eq!(row.media_id.as_deref(), Some(media_id));
    }
    // The marker never reaches the site.
    let urls = std::fs::read_to_string(h.state.join("urls")).unwrap();
    let expected = format!("analyze {PAGE}\ndownload {PAGE}\n").repeat(2);
    assert_eq!(urls, expected);

    // An item that is no longer there, and a page nobody has chosen from.
    for url in [format!("{PAGE}#downvid-item=9"), PAGE.to_owned()] {
        let mut new = h.new_download(false);
        new.url = url;
        let id = queue.enqueue(new).await.unwrap().id;
        h.sink.wait_status(&id, S::Error).await;
        let error = h.row(&id).await.error.expect("error");
        assert_eq!(error.code, ErrorCode::Unsupported);
    }
    h.sink.assert_valid_sequences(&from_queued());
    queue.shutdown().await;
}

/// A completed video without an audio track says so on its row and in the `Done` event.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn completed_video_without_sound_carries_a_notice() {
    let h = Harness::new("notice", &[]).await;
    let mut config = h.config();
    config.ffprobe = Some(h.fake_ffprobe(&streams(&["video"], "mp4", "5.0")));
    let queue = h.start(config).await;
    let id = queue.enqueue(h.new_download(true)).await.unwrap().id;
    h.sink.wait_status(&id, S::Done).await;

    assert_eq!(h.row(&id).await.notice, Some(DownloadNotice::NoSound));
    let notices: Vec<_> = h.sink.with(|log| {
        log.statuses
            .iter()
            .filter(|e| e.id == id)
            .map(|e| (e.status, e.notice))
            .collect()
    });
    assert_eq!(
        notices.last(),
        Some(&(S::Done, Some(DownloadNotice::NoSound)))
    );
    assert!(
        notices[..notices.len() - 1]
            .iter()
            .all(|(_, notice)| notice.is_none()),
        "{notices:?}"
    );
    queue.shutdown().await;
}
