//! Support for the integration tests: fake yt-dlp configured per test, in-memory store,
//! `EventSink` that records everything, and validation of state sequences.

#![allow(
    dead_code,
    reason = "each test file uses only part of the shared support"
)]

use std::collections::HashMap;
use std::fmt::Write as _;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use dv_core::state::{DownloadEvent, transition};
use dv_core::{
    Container, DownloadId, DownloadNotice, DownloadProgress, DownloadRow, DownloadStatus,
    ErrorCode, FormatRequest, NewDownload, UserError,
};
use dv_extractor::analyze::AnalyzeTools;
use dv_queue::{EventSink, Queue, QueueConfig};
use dv_store::Store;
use tokio::sync::Notify;
use tokio::time::Instant;

/// Maximum wait for a condition: generous, because tests run in parallel.
pub const WAIT: Duration = Duration::from_secs(20);

/// Valid URL for `download_args`; the fake yt-dlp does not use it.
pub const URL: &str = "https://example.com/watch?v=fake0001";

// ---------------------------------------------------------------------------------------------
// Event recording

#[derive(Debug, Clone)]
pub struct StatusEvent {
    pub at: Instant,
    pub id: DownloadId,
    pub status: DownloadStatus,
    pub error: Option<UserError>,
    pub notice: Option<DownloadNotice>,
    /// An already scheduled automatic retry follows.
    pub will_retry: bool,
}

#[derive(Debug, Default)]
pub struct Log {
    pub statuses: Vec<StatusEvent>,
    pub progress: Vec<(Instant, DownloadProgress)>,
    pub added: Vec<DownloadId>,
    pub removed: Vec<DownloadId>,
    /// Errors that became final because their automatic retry was cancelled.
    /// One entry per call.
    pub given_up: Vec<Vec<(DownloadId, ErrorCode)>>,
}

impl Log {
    pub fn statuses_of(&self, id: &DownloadId) -> Vec<DownloadStatus> {
        self.statuses
            .iter()
            .filter(|e| &e.id == id)
            .map(|e| e.status)
            .collect()
    }

    pub fn last_status(&self, id: &DownloadId) -> Option<DownloadStatus> {
        self.statuses
            .iter()
            .rev()
            .find(|e| &e.id == id)
            .map(|e| e.status)
    }

    pub fn count(&self, id: &DownloadId, status: DownloadStatus) -> usize {
        self.statuses
            .iter()
            .filter(|e| &e.id == id && e.status == status)
            .count()
    }

    /// Jobs currently active according to the events.
    pub fn running(&self) -> usize {
        let mut last: HashMap<&DownloadId, DownloadStatus> = HashMap::new();
        for event in &self.statuses {
            last.insert(&event.id, event.status);
        }
        last.values().filter(|s| s.is_running()).count()
    }
}

#[derive(Debug, Default)]
pub struct Recorder {
    log: Mutex<Log>,
    changed: Notify,
}

impl Recorder {
    fn push(&self, f: impl FnOnce(&mut Log)) {
        f(&mut self.log.lock().expect("log lock"));
        self.changed.notify_waiters();
    }

    pub fn with<T>(&self, f: impl FnOnce(&Log) -> T) -> T {
        f(&self.log.lock().expect("log lock"))
    }

    pub fn last_status(&self, id: &DownloadId) -> Option<DownloadStatus> {
        self.with(|log| log.last_status(id))
    }

    pub fn statuses_of(&self, id: &DownloadId) -> Vec<DownloadStatus> {
        self.with(|log| log.statuses_of(id))
    }

    /// Waits until `pred` is true on the log; fails after [`WAIT`].
    pub async fn wait_until(&self, what: &str, pred: impl Fn(&Log) -> bool) {
        let deadline = Instant::now() + WAIT;
        loop {
            let notified = self.changed.notified();
            tokio::pin!(notified);
            notified.as_mut().enable();
            if self.with(&pred) {
                return;
            }
            if tokio::time::timeout_at(deadline, notified).await.is_err() {
                let dump = self.with(|log| format!("{:#?}", log.statuses));
                panic!("timeout waiting for: {what}\nstates: {dump}");
            }
        }
    }

    /// Waits until the job's last state is `status`.
    pub async fn wait_status(&self, id: &DownloadId, status: DownloadStatus) {
        self.wait_until(&format!("{id} in {status:?}"), |log| {
            log.last_status(id) == Some(status)
        })
        .await;
    }

