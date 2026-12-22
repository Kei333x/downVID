//! Searches the page for the video when yt-dlp does not recognize the site (see
//! `dv_extractor::capture` for the rules).
//!
//! The page opens in a hidden `WebView2` window with a separate profile
//! (`%LOCALAPPDATA%\downVID\webview-capture`). `capture.js` runs in every frame, starts the
//! player and reports the video addresses in the document title: the window loads remote pages,
//! which cannot use the app's IPC (no capability covers them), so the title is the only
//! channel. If the automatic rules are not enough and yt-dlp does not support the link, the
//! window becomes visible so the user can start the video; closing it ends the search.
//!
//! Only from "Analyze" ([`find_in_page`]): if the page lists videos (profile, category) and
//! there is no main video, the list links are tried with yt-dlp and become a playlist,
//! without showing the window (see [`wait_or_list`]). The queue does not search for lists.
//!
//! Window rules: no downloads, no new windows (ad popups), `http(s)` only, audio always muted
//! (the script mutes it). The window is always destroyed at the end.

use std::future::Future;
use std::path::Path;
use std::pin::Pin;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use dv_core::Analysis;
use dv_extractor::analyze::{AnalyzeTools, verify_links};
use dv_extractor::capture::{
    CaptureNeed, CaptureReport, has_main_video, list_links, needs_user, parse_page_report,
    wants_list_check,
};
use tauri::webview::NewWindowResponse;
use tauri::{AppHandle, Url, WebviewUrl, WebviewWindow, WebviewWindowBuilder, WindowEvent};
use tokio::sync::watch;
use tokio::time::Instant;

/// Script injected into every frame of the page.
const SCRIPT: &str = include_str!("capture.js");

/// Automatic search, with the window hidden, for an unsupported link.
const AUTO_PHASE: Duration = Duration::from_secs(20);

/// Automatic search when yt-dlp already found an embedded video: shorter, because the yt-dlp
/// result stays valid if nothing is found.
const QUIET_PHASE: Duration = Duration::from_secs(12);

/// Time given to the user to start the video in the visible window.
const INTERACTIVE_PHASE: Duration = Duration::from_secs(120);

/// Wait after the main video is found: the last durations and manifests arrive.
const SETTLE: Duration = Duration::from_millis(1500);

const WINDOW_TITLE: &str = "downVID: start the video, then close this window";

static NEXT_WINDOW: AtomicU64 = AtomicU64::new(0);

/// List links unchanged for this long (no new link in the selection): stop waiting and check
/// them with yt-dlp, while the window keeps looking for the main video.
const LINKS_SETTLE: Duration = Duration::from_secs(2);

/// State observed from the window.
#[derive(Debug, Default)]
struct Seen {
    report: Option<CaptureReport>,
    /// Page links from the latest report.
    links: Vec<String>,
    closed: bool,
}

/// Outcome of the page search for "Analyze".
#[derive(Debug)]
pub enum PageFind {
    /// Nothing useful: the yt-dlp result stands.
    Nothing,
    /// Videos found in the page (at least one address).
    Video(CaptureReport),
    /// The page lists videos: a playlist built from its links
    /// (`dv_extractor::analyze::verify_links`).
    List(Box<Analysis>),
}

/// Destroys the window on exit, even if the future is abandoned (not if the user already
/// closed it).
struct CloseOnDrop {
    window: WebviewWindow,
    seen: Arc<watch::Sender<Seen>>,
}

impl Drop for CloseOnDrop {
    fn drop(&mut self) {
        if self.seen.borrow().closed {
            return;
        }
        if let Err(err) = self.window.destroy() {
            log::warn!("video search: closing the window failed: {err}");
        }
    }
}

/// How a wait ended.
#[derive(Debug)]
enum Wait {
    MainVideo,
    Closed,
    Timeout,
    /// The page links are a list of videos (and there is no main video).
    List(Box<Analysis>),
}

/// Opens `url` and returns the videos found in the page; `None` if nothing is found or the
/// window does not open. With `allow_user` false the window is never shown (queue). Call it
/// from an `async` command (creating a window from a synchronous handler blocks the event loop
/// on Windows).
pub async fn find_video(
    app: &AppHandle,
    profile_dir: &Path,
    url: &str,
    proxy: Option<&str>,
    need: CaptureNeed,
    allow_user: bool,
) -> Option<CaptureReport> {
    match search(app, profile_dir, url, proxy, need, allow_user, None).await {
        PageFind::Video(report) => Some(report),
        PageFind::Nothing | PageFind::List(_) => None,
    }
}

/// Search for "Analyze": like [`find_video`] (visible window if needed), plus lists: if the
/// page shows at least three links shaped like list items and there is no main video, the
/// links are tried with yt-dlp (`tools`) and, if they are videos, become a playlist.
pub async fn find_in_page(
    app: &AppHandle,
    profile_dir: &Path,
    url: &str,
    need: CaptureNeed,
    tools: &AnalyzeTools,
) -> PageFind {
    search(
        app,
        profile_dir,
        url,
        tools.proxy.as_deref(),
        need,
        true,
        Some(tools),
    )
    .await
}

