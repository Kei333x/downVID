//! Download scheduler: concurrency, pause/resume, retry.
//!
//! # Concurrency
//! - **A single control point**: every sequence "read state → [`transition`] → `set_status` →
//!   active jobs map" happens while holding `Inner::control`, a `tokio::sync::Mutex`. Inside
//!   the control lock only the store is awaited: never the [`EventSink`], a process or another
//!   task.
//! - **Events**: they are queued, in order, in an unbounded channel; a dedicated task delivers
//!   them to the [`EventSink`]. Status events are queued while holding the control lock;
//!   progress events are queued only by the job's task, before its own final state, so the
//!   per-job order is guaranteed.
//! - **A single writer per active job**: for `Analyzing`, `Downloading` and `Postprocessing`
//!   the commands record an intent ([`intent::Intent`]) and terminate the process; the final
//!   state is written by the job's task (see `job.rs`). Exceptions: `shutdown`, for tasks that
//!   did not finish in time (it removes the entry, writes `Paused` and interrupts them), and
//!   entries of tasks that died without writing the state (removed by `remove` and by the
//!   scheduler). In any case, whoever removes an entry from the map, inside the control lock,
//!   writes its state.
//! - **Outcome** (`job::decide`): a process that exited on its own gives the natural outcome;
//!   but if it fails while the user has cancelled it is `Canceled`, and if the user has paused
//!   it stays `Error` without automatic retry. A process terminated by us after printing
//!   `DVFILE` (yt-dlp's last step, final file already in place) counts as completed.
//!
//! # Post-processing
//! A separate limit for post-processing is not possible: yt-dlp downloads and post-processes
//! in the same process, so it cannot be limited separately. The `max_concurrent` limit covers
//! the whole process.

mod fsutil;
mod intent;
mod job;
mod leftovers;
mod redact;
#[cfg(test)]
mod tests;

use std::collections::HashMap;
use std::fmt;
use std::future::Future;
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Weak};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use dv_core::settings::DEFAULT_FILENAME_TEMPLATE;
use dv_core::state::{DownloadEvent, InvalidTransition, auto_retry_delay, transition};
use dv_core::{
    DownloadId, DownloadNotice, DownloadProgress, DownloadRow, DownloadStatus, ErrorCode,
    NewDownload, UserError,
};
use dv_extractor::analyze::AnalyzeTools;
pub use dv_extractor::capture::{CaptureNeed, CaptureReport};
use dv_sidecar::process::KillHandle;
use dv_store::{Interrupted, Store, StoreError};
use tokio::sync::{Mutex, MutexGuard, Notify, mpsc, oneshot, watch};
use tokio::task::JoinHandle;

use crate::intent::Intent;

/// Receiver of the events going to the UI. The real implementation forwards them as Tauri
/// events.
///
/// The methods are called from a dedicated task, never while the queue holds its own lock:
/// a slow implementation only delays event delivery and may call the [`Queue`].
pub trait EventSink: Send + Sync + 'static {
    fn added(&self, row: &DownloadRow);
    fn removed(&self, id: &DownloadId);
    /// Status change. `will_retry` is true only for an `Error` after which the queue has already
    /// decided on an automatic retry: the error is not (yet) the final one.
    fn status(
        &self,
        id: &DownloadId,
        status: DownloadStatus,
        error: Option<&UserError>,
        notice: Option<DownloadNotice>,
        will_retry: bool,
    );
    /// The automatic retries announced by the last `status` of these failed downloads will not
    /// happen, because of [`Queue::pause_all`] or because the app was closed in the meantime: the
    /// errors are now final. The states do not change.
    fn given_up(&self, _failed: &[(DownloadId, UserError)]) {}
    fn progress(&self, progress: &DownloadProgress);
}

/// Search for the video in the page, for links that yt-dlp does not support (see
/// `dv_extractor::capture`). The real implementation opens a hidden `WebView2` window in the
/// app: the queue does not depend on Tauri.
///
/// From the queue the search is **automatic only**: it must never show windows to the user
/// (jobs start on their own, even dozens at once with an import). The future may be abandoned
/// at any moment (pause, cancel): the implementation must then close what it opened.
pub trait PageSearch: Send + Sync + fmt::Debug + 'static {
    fn find_video(
        &self,
        url: String,
        proxy: Option<String>,
        need: CaptureNeed,
    ) -> Pin<Box<dyn Future<Output = Option<CaptureReport>> + Send>>;
}

