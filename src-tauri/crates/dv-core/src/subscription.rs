//! Subscriptions to channels and playlists.
//!
//! A subscription periodically checks a channel or playlist and queues new items with the
//! chosen quality. Already seen ids are stored in the database (not in yt-dlp's
//! `--download-archive` file): this way the first check can record the backlog without
//! downloading it.

use serde::{Deserialize, Serialize};
use specta::Type;

use crate::choice::FormatRequest;
use crate::download::SubtitleRequest;
use crate::error::UserError;

/// Subscription identifier (UUID v7 in text form).
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize, Type)]
#[serde(transparent)]
pub struct SubscriptionId(pub String);

impl std::fmt::Display for SubscriptionId {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

/// Allowed check intervals, in minutes.
pub const MIN_CHECK_MINUTES: u32 = 15;
pub const MAX_CHECK_MINUTES: u32 = 7 * 24 * 60;

/// Most recent items read at each check of a channel (`--playlist-end`); a playlist is read whole.
pub const CHECK_WINDOW: u32 = 15;

/// Data to create a subscription.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct NewSubscription {
    /// URL of the channel or playlist.
    pub url: String,
    pub request: FormatRequest,
    pub subtitles: Option<SubtitleRequest>,
    /// Base folder; `None` = the one from the settings. Files go into a subfolder
    /// named after the channel.
    pub output_dir: Option<String>,
    pub check_every_m: u32,
    /// On the first check, also download the latest N items already published (0 = none:
    /// they are only recorded, and only items published later are downloaded).
    pub download_latest: u32,
    /// Skip Shorts (known duration of at most 60 s).
    pub skip_shorts: bool,
    /// Skip live streams in progress and scheduled ones.
    pub skip_live: bool,
}

/// A subscription as the UI sees it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct Subscription {
    pub id: SubscriptionId,
    pub url: String,
    /// Title of the channel or playlist (from the first check).
    pub title: Option<String>,
    pub request: FormatRequest,
    pub subtitles: Option<SubtitleRequest>,
    pub output_dir: Option<String>,
    pub check_every_m: u32,
    pub enabled: bool,
    pub skip_shorts: bool,
    pub skip_live: bool,
    /// Last check (Unix milliseconds) and its outcome.
    #[specta(type = Option<f64>)]
    pub last_check_at: Option<i64>,
    pub last_error: Option<UserError>,
    /// Total items queued by this subscription.
    pub queued_total: u32,
    #[specta(type = f64)]
    pub created_at: i64,
}

/// Payload of `subs://checked`, sent at every check (including failed ones).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct SubscriptionChecked {
    pub id: SubscriptionId,
    /// New items queued by this check.
    pub new_items: u32,
    pub error: Option<UserError>,
}

/// An item read from the channel during a check.
#[derive(Debug, Clone, PartialEq)]
pub struct FeedItem {
    pub id: String,
    pub url: String,
    pub title: Option<String>,
    pub duration_s: Option<f64>,
    /// Live stream in progress.
    pub live: bool,
    /// Scheduled: a premiere or a live stream that has not started.
    pub upcoming: bool,
}

/// Decides which items of a check get queued (pure function).
///
/// `items` is ordered from the most recent. `seen(id)` tells whether the id is already
/// recorded. On the first check (`first_check`) only the `download_latest` most recent items are
/// queued (after the filters); on later checks, all unseen ones. Returns the items to queue,
/// oldest first (so the queue order follows publication order). Items dropped by the filters
/// are not queued but must still be recorded as seen by the caller. Upcoming items are the
/// exception: they cannot be downloaded yet, so they are never queued, and the caller must not
/// record them, or they would be lost once published.
pub fn select_new(
    items: &[FeedItem],
    seen: impl Fn(&str) -> bool,
    first_check: bool,
    download_latest: u32,
    skip_shorts: bool,
    skip_live: bool,
) -> Vec<&FeedItem> {
    let is_short = |item: &FeedItem| item.duration_s.is_some_and(|d| d > 0.0 && d <= 60.0);
    let keep = |item: &&FeedItem| {
        !(item.upcoming || (skip_live && item.live) || (skip_shorts && is_short(item)))
    };
    let mut chosen: Vec<&FeedItem> = if first_check {
        items
            .iter()
            .filter(keep)
            .take(usize::try_from(download_latest).unwrap_or(usize::MAX))
            .collect()
    } else {
        items
            .iter()
            .filter(|item| !seen(&item.id))
            .filter(keep)
            .collect()
    };
    chosen.reverse();
    chosen
}