/// Shared search; with `list_tools` video lists are searched too.
async fn search(
    app: &AppHandle,
    profile_dir: &Path,
    url: &str,
    proxy: Option<&str>,
    need: CaptureNeed,
    allow_user: bool,
    list_tools: Option<&AnalyzeTools>,
) -> PageFind {
    if need == CaptureNeed::No {
        return PageFind::Nothing;
    }
    // A link to the app or a local host is not opened: no empty window to wait for.
    let Some(target) = capture_target(url) else {
        log::info!("video search: link not allowed in the window, search skipped");
        return PageFind::Nothing;
    };
    // Proxy the WebView cannot use: no window, never the direct network (it would bypass the
    // user's chosen proxy).
    let proxy = match webview_args(proxy) {
        Ok(args) => args,
        Err(reason) => {
            log::warn!("video search skipped: {reason}");
            return PageFind::Nothing;
        }
    };
    let label = format!("capture-{}", NEXT_WINDOW.fetch_add(1, Ordering::Relaxed));
    let (tx, mut rx) = watch::channel(Seen::default());
    let tx = Arc::new(tx);
    let title_tx = Arc::clone(&tx);
    // The window is created on the main thread and awaited asynchronously here: `build()` from
    // another thread blocks until the event loop responds, and when the app closes the event
    // loop is stopped in `queue.shutdown()` (a job blocked there would never finish). If this
    // future was abandoned in the meantime, the newly created window is destroyed at once.
    let (built_tx, built_rx) = tokio::sync::oneshot::channel();
    let creator = app.clone();
    let profile_dir = profile_dir.to_path_buf();
    let scheduled = app.run_on_main_thread(move || {
        let built = build_window(&creator, &label, target, &profile_dir, proxy, title_tx);
        if let Err(Ok(orphan)) = built_tx.send(built) {
            let _ = orphan.destroy();
        }
    });
    if let Err(err) = scheduled {
        log::warn!("video search: window not created: {err}");
        return PageFind::Nothing;
    }
    let window = match built_rx.await {
        Ok(Ok(window)) => window,
        Ok(Err(err)) => {
            log::warn!("video search: window not created: {err}");
            return PageFind::Nothing;
        }
        Err(_) => return PageFind::Nothing,
    };
    let closed_tx = Arc::clone(&tx);
    window.on_window_event(move |event| {
        if matches!(event, WindowEvent::Destroyed) {
            closed_tx.send_modify(|seen| seen.closed = true);
        }
    });
    let guard = CloseOnDrop {
        window,
        seen: Arc::clone(&tx),
    };

    // `Silent` (extraction failed) lasts as long as the search for an embedded video: it looks
    // only for a list, which appears right away, or a video that starts by itself.
    let phase = if need == CaptureNeed::Interactive {
        AUTO_PHASE
    } else {
        QUIET_PHASE
    };
    let deadline = Instant::now() + phase;
    let outcome = match list_tools {
        Some(tools) => {
            wait_or_list(&mut rx, deadline, LINKS_SETTLE, url, need, |list, title| {
                check_links(url, tools, list, title)
            })
            .await
        }
        None => wait(&mut rx, deadline).await,
    };
    if let Wait::List(list) = outcome {
        drop(guard);
        log::info!("video search: the page lists videos");
        return PageFind::List(list);
    }
    let ask_user = needs_user(need, rx.borrow().report.as_ref());
    if matches!(outcome, Wait::Timeout) && allow_user && ask_user {
        log::info!("video search: no video found automatically, window shown");
        let window = &guard.window;
        for result in [
            window.set_skip_taskbar(false),
            window.show(),
            window.unminimize(),
            window.set_focus(),
        ] {
            if let Err(err) = result {
                log::warn!("video search: {err}");
            }
        }
        wait(&mut rx, Instant::now() + INTERACTIVE_PHASE).await;
    }
    let report = rx.borrow().report.clone();
    drop(guard);
    log::info!(
        "video search: {} addresses found",
        report.as_ref().map_or(0, |r| r.items.len())
    );
    match report {
        Some(report) if !report.items.is_empty() => PageFind::Video(report),
        _ => PageFind::Nothing,
    }
}

/// Creates the hidden search window (on the main thread).
fn build_window(
    app: &AppHandle,
    label: &str,
    target: Url,
    profile_dir: &Path,
    proxy_args: Option<String>,
    title_tx: Arc<watch::Sender<Seen>>,
) -> tauri::Result<WebviewWindow> {
    let page_is_private = is_private_host(&target);
    let mut builder = WebviewWindowBuilder::new(app, label, WebviewUrl::External(target));
    // The page goes through the same proxy as yt-dlp (same country, same addresses): arguments
    // from `webview_proxy`, which replace wry's defaults.
    if let Some(args) = proxy_args {
        builder = builder.additional_browser_args(&args);
    }
    builder
        .title(WINDOW_TITLE)
        .inner_size(1100.0, 750.0)
        .center()
        .visible(false)
        .focused(false)
        .skip_taskbar(true)
        .data_directory(profile_dir.to_path_buf())
        .initialization_script_for_all_frames(SCRIPT)
        .on_download(|_, _| false)
        .on_navigation(allows_navigation)
        .on_new_window(|_, _| NewWindowResponse::Deny)
        .on_document_title_changed(move |_, title| {
            if let Some(mut page) = parse_page_report(&title) {
                drop_local_items(&mut page.report, page_is_private);
                title_tx.send_modify(|seen| {
                    seen.report = Some(page.report);
                    seen.links = page.links;
                });
            }
        })
        .build()
}

