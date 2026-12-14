//! Clipboard watching: detection of copied links and the polling task.

use std::time::{Duration, Instant};

use tauri::{AppHandle, Manager};
use tauri_plugin_clipboard_manager::ClipboardExt;
use tauri_specta::Event;

use crate::api::settings::{ClipboardUrl, enqueue_smart_url};
use crate::downloads::Downloads;

/// Interval between two clipboard reads.
const POLL_INTERVAL: Duration = Duration::from_millis(700);
/// A link that was already proposed is not proposed again for this long.
const DEDUP_WINDOW: Duration = Duration::from_secs(10);

/// Returns `text` if it is a single `http(s)` URL (after `trim`).
pub fn single_url(text: &str) -> Option<&str> {
    dv_extractor::analyze::validate_url(text).ok()
}

/// Pure detection and deduplication logic; the caller supplies the time.
#[derive(Debug, Default)]
pub struct ClipboardTracker {
    last_seen: Option<String>,
    last_proposed: Option<(String, Instant)>,
}

impl ClipboardTracker {
    /// Records the current content without proposing it (when watching is enabled).
    pub fn prime(&mut self, text: &str) {
        self.last_seen = Some(text.trim().to_owned());
    }

    /// Observes the clipboard text; returns the URL to propose if it is new.
    pub fn observe(&mut self, text: &str, now: Instant) -> Option<String> {
        let trimmed = text.trim();
        if self.last_seen.as_deref() == Some(trimmed) {
            return None;
        }
        self.last_seen = Some(trimmed.to_owned());
        let url = single_url(trimmed)?;
        if let Some((prev, at)) = &self.last_proposed
            && prev == url
            && now.saturating_duration_since(*at) < DEDUP_WINDOW
        {
            return None;
        }
        self.last_proposed = Some((url.to_owned(), now));
        Some(url.to_owned())
    }
}

fn read_clipboard(app: &AppHandle) -> Option<String> {
    app.clipboard().read_text().ok()
}

/// Starts the clipboard watcher task. It always runs, but only does work while
/// `clipboard_watch` is on and the window is unfocused.
pub fn spawn_watcher(app: AppHandle) {
    tauri::async_runtime::spawn(async move {
        let mut tracker = ClipboardTracker::default();
        let mut was_enabled = false;
        loop {
            tokio::time::sleep(POLL_INTERVAL).await;
            let Some(downloads) = app.try_state::<Downloads>() else {
                continue;
            };
            let enabled = downloads.flags.clipboard_watch();
            if enabled != was_enabled {
                was_enabled = enabled;
                if enabled && let Some(text) = read_clipboard(&app) {
                    tracker.prime(&text);
                }
                continue;
            }
            if !enabled {
                continue;
            }
            let focused = app
                .get_webview_window("main")
                .and_then(|w| w.is_focused().ok())
                .unwrap_or(false);
            if focused {
                continue;
            }
            let Some(text) = read_clipboard(&app) else {
                continue;
            };
            let Some(url) = tracker.observe(&text, Instant::now()) else {
                continue;
            };
            if downloads.flags.smart_mode() {
                let settings = downloads.settings.lock().await.clone();
                if let Err(err) = enqueue_smart_url(&downloads, &settings, &url).await {
                    log::warn!("Smart Mode from clipboard failed: {}", err.message);
                }
            } else if let Err(err) = (ClipboardUrl { url }).emit_to(&app, crate::MAIN_WINDOW) {
                log::warn!("clipboard://url event not sent: {err}");
            }
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(secs: u64, base: Instant) -> Instant {
        base + Duration::from_secs(secs)
    }

    #[test]
    fn single_url_cases() {
        assert_eq!(
            single_url("  https://a.example/x  \n"),
            Some("https://a.example/x")
        );
        assert_eq!(single_url("HTTP://a.example"), Some("HTTP://a.example"));
        assert_eq!(single_url("https://"), None);
        assert_eq!(single_url("ftp://a.example"), None);
        assert_eq!(single_url("look at https://a.example"), None);
        assert_eq!(single_url("https://a.example https://b.example"), None);
        assert_eq!(single_url("https://a.example\nhttps://b.example"), None);
        assert_eq!(single_url(""), None);
    }

    #[test]
    fn proposes_new_url_once() {
        let t0 = Instant::now();
        let mut tr = ClipboardTracker::default();
        assert_eq!(
            tr.observe("https://a.example/1", t0).as_deref(),
            Some("https://a.example/1")
        );
        assert_eq!(tr.observe("https://a.example/1", at(1, t0)), None);
        assert_eq!(tr.observe(" https://a.example/1\n", at(2, t0)), None);
    }

    #[test]
    fn ignores_non_urls() {
        let t0 = Instant::now();
        let mut tr = ClipboardTracker::default();
        assert_eq!(tr.observe("hello", t0), None);
        assert_eq!(
            tr.observe("https://a.example https://b.example", at(1, t0)),
            None
        );
    }

    #[test]
    fn same_url_within_ten_seconds_is_not_reproposed() {
        let t0 = Instant::now();
        let mut tr = ClipboardTracker::default();
        assert!(tr.observe("https://a.example/1", t0).is_some());
        // Copy other text, then the same link again within 10 s.
        assert_eq!(tr.observe("text", at(2, t0)), None);
        assert_eq!(tr.observe("https://a.example/1", at(5, t0)), None);
        // Ten seconds after the proposal it can be proposed again.
        assert_eq!(tr.observe("text", at(11, t0)), None);
        assert!(tr.observe("https://a.example/1", at(12, t0)).is_some());
    }

    #[test]
    fn different_url_is_proposed_immediately() {
        let t0 = Instant::now();
        let mut tr = ClipboardTracker::default();
        assert!(tr.observe("https://a.example/1", t0).is_some());
        assert!(tr.observe("https://a.example/2", at(1, t0)).is_some());
    }

    #[test]
    fn primed_content_is_not_proposed() {
        let t0 = Instant::now();
        let mut tr = ClipboardTracker::default();
        tr.prime("https://a.example/old");
        assert_eq!(tr.observe("https://a.example/old", t0), None);
        assert!(tr.observe("https://a.example/new", at(1, t0)).is_some());
    }
}
