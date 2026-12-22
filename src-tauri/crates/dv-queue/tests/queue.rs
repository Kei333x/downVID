//! Integration tests of the scheduler with the fake yt-dlp.
//!
//! Each test finally checks that the sequence of `status` events of every job is allowed
//! by `transition`.

#![allow(clippy::unwrap_used, reason = "test")]

mod common;

use std::collections::HashMap;
use std::path::Path;
use std::time::Duration;

use common::{Harness, from_queued};
use dv_core::{Container, DownloadId, DownloadStatus, ErrorCode, FormatRequest};
use dv_extractor::analyze::AnalyzeTools;
use dv_queue::QueueError;
use tokio::time::Instant;

use DownloadStatus as S;

const SLOW_LONG: &[(&str, &str)] = &[
    ("FAKE_YTDLP_SCENARIO", "slow"),
    ("FAKE_YTDLP_STEPS", "200"),
    ("FAKE_YTDLP_STEP_MS", "25"),
];

/// Waits for the job's first `progress` event (the process is started and writing).
async fn wait_progress(h: &Harness, id: &DownloadId) {
    h.sink
        .wait_until(&format!("progress of {id}"), |log| {
            log.progress.iter().any(|(_, p)| &p.id == id)
        })
        .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn concurrency_limit_is_respected() {
    let h = Harness::new(
        "concurrency",
        &[
            ("FAKE_YTDLP_SCENARIO", "slow"),
            ("FAKE_YTDLP_STEPS", "8"),
            ("FAKE_YTDLP_STEP_MS", "20"),
        ],
    )
    .await;
    let mut config = h.config();
    config.max_concurrent = 2;
    let queue = h.start(config).await;

    let mut ids = Vec::new();
    for _ in 0..5 {
        ids.push(queue.enqueue(h.new_download(true)).await.unwrap().id);
    }
    for id in &ids {
        h.sink.wait_status(id, S::Done).await;
    }

    assert!(h.max_concurrent() <= 2, "instances: {}", h.max_concurrent());
    assert_eq!(h.invocations(), 5);
    for id in &ids {
        let row = h.row(id).await;
        assert_eq!(row.status, S::Done);
        assert!((row.progress - 1.0).abs() < f64::EPSILON);
        let output = row.output_path.expect("final path");
        assert!(Path::new(&output).exists());
        h.wait_temp_removed(id).await;
    }
    h.sink.assert_valid_sequences(&from_queued());
    queue.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn set_max_concurrent_starts_and_stops_jobs() {
    let h = Harness::new(
        "max-concurrent",
        &[
            ("FAKE_YTDLP_SCENARIO", "slow"),
            ("FAKE_YTDLP_STEPS", "20"),
            ("FAKE_YTDLP_STEP_MS", "30"),
        ],
    )
    .await;
    let mut config = h.config();
    config.max_concurrent = 1;
    let queue = h.start(config).await;
    let mut ids = Vec::new();
    for _ in 0..5 {
        ids.push(queue.enqueue(h.new_download(true)).await.unwrap().id);
    }

    h.sink.wait_status(&ids[0], S::Downloading).await;
    assert_eq!(h.sink.with(common::Log::running), 1);

    // From 1 to 3: two more jobs start right away, while the first is still running.
    queue.set_max_concurrent(3).await;
    h.sink
        .wait_until("three active jobs", |log| log.running() == 3)
        .await;
    assert_eq!(h.sink.with(|log| log.count(&ids[0], S::Done)), 0);

    // At 0: running jobs finish, no other starts.
    queue.set_max_concurrent(0).await;
    for id in &ids[..3] {
        h.sink.wait_status(id, S::Done).await;
    }
    // The scheduler was woken at the end of every job; give a possible (wrong) start time to
    // show up before checking.
    tokio::time::sleep(Duration::from_millis(300)).await;
    for id in &ids[3..] {
        assert!(h.sink.statuses_of(id).is_empty(), "{id} started");
        assert_eq!(h.row(id).await.status, S::Queued);
    }
    assert_eq!(h.invocations(), 3);

    queue.set_max_concurrent(2).await;
    for id in &ids[3..] {
        h.sink.wait_status(id, S::Done).await;
    }
    assert!(h.max_concurrent() <= 3);
    h.sink.assert_valid_sequences(&from_queued());
    queue.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn pause_during_download_keeps_temp_and_resume_completes() {
    let h = Harness::new("pause", SLOW_LONG).await;
    let queue = h.start(h.config()).await;
    let id = queue.enqueue(h.new_download(true)).await.unwrap().id;
    wait_progress(&h, &id).await;

    queue.pause(&id).await.unwrap();
    h.sink.wait_status(&id, S::Paused).await;
    h.assert_no_processes();
    assert!(h.temp_dir(&id).exists(), "the temporary folder must stay");
    let row = h.row(&id).await;
    assert_eq!(row.status, S::Paused);
    assert!(row.progress > 0.0, "progress stays saved");

    h.set_fake(&[("FAKE_YTDLP_SCENARIO", "ok")]);
    queue.resume(&id).await.unwrap();
    h.sink.wait_status(&id, S::Done).await;
    assert_eq!(h.invocations(), 2);
    h.wait_temp_removed(&id).await;
    h.sink.assert_valid_sequences(&from_queued());
    queue.shutdown().await;
}

/// Time of the job's first `progress` event.
fn first_progress_at(h: &Harness, id: &DownloadId) -> Instant {
    h.sink
        .with(|log| {
            log.progress
                .iter()
                .find(|(_, p)| &p.id == id)
                .map(|(at, _)| *at)
        })
        .expect("progress event")
}

/// Time of the job's first `status` event with that state.
fn status_at(h: &Harness, id: &DownloadId, status: DownloadStatus) -> Instant {
    h.sink
        .with(|log| {
            log.statuses
                .iter()
                .find(|e| &e.id == id && e.status == status)
                .map(|e| e.at)
        })
        .expect("status event")
}

/// Name of the final file written by the fake yt-dlp.
const FINAL_NAME: &str = "Fake Video [fake0001].mp4";

/// Time, relative to the first line, at which to attempt the move of iteration `i`: the first
/// `wide` times in wide steps (both outcomes), then in steps of 0.25 ms in the last 10 ms
/// before the calibrated final event, where the window falls between the process exit and the
/// write of the final state.
fn race_offset(i: u32, wide: u32, calibrated: Duration) -> Duration {
    if i < wide {
        calibrated.mul_f64(0.6) + calibrated.mul_f64(0.8) * i / wide
    } else {
        calibrated.saturating_sub(Duration::from_millis(10))
            + Duration::from_micros(250) * (i - wide)
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn pause_racing_natural_exit_is_always_consistent() {
    const WIDE: u32 = 8;
    const FINE: u32 = 40;
    let exiting: &[(&str, &str)] = &[
        ("FAKE_YTDLP_SCENARIO", "ok"),
        ("FAKE_YTDLP_EXIT_AFTER_MS", "150"),
    ];
    let h = Harness::new("pause-race", exiting).await;
    let queue = h.start(h.config()).await;

    // Calibration: time between the first line and the `Done` event of a job that exits on its own.
    // Under load a sample can be far too slow (a spike during the three runs): then every pause
    // would land after the exit and never reach the active job. The estimate is therefore
    // lowered whenever a later job is seen to finish on its own sooner.
    let mut calibrated = Duration::MAX;
    for _ in 0..3 {
        let id = queue.enqueue(h.new_download(true)).await.unwrap().id;
        h.sink.wait_status(&id, S::Done).await;
        let elapsed = status_at(&h, &id, S::Done).duration_since(first_progress_at(&h, &id));
        calibrated = calibrated.min(elapsed);
    }

    let (mut done, mut paused, mut accepted_but_done) = (0u32, 0u32, 0u32);
    for i in 0..WIDE + FINE {
        h.set_fake(exiting);
        let dir = h.output.join(format!("run-{i}"));
        let id = queue
            .enqueue(h.new_download_in(true, &dir))
            .await
            .unwrap()
            .id;
        let final_file = dir.join(FINAL_NAME);
        let completed_before = h.completed();
        wait_progress(&h, &id).await;
        common::sleep_precise(first_progress_at(&h, &id) + race_offset(i, WIDE, calibrated)).await;
        let accepted = match queue.pause(&id).await {
            Ok(()) => true,
            // The job had already finished: `Done` does not accept the pause.
            Err(QueueError::InvalidTransition(_)) => false,
            Err(err) => panic!("pause: {err}"),
        };
        match h.sink.wait_settled(&id).await {
            S::Done => {
                done += 1;
                if !accepted {
                    let observed =
                        status_at(&h, &id, S::Done).duration_since(first_progress_at(&h, &id));
                    calibrated = calibrated.min(observed);
                }
                // Intent recorded, but the process had already exited on its own.
                accepted_but_done += u32::from(accepted);
                assert!(final_file.exists(), "Done without a final file");
                // The marker may be missing: terminated after `DVFILE` still counts as finished.
                assert!(h.completed() <= completed_before + 1);
                h.wait_temp_removed(&id).await;
            }
            S::Paused => {
                paused += 1;
                assert!(
                    h.temp_dir(&id).exists(),
                    "on pause the temporary folder stays"
                );
                // yt-dlp had not finished on its own: otherwise the outcome should have been `Done`.
                // The final file, however, may already exist: yt-dlp moves it and only afterwards
                // announces it with `DVFILE`; a pause at that instant finds it in place.
                assert_eq!(
                    h.completed(),
                    completed_before,
                    "Paused, but yt-dlp had completed the download"
                );
                let before = h.invocations();
                h.set_fake(&[("FAKE_YTDLP_SCENARIO", "ok")]);
                queue.resume(&id).await.unwrap();
                h.sink.wait_status(&id, S::Done).await;
                assert_eq!(h.invocations(), before + 1, "resuming starts yt-dlp once");
                assert!(final_file.exists());
            }
            other => panic!("unexpected final state: {other:?}"),
        }
        assert_eq!(h.row(&id).await.status, S::Done);
    }
    eprintln!(
        "pause/natural end race (Done calibrated at {calibrated:?}): {done} direct Done (of which \
         {accepted_but_done} with the pause accepted), {paused} Paused then resumed"
    );
    assert!(
        paused + accepted_but_done >= 1,
        "no pause reached the still active job"
    );
    h.sink.assert_valid_sequences(&from_queued());
    queue.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn pause_and_cancel_during_analysis() {
    let h = Harness::new("analysis", &[("FAKE_YTDLP_ANALYZE_MS", "10000")]).await;
    let queue = h.start(h.config()).await;

    // Pause during the analysis.
    let paused = queue.enqueue(h.new_download(false)).await.unwrap().id;
    h.sink.wait_status(&paused, S::Analyzing).await;
    h.wait_process_started().await;
    queue.pause(&paused).await.unwrap();
    h.sink.wait_status(&paused, S::Paused).await;
    h.assert_no_processes_soon().await;
    assert_eq!(h.row(&paused).await.status, S::Paused);
    assert_eq!(h.invocations(), 0, "no download started");

    // Cancel during the analysis.
    let canceled = queue.enqueue(h.new_download(false)).await.unwrap().id;
    h.sink.wait_status(&canceled, S::Analyzing).await;
    h.wait_process_started().await;
    queue.cancel(&canceled).await.unwrap();
    h.sink.wait_status(&canceled, S::Canceled).await;
    h.assert_no_processes_soon().await;
    assert_eq!(h.row(&canceled).await.status, S::Canceled);
    assert_eq!(h.analyses(), 2);

    // Resume: the analysis restarts and the download goes through with the analysis data.
    h.set_fake(&[("FAKE_YTDLP_SCENARIO", "ok")]);
    queue.resume(&paused).await.unwrap();
    h.sink.wait_status(&paused, S::Done).await;
    let row = h.row(&paused).await;
    assert_eq!(row.title.as_deref(), Some("Me at the zoo"));
    assert_eq!(row.media_id.as_deref(), Some("jNQXAC9IVRw"));
    assert_eq!(
        h.sink.statuses_of(&paused),
        [
            S::Analyzing,
            S::Paused,
            S::Queued,
            S::Analyzing,
            S::Downloading,
            S::Postprocessing,
            S::Done
        ]
    );
    h.sink.assert_valid_sequences(&from_queued());
    queue.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn cancel_during_download_removes_temp() {
    let h = Harness::new("cancel", SLOW_LONG).await;
    let queue = h.start(h.config()).await;
    let id = queue.enqueue(h.new_download(true)).await.unwrap().id;
    wait_progress(&h, &id).await;
    assert!(h.temp_dir(&id).exists());

    queue.cancel(&id).await.unwrap();
    h.sink.wait_status(&id, S::Canceled).await;
    h.assert_no_processes();
    h.wait_temp_removed(&id).await;
    assert_eq!(h.row(&id).await.status, S::Canceled);
    h.sink.assert_valid_sequences(&from_queued());
    queue.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn cancel_of_a_queued_download() {
    let h = Harness::new("cancel-queued", &[]).await;
    let mut config = h.config();
    config.max_concurrent = 0;
    let queue = h.start(config).await;
    let id = queue.enqueue(h.new_download(true)).await.unwrap().id;
    queue.cancel(&id).await.unwrap();
    assert_eq!(h.sink.statuses_of(&id), [S::Canceled]);
    assert_eq!(h.row(&id).await.status, S::Canceled);
    h.sink.assert_valid_sequences(&from_queued());
    queue.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn network_failures_are_retried_automatically() {
    let h = Harness::new(
        "retry-network",
        &[
            ("FAKE_YTDLP_SCENARIO", "fail-network-then-ok"),
            ("FAKE_YTDLP_FAILS", "2"),
        ],
    )
    .await;
    let mut config = h.config();
    config.retry_delay = common::fast_retry;
    let queue = h.start(config).await;
    let id = queue.enqueue(h.new_download(true)).await.unwrap().id;

    h.sink.wait_status(&id, S::Done).await;
    assert_eq!(h.invocations(), 3);
    assert_eq!(
        h.sink.statuses_of(&id),
        [
            S::Downloading,
            S::Error,
            S::Queued,
            S::Downloading,
            S::Error,
            S::Queued,
            S::Downloading,
            S::Postprocessing,
            S::Done
        ]
    );
    let codes: Vec<_> = h.sink.with(|log| {
        log.statuses
            .iter()
            .filter_map(|e| e.error.as_ref().map(|err| err.code))
            .collect()
    });
    assert_eq!(codes, [ErrorCode::Network, ErrorCode::Network]);
    h.sink.assert_valid_sequences(&from_queued());
    queue.shutdown().await;
}

/// At most two automatic retries, with short waits.
fn two_quick_retries(code: ErrorCode, attempts: u32) -> Option<Duration> {
    (code.is_retryable() && attempts <= 2).then_some(Duration::from_millis(20))
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn resume_resets_attempts_so_auto_retries_continue() {
    let h = Harness::new(
        "retry-resume",
        &[
            ("FAKE_YTDLP_SCENARIO", "fail-network-then-ok"),
            ("FAKE_YTDLP_FAILS", "4"),
            ("FAKE_YTDLP_FAIL_LINES", "4"),
            ("FAKE_YTDLP_STEP_MS", "150"),
        ],
    )
    .await;
    let mut config = h.config();
    config.retry_delay = two_quick_retries;
    let queue = h.start(config).await;
    let id = queue.enqueue(h.new_download(true)).await.unwrap().id;

    // Two failures and two automatic retries: the third attempt is in progress.
    h.sink.wait_count(&id, S::Downloading, 3).await;
    h.wait_process_started().await;
    assert_eq!(h.row(&id).await.attempts, 2);
    queue.pause(&id).await.unwrap();
    h.sink.wait_status(&id, S::Paused).await;

    // Without the reset the next failure would be the third and it would stay in error.
    queue.resume(&id).await.unwrap();
    assert_eq!(h.row(&id).await.attempts, 0);
    // Without the reset it would stay in `Error` and the wait would time out.
    h.sink.wait_status(&id, S::Done).await;
    assert_eq!(h.invocations(), 5);
    assert_eq!(h.sink.with(|log| log.count(&id, S::Error)), 3);
    h.sink.assert_valid_sequences(&from_queued());
    queue.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn private_video_is_not_retried() {
    let h = Harness::new("private", &[("FAKE_YTDLP_SCENARIO", "private")]).await;
    let mut config = h.config();
    config.retry_delay = common::fast_retry;
    let queue = h.start(config).await;
    let id = queue.enqueue(h.new_download(true)).await.unwrap().id;

    h.sink.wait_status(&id, S::Error).await;
    // Well beyond the `fast_retry` wait (20 ms): an automatic retry would have started already.
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert_eq!(h.sink.statuses_of(&id), [S::Downloading, S::Error]);
    let row = h.row(&id).await;
    assert_eq!(row.status, S::Error);
    assert_eq!(row.error.as_ref().map(|e| e.code), Some(ErrorCode::Private));
    assert_eq!(row.attempts, 1);
    assert_eq!(h.invocations(), 1);
    h.sink.assert_valid_sequences(&from_queued());
    queue.shutdown().await;
}

const TIMER_MS: u64 = 400;

fn slow_retry(code: ErrorCode, attempts: u32) -> Option<Duration> {
    dv_core::state::auto_retry_delay(code, attempts).map(|_| Duration::from_millis(TIMER_MS))
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn manual_retry_while_auto_retry_is_pending() {
    let h = Harness::new(
        "retry-manual",
        &[
            ("FAKE_YTDLP_SCENARIO", "fail-network-then-ok"),
            ("FAKE_YTDLP_FAILS", "2"),
            // Each failed attempt lasts about 200 ms: the old timer would fire about
            // 200 ms after the second error, well before the 400 ms due.
            ("FAKE_YTDLP_FAIL_LINES", "2"),
            ("FAKE_YTDLP_STEP_MS", "100"),
        ],
    )
    .await;
    let mut config = h.config();
    config.retry_delay = slow_retry;
    let queue = h.start(config).await;
    let id = queue.enqueue(h.new_download(true)).await.unwrap().id;

    // First failure: automatic timer pending (400 ms). Manual retry right away.
    h.sink.wait_status(&id, S::Error).await;
    queue.retry(&id).await.unwrap();
    // Second failure: the valid timer is only the new one; the old one must not fire.
    h.sink.wait_count(&id, S::Error, 2).await;
    h.sink.wait_status(&id, S::Done).await;

    assert_eq!(h.invocations(), 3, "a single run for each retry");
    assert_eq!(h.max_concurrent(), 1);
    assert_eq!(
        h.sink.statuses_of(&id),
        [
            S::Downloading,
            S::Error,
            S::Queued,
            S::Downloading,
            S::Error,
            S::Queued,
            S::Downloading,
            S::Postprocessing,
            S::Done
        ]
    );
    // The automatic retry after the second error respects the full wait from that error.
    let gap = h.sink.with(|log| {
        let events: Vec<_> = log.statuses.iter().filter(|e| e.id == id).collect();
        events[5].at.duration_since(events[4].at)
    });
    assert!(
        gap >= Duration::from_millis(TIMER_MS),
        "automatic retry started after {gap:?}: the old timer fired"
    );
    h.sink.assert_valid_sequences(&from_queued());
    queue.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn cancel_while_auto_retry_is_pending() {
    let h = Harness::new(
        "retry-cancel",
        &[
            ("FAKE_YTDLP_SCENARIO", "fail-network-then-ok"),
            ("FAKE_YTDLP_FAILS", "5"),
        ],
    )
    .await;
    let mut config = h.config();
    config.retry_delay = slow_retry;
    let queue = h.start(config).await;
    let id = queue.enqueue(h.new_download(true)).await.unwrap().id;

    h.sink.wait_status(&id, S::Error).await;
    queue.cancel(&id).await.unwrap();
    // Beyond the timer expiry (400 ms): if it fired we would see a new `Queued`.
    tokio::time::sleep(Duration::from_millis(TIMER_MS + 300)).await;
    assert_eq!(
        h.sink.statuses_of(&id),
        [S::Downloading, S::Error, S::Canceled]
    );
    assert_eq!(h.row(&id).await.status, S::Canceled);
    assert_eq!(h.invocations(), 1);
    h.sink.assert_valid_sequences(&from_queued());
    queue.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn stalled_download_fails_with_network_error() {
    let h = Harness::new("stall", &[("FAKE_YTDLP_SCENARIO", "hang")]).await;
    let mut config = h.config();
    config.stall_timeout = Duration::from_millis(300);
    let queue = h.start(config).await;
    let id = queue.enqueue(h.new_download(true)).await.unwrap().id;

    h.sink.wait_status(&id, S::Error).await;
    h.assert_no_processes();
    let row = h.row(&id).await;
    assert_eq!(row.error.as_ref().map(|e| e.code), Some(ErrorCode::Network));
    assert_eq!(row.attempts, 1);
    h.sink.assert_valid_sequences(&from_queued());
    queue.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn pause_during_stall_wins() {
    let h = Harness::new("stall-pause", &[("FAKE_YTDLP_SCENARIO", "hang")]).await;
    let mut config = h.config();
    config.stall_timeout = Duration::from_millis(1500);
    let queue = h.start(config).await;
    let id = queue.enqueue(h.new_download(true)).await.unwrap().id;

    // After the first line the process stays silent: the pause arrives before the stall.
    wait_progress(&h, &id).await;
    queue.pause(&id).await.unwrap();
    h.sink.wait_status(&id, S::Paused).await;
    h.assert_no_processes();
    assert_eq!(h.sink.statuses_of(&id), [S::Downloading, S::Paused]);
    assert_eq!(h.row(&id).await.attempts, 0);
    h.sink.assert_valid_sequences(&from_queued());
    queue.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn crash_is_an_unknown_error() {
    let h = Harness::new("crash", &[("FAKE_YTDLP_SCENARIO", "crash")]).await;
    let queue = h.start(h.config()).await;
    let id = queue.enqueue(h.new_download(true)).await.unwrap().id;

    h.sink.wait_status(&id, S::Error).await;
    let error = h.row(&id).await.error.expect("saved error");
    assert_eq!(error.code, ErrorCode::Unknown);
    assert_eq!(
        h.sink
            .with(|log| log.statuses.last().unwrap().error.clone()),
        Some(error)
    );
    h.sink.assert_valid_sequences(&from_queued());
    queue.shutdown().await;
}

/// ffprobe verification: the fake yt-dlp's file is not a media file, so with
/// ffprobe configured the download ends in an `FfmpegFailed` error. The real binary is not in git
/// (it is downloaded by `scripts/fetch-sidecars.ps1`): without it, the test only checks that
/// without ffprobe the download stays completed.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn invalid_output_fails_the_ffprobe_check() {
    let ffprobe =
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../binaries/ffmpeg/ffprobe.exe");
    let h = Harness::new("ffprobe-check", &[("FAKE_YTDLP_SCENARIO", "ok")]).await;

    let queue = h.start(h.config()).await;
    let id = queue.enqueue(h.new_download(true)).await.unwrap().id;
    h.sink.wait_status(&id, S::Done).await;
    queue.shutdown().await;

    if !ffprobe.is_file() {
        return;
    }
    let mut config = h.config();
    config.ffprobe = Some(ffprobe);
    let queue = h.start(config).await;
    let id = queue.enqueue(h.new_download(true)).await.unwrap().id;
    h.sink.wait_status(&id, S::Error).await;
    let error = h.row(&id).await.error.expect("saved error");
    assert_eq!(error.code, ErrorCode::FfmpegFailed);
    assert!(!ErrorCode::FfmpegFailed.is_retryable());
    h.sink.assert_valid_sequences(&from_queued());
    queue.shutdown().await;
}

/// Download options changed while the queue runs apply to subsequent jobs.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn download_options_apply_to_the_next_jobs() {
    let h = Harness::new("options", &[("FAKE_YTDLP_SCENARIO", "ok")]).await;
    let queue = h.start(h.config()).await;

    let first = queue.enqueue(h.new_download(true)).await.unwrap().id;
    h.sink.wait_status(&first, S::Done).await;
    queue.set_download_options(dv_queue::DownloadOptions {
        filename_template: "new - %(title)s [%(id)s].%(ext)s".to_owned(),
        embed_metadata: false,
        embed_thumbnail: false,
        embed_chapters: false,
        rate_limit_kib: Some(256),
        proxy: Some("http://127.0.0.1:9".to_owned()),
    });
    let second = queue.enqueue(h.new_download(true)).await.unwrap().id;
    h.sink.wait_status(&second, S::Done).await;

    let name = |row: dv_core::DownloadRow| {
        std::path::PathBuf::from(row.output_path.expect("final path"))
            .file_name()
            .and_then(|n| n.to_str().map(str::to_owned))
            .expect("name")
    };
    assert_eq!(name(h.row(&first).await), FINAL_NAME);
    assert_eq!(name(h.row(&second).await), format!("new - {FINAL_NAME}"));
    h.sink.assert_valid_sequences(&from_queued());
    queue.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn playlist_analysis_is_unsupported() {
    let h = Harness::new("playlist", &[("FAKE_YTDLP_ANALYZE", "playlist")]).await;
    let queue = h.start(h.config()).await;
    let id = queue.enqueue(h.new_download(false)).await.unwrap().id;

    h.sink.wait_status(&id, S::Error).await;
    let error = h.row(&id).await.error.expect("saved error");
    assert_eq!(error.code, ErrorCode::Unsupported);
    assert_eq!(
        error.message,
        "Playlists are added from the analysis window"
    );
    assert_eq!(h.sink.statuses_of(&id), [S::Analyzing, S::Error]);
    assert_eq!(h.invocations(), 0);
    h.sink.assert_valid_sequences(&from_queued());
    queue.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn playlist_enqueue_many_downloads_into_a_subfolder_with_indexed_names() {
    let h = Harness::new(
        "playlist-many",
        &[
            ("FAKE_YTDLP_SCENARIO", "slow"),
            ("FAKE_YTDLP_STEPS", "3"),
            ("FAKE_YTDLP_STEP_MS", "10"),
        ],
    )
    .await;
    let mut config = h.config();
    config.max_concurrent = 3;
    let queue = h.start(config).await;

    let news: Vec<_> = (1..=30u32)
        .map(|index| {
            let mut new = h.new_download(true);
            new.playlist = Some(dv_core::PlaylistRef {
                title: "List: demo?".to_owned(),
                index,
                count: 30,
            });
            new
        })
        .collect();
    let rows = queue.enqueue_many(news).await.unwrap();
    assert_eq!(rows.len(), 30);
    for (i, row) in rows.iter().enumerate() {
        assert_eq!(
            row.playlist.as_ref().map(|p| p.index),
            Some(u32::try_from(i + 1).unwrap())
        );
    }
    // One `added` per row, in insertion order.
    let expected: Vec<_> = rows.iter().map(|r| r.id.clone()).collect();
    h.sink
        .wait_until("30 added", |log| log.added.len() >= 30)
        .await;
    assert_eq!(h.sink.with(|log| log.added.clone()), expected);

    for id in &expected {
        h.sink.wait_status(id, S::Done).await;
    }
    assert!(h.max_concurrent() <= 3, "instances: {}", h.max_concurrent());
    assert_eq!(h.invocations(), 30);

    let dir = h.output.join("List_ demo_");
    for (i, id) in expected.iter().enumerate() {
        let row = h.row(id).await;
        assert_eq!(row.status, S::Done);
        let output = std::path::PathBuf::from(row.output_path.expect("final path"));
        assert_eq!(output.parent(), Some(dir.as_path()), "{output:?}");
        assert_eq!(
            output.file_name().and_then(|n| n.to_str()),
            Some(format!("{:02} - Fake Video [fake0001].mp4", i + 1).as_str())
        );
        assert!(output.exists());
    }
    h.sink.assert_valid_sequences(&from_queued());
    queue.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn enqueue_many_is_all_or_nothing() {
    let h = Harness::new("enqueue-many-invalid", &[]).await;
    let queue = h.start(h.config()).await;
    let mut bad = h.new_download(true);
    bad.url = String::new();
    let result = queue.enqueue_many(vec![h.new_download(true), bad]).await;
    assert!(result.is_err());
    assert_eq!(h.invocations(), 0);
    assert!(h.sink.with(|log| log.added.is_empty()));
    assert!(queue.enqueue_many(Vec::new()).await.unwrap().is_empty());
    queue.shutdown().await;
}

/// Inserts downloads left "running" by an app that was terminated badly.
async fn leave_running(h: &Harness) -> HashMap<DownloadId, DownloadStatus> {
    let mut left = HashMap::new();
    for (analyzed, status) in [
        (true, S::Downloading),
        (false, S::Analyzing),
        (true, S::Postprocessing),
    ] {
        let row = h
            .store
            .insert_download(&h.new_download(analyzed), 1)
            .await
            .unwrap();
        h.store.set_status(&row.id, status, None, 2).await.unwrap();
        left.insert(row.id, status);
    }
    left
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn restart_pauses_running_downloads() {
    let h = Harness::new("restart-pause", &[]).await;
    let left = leave_running(&h).await;
    let queue = h.start(h.config()).await;
    for id in left.keys() {
        assert_eq!(h.row(id).await.status, S::Paused);
    }
    // They stay paused: no job starts on its own.
    assert_eq!(h.invocations() + h.analyses(), 0);

    for id in left.keys() {
        queue.resume(id).await.unwrap();
    }
    for id in left.keys() {
        h.sink.wait_status(id, S::Done).await;
    }
    let initial = left.keys().map(|id| (id.clone(), S::Paused)).collect();
    h.sink.assert_valid_sequences(&initial);
    queue.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn restart_with_resume_on_start_queues_running_downloads() {
    let h = Harness::new("restart-resume", &[]).await;
    let left = leave_running(&h).await;
    let mut config = h.config();
    config.resume_on_start = true;
    config.max_concurrent = 0;
    let queue = h.start(config).await;
    for id in left.keys() {
        assert_eq!(h.row(id).await.status, S::Queued);
    }

    queue.set_max_concurrent(2).await;
    for id in left.keys() {
        h.sink.wait_status(id, S::Done).await;
    }
    h.sink.assert_valid_sequences(&from_queued());
    queue.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn shutdown_pauses_running_jobs() {
    let h = Harness::new("shutdown", SLOW_LONG).await;
    let mut config = h.config();
    config.max_concurrent = 2;
    config.shutdown_grace = Duration::from_secs(3);
    let grace = config.shutdown_grace;
    let queue = h.start(config).await;
    let mut ids = Vec::new();
    for _ in 0..3 {
        ids.push(queue.enqueue(h.new_download(true)).await.unwrap().id);
    }
    wait_progress(&h, &ids[0]).await;
    wait_progress(&h, &ids[1]).await;

    let started = Instant::now();
    queue.shutdown().await;
    assert!(
        started.elapsed() < grace,
        "shutdown in {:?}",
        started.elapsed()
    );

    for id in &ids[..2] {
        assert_eq!(h.sink.last_status(id), Some(S::Paused));
        assert_eq!(h.row(id).await.status, S::Paused);
    }
    h.assert_no_processes();
    assert!(h.sink.statuses_of(&ids[2]).is_empty());
    assert_eq!(h.row(&ids[2]).await.status, S::Queued);

    // After shutdown all commands return `ShutDown`.
    let id = &ids[0];
    assert!(matches!(
        queue.enqueue(h.new_download(true)).await,
        Err(QueueError::ShutDown)
    ));
    assert!(matches!(queue.pause(id).await, Err(QueueError::ShutDown)));
    assert!(matches!(queue.resume(id).await, Err(QueueError::ShutDown)));
    assert!(matches!(queue.cancel(id).await, Err(QueueError::ShutDown)));
    assert!(matches!(queue.retry(id).await, Err(QueueError::ShutDown)));
    assert!(matches!(
        queue.remove(id, false).await,
        Err(QueueError::ShutDown)
    ));
    assert!(matches!(queue.pause_all().await, Err(QueueError::ShutDown)));
    assert!(matches!(
        queue.resume_all().await,
        Err(QueueError::ShutDown)
    ));

    // The queued job does not start even if the limit is raised.
    queue.set_max_concurrent(5).await;
    tokio::time::sleep(Duration::from_millis(200)).await; // time for a possible start
    assert_eq!(h.row(&ids[2]).await.status, S::Queued);
    assert_eq!(h.invocations(), 2);
    h.sink.assert_valid_sequences(&from_queued());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn progress_events_are_throttled() {
    let h = Harness::new(
        "progress",
        &[
            ("FAKE_YTDLP_SCENARIO", "slow"),
            ("FAKE_YTDLP_STEPS", "40"),
            ("FAKE_YTDLP_STEP_MS", "10"),
        ],
    )
    .await;
    let config = h.config();
    let interval = config.progress_interval;
    let queue = h.start(config).await;
    let id = queue.enqueue(h.new_download(true)).await.unwrap().id;
    h.sink.wait_status(&id, S::Done).await;

    let (start, events) = h.sink.with(|log| {
        let start = log
            .statuses
            .iter()
            .find(|e| e.id == id && e.status == S::Downloading)
            .unwrap()
            .at;
        let events: Vec<_> = log
            .progress
            .iter()
            .filter(|(_, p)| p.id == id)
            .cloned()
            .collect();
        (start, events)
    });
    let (last_at, last) = events.last().expect("at least one event").clone();
    let span = last_at.duration_since(start);
    let bound = span.as_secs_f64() / interval.as_secs_f64() + 2.0;
    #[allow(clippy::cast_precision_loss, reason = "a few dozen events")]
    let count = events.len() as f64;
    assert!(
        count <= bound,
        "{count} events in {span:?} (limit {bound:.1}, interval {interval:?})"
    );
    assert!(events.len() >= 3, "too few events: {}", events.len());
    assert!((last.progress - 1.0).abs() < f64::EPSILON);
    assert!(
        events
            .windows(2)
            .all(|w| w[1].1.progress >= w[0].1.progress),
        "progress decreasing"
    );
    h.sink.assert_valid_sequences(&from_queued());
    queue.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn remove_with_delete_file_deletes_the_final_file() {
    let h = Harness::new("remove-file", &[]).await;
    let queue = h.start(h.config()).await;
    let id = queue.enqueue(h.new_download(true)).await.unwrap().id;
    h.sink.wait_status(&id, S::Done).await;
    let output = h.row(&id).await.output_path.expect("final path");
    assert!(Path::new(&output).exists());

    queue.remove(&id, true).await.unwrap();
    assert!(!Path::new(&output).exists());
    assert!(h.store.get_download(&id).await.unwrap().is_none());
    assert_eq!(
        h.sink.with(|log| log.removed.clone()),
        std::slice::from_ref(&id)
    );
    h.sink.assert_valid_sequences(&from_queued());
    queue.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn remove_without_delete_file_keeps_the_final_file() {
    let h = Harness::new("remove-keep", &[]).await;
    let queue = h.start(h.config()).await;
    let id = queue.enqueue(h.new_download(true)).await.unwrap().id;
    h.sink.wait_status(&id, S::Done).await;
    let output = h.row(&id).await.output_path.expect("final path");

    queue.remove(&id, false).await.unwrap();
    assert!(Path::new(&output).exists());
    assert!(h.store.get_download(&id).await.unwrap().is_none());
    queue.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn remove_of_an_active_job_stops_and_deletes_it() {
    let h = Harness::new("remove-active", SLOW_LONG).await;
    let queue = h.start(h.config()).await;
    let id = queue.enqueue(h.new_download(true)).await.unwrap().id;
    wait_progress(&h, &id).await;

    queue.remove(&id, true).await.unwrap();
    h.assert_no_processes();
    assert!(h.store.get_download(&id).await.unwrap().is_none());
    assert!(!h.temp_dir(&id).exists());
    assert_eq!(h.sink.last_status(&id), Some(S::Canceled));
    assert_eq!(
        h.sink.with(|log| log.removed.clone()),
        std::slice::from_ref(&id)
    );
    h.sink.assert_valid_sequences(&from_queued());
    queue.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn invalid_commands_are_rejected_without_changes() {
    let h = Harness::new("invalid", &[]).await;
    let queue = h.start(h.config()).await;
    let id = queue.enqueue(h.new_download(true)).await.unwrap().id;
    h.sink.wait_status(&id, S::Done).await;
    let before = h.sink.statuses_of(&id);

    assert!(matches!(
        queue.resume(&id).await,
        Err(QueueError::InvalidTransition(_))
    ));
    assert!(matches!(
        queue.retry(&id).await,
        Err(QueueError::InvalidTransition(_))
    ));
    assert!(matches!(
        queue.pause(&id).await,
        Err(QueueError::InvalidTransition(_))
    ));
    assert!(matches!(
        queue.cancel(&id).await,
        Err(QueueError::InvalidTransition(_))
    ));
    assert_eq!(h.row(&id).await.status, S::Done);
    assert_eq!(h.sink.statuses_of(&id), before);

    let missing = DownloadId("does-not-exist".to_owned());
    assert!(matches!(
        queue.pause(&missing).await,
        Err(QueueError::NotFound(_))
    ));
    assert!(matches!(
        queue.remove(&missing, false).await,
        Err(QueueError::NotFound(_))
    ));
    h.sink.assert_valid_sequences(&from_queued());
    queue.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn retry_of_an_active_job_is_rejected() {
    let h = Harness::new("invalid-active", SLOW_LONG).await;
    let queue = h.start(h.config()).await;
    let id = queue.enqueue(h.new_download(true)).await.unwrap().id;
    wait_progress(&h, &id).await;
    assert!(matches!(
        queue.retry(&id).await,
        Err(QueueError::InvalidTransition(_))
    ));
    assert!(matches!(
        queue.resume(&id).await,
        Err(QueueError::InvalidTransition(_))
    ));
    queue.cancel(&id).await.unwrap();
    h.sink.wait_status(&id, S::Canceled).await;
    h.sink.assert_valid_sequences(&from_queued());
    queue.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn pause_all_and_resume_all() {
    let h = Harness::new("pause-all", SLOW_LONG).await;
    let mut config = h.config();
    config.max_concurrent = 1;
    let queue = h.start(config).await;
    let mut ids = Vec::new();
    for _ in 0..3 {
        ids.push(queue.enqueue(h.new_download(true)).await.unwrap().id);
    }
    wait_progress(&h, &ids[0]).await;

    queue.pause_all().await.unwrap();
    for id in &ids {
        h.sink.wait_status(id, S::Paused).await;
    }
    h.assert_no_processes();
    assert_eq!(h.sink.statuses_of(&ids[1]), [S::Paused]);

    h.set_fake(&[("FAKE_YTDLP_SCENARIO", "ok")]);
    queue.resume_all().await.unwrap();
    for id in &ids {
        h.sink.wait_status(id, S::Done).await;
    }
    assert!(h.max_concurrent() <= 1);
    h.sink.assert_valid_sequences(&from_queued());
    queue.shutdown().await;
}

/// The commands on the whole queue have the same effects as the ones on a single download.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn commands_on_the_whole_queue_keep_order_and_reset_attempts() {
    let h = Harness::new("bulk-order", &[]).await;
    let mut config = h.config();
    config.max_concurrent = 0;
    let queue = h.start(config).await;
    let mut ids = Vec::new();
    for priority in [0, 5, 0] {
        let mut new = h.new_download(true);
        new.priority = priority;
        ids.push(queue.enqueue(new).await.unwrap().id);
    }
    let failed = queue.enqueue(h.new_download(true)).await.unwrap().id;
    let error = dv_core::UserError {
        code: ErrorCode::Network,
        message: "m".to_owned(),
        detail: None,
    };
    h.store
        .set_status(&failed, S::Error, Some(&error), 5)
        .await
        .unwrap();
    for id in &ids {
        h.store.increment_attempts(id).await.unwrap();
    }
    let order = |status| {
        h.sink.with(|log| {
            log.statuses
                .iter()
                .filter(|e| e.status == status)
                .map(|e| {
                    assert!(e.error.is_none() && !e.will_retry);
                    e.id.clone()
                })
                .collect::<Vec<_>>()
        })
    };

    queue.pause_all().await.unwrap();
    h.sink
        .wait_until("three paused", |log| log.statuses.len() == 3)
        .await;
    // Order of the queue: priority, then age.
    assert_eq!(
        order(S::Paused),
        [ids[1].clone(), ids[0].clone(), ids[2].clone()]
    );
    for id in &ids {
        let row = h.row(id).await;
        assert_eq!((row.status, row.attempts), (S::Paused, 1));
    }

    queue.resume_all().await.unwrap();
    h.sink
        .wait_until("three queued", |log| log.statuses.len() == 6)
        .await;
    assert_eq!(order(S::Queued), ids);
    for id in &ids {
        let row = h.row(id).await;
        assert_eq!((row.status, row.attempts), (S::Queued, 0));
        assert_eq!(row.finished_at, None);
    }
    let row = h.row(&failed).await;
    assert_eq!((row.status, row.error), (S::Error, Some(error)));
    h.sink.assert_valid_sequences(&from_queued());
    queue.shutdown().await;
}

/// An error announced as "will be retried" becomes final when `pause_all` cancels the retry: the
/// app must be able to notify it, with one notification for all.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn pause_all_reports_the_failures_that_will_not_be_retried() {
    let h = Harness::new(
        "pause-all-given-up",
        &[
            ("FAKE_YTDLP_SCENARIO", "fail-network-then-ok"),
            ("FAKE_YTDLP_FAILS", "5"),
        ],
    )
    .await;
    let mut config = h.config();
    config.retry_delay = |_, _| Some(Duration::from_secs(600));
    let queue = h.start(config).await;
    let mut expected = Vec::new();
    for _ in 0..3 {
        let id = queue.enqueue(h.new_download(true)).await.unwrap().id;
        h.sink.wait_status(&id, S::Error).await;
        expected.push((id, ErrorCode::Network));
    }
    expected.sort_unstable_by(|a, b| a.0.cmp(&b.0));
    assert!(h.sink.with(|log| log.given_up.is_empty()));

    queue.pause_all().await.unwrap();
    h.sink
        .wait_until("failure reported", |log| !log.given_up.is_empty())
        .await;
    queue.pause_all().await.unwrap();
    queue.shutdown().await;
    let given_up = h.sink.with(|log| log.given_up.clone());
    assert_eq!(given_up, [expected.clone()]);
    for (id, _) in &expected {
        assert_eq!(h.sink.statuses_of(id), [S::Downloading, S::Error]);
    }
}

/// `pause_all` cancels pending automatic retries: the row stays `Error` even after the
/// timer expires, `resume_all` does not touch it and only `retry` resumes it.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn pause_all_cancels_pending_auto_retries() {
    let h = Harness::new(
        "pause-all-retry",
        &[
            ("FAKE_YTDLP_SCENARIO", "fail-network-then-ok"),
            ("FAKE_YTDLP_FAILS", "5"),
        ],
    )
    .await;
    let mut config = h.config();
    config.retry_delay = slow_retry;
    let queue = h.start(config).await;
    let id = queue.enqueue(h.new_download(true)).await.unwrap().id;

    h.sink.wait_status(&id, S::Error).await;
    queue.pause_all().await.unwrap();
    // Beyond the timer expiry (400 ms): if it fired we would see a new `Queued`.
    tokio::time::sleep(Duration::from_millis(TIMER_MS + 300)).await;
    assert_eq!(h.sink.statuses_of(&id), [S::Downloading, S::Error]);
    assert_eq!(h.row(&id).await.status, S::Error);
    assert_eq!(h.invocations(), 1);

    queue.resume_all().await.unwrap();
    tokio::time::sleep(Duration::from_millis(TIMER_MS + 300)).await;
    assert_eq!(h.sink.statuses_of(&id), [S::Downloading, S::Error]);
    assert_eq!(h.invocations(), 1);

    queue.retry(&id).await.unwrap();
    h.sink.wait_count(&id, S::Downloading, 2).await;
    h.sink.assert_valid_sequences(&from_queued());
    queue.shutdown().await;
}

/// Almost immediate automatic retries with no attempt limit: some timers expire while
/// `pause_all` is running, and a surviving timer would restart the jobs forever.
fn instant_retry(code: ErrorCode, _attempts: u32) -> Option<Duration> {
    code.is_retryable().then_some(Duration::from_millis(1))
}

/// Race between `pause_all` and expiring timers: after the pause no download restarts.
/// A timer that wins the race puts the row back in `Queued` and `pause_all` pauses it; one
/// that loses finds its own entry removed and does nothing.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn pause_all_racing_retry_timers_stops_everything() {
    const JOBS: usize = 8;
    let h = Harness::new(
        "pause-all-retry-race",
        &[
            ("FAKE_YTDLP_SCENARIO", "fail-network-then-ok"),
            ("FAKE_YTDLP_FAILS", "1000"),
        ],
    )
    .await;
    let mut config = h.config();
    config.retry_delay = instant_retry;
    config.max_concurrent = JOBS;
    let queue = h.start(config).await;
    let mut ids = Vec::new();
    for _ in 0..JOBS {
        ids.push(queue.enqueue(h.new_download(true)).await.unwrap().id);
    }
    h.sink
        .wait_until("one error per job", |log| {
            ids.iter().all(|id| log.count(id, S::Error) >= 1)
        })
        .await;

    queue.pause_all().await.unwrap();
    for id in &ids {
        h.sink.wait_settled(id).await;
    }
    h.assert_no_processes_soon().await;
    // Margin for processes started before the pause and not yet registered by the fake.
    tokio::time::sleep(Duration::from_millis(300)).await;
    let invocations = h.invocations();
    // Well beyond the retry wait (1 ms): a surviving timer would have restarted a job already.
    tokio::time::sleep(Duration::from_millis(500)).await;
    assert_eq!(
        h.invocations(),
        invocations,
        "downloads restarted after pause_all"
    );
    for id in &ids {
        let status = h.row(id).await.status;
        assert!(
            matches!(status, S::Error | S::Paused),
            "{id} in {status:?} after pause_all"
        );
        assert_eq!(h.sink.last_status(id), Some(status));
    }
    h.sink.assert_valid_sequences(&from_queued());
    queue.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn store_failure_on_final_write_still_emits_the_status() {
    let h = Harness::new("store-failure", SLOW_LONG).await;
    let queue = h.start(h.config()).await;
    let id = queue.enqueue(h.new_download(true)).await.unwrap().id;
    wait_progress(&h, &id).await;

    // From here on every store operation fails: progress and final state are not
    // written, but the `status` event still arrives with the intended state.
    h.store.close().await;
    queue.pause(&id).await.unwrap();
    h.sink.wait_status(&id, S::Paused).await;
    h.assert_no_processes();
    h.sink.assert_valid_sequences(&from_queued());
    queue.shutdown().await;
}

/// yt-dlp that writes one line, works for 150 ms and always fails with a network error.
const FAILING_LATE: &[(&str, &str)] = &[
    ("FAKE_YTDLP_SCENARIO", "fail-network-then-ok"),
    ("FAKE_YTDLP_FAILS", "1000000"),
    ("FAKE_YTDLP_FAIL_LINES", "1"),
    ("FAKE_YTDLP_STEP_MS", "150"),
];

/// Time between the first line and the `Error` event of a job that fails on its own (minimum of 3).
async fn calibrate_failure(h: &Harness, queue: &dv_queue::Queue) -> Duration {
    let mut calibrated = Duration::MAX;
    for _ in 0..3 {
        let id = queue.enqueue(h.new_download(true)).await.unwrap().id;
        h.sink.wait_status(&id, S::Error).await;
        let elapsed = status_at(h, &id, S::Error).duration_since(first_progress_at(h, &id));
        calibrated = calibrated.min(elapsed);
        queue.cancel(&id).await.unwrap();
    }
    calibrated
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn cancel_racing_natural_failure_always_ends_canceled() {
    const WIDE: u32 = 6;
    const FINE: u32 = 34;
    let h = Harness::new("cancel-fail-race", FAILING_LATE).await;
    let mut config = h.config();
    config.retry_delay = slow_retry;
    let queue = h.start(config).await;
    let calibrated = calibrate_failure(&h, &queue).await;

    let mut error_then_canceled = 0u32;
    for i in 0..WIDE + FINE {
        let id = queue.enqueue(h.new_download(true)).await.unwrap().id;
        wait_progress(&h, &id).await;
        common::sleep_precise(first_progress_at(&h, &id) + race_offset(i, WIDE, calibrated)).await;
        // Active (intent), failed a moment ago (in error, timer pending): always accepted.
        queue.cancel(&id).await.unwrap();
        h.sink.wait_status(&id, S::Canceled).await;
        h.wait_temp_removed(&id).await;
        let statuses = h.sink.statuses_of(&id);
        assert!(
            !statuses.contains(&S::Queued),
            "retry after cancel: {statuses:?}"
        );
        if statuses == [S::Downloading, S::Error, S::Canceled] {
            error_then_canceled += 1;
        }
    }
    // Beyond the automatic retry wait (400 ms): no job must go back to the queue.
    tokio::time::sleep(Duration::from_millis(TIMER_MS + 200)).await;
    h.sink.with(|log| {
        // Every failure here is retryable: a final `Error` would come from a job that was already
        // canceled, and the app would notify it.
        assert!(
            log.statuses
                .iter()
                .all(|e| e.status != S::Error || e.will_retry),
            "final error reported for a canceled download"
        );
        assert!(
            log.statuses.iter().all(|e| e.status != S::Queued),
            "an automatic retry started after a cancellation"
        );
    });
    assert_eq!(h.invocations(), u64::from(3 + WIDE + FINE));
    eprintln!(
        "cancel/failure race (Error calibrated at {calibrated:?}): {error_then_canceled} \
         Error→Canceled out of {}",
        WIDE + FINE
    );
    h.sink.assert_valid_sequences(&from_queued());
    queue.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn pause_racing_natural_failure_never_retries_automatically() {
    const WIDE: u32 = 6;
    const FINE: u32 = 34;
    let h = Harness::new("pause-fail-race", FAILING_LATE).await;
    let mut config = h.config();
    config.retry_delay = slow_retry;
    let queue = h.start(config).await;
    let calibrated = calibrate_failure(&h, &queue).await;

    let (mut paused, mut pending_pause, mut already_failed) = (0u32, 0u32, 0u32);
    for i in 0..WIDE + FINE {
        let id = queue.enqueue(h.new_download(true)).await.unwrap().id;
        wait_progress(&h, &id).await;
        common::sleep_precise(first_progress_at(&h, &id) + race_offset(i, WIDE, calibrated)).await;
        let accepted = match queue.pause(&id).await {
            Ok(()) => true,
            // Already in error: `Error` does not accept the pause (the automatic retry stays valid).
            Err(QueueError::InvalidTransition(_)) => false,
            Err(err) => panic!("pause: {err}"),
        };
        match (h.sink.wait_settled(&id).await, accepted) {
            (S::Paused, true) => paused += 1,
            (S::Error, true) => {
                // Failed on its own with the pause pending: stays in error, without retry.
                pending_pause += 1;
                // Beyond the automatic retry wait (400 ms).
                tokio::time::sleep(Duration::from_millis(TIMER_MS + 200)).await;
                assert_eq!(
                    h.sink.statuses_of(&id),
                    [S::Downloading, S::Error],
                    "automatic retry after a pause"
                );
            }
            (S::Error, false) => already_failed += 1,
            other => panic!("unexpected outcome: {other:?}"),
        }
        // End of the iteration: cancelled (also cancels a pending timer, if any).
        queue.cancel(&id).await.unwrap();
        h.sink.wait_status(&id, S::Canceled).await;
    }
    eprintln!(
        "pause/failure race (Error calibrated at {calibrated:?}): {paused} Paused, \
         {pending_pause} Error with pending pause, {already_failed} already in error"
    );
    assert!(
        paused >= 1 && already_failed >= 1,
        "the race does not cover both sides"
    );
    h.sink.assert_valid_sequences(&from_queued());
    queue.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn shutdown_aborts_jobs_that_do_not_stop_in_time() {
    let h = Harness::new("shutdown-abort", SLOW_LONG).await;
    let mut config = h.config();
    config.max_concurrent = 2;
    // No wait: tasks still alive are interrupted and `shutdown` writes `Paused`.
    config.shutdown_grace = Duration::ZERO;
    let queue = h.start(config).await;
    let first = queue.enqueue(h.new_download(true)).await.unwrap().id;
    let second = queue.enqueue(h.new_download(true)).await.unwrap().id;
    wait_progress(&h, &first).await;
    wait_progress(&h, &second).await;

    queue.shutdown().await;
    for id in [&first, &second] {
        assert_eq!(h.sink.last_status(id), Some(S::Paused));
        assert_eq!(h.row(id).await.status, S::Paused);
        assert!(
            h.temp_dir(id).exists(),
            "on pause the temporary folder stays"
        );
    }
    // Dropping the process in the interrupted task terminates its tree asynchronously.
    h.assert_no_processes_soon().await;
    h.sink.assert_valid_sequences(&from_queued());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn pause_all_and_shutdown_stop_a_job_in_analysis() {
    let h = Harness::new("analysis-all", &[("FAKE_YTDLP_ANALYZE_MS", "10000")]).await;
    let queue = h.start(h.config()).await;
    let id = queue.enqueue(h.new_download(false)).await.unwrap().id;
    h.sink.wait_status(&id, S::Analyzing).await;
    h.wait_process_started().await;

    queue.pause_all().await.unwrap();
    h.sink.wait_status(&id, S::Paused).await;
    h.assert_no_processes_soon().await;

    queue.resume(&id).await.unwrap();
    h.sink.wait_count(&id, S::Analyzing, 2).await;
    h.wait_process_started().await;
    queue.shutdown().await;
    assert_eq!(h.sink.last_status(&id), Some(S::Paused));
    assert_eq!(h.row(&id).await.status, S::Paused);
    h.assert_no_processes_soon().await;
    assert_eq!(h.invocations(), 0);
    h.sink.assert_valid_sequences(&from_queued());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn remove_of_a_failed_job_cancels_its_pending_retry() {
    let h = Harness::new(
        "remove-retry",
        &[
            ("FAKE_YTDLP_SCENARIO", "fail-network-then-ok"),
            ("FAKE_YTDLP_FAILS", "5"),
        ],
    )
    .await;
    let mut config = h.config();
    config.retry_delay = slow_retry;
    let queue = h.start(config).await;
    let id = queue.enqueue(h.new_download(true)).await.unwrap().id;
    h.sink.wait_status(&id, S::Error).await;

    queue.remove(&id, false).await.unwrap();
    // Beyond the timer expiry (400 ms): the row must not come back.
    tokio::time::sleep(Duration::from_millis(TIMER_MS + 300)).await;
    assert!(h.store.get_download(&id).await.unwrap().is_none());
    assert_eq!(h.sink.statuses_of(&id), [S::Downloading, S::Error]);
    assert_eq!(
        h.sink.with(|log| log.removed.clone()),
        std::slice::from_ref(&id)
    );
    assert_eq!(h.invocations(), 1);
    h.sink.assert_valid_sequences(&from_queued());
    queue.shutdown().await;
}

/// End-to-end with real yt-dlp, ffmpeg, ffprobe and deno and network: only with `DV_E2E=1`.
/// Download added without analysis (hence a real analysis), 360p video in MP4, ffprobe verification.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn e2e_real_download_through_the_queue() {
    if std::env::var_os("DV_E2E").is_none() {
        return;
    }
    let bin = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../binaries");
    let tool = |name: &str| bin.join(format!("{name}-x86_64-pc-windows-msvc.exe"));
    let h = Harness::new("e2e-real", &[]).await;
    let mut config = h.config();
    config.tools = AnalyzeTools {
        yt_dlp: tool("yt-dlp"),
        deno: Some(tool("deno")),
        ffmpeg: Some(bin.join("ffmpeg").join("ffmpeg.exe")),
        proxy: None,
        cookies_dir: None,
        temp_dir: None,
    };
    config.ffprobe = Some(bin.join("ffmpeg").join("ffprobe.exe"));
    let queue = h.start(config).await;

    let mut new = h.new_download(false);
    new.url = std::env::var("DV_E2E_URL")
        .unwrap_or_else(|_| "https://www.youtube.com/watch?v=jNQXAC9IVRw".to_owned());
    new.request = FormatRequest::Video {
        max_height: Some(360),
        max_fps: None,
        codec: dv_core::CodecPreference::Any,
        hdr: false,
        container: Container::Mp4,
    };
    let id = queue.enqueue(new).await.unwrap().id;
    h.sink.wait_status(&id, S::Done).await;

    let row = h.row(&id).await;
    let path = std::path::PathBuf::from(row.output_path.expect("final path"));
    eprintln!("downloaded: {} ({:?})", path.display(), row.title);
    assert!(path.is_file());
    assert!(row.title.is_some(), "analysis metadata saved");
    assert_eq!(
        h.sink.statuses_of(&id),
        [S::Analyzing, S::Downloading, S::Postprocessing, S::Done]
    );
    h.sink.assert_valid_sequences(&from_queued());
    queue.shutdown().await;
}

/// Real-world acceptance test with real yt-dlp and network (only with `DV_E2E=1`): the first 50 items of a
/// real list, audio-only M4A, 3 downloads in parallel, all in the playlist's subfolder
/// with the index in the file name. URL: `DV_E2E_PLAYLIST` (default: Blender Studio's Shorts).
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn e2e_real_playlist_through_the_queue() {
    const COUNT: usize = 50;
    if std::env::var_os("DV_E2E").is_none() {
        return;
    }
    let bin = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../binaries");
    let tool = |name: &str| bin.join(format!("{name}-x86_64-pc-windows-msvc.exe"));
    let tools = AnalyzeTools {
        yt_dlp: tool("yt-dlp"),
        deno: Some(tool("deno")),
        ffmpeg: Some(bin.join("ffmpeg").join("ffmpeg.exe")),
        proxy: None,
        cookies_dir: None,
        temp_dir: None,
    };
    let url = std::env::var("DV_E2E_PLAYLIST")
        .unwrap_or_else(|_| "https://www.youtube.com/@blenderstudio/shorts".to_owned());
    let analysis = dv_extractor::analyze::analyze(&url, &tools).await.unwrap();
    let dv_core::AnalyzeResult::Playlist(playlist) = analysis.result else {
        panic!("a playlist was expected");
    };
    assert!(
        playlist.entries.len() >= COUNT,
        "items: {}",
        playlist.entries.len()
    );

    let h = Harness::new("e2e-playlist", &[]).await;
    let mut config = h.config();
    config.tools = tools;
    config.ffprobe = Some(bin.join("ffmpeg").join("ffprobe.exe"));
    config.max_concurrent = 3;
    let queue = h.start(config).await;

    let count = u32::try_from(COUNT).unwrap();
    let news: Vec<_> = playlist.entries[..COUNT]
        .iter()
        .map(|entry| {
            let mut new = h.new_download(false);
            new.url = entry.url.clone();
            new.title = entry.title.clone();
            new.request = FormatRequest::Audio {
                container: Container::M4a,
                bitrate_k: None,
            };
            new.playlist = Some(dv_core::PlaylistRef {
                title: playlist.title.clone(),
                index: entry.index,
                count,
            });
            new
        })
        .collect();
    let started = Instant::now();
    let rows = queue.enqueue_many(news).await.unwrap();
    let mut failed = Vec::new();
    for row in &rows {
        if h.sink.wait_settled(&row.id).await != S::Done {
            failed.push((row.title.clone(), h.row(&row.id).await.error));
        }
    }
    // Maximum concurrency reconstructed from the sequence of states (real yt-dlp does not record it).
    let max_running = h.sink.with(|log| {
        let mut running = std::collections::HashSet::new();
        let mut max = 0;
        for event in &log.statuses {
            if event.status.is_running() {
                running.insert(event.id.clone());
            } else {
                running.remove(&event.id);
            }
            max = max.max(running.len());
        }
        max
    });
    eprintln!(
        "{COUNT} items in {:?}, at most {max_running} in parallel",
        started.elapsed()
    );
    assert!(failed.is_empty(), "failed: {failed:#?}");
    assert!(max_running <= 3, "in parallel: {max_running}");
    assert!(max_running > 1, "no download in parallel");

    let folder = h.output.join(dv_core::safe_dir_name(&playlist.title));
    let files: Vec<_> = std::fs::read_dir(&folder)
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    assert_eq!(
        files.len(),
        COUNT,
        "files in {}: {files:?}",
        folder.display()
    );
    assert!(files.iter().all(|f| {
        Path::new(f)
            .extension()
            .is_some_and(|e| e.eq_ignore_ascii_case("m4a"))
    }));
    assert!(files.iter().any(|f| f.starts_with("01 - ")), "{files:?}");
    h.sink.assert_valid_sequences(&from_queued());
    queue.shutdown().await;
}