/// Address to open in the window: `None` if it is not a URL or the window could not
/// navigate to it (see [`allows_navigation`]).
fn capture_target(url: &str) -> Option<Url> {
    Url::parse(url.trim()).ok().filter(allows_navigation)
}

/// Drops the videos on addresses the window itself would not open and, unless the page is itself
/// in the local network, those of other devices in it (router, NAS): any frame of the page, ads
/// included, can add entries to the report, and yt-dlp would then request them.
///
/// This looks at the address only. A public name that resolves to a local address, or a public
/// server that redirects to one, is not detected.
fn drop_local_items(report: &mut CaptureReport, page_is_private: bool) {
    report.items.retain(|item| {
        Url::parse(&item.url)
            .is_ok_and(|url| allows_navigation(&url) && (page_is_private || !is_private_host(&url)))
    });
}

/// Hosts of the local network: private, link-local and carrier-grade NAT addresses, names
/// without a dot and the suffixes reserved for local use.
fn is_private_host(url: &Url) -> bool {
    let Some(host) = url.host_str() else {
        return true;
    };
    let host = host.trim_end_matches('.').to_ascii_lowercase();
    let ip = host.trim_start_matches('[').trim_end_matches(']');
    let private_v4 = |ip: std::net::Ipv4Addr| {
        let [a, b, ..] = ip.octets();
        ip.is_private()
            || ip.is_link_local()
            || ip.is_broadcast()
            || (a == 100 && (64..128).contains(&b))
            || (a == 198 && (18..20).contains(&b))
    };
    // IPv4 addresses inside IPv6 ones: mapped, compatible and NAT64.
    let embedded_v4 = |ip: std::net::Ipv6Addr| {
        let nat64 = ip.segments().starts_with(&[0x64, 0xff9b, 0, 0, 0, 0]);
        if nat64 {
            ip.octets().last_chunk::<4>().map(|last| (*last).into())
        } else {
            ip.to_ipv4()
        }
    };
    match ip.parse::<std::net::IpAddr>() {
        Ok(std::net::IpAddr::V4(ip)) => private_v4(ip),
        Ok(std::net::IpAddr::V6(ip)) => {
            ip.is_unique_local()
                || ip.is_unicast_link_local()
                || (ip.segments()[0] & 0xffc0) == 0xfec0
                || embedded_v4(ip).is_some_and(private_v4)
        }
        Err(_) => {
            !host.contains('.')
                || [".local", ".lan", ".internal", ".home.arpa"]
                    .iter()
                    .any(|suffix| host.ends_with(suffix))
        }
    }
}

/// Browser arguments for a window that must respect the user's proxy: `None` without a proxy,
/// an error if the `WebView` cannot use it (the caller must not fall back to the direct network).
pub(crate) fn webview_args(proxy: Option<&str>) -> Result<Option<String>, String> {
    proxy
        .map(str::trim)
        .filter(|proxy| !proxy.is_empty())
        .map(webview_proxy)
        .transpose()
}

/// Chromium arguments that wry passes to `WebView2` when none are set
/// (`wry-0.57.1/src/webview2/mod.rs:308-311`; tauri adds nothing else: `auto_play` stays off).
const WRY_DEFAULT_ARGS: &str = "--disable-features=msWebOOUI,msPdfOOUI,msSmartScreenProtection";

/// Default port of a SOCKS proxy (the one yt-dlp uses too).
const SOCKS_DEFAULT_PORT: u16 = 1080;

/// `WebView2` arguments to go through the proxy: [`WRY_DEFAULT_ARGS`] plus `--proxy-server`.
///
/// Tauri's `proxy_url` is not used: `tauri-runtime-wry` (`parse_proxy_url`) accepts only `http`
/// and `socks5`, and wry writes `host:` + `Url::port()`, which is empty for `http://host` and
/// `http://host:80` (`--proxy-server=http://host:`, malformed). Here the port is always
/// explicit: 80 for `http`, [`SOCKS_DEFAULT_PORT`] for `socks5`. `socks5h` becomes `socks5`,
/// which Chromium still resolves names on the proxy for (like `socks5h` for `yt-dlp`); `https`
/// (encrypted connection to the proxy) and other schemes are refused, as are hosts with
/// unexpected characters (they would end up on the command line). Credentials are not passed
/// (wry did not pass them either).
///
/// `--proxy-server` does not cover `WebRTC`, which sends UDP packets directly: the last argument
/// (the name used by `WebView2` 159) forbids what cannot go through the proxy.
fn webview_proxy(proxy: &str) -> Result<String, String> {
    let url = Url::parse(proxy).map_err(|err| format!("invalid proxy: {err}"))?;
    let (scheme, port) = match url.scheme() {
        "http" => ("http", url.port_or_known_default()),
        "socks5" | "socks5h" => ("socks5", Some(url.port().unwrap_or(SOCKS_DEFAULT_PORT))),
        other => {
            return Err(format!(
                "app windows support only http://, socks5:// or socks5h:// proxies, not {other}://"
            ));
        }
    };
    let host = url.host_str().unwrap_or_default();
    let host_ok = !host.is_empty()
        && host
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_' | ':' | '[' | ']'));
    if !host_ok {
        return Err("proxy without a valid host".to_owned());
    }
    let port = port.ok_or_else(|| "proxy without a port".to_owned())?;
    Ok(format!(
        "{WRY_DEFAULT_ARGS} --proxy-server={scheme}://{host}:{port} \
         --webrtc-ip-handling-policy=disable_non_proxied_udp"
    ))
}