/// Queue configuration.
#[derive(Debug, Clone)]
#[allow(
    clippy::struct_excessive_bools,
    reason = "independent options fixed by the contract, not a state machine"
)]
pub struct QueueConfig {
    /// Concurrent downloads; `0` starts no new jobs (running ones continue).
    pub max_concurrent: usize,
    /// At startup, jobs left running go back to the queue instead of paused.
    pub resume_on_start: bool,
    /// Each job uses `temp_root/<id>/` for partial files.
    pub temp_root: PathBuf,
    /// yt-dlp final file name template.
    pub filename_template: String,
    pub embed_metadata: bool,
    pub embed_thumbnail: bool,
    pub embed_chapters: bool,
    /// yt-dlp, deno, ffmpeg.
    pub tools: AnalyzeTools,
    /// `ffprobe` to verify the final file; `None` = no verification.
    pub ffprobe: Option<PathBuf>,
    /// Maximum time without lines from yt-dlp, only in the download phase: beyond it, the job
    /// fails with [`ErrorCode::Network`]. Post-processing has no limit (a long conversion may
    /// stay silent).
    pub stall_timeout: Duration,
    /// Wait before the automatic retry (`None` = no retry), given the error code and the
    /// consecutive failures including the last one.
    pub retry_delay: fn(ErrorCode, u32) -> Option<Duration>,
    /// Minimum interval between two `progress` events of the same job.
    pub progress_interval: Duration,
    /// Minimum interval between two progress writes to the database.
    pub store_progress_interval: Duration,
    /// Maximum wait for jobs to end in `shutdown`.
    pub shutdown_grace: Duration,
    /// Speed limit per download in KiB/s; `None` = no limit.
    pub rate_limit_kib: Option<u32>,
    /// How often to delete what killed yt-dlp leave behind, if it is at least this old.
    pub sweep_interval: Duration,
    /// Search for the video in the page for unsupported sites; `None` = yt-dlp only.
    pub page_search: Option<Arc<dyn PageSearch>>,
}

/// Download options that can be changed while the queue runs ([`Queue::set_download_options`]):
/// they apply to jobs that start after the change; running ones do not change.
#[derive(Debug, Clone, PartialEq, Eq)]
#[allow(
    clippy::struct_excessive_bools,
    reason = "three independent yt-dlp switches (--embed-*)"
)]
pub struct DownloadOptions {
    pub filename_template: String,
    pub embed_metadata: bool,
    pub embed_thumbnail: bool,
    pub embed_chapters: bool,
    pub rate_limit_kib: Option<u32>,
    pub proxy: Option<String>,
}

impl DownloadOptions {
    fn from_config(config: &QueueConfig) -> Self {
        Self {
            filename_template: config.filename_template.clone(),
            embed_metadata: config.embed_metadata,
            embed_thumbnail: config.embed_thumbnail,
            embed_chapters: config.embed_chapters,
            rate_limit_kib: config.rate_limit_kib,
            proxy: config.tools.proxy.clone(),
        }
    }
}

impl QueueConfig {
    /// Folder for the temporary files of yt-dlp that do not belong to a job.
    fn tools_temp_dir(&self) -> &Path {
        self.tools.temp_dir.as_deref().unwrap_or(&self.temp_root)
    }

    /// Default configuration with the given folders and binaries.
    pub fn new(temp_root: impl Into<PathBuf>, tools: AnalyzeTools) -> Self {
        Self {
            max_concurrent: 3,
            resume_on_start: false,
            temp_root: temp_root.into(),
            filename_template: DEFAULT_FILENAME_TEMPLATE.to_owned(),
            embed_metadata: true,
            embed_thumbnail: true,
            embed_chapters: true,
            tools,
            ffprobe: None,
            rate_limit_kib: None,
            stall_timeout: Duration::from_secs(5 * 60),
            retry_delay: auto_retry_delay,
            progress_interval: Duration::from_millis(250),
            store_progress_interval: Duration::from_secs(1),
            shutdown_grace: Duration::from_secs(3),
            sweep_interval: Duration::from_secs(10 * 60),
            page_search: None,
        }
    }
}

/// Queue command errors.
#[derive(Debug, thiserror::Error)]
pub enum QueueError {
    #[error(transparent)]
    Store(#[from] StoreError),
    /// The command is not valid in the current state: nothing changed.
    #[error(transparent)]
    InvalidTransition(#[from] InvalidTransition),
    #[error("download not found: {0}")]
    NotFound(DownloadId),
    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),
    /// The queue is shutting down (after `shutdown`).
    #[error("the queue is shutting down")]
    ShutDown,
}

/// Download scheduler. Cloneable: all copies share the same queue.
#[derive(Clone)]
pub struct Queue {
    inner: Arc<Inner>,
}

impl fmt::Debug for Queue {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Queue")
            .field("max_concurrent", &self.inner.max_concurrent)
            .finish_non_exhaustive()
    }
}

