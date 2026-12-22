//! Channel/playlist subscriptions with periodic checks.
//!
//! - [`Checker::check_id`] runs **one** check: it reads the feed, picks the new items
//!   with [`dv_core::subscription::select_new`], queues them and records the outcome.
//! - [`Scheduler`] is the periodic task: every minute it checks the due subscriptions, one
//!   at a time, and it can be woken for a specific subscription.
//!
//! # Order "enqueue" → "record as seen"
//! Items are enqueued **first** (`enqueue_many` is all or nothing) and the seen ids are recorded
//! **afterwards**. If the queue fails nothing is recorded: the next check retries with the same
//! items, and none is silently lost. The opposite risk (recording and then failing to enqueue)
//! would lose them forever. The price is a possible duplicate, only if the app dies, or the
//! database fails, exactly between the two writes.

use std::collections::HashSet;
use std::future::Future;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use dv_core::download::safe_dir_name;
use dv_core::subscription::{CHECK_WINDOW, FeedItem, select_new};
use dv_core::{
    ErrorCode, FormatRequest, NewDownload, Settings, Subscription, SubscriptionChecked,
    SubscriptionId, UserError,
};
use dv_extractor::analyze::AnalyzeTools;
use dv_extractor::feed::{Feed, FeedError, fetch_feed};
use dv_queue::Queue;
use dv_store::{ItemsKnown, Store, StoreError, SubscriptionRecord};
use tokio::sync::{Mutex, mpsc};
use tokio::task::JoinHandle;

/// Default interval between two passes of the periodic task.
pub const TICK: Duration = Duration::from_secs(60);

/// Longest wait before checking again after a passing failure (no network at startup): the interval
/// can be a week.
const RETRY_AFTER_M: u32 = 15;

/// What the checks ask of the app that hosts them.
pub trait SubsHost: Send + Sync + 'static {
    /// Current settings (default folder, proxy), read at every check.
    fn settings(&self) -> impl Future<Output = Settings> + Send;
    /// A check finished (successful or not).
    fn checked(&self, event: &SubscriptionChecked);
}

/// Errors that prevent running or saving a check (an unreadable feed is not one:
/// it ends up in `last_error`).
#[derive(Debug, thiserror::Error)]
pub enum SubsError {
    #[error(transparent)]
    Store(#[from] StoreError),
    #[error("subscription not found: {0}")]
    NotFound(SubscriptionId),
    /// The feed was read and the new items are in the queue, but the outcome was not saved.
    #[error("outcome of the check not saved: {source}")]
    NotSaved { queued: u32, source: StoreError },
}

impl SubsError {
    /// Downloads queued before the failure.
    pub fn queued(&self) -> u32 {
        match self {
            Self::NotSaved { queued, .. } => *queued,
            Self::Store(_) | Self::NotFound(_) => 0,
        }
    }
}

/// Runs the checks. Checks are **serialized**: one at a time, across the periodic task,
/// "check now" and the first check of a new subscription.
pub struct Checker<H> {
    store: Store,
    queue: Queue,
    tools: AnalyzeTools,
    host: H,
    gate: Mutex<()>,
}

impl<H> std::fmt::Debug for Checker<H> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Checker").finish_non_exhaustive()
    }
}

impl<H: SubsHost> Checker<H> {
    /// `tools` are the yt-dlp binaries; the proxy comes from the settings at every check.
    pub fn new(store: Store, queue: Queue, tools: AnalyzeTools, host: H) -> Self {
        Self {
            store,
            queue,
            tools,
            host,
            gate: Mutex::new(()),
        }
    }

    /// Checks subscription `id` (after waiting for its turn) and returns the outcome.
    ///
    /// With `only_if_due` it skips (`Ok(None)`) a subscription that is no longer active or was
    /// already checked in the meantime: this serves the periodic task, which picks the list
    /// before waiting for its turn. The first check is the one of a subscription that has no
    /// title yet.
    pub async fn check_id(
        &self,
        id: &SubscriptionId,
        only_if_due: bool,
    ) -> Result<Option<SubscriptionChecked>, SubsError> {
        let _turn = self.gate.lock().await;
        let record = self
            .store
            .get_subscription(id)
            .await?
            .ok_or_else(|| SubsError::NotFound(id.clone()))?;
        let sub = &record.subscription;
        if only_if_due && !record.is_due(now_ms()) {
            return Ok(None);
        }
        let first_check = sub.title.is_none();
        let checked = self.run(&record, first_check).await?;
        self.host.checked(&checked);
        Ok(Some(checked))
    }

