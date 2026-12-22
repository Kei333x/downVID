//! Subscription checks with a fake yt-dlp (`fake-feed`): no network.

#![allow(clippy::unwrap_used, reason = "test")]

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use dv_core::{
    CodecPreference, Container, DownloadFilter, DownloadId, DownloadNotice, DownloadProgress,
    DownloadRow, DownloadStatus, FormatRequest, NewSubscription, Settings, SubscriptionChecked,
    SubscriptionId, UserError,
};
use dv_extractor::analyze::AnalyzeTools;
use dv_queue::{EventSink, Queue, QueueConfig};
use dv_store::Store;
use dv_subs::{Checker, Scheduler, SubsHost};

struct NoSink;

impl EventSink for NoSink {
    fn added(&self, _: &DownloadRow) {}
    fn removed(&self, _: &DownloadId) {}
    fn status(
        &self,
        _: &DownloadId,
        _: DownloadStatus,
        _: Option<&UserError>,
        _: Option<DownloadNotice>,
        _: bool,
    ) {
    }
    fn progress(&self, _: &DownloadProgress) {}
}

struct Host {
    settings: Settings,
    events: Arc<Mutex<Vec<SubscriptionChecked>>>,
}

impl SubsHost for Host {
    async fn settings(&self) -> Settings {
        self.settings.clone()
    }

    fn checked(&self, event: &SubscriptionChecked) {
        self.events.lock().unwrap().push(event.clone());
    }
}

struct Env {
    dir: PathBuf,
    store: Store,
    queue: Queue,
    checker: Arc<Checker<Host>>,
    events: Arc<Mutex<Vec<SubscriptionChecked>>>,
}

static COUNTER: AtomicU32 = AtomicU32::new(0);

impl Env {
    async fn new() -> Env {
        let dir = std::env::temp_dir().join(format!(
            "dv-subs-test-{}-{}",
            std::process::id(),
            COUNTER.fetch_add(1, Ordering::SeqCst)
        ));
        std::fs::create_dir_all(dir.join("tmp")).unwrap();
        let yt_dlp = dir.join("yt-dlp.exe");
        std::fs::copy(env!("CARGO_BIN_EXE_fake-feed"), &yt_dlp).unwrap();
        let tools = AnalyzeTools {
            yt_dlp,
            deno: None,
            ffmpeg: None,
            proxy: None,
            cookies_dir: None,
            temp_dir: None,
        };
        let store = Store::open_in_memory().await.unwrap();
        // No download really starts: the queue only records the rows.
        let mut config = QueueConfig::new(dir.join("tmp"), tools.clone());
        config.max_concurrent = 0;
        let queue = Queue::start(store.clone(), config, Arc::new(NoSink))
            .await
            .unwrap();
        let events = Arc::new(Mutex::new(Vec::new()));
        let host = Host {
            settings: Settings {
                output_dir: Some(dir.join("out").display().to_string()),
                ..Settings::default()
            },
            events: Arc::clone(&events),
        };
        let checker = Arc::new(Checker::new(store.clone(), queue.clone(), tools, host));
        let env = Env {
            dir,
            store,
            queue,
            checker,
            events,
        };
        env.set_feed(&[]);
        env
    }

    /// Feed of the fake yt-dlp: `(id, duration, live)`, most recent first.
    fn set_feed(&self, items: &[(&str, Option<f64>, bool)]) {
        let entries: Vec<serde_json::Value> = items
            .iter()
            .map(|(id, duration, live)| {
                serde_json::json!({
                    "_type": "url", "id": id, "title": format!("Video {id}"),
                    "url": format!("https://www.youtube.com/watch?v={id}"),
                    "duration": duration,
                    "live_status": if *live { "is_live" } else { "not_live" },
                })
            })
            .collect();
        self.set_entries(&entries);
    }

    /// Feed made of the given entries, in the order of the site.
    fn set_entries(&self, entries: &[serde_json::Value]) {
        self.set_list(entries, None);
    }

    /// Like [`Self::set_entries`], for a site that says how many items the list has.
    fn set_list(&self, entries: &[serde_json::Value], count: Option<u32>) {
        let feed = serde_json::json!({
            "_type": "playlist", "title": "Channel - Videos", "entries": entries,
            "playlist_count": count,
        });
        std::fs::write(self.dir.join("feed.json"), feed.to_string()).unwrap();
        let _ = std::fs::remove_file(self.dir.join("error.txt"));
    }