/// Event awaiting delivery to the [`EventSink`].
enum SinkEvent {
    Added(Box<DownloadRow>),
    Removed(DownloadId),
    /// See [`EventSink::given_up`].
    GivenUp(Vec<(DownloadId, UserError)>),
    /// Id, new state, error, notice and whether an automatic retry has already been scheduled.
    Status(
        DownloadId,
        DownloadStatus,
        Option<UserError>,
        Option<DownloadNotice>,
        bool,
    ),
    Progress(DownloadProgress),
    /// Signals that all previous events have been delivered.
    Flush(oneshot::Sender<()>),
}

/// An active job (`Analyzing`, `Downloading`, `Postprocessing`).
struct ActiveJob {
    /// Current state, written only inside the control lock.
    status: DownloadStatus,
    /// Recorded intent; the task keeps a `Receiver` of it for the analysis.
    intent: watch::Sender<Option<Intent>>,
    /// Present after the download process is spawned.
    kill: Option<KillHandle>,
    /// Closes when the job's task ends (even if interrupted with `abort`).
    done: watch::Receiver<()>,
    task: Option<JoinHandle<()>>,
}

impl ActiveJob {
    /// The task has ended but the entry is still in the map: `finish` did not run (panic
    /// outside the job's work). Normally `finish` removes the entry before the end.
    fn is_dead(&self) -> bool {
        self.done.has_changed().is_err()
    }

    /// Records the intent (with the precedence rules of [`Intent`]) and, if the process exists,
    /// terminates it.
    fn request(&self, id: &DownloadId, intent: Intent) {
        self.intent
            .send_if_modified(|current| Intent::merge(current, intent));
        if let Some(kill) = &self.kill
            && let Err(err) = kill.kill_tree()
        {
            log::warn!("download {id}: terminating the process failed: {err}");
        }
    }
}

/// Timer of a pending automatic retry.
struct RetryTimer {
    /// The timer acts only if it is still the one registered for the job.
    generation: u64,
    handle: JoinHandle<()>,
}

/// State protected by the control lock.
#[derive(Default)]
struct Control {
    shutting_down: bool,
    active: HashMap<DownloadId, ActiveJob>,
    timers: HashMap<DownloadId, RetryTimer>,
    next_timer_generation: u64,
}

impl Control {
    fn cancel_timer(&mut self, id: &DownloadId) {
        if let Some(timer) = self.timers.remove(id) {
            timer.handle.abort();
        }
    }
}

struct Inner {
    store: Store,
    config: QueueConfig,
    max_concurrent: AtomicUsize,
    /// Read (and copied) at the start of each job; never held across an `.await`.
    options: std::sync::RwLock<DownloadOptions>,
    control: Mutex<Control>,
    events: mpsc::UnboundedSender<SinkEvent>,
    /// Wakes the scheduler (enqueue, resume, retry, end of a job, new limit).
    wake: Arc<Notify>,
    /// Scheduler task, awaited by `shutdown`.
    scheduler: std::sync::Mutex<Option<JoinHandle<()>>>,
}

/// Current time in Unix milliseconds.
fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| i64::try_from(d.as_millis()).unwrap_or(i64::MAX))
}

/// Waits for a job's end signal to close.
async fn wait_closed(done: &mut watch::Receiver<()>) {
    while done.changed().await.is_ok() {}
}