/// Only `http(s)`, and never the app's or this computer's addresses (see [`is_local_host`]).
pub(crate) fn allows_navigation(url: &Url) -> bool {
    matches!(url.scheme(), "http" | "https") && !is_local_host(url)
}

/// The app's hosts (`tauri.localhost`, `ipc.localhost`), the dev server and any other address
/// of this computer: `localhost` and `*.localhost` (Chromium resolves them all to loopback),
/// `127.0.0.0/8`, `::1` and unspecified addresses. A URL without a host counts as local.
fn is_local_host(url: &Url) -> bool {
    let Some(host) = url.host_str() else {
        return true;
    };
    let host = host.trim_end_matches('.').to_ascii_lowercase();
    if host == "localhost" || host.ends_with(".localhost") {
        return true;
    }
    let ip = host.trim_start_matches('[').trim_end_matches(']');
    match ip.parse::<std::net::IpAddr>() {
        Ok(std::net::IpAddr::V4(ip)) => ip.is_loopback() || ip.is_unspecified(),
        Ok(std::net::IpAddr::V6(ip)) => {
            ip.is_loopback()
                || ip.is_unspecified()
                || ip
                    .to_ipv4_mapped()
                    .is_some_and(|v4| v4.is_loopback() || v4.is_unspecified())
        }
        Err(_) => false,
    }
}

/// Waits for the main video, the window closing, or the deadline.
async fn wait(rx: &mut watch::Receiver<Seen>, deadline: Instant) -> Wait {
    loop {
        {
            let seen = rx.borrow_and_update();
            if seen.closed {
                return Wait::Closed;
            }
            if seen.report.as_ref().is_some_and(has_main_video) {
                break;
            }
        }
        match tokio::time::timeout_at(deadline, rx.changed()).await {
            Ok(Ok(())) => {}
            // Sender lost (window destroyed) or time ran out.
            Ok(Err(_)) => return Wait::Closed,
            Err(_) => return Wait::Timeout,
        }
    }
    settle(rx, deadline).await
}

/// Ongoing check of a list's links.
type ListCheck<'a> = Pin<Box<dyn Future<Output = Option<Box<Analysis>>> + Send + 'a>>;

/// Next event of [`wait_or_list`].
enum Step {
    /// New report (`false`: window destroyed).
    Changed(bool),
    /// Deadline, or the links finished settling.
    Tick,
    /// The link check finished.
    Checked(Option<Box<Analysis>>),
}

/// Like [`wait`], but if the page shows a list of videos ([`list_links`]) and there is no main
/// video, it checks the links with yt-dlp while still watching the page.
///
/// Timing rules:
/// - the check starts when the list has at least three links and their selection has not
///   changed for [`LINKS_SETTLE`] (the grid finished loading), or at the deadline if there are
///   any; only once per search;
/// - meanwhile the window stays open and hidden: if the main video appears it wins and the
///   check is abandoned (the yt-dlp process is terminated);
/// - if the check yields a list, the wait ends at once ([`Wait::List`]), without waiting for
///   the deadline or showing the window; if it does not, the wait continues until the deadline
///   as before;
/// - at the deadline with a check in progress, it waits for the check to finish (up to the
///   yt-dlp maximum time), still watching the page.
///
/// `start_check` starts the check of the chosen links with the page title (in production
/// [`check_links`]); `links_settle` is [`LINKS_SETTLE`] (a parameter for tests).
async fn wait_or_list<'a>(
    rx: &mut watch::Receiver<Seen>,
    deadline: Instant,
    links_settle: Duration,
    page_url: &str,
    need: CaptureNeed,
    start_check: impl FnOnce(Vec<String>, Option<String>) -> ListCheck<'a>,
) -> Wait {
    let mut start_check = Some(start_check);
    let mut check: Option<ListCheck<'a>> = None;
    let mut tried = false;
    // Number of list links and the time of the last change.
    let mut stable = (0_usize, Instant::now());
    loop {
        let now = Instant::now();
        let past = now >= deadline;
        let ready = {
            let seen = rx.borrow_and_update();
            if seen.closed {
                return Wait::Closed;
            }
            let report = seen.report.clone().unwrap_or_default();
            if has_main_video(&report) {
                None
            } else {
                let list = page_list(page_url, &seen.links);
                if list.len() != stable.0 {
                    stable = (list.len(), now);
                }
                Some(
                    (!tried && wants_list_check(need, &report, &list))
                        .then_some((list, report.title)),
                )
            }
        };
        let Some(ready) = ready else {
            // The main video wins over the list: the check is abandoned.
            drop(check);
            return settle(rx, deadline).await;
        };
        let settled = stable.1 + links_settle;
        let settling = ready.is_some() && !past && now < settled;
        if let Some((list, title)) = ready
            && (past || now >= settled)
            && let Some(start) = start_check.take()
        {
            tried = true;
            log::info!(
                "video search: {} links of a list, checking with yt-dlp",
                list.len()
            );
            check = Some(start(list, title));
        }
        if past && check.is_none() {
            return Wait::Timeout;
        }
        // Wake-up: when the links finish settling if the check only waits for that, otherwise at
        // the deadline (or the next report).
        let wake = if settling {
            settled.min(deadline)
        } else {
            deadline
        };
        let step = {
            let checking = async {
                match check.as_mut() {
                    Some(check) => check.await,
                    None => std::future::pending().await,
                }
            };
            tokio::select! {
                changed = rx.changed() => Step::Changed(changed.is_ok()),
                () = tokio::time::sleep_until(wake), if !past => Step::Tick,
                found = checking => Step::Checked(found),
            }
        };
        match step {
            Step::Changed(false) => return Wait::Closed,
            Step::Changed(true) | Step::Tick => {}
            Step::Checked(found) => {
                check = None;
                if let Some(list) = found {
                    // A main video that arrived in the meantime wins anyway.
                    let main = rx.borrow().report.as_ref().is_some_and(has_main_video);
                    if !main {
                        return Wait::List(list);
                    }
                }
            }
        }
    }
}