    /// Waits until the job reaches a stable state (neither queued nor active).
    pub async fn wait_settled(&self, id: &DownloadId) -> DownloadStatus {
        self.wait_until(&format!("{id} stopped"), |log| {
            log.last_status(id)
                .is_some_and(|s| !s.is_running() && s != DownloadStatus::Queued)
        })
        .await;
        self.last_status(id).expect("state present")
    }

    /// Waits for the `n`-th `status` event of the job.
    pub async fn wait_count(&self, id: &DownloadId, status: DownloadStatus, n: usize) {
        self.wait_until(&format!("{n} times {id} in {status:?}"), |log| {
            log.count(id, status) >= n
        })
        .await;
    }

    /// Checks that each job's sequence is allowed by `transition` starting from
    /// `Queued` (or from the state given in `initial`).
    pub fn assert_valid_sequences(&self, initial: &HashMap<DownloadId, DownloadStatus>) {
        self.with(|log| {
            let mut ids: Vec<&DownloadId> = log.statuses.iter().map(|e| &e.id).collect();
            ids.sort();
            ids.dedup();
            for id in ids {
                let sequence = log.statuses_of(id);
                let mut current = initial.get(id).copied().unwrap_or(DownloadStatus::Queued);
                for (index, next) in sequence.iter().enumerate() {
                    let allowed = DownloadEvent::ALL
                        .iter()
                        .any(|event| transition(current, *event) == Ok(*next));
                    assert!(
                        allowed,
                        "invalid sequence for {id}: {current:?} -> {next:?} (step {index}) \
                         in {sequence:?}"
                    );
                    current = *next;
                }
            }
        });
    }
}

impl EventSink for Recorder {
    fn added(&self, row: &DownloadRow) {
        let id = row.id.clone();
        self.push(|log| log.added.push(id));
    }

    fn removed(&self, id: &DownloadId) {
        let id = id.clone();
        self.push(|log| log.removed.push(id));
    }

    fn status(
        &self,
        id: &DownloadId,
        status: DownloadStatus,
        error: Option<&UserError>,
        notice: Option<DownloadNotice>,
        will_retry: bool,
    ) {
        let event = StatusEvent {
            at: Instant::now(),
            id: id.clone(),
            status,
            error: error.cloned(),
            notice,
            will_retry,
        };
        self.push(|log| log.statuses.push(event));
    }

    fn given_up(&self, failed: &[(DownloadId, UserError)]) {
        let entry = failed.iter().map(|(id, e)| (id.clone(), e.code)).collect();
        self.push(|log| log.given_up.push(entry));
    }

    fn progress(&self, progress: &DownloadProgress) {
        let progress = progress.clone();
        self.push(|log| log.progress.push((Instant::now(), progress)));
    }
}

// ---------------------------------------------------------------------------------------------
// Fake yt-dlp and test folders

/// Folders, fake yt-dlp and store of a test.
pub struct Harness {
    pub root: PathBuf,
    pub fake: PathBuf,
    pub state: PathBuf,
    pub output: PathBuf,
    pub temp_root: PathBuf,
    pub store: Store,
    pub sink: Arc<Recorder>,
}

static NEXT: AtomicU64 = AtomicU64::new(0);