    fn events(&self) -> Vec<SubscriptionChecked> {
        self.events.lock().unwrap().clone()
    }

    fn set_error(&self) {
        self.set_error_line("ERROR: [youtube:tab] x: Unable to download webpage: HTTP Error 503");
    }

    fn set_error_line(&self, line: &str) {
        std::fs::write(self.dir.join("error.txt"), line).unwrap();
    }

    /// Arguments of the last invocation of the fake yt-dlp.
    fn last_args(&self) -> String {
        let args = std::fs::read_to_string(self.dir.join("args.txt")).unwrap();
        args.lines().last().unwrap().to_owned()
    }

    async fn subscribe(&self, latest: u32, skip_shorts: bool, skip_live: bool) -> SubscriptionId {
        self.subscribe_url(
            "https://www.youtube.com/@channel",
            latest,
            skip_shorts,
            skip_live,
        )
        .await
    }

    async fn subscribe_url(
        &self,
        url: &str,
        latest: u32,
        skip_shorts: bool,
        skip_live: bool,
    ) -> SubscriptionId {
        let new = NewSubscription {
            url: url.to_owned(),
            request: FormatRequest::Video {
                max_height: Some(1080),
                max_fps: None,
                codec: CodecPreference::Any,
                hdr: false,
                container: Container::Mp4,
            },
            subtitles: None,
            output_dir: None,
            check_every_m: 15,
            download_latest: latest,
            skip_shorts,
            skip_live,
        };
        self.store
            .insert_subscription(&new, 1)
            .await
            .unwrap()
            .subscription
            .id
    }

    async fn check(&self, id: &SubscriptionId) -> SubscriptionChecked {
        self.checker.check_id(id, false).await.unwrap().unwrap()
    }

    /// Ids of the queued videos, in insertion order.
    async fn queued(&self) -> Vec<String> {
        let page = self
            .store
            .list_downloads(DownloadFilter::All, None, 100)
            .await
            .unwrap();
        page.items
            .iter()
            .rev()
            .map(|row| row.media_id.clone().unwrap())
            .collect()
    }

    async fn seen(&self, id: &SubscriptionId, ids: &[&str]) -> usize {
        let ids: Vec<String> = ids.iter().map(|s| (*s).to_owned()).collect();
        self.store.seen_among(id, &ids).await.unwrap().len()
    }

    async fn finish(self) {
        self.queue.shutdown().await;
        self.store.close().await;
        remove_dir(&self.dir);
    }
}

