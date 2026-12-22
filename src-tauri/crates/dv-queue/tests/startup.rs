//! What the queue does when it starts and stops: resuming the downloads interrupted by a normal
//! exit, the temporary folder of yt-dlp, leftover folders.

#![allow(clippy::unwrap_used, reason = "test")]

mod common;

use std::path::{Path, PathBuf};
use std::time::Duration;

use common::{Harness, from_queued};
use dv_core::{DownloadId, DownloadStatus, ErrorCode};
use tokio::time::Instant;

use DownloadStatus as S;

const SLOW_LONG: &[(&str, &str)] = &[
    ("FAKE_YTDLP_SCENARIO", "slow"),
    ("FAKE_YTDLP_STEPS", "200"),
    ("FAKE_YTDLP_STEP_MS", "25"),
];

async fn wait_progress(h: &Harness, id: &DownloadId) {
    h.sink
        .wait_until(&format!("progress of {id}"), |log| {
            log.progress.iter().any(|(_, p)| &p.id == id)
        })
        .await;
}

/// Restart that starts no job, to read the states it left.
async fn restart(h: &Harness, resume_on_start: bool) -> dv_queue::Queue {
    let mut config = h.config();
    config.resume_on_start = resume_on_start;
    config.max_concurrent = 0;
    h.start(config).await
}

/// Exit with two running downloads and one that the user pauses at the last moment.
async fn quit_while_running(h: &Harness, grace: Duration) -> (Vec<DownloadId>, DownloadId) {
    let mut config = h.config();
    config.max_concurrent = 3;
    config.shutdown_grace = grace;
    let queue = h.start(config).await;
    let mut ids = Vec::new();
    for _ in 0..3 {
        ids.push(queue.enqueue(h.new_download(true)).await.unwrap().id);
    }
    for id in &ids {
        wait_progress(h, id).await;
    }
    let by_user = ids.pop().unwrap();
    // Not awaited to the end: the job is still stopping when the app exits.
    queue.pause(&by_user).await.unwrap();
    queue.shutdown().await;
    for id in ids.iter().chain([&by_user]) {
        assert_eq!(h.row(id).await.status, S::Paused);
    }
    h.assert_no_processes_soon().await;
    (ids, by_user)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn clean_exit_resumes_at_startup_only_what_it_interrupted() {
    for (name, grace) in [
        ("exit-resume", Duration::from_secs(5)),
        // Tasks interrupted by `shutdown` itself.
        ("exit-resume-abort", Duration::ZERO),
    ] {
        let h = Harness::new(name, SLOW_LONG).await;
        let (interrupted, by_user) = quit_while_running(&h, grace).await;

        let queue = restart(&h, true).await;
        for id in &interrupted {
            let row = h.row(id).await;
            assert_eq!(row.status, S::Queued, "{name}");
            assert_eq!((row.speed_bps, row.eta_s), (None, None));
        }
        assert_eq!(h.row(&by_user).await.status, S::Paused, "{name}");

        h.set_fake(&[("FAKE_YTDLP_SCENARIO", "ok")]);
        queue.set_max_concurrent(2).await;
        for id in &interrupted {
            h.sink.wait_status(id, S::Done).await;
        }
        assert_eq!(h.row(&by_user).await.status, S::Paused);
        queue.shutdown().await;
    }
}

/// The list of interrupted downloads is valid for one start only.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn interrupted_downloads_are_forgotten_after_one_start() {
    let h = Harness::new("exit-once", SLOW_LONG).await;
    let (interrupted, _) = quit_while_running(&h, Duration::from_secs(5)).await;

    // Setting off: they stay paused.
    restart(&h, false).await.shutdown().await;
    for id in &interrupted {
        assert_eq!(h.row(id).await.status, S::Paused);
    }
    // Turned on later: by now they are ordinary paused downloads.
    restart(&h, true).await.shutdown().await;
    for id in &interrupted {
        assert_eq!(h.row(id).await.status, S::Paused);
    }
}