impl Queue {
    /// Realigns jobs left running (`recover_after_restart`) and those that `shutdown` paused,
    /// cleans the temporary folder and starts the scheduler.
    pub async fn start(
        store: Store,
        config: QueueConfig,
        sink: Arc<dyn EventSink>,
    ) -> Result<Queue, QueueError> {
        let recovered = store.recover_after_restart(config.resume_on_start).await?;
        if recovered > 0 {
            log::info!("{recovered} downloads interrupted at restart realigned");
        }
        let interrupted = match store.take_interrupted(config.resume_on_start).await {
            Ok(interrupted) => interrupted,
            Err(err) => {
                log::warn!("downloads interrupted by the last exit not resumed: {err}");
                Interrupted::default()
            }
        };
        if config.resume_on_start && !interrupted.is_empty() {
            log::info!(
                "downloads interrupted by the last exit resumed: {} running, {} to retry",
                interrupted.running.len(),
                interrupted.retries.len()
            );
        }
        tokio::fs::create_dir_all(&config.temp_root).await?;
        // Listed before any process starts, deleted in the background: gigabytes of partial files
        // must not delay the start. Nobody creates these folders again (see `leftovers`).
        let leftovers = leftovers::find(&store, &config).await;
        if !leftovers.is_empty() {
            log::info!("{} leftover temporary folders to delete", leftovers.len());
            tokio::spawn(async move {
                for dir in leftovers {
                    fsutil::remove_dir(&dir).await;
                }
            });
        }

        let (events, receiver) = mpsc::unbounded_channel();
        let wake = Arc::new(Notify::new());
        let inner = Arc::new(Inner {
            store,
            max_concurrent: AtomicUsize::new(config.max_concurrent),
            options: std::sync::RwLock::new(DownloadOptions::from_config(&config)),
            config,
            control: Mutex::new(Control::default()),
            events,
            wake: Arc::clone(&wake),
            scheduler: std::sync::Mutex::new(None),
        });
        // The dispatcher ends on its own when the queue (and with it the sender) goes away.
        tokio::spawn(dispatch(receiver, sink));
        let scheduler = tokio::spawn(scheduler_loop(Arc::downgrade(&inner), wake));
        *inner.scheduler_handle() = Some(scheduler);
        tokio::spawn(leftovers::sweep_periodically(Arc::downgrade(&inner)));
        if !inner.config.resume_on_start {
            inner.give_up(interrupted.retries).await;
        }
        inner.wake.notify_one();
        Ok(Queue { inner })
    }

    /// Adds a download to the queue.
    pub async fn enqueue(&self, new: NewDownload) -> Result<DownloadRow, QueueError> {
        let _control = self.inner.lock_open().await?;
        let row = self.inner.store.insert_download(&new, now_ms()).await?;
        self.inner.emit(SinkEvent::Added(Box::new(row.clone())));
        self.inner.wake.notify_one();
        Ok(row)
    }

    /// Adds several downloads to the queue with a single transactional write (all or none).
    /// Emits one `added` per row, in the given order, and wakes the scheduler only once.
    pub async fn enqueue_many(
        &self,
        news: Vec<NewDownload>,
    ) -> Result<Vec<DownloadRow>, QueueError> {
        let _control = self.inner.lock_open().await?;
        let rows = self.inner.store.insert_downloads(&news, now_ms()).await?;
        for row in &rows {
            self.inner.emit(SinkEvent::Added(Box::new(row.clone())));
        }
        if !rows.is_empty() {
            self.inner.wake.notify_one();
        }
        Ok(rows)
    }

    /// Pauses a queued or running download.
    pub async fn pause(&self, id: &DownloadId) -> Result<(), QueueError> {
        let mut control = self.inner.lock_open().await?;
        if let Some(job) = control.active.get(id) {
            transition(job.status, DownloadEvent::Pause)?;
            job.request(id, Intent::Pause);
            return Ok(());
        }
        self.inner
            .apply_idle(&mut control, id, DownloadEvent::Pause)
            .await?;
        Ok(())
    }

    /// Resumes a paused download (goes back to the queue, consecutive failures reset).
    pub async fn resume(&self, id: &DownloadId) -> Result<(), QueueError> {
        let mut control = self.inner.lock_open().await?;
        self.inner
            .apply_idle(&mut control, id, DownloadEvent::Resume)
            .await?;
        Ok(())
    }

    /// Cancels a download. For an active job the result arrives with the `status` event.
    pub async fn cancel(&self, id: &DownloadId) -> Result<(), QueueError> {
        let mut control = self.inner.lock_open().await?;
        if let Some(job) = control.active.get(id) {
            job.request(id, Intent::Cancel);
            return Ok(());
        }
        self.inner
            .apply_idle(&mut control, id, DownloadEvent::Cancel)
            .await?;
        drop(control);
        fsutil::remove_dir(&self.inner.temp_dir(id)).await;
        Ok(())
    }

    /// Manual retry of a download in error (consecutive failures reset).
    ///
    /// A video found in the page is forgotten: the analysis looks for it again, because the
    /// address may have expired. Automatic retries, instead, reuse it.
    pub async fn retry(&self, id: &DownloadId) -> Result<(), QueueError> {
        let mut control = self.inner.lock_open().await?;
        self.inner
            .apply_idle(&mut control, id, DownloadEvent::Retry)
            .await?;
        // Still inside the control lock: the scheduler starts the job only after taking it, so
        // no job reads the row half-updated. Only after an accepted transition.
        self.inner.store.forget_found_media(id).await?;
        Ok(())
    }