/// Checks a list's links with yt-dlp (`dv_extractor::analyze::verify_links`); an error
/// (unreadable cookies, missing yt-dlp) counts as "not a list".
fn check_links<'a>(
    page_url: &'a str,
    tools: &'a AnalyzeTools,
    list: Vec<String>,
    title: Option<String>,
) -> ListCheck<'a> {
    Box::pin(async move {
        match verify_links(page_url, title.as_deref(), &list, tools).await {
            Ok(found) => found.map(Box::new),
            Err(err) => {
                log::warn!(
                    "video search: link check failed: {}",
                    crate::logging::error_text(&err)
                );
                None
            }
        }
    })
}

/// List links among the page's links, without those the window would not open
/// (app, local hosts: [`allows_navigation`]).
fn page_list(page_url: &str, links: &[String]) -> Vec<String> {
    list_links(page_url, links)
        .into_iter()
        .filter(|link| Url::parse(link).is_ok_and(|url| allows_navigation(&url)))
        .collect()
}

/// The main video is there: let the last updates arrive.
async fn settle(rx: &mut watch::Receiver<Seen>, deadline: Instant) -> Wait {
    let settle = (Instant::now() + SETTLE).min(deadline);
    while let Ok(Ok(())) = tokio::time::timeout_at(settle, rx.changed()).await {
        if rx.borrow().closed {
            return Wait::Closed;
        }
    }
    Wait::MainVideo
}

/// Search for queue jobs (Smart Mode, import): automatic only and one at a time, because each
/// `WebView2` window costs 100-200 MB and an import can start many.
pub struct QueueSearch {
    app: AppHandle,
    profile_dir: std::path::PathBuf,
    one_at_a_time: Arc<tokio::sync::Semaphore>,
}

impl QueueSearch {
    pub fn new(app: AppHandle, profile_dir: std::path::PathBuf) -> Self {
        Self {
            app,
            profile_dir,
            one_at_a_time: Arc::new(tokio::sync::Semaphore::new(1)),
        }
    }
}

impl std::fmt::Debug for QueueSearch {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("QueueSearch")
            .field("profile_dir", &self.profile_dir)
            .finish_non_exhaustive()
    }
}

impl dv_queue::PageSearch for QueueSearch {
    fn find_video(
        &self,
        url: String,
        proxy: Option<String>,
        need: CaptureNeed,
    ) -> std::pin::Pin<Box<dyn std::future::Future<Output = Option<CaptureReport>> + Send>> {
        let app = self.app.clone();
        let profile_dir = self.profile_dir.clone();
        let permits = Arc::clone(&self.one_at_a_time);
        Box::pin(async move {
            // The permit (and the window) are released even if the queue abandons the future.
            let _permit = permits.acquire_owned().await.ok()?;
            find_video(&app, &profile_dir, &url, proxy.as_deref(), need, false).await
        })
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, reason = "test")]
mod tests {
    use super::*;

    fn url(s: &str) -> Url {
        Url::parse(s).expect("url")
    }

    #[test]
    fn navigation_refuses_the_app_and_this_computer() {
        for bad in [
            "http://tauri.localhost/",
            "https://tauri.localhost/index.html",
            "http://ipc.localhost/plugin%3Aevent%7Clisten",
            "http://TAURI.LOCALHOST./",
            "http://localhost:1420/",
            "http://localhost./",
            "http://any.localhost/",
            "http://127.0.0.1/",
            "http://127.1:8080/",
            "http://127.255.0.9/",
            "http://0.0.0.0/",
            "http://[::1]:1420/",
            "http://[::]/",
            "http://[::ffff:127.0.0.1]/",
        ] {
            assert!(!allows_navigation(&url(bad)), "{bad}");
        }
    }

    #[test]
    fn navigation_refuses_other_schemes() {
        for bad in [
            "tauri://localhost/",
            "file:///C:/Windows/win.ini",
            "ms-msdt:/id",
            "javascript:alert(1)",
            "data:text/html,x",
            "blob:https://example.com/abc",
            "ftp://example.com/",
        ] {
            assert!(!allows_navigation(&url(bad)), "{bad}");
        }
    }

