//! Task of an active job: analysis (if needed), download with yt-dlp, progress, outcome.
//! It is the only writer of its own job's state.

use std::any::Any;
use std::collections::VecDeque;
use std::panic::AssertUnwindSafe;
use std::path::{Component, Path, PathBuf};
use std::pin::Pin;
use std::sync::Arc;
use std::task::{Context, Poll};
use std::time::{Duration, SystemTime};

use dv_core::state::DownloadEvent;
use dv_core::{
    Analysis, AnalyzeResult, DownloadId, DownloadNotice, DownloadProgress, DownloadRow,
    DownloadStatus, ErrorCode, FormatRequest, PlaylistInfo, ProgressPhase, UserError, same_site,
};
use dv_extractor::analyze::{
    AnalyzeTools, JOB_COPY_NAME, YT_DLP_MISSING, analyze, cookies_source, marked_item,
    write_cookies_copy, yt_dlp_command,
};
use dv_extractor::capture::{
    CaptureNeed, analyze_capture_need, apply_page, capture_need, chosen_candidate, needs_user,
};
use dv_extractor::download::{DownloadArgsError, DownloadSpec, download_args, expected_streams};
use dv_extractor::errors::{classify_stderr, user_message};
use dv_extractor::progress::{ProgressLine, ProgressTracker, Snapshot, parse_line};
use dv_media::ProbeError;
use dv_sidecar::process::{CommandSpec, OutputLine, ProcessError, RunningProcess};
use dv_store::MediaInfoUpdate;
use tokio::sync::{Notify, watch};
use tokio::time::Instant;

use crate::intent::Intent;
use crate::redact::redact_urls;
use crate::{Inner, SinkEvent, fsutil};

/// Stderr lines kept for `classify_stderr` (the last ones).
const MAX_STDERR_LINES: usize = 200;

/// Message for a playlist added without analysis.
const PLAYLIST_MESSAGE: &str = "Playlists are added from the analysis window";

/// How the job's work ended.
#[derive(Debug)]
enum JobEnd {
    /// yt-dlp exited on its own successfully.
    Complete(Option<DownloadNotice>),
    /// Natural failure (yt-dlp, analysis, preparation).
    Failed(UserError),
    /// Work interrupted by us (process terminated, analysis abandoned, process never started):
    /// the recorded intent applies.
    Interrupted,
}

/// End-of-job signal: on drop (return, `abort` or task panic) it closes `done` and **then**
/// wakes the scheduler, which thus immediately sees any orphaned entry.
struct ExitGuard {
    done: Option<watch::Sender<()>>,
    wake: Arc<Notify>,
}

impl Drop for ExitGuard {
    fn drop(&mut self) {
        drop(self.done.take());
        self.wake.notify_one();
    }
}

/// Task body.
pub(crate) async fn run(
    inner: Arc<Inner>,
    row: DownloadRow,
    mut intent: watch::Receiver<Option<Intent>>,
    done: watch::Sender<()>,
) {
    let _exit = ExitGuard {
        done: Some(done),
        wake: Arc::clone(&inner.wake),
    };
    let id = row.id.clone();
    #[cfg(test)]
    let panic_before_finish = row.url.ends_with(test_hooks::PANIC_BEFORE_FINISH);
    // A panic in the work must not leave the entry in the map (slot occupied forever): it
    // becomes an `Unknown` failure and `finish` still runs.
    let end = match CatchUnwind(Box::pin(execute(&inner, row, &mut intent))).await {
        Ok(end) => end,
        Err(panic) => {
            let message = panic_message(panic.as_ref());
            log::error!("download {id}: the job task panicked: {message}");
            JobEnd::Failed(UserError {
                code: ErrorCode::Unknown,
                message: user_message(ErrorCode::Unknown).to_owned(),
                detail: Some(format!("internal error: {message}")),
            })
        }
    };
    #[cfg(test)]
    assert!(!panic_before_finish, "test panic before finish");
    finish(&inner, &id, end).await;
}

/// Hooks for unit tests: a URL with these suffixes causes a panic.
#[cfg(test)]
pub(crate) mod test_hooks {
    /// Panic inside the job's work (caught and turned into `Failed`).
    pub(crate) const PANIC_IN_EXECUTE: &str = "#dv-test-panic-execute";
    /// Panic after the work, before `finish`: the task dies leaving the entry in the map.
    pub(crate) const PANIC_BEFORE_FINISH: &str = "#dv-test-panic-finish";
}

/// Future that turns a panic during `poll` into an `Err` (like `catch_unwind` from `futures`,
/// without the dependency). After a panic the inner future is not polled again: its drop
/// frees the resources (dropping the process terminates its tree).
///
/// Note: in release the profile uses `panic = "abort"` (`src-tauri/Cargo.toml`), so the catch
/// applies in development and in tests; in production a panic closes the app and the recovery
/// at restart (`recover_after_restart`) puts the jobs back to paused.
struct CatchUnwind<F>(Pin<Box<F>>);

impl<F: Future> Future for CatchUnwind<F> {
    type Output = Result<F::Output, Box<dyn Any + Send>>;