/// Exit while two failed downloads wait for their automatic retry.
async fn quit_while_waiting_to_retry(h: &Harness) -> Vec<DownloadId> {
    let mut config = h.config();
    config.retry_delay = |_, _| Some(Duration::from_secs(600));
    let queue = h.start(config).await;
    let mut ids = Vec::new();
    for _ in 0..2 {
        let id = queue.enqueue(h.new_download(true)).await.unwrap().id;
        h.sink.wait_status(&id, S::Error).await;
        ids.push(id);
    }
    queue.shutdown().await;
    assert!(h.sink.with(|log| log.given_up.is_empty()));
    ids.sort_unstable();
    ids
}

const FAIL_THEN_OK: &[(&str, &str)] = &[
    ("FAKE_YTDLP_SCENARIO", "fail-network-then-ok"),
    ("FAKE_YTDLP_FAILS", "2"),
];

/// The retry was announced: closing the app must not turn it into a final error.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn retries_pending_at_exit_happen_after_the_restart() {
    let h = Harness::new("exit-retry", FAIL_THEN_OK).await;
    let ids = quit_while_waiting_to_retry(&h).await;
    let queue = restart(&h, true).await;
    for id in &ids {
        let row = h.row(id).await;
        assert_eq!((row.status, row.error), (S::Queued, None));
        // Still the same series of attempts.
        assert_eq!((row.attempts, row.finished_at), (1, None));
    }
    queue.set_max_concurrent(2).await;
    for id in &ids {
        h.sink.wait_status(id, S::Done).await;
    }
    queue.shutdown().await;
    assert!(h.sink.with(|log| log.given_up.is_empty()));
}

/// Without the resume at startup the errors are final: reported once, all together.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn retries_pending_at_exit_are_reported_if_not_resumed() {
    let h = Harness::new("exit-given-up", FAIL_THEN_OK).await;
    let ids = quit_while_waiting_to_retry(&h).await;
    for resume_on_start in [false, false, true] {
        restart(&h, resume_on_start).await.shutdown().await;
        for id in &ids {
            assert_eq!(h.row(id).await.status, S::Error);
        }
    }
    let expected: Vec<_> = ids
        .iter()
        .map(|id| (id.clone(), ErrorCode::Network))
        .collect();
    assert_eq!(h.sink.with(|log| log.given_up.clone()), [expected]);
}