/// An empty or whitespace-only folder means "none": the one from the settings is used
/// (otherwise it would become a path relative to the working directory).
#[must_use]
pub fn normalize_output_dir(dir: Option<String>) -> Option<String> {
    dir.filter(|d| !d.trim().is_empty())
}

/// Problems of a `NewSubscription` (empty = valid).
pub fn validate_new(new: &NewSubscription) -> Vec<String> {
    let mut problems = Vec::new();
    let url = new.url.trim().to_ascii_lowercase();
    if !(url.starts_with("http://") || url.starts_with("https://")) || url.contains(' ') {
        problems.push("The channel link is not valid.".to_owned());
    }
    if !(MIN_CHECK_MINUTES..=MAX_CHECK_MINUTES).contains(&new.check_every_m) {
        problems.push(format!(
            "The interval must be between {MIN_CHECK_MINUTES} minutes and 7 days."
        ));
    }
    if new.download_latest > CHECK_WINDOW {
        problems.push(format!(
            "At most {CHECK_WINDOW} items can be downloaded on the first check."
        ));
    }
    problems
}

#[cfg(test)]
mod tests {
    use super::*;

    fn item(id: &str, duration: Option<f64>, live: bool) -> FeedItem {
        FeedItem {
            id: id.to_owned(),
            url: format!("https://x/{id}"),
            title: None,
            duration_s: duration,
            live,
            upcoming: false,
        }
    }

    fn ids(items: &[&FeedItem]) -> Vec<String> {
        items.iter().map(|i| i.id.clone()).collect()
    }

    #[test]
    fn blank_output_dir_is_none() {
        assert_eq!(normalize_output_dir(None), None);
        assert_eq!(normalize_output_dir(Some(String::new())), None);
        assert_eq!(normalize_output_dir(Some("  \t".to_owned())), None);
        assert_eq!(
            normalize_output_dir(Some(r"D:\Video".to_owned())).as_deref(),
            Some(r"D:\Video")
        );
    }

    #[test]
    fn first_check_takes_only_the_latest_n() {
        let items = [
            item("c", None, false),
            item("b", None, false),
            item("a", None, false),
        ];
        assert!(select_new(&items, |_| false, true, 0, false, false).is_empty());
        assert_eq!(
            ids(&select_new(&items, |_| false, true, 2, false, false)),
            ["b", "c"]
        );
    }

    #[test]
    fn later_checks_take_unseen_items_oldest_first() {
        let items = [
            item("d", None, false),
            item("c", None, false),
            item("b", None, false),
        ];
        let seen = |id: &str| id == "b";
        assert_eq!(
            ids(&select_new(&items, seen, false, 0, false, false)),
            ["c", "d"]
        );
    }

    #[test]
    fn filters_skip_shorts_and_live() {
        let items = [
            item("live", None, true),
            item("short", Some(45.0), false),
            item("long", Some(600.0), false),
            item("unknown", None, false),
        ];
        assert_eq!(
            ids(&select_new(&items, |_| false, false, 0, true, true)),
            ["unknown", "long"]
        );
        assert_eq!(
            select_new(&items, |_| false, false, 0, false, false).len(),
            4
        );
        assert_eq!(
            ids(&select_new(&items, |_| false, true, 1, true, true)),
            ["long"]
        );
    }

    #[test]
    fn upcoming_items_are_never_chosen() {
        let items = [
            FeedItem {
                upcoming: true,
                ..item("premiere", None, false)
            },
            item("a", None, false),
        ];
        for first_check in [true, false] {
            assert_eq!(
                ids(&select_new(&items, |_| false, first_check, 1, false, false)),
                ["a"]
            );
        }
    }

    #[test]
    fn validation() {
        let mut new = NewSubscription {
            url: "https://www.youtube.com/@channel".to_owned(),
            request: FormatRequest::Audio {
                container: crate::Container::Mp3,
                bitrate_k: Some(320),
            },
            subtitles: None,
            output_dir: None,
            check_every_m: 60,
            download_latest: 3,
            skip_shorts: true,
            skip_live: true,
        };
        assert!(validate_new(&new).is_empty());
        new.url = "channel".to_owned();
        new.check_every_m = 5;
        new.download_latest = 99;
        assert_eq!(validate_new(&new).len(), 3);
    }
}