impl Harness {
    /// New folder under `CARGO_TARGET_TMPDIR`, with a copy of the fake yt-dlp and its
    /// configuration file (`fake-ytdlp.env`).
    pub async fn new(name: &str, fake: &[(&str, &str)]) -> Self {
        let root = Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!(
            "dv-queue-{name}-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::SeqCst)
        ));
        let _ = std::fs::remove_dir_all(&root);
        let bin = root.join("bin");
        std::fs::create_dir_all(&bin).expect("bin folder");
        let source = Path::new(env!("CARGO_BIN_EXE_fake-ytdlp"));
        let fake_path = bin.join(source.file_name().expect("binary name"));
        if std::fs::hard_link(source, &fake_path).is_err() {
            std::fs::copy(source, &fake_path).expect("copy of the fake yt-dlp");
        }
        let harness = Self {
            state: root.join("state"),
            output: root.join("out"),
            temp_root: root.join("tmp"),
            fake: fake_path,
            root,
            store: Store::open_in_memory().await.expect("in-memory store"),
            sink: Arc::new(Recorder::default()),
        };
        std::fs::create_dir_all(&harness.state).expect("state folder");
        harness.set_fake(fake);
        harness
    }

    /// Rewrites the fake yt-dlp configuration (applies from the next invocation).
    pub fn set_fake(&self, vars: &[(&str, &str)]) {
        let mut text = String::new();
        let _ = writeln!(text, "FAKE_YTDLP_STATE_DIR={}", self.state.display());
        for (key, value) in vars {
            let _ = writeln!(text, "{key}={value}");
        }
        std::fs::write(self.fake.with_file_name("fake-ytdlp.env"), text)
            .expect("fake yt-dlp configuration");
    }

    /// A batch file in place of ffprobe, which ignores the file and does what `body` says.
    /// Called again, it changes the answer.
    pub fn fake_ffprobe(&self, body: &str) -> PathBuf {
        let path = self.root.join("ffprobe.cmd");
        std::fs::write(&path, format!("@echo off\r\n{body}\r\n")).expect("fake ffprobe");
        path
    }

    pub fn config(&self) -> QueueConfig {
        let mut config = QueueConfig::new(
            &self.temp_root,
            AnalyzeTools {
                yt_dlp: self.fake.clone(),
                deno: None,
                ffmpeg: None,
                proxy: None,
                cookies_dir: None,
                temp_dir: None,
            },
        );
        config.retry_delay = no_retry;
        config.progress_interval = Duration::from_millis(50);
        config.store_progress_interval = Duration::from_millis(200);
        config
    }

    pub async fn start(&self, config: QueueConfig) -> Queue {
        Queue::start(self.store.clone(), config, self.sink.clone())
            .await
            .expect("queue start")
    }

    /// New download, already analyzed (`title` present) or to be analyzed.
    pub fn new_download(&self, analyzed: bool) -> NewDownload {
        NewDownload {
            media_url: None,
            url: URL.to_owned(),
            extractor: analyzed.then(|| "youtube".to_owned()),
            media_id: analyzed.then(|| "fake0001".to_owned()),
            title: analyzed.then(|| "Fake Video".to_owned()),
            uploader: None,
            duration_s: None,
            thumbnail_url: None,
            request: FormatRequest::Video {
                max_height: Some(1080),
                max_fps: None,
                codec: dv_core::CodecPreference::Any,
                hdr: false,
                container: Container::Mp4,
            },
            quality_label: Some("1080p".to_owned()),
            output_dir: self.output.display().to_string(),
            priority: 0,
            subtitles: None,
            playlist: None,
        }
    }

    pub async fn row(&self, id: &DownloadId) -> DownloadRow {
        self.store
            .get_download(id)
            .await
            .expect("read from the store")
            .expect("download present")
    }

    pub fn temp_dir(&self, id: &DownloadId) -> PathBuf {
        self.temp_root.join(&id.0)
    }

    fn counter(&self, name: &str) -> u64 {
        std::fs::read_to_string(self.state.join(name))
            .ok()
            .and_then(|text| text.trim().parse().ok())
            .unwrap_or(0)
    }

    /// Downloads started by the fake yt-dlp.
    pub fn invocations(&self) -> u64 {
        self.counter("invocations")
    }

    /// Analyses started by the fake yt-dlp.
    pub fn analyses(&self) -> u64 {
        self.counter("analyses")
    }

    /// Downloads that finished on their own successfully (marker written by the fake after `DVFILE`).
    pub fn completed(&self) -> usize {
        std::fs::read_to_string(self.state.join("completed"))
            .map(|text| text.lines().count())
            .unwrap_or(0)
    }

    /// Maximum number of concurrent instances recorded by the fake yt-dlp.
    pub fn max_concurrent(&self) -> u64 {
        self.counter("max_concurrent")
    }

    /// PIDs of the instances still alive (see the fake yt-dlp documentation).
    pub fn live_processes(&self) -> Vec<String> {
        let Ok(entries) = std::fs::read_dir(self.state.join("running")) else {
            return Vec::new();
        };
        entries
            .flatten()
            .filter(|entry| is_alive(&entry.path()))
            .map(|entry| entry.file_name().to_string_lossy().into_owned())
            .collect()
    }

    /// No process must stay alive.
    ///
    /// When the process is terminated by dropping the future (analysis interrupted, `abort` in
    /// `shutdown`) `TerminateJobObject` is asynchronous: termination is started but may
    /// complete a moment later. So this waits up to `WAIT`, checking every 20 ms.
    pub async fn assert_no_processes_soon(&self) {
        let deadline = Instant::now() + WAIT;
        loop {
            let live = self.live_processes();
            if live.is_empty() {
                return;
            }
            assert!(
                Instant::now() < deadline,
                "processes still alive after {WAIT:?}: {live:?}"
            );
            // Condition polling interval, not a wait to "let the test pass".
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    }

    /// No process alive, right now: when the final state arrives after the process `wait`
    /// (download terminated by us) the process has already exited.
    pub fn assert_no_processes(&self) {
        let live = self.live_processes();
        assert!(live.is_empty(), "processes still alive: {live:?}");
    }

    /// The job's temporary folder disappears: the queue deletes it after writing the final
    /// state (`Done`/`Canceled`), so it may disappear a moment after the event.
    pub async fn wait_temp_removed(&self, id: &DownloadId) {
        let deadline = Instant::now() + WAIT;
        while self.temp_dir(id).exists() {
            assert!(
                Instant::now() < deadline,
                "temporary folder of {id} left behind"
            );
            // Condition polling interval.
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    }

    /// Like [`Self::new_download`], with its own destination folder.
    pub fn new_download_in(&self, analyzed: bool, dir: &Path) -> NewDownload {
        NewDownload {
            output_dir: dir.display().to_string(),
            ..self.new_download(analyzed)
        }
    }

    /// Waits until the fake yt-dlp has at least one live instance.
    pub async fn wait_process_started(&self) {
        let deadline = Instant::now() + WAIT;
        while self.live_processes().is_empty() {
            assert!(Instant::now() < deadline, "no process started");
            // Condition polling interval.
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    }
}

impl Drop for Harness {
    fn drop(&mut self) {
        // Courtesy cleanup: if it fails (files still open on Windows) it stays in target/.
        let _ = std::fs::remove_dir_all(&self.root);
    }
}

#[cfg(windows)]
fn is_alive(path: &Path) -> bool {
    // The fake yt-dlp keeps the file open without `FILE_SHARE_DELETE`: if deletion
    // succeeds the process is dead.
    std::fs::remove_file(path).is_err()
}

#[cfg(not(windows))]
fn is_alive(path: &Path) -> bool {
    path.file_name()
        .is_some_and(|pid| Path::new("/proc").join(pid).exists())
}

// ---------------------------------------------------------------------------------------------
// Retry policies for tests

pub fn no_retry(_code: ErrorCode, _attempts: u32) -> Option<Duration> {
    None
}

/// Same policy as `auto_retry_delay` (transient errors, at most 3), with short waits.
pub fn fast_retry(code: ErrorCode, attempts: u32) -> Option<Duration> {
    dv_core::state::auto_retry_delay(code, attempts).map(|_| Duration::from_millis(20))
}

/// Precise wait until `until` (to a tenth of a millisecond), for race tests: the tokio
/// timer has 1 ms resolution, so the last stretch is awaited by yielding.
pub async fn sleep_precise(until: Instant) {
    let coarse = until.checked_sub(Duration::from_millis(3));
    if let Some(coarse) = coarse
        && coarse > Instant::now()
    {
        tokio::time::sleep_until(coarse).await;
    }
    while Instant::now() < until {
        tokio::task::yield_now().await;
    }
}

/// Default initial states (`Queued`) for `assert_valid_sequences`.
pub fn from_queued() -> HashMap<DownloadId, DownloadStatus> {
    HashMap::new()
}

/// Creates a junction (needs no privileges, unlike a symbolic link).
#[cfg(windows)]
pub fn junction(link: &Path, target: &Path) {
    // `mklink` takes a forward slash for an option.
    let native = |path: &Path| std::path::absolute(path).expect("absolute path");
    let output = std::process::Command::new("cmd")
        .args(["/d", "/c", "mklink", "/J"])
        .args([native(link), native(target)])
        .output()
        .expect("mklink");
    assert!(output.status.success(), "mklink: {output:?}");
}

/// Body of [`Harness::fake_ffprobe`] for a file with these streams.
pub fn streams(kinds: &[&str], container: &str, duration: &str) -> String {
    let streams: Vec<String> = kinds
        .iter()
        .map(|kind| format!(r#"{{"codec_type":"{kind}","codec_name":"x"}}"#))
        .collect();
    format!(
        r#"echo {{"streams":[{}],"format":{{"format_name":"{container}","duration":"{duration}"}}}}"#,
        streams.join(",")
    )
}