/// `(kind, TEMP existed, TEMP, TMP)` of each invocation of the fake yt-dlp.
fn temps(h: &Harness) -> Vec<(String, bool, PathBuf, PathBuf)> {
    std::fs::read_to_string(h.state.join("temps"))
        .unwrap()
        .lines()
        .map(|line| {
            let fields: Vec<&str> = line.split('\t').collect();
            (
                fields[0].to_owned(),
                fields[1] == "true",
                PathBuf::from(fields[2]),
                PathBuf::from(fields[3]),
            )
        })
        .collect()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn yt_dlp_gets_a_temporary_folder_of_the_app() {
    let h = Harness::new("runtime", &[]).await;
    let queue = h.start(h.config()).await;
    let id = queue.enqueue(h.new_download(false)).await.unwrap().id;
    h.sink.wait_status(&id, S::Done).await;

    let runtime = h.temp_root.join("runtime");
    assert_eq!(
        temps(&h),
        ["analyze", "download"].map(|kind| (
            kind.to_owned(),
            true,
            runtime.clone(),
            runtime.clone()
        ))
    );
    h.sink.assert_valid_sequences(&from_queued());
    queue.shutdown().await;
}

async fn wait_gone(path: &Path) {
    let deadline = Instant::now() + common::WAIT;
    while path.exists() {
        assert!(Instant::now() < deadline, "{} not deleted", path.display());
        // Condition polling interval.
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
}

fn folder_with_file(dir: &Path) -> PathBuf {
    std::fs::create_dir_all(dir).unwrap();
    std::fs::write(dir.join("file.part"), b"x").unwrap();
    dir.to_owned()
}

/// A killed yt-dlp does not delete the folder it unpacked itself into.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn leftovers_of_killed_yt_dlp_are_removed_at_startup() {
    let h = Harness::new("runtime-sweep", &[]).await;
    let runtime = h.temp_root.join("runtime");
    let unpacked = folder_with_file(&runtime.join("_MEI0000ab12"));
    folder_with_file(&unpacked.join("lib"));
    let outside = folder_with_file(&h.root.join("outside"));
    #[cfg(windows)]
    common::junction(&runtime.join("_MEI0000cd34"), &outside);

    let queue = h.start(h.config()).await;
    wait_gone(&unpacked).await;
    // The queue stays usable while (and after) it cleans up.
    let id = queue.enqueue(h.new_download(true)).await.unwrap().id;
    h.sink.wait_status(&id, S::Done).await;
    assert!(outside.join("file.part").exists(), "junction followed");
    queue.shutdown().await;
}

/// Killed while the app runs: the folders go without waiting for the next start, but not the one
/// that a running yt-dlp uses.
#[cfg(windows)]
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn leftovers_of_killed_yt_dlp_are_removed_while_running() {
    let h = Harness::new("runtime-periodic", &[]).await;
    let mut config = h.config();
    config.sweep_interval = Duration::from_millis(50);
    let queue = h.start(config).await;
    let runtime = h.temp_root.join("runtime");
    let in_use = folder_with_file(&runtime.join("_MEI0000ab12"));
    let library = std::fs::File::open(in_use.join("file.part")).unwrap();
    let outside = folder_with_file(&h.root.join("outside"));
    common::junction(&runtime.join("_MEI0000cd34"), &outside);
    for name in ["_MEI0000ef56", "_MEI0000ef57"] {
        wait_gone(&folder_with_file(&runtime.join(name))).await;
    }
    assert!(in_use.join("file.part").exists(), "folder in use touched");
    drop(library);
    wait_gone(&in_use).await;
    assert!(outside.join("file.part").exists(), "junction followed");
    queue.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn orphaned_job_folders_are_removed_at_startup() {
    const NO_ROW: &str = "01900000-0000-7000-8000-00000000000a";
    const JUNCTION: &str = "01900000-0000-7000-8000-00000000000b";
    let h = Harness::new("orphans", &[]).await;
    let mut kept = Vec::new();
    let mut orphans = vec![folder_with_file(&h.temp_root.join(NO_ROW))];
    for (status, orphan) in [
        (S::Done, true),
        (S::Canceled, true),
        (S::Paused, false),
        (S::Error, false),
        (S::Queued, false),
        (S::Downloading, false),
    ] {
        let id = h
            .store
            .insert_download(&h.new_download(true), 1)
            .await
            .unwrap()
            .id;
        h.store.set_status(&id, status, None, 2).await.unwrap();
        let dir = folder_with_file(&h.temp_dir(&id));
        if orphan {
            orphans.push(dir);
        } else {
            kept.push(dir);
        }
    }
    // Not job folders.
    kept.push(folder_with_file(&h.temp_root.join("notes")));
    kept.push(folder_with_file(&h.temp_root.join(&NO_ROW[1..])));
    let file = h.temp_root.join("01900000-0000-7000-8000-00000000000c");
    std::fs::write(&file, b"x").unwrap();
    // Links out of the folder, both as an orphan and inside one.
    let outside = folder_with_file(&h.root.join("outside"));
    #[cfg(windows)]
    {
        common::junction(&h.temp_root.join(JUNCTION), &outside);
        common::junction(&orphans[0].join("link"), &outside);
    }

    let mut config = h.config();
    config.max_concurrent = 0;
    let queue = h.start(config).await;
    for dir in &orphans {
        wait_gone(dir).await;
    }
    for dir in &kept {
        assert!(dir.join("file.part").exists(), "{} deleted", dir.display());
    }
    assert!(file.exists());
    assert!(outside.join("file.part").exists(), "junction followed");
    #[cfg(windows)]
    assert!(h.temp_root.join(JUNCTION).join("file.part").exists());
    queue.shutdown().await;
}