    /// Pauses queued and running downloads, and cancels pending automatic retries: downloads
    /// in error stay `Error` (they resume with `retry`) and are reported, all together, with
    /// [`EventSink::given_up`].
    pub async fn pause_all(&self) -> Result<(), QueueError> {
        let mut control = self.inner.lock_open().await?;
        // Under the same control lock as `fire_retry`: an already expired timer waiting for the
        // lock no longer finds its own entry and does not put the row back in the queue.
        let mut given_up = Vec::with_capacity(control.timers.len());
        for (id, timer) in control.timers.drain() {
            timer.handle.abort();
            given_up.push(id);
        }
        for (id, job) in &control.active {
            job.request(id, Intent::Pause);
        }
        self.inner.give_up(given_up).await;
        let active: Vec<DownloadId> = control.active.keys().cloned().collect();
        for id in self.inner.store.pause_queued(&active).await? {
            let paused = SinkEvent::Status(id, DownloadStatus::Paused, None, None, false);
            self.inner.emit(paused);
        }
        Ok(())
    }

    /// Resumes paused downloads (those in error require `retry`).
    pub async fn resume_all(&self) -> Result<(), QueueError> {
        let mut control = self.inner.lock_open().await?;
        let active: Vec<DownloadId> = control.active.keys().cloned().collect();
        let resumed = self.inner.store.resume_paused(&active).await?;
        if !resumed.is_empty() {
            self.inner.wake.notify_one();
        }
        for id in resumed {
            control.cancel_timer(&id);
            let queued = SinkEvent::Status(id, DownloadStatus::Queued, None, None, false);
            self.inner.emit(queued);
        }
        Ok(())
    }

    /// Removes a download from the list. If it is active it cancels it and waits for its end;
    /// with `delete_file` it also deletes the final file.
    pub async fn remove(&self, id: &DownloadId, delete_file: bool) -> Result<(), QueueError> {
        loop {
            let mut control = self.inner.lock_open().await?;
            if control.active.get(id).is_some_and(ActiveJob::is_dead) {
                // Task dead without `finish`: `remove` writes the state (then the row disappears).
                self.inner
                    .reap(&mut control, id, DownloadEvent::Cancel, None)
                    .await;
            }
            if let Some(job) = control.active.get(id) {
                job.request(id, Intent::Cancel);
                let mut done = job.done.clone();
                drop(control);
                wait_closed(&mut done).await;
                // The job has ended (cancelled, or completed on its own in the meantime): try again.
                continue;
            }
            let row = self
                .inner
                .store
                .get_download(id)
                .await?
                .ok_or_else(|| QueueError::NotFound(id.clone()))?;
            control.cancel_timer(id);
            self.inner.store.delete_download(id).await?;
            self.inner.emit(SinkEvent::Removed(id.clone()));
            drop(control);

            fsutil::remove_dir(&self.inner.temp_dir(id)).await;
            if delete_file && let Some(path) = &row.output_path {
                fsutil::remove_file(Path::new(path)).await;
            }
            return Ok(());
        }
    }

    /// New download options for the jobs that will start from now on.
    pub fn set_download_options(&self, options: DownloadOptions) {
        *self
            .inner
            .options
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = options;
    }

    /// Changes the number of concurrent downloads. Raising it starts more jobs right away;
    /// lowering it leaves running jobs going.
    pub async fn set_max_concurrent(&self, n: usize) {
        // Inside the control lock: the scheduler reads the limit while holding it.
        let _control = self.inner.control.lock().await;
        self.inner.max_concurrent.store(n, Ordering::SeqCst);
        self.inner.wake.notify_one();
    }

