//! Checks that read the log records: SQL statements of the commands on the whole queue, and what
//! of yt-dlp's output reaches the log.

#![allow(clippy::unwrap_used, reason = "test")]

mod common;

use std::sync::Mutex;

use common::{Harness, from_queued};
use dv_core::{DownloadFilter, DownloadStatus};

use DownloadStatus as S;

/// Level, target and message of every record.
static RECORDS: Mutex<Vec<(log::Level, String, String)>> = Mutex::new(Vec::new());
/// The logger is one per process: the tests of this file run one at a time.
static TURN: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

struct Collector;

impl log::Log for Collector {
    fn enabled(&self, _: &log::Metadata) -> bool {
        true
    }

    fn log(&self, record: &log::Record) {
        RECORDS.lock().unwrap().push((
            record.level(),
            record.target().to_owned(),
            record.args().to_string(),
        ));
    }

    fn flush(&self) {}
}

async fn collect() -> tokio::sync::MutexGuard<'static, ()> {
    let turn = TURN.lock().await;
    // Already set by another test of the same process: it is the same logger.
    let _ = log::set_logger(&Collector);
    log::set_max_level(log::LevelFilter::Debug);
    RECORDS.lock().unwrap().clear();
    turn
}

/// SQL statements run since the last call.
fn statements() -> usize {
    let records = std::mem::take(&mut *RECORDS.lock().unwrap());
    records
        .iter()
        .filter(|(_, target, _)| target.starts_with("sqlx"))
        .count()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn commands_on_the_whole_queue_take_a_fixed_number_of_statements() {
    const ROWS: usize = 450;
    let _turn = collect().await;
    let h = Harness::new("bulk", &[]).await;
    let mut config = h.config();
    config.max_concurrent = 0;
    let queue = h.start(config).await;
    let news = (0..ROWS).map(|_| h.new_download(true)).collect();
    let rows = queue.enqueue_many(news).await.unwrap();
    let last = rows.last().unwrap().id.clone();
    assert!(statements() > ROWS, "the statements are counted");

    queue.pause_all().await.unwrap();
    h.sink.wait_status(&last, S::Paused).await;
    let pause = statements();
    queue.resume_all().await.unwrap();
    h.sink.wait_status(&last, S::Queued).await;
    let resume = statements();

    assert!(
        (1..=3).contains(&pause) && (1..=3).contains(&resume),
        "{pause} statements to pause, {resume} to resume {ROWS} downloads"
    );
    h.sink.assert_valid_sequences(&from_queued());
    let page = h
        .store
        .list_downloads(DownloadFilter::All, None, 500)
        .await
        .unwrap();
    assert!(page.items.iter().all(|row| row.status == S::Queued));
    queue.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn addresses_printed_by_yt_dlp_are_not_logged_whole() {
    let _turn = collect().await;
    let h = Harness::new(
        "log-redaction",
        &[(
            "FAKE_YTDLP_STDERR",
            "WARNING: [generic] retrying https://user:hunter2@cdn.example/v/a.mp4?token=SECRET now",
        )],
    )
    .await;
    let queue = h.start(h.config()).await;
    let id = queue.enqueue(h.new_download(true)).await.unwrap().id;
    h.sink.wait_status(&id, S::Done).await;
    queue.shutdown().await;

    let records = std::mem::take(&mut *RECORDS.lock().unwrap());
    let line = records
        .iter()
        .map(|(_, _, text)| text)
        .find(|text| text.contains("[generic] retrying"))
        .expect("the line is in the log");
    assert!(line.contains("https://cdn.example/"), "{line}");
    assert!(line.ends_with(" now"), "{line}");
    for (_, target, text) in &records {
        assert!(
            !text.contains("SECRET") && !text.contains("hunter2"),
            "{target}: {text}"
        );
    }
}

/// ffmpeg and ffprobe are not in git (`scripts/fetch-sidecars.ps1`): without them this checks
/// nothing.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn video_without_sound_is_logged_as_a_warning() {
    let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../binaries/ffmpeg");
    let (ffmpeg, ffprobe) = (dir.join("ffmpeg.exe"), dir.join("ffprobe.exe"));
    if !ffmpeg.is_file() || !ffprobe.is_file() {
        return;
    }
    let _turn = collect().await;
    let h = Harness::new("no-sound", &[]).await;
    let clip = h.root.join("clip.mp4");
    common::make_silent_clip(&ffmpeg, &clip);
    h.set_fake(&[("FAKE_YTDLP_CONTENT", &clip.display().to_string())]);
    let mut config = h.config();
    config.ffprobe = Some(ffprobe);
    let queue = h.start(config).await;
    let id = queue.enqueue(h.new_download(true)).await.unwrap().id;
    h.sink.wait_status(&id, S::Done).await;
    queue.shutdown().await;

    let records = std::mem::take(&mut *RECORDS.lock().unwrap());
    let (level, _, text) = records
        .iter()
        .find(|(_, _, text)| text.contains("no sound"))
        .expect("logged");
    assert_eq!(*level, log::Level::Warn);
    assert!(text.contains(&id.0), "{text}");
}