    async fn run(
        &self,
        record: &SubscriptionRecord,
        first_check: bool,
    ) -> Result<SubscriptionChecked, SubsError> {
        let sub = &record.subscription;
        let settings = self.host.settings().await;
        let mut tools = self.tools.clone();
        tools.proxy.clone_from(&settings.proxy);

        let (title, new_items) = match self.collect(record, first_check, &settings, &tools).await {
            Ok(done) => done,
            Err(FeedError { error, passing }) => {
                let now = now_ms();
                let retry_at =
                    passing.then(|| now + i64::from(sub.check_every_m.min(RETRY_AFTER_M)) * 60_000);
                self.store
                    .record_check(&sub.id, now, Some(&error), 0, None, retry_at)
                    .await?;
                return Ok(SubscriptionChecked {
                    id: sub.id.clone(),
                    new_items: 0,
                    error: Some(error),
                });
            }
        };
        self.store
            .record_check(&sub.id, now_ms(), None, new_items, Some(&title), None)
            .await
            .map_err(|source| SubsError::NotSaved {
                queued: new_items,
                source,
            })?;
        Ok(SubscriptionChecked {
            id: sub.id.clone(),
            new_items,
            error: None,
        })
    }

    /// Reads the feed, enqueues and records. Returns the title and the number of queued items.
    async fn collect(
        &self,
        record: &SubscriptionRecord,
        first_check: bool,
        settings: &Settings,
        tools: &AnalyzeTools,
    ) -> Result<(String, u32), FeedError> {
        let sub = &record.subscription;
        let feed = fetch_feed(&sub.url, tools).await?;
        let title = feed
            .title
            .clone()
            .or_else(|| sub.title.clone())
            .unwrap_or_else(|| sub.url.clone());

        // Without the upcoming ones: see `select_new`.
        let all_ids: Vec<String> = feed
            .items
            .iter()
            .filter(|item| !item.upcoming)
            .map(|item| item.id.clone())
            .collect();
        let seen = self
            .store
            .seen_among(&sub.id, &all_ids)
            .await
            .map_err(|err| internal_error(&err))?;
        // Without a title but with recorded items: the outcome of the first check was not saved.
        let first_check = first_check && seen.is_empty();
        let unrecorded = all_ids.len() - seen.len();
        let chosen = select_new(
            candidates(&feed, first_check, record.items_known, unrecorded),
            |id| seen.contains(id),
            first_check,
            record.download_latest,
            sub.skip_shorts,
            sub.skip_live,
        );
        let downloads = build_downloads(&chosen, sub, &title, &output_dir(sub, settings, &title));
        let queued = downloads.len();
        if !downloads.is_empty() {
            self.queue
                .enqueue_many(downloads)
                .await
                .map_err(|err| internal_error(&err))?;
        }
        // After the queue: see the module documentation.
        self.store
            .mark_items_seen(&sub.id, &all_ids, now_ms())
            .await
            .map_err(|err| internal_error(&err))?;
        let known = known_after(&feed, first_check, record.items_known);
        if known != record.items_known {
            self.store
                .set_items_known(&sub.id, known)
                .await
                .map_err(|err| internal_error(&err))?;
        }
        Ok((title, u32::try_from(queued).unwrap_or(u32::MAX)))
    }

    /// Subscriptions due now (active, never checked or with the interval elapsed).
    pub async fn due(&self) -> Result<Vec<SubscriptionId>, SubsError> {
        let due = self.store.due_subscriptions(now_ms()).await?;
        Ok(due.into_iter().map(|r| r.subscription.id).collect())
    }
}

/// Items that a check may queue.
///
/// A subscription made when only the first items of a list were read knows none of the others: on
/// its first whole read only those first ones count, as before, and the rest is just recorded. A
/// video added elsewhere in the list since the last check cannot be told from the old ones, and is
/// not downloaded. The same goes for a list whose previous read may have lost a page, if too many
/// items look new: a few are the news of a list that hides some of its videos.
fn candidates(feed: &Feed, first_check: bool, known: ItemsKnown, unrecorded: usize) -> &[FeedItem] {
    let knows_all = match known {
        ItemsKnown::All => true,
        ItemsKnown::Incomplete => unrecorded <= CHECK_WINDOW as usize,
        ItemsKnown::First => false,
    };
    if first_check || knows_all || !feed.whole {
        &feed.items
    } else {
        feed.first_listed()
    }
}

