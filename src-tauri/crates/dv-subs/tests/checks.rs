//! Subscription checks with a fake yt-dlp (`fake-feed`): no network.

#![allow(clippy::unwrap_used, reason = "test")]

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use dv_core::{
    CodecPreference, Container, DownloadFilter, DownloadId, DownloadProgress, DownloadRow,
    DownloadStatus, FormatRequest, NewSubscription, Settings, SubscriptionChecked, SubscriptionId,
    UserError,
};
use dv_extractor::analyze::AnalyzeTools;
use dv_queue::{EventSink, Queue, QueueConfig};
use dv_store::Store;
use dv_subs::{Checker, Scheduler, SubsHost};

struct NoSink;

impl EventSink for NoSink {
    fn added(&self, _: &DownloadRow) {}
    fn removed(&self, _: &DownloadId) {}
    fn status(&self, _: &DownloadId, _: DownloadStatus, _: Option<&UserError>, _: bool) {}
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
        let feed = serde_json::json!({
            "_type": "playlist", "title": "Channel - Videos", "entries": entries,
        });
        std::fs::write(self.dir.join("feed.json"), feed.to_string()).unwrap();
        let _ = std::fs::remove_file(self.dir.join("error.txt"));
    }

    fn events(&self) -> Vec<SubscriptionChecked> {
        self.events.lock().unwrap().clone()
    }

    fn set_error(&self) {
        std::fs::write(
            self.dir.join("error.txt"),
            "ERROR: [youtube:tab] x: Unable to download webpage: HTTP Error 503",
        )
        .unwrap();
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
