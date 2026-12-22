//! Searching for the video in the page from queue jobs (Smart Mode, import) with a fake
//! searcher in place of the `WebView2` window.

#![allow(clippy::unwrap_used, reason = "test")]

mod common;

use std::future::Future;
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use common::{Harness, from_queued};
use dv_core::{DownloadStatus, ErrorCode, ProgressPhase};
use dv_extractor::capture::Candidate;
use dv_queue::{CaptureNeed, CaptureReport, PageSearch};

use DownloadStatus as S;

const PAGE: &str = "https://page.example/play/series/ep1";
const VIDEO: &str = "https://cdn.example/series/ep1.mp4";
/// Same site as [`PAGE`].
const OWN_VIDEO: &str = "https://media.page.example/series/ep1.mp4";

/// What the fake searcher returns.
#[derive(Debug, Clone, Copy)]
enum Answer {
    Found,
    /// Like `Found`, on the same site as the page.
    FoundOnSite,
    /// Only short side clips (ads, background), no main video.
    ShortOnly,
    Nothing,
    /// Never answers: for pause and cancel during the search.
    Never,
}

#[derive(Debug)]
struct FakeSearch {
    answer: Answer,
    calls: AtomicUsize,
    needs: Mutex<Vec<CaptureNeed>>,
    /// Becomes true when the search future is abandoned or finishes.
    dropped: Arc<AtomicBool>,
}

impl FakeSearch {
    fn new(answer: Answer) -> Arc<Self> {
        Arc::new(Self {
            answer,
            calls: AtomicUsize::new(0),
            needs: Mutex::new(Vec::new()),
            dropped: Arc::new(AtomicBool::new(false)),
        })
    }
}

/// Sets `dropped` when the search future is released.
struct DropFlag(Arc<AtomicBool>);

impl Drop for DropFlag {
    fn drop(&mut self) {
        self.0.store(true, Ordering::SeqCst);
    }
}

impl PageSearch for FakeSearch {
    fn find_video(
        &self,
        url: String,
        _proxy: Option<String>,
        need: CaptureNeed,
    ) -> Pin<Box<dyn Future<Output = Option<CaptureReport>> + Send>> {
        assert_eq!(url, PAGE);
        self.calls.fetch_add(1, Ordering::SeqCst);
        self.needs.lock().unwrap().push(need);
        let answer = self.answer;
        let flag = DropFlag(Arc::clone(&self.dropped));
        Box::pin(async move {
            let _flag = flag;
            match answer {
                Answer::Found => Some(CaptureReport {
                    title: Some("Series Episode 1".to_owned()),
                    image: None,
                    items: vec![
                        Candidate {
                            url: "https://ads.example/spot.mp4".to_owned(),
                            duration: 20.0,
                        },
                        Candidate {
                            url: VIDEO.to_owned(),
                            duration: 1440.0,
                        },
                    ],
                }),
                Answer::FoundOnSite => Some(CaptureReport {
                    title: Some("Series Episode 1".to_owned()),
                    image: None,
                    items: vec![Candidate {
                        url: OWN_VIDEO.to_owned(),
                        duration: 1440.0,
                    }],
                }),
                Answer::ShortOnly => Some(CaptureReport {
                    title: Some("Series Episode 1".to_owned()),
                    image: None,
                    items: vec![Candidate {
                        url: "https://ads.example/spot.mp4".to_owned(),
                        duration: 20.0,
                    }],
                }),
                Answer::Nothing => None,
                Answer::Never => std::future::pending().await,
            }
        })
    }
}

/// `analyze|download <url>` lines recorded by the fake yt-dlp.
fn urls(h: &Harness) -> Vec<String> {
    std::fs::read_to_string(h.state.join("urls"))
        .unwrap_or_default()
        .lines()
        .map(str::to_owned)
        .collect()
}