/// What the subscription knows after recording the items of `feed`.
fn known_after(feed: &Feed, first_check: bool, before: ItemsKnown) -> ItemsKnown {
    // An empty answer proves nothing for a subscription that already knows some items.
    if !feed.whole || (feed.items.is_empty() && !first_check) || before == ItemsKnown::All {
        before
    } else if feed.incomplete {
        ItemsKnown::Incomplete
    } else {
        ItemsKnown::All
    }
}

fn internal_error(err: &dyn std::fmt::Display) -> UserError {
    UserError {
        code: ErrorCode::Unknown,
        message: "Could not queue the new items: try again later.".to_owned(),
        detail: Some(err.to_string()),
    }
}

/// Base folder (the subscription's, then the settings', then `Videos\downVID`) plus a
/// subfolder named after the channel.
fn output_dir(sub: &Subscription, settings: &Settings, title: &str) -> String {
    let base = sub
        .output_dir
        .clone()
        .or_else(|| settings.output_dir.clone())
        .map_or_else(default_dir, PathBuf::from);
    base.join(safe_dir_name(title)).display().to_string()
}

/// `%USERPROFILE%\Videos\downVID`.
fn default_dir() -> PathBuf {
    std::env::var_os("USERPROFILE")
        .map_or_else(PathBuf::new, PathBuf::from)
        .join("Videos")
        .join("downVID")
}

/// The downloads to queue for the chosen items (already in the right order).
fn build_downloads(
    chosen: &[&FeedItem],
    sub: &Subscription,
    channel: &str,
    output_dir: &str,
) -> Vec<NewDownload> {
    chosen
        .iter()
        .map(|item| NewDownload {
            media_url: None,
            url: item.url.clone(),
            extractor: None,
            media_id: Some(item.id.clone()),
            title: item.title.clone(),
            uploader: Some(channel.to_owned()),
            duration_s: item.duration_s,
            thumbnail_url: None,
            request: sub.request.clone(),
            quality_label: Some(quality_label(&sub.request)),
            output_dir: output_dir.to_owned(),
            priority: 0,
            subtitles: sub.subtitles.clone(),
            playlist: None,
        })
        .collect()
}

/// Readable label of the chosen quality, e.g. "1080p" or "MP3 320 kbit/s".
pub fn quality_label(request: &FormatRequest) -> String {
    match request {
        FormatRequest::Video {
            max_height: Some(h),
            ..
        } => format!("{h}p"),
        FormatRequest::Video { .. } => "Best".to_owned(),
        FormatRequest::Audio {
            container,
            bitrate_k,
        } => {
            let name = format!("{container:?}").to_uppercase();
            match bitrate_k {
                Some(k) => format!("{name} {k} kbit/s"),
                None => name,
            }
        }
        FormatRequest::Exact { .. } => "Chosen format".to_owned(),
    }
}

fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| i64::try_from(d.as_millis()).unwrap_or(i64::MAX))
}

/// The periodic task. It stops with [`Scheduler::shutdown`] or when dropped.
#[derive(Debug)]
pub struct Scheduler {
    wake: mpsc::UnboundedSender<SubscriptionId>,
    task: JoinHandle<()>,
}

impl Scheduler {
    /// Starts the task: one pass at once, then one every `tick` ([`TICK`] in the app).
    pub fn spawn<H: SubsHost>(checker: Arc<Checker<H>>, tick: Duration) -> Self {
        let (wake, receiver) = mpsc::unbounded_channel();
        let task = tokio::spawn(run_loop(checker, tick, receiver));
        Self { wake, task }
    }

    /// Has `id` checked right away (as soon as the task finishes the current one).
    pub fn wake(&self, id: SubscriptionId) {
        // If the task has ended there is nothing to wake.
        let _ = self.wake.send(id);
    }

    /// Ends the task (a check in progress is interrupted).
    pub fn shutdown(&self) {
        self.task.abort();
    }
}

impl Drop for Scheduler {
    fn drop(&mut self) {
        self.task.abort();
    }
}

async fn run_loop<H: SubsHost>(
    checker: Arc<Checker<H>>,
    tick: Duration,
    mut receiver: mpsc::UnboundedReceiver<SubscriptionId>,
) {
    let mut woken: Vec<SubscriptionId> = Vec::new();
    loop {
        while let Ok(id) = receiver.try_recv() {
            woken.push(id);
        }
        // (id, only if still due): explicit requests do not have the condition.
        let mut work: Vec<(SubscriptionId, bool)> = woken.drain(..).map(|id| (id, false)).collect();
        match checker.due().await {
            Ok(due) => work.extend(due.into_iter().map(|id| (id, true))),
            Err(err) => log::warn!("due subscriptions could not be read: {err}"),
        }
        let mut done = HashSet::new();
        for (id, only_if_due) in work {
            if !done.insert(id.clone()) {
                continue;
            }
            match checker.check_id(&id, only_if_due).await {
                // `NotFound`: deleted in the meantime.
                Ok(_) | Err(SubsError::NotFound(_)) => {}
                Err(err) => log::warn!("check of subscription {id} was not saved: {err}"),
            }
        }
        tokio::select! {
            () = tokio::time::sleep(tick) => {}
            got = receiver.recv() => match got {
                Some(id) => woken.push(id),
                None => return,
            },
        }
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, reason = "test")]
mod tests {
    use dv_core::{CodecPreference, Container};