    /// Clean shutdown: no new jobs, retries cancelled, active jobs paused within
    /// `shutdown_grace`; tasks still alive are interrupted and paused from here. The next `start`
    /// resumes both, or reports the cancelled retries.
    /// On return all events have been delivered. Subsequent commands return
    /// [`QueueError::ShutDown`].
    pub async fn shutdown(&self) {
        let inner = &self.inner;
        // (1) and (2): shutdown flag, timers cancelled, active jobs paused.
        let mut interrupted = Interrupted::default();
        let waits: Vec<watch::Receiver<()>> = {
            let mut control = inner.control.lock().await;
            control.shutting_down = true;
            for (id, timer) in control.timers.drain() {
                timer.handle.abort();
                interrupted.retries.push(id);
            }
            control
                .active
                .iter()
                .map(|(id, job)| {
                    // Not those that the user has just paused or canceled.
                    if matches!(*job.intent.borrow(), None | Some(Intent::Stall)) {
                        interrupted.running.push(id.clone());
                    }
                    job.request(id, Intent::Pause);
                    job.done.clone()
                })
                .collect()
        };
        inner.wake.notify_one();
        // For the next `start`, which resumes only the ones still as this exit leaves them. Before waiting:
        // the system may not leave the app the time to finish.
        if !interrupted.is_empty()
            && let Err(err) = inner.store.save_interrupted(&interrupted).await
        {
            log::warn!("interrupted downloads not recorded: {err}");
        }

        // (3): wait for the tasks to end, at most `shutdown_grace`.
        let deadline = tokio::time::Instant::now() + inner.config.shutdown_grace;
        for mut done in waits {
            if tokio::time::timeout_at(deadline, wait_closed(&mut done))
                .await
                .is_err()
            {
                break;
            }
        }

        // (4): the remaining entries go to `shutdown`, which writes `Paused` and interrupts the
        // tasks (dropping the process terminates its tree). All in a single hold of the control
        // lock: whoever removes an entry from the map writes its state, so a task that reaches
        // `finish` later no longer finds its own entry and writes nothing.
        // Interrupting the tasks and writing afterwards is not enough: `abort` acts only at the
        // next `Pending`. A task running on another worker during the `abort` can take the
        // control lock as soon as it is released, remove the entry in `finish` and be cancelled
        // at the `.await` of the write: nobody would write the final state. Tasks that have
        // already removed their own entry are not among these and finish writing uninterrupted.
        let leftover: Vec<JoinHandle<()>> = {
            let mut control = inner.control.lock().await;
            let stuck: Vec<(DownloadId, ActiveJob)> = control.active.drain().collect();
            let mut leftover = Vec::with_capacity(stuck.len());
            for (id, mut job) in stuck {
                if let Some(task) = job.task.take() {
                    task.abort();
                    leftover.push(task);
                }
                inner
                    .write_final(&id, job.status, DownloadEvent::Pause, None, None, false)
                    .await;
            }
            leftover
        };
        if !leftover.is_empty() {
            log::warn!(
                "{} downloads did not stop within {:?}: interrupted",
                leftover.len(),
                inner.config.shutdown_grace
            );
        }
        // Wait outside the control lock: an interrupted task that still gets it does not find
        // its own entry and exits without writing.
        for task in leftover {
            let _ = task.await;
        }

        // Delivery of the remaining events and end of the scheduler.
        let (flushed, wait_flush) = oneshot::channel();
        inner.emit(SinkEvent::Flush(flushed));
        let _ = wait_flush.await;
        let scheduler = inner.scheduler_handle().take();
        if let Some(scheduler) = scheduler {
            let _ = scheduler.await;
        }
    }
}

impl Inner {
    /// Copy of the current download options.
    fn download_options(&self) -> DownloadOptions {
        self.options
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
    }

    /// Configuration binaries with the proxy of the current options.
    fn tools(&self, options: &DownloadOptions) -> AnalyzeTools {
        AnalyzeTools {
            proxy: options.proxy.clone(),
            temp_dir: Some(self.config.tools_temp_dir().to_owned()),
            ..self.config.tools.clone()
        }
    }