    fn poll(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Self::Output> {
        let inner = self.0.as_mut();
        match std::panic::catch_unwind(AssertUnwindSafe(|| inner.poll(cx))) {
            Ok(Poll::Pending) => Poll::Pending,
            Ok(Poll::Ready(value)) => Poll::Ready(Ok(value)),
            Err(panic) => Poll::Ready(Err(panic)),
        }
    }
}

fn panic_message(panic: &(dyn Any + Send)) -> String {
    if let Some(text) = panic.downcast_ref::<&str>() {
        (*text).to_owned()
    } else if let Some(text) = panic.downcast_ref::<String>() {
        text.clone()
    } else {
        "panic without a message".to_owned()
    }
}

/// Address of the video that a manual retry must look for again in the page, if any.
async fn media_to_replace(inner: &Inner, id: &DownloadId) -> Option<String> {
    match inner.store.media_to_replace(id).await {
        Ok(address) => address,
        Err(err) => {
            log::warn!("download {id}: video to look for not read: {err}");
            None
        }
    }
}

async fn execute(
    inner: &Arc<Inner>,
    mut row: DownloadRow,
    intent: &mut watch::Receiver<Option<Intent>>,
) -> JobEnd {
    #[cfg(test)]
    assert!(
        !row.url.ends_with(test_hooks::PANIC_IN_EXECUTE),
        "test panic in the job's work"
    );
    let to_replace = media_to_replace(inner, &row.id).await;
    if row.title.is_none() || to_replace.is_some() {
        match run_analysis(inner, &row, to_replace.as_deref(), intent).await {
            Ok(title) => row.title = Some(title),
            Err(end) => return end,
        }
    }

    let options = inner.download_options();
    let tools = inner.tools(&options);
    // Video found in the page (site not supported by yt-dlp), otherwise the link.
    let source_url = match inner.store.media_url(&row.id).await {
        Ok(found) => found.unwrap_or_else(|| row.url.clone()),
        Err(err) => {
            log::warn!("download {}: video address not read: {err}", row.id);
            row.url.clone()
        }
    };
    let temp_dir = inner.temp_dir(&row.id);
    let output_dir = PathBuf::from(&row.output_dir);
    // The job folder is needed before the arguments: it holds the cookie copy.
    if let Err(err) = tokio::fs::create_dir_all(&temp_dir).await {
        return JobEnd::Failed(UserError {
            code: ErrorCode::WriteFailed,
            message: user_message(ErrorCode::WriteFailed).to_owned(),
            detail: Some(format!("{}: {err}", temp_dir.display())),
        });
    }
    // A cookie of the user goes only where the link they gave goes: see `may_use_cookies`.
    let cookies = if may_use_cookies(&row.url, &source_url) {
        cookies_source(&source_url, &tools)
    } else {
        None
    };
    // yt-dlp rewrites the `--cookies` file on exit: it gets a plaintext (decrypted) copy in the
    // job folder. If the copy fails the job fails (never a silent download without cookies).
    let cookies_file = match cookies {
        Some(source) => {
            let copy = temp_dir.join(JOB_COPY_NAME);
            let dest = copy.clone();
            // Decryption and writing are blocking: keep them off the async runtime.
            let written =
                tokio::task::spawn_blocking(move || write_cookies_copy(&source, &dest)).await;
            let failed = match written {
                Ok(Ok(())) => None,
                Ok(Err(err)) => Some(err),
                Err(err) => Some(UserError {
                    code: ErrorCode::WriteFailed,
                    message: user_message(ErrorCode::WriteFailed).to_owned(),
                    detail: Some(format!("Cookie copy in {}: {err}", copy.display())),
                }),
            };
            if let Some(err) = failed {
                fsutil::remove_file(&copy).await;
                return JobEnd::Failed(err);
            }
            Some(copy)
        }
        None => None,
    };
    let end = async {
        let args = match download_args(&DownloadSpec {
            url: &source_url,
            request: &row.request,
            output_dir: &output_dir,
            temp_dir: &temp_dir,
            filename_template: &options.filename_template,
            embed_metadata: options.embed_metadata,
            embed_thumbnail: options.embed_thumbnail,
            embed_chapters: options.embed_chapters,
            tools: &tools,
            subtitles: row.subtitles.as_ref(),
            playlist: row.playlist.as_ref(),
            rate_limit_kib: options.rate_limit_kib,
            cookies_file: cookies_file.as_deref(),
        }) {
            Ok(args) => args,
            Err(err) => return JobEnd::Failed(args_error(err)),
        };
        // No overall timeout: a download can last hours (stalls are handled separately).
        let spec = yt_dlp_command(&tools).args(args);
        let process = match start_download(inner, &row.id, spec).await {
            Ok(process) => process,
            Err(end) => return end,
        };
        // A preset at an address found in the page gets a single file. Formats chosen from the
        // analysis of that address are as many streams as they say.
        let streams = if source_url == row.url || matches!(row.request, FormatRequest::Exact { .. })
        {
            expected_streams(&row.request)
        } else {
            1
        };
        read_download(inner, &row, streams, process).await
    }
    .await;
    // The cookie copy does not outlive the process, whatever the outcome (even pause or error:
    // the job folder stays for resuming). A new attempt copies it again from the original. If
    // the task is interrupted before getting here, the cleanup at app startup deletes it.
    if let Some(copy) = &cookies_file {
        fsutil::remove_file(copy).await;
    }
    end
}

/// Analysis of a download added without analysis: interruptible by an intent.
/// Returns the title found.
///
/// `to_replace` is the address of a video found in the page earlier: if the page does not give it
/// again (it may need a click to start) and that address still works, it stays.
async fn run_analysis(
    inner: &Inner,
    row: &DownloadRow,
    to_replace: Option<&str>,
    intent: &mut watch::Receiver<Option<Intent>>,
) -> Result<String, JobEnd> {
    let tools = inner.tools(&inner.download_options());
    let (page, item) = match marked_item(&row.url) {
        Some((page, item)) => (page, Some(item)),
        None => (row.url.as_str(), None),
    };
    let result = tokio::select! {
        // `biased`: an already recorded intent wins before the process even starts.
        biased;
        () = wait_intent(intent) => {
            // The analysis future is dropped: dropping the process terminates the tree.
            return Err(JobEnd::Interrupted);
        }
        result = async {
            let found = analyze_with_page(inner, page, &tools, to_replace.is_some()).await;
            match to_replace {
                Some(old) if !is_video(&found.0) && still_works(page, old, &tools).await => None,
                _ => Some(found),
            }
        } => result,
    };
    let Some((result, media_url)) = result else {
        if let Err(err) = inner.store.keep_found_media(&row.id).await {
            log::warn!("download {}: found video not confirmed: {err}", row.id);
        }
        return Ok(row.title.clone().unwrap_or_else(|| row.url.clone()));
    };
    let info = match result {
        Ok(analysis) => match (analysis.result, item) {
            // The page has only one video left: it is not the one that was chosen.
            (AnalyzeResult::Video(_), Some(item)) if item > 1 => {
                return Err(JobEnd::Failed(item_gone(row)));
            }
            (AnalyzeResult::Video(info), _) => info,
            (AnalyzeResult::Playlist(list), Some(item)) => {
                return save_item_info(inner, row, list, item).await;
            }
            (AnalyzeResult::Playlist(_), None) => {
                return Err(JobEnd::Failed(UserError {
                    code: ErrorCode::Unsupported,
                    message: PLAYLIST_MESSAGE.to_owned(),
                    detail: Some(row.url.clone()),
                }));
            }
        },
        Err(err) => return Err(JobEnd::Failed(err)),
    };
    let update = MediaInfoUpdate {
        extractor: Some(info.extractor),
        media_id: Some(info.id),
        title: Some(info.title.clone()),
        uploader: info.uploader,
        duration_s: info.duration_s,
        thumbnail_url: info.thumbnail,
        media_url,
    };
    if let Err(err) = inner.store.set_media_info(&row.id, &update).await {
        log::warn!("download {}: analysis data not saved: {err}", row.id);
    }
    Ok(info.title)
}

fn is_video(result: &Result<Analysis, UserError>) -> bool {
    matches!(
        result,
        Ok(Analysis {
            result: AnalyzeResult::Video(_),
            ..
        })
    )
}

/// `true` if yt-dlp still reads the video at `address`, found earlier in `page`.
async fn still_works(page: &str, address: &str, tools: &AnalyzeTools) -> bool {
    is_video(&analyze(address, &tools_for(page, address, tools)).await)
}

/// The tools for an `address` found in `page`: see [`may_use_cookies`].
fn tools_for(page: &str, address: &str, tools: &AnalyzeTools) -> AnalyzeTools {
    let mut tools = tools.clone();
    if !may_use_cookies(page, address) {
        tools.cookies_dir = None;
    }
    tools
}

/// `true` if the cookies saved for the site of `address` may be used for a download that the user
/// asked for with `link`. An address found in the page may come from any of its frames: it gets
/// the cookies only on the same site as the link.
fn may_use_cookies(link: &str, address: &str) -> bool {
    address == link || same_site(link, address)
}

fn item_gone(row: &DownloadRow) -> UserError {
    UserError {
        code: ErrorCode::Unsupported,
        message: "This video is no longer on the page.".to_owned(),
        detail: Some(row.url.clone()),
    }
}

/// Data of the video number `item` of a page with several videos, from the analysis of the page.
/// Returns its title.
async fn save_item_info(
    inner: &Inner,
    row: &DownloadRow,
    list: PlaylistInfo,
    item: u32,
) -> Result<String, JobEnd> {
    let Some(entry) = list
        .entries
        .into_iter()
        .find(|entry| marked_item(&entry.url).is_some_and(|(_, number)| number == item))
    else {
        return Err(JobEnd::Failed(item_gone(row)));
    };
    let title = entry
        .title
        .unwrap_or_else(|| format!("{} ({item})", list.title));
    let update = MediaInfoUpdate {
        extractor: Some(list.extractor),
        media_id: Some(entry.id),
        title: Some(title.clone()),
        uploader: entry.uploader.or(list.uploader),
        duration_s: entry.duration_s,
        thumbnail_url: entry.thumbnail,
        media_url: None,
    };
    if let Err(err) = inner.store.set_media_info(&row.id, &update).await {
        log::warn!("download {}: analysis data not saved: {err}", row.id);
    }
    Ok(title)
}

/// Message when neither yt-dlp nor the automatic search finds the video.
pub(crate) const PAGE_SEARCH_FAILED: &str = "Site not supported and the video could not be found in the page automatically: use \"Analyze\", which lets you start the video in a window.";

/// Message when a retry does not find again the video that was in the page.
const PAGE_REFIND_FAILED: &str = "The video could not be found in the page again: use \"Analyze\", which lets you start the video in a window.";

/// Analysis of a job: yt-dlp and, if the site is not supported or yt-dlp finds only a video
/// embedded from another site, an automatic search in the page (never visible windows).
/// Also returns the address of the found video, to download instead of the link.
///
/// With `again` the video was already found in this page: the search also covers what "Analyze"
/// covers, and if it finds nothing the job fails rather than taking something else.
async fn analyze_with_page(
    inner: &Inner,
    url: &str,
    tools: &AnalyzeTools,
    again: bool,
) -> (Result<Analysis, UserError>, Option<String>) {
    let original = analyze(url, tools).await;
    let need = if again {
        analyze_capture_need(url, &original)
    } else {
        capture_need(url, &original)
    };
    let Some(search) = inner
        .config
        .page_search
        .as_ref()
        .filter(|_| need != CaptureNeed::No)
    else {
        return (original, None);
    };
    let report = search
        .find_video(url.to_owned(), tools.proxy.clone(), need)
        .await;
    // With nobody watching, for an unsupported link only the main video counts: a short side
    // clip (ad, background) does not become "the episode".
    let report = report.filter(|r| !needs_user(need, Some(r)));
    let Some((report, candidate)) = report
        .as_ref()
        .and_then(|report| chosen_candidate(need, &original, report).map(|c| (report, c)))
    else {
        return (not_found(original, again), None);
    };
    match analyze(&candidate.url, &tools_for(url, &candidate.url, tools)).await {
        Ok(Analysis {
            result: AnalyzeResult::Video(mut info),
            choices,
        }) => {
            apply_page(&mut info, report, candidate);
            let found = Analysis {
                result: AnalyzeResult::Video(info),
                choices,
            };
            (Ok(found), Some(candidate.url.clone()))
        }
        Ok(_) => {
            log::warn!("video search: the found address is a playlist, ignored");
            (not_found(original, again), None)
        }
        Err(err) => {
            log::warn!(
                "video search: analysis of the found address failed: {}",
                err.message
            );
            (not_found(original, again), None)
        }
    }
}

/// An unsupported link for which the search found nothing: the message explains how to do it
/// by hand.
fn not_found(original: Result<Analysis, UserError>, again: bool) -> Result<Analysis, UserError> {
    if again {
        let (code, detail) = match original {
            Ok(_) => (ErrorCode::Unsupported, None),
            Err(err) => (err.code, err.detail),
        };
        return Err(UserError {
            code,
            message: PAGE_REFIND_FAILED.to_owned(),
            detail,
        });
    }
    original.map_err(|err| {
        if err.code == ErrorCode::Unsupported {
            UserError {
                message: PAGE_SEARCH_FAILED.to_owned(),
                ..err
            }
        } else {
            err
        }
    })
}

/// Completes when there is an intent. If the sender is gone it waits forever (the job is
/// interrupted anyway by whoever removed it from the map).
async fn wait_intent(intent: &mut watch::Receiver<Option<Intent>>) {
    if intent.wait_for(Option::is_some).await.is_err() {
        std::future::pending::<()>().await;
    }
}

/// Process start. First, inside the control lock: if there is already an intent the process
/// does not start; after an analysis `StartDownload` applies. The spawn happens **outside** the
/// control lock. Then, inside the lock again, the `KillHandle` enters the map and, if an intent
/// arrived in the meantime, the process is terminated: the outcome is still decided by the
/// normal read (terminated by us → intent; exited on its own → natural outcome).
async fn start_download(
    inner: &Inner,
    id: &DownloadId,
    spec: CommandSpec,
) -> Result<RunningProcess, JobEnd> {
    {
        let mut control = inner.control.lock().await;
        let Some(job) = control.active.get_mut(id) else {
            // Only `finish` or `shutdown` removes the entry, and `shutdown` has already written
            // the state and interrupted the task: the process does not start.
            missing_entry(&control, id, "before start");
            return Err(JobEnd::Interrupted);
        };
        if job.intent.borrow().is_some() {
            return Err(JobEnd::Interrupted);
        }
        if job.status == DownloadStatus::Analyzing {
            let Ok(to) = dv_core::state::transition(job.status, DownloadEvent::StartDownload)
            else {
                return Err(JobEnd::Interrupted);
            };
            if let Err(err) = inner.store.set_status(id, to, None, crate::now_ms()).await {
                log::error!("download {id}: writing state {to:?} failed: {err}");
            }
            job.status = to;
            inner.emit(SinkEvent::Status(id.clone(), to, None, None, false));
        }
    }

    let process = RunningProcess::spawn(spec)
        .await
        .map_err(|err| JobEnd::Failed(process_error(&err)))?;

    let mut control = inner.control.lock().await;
    if let Some(job) = control.active.get_mut(id) {
        job.kill = Some(process.kill_handle());
        if job.intent.borrow().is_some()
            && let Err(err) = process.kill_tree()
        {
            log::warn!("download {id}: terminating the process failed: {err}");
        }
        return Ok(process);
    }
    // Entry removed by `shutdown` during the spawn (see above): the process does not stay alive.
    missing_entry(&control, id, "after start");
    drop(control);
    let _ = process.kill_tree();
    let _ = process.wait().await;
    Err(JobEnd::Interrupted)
}

/// Job entry missing from the map: normal if `shutdown` already removed it (writing its state),
/// otherwise a logic error.
fn missing_entry(control: &crate::Control, id: &DownloadId, when: &str) {
    if control.shutting_down {
        log::debug!("download {id}: job entry already removed by shutdown ({when})");
    } else {
        log::error!("download {id}: job entry missing {when}");
    }
}

/// First `DVPP`: `StartPostprocess`, inside the control lock.
async fn start_postprocess(inner: &Inner, id: &DownloadId) {
    let mut control = inner.control.lock().await;
    let Some(job) = control.active.get_mut(id) else {
        return;
    };
    let Ok(to) = dv_core::state::transition(job.status, DownloadEvent::StartPostprocess) else {
        return;
    };
    if let Err(err) = inner.store.set_status(id, to, None, crate::now_ms()).await {
        log::error!("download {id}: writing state {to:?} failed: {err}");
    }
    job.status = to;
    inner.emit(SinkEvent::Status(id.clone(), to, None, None, false));
}

/// Records an internal intent (stall) as a command would.
async fn request_intent(inner: &Inner, id: &DownloadId, intent: Intent) {
    let control = inner.control.lock().await;
    if let Some(job) = control.active.get(id) {
        job.request(id, intent);
    }
}

/// [`parse_line`], except for the lines that yt-dlp prints only on stdout: on stderr it also writes
/// text that comes from sites (warnings, error messages), which stays an ordinary stderr line.
/// - `DVFILE` and `DVLIST` (`--print`): there they are not our final path nor the size of the list,
///   and must neither delete files nor change the outcome.
/// - `DVPROG` (`out` stream): it could falsify progress and phase.
///
/// `DVPP` instead comes from `to_screen`, which with `--print` (hence `--quiet`) writes to stderr:
/// it stays accepted from there; at most it changes the displayed phase, not files or the outcome.
fn classify_line(id: &DownloadId, text: &str, from_stderr: bool) -> ProgressLine {
    let parsed = parse_line(text);
    let stdout_only = match parsed {
        ProgressLine::FinalPath(_) => "DVFILE",
        ProgressLine::ListSize(_) => "DVLIST",
        ProgressLine::Download(_) => "DVPROG",
        ProgressLine::Postprocess(_) | ProgressLine::Other => return parsed,
    };
    if from_stderr {
        log::warn!("download {id}: {stdout_only} line on stderr ignored");
        return ProgressLine::Other;
    }
    parsed
}

/// Reads all yt-dlp lines until the streams close, then decides the outcome.
async fn read_download(
    inner: &Inner,
    row: &DownloadRow,
    streams: u32,
    mut process: RunningProcess,
) -> JobEnd {
    let id = &row.id;
    let stall_timeout = inner.config.stall_timeout;
    let mut tracker = ProgressTracker::new(streams);
    let mut reporter = Reporter::new(id.clone());
    let mut stderr_tail: VecDeque<String> = VecDeque::with_capacity(MAX_STDERR_LINES);
    let mut phase = ProgressPhase::Download;
    let mut final_path: Option<String> = None;
    // `DVFILE` outside the download folder: the job fails and the file is deleted, unless it
    // already existed before the download was queued.
    let mut escaped_path: Option<PathBuf> = None;
    // Videos at the address; the ones that the analysis told apart are complete on their own.
    let mut videos = 1;
    let is_item = marked_item(&row.url).is_some();
    // Queue time, not the time of this attempt: with `--continue` the `.part` (and thus the
    // creation date of the final file) may date back to an earlier attempt.
    let started = u64::try_from(row.created_at).map_or_else(
        |_| SystemTime::now(),
        |ms| SystemTime::UNIX_EPOCH + Duration::from_millis(ms),
    );
    let allowed_dir = expected_dir(&row.output_dir, row.playlist.as_ref());
    let mut stall_armed = true;
    let stall = tokio::time::sleep(stall_timeout);
    tokio::pin!(stall);

    loop {
        tokio::select! {
            line = process.next_line() => {
                let Some(line) = line else { break };
                stall.as_mut().reset(Instant::now() + stall_timeout);
                let from_stderr = matches!(line, OutputLine::Stderr(_));
                let text = line.into_text();
                let parsed = classify_line(id, &text, from_stderr);
                match &parsed {
                    ProgressLine::ListSize(Some(count)) if !is_item => videos = *count,
                    ProgressLine::ListSize(None) if !is_item => {
                        log::warn!("download {id}: first video of a list of unknown length");
                    }
                    ProgressLine::FinalPath(path) => {
                        if is_within(&allowed_dir, Path::new(path)) {
                            final_path = Some(path.clone());
                            if let Err(err) = inner.store.set_output_path(id, path).await {
                                log::warn!("download {id}: final path not saved: {err}");
                            }
                        } else {
                            log::error!(
                                "download {id}: final path {path} outside {}",
                                allowed_dir.display()
                            );
                            escaped_path = Some(PathBuf::from(path));
                        }
                    }
                    ProgressLine::Other if from_stderr => {
                        log::debug!("yt-dlp [{id}]: {}", redact_urls(&text));
                        if stderr_tail.len() == MAX_STDERR_LINES {
                            stderr_tail.pop_front();
                        }
                        stderr_tail.push_back(text);
                    }
                    _ => {}
                }
                let snapshot = tracker.update(&parsed);
                // The tracker decides the phase, not the line: a `DVPP` of the `before_dl` stage
                // (subtitle conversion) arrives before the streams are downloaded.
                if phase == ProgressPhase::Download
                    && tracker.phase() == ProgressPhase::Postprocess
                {
                    phase = ProgressPhase::Postprocess;
                    start_postprocess(inner, id).await;
                }
                if let Some(snapshot) = snapshot {
                    reporter.offer(inner, snapshot).await;
                }
            }
            // Stall: only in the download phase; no limit during post-processing.
            () = &mut stall, if stall_armed && phase == ProgressPhase::Download => {
                stall_armed = false;
                log::warn!("download {id}: no data from yt-dlp for {stall_timeout:?}");
                request_intent(inner, id, Intent::Stall).await;
            }
        }
    }

    let end = match process.wait().await {
        // `DVFILE` (`after_move`) is yt-dlp's last step: the final file is complete and in
        // place. If we terminate it afterwards, we were only interrupting its shutdown (which on
        // Windows takes milliseconds): the download is finished, like a spontaneous exit.
        // This holds as long as `download_args` does not add postprocessors of the
        // `after_video` stage (e.g. `--exec after_video`, `--split-chapters`), which run after
        // `after_move`.
        Ok(exit) if exit.killed && final_path.is_some() => JobEnd::Complete(None),
        // Terminated by us before it exited on its own: the intent applies.
        Ok(exit) if exit.killed => JobEnd::Interrupted,
        // Exited on its own: natural outcome, even if an intent arrived in the meantime.
        Ok(exit) if exit.success() => JobEnd::Complete(None),
        Ok(exit) => JobEnd::Failed(failure(&stderr_tail, exit.code)),
        Err(err) => JobEnd::Failed(process_error(&err)),
    };
    let end = match (end, &final_path) {
        (JobEnd::Complete(_), Some(path)) => verify_output(inner, row, path, started).await,
        (end, _) => end,
    };
    let end = match end {
        JobEnd::Complete(_) if videos > 1 => JobEnd::Failed(truncated_list(videos)),
        end => end,
    };
    let end = match escaped_path {
        Some(path) => reject_escaped(id, &path, started).await,
        None => end,
    };
    reporter
        .finish(inner, matches!(end, JobEnd::Complete(_)))
        .await;
    end
}

/// The address turned out to be a list, of which only the first video was taken: a failure,
/// otherwise the user would believe they have everything (the parts of one video are a list too).
/// The file stays, and a retry does not download it again.
fn truncated_list(videos: u32) -> UserError {
    UserError {
        code: ErrorCode::Unsupported,
        message: format!(
            "The link contains {videos} videos and only the first one was downloaded: use \
             \"Analyze\" to choose the others."
        ),
        detail: None,
    }
}

/// Error for a final file outside the download folder.
const OUTSIDE_MESSAGE: &str = "File path outside the download folder";

/// A file written outside the download folder (e.g. a filename template field that evaluates
/// to `..`) is not kept, whatever the process outcome. But if a file was already at that path
/// before the job (yt-dlp does not download it again, "has already been downloaded", and still
/// prints `DVFILE`), it is not ours: it is not deleted. The job fails in both cases.
async fn reject_escaped(id: &DownloadId, path: &Path, started: SystemTime) -> JobEnd {
    if created_before(path, started).await {
        log::error!(
            "download {id}: {} already existed before the job, not deleting it",
            path.display()
        );
    } else {
        fsutil::remove_file(path).await;
    }
    JobEnd::Failed(UserError {
        code: ErrorCode::WriteFailed,
        message: OUTSIDE_MESSAGE.to_owned(),
        detail: Some(path.display().to_string()),
    })
}

/// Margin on the queue time: covers the granularity of file dates (2 s on FAT, the system tick
/// on NTFS).
const PREEXISTING_MARGIN: Duration = Duration::from_secs(2);

/// `true` if the file at `path` was created before `started` (minus [`PREEXISTING_MARGIN`]),
/// i.e. it already existed before the job. The creation date is used, which `rename` preserves
/// and `--mtime` does not touch; where missing, the modification date. If the dates cannot be
/// read (but the file exists) it counts as preexisting: when in doubt nothing is deleted.
async fn created_before(path: &Path, started: SystemTime) -> bool {
    let meta = match tokio::fs::metadata(path).await {
        Ok(meta) => meta,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return false,
        Err(_) => return true,
    };
    let Ok(born) = meta.created().or_else(|_| meta.modified()) else {
        return true;
    };
    started
        .checked_sub(PREEXISTING_MARGIN)
        .is_some_and(|limit| born < limit)
}

/// Folder where the final file must be: the download's one or, for a playlist item, its
/// subfolder (like the `-P` of `download_args`).
fn expected_dir(output_dir: &str, playlist: Option<&dv_core::PlaylistRef>) -> PathBuf {
    let base = PathBuf::from(output_dir);
    match playlist {
        Some(playlist) => base.join(dv_core::safe_dir_name(&playlist.title)),
        None => base,
    }
}

/// Absolute path without `.` and `..`, computed on the text: it does not follow links and does
/// not touch the disk (the file may no longer exist).
fn normalize(path: &Path) -> Option<PathBuf> {
    let absolute = std::path::absolute(path).ok()?;
    let mut normal = PathBuf::new();
    for component in absolute.components() {
        match component {
            Component::CurDir => {}
            Component::ParentDir => {
                // `..` beyond the root: stays at the root, as the system does.
                if matches!(normal.components().next_back(), Some(Component::Normal(_))) {
                    normal.pop();
                }
            }
            other => normal.push(other),
        }
    }
    Some(normal)
}

/// `true` if `path` (normalized) is inside `dir`, in any folder below it.
/// On Windows names are compared case-insensitively (ASCII).
fn is_within(dir: &Path, path: &Path) -> bool {
    let (Some(dir), Some(path)) = (normalize(dir), normalize(path)) else {
        return false;
    };
    let dir: Vec<Component> = dir.components().collect();
    let path: Vec<Component> = path.components().collect();
    path.len() > dir.len()
        && dir
            .iter()
            .zip(&path)
            .all(|(a, b)| same_component(a.as_os_str(), b.as_os_str()))
}

#[cfg(windows)]
fn same_component(a: &std::ffi::OsStr, b: &std::ffi::OsStr) -> bool {
    a.eq_ignore_ascii_case(b)
}

#[cfg(not(windows))]
fn same_component(a: &std::ffi::OsStr, b: &std::ffi::OsStr) -> bool {
    a == b
}

/// Checks the final file with ffprobe: a blocking problem (unreadable file, missing stream,
/// wrong container) becomes an `FfmpegFailed` error; warnings (cover, metadata) go only to the
/// log. Without a configured `ffprobe` the download stays completed.
///
/// Only an unreadable file is deleted ([`discard_unreadable`]). One that ffprobe could not judge
/// may be good, and one that does not match the request would come back the same.
async fn verify_output(
    inner: &Inner,
    row: &DownloadRow,
    path: &str,
    started: SystemTime,
) -> JobEnd {
    let id = &row.id;
    let Some(ffprobe) = &inner.config.ffprobe else {
        return JobEnd::Complete(None);
    };
    let failed = |message: &str, detail: String| {
        JobEnd::Failed(UserError {
            code: ErrorCode::FfmpegFailed,
            message: message.to_owned(),
            detail: Some(detail),
        })
    };
    let unreadable = async |detail: String| {
        let message = if discard_unreadable(inner, id, path, started).await {
            "The downloaded file is not valid. Retry the download."
        } else {
            "The file is not valid and could not be replaced: delete it, then retry the download."
        };
        failed(message, detail)
    };
    let report = match dv_media::probe(ffprobe, std::path::Path::new(path)).await {
        Ok(report) => report,
        Err(err @ (ProbeError::Invalid(_) | ProbeError::NoStreams)) => {
            return unreadable(err.to_string()).await;
        }
        Err(err) => {
            return failed(
                "The downloaded file could not be checked and was kept: a retry checks it again.",
                err.to_string(),
            );
        }
    };
    let expect = dv_media::Expectations {
        metadata: inner.download_options().embed_metadata,
        // Cover and chapters depend on the container and the video: warnings only, not verified here.
        thumbnail: false,
        chapters: false,
    };
    let problems = dv_media::verify(&report, &row.request, &expect);
    for problem in problems.iter().filter(|p| !p.is_blocking()) {
        // Silence may be a defect of the download; missing tags are not worth a warning.
        let level = if *problem == dv_media::Problem::NoSound {
            log::Level::Warn
        } else {
            log::Level::Info
        };
        log::log!(
            level,
            "download {id}: verification of {path}: {}",
            problem.message()
        );
    }
    let blocking: Vec<String> = problems
        .iter()
        .filter(|p| p.is_blocking())
        .map(dv_media::Problem::message)
        .collect();
    if blocking.is_empty() {
        let silent = problems.contains(&dv_media::Problem::NoSound);
        JobEnd::Complete(silent.then_some(DownloadNotice::NoSound))
    } else if problems.contains(&dv_media::Problem::ZeroDuration) {
        unreadable(blocking.join("; ")).await
    } else {
        failed(
            "The downloaded file is not what was requested. It was kept: downloading it again \
             would give the same result.",
            blocking.join("; "),
        )
    }
}

/// Deletes an unreadable file, `true` if it is gone: yt-dlp does not download again a final file that
/// exists, so every retry would find the same one. A file that was there before the download, or
/// that belongs to another one, is not ours: it stays, and so does the path in the row.
async fn discard_unreadable(
    inner: &Inner,
    id: &DownloadId,
    path: &str,
    started: SystemTime,
) -> bool {
    let file = Path::new(path);
    let of_another = inner.store.is_output_of_another(id, path).await;
    if !matches!(of_another, Ok(false)) || created_before(file, started).await {
        log::warn!("download {id}: unreadable file {path} not created by this download, kept");
        return false;
    }
    fsutil::remove_file(file).await;
    let gone = matches!(tokio::fs::try_exists(file).await, Ok(false));
    if gone && let Err(err) = inner.store.clear_output_path(id).await {
        log::warn!("download {id}: final path not cleared: {err}");
    }
    gone
}

/// End of the job: final state inside the control lock, retry, then cleanup.
async fn finish(inner: &Arc<Inner>, id: &DownloadId, end: JobEnd) {
    let mut control = inner.control.lock().await;
    let Some(job) = control.active.remove(id) else {
        // Entry removed by `shutdown`, which has already written its state (`Paused`).
        missing_entry(&control, id, "at the end");
        return;
    };
    let intent = *job.intent.borrow();
    let notice = match end {
        JobEnd::Complete(notice) => notice,
        _ => None,
    };
    let outcome = decide(end, intent, || stall_error(inner));
    let mut current = job.status;
    // Automatic retry decided **before** emitting the `Error`, so the event says whether one
    // follows (app notifications do not report an error that will be retried).
    let mut retry: Option<(u32, Duration)> = None;
    let count = outcome.events.len();
    for (index, (event, error)) in outcome.events.into_iter().enumerate() {
        if event == DownloadEvent::Fail {
            let code = error.as_ref().map(|e| e.code);
            let attempts = match inner.store.increment_attempts(id).await {
                Ok(value) => Some(value),
                Err(err) => {
                    log::error!("download {id}: attempts not updated: {err}");
                    None
                }
            };
            retry = None;
            if outcome.auto_retry
                && index + 1 == count
                && !control.shutting_down
                && let (Some(code), Some(attempts)) = (code, attempts)
                && let Some(delay) = (inner.config.retry_delay)(code, attempts)
            {
                retry = Some((attempts, delay));
            }
        }
        let will_retry = event == DownloadEvent::Fail && retry.is_some();
        match inner
            .write_final(id, current, event, error, notice, will_retry)
            .await
        {
            Some(reached) => current = reached,
            None => break,
        }
    }
    if current == DownloadStatus::Error
        && let Some((attempts, delay)) = retry
    {
        inner.schedule_retry(&mut control, id, attempts, delay);
    }
    // A slot has been freed.
    inner.wake.notify_one();
    drop(control);

    // Cleanup after writing the state: if `shutdown` interrupted the task earlier, the folder
    // would stay with the job paused (resumable), never the other way round.
    if matches!(current, DownloadStatus::Done | DownloadStatus::Canceled) {
        fsutil::remove_dir(&inner.temp_dir(id)).await;
    }
}

/// Events to apply at the end of a job, in order, and whether automatic retry is allowed.
#[derive(Debug, PartialEq)]
struct Outcome {
    events: Vec<(DownloadEvent, Option<UserError>)>,
    auto_retry: bool,
}

/// Decides the outcome from how the work ended and from the recorded intent.
///
/// - Process exited on its own successfully: `Complete`, the intent is discarded.
/// - Natural failure: `Fail`. If the user cancelled in the meantime, only `Cancel` (they no longer
///   want the download, and an error would be notified); if they paused it stays `Error`, but without
///   automatic retry (the user asked to stop it).
/// - Work interrupted by us: the intent applies (`Stall` → network `Fail`, retryable).
fn decide(end: JobEnd, intent: Option<Intent>, stall: impl FnOnce() -> UserError) -> Outcome {
    let one = |event, error, auto_retry| Outcome {
        events: vec![(event, error)],
        auto_retry,
    };
    match end {
        JobEnd::Complete(_) => one(DownloadEvent::Complete, None, false),
        JobEnd::Failed(error) => match intent {
            Some(Intent::Cancel) => one(DownloadEvent::Cancel, None, false),
            Some(Intent::Pause) => one(DownloadEvent::Fail, Some(error), false),
            Some(Intent::Stall) | None => one(DownloadEvent::Fail, Some(error), true),
        },
        JobEnd::Interrupted => match intent {
            Some(Intent::Cancel) => one(DownloadEvent::Cancel, None, false),
            Some(Intent::Pause) => one(DownloadEvent::Pause, None, false),
            Some(Intent::Stall) => one(DownloadEvent::Fail, Some(stall()), true),
            None => one(
                DownloadEvent::Fail,
                Some(UserError {
                    code: ErrorCode::Unknown,
                    message: user_message(ErrorCode::Unknown).to_owned(),
                    detail: Some("yt-dlp was terminated unexpectedly".to_owned()),
                }),
                true,
            ),
        },
    }
}

fn stall_error(inner: &Inner) -> UserError {
    UserError {
        code: ErrorCode::Network,
        message: user_message(ErrorCode::Network).to_owned(),
        detail: Some(format!(
            "No data from yt-dlp for {} s",
            inner.config.stall_timeout.as_secs()
        )),
    }
}

/// Error for an unsuccessful exit: `classify_stderr`, or `Unknown` without error lines.
fn failure(stderr: &VecDeque<String>, code: Option<i32>) -> UserError {
    if stderr.iter().all(|line| line.trim().is_empty()) {
        return UserError {
            code: ErrorCode::Unknown,
            message: user_message(ErrorCode::Unknown).to_owned(),
            detail: Some(match code {
                Some(code) => format!("yt-dlp exited with code {code}"),
                None => "yt-dlp exited without a code".to_owned(),
            }),
        };
    }
    let text = stderr.iter().map(String::as_str).collect::<Vec<_>>();
    classify_stderr(&text.join("\n"))
}

/// Runner error (missing binary, Job Object): does not depend on the URL.
fn process_error(err: &ProcessError) -> UserError {
    let message = match err {
        ProcessError::ProgramNotFound(_) => YT_DLP_MISSING.to_owned(),
        _ => user_message(ErrorCode::Unknown).to_owned(),
    };
    UserError {
        code: ErrorCode::Unknown,
        message,
        detail: Some(err.to_string()),
    }
}

fn args_error(err: DownloadArgsError) -> UserError {
    match err {
        DownloadArgsError::InvalidUrl(error) => error,
        err @ (DownloadArgsError::Format(_) | DownloadArgsError::InvalidSubtitleLanguage(_)) => {
            UserError {
                code: ErrorCode::Unknown,
                message: user_message(ErrorCode::Unknown).to_owned(),
                detail: Some(err.to_string()),
            }
        }
    }
}

/// Throttles `progress` events and progress writes to the database.
struct Reporter {
    id: DownloadId,
    last_emit: Option<Instant>,
    last_phase: Option<ProgressPhase>,
    /// Last event emitted.
    sent: Option<DownloadProgress>,
    /// Last progress not emitted because of the rate limit.
    pending: Option<DownloadProgress>,
    last_store: Option<Instant>,
    /// Last progress not yet written to the database.
    unsaved: Option<DownloadProgress>,
}

impl Reporter {
    fn new(id: DownloadId) -> Self {
        Self {
            id,
            last_emit: None,
            last_phase: None,
            sent: None,
            pending: None,
            last_store: None,
            unsaved: None,
        }
    }