    use super::*;

    fn sub(last_check_at: Option<i64>, enabled: bool) -> Subscription {
        Subscription {
            id: SubscriptionId("s".to_owned()),
            url: "https://y/@a".to_owned(),
            title: None,
            request: FormatRequest::Video {
                max_height: Some(720),
                max_fps: None,
                codec: CodecPreference::Any,
                hdr: false,
                container: Container::Mp4,
            },
            subtitles: None,
            output_dir: None,
            check_every_m: 15,
            enabled,
            skip_shorts: false,
            skip_live: false,
            last_check_at,
            last_error: None,
            queued_total: 0,
            created_at: 0,
        }
    }

    #[test]
    fn due_rules() {
        let minute = 60_000;
        let is_due = |last, enabled, retry_at, now| {
            let subscription = sub(last, enabled);
            let record = SubscriptionRecord {
                subscription,
                download_latest: 0,
                retry_at,
                items_known: ItemsKnown::All,
            };
            record.is_due(now)
        };
        assert!(is_due(None, true, None, 0));
        assert!(!is_due(None, false, None, 0));
        assert!(!is_due(Some(0), true, None, 14 * minute));
        assert!(is_due(Some(0), true, None, 15 * minute));
        assert!(!is_due(Some(0), false, None, 99 * minute));
        // A retry replaces the interval, but does not wake a disabled subscription.
        assert!(is_due(Some(0), true, Some(minute), minute));
        assert!(!is_due(Some(0), true, Some(minute), minute - 1));
        assert!(!is_due(Some(0), false, Some(minute), minute));
    }

    #[test]
    fn output_dir_priority_and_channel_folder() {
        let mut s = sub(None, true);
        let settings = Settings {
            output_dir: Some("D:\\Base".to_owned()),
            ..Settings::default()
        };
        assert_eq!(
            PathBuf::from(output_dir(&s, &settings, "The channel: 1/2")),
            PathBuf::from("D:\\Base").join("The channel_ 1_2")
        );
        s.output_dir = Some("E:\\Sub".to_owned());
        assert_eq!(
            PathBuf::from(output_dir(&s, &settings, "Channel")),
            PathBuf::from("E:\\Sub").join("Channel")
        );
        let none = Settings {
            output_dir: None,
            ..Settings::default()
        };
        s.output_dir = None;
        let dir = PathBuf::from(output_dir(&s, &none, "Channel"));
        assert!(dir.ends_with(PathBuf::from("downVID").join("Channel")));
    }

    #[test]
    fn labels() {
        assert_eq!(quality_label(&sub(None, true).request), "720p");
        assert_eq!(
            quality_label(&FormatRequest::Audio {
                container: Container::Mp3,
                bitrate_k: Some(320)
            }),
            "MP3 320 kbit/s"
        );
        assert_eq!(
            quality_label(&FormatRequest::Audio {
                container: Container::Flac,
                bitrate_k: None
            }),
            "FLAC"
        );
    }

    #[test]
    fn downloads_carry_the_subscription_choices() {
        let item = FeedItem {
            id: "abc".to_owned(),
            url: "https://y/watch?v=abc".to_owned(),
            title: Some("Title".to_owned()),
            duration_s: Some(30.0),
            live: false,
            upcoming: false,
        };
        let s = sub(None, true);
        let built = build_downloads(&[&item], &s, "Channel", "C:\\V\\Channel");
        assert_eq!(built.len(), 1);
        let d = &built[0];
        assert_eq!(d.url, item.url);
        assert_eq!(d.media_id.as_deref(), Some("abc"));
        assert_eq!(d.title.as_deref(), Some("Title"));
        assert_eq!(d.uploader.as_deref(), Some("Channel"));
        assert_eq!(d.request, s.request);
        assert_eq!(d.output_dir, "C:\\V\\Channel");
        assert_eq!(d.quality_label.as_deref(), Some("720p"));
        assert!(d.playlist.is_none());
    }
}