    fn scheduler_handle(&self) -> std::sync::MutexGuard<'_, Option<JoinHandle<()>>> {
        self.scheduler
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// Takes the control lock; error if the queue is shutting down.
    async fn lock_open(&self) -> Result<MutexGuard<'_, Control>, QueueError> {
        let control = self.control.lock().await;
        if control.shutting_down {
            Err(QueueError::ShutDown)
        } else {
            Ok(control)
        }
    }

    /// Queues an event for the [`EventSink`]. If the dispatcher is gone the event is lost.
    fn emit(&self, event: SinkEvent) {
        let _ = self.events.send(event);
    }

    /// Reports the downloads still in error among `ids`, whose automatic retry will not happen.
    async fn give_up(&self, mut ids: Vec<DownloadId>) {
        ids.sort_unstable();
        let mut failed = Vec::with_capacity(ids.len());
        for id in ids {
            match self.store.get_download(&id).await {
                Ok(Some(DownloadRow {
                    status: DownloadStatus::Error,
                    error: Some(error),
                    ..
                })) => failed.push((id, error)),
                Ok(_) => {}
                Err(err) => log::warn!("download {id}: cancelled retry not reported: {err}"),
            }
        }
        if !failed.is_empty() {
            self.emit(SinkEvent::GivenUp(failed));
        }
    }

    fn temp_dir(&self, id: &DownloadId) -> PathBuf {
        self.config.temp_root.join(&id.0)
    }

    /// Applies `event` to a **non-active** download, inside the control lock.
    async fn apply_idle(
        &self,
        control: &mut Control,
        id: &DownloadId,
        event: DownloadEvent,
    ) -> Result<DownloadStatus, QueueError> {
        if let Some(job) = control.active.get(id) {
            // An active job accepts only pause and cancel, which go through intents.
            return Err(InvalidTransition {
                from: job.status,
                event,
            }
            .into());
        }
        let row = self
            .store
            .get_download(id)
            .await?
            .ok_or_else(|| QueueError::NotFound(id.clone()))?;
        let to = transition(row.status, event)?;
        if matches!(event, DownloadEvent::Resume | DownloadEvent::Retry) {
            self.store.reset_attempts(id).await?;
        }
        self.store.set_status(id, to, None, now_ms()).await?;
        if matches!(
            event,
            DownloadEvent::Resume | DownloadEvent::Retry | DownloadEvent::Cancel
        ) {
            control.cancel_timer(id);
        }
        self.emit(SinkEvent::Status(id.clone(), to, None, None, false));
        if to == DownloadStatus::Queued {
            self.wake.notify_one();
        }
        Ok(to)
    }

    /// Picks up queued downloads while there are free slots. `false` if the queue is
    /// shutting down.
    async fn schedule(self: &Arc<Self>) -> bool {
        let mut control = self.control.lock().await;
        if control.shutting_down {
            return false;
        }
        // Entries of tasks dead without `finish` must not occupy a slot forever.
        let dead: Vec<DownloadId> = control
            .active
            .iter()
            .filter(|(_, job)| job.is_dead())
            .map(|(id, _)| id.clone())
            .collect();
        for id in dead {
            let error = UserError {
                code: ErrorCode::Unknown,
                message: dv_extractor::errors::user_message(ErrorCode::Unknown).to_owned(),
                detail: Some("the download task ended abnormally".to_owned()),
            };
            self.reap(&mut control, &id, DownloadEvent::Fail, Some(error))
                .await;
        }
        let max = self.max_concurrent.load(Ordering::SeqCst);
        let free = max.saturating_sub(control.active.len());
        if free == 0 {
            return true;
        }
        let limit = u32::try_from(free).unwrap_or(u32::MAX);
        let rows = match self.store.next_queued(limit).await {
            Ok(rows) => rows,
            Err(err) => {
                log::error!("reading the queue failed: {err}");
                return true;
            }
        };
        for row in rows {
            if !control.active.contains_key(&row.id) {
                self.take_in_charge(&mut control, row).await;
            }
        }
        true
    }

    /// Picking up a job (inside the control lock, before any spawn): transition, state in the
    /// database, entry in the map and start of the job's task.
    async fn take_in_charge(self: &Arc<Self>, control: &mut Control, mut row: DownloadRow) {
        let event = if row.title.is_none() {
            DownloadEvent::StartAnalysis
        } else {
            DownloadEvent::StartDownload
        };
        let to = match transition(row.status, event) {
            Ok(to) => to,
            Err(err) => {
                log::error!("download {}: {err}", row.id);
                return;
            }
        };
        // If the store fails the job does not start and stays in the queue.
        match self.store.set_status(&row.id, to, None, now_ms()).await {
            Ok(()) => {}
            Err(StoreError::NotFound(_)) => return,
            Err(err) => {
                log::error!("download {}: picking up the job failed: {err}", row.id);
                return;
            }
        }
        self.emit(SinkEvent::Status(row.id.clone(), to, None, None, false));

        let id = row.id.clone();
        row.status = to;
        let (intent, intent_rx) = watch::channel(None);
        let (done_tx, done) = watch::channel(());
        let task = tokio::spawn(job::run(Arc::clone(self), row, intent_rx, done_tx));
        control.active.insert(
            id,
            ActiveJob {
                status: to,
                intent,
                kill: None,
                done,
                task: Some(task),
            },
        );
    }

    /// Writes the final state of a job: a store error is logged and the event is emitted
    /// anyway with the intended state. Returns the state reached.
    /// `will_retry`: after this `Error` the caller schedules the automatic retry.
    async fn write_final(
        &self,
        id: &DownloadId,
        from: DownloadStatus,
        event: DownloadEvent,
        error: Option<UserError>,
        notice: Option<DownloadNotice>,
        will_retry: bool,
    ) -> Option<DownloadStatus> {
        let to = match transition(from, event) {
            Ok(to) => to,
            Err(err) => {
                log::error!("download {id}: {err}");
                return None;
            }
        };
        let error = error.filter(|_| to == DownloadStatus::Error);
        let notice = notice.filter(|_| to == DownloadStatus::Done);
        // Before the state: whoever reads the row as `Done` finds it.
        if let Some(notice) = notice
            && let Err(err) = self.store.set_notice(id, notice).await
        {
            log::warn!("download {id}: notice not saved: {err}");
        }
        if let Err(err) = self
            .store
            .set_status(id, to, error.as_ref(), now_ms())
            .await
        {
            log::error!("download {id}: writing state {to:?} failed: {err}");
        }
        let will_retry = will_retry && to == DownloadStatus::Error;
        self.emit(SinkEvent::Status(id.clone(), to, error, notice, will_retry));
        Some(to)
    }

    /// Removes the entry of a dead task from the map and writes the state in its place.
    async fn reap(
        &self,
        control: &mut Control,
        id: &DownloadId,
        event: DownloadEvent,
        error: Option<UserError>,
    ) {
        if let Some(job) = control.active.remove(id) {
            log::error!("download {id}: job task ended without writing the state");
            self.write_final(id, job.status, event, error, None, false)
                .await;
            self.wake.notify_one();
        }
    }

    /// Starts the timer of an automatic retry (inside the control lock).
    fn schedule_retry(
        self: &Arc<Self>,
        control: &mut Control,
        id: &DownloadId,
        attempts: u32,
        delay: Duration,
    ) {
        control.cancel_timer(id);
        control.next_timer_generation += 1;
        let generation = control.next_timer_generation;
        let weak = Arc::downgrade(self);
        let timer_id = id.clone();
        let handle = tokio::spawn(async move {
            tokio::time::sleep(delay).await;
            if let Some(inner) = weak.upgrade() {
                inner.fire_retry(&timer_id, generation, attempts).await;
            }
        });
        control
            .timers
            .insert(id.clone(), RetryTimer { generation, handle });
    }

    /// Expiry of an automatic retry: `Retry` only if the timer is still the job's one, the
    /// state is still `Error` and the consecutive failures have not changed.
    async fn fire_retry(&self, id: &DownloadId, generation: u64, attempts: u32) {
        let mut control = self.control.lock().await;
        if control.shutting_down {
            return;
        }
        match control.timers.get(id) {
            Some(timer) if timer.generation == generation => {
                control.timers.remove(id);
            }
            _ => return,
        }
        let row = match self.store.get_download(id).await {
            Ok(Some(row)) => row,
            Ok(None) | Err(StoreError::NotFound(_)) => return,
            Err(err) => {
                log::error!("download {id}: automatic retry not performed: {err}");
                return;
            }
        };
        if row.status != DownloadStatus::Error
            || row.attempts != attempts
            || control.active.contains_key(id)
        {
            return;
        }
        let Ok(to) = transition(row.status, DownloadEvent::Retry) else {
            return;
        };
        match self.store.set_status(id, to, None, now_ms()).await {
            Ok(()) => {}
            Err(StoreError::NotFound(_)) => return,
            Err(err) => {
                log::error!("download {id}: automatic retry not performed: {err}");
                return;
            }
        }
        log::info!("download {id}: automatic retry (consecutive failures: {attempts})");
        self.emit(SinkEvent::Status(id.clone(), to, None, None, false));
        self.wake.notify_one();
    }
}

/// Delivers the events to the [`EventSink`], in order.
async fn dispatch(mut receiver: mpsc::UnboundedReceiver<SinkEvent>, sink: Arc<dyn EventSink>) {
    while let Some(event) = receiver.recv().await {
        match event {
            SinkEvent::Added(row) => sink.added(&row),
            SinkEvent::Removed(id) => sink.removed(&id),
            SinkEvent::Status(id, status, error, notice, will_retry) => {
                sink.status(&id, status, error.as_ref(), notice, will_retry);
            }
            SinkEvent::GivenUp(failed) => sink.given_up(&failed),
            SinkEvent::Progress(progress) => sink.progress(&progress),
            SinkEvent::Flush(done) => {
                let _ = done.send(());
            }
        }
    }
}

/// Scheduler loop: at every wake-up it picks up queued downloads.
/// It holds a weak reference: if all copies of the queue go away, it ends.
async fn scheduler_loop(inner: Weak<Inner>, wake: Arc<Notify>) {
    loop {
        wake.notified().await;
        let Some(inner) = inner.upgrade() else {
            break;
        };
        if !inner.schedule().await {
            break;
        }
    }
}