    #[test]
    fn navigation_allows_ordinary_sites() {
        for good in [
            "https://www.example.com/watch?v=1",
            "http://example.org/",
            "https://localhost.example.com/",
            "https://notlocalhost/",
            "http://192.168.1.10/video",
            "https://[2001:db8::1]/",
        ] {
            assert!(allows_navigation(&url(good)), "{good}");
        }
    }

    /// A local link does not open the window: `find_video` returns `None` at once.
    #[test]
    fn capture_target_skips_links_the_window_would_refuse() {
        assert_eq!(
            capture_target(" https://example.com/a ").map(String::from),
            Some("https://example.com/a".to_owned())
        );
        for bad in [
            "http://localhost:8080/video",
            "http://127.0.0.1/",
            "http://tauri.localhost/",
            "file:///C:/x.mp4",
            "not a url",
            "",
        ] {
            assert_eq!(capture_target(bad), None, "{bad:?}");
        }
    }

    /// Expected arguments: wry's defaults, the proxy, and no `WebRTC` outside it.
    fn proxy_arg(server: &str) -> String {
        format!(
            "{WRY_DEFAULT_ARGS} --proxy-server={server} \
             --webrtc-ip-handling-policy=disable_non_proxied_udp"
        )
    }

    #[test]
    fn videos_on_local_addresses_are_dropped() {
        let item = |url: &str| dv_extractor::capture::Candidate {
            url: url.to_owned(),
            duration: 100.0,
        };
        let mut report = CaptureReport {
            items: vec![
                item("http://127.0.0.1:8080/a.mp4"),
                item("http://localhost/a.mp4"),
                item("https://cdn.example/a.mp4"),
            ],
            ..CaptureReport::default()
        };
        drop_local_items(&mut report, false);
        assert_eq!(report.items, [item("https://cdn.example/a.mp4")]);
    }

    #[test]
    fn videos_in_the_local_network_need_a_page_in_it() {
        let local = [
            "http://192.168.1.1/a.mp4",
            "http://10.0.0.5/a.mp4",
            "http://172.16.0.9/a.mp4",
            "http://169.254.1.1/a.mp4",
            "http://100.64.0.1/a.mp4",
            "http://[fd00::1]/a.mp4",
            "http://[fe80::1]/a.mp4",
            "http://[::ffff:192.168.1.1]/a.mp4",
            "http://[::192.168.1.1]/a.mp4",
            "http://[64:ff9b::192.168.1.1]/a.mp4",
            "http://[fec0::1]/a.mp4",
            "http://198.18.0.1/a.mp4",
            "http://nas/a.mp4",
            "http://nas.local/a.mp4",
        ];
        let report = || CaptureReport {
            items: local
                .iter()
                .map(|url| dv_extractor::capture::Candidate {
                    url: (*url).to_owned(),
                    duration: 100.0,
                })
                .collect(),
            ..CaptureReport::default()
        };
        let mut from_public_page = report();
        drop_local_items(&mut from_public_page, false);
        assert_eq!(from_public_page.items, []);
        let mut from_local_page = report();
        drop_local_items(&mut from_local_page, true);
        assert_eq!(from_local_page.items.len(), local.len());
        for public in [
            "https://1.1.1.1/a.mp4",
            "https://100.128.0.1/a.mp4",
            "https://[2606:4700::1111]/a.mp4",
            "https://[64:ff9b::1.1.1.1]/a.mp4",
            "https://a.example/b",
        ] {
            assert!(!is_private_host(&url(public)), "{public}");
        }
    }

    #[test]
    fn webview_args_never_fall_back_to_the_direct_network() {
        assert_eq!(webview_args(None), Ok(None));
        assert_eq!(webview_args(Some("  ")), Ok(None));
        let args = webview_args(Some("socks5://127.0.0.1:9050"))
            .unwrap()
            .unwrap();
        assert!(args.contains("--proxy-server=socks5://127.0.0.1:9050"));
        assert!(webview_args(Some("https://proxy.lan:443")).is_err());
    }

    #[test]
    fn webview_proxy_keeps_http_and_socks5() {
        assert_eq!(
            webview_proxy("http://proxy.lan:3128").unwrap(),
            proxy_arg("http://proxy.lan:3128")
        );
        assert_eq!(
            webview_proxy("socks5://127.0.0.1:9050").unwrap(),
            proxy_arg("socks5://127.0.0.1:9050")
        );
        assert_eq!(
            webview_proxy("http://[2001:db8::1]:8080").unwrap(),
            proxy_arg("http://[2001:db8::1]:8080")
        );
    }

    /// The port is always explicit: never `--proxy-server=http://host:` (malformed).
    #[test]
    fn webview_proxy_always_has_a_port() {
        assert_eq!(
            webview_proxy("http://proxy.lan").unwrap(),
            proxy_arg("http://proxy.lan:80")
        );
        assert_eq!(
            webview_proxy("http://proxy.lan:80/").unwrap(),
            proxy_arg("http://proxy.lan:80")
        );
        assert_eq!(
            webview_proxy("socks5://proxy.lan").unwrap(),
            proxy_arg("socks5://proxy.lan:1080")
        );
        assert_eq!(
            webview_proxy("socks5h://proxy.lan").unwrap(),
            proxy_arg("socks5://proxy.lan:1080")
        );
    }