    async fn offer(&mut self, inner: &Inner, snapshot: Snapshot) {
        let progress = snapshot.into_event(self.id.clone());
        let now = Instant::now();
        let phase_changed = self.last_phase != Some(progress.phase);
        let due = self
            .last_emit
            .is_none_or(|last| now.duration_since(last) >= inner.config.progress_interval);
        if phase_changed || due {
            self.send(inner, progress.clone(), now);
        } else {
            self.pending = Some(progress.clone());
        }

        let store_due = self
            .last_store
            .is_none_or(|last| now.duration_since(last) >= inner.config.store_progress_interval);
        if phase_changed || store_due {
            self.last_store = Some(now);
            self.unsaved = None;
            if let Err(err) = inner.store.set_progress(&progress).await {
                log::warn!("download {}: progress not saved: {err}", self.id);
            }
        } else {
            self.unsaved = Some(progress);
        }
    }

    fn send(&mut self, inner: &Inner, progress: DownloadProgress, now: Instant) {
        self.last_emit = Some(now);
        self.last_phase = Some(progress.phase);
        self.pending = None;
        self.sent = Some(progress.clone());
        inner.emit(SinkEvent::Progress(progress));
    }

    /// Final event: the last held-back progress and, on a successful download, `progress == 1`.
    async fn finish(&mut self, inner: &Inner, success: bool) {
        let mut last = self.pending.take();
        if success {
            let base = last.clone().or_else(|| self.sent.clone());
            if let Some(mut progress) = base
                && progress.progress < 1.0
            {
                progress.progress = 1.0;
                last = Some(progress);
            }
        }
        if let Some(progress) = last {
            self.send(inner, progress, Instant::now());
        }
        // On a successful download `set_status(Done)` already brings progress to 1.
        if !success
            && let Some(progress) = self.unsaved.take()
            && let Err(err) = inner.store.set_progress(&progress).await
        {
            log::warn!("download {}: progress not saved: {err}", self.id);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn failure(code: ErrorCode) -> UserError {
        UserError {
            code,
            message: "m".to_owned(),
            detail: None,
        }
    }

    fn stall() -> UserError {
        failure(ErrorCode::Network)
    }

    fn events(outcome: &Outcome) -> Vec<DownloadEvent> {
        outcome.events.iter().map(|(event, _)| *event).collect()
    }

    const INTENTS: [Option<Intent>; 4] = [
        None,
        Some(Intent::Stall),
        Some(Intent::Pause),
        Some(Intent::Cancel),
    ];

    #[test]
    fn natural_success_discards_any_intent() {
        for intent in INTENTS {
            let outcome = decide(JobEnd::Complete(None), intent, stall);
            assert_eq!(events(&outcome), [DownloadEvent::Complete], "{intent:?}");
            assert!(!outcome.auto_retry);
        }
    }

    #[test]
    fn natural_failure_with_pending_cancel_ends_canceled_without_retry() {
        let outcome = decide(
            JobEnd::Failed(failure(ErrorCode::Network)),
            Some(Intent::Cancel),
            stall,
        );
        assert_eq!(events(&outcome), [DownloadEvent::Cancel]);
        assert!(!outcome.auto_retry);
    }

    #[test]
    fn natural_failure_with_pending_pause_stays_error_without_retry() {
        let outcome = decide(
            JobEnd::Failed(failure(ErrorCode::Network)),
            Some(Intent::Pause),
            stall,
        );
        assert_eq!(events(&outcome), [DownloadEvent::Fail]);
        assert!(!outcome.auto_retry);
    }

    #[test]
    fn natural_failure_without_user_intent_may_retry() {
        for intent in [None, Some(Intent::Stall)] {
            let outcome = decide(JobEnd::Failed(failure(ErrorCode::Network)), intent, stall);
            assert_eq!(events(&outcome), [DownloadEvent::Fail], "{intent:?}");
            assert!(outcome.auto_retry);
        }
    }

    #[test]
    fn interrupted_work_applies_the_intent() {
        let cases = [
            (Some(Intent::Cancel), DownloadEvent::Cancel, false),
            (Some(Intent::Pause), DownloadEvent::Pause, false),
            (Some(Intent::Stall), DownloadEvent::Fail, true),
            (None, DownloadEvent::Fail, true),
        ];
        for (intent, event, retry) in cases {
            let outcome = decide(JobEnd::Interrupted, intent, stall);
            assert_eq!(events(&outcome), [event], "{intent:?}");
            assert_eq!(outcome.auto_retry, retry, "{intent:?}");
        }
        let stalled = decide(JobEnd::Interrupted, Some(Intent::Stall), stall);
        assert_eq!(
            stalled.events[0].1.as_ref().map(|e| e.code),
            Some(ErrorCode::Network)
        );
    }

    #[test]
    fn final_path_containment() {
        let dir = std::env::temp_dir().join("dv-out");
        let sep = std::path::MAIN_SEPARATOR;
        let inside = |rel: &str| is_within(&dir, &dir.join(rel));
        assert!(inside("a.mp4"));
        assert!(inside(&format!("sub{sep}a.mp4")));
        assert!(inside(&format!("sub{sep}..{sep}a.mp4")));
        assert!(inside(&format!(".{sep}a.mp4")));
        assert!(!inside(&format!("..{sep}a.mp4")));
        assert!(!inside(&format!("sub{sep}..{sep}..{sep}a.mp4")));
        assert!(!inside(&format!("..{sep}dv-out-other{sep}a.mp4")));
        // The folder itself is not a file inside the folder.
        assert!(!is_within(&dir, &dir));
        assert!(!inside("."));
        // A textual prefix is not enough: `dv-out2` is not inside `dv-out`.
        assert!(!is_within(
            &dir,
            &dir.with_file_name("dv-out2").join("a.mp4")
        ));
        // `..` in the expected folder is normalized the same way.
        let dotted = dir.join("x").join("..");
        assert!(is_within(&dotted, &dir.join("a.mp4")));
    }

    #[cfg(windows)]
    #[test]
    fn final_path_containment_ignores_ascii_case_on_windows() {
        assert!(is_within(
            Path::new(r"C:\Users\user\Videos"),
            Path::new(r"c:\users\user\VIDEOS\a.mp4")
        ));
        assert!(!is_within(
            Path::new(r"C:\Users\user\Videos"),
            Path::new(r"C:\Users\user\Videos\..\..\a.mp4")
        ));
    }

    #[test]
    fn expected_dir_uses_the_playlist_subfolder() {
        assert_eq!(expected_dir("out", None), PathBuf::from("out"));
        let playlist = dv_core::PlaylistRef {
            title: "List: demo?".to_owned(),
            index: 1,
            count: 2,
        };
        assert_eq!(
            expected_dir("out", Some(&playlist)),
            Path::new("out").join("List_ demo_")
        );
    }

    #[test]
    fn every_outcome_is_a_valid_path_from_every_running_state() {
        for from in [
            DownloadStatus::Analyzing,
            DownloadStatus::Downloading,
            DownloadStatus::Postprocessing,
        ] {
            for intent in INTENTS {
                for end in [
                    JobEnd::Failed(failure(ErrorCode::Unknown)),
                    JobEnd::Interrupted,
                ] {
                    let mut state = from;
                    for (event, _) in decide(end, intent, stall).events {
                        state = dv_core::state::transition(state, event)
                            .unwrap_or_else(|err| panic!("{from:?} {intent:?}: {err}"));
                    }
                }
                if from != DownloadStatus::Analyzing {
                    let outcome = decide(JobEnd::Complete(None), intent, stall);
                    assert!(dv_core::state::transition(from, outcome.events[0].0).is_ok());
                }
            }
        }
    }
}