async fn setup(name: &str, answer: Answer, fake: &[(&str, &str)]) -> (Harness, Arc<FakeSearch>) {
    // A later line of the fake's configuration replaces an earlier one.
    let mut vars = vec![("FAKE_YTDLP_UNSUPPORTED", "page.example")];
    vars.extend_from_slice(fake);
    let h = Harness::new(name, &vars).await;
    (h, FakeSearch::new(answer))
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn unsupported_link_downloads_the_video_found_in_the_page() {
    let (h, search) = setup(
        "page-found",
        Answer::Found,
        &[
            ("FAKE_YTDLP_SCENARIO", "slow"),
            ("FAKE_YTDLP_STEPS", "10"),
            ("FAKE_YTDLP_STEP_MS", "30"),
            ("FAKE_YTDLP_SINGLE_STREAM", "1"),
        ],
    )
    .await;
    let mut config = h.config();
    config.page_search = Some(search.clone());
    let queue = h.start(config).await;
    let mut new = h.new_download(false);
    new.url = PAGE.to_owned();
    let id = queue.enqueue(new).await.unwrap().id;

    h.sink.wait_status(&id, S::Done).await;
    let row = h.row(&id).await;
    // The list keeps the page link, with the page title.
    assert_eq!(row.url, PAGE);
    assert_eq!(row.title.as_deref(), Some("Series Episode 1"));
    assert_eq!(row.duration_s, Some(19.0), "duration read from yt-dlp");
    assert_eq!(
        h.store.media_url(&id).await.unwrap().as_deref(),
        Some(VIDEO)
    );
    assert_eq!(
        urls(&h),
        [
            format!("analyze {PAGE}"),
            format!("analyze {VIDEO}"),
            format!("download {VIDEO}"),
        ]
    );
    assert_eq!(*search.needs.lock().unwrap(), [CaptureNeed::Interactive]);
    // A single file: progress exceeds half already during the download (not video + audio).
    let max_progress = h.sink.with(|log| {
        log.progress
            .iter()
            .filter(|(_, p)| p.id == id && p.phase == ProgressPhase::Download)
            .map(|(_, p)| p.progress)
            .fold(0.0_f64, f64::max)
    });
    assert!(max_progress > 0.5, "maximum progress {max_progress}");
    h.sink.assert_valid_sequences(&from_queued());
    queue.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn nothing_found_fails_with_a_hint_to_use_analyze() {
    for (name, answer) in [
        ("page-nothing", Answer::Nothing),
        // With nobody watching, a short ad does not become the episode.
        ("page-short", Answer::ShortOnly),
    ] {
        nothing_found_case(name, answer).await;
    }
}

async fn nothing_found_case(name: &str, answer: Answer) {
    let (h, search) = setup(name, answer, &[]).await;
    let mut config = h.config();
    config.page_search = Some(search.clone());
    let queue = h.start(config).await;
    let mut new = h.new_download(false);
    PAGE.clone_into(&mut new.url);
    let id = queue.enqueue(new).await.unwrap().id;

    h.sink.wait_status(&id, S::Error).await;
    let error = h.row(&id).await.error.expect("saved error");
    assert_eq!(error.code, ErrorCode::Unsupported);
    assert!(error.message.contains("Analyze"), "{}", error.message);
    assert!(
        error
            .detail
            .as_deref()
            .is_some_and(|d| d.contains("Unsupported URL")),
        "yt-dlp detail kept: {:?}",
        error.detail
    );
    assert_eq!(h.invocations(), 0, "no download");
    assert_eq!(search.calls.load(Ordering::SeqCst), 1);
    h.sink.assert_valid_sequences(&from_queued());
    queue.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn pause_during_the_search_abandons_it() {
    let (h, search) = setup("page-pause", Answer::Never, &[]).await;
    let mut config = h.config();
    config.page_search = Some(search.clone());
    let queue = h.start(config).await;
    let mut new = h.new_download(false);
    new.url = PAGE.to_owned();
    let id = queue.enqueue(new).await.unwrap().id;

    h.sink.wait_status(&id, S::Analyzing).await;
    let t0 = tokio::time::Instant::now();
    while search.calls.load(Ordering::SeqCst) == 0 {
        assert!(t0.elapsed().as_secs() < 30, "search never started");
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    }
    queue.pause(&id).await.unwrap();
    h.sink.wait_status(&id, S::Paused).await;
    assert!(search.dropped.load(Ordering::SeqCst), "search abandoned");
    assert_eq!(h.invocations(), 0);
    h.sink.assert_valid_sequences(&from_queued());
    queue.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn manual_retry_searches_the_page_again() {
    let (h, search) = setup(
        "page-retry",
        Answer::Found,
        &[
            ("FAKE_YTDLP_SCENARIO", "fail-network-then-ok"),
            ("FAKE_YTDLP_FAILS", "1"),
        ],
    )
    .await;
    let mut config = h.config();
    config.page_search = Some(search.clone());
    let queue = h.start(config).await;
    let mut new = h.new_download(false);
    new.url = PAGE.to_owned();
    let id = queue.enqueue(new).await.unwrap().id;

    h.sink.wait_status(&id, S::Error).await;
    queue.retry(&id).await.unwrap();
    h.sink.wait_status(&id, S::Done).await;
    let downloads: Vec<_> = urls(&h)
        .into_iter()
        .filter(|line| line.starts_with("download "))
        .collect();
    assert_eq!(
        downloads,
        [format!("download {VIDEO}"), format!("download {VIDEO}")]
    );
    // The found address may have expired: a retry searches for it again.
    assert_eq!(search.calls.load(Ordering::SeqCst), 2);
    assert_eq!(h.row(&id).await.title.as_deref(), Some("Series Episode 1"));
    h.sink.assert_valid_sequences(&from_queued());
    queue.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn supported_link_never_searches_the_page() {
    let (h, search) = setup("page-supported", Answer::Found, &[]).await;
    let mut config = h.config();
    config.page_search = Some(search.clone());
    let queue = h.start(config).await;
    // The link and the yt-dlp result (`yt_basic.json`) are from the same site.
    let mut new = h.new_download(false);
    new.url = "https://youtu.be/jNQXAC9IVRw".to_owned();
    let id = queue.enqueue(new).await.unwrap().id;

    h.sink.wait_status(&id, S::Done).await;
    assert_eq!(search.calls.load(Ordering::SeqCst), 0);
    assert_eq!(h.store.media_url(&id).await.unwrap(), None);
    h.sink.assert_valid_sequences(&from_queued());
    queue.shutdown().await;
}

/// Any frame of the page can suggest an address: the user's cookies for the site it points to are
/// used only if it is the site of the link the user added.
#[cfg(windows)]
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn found_video_gets_cookies_only_on_the_site_of_the_link() {
    for (name, answer, video, with_cookies) in [
        ("page-cookies-other", Answer::Found, VIDEO, false),
        ("page-cookies-own", Answer::FoundOnSite, OWN_VIDEO, true),
    ] {
        let (h, search) = setup(
            name,
            answer,
            &[("FAKE_YTDLP_UNSUPPORTED", "page.example/play")],
        )
        .await;
        let cookies_dir = h.root.join("cookies");
        std::fs::create_dir_all(&cookies_dir).unwrap();
        for domain in ["page.example", "cdn.example"] {
            save_cookie(&cookies_dir, domain);
        }
        let mut config = h.config();
        config.page_search = Some(search);
        config.tools.cookies_dir = Some(cookies_dir);
        let queue = h.start(config).await;
        let mut new = h.new_download(false);
        PAGE.clone_into(&mut new.url);
        let id = queue.enqueue(new).await.unwrap().id;
        h.sink.wait_status(&id, S::Done).await;

        let read = |file: &str| std::fs::read_to_string(h.state.join(file)).unwrap_or_default();
        let mut analyses = vec![PAGE];
        if with_cookies {
            analyses.push(video);
        }
        let seen = read("analyze_cookies");
        assert_eq!(seen.lines().collect::<Vec<_>>(), analyses, "{name}");
        let downloads = read("cookies_args").lines().count();
        assert_eq!(downloads, usize::from(with_cookies), "{name}");
        assert!(urls(&h).contains(&format!("download {video}")));
        h.sink.assert_valid_sequences(&from_queued());
        queue.shutdown().await;
    }
}

#[cfg(windows)]
fn save_cookie(dir: &std::path::Path, domain: &str) {
    use dv_extractor::analyze::{CookieRecord, CookieStore};
    let record = CookieRecord {
        domain: format!(".{domain}"),
        name: "SID".to_owned(),
        value: "secret".to_owned(),
        path: "/".to_owned(),
        secure: true,
        http_only: false,
        expires: None,
    };
    CookieStore::new(dir).save(domain, &[record], 1).unwrap();
}