fn remove_dir(dir: &Path) {
    for _ in 0..40 {
        if std::fs::remove_dir_all(dir).is_ok() {
            return;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
}

const NONE: Option<f64> = None;

#[tokio::test]
async fn first_check_with_zero_latest_only_records() {
    let env = Env::new().await;
    env.set_feed(&[("c", NONE, false), ("b", NONE, false), ("a", NONE, false)]);
    let id = env.subscribe(0, false, false).await;

    let checked = env.check(&id).await;
    assert_eq!((checked.new_items, checked.error.clone()), (0, None));
    assert!(env.queued().await.is_empty());
    assert_eq!(env.seen(&id, &["a", "b", "c"]).await, 3);
    let sub = env
        .store
        .get_subscription(&id)
        .await
        .unwrap()
        .unwrap()
        .subscription;
    assert_eq!(sub.title.as_deref(), Some("Channel"));
    assert!(sub.last_check_at.is_some());
    assert_eq!((sub.queued_total, sub.last_error), (0, None));
    assert_eq!(env.events(), [checked]);

    // The next check queues only the new items, oldest first.
    env.set_feed(&[
        ("e", NONE, false),
        ("d", NONE, false),
        ("c", NONE, false),
        ("b", NONE, false),
        ("a", NONE, false),
    ]);
    let checked = env.check(&id).await;
    assert_eq!(checked.new_items, 2);
    assert_eq!(env.queued().await, ["d", "e"]);
    let rows = env
        .store
        .list_downloads(DownloadFilter::All, None, 10)
        .await
        .unwrap();
    let row = &rows.items[0];
    assert_eq!(row.title.as_deref(), Some("Video e"));
    assert_eq!(row.quality_label.as_deref(), Some("1080p"));
    assert!(
        PathBuf::from(&row.output_dir).ends_with(Path::new("out").join("Channel")),
        "{}",
        row.output_dir
    );
    let sub = env
        .store
        .get_subscription(&id)
        .await
        .unwrap()
        .unwrap()
        .subscription;
    assert_eq!(sub.queued_total, 2);

    // Nothing new: nothing new in the queue.
    assert_eq!(env.check(&id).await.new_items, 0);
    assert_eq!(env.queued().await.len(), 2);
    env.finish().await;
}

#[tokio::test]
async fn first_check_with_two_latest_queues_them_oldest_first() {
    let env = Env::new().await;
    env.set_feed(&[("c", NONE, false), ("b", NONE, false), ("a", NONE, false)]);
    let id = env.subscribe(2, false, false).await;
    assert_eq!(env.check(&id).await.new_items, 2);
    assert_eq!(env.queued().await, ["b", "c"]);
    // "a" too, though not downloaded, is recorded as seen: it will not come back to the queue.
    assert_eq!(env.seen(&id, &["a", "b", "c"]).await, 3);
    assert_eq!(env.check(&id).await.new_items, 0);
    assert_eq!(env.queued().await.len(), 2);
    env.finish().await;
}

#[tokio::test]
async fn shorts_and_live_filters_skip_but_still_record() {
    let env = Env::new().await;
    env.set_feed(&[("old", Some(600.0), false)]);
    let id = env.subscribe(0, true, true).await;
    env.check(&id).await;

    env.set_feed(&[
        ("live", NONE, true),
        ("short", Some(45.0), false),
        ("long", Some(600.0), false),
        ("old", Some(600.0), false),
    ]);
    assert_eq!(env.check(&id).await.new_items, 1);
    assert_eq!(env.queued().await, ["long"]);
    assert_eq!(env.seen(&id, &["live", "short", "long"]).await, 3);
    env.finish().await;
}

#[tokio::test]
async fn feed_error_is_saved_and_queues_nothing() {
    let env = Env::new().await;
    env.set_feed(&[("a", NONE, false)]);
    let id = env.subscribe(1, false, false).await;
    env.set_error();

    let checked = env.check(&id).await;
    assert_eq!(checked.new_items, 0);
    let error = checked.error.clone().unwrap();
    let sub = env
        .store
        .get_subscription(&id)
        .await
        .unwrap()
        .unwrap()
        .subscription;
    assert_eq!(sub.last_error, Some(error));
    assert!(sub.last_check_at.is_some());
    assert_eq!(sub.title, None, "the first check did not succeed");
    assert!(env.queued().await.is_empty());
    assert_eq!(env.seen(&id, &["a"]).await, 0);

    // Once the second succeeds, it still counts as the first check and the error goes away.
    env.set_feed(&[("a", NONE, false)]);
    assert_eq!(env.check(&id).await.new_items, 1);
    let sub = env
        .store
        .get_subscription(&id)
        .await
        .unwrap()
        .unwrap()
        .subscription;
    assert_eq!(sub.last_error, None);
    assert_eq!(env.events().len(), 2);
    env.finish().await;
}

#[tokio::test]
async fn queue_failure_does_not_lose_items() {
    let env = Env::new().await;
    env.set_feed(&[("b", NONE, false), ("a", NONE, false)]);
    let id = env.subscribe(2, false, false).await;
    // Queue closed: `enqueue_many` fails.
    env.queue.shutdown().await;

    let checked = env.check(&id).await;
    assert_eq!(checked.new_items, 0);
    assert!(checked.error.is_some());
    assert_eq!(
        env.seen(&id, &["a", "b"]).await,
        0,
        "nothing recorded as seen"
    );
    let sub = env
        .store
        .get_subscription(&id)
        .await
        .unwrap()
        .unwrap()
        .subscription;
    assert_eq!((sub.queued_total, sub.title), (0, None));
    env.finish().await;
}

#[tokio::test]
async fn only_if_due_skips_fresh_disabled_and_removed() {
    let env = Env::new().await;
    env.set_feed(&[("a", NONE, false)]);
    let id = env.subscribe(0, false, false).await;
    assert!(env.checker.check_id(&id, true).await.unwrap().is_some());
    // Just checked: the interval (15 minutes) has not elapsed.
    assert!(env.checker.check_id(&id, true).await.unwrap().is_none());
    assert!(env.checker.due().await.unwrap().is_empty());
    env.store.delete_subscription(&id).await.unwrap();
    assert!(env.checker.check_id(&id, false).await.is_err());
    env.finish().await;
}

async fn wait_for(what: &str, mut condition: impl FnMut() -> bool) {
    let start = Instant::now();
    while !condition() {
        assert!(start.elapsed() < Duration::from_secs(20), "timeout: {what}");
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
}

#[tokio::test]
async fn scheduler_checks_due_subscriptions_and_can_be_woken() {
    let env = Env::new().await;
    env.set_feed(&[("a", NONE, false)]);
    let id = env.subscribe(0, false, false).await;
    let scheduler = Scheduler::spawn(Arc::clone(&env.checker), Duration::from_millis(40));

    wait_for("first check", || env.events().len() == 1).await;
    // Several passes go by: the subscription is no longer due, no further check.
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert_eq!(env.events().len(), 1);

    env.set_feed(&[("b", NONE, false), ("a", NONE, false)]);
    scheduler.wake(id.clone());
    wait_for("on-demand check", || env.events().len() == 2).await;
    assert_eq!(env.events()[1].new_items, 1);
    assert_eq!(env.queued().await, ["b"]);

    scheduler.shutdown();
    env.finish().await;
}

#[tokio::test]
async fn a_failing_subscription_does_not_block_the_others() {
    let env = Env::new().await;
    env.set_feed(&[("a", NONE, false)]);
    // The fake yt-dlp fails for URLs containing "broken".
    let broken = env
        .subscribe_url("https://www.youtube.com/@broken", 0, false, false)
        .await;
    let good = env
        .subscribe_url("https://www.youtube.com/@good", 0, false, false)
        .await;
    let scheduler = Scheduler::spawn(Arc::clone(&env.checker), Duration::from_millis(40));
    wait_for("both checked", || env.events().len() == 2).await;

    let events = env.events();
    let outcome =
        |id: &SubscriptionId| events.iter().find(|e| &e.id == id).unwrap().error.is_some();
    assert!(outcome(&broken));
    assert!(!outcome(&good));
    let sub = env
        .store
        .get_subscription(&broken)
        .await
        .unwrap()
        .unwrap()
        .subscription;
    assert!(sub.last_error.is_some());
    scheduler.shutdown();
    env.finish().await;
}

const DAY_M: u32 = 24 * 60;
const MINUTE: i64 = 60_000;

fn now_ms() -> i64 {
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap();
    i64::try_from(now.as_millis()).unwrap()
}

impl Env {
    async fn is_due_at(&self, now: i64) -> bool {
        !self.store.due_subscriptions(now).await.unwrap().is_empty()
    }

    async fn subscription(&self, id: &SubscriptionId) -> dv_core::Subscription {
        let record = self.store.get_subscription(id).await.unwrap().unwrap();
        record.subscription
    }
}

/// No network at startup must not postpone the check by a whole interval.
#[tokio::test]
async fn temporary_failure_is_checked_again_soon() {
    let env = Env::new().await;
    let id = env.subscribe(0, false, false).await;
    let mut sub = env.subscription(&id).await;
    sub.check_every_m = DAY_M;
    env.store.update_subscription(&sub).await.unwrap();

    env.set_error();
    let before = now_ms();
    assert!(env.check(&id).await.error.is_some());
    let after = now_ms();
    assert!(!env.is_due_at(before + 15 * MINUTE - 1).await);
    assert!(env.is_due_at(after + 15 * MINUTE).await);
    // The interface shows the real time of the check.
    let shown = env.subscription(&id).await.last_check_at.unwrap();
    assert!((before..=after).contains(&shown));
    assert!(env.checker.check_id(&id, true).await.unwrap().is_none());

    // A short wait does not help with other errors, and insisting makes a rate limit worse. After
    // a success the interval counts again.
    for line in [
        "ERROR: [youtube:tab] x: HTTP Error 429: Too Many Requests",
        "ERROR: [youtube:tab] x: This channel is private",
    ] {
        env.set_error_line(line);
        assert!(env.check(&id).await.error.is_some());
        assert!(!env.is_due_at(now_ms() + 15 * MINUTE).await, "{line}");
    }
    env.set_error();
    env.check(&id).await;
    env.set_feed(&[("a", NONE, false)]);
    assert!(env.check(&id).await.error.is_none());
    assert!(!env.is_due_at(now_ms() + 15 * MINUTE).await);
    assert!(
        env.is_due_at(now_ms() + i64::from(DAY_M) * MINUTE).await,
        "the interval still counts"
    );
    env.finish().await;
}

fn entry(id: &str, live_status: &str) -> serde_json::Value {
    serde_json::json!({
        "_type": "url", "id": id, "title": format!("Video {id}"),
        "url": format!("https://www.youtube.com/watch?v={id}"),
        "live_status": live_status,
    })
}

/// A scheduled premiere is neither queued (it cannot be downloaded yet) nor recorded (it would
/// be lost): it counts when it is published.
#[tokio::test]
async fn upcoming_items_wait_until_they_are_published() {
    for skip_live in [true, false] {
        let env = Env::new().await;
        // Already there at the first check, which downloads the latest one.
        env.set_entries(&[entry("soon", "is_upcoming"), entry("old", "not_live")]);
        let id = env.subscribe(1, false, skip_live).await;
        assert_eq!(env.check(&id).await.new_items, 1);
        assert_eq!(env.queued().await, ["old"]);

        env.set_entries(&[
            entry("later", "is_upcoming"),
            entry("soon", "is_upcoming"),
            entry("old", "not_live"),
        ]);
        assert_eq!(env.check(&id).await.new_items, 0, "skip_live {skip_live}");
        assert_eq!(env.seen(&id, &["soon", "later", "old"]).await, 1);

        env.set_entries(&[
            entry("later", "is_upcoming"),
            entry("soon", "not_live"),
            entry("old", "not_live"),
        ]);
        assert_eq!(env.check(&id).await.new_items, 1);
        assert_eq!(env.check(&id).await.new_items, 0);
        assert_eq!(env.queued().await, ["old", "soon"]);
        env.finish().await;
    }
}

const PLAYLIST: &str = "https://www.youtube.com/playlist?list=PL123";
/// Playlist of a site whose order is not known: the newest first, as most do.
const OTHER_LIST: &str = "https://videos.example/playlists/name";

/// Entries `v<first>` … `v<last>`, in this order.
fn numbered(range: impl Iterator<Item = u32>) -> Vec<serde_json::Value> {
    range.map(|n| entry(&format!("v{n}"), "not_live")).collect()
}

impl Env {
    /// Subscription left by a version that read only the first 15 entries.
    async fn subscribed_before(
        &self,
        url: &str,
        seen: impl Iterator<Item = u32>,
    ) -> SubscriptionId {
        let id = self.subscribe_url(url, 0, false, false).await;
        let seen: Vec<String> = seen.map(|n| format!("v{n}")).collect();
        self.store.mark_items_seen(&id, &seen, 1).await.unwrap();
        self.store
            .record_check(&id, 1, None, 0, Some("List"), None)
            .await
            .unwrap();
        id
    }
}

/// New videos go to the end of a playlist: it is read whole, and "the latest N" are the last ones.
#[tokio::test]
async fn playlist_is_read_whole_and_grows_at_the_end() {
    let env = Env::new().await;
    env.set_entries(&numbered(1..=20));
    let id = env.subscribe_url(PLAYLIST, 2, false, false).await;
    assert_eq!(env.check(&id).await.new_items, 2);
    assert_eq!(env.queued().await, ["v19", "v20"]);
    assert!(
        !env.last_args().contains("--playlist-end"),
        "{}",
        env.last_args()
    );

    env.set_entries(&numbered(1..=40));
    assert_eq!(env.check(&id).await.new_items, 20);
    let expected: Vec<String> = (19..=40).map(|n| format!("v{n}")).collect();
    assert_eq!(env.queued().await, expected);
    assert_eq!(env.check(&id).await.new_items, 0);
    env.finish().await;
}

/// The first whole read of a subscription that knows only the first 15 entries must not queue
/// everything else.
#[tokio::test]
async fn first_whole_read_of_an_old_subscription_only_records() {
    let env = Env::new().await;
    let id = env.subscribed_before(PLAYLIST, 1..=15).await;
    // An empty answer is not a whole read.
    env.set_entries(&[]);
    assert_eq!(env.check(&id).await.new_items, 0);

    env.set_entries(&numbered(1..=300));
    assert_eq!(env.check(&id).await.new_items, 0);
    assert!(env.queued().await.is_empty());
    assert_eq!(env.seen(&id, &["v16", "v300"]).await, 2);

    env.set_entries(&numbered(1..=302));
    assert_eq!(env.check(&id).await.new_items, 2);
    assert_eq!(env.queued().await, ["v301", "v302"]);
    env.finish().await;
}

/// What the previous version would have queued is still queued: the new entries among the first
/// 15, for a site that lists the newest first.
#[tokio::test]
async fn first_whole_read_still_queues_the_news_of_the_old_window() {
    let env = Env::new().await;
    let id = env.subscribed_before(OTHER_LIST, 86..=100).await;
    env.set_entries(&numbered((1..=102).rev()));
    assert_eq!(env.check(&id).await.new_items, 2);
    assert_eq!(env.queued().await, ["v101", "v102"]);
    assert_eq!(env.seen(&id, &["v1", "v85", "v102"]).await, 3);

    env.set_entries(&numbered((1..=103).rev()));
    assert_eq!(env.check(&id).await.new_items, 1);
    assert_eq!(env.queued().await, ["v101", "v102", "v103"]);
    env.finish().await;
}

/// A first list cut short (a page that failed) does not make everything else look new.
#[tokio::test]
async fn list_cut_short_at_the_first_check_does_not_flood_the_queue() {
    let env = Env::new().await;
    for (n, url) in [PLAYLIST, OTHER_LIST].into_iter().enumerate() {
        env.set_list(&numbered(1..=100), Some(300));
        let id = env.subscribe_url(url, 0, false, false).await;
        assert_eq!(env.check(&id).await.new_items, 0);
        env.set_list(&numbered(1..=300), Some(300));
        assert_eq!(env.check(&id).await.new_items, 0, "{url}");
        assert_eq!(env.seen(&id, &["v101", "v300"]).await, 2);

        // Known whole by now: any number of new items counts.
        env.set_list(&numbered(1..=320), Some(320));
        assert_eq!(env.check(&id).await.new_items, 20, "{url}");
        assert_eq!(env.queued().await.len(), 20 * (n + 1));
    }
    env.finish().await;
}

/// The count of a site may include videos that it hides: the list never looks whole, but its new
/// videos are downloaded all the same.
#[tokio::test]
async fn list_with_hidden_videos_still_gives_its_news() {
    let env = Env::new().await;
    env.set_list(&numbered(1..=40), Some(43));
    let id = env.subscribe_url(PLAYLIST, 1, false, false).await;
    assert_eq!(env.check(&id).await.new_items, 1);
    env.set_list(&numbered(1..=42), Some(45));
    assert_eq!(env.check(&id).await.new_items, 2);
    env.set_list(&numbered(1..=43), Some(46));
    assert_eq!(env.check(&id).await.new_items, 1);
    assert_eq!(env.queued().await, ["v40", "v41", "v42", "v43"]);
    // Many at once too: nothing was lost on the way.
    env.set_list(&numbered(1..=63), Some(66));
    assert_eq!(env.check(&id).await.new_items, 20);
    env.finish().await;
}

#[tokio::test]
async fn channel_keeps_the_window_of_the_latest_items() {
    let env = Env::new().await;
    for (n, url) in [
        "https://www.youtube.com/@channel",
        "https://videos.example/people/name",
    ]
    .into_iter()
    .enumerate()
    {
        let id = env.subscribed_before(url, 1..=15).await;
        env.set_entries(&numbered((2..=16).rev()));
        assert_eq!(env.check(&id).await.new_items, 1);
        assert_eq!(env.queued().await, vec!["v16"; n + 1]);
        assert!(env.last_args().contains("--playlist-end 15"), "{url}");
    }
    env.finish().await;
}

/// A first check that queued and recorded the items, but whose outcome was not saved: the next one
/// still has no title, and must not queue the same videos again.
#[tokio::test]
async fn first_check_without_a_saved_outcome_does_not_queue_twice() {
    let env = Env::new().await;
    env.set_feed(&[("b", NONE, false), ("a", NONE, false)]);
    let id = env.subscribe(2, false, false).await;
    let recorded = ["a", "b"].map(str::to_owned);
    env.store.mark_items_seen(&id, &recorded, 1).await.unwrap();
    assert_eq!(env.check(&id).await.new_items, 0);
    assert!(env.queued().await.is_empty());
    assert_eq!(
        env.subscription(&id).await.title.as_deref(),
        Some("Channel")
    );
    env.set_feed(&[("c", NONE, false), ("b", NONE, false), ("a", NONE, false)]);
    assert_eq!(env.check(&id).await.new_items, 1);
    assert_eq!(env.queued().await, ["c"]);
    env.finish().await;
}