    #[test]
    fn webview_proxy_maps_socks5h_to_socks5_without_credentials() {
        let args = webview_proxy("socks5h://user:pw@proxy.lan:1081").unwrap();
        assert_eq!(args, proxy_arg("socks5://proxy.lan:1081"));
        assert!(!args.contains("pw"), "{args}");
    }

    // --- Waiting with a check of a list's links -----------------------------------------------

    use dv_core::{AnalyzeResult, PlaylistInfo};
    use dv_extractor::capture::Candidate;
    use std::sync::Mutex;
    use std::sync::atomic::AtomicBool;

    const PROFILE: &str = "https://www.social.example/name/";

    /// Calls received by the fake check: links and title.
    type Calls = Arc<Mutex<Vec<(Vec<String>, Option<String>)>>>;

    /// Records when it is dropped (check abandoned).
    struct Flag(Arc<AtomicBool>);

    impl Drop for Flag {
        fn drop(&mut self) {
            self.0.store(true, Ordering::SeqCst);
        }
    }

    fn grid(n: usize) -> Vec<String> {
        let mut links = vec![
            "https://www.social.example/".to_owned(),
            "https://www.social.example/name/reels/".to_owned(),
        ];
        links.extend(
            (0..n).map(|i| format!("https://www.social.example/name/reel/DQ{i:02}aBcDeF/")),
        );
        links
    }

    fn seen(links: Vec<String>, items: Vec<Candidate>) -> Seen {
        Seen {
            report: Some(CaptureReport {
                title: Some("Name (@name)".to_owned()),
                image: None,
                items,
            }),
            links,
            closed: false,
        }
    }

    fn main_video() -> Vec<Candidate> {
        vec![Candidate {
            url: "https://cdn.social.example/ep.mp4".to_owned(),
            duration: 1440.0,
        }]
    }

    fn playlist() -> Box<Analysis> {
        Box::new(Analysis {
            result: AnalyzeResult::Playlist(PlaylistInfo {
                id: "page-x".to_owned(),
                extractor: "downvid:page".to_owned(),
                webpage_url: PROFILE.to_owned(),
                title: "Name".to_owned(),
                uploader: None,
                entry_count: Some(2),
                entries: Vec::new(),
            }),
            choices: None,
        })
    }

    /// Fake check: records the received links and answers with `answer`.
    fn recorder(
        calls: &Calls,
        answer: Option<Box<Analysis>>,
    ) -> impl FnOnce(Vec<String>, Option<String>) -> ListCheck<'static> {
        let calls = Arc::clone(calls);
        move |list, title| {
            calls.lock().unwrap().push((list, title));
            Box::pin(async move { answer })
        }
    }

    fn far() -> Instant {
        Instant::now() + Duration::from_secs(30)
    }

    #[tokio::test]
    async fn settled_grid_becomes_a_list_without_waiting_for_the_deadline() {
        let (_tx, mut rx) = watch::channel(seen(grid(12), Vec::new()));
        let calls = Arc::default();
        let started = Instant::now();
        let outcome = wait_or_list(
            &mut rx,
            far(),
            Duration::ZERO,
            PROFILE,
            CaptureNeed::Silent,
            recorder(&calls, Some(playlist())),
        )
        .await;
        assert!(matches!(outcome, Wait::List(_)), "{outcome:?}");
        assert!(started.elapsed() < Duration::from_secs(5));
        let calls = calls.lock().unwrap();
        assert_eq!(calls.len(), 1);
        assert_eq!(calls[0].0, grid(12)[2..]);
        assert_eq!(calls[0].1.as_deref(), Some("Name (@name)"));
    }

    #[tokio::test]
    async fn main_video_wins_over_the_links() {
        let (_tx, mut rx) = watch::channel(seen(grid(12), main_video()));
        let calls = Arc::default();
        let outcome = wait_or_list(
            &mut rx,
            Instant::now() + Duration::from_millis(100),
            Duration::ZERO,
            PROFILE,
            CaptureNeed::Interactive,
            recorder(&calls, Some(playlist())),
        )
        .await;
        assert!(matches!(outcome, Wait::MainVideo), "{outcome:?}");
        assert!(calls.lock().unwrap().is_empty());
    }

    /// The main video arrives during the check: it wins and the check (the yt-dlp process) is
    /// abandoned.
    #[tokio::test]
    async fn main_video_during_the_check_drops_the_check() {
        let (tx, mut rx) = watch::channel(seen(grid(12), Vec::new()));
        let (called_tx, called_rx) = tokio::sync::oneshot::channel();
        let dropped = Arc::new(AtomicBool::new(false));
        let flag = Flag(Arc::clone(&dropped));
        let start = move |_: Vec<String>, _: Option<String>| -> ListCheck<'static> {
            let _ = called_tx.send(());
            Box::pin(async move {
                let _flag = flag;
                std::future::pending::<Option<Box<Analysis>>>().await
            })
        };
        let task = tokio::spawn(async move {
            wait_or_list(
                &mut rx,
                Instant::now() + Duration::from_secs(1),
                Duration::ZERO,
                PROFILE,
                CaptureNeed::Interactive,
                start,
            )
            .await
        });
        called_rx.await.unwrap();
        tx.send_modify(|seen| seen.report.as_mut().unwrap().items = main_video());
        let outcome = tokio::time::timeout(Duration::from_secs(10), task)
            .await
            .expect("the wait must end with the main video")
            .unwrap();
        assert!(matches!(outcome, Wait::MainVideo), "{outcome:?}");
        assert!(dropped.load(Ordering::SeqCst));
    }

    /// The check yields a list just as the main video arrives: the video wins.
    #[tokio::test]
    async fn main_video_arriving_with_the_list_still_wins() {
        let (tx, mut rx) = watch::channel(seen(grid(12), Vec::new()));
        let tx = Arc::new(tx);
        let page = Arc::clone(&tx);
        let start = move |_: Vec<String>, _: Option<String>| -> ListCheck<'static> {
            Box::pin(async move {
                page.send_modify(|seen| seen.report.as_mut().unwrap().items = main_video());
                Some(playlist())
            })
        };
        let outcome = wait_or_list(
            &mut rx,
            Instant::now() + Duration::from_millis(200),
            Duration::ZERO,
            PROFILE,
            CaptureNeed::Silent,
            start,
        )
        .await;
        assert!(matches!(outcome, Wait::MainVideo), "{outcome:?}");
    }

    /// A check without a list: wait until the deadline as before, with a single check.
    #[tokio::test]
    async fn failed_check_falls_back_to_the_timeout() {
        let (_tx, mut rx) = watch::channel(seen(grid(12), Vec::new()));
        let calls = Arc::default();
        let deadline = Instant::now() + Duration::from_millis(200);
        let outcome = wait_or_list(
            &mut rx,
            deadline,
            Duration::ZERO,
            PROFILE,
            CaptureNeed::Interactive,
            recorder(&calls, None),
        )
        .await;
        assert!(matches!(outcome, Wait::Timeout), "{outcome:?}");
        assert!(Instant::now() >= deadline);
        assert_eq!(calls.lock().unwrap().len(), 1);
    }

    #[tokio::test]
    async fn too_few_links_or_an_embed_never_start_a_check() {
        for (links, need) in [
            (grid(2), CaptureNeed::Silent),
            (grid(12), CaptureNeed::Quiet),
            (Vec::new(), CaptureNeed::Interactive),
        ] {
            let (_tx, mut rx) = watch::channel(seen(links, Vec::new()));
            let calls = Arc::default();
            let outcome = wait_or_list(
                &mut rx,
                Instant::now() + Duration::from_millis(50),
                Duration::ZERO,
                PROFILE,
                need,
                recorder(&calls, Some(playlist())),
            )
            .await;
            assert!(matches!(outcome, Wait::Timeout), "{need:?}: {outcome:?}");
            assert!(calls.lock().unwrap().is_empty(), "{need:?}");
        }
    }

    /// Links still settling at the deadline: the check starts anyway, and the window waits for
    /// its outcome instead of showing itself.
    #[tokio::test]
    async fn deadline_starts_the_check_and_waits_for_it() {
        let (_tx, mut rx) = watch::channel(seen(grid(12), Vec::new()));
        let calls = Arc::default();
        let outcome = wait_or_list(
            &mut rx,
            Instant::now() + Duration::from_millis(50),
            Duration::from_secs(30),
            PROFILE,
            CaptureNeed::Interactive,
            recorder(&calls, Some(playlist())),
        )
        .await;
        assert!(matches!(outcome, Wait::List(_)), "{outcome:?}");
        assert_eq!(calls.lock().unwrap().len(), 1);
    }

    #[tokio::test]
    async fn closed_window_ends_the_wait() {
        let mut closed = seen(grid(12), Vec::new());
        closed.closed = true;
        let (_tx, mut rx) = watch::channel(closed);
        let calls = Arc::default();
        let outcome = wait_or_list(
            &mut rx,
            far(),
            Duration::ZERO,
            PROFILE,
            CaptureNeed::Interactive,
            recorder(&calls, Some(playlist())),
        )
        .await;
        assert!(matches!(outcome, Wait::Closed), "{outcome:?}");
    }

    #[test]
    fn page_list_drops_what_the_window_would_refuse() {
        let mut links = grid(3);
        links.extend((0..3).map(|i| format!("http://localhost/name/reel/DQ{i:02}aBcDeF/")));
        assert_eq!(page_list(PROFILE, &links), grid(3)[2..]);
    }

    /// Never the direct network: a scheme the `WebView` cannot use is an error, not an ignored
    /// proxy.
    #[test]
    fn webview_proxy_refuses_what_the_webview_cannot_use() {
        let err = webview_proxy("https://proxy.lan:443").unwrap_err();
        assert!(err.contains("https://"), "{err}");
        for bad in [
            "socks4://proxy.lan:1080",
            "proxy.lan:8080",
            "not valid",
            "socks5://",
            // Host that would end up on Chromium's command line with stray characters.
            "socks5://pro%20xy:1080",
            "socks5://a\"b:1080",
        ] {
            assert!(webview_proxy(bad).is_err(), "{bad}");
        }
        // The message never includes the address (it may contain credentials).
        let err = webview_proxy("https://user:secret@proxy.lan").unwrap_err();
        assert!(!err.contains("secret"), "{err}");
    }
}
