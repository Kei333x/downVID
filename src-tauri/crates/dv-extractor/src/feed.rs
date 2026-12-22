//! Reading the feed of a channel or playlist for subscriptions.
//!
//! A single `yt-dlp -J --flat-playlist` invocation. The **root** of a `YouTube` channel returns
//! the tabs (Videos, Live, Shorts) as nested playlists without a `url`: to get the items you need
//! the `/videos` tab (see [`feed_url`]).
//!
//! A channel lists the newest items first: the first [`CHECK_WINDOW`] are enough, and it may have
//! tens of thousands. In a playlist the new items may be at the end or anywhere (sorted by hand),
//! so it is read whole. An address counts as a playlist only if it says so ([`listing`]).
//!
//! "The latest N" of a `YouTube` playlist made by a user (`PL…`) are the **last** N: new videos are
//! added at the end. For any other list they are the first N, because sites list the newest first
//! (also `YouTube` for the uploads and the liked videos). It is a convention, the order of a list
//! says nothing about dates; it only matters for the first check and for the order of the queue.

use std::ffi::OsString;
use std::path::Path;
use std::time::Duration;

use dv_core::subscription::{CHECK_WINDOW, FeedItem};
use dv_core::{ErrorCode, UserError};
use serde_json::Value;

use crate::analyze::{
    ANALYZE_TIMEOUT, AnalyzeTools, CookieCopy, cookies_copy, push_cookies, push_proxy, run,
    validate_url, yt_dlp_command,
};
use crate::errors::{classify_stderr, user_message};
use crate::lenient;

/// Maximum time to read the latest items of a channel.
pub const FEED_TIMEOUT: Duration = Duration::from_secs(120);

/// Maximum time to read a whole list: thousands of items need many pages.
pub const WHOLE_FEED_TIMEOUT: Duration = ANALYZE_TIMEOUT;

/// The JSON of a flat entry takes 1-2 KB: enough for tens of thousands of items.
const MAX_JSON_BYTES: usize = 64 * 1024 * 1024;

/// Items of a channel or playlist.
#[derive(Debug, Clone, PartialEq)]
pub struct Feed {
    pub title: Option<String>,
    /// Most recent first (see the module documentation).
    pub items: Vec<FeedItem>,
    /// The list was read to its end, not only the latest [`CHECK_WINDOW`].
    pub whole: bool,
    /// The site counts more items than those received: some are hidden, or a page was lost.
    pub incomplete: bool,
    /// The site lists the oldest first: `items` is in the opposite order.
    pub oldest_first: bool,
}

impl Feed {
    /// The first [`CHECK_WINDOW`] items in the order of the site.
    #[must_use]
    pub fn first_listed(&self) -> &[FeedItem] {
        let window = self.items.len().min(CHECK_WINDOW as usize);
        if self.oldest_first {
            &self.items[self.items.len() - window..]
        } else {
            &self.items[..window]
        }
    }
}

/// Why a feed could not be read.
#[derive(Debug, Clone, PartialEq)]
pub struct FeedError {
    pub error: UserError,
    /// It may work in a few minutes. Not for a whole list that takes too long, which would take as
    /// long again, nor for a site that asks for fewer requests.
    pub passing: bool,
}

impl From<UserError> for FeedError {
    fn from(error: UserError) -> Self {
        let passing = error.code == ErrorCode::Network;
        Self { error, passing }
    }
}

/// Message when the link is neither a channel nor a playlist.
pub const NOT_A_FEED: &str = "The link is not a channel or a playlist.";

/// Suffix that `YouTube` adds to the title of the `/videos` tab.
const VIDEOS_TAB_SUFFIX: &str = " - Videos";

/// URL to read for a subscription: for a `YouTube` channel without a tab (`/@name`,
/// `/channel/…`, `/c/…`, `/user/…`) it appends `/videos`; anything else is left as is.
pub fn feed_url(url: &str) -> String {
    let url = url.trim();
    let lower = url.to_ascii_lowercase();
    let scheme_len = ["https://", "http://"]
        .iter()
        .find(|scheme| lower.starts_with(*scheme))
        .map_or(0, |scheme| scheme.len());
    if scheme_len == 0 {
        return url.to_owned();
    }
    let rest = &url[scheme_len..];
    let (host, tail) = rest.split_once('/').unwrap_or((rest, ""));
    let host = host.to_ascii_lowercase();
    let host = host
        .strip_prefix("www.")
        .or_else(|| host.strip_prefix("m."))
        .unwrap_or(&host);
    if host != "youtube.com" {
        return url.to_owned();
    }
    // A channel does not need the query and fragment: they are dropped.
    let path = tail.split(['?', '#']).next().unwrap_or("");
    let segments: Vec<&str> = path.split('/').filter(|s| !s.is_empty()).collect();
    let is_channel = match segments.as_slice() {
        [first] => first.starts_with('@') && first.len() > 1,
        [kind, _name] => ["channel", "c", "user"].contains(&kind.to_ascii_lowercase().as_str()),
        _ => false,
    };
    if !is_channel {
        return url.to_owned();
    }
    let authority_len = rest.len() - tail.len() - usize::from(rest.contains('/'));
    format!(
        "{}{}/{}/videos",
        &url[..scheme_len],
        &rest[..authority_len],
        segments.join("/")
    )
}

/// How a site lists the items of a feed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Listing {
    /// Channel, or a page that does not say what it is: the newest first, and the latest
    /// [`CHECK_WINDOW`] are enough.
    Channel,
    /// Playlist made by a user of `YouTube`: new items are added at the end.
    OldestFirst,
    /// Any other playlist.
    NewestFirst,
}

/// Parts of an address that sites use for playlists.
const PLAYLIST_SEGMENTS: &[&str] = &[
    "playlist",
    "playlists",
    "sets",
    "album",
    "albums",
    "showcase",
    "showcases",
    "series",
];

fn listing(url: &str) -> Listing {
    let Ok(url) = url::Url::parse(url.trim()) else {
        return Listing::Channel;
    };
    let host = url.host_str().unwrap_or_default();
    if host == "youtube.com" || host.ends_with(".youtube.com") || host == "youtu.be" {
        let list = url
            .query_pairs()
            .find(|(key, value)| key == "list" && !value.is_empty());
        return match list {
            None => Listing::Channel,
            Some((_, id)) if id.starts_with("PL") => Listing::OldestFirst,
            Some(_) => Listing::NewestFirst,
        };
    }
    let is_playlist = url.path_segments().is_some_and(|mut segments| {
        segments.any(|segment| {
            PLAYLIST_SEGMENTS
                .iter()
                .any(|name| segment.eq_ignore_ascii_case(name))
        })
    });
    if is_playlist {
        Listing::NewestFirst
    } else {
        Listing::Channel
    }
}

/// `yt-dlp` arguments to read the feed of `url` (whether or not it already went through
/// [`feed_url`]: this function applies it); `cookies` is the copy from [`cookies_copy`].
pub fn feed_args(
    url: &str,
    tools: &AnalyzeTools,
    cookies: Option<&Path>,
) -> Result<Vec<OsString>, UserError> {
    let url = validate_url(url)?;
    let mut args: Vec<OsString> = vec!["-J".into(), "--flat-playlist".into()];
    if listing(url) == Listing::Channel {
        args.push("--playlist-end".into());
        args.push(CHECK_WINDOW.to_string().into());
    }
    args.extend(
        [
            "--ignore-config",
            "--no-plugin-dirs",
            "--no-warnings",
            "--encoding",
            "utf-8",
            "--color",
            "no_color",
        ]
        .into_iter()
        .map(OsString::from),
    );
    if let Some(deno) = &tools.deno {
        let mut runtime = OsString::from("deno:");
        runtime.push(deno);
        args.push("--js-runtimes".into());
        args.push(runtime);
    }
    if let Some(ffmpeg) = &tools.ffmpeg {
        args.push("--ffmpeg-location".into());
        args.push(ffmpeg.into());
    }
    push_proxy(&mut args, tools);
    push_cookies(&mut args, cookies);
    args.push("--".into());
    args.push(feed_url(url).into());
    Ok(args)
}

/// Title and entries of a feed. Only entries with a `url` are kept (a nested tab without one is
/// dropped); a missing `id`, common outside `YouTube`, is replaced by the `url`.
pub fn parse_feed(json: &str) -> Result<(Option<String>, Vec<FeedItem>), serde_json::Error> {
    let root: Value = lenient::from_str(json)?;
    Ok(feed_from_root(&root))
}

/// `true` if the root is a playlist or a channel (it has `entries` and is `_type: "playlist"`);
/// a single video or a link of another kind is not.
fn is_playlist(root: &Value) -> bool {
    root.get("entries").is_some_and(Value::is_array)
        && root.get("_type").and_then(Value::as_str) == Some("playlist")
}

/// An entry that is itself a playlist or a tab (not a downloadable item).
fn is_playlist_entry(entry: &Value) -> bool {
    let text = |key: &str| entry.get(key).and_then(Value::as_str).unwrap_or_default();
    let ie_key = text("ie_key");
    let url = text("url").to_ascii_lowercase();
    text("_type") == "playlist"
        || ie_key.ends_with("Playlist")
        || ie_key.ends_with("Tab")
        || url.contains("youtube.com/playlist")
}

fn feed_from_root(root: &Value) -> (Option<String>, Vec<FeedItem>) {
    let title = root
        .get("title")
        .and_then(lenient::value_text)
        .map(|t| t.trim().to_owned())
        .filter(|t| !t.is_empty());
    let items = root
        .get("entries")
        .and_then(Value::as_array)
        .map(|entries| {
            entries
                .iter()
                .filter(|entry| !is_playlist_entry(entry))
                .filter_map(parse_entry)
                .collect()
        })
        .unwrap_or_default();
    (title, items)
}

fn parse_entry(entry: &Value) -> Option<FeedItem> {
    let text = |key: &str| {
        entry
            .get(key)
            .and_then(lenient::value_text)
            .filter(|v| !v.is_empty())
    };
    let url = text("url")?;
    let live_status = text("live_status");
    let live = live_status.as_deref() == Some("is_live")
        || entry.get("is_live").and_then(Value::as_bool) == Some(true);
    Some(FeedItem {
        id: text("id").unwrap_or_else(|| url.clone()),
        title: text("title"),
        url,
        duration_s: entry.get("duration").and_then(Value::as_f64),
        live,
        upcoming: live_status.as_deref() == Some("is_upcoming"),
    })
}

/// `true` if the site says that the list has many more items than those received: a page was lost.
/// A few missing ones are videos that the list hides, and will never arrive.
fn is_incomplete(root: &Value) -> bool {
    let received = root
        .get("entries")
        .and_then(Value::as_array)
        .map_or(0, Vec::len);
    root.get("playlist_count")
        .and_then(Value::as_u64)
        .is_some_and(|count| {
            u64::try_from(received)
                .is_ok_and(|received| count > received.saturating_add(CHECK_WINDOW.into()))
        })
}

/// Reads the feed of `url`.
pub async fn fetch_feed(url: &str, tools: &AnalyzeTools) -> Result<Feed, FeedError> {
    let timeout = match listing(url) {
        Listing::Channel => FEED_TIMEOUT,
        Listing::OldestFirst | Listing::NewestFirst => WHOLE_FEED_TIMEOUT,
    };
    fetch_within(url, tools, timeout).await
}

async fn fetch_within(
    url: &str,
    tools: &AnalyzeTools,
    timeout: Duration,
) -> Result<Feed, FeedError> {
    validate_url(url)?;
    // Declared before the process, so that the process is released first.
    let cookies = cookies_copy(url, tools)?;
    let listing = listing(url);
    let whole = listing != Listing::Channel;
    let spec = yt_dlp_command(tools)
        .args(feed_args(
            url,
            tools,
            cookies.as_ref().map(CookieCopy::path),
        )?)
        .timeout(timeout);
    let output = run(spec, MAX_JSON_BYTES).await?;
    if output.timed_out {
        return Err(FeedError {
            error: UserError {
                code: ErrorCode::Network,
                message: user_message(ErrorCode::Network).to_owned(),
                detail: Some("Reading the channel exceeded the time limit".to_owned()),
            },
            passing: !whole,
        });
    }
    if !output.success {
        return Err(classify_stderr(&output.stderr).into());
    }
    let root: Value = lenient::from_str(&output.stdout).map_err(|err| UserError {
        code: ErrorCode::Unknown,
        message: user_message(ErrorCode::Unknown).to_owned(),
        detail: Some(err.to_string()),
    })?;
    if !is_playlist(&root) {
        return Err(UserError {
            code: ErrorCode::Unsupported,
            message: NOT_A_FEED.to_owned(),
            detail: None,
        }
        .into());
    }
    let (title, mut items) = feed_from_root(&root);
    let oldest_first = listing == Listing::OldestFirst;
    if oldest_first {
        items.reverse();
    }
    // The title of the `/videos` tab is "Name - Videos": the channel only gets "Name".
    let is_tab = feed_url(url) != url.trim();
    let title = title.map(|t| {
        if is_tab {
            t.strip_suffix(VIDEOS_TAB_SUFFIX).unwrap_or(&t).to_owned()
        } else {
            t
        }
    });
    Ok(Feed {
        title,
        items,
        whole,
        incomplete: whole && is_incomplete(&root),
        oldest_first,
    })
}

#[cfg(test)]
#[allow(clippy::unwrap_used, reason = "test")]
mod tests {
    use std::path::PathBuf;

    use super::*;
    use crate::analyze::YT_DLP_MISSING;

    const FIXTURES: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/../../../tests/fixtures");

    fn fixture(name: &str) -> String {
        std::fs::read_to_string(format!("{FIXTURES}/feed/{name}")).unwrap()
    }

    #[test]
    fn channel_without_tab_gets_videos() {
        for (input, expected) in [
            (
                "https://www.youtube.com/@blenderstudio",
                "https://www.youtube.com/@blenderstudio/videos",
            ),
            (
                "https://www.youtube.com/@BlenderStudio/",
                "https://www.youtube.com/@BlenderStudio/videos",
            ),
            (
                " https://youtube.com/channel/UCz75RVbH8q2jdBJ4SnwuZZQ ",
                "https://youtube.com/channel/UCz75RVbH8q2jdBJ4SnwuZZQ/videos",
            ),
            (
                "https://m.youtube.com/c/BlenderStudio?sub_confirmation=1",
                "https://m.youtube.com/c/BlenderStudio/videos",
            ),
            (
                "http://www.youtube.com/user/Name",
                "http://www.youtube.com/user/Name/videos",
            ),
        ] {
            assert_eq!(feed_url(input), expected, "{input}");
        }
    }

    #[test]
    fn everything_else_is_unchanged() {
        for input in [
            "https://www.youtube.com/@blenderstudio/videos",
            "https://www.youtube.com/@blenderstudio/shorts",
            "https://www.youtube.com/channel/UCz75RVbH8q2jdBJ4SnwuZZQ/streams",
            "https://www.youtube.com/playlist?list=PL123",
            "https://www.youtube.com/watch?v=abc",
            "https://www.youtube.com/",
            "https://vimeo.com/user12345",
            "https://www.twitch.tv/@name",
            "https://example.com/youtube.com/@x",
        ] {
            assert_eq!(feed_url(input), input, "{input}");
        }
    }

    #[test]
    fn root_of_a_channel_has_no_items() {
        let (title, items) = parse_feed(&fixture("channel_root_tabs.json")).unwrap();
        assert_eq!(title.as_deref(), Some("Blender Studio"));
        assert!(items.is_empty());
    }

    #[test]
    fn videos_tab_has_fifteen_items() {
        let (title, items) = parse_feed(&fixture("channel_videos.json")).unwrap();
        assert_eq!(title.as_deref(), Some("Blender Studio - Videos"));
        assert_eq!(items.len(), 15);
        let first = &items[0];
        assert_eq!(first.id, "Q1fMMYyt0I4");
        assert_eq!(first.url, "https://www.youtube.com/watch?v=Q1fMMYyt0I4");
        assert_eq!(
            first.title.as_deref(),
            Some("Raising the Steaks - Blender Studio Log 32")
        );
        assert_eq!(first.duration_s, Some(855.0));
        assert!(!first.live);
    }

    #[test]
    fn live_flags_and_missing_fields() {
        let json = r#"{"title":"T","entries":[
            {"id":"a","url":"https://x/a","live_status":"is_live"},
            {"id":"b","url":"https://x/b","live_status":"is_upcoming"},
            {"id":"c","url":"https://x/c","is_live":true},
            {"id":"d","url":"https://x/d","live_status":"not_live","is_live":false},
            {"id":"e","url":"https://x/e","live_status":"was_live"},
            {"id":"f"},
            {"url":"https://x/g"},
            {"id":"h","url":null},
            null
        ]}"#;
        let (_, items) = parse_feed(json).unwrap();
        let live: Vec<_> = items
            .iter()
            .map(|i| (i.id.as_str(), i.live, i.upcoming))
            .collect();
        assert_eq!(
            live,
            [
                ("a", true, false),
                ("b", false, true),
                ("c", true, false),
                ("d", false, false),
                ("e", false, false),
                // Without an `id`, the address is the identifier.
                ("https://x/g", false, false)
            ]
        );
    }

    #[test]
    fn odd_values_do_not_lose_the_feed() {
        let (title, items) = parse_feed(
            r#"{"title":"cut \ud83d","entries":[
                {"id":22,"url":"https://x/a","title":7},
                {"id":"b","url":"https://x/b","title":"\ude00","duration":NaN},
                5,
                {"id":"c","url":"https://x/c","duration":1e999}]}"#,
        )
        .unwrap();
        assert_eq!(title.as_deref(), Some("cut \u{fffd}"));
        let ids: Vec<_> = items.iter().map(|i| i.id.as_str()).collect();
        assert_eq!(ids, ["22", "b", "c"]);
        assert_eq!(items[0].title.as_deref(), Some("7"));
        assert_eq!(items[1].duration_s, None);
    }

    #[test]
    fn nested_playlists_are_not_items() {
        let json = r#"{"_type":"playlist","title":"C","entries":[
            {"_type":"url","id":"p1","url":"https://www.youtube.com/playlist?list=PL1","ie_key":"YoutubeTab"},
            {"_type":"playlist","id":"p2","url":"https://x/p2"},
            {"_type":"url","id":"p3","url":"https://x/p3","ie_key":"SomethingPlaylist"},
            {"_type":"url","id":"v1","url":"https://www.youtube.com/watch?v=v1","ie_key":"Youtube"}]}"#;
        let (_, items) = parse_feed(json).unwrap();
        assert_eq!(
            items.iter().map(|i| i.id.as_str()).collect::<Vec<_>>(),
            ["v1"]
        );
    }

    #[test]
    fn only_playlists_with_entries_are_feeds() {
        let parse = |s: &str| serde_json::from_str::<Value>(s).unwrap();
        assert!(is_playlist(&parse(r#"{"_type":"playlist","entries":[]}"#)));
        assert!(!is_playlist(&parse(r#"{"_type":"video","id":"a"}"#)));
        assert!(!is_playlist(&parse(r#"{"_type":"playlist"}"#)));
        assert!(!is_playlist(&parse(r#"{"entries":[]}"#)));
        let real = parse(&fixture("channel_videos.json"));
        assert!(is_playlist(&real));
    }

    #[test]
    fn invalid_json_is_an_error_and_no_entries_is_empty() {
        assert!(parse_feed("not json").is_err());
        let (title, items) = parse_feed(r#"{"title":"  "}"#).unwrap();
        assert_eq!((title, items.len()), (None, 0));
    }

    fn tools() -> AnalyzeTools {
        AnalyzeTools {
            yt_dlp: PathBuf::from("yt-dlp.exe"),
            deno: Some(PathBuf::from("deno.exe")),
            ffmpeg: Some(PathBuf::from("ffmpeg.exe")),
            proxy: Some("http://p:1".to_owned()),
            cookies_dir: None,
            temp_dir: None,
        }
    }

    fn strings(args: &[OsString]) -> Vec<String> {
        args.iter()
            .map(|a| a.to_string_lossy().into_owned())
            .collect()
    }

    #[test]
    fn args_read_the_latest_window_and_put_url_last() {
        let args = strings(&feed_args("https://www.youtube.com/@channel", &tools(), None).unwrap());
        assert_eq!(
            &args[..4],
            ["-J", "--flat-playlist", "--playlist-end", "15"]
        );
        for flag in ["--ignore-config", "--no-plugin-dirs", "--no-warnings"] {
            assert!(args.contains(&flag.to_owned()), "{flag}");
        }
        assert!(args.windows(2).any(|w| w == ["--encoding", "utf-8"]));
        assert!(args.windows(2).any(|w| w == ["--color", "no_color"]));
        assert!(
            args.windows(2)
                .any(|w| w == ["--js-runtimes", "deno:deno.exe"])
        );
        assert!(
            args.windows(2)
                .any(|w| w == ["--ffmpeg-location", "ffmpeg.exe"])
        );
        assert!(args.windows(2).any(|w| w == ["--proxy", "http://p:1"]));
        assert_eq!(
            &args[args.len() - 2..],
            ["--", "https://www.youtube.com/@channel/videos"]
        );
        assert!(!args.contains(&"--no-playlist".to_owned()));
    }

    #[test]
    fn only_playlists_are_read_whole() {
        for (url, window, oldest_first) in [
            ("https://www.youtube.com/@channel", true, false),
            ("https://m.youtube.com/@channel/streams", true, false),
            ("https://www.youtube.com/channel/UC1/videos", true, false),
            ("https://www.youtube.com/playlist?list=PL123", false, true),
            ("https://music.youtube.com/playlist?list=PL123", false, true),
            ("https://www.youtube.com/watch?v=a&list=PL123", false, true),
            ("https://youtu.be/a?si=x&list=PL123", false, true),
            ("https://youtu.be/a", true, false),
            ("https://www.youtube.com/playlist?list=UU123", false, false),
            ("https://www.youtube.com/@channel/playlists", true, false),
            ("https://videos.example/people/name", true, false),
            ("https://videos.example/?list=PL123", true, false),
            ("https://videos.example/playlistings/a", true, false),
            ("https://videos.example/name?tab=playlists", true, false),
            ("https://videos.example/Playlist/name", false, false),
            ("https://videos.example/name/playlists/5", false, false),
            ("https://music.example/name/sets/first", false, false),
            ("https://music.example/album/first", false, false),
            ("https://music.example/name/albums/5", false, false),
            ("https://videos.example/showcase/123", false, false),
            ("https://videos.example/series/name", false, false),
        ] {
            let args = strings(&feed_args(url, &tools(), None).unwrap());
            assert_eq!(args.contains(&"--playlist-end".to_owned()), window, "{url}");
            assert_eq!(listing(url) == Listing::OldestFirst, oldest_first, "{url}");
        }
    }

    #[test]
    fn list_is_incomplete_only_if_the_site_counts_many_more_items() {
        for (json, incomplete) in [
            (r#"{"entries":[{},{}],"playlist_count":18}"#, true),
            (r#"{"entries":[{},{}],"playlist_count":17}"#, false),
            (r#"{"entries":[{},{}],"playlist_count":3}"#, false),
            (r#"{"entries":[{},{}],"playlist_count":2}"#, false),
            (r#"{"entries":[{},null],"playlist_count":2}"#, false),
            (r#"{"entries":[{}],"playlist_count":null}"#, false),
            (r#"{"entries":[]}"#, false),
        ] {
            let root: Value = serde_json::from_str(json).unwrap();
            assert_eq!(is_incomplete(&root), incomplete, "{json}");
        }
    }

    /// A list that is too long would take as long again in a few minutes.
    #[cfg(windows)]
    #[tokio::test]
    async fn timeout_of_a_whole_list_is_not_passing() {
        let root = std::env::temp_dir().join(format!("dv-feed-timeout-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        let yt_dlp = root.join("yt-dlp.cmd");
        std::fs::write(&yt_dlp, "@ping -n 60 127.0.0.1 >nul\r\n").unwrap();
        let tools = AnalyzeTools {
            yt_dlp,
            temp_dir: Some(root.join("temp")),
            ..tools()
        };
        for (url, passing) in [
            ("https://www.youtube.com/playlist?list=PL123", false),
            ("https://www.youtube.com/@channel", true),
        ] {
            let err = fetch_within(url, &tools, Duration::from_millis(50))
                .await
                .unwrap_err();
            assert_eq!(err.error.code, ErrorCode::Network);
            assert_eq!(err.passing, passing, "{url}");
        }
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn cookies_copy_is_passed_and_removed() {
        let root = std::env::temp_dir().join(format!("dv-feed-cookies-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(root.join("cookies")).unwrap();
        let tools = AnalyzeTools {
            cookies_dir: Some(root.join("cookies")),
            temp_dir: Some(root.join("temp")),
            ..tools()
        };
        let url = "https://www.youtube.com/@channel";
        assert!(cookies_copy(url, &tools).unwrap().is_none());
        let plain = strings(&feed_args(url, &tools, None).unwrap());
        assert!(!plain.contains(&"--cookies".to_owned()));

        let original = root.join("cookies").join("youtube.com.txt");
        std::fs::write(&original, "x").unwrap();
        let copy = cookies_copy(url, &tools).unwrap().unwrap();
        let args = strings(&feed_args(url, &tools, Some(copy.path())).unwrap());
        let passed = args
            .windows(2)
            .find(|w| w[0] == "--cookies")
            .map(|w| PathBuf::from(&w[1]))
            .unwrap();
        assert_ne!(passed, original);
        assert!(passed.starts_with(root.join("temp")) && passed.exists());
        drop(copy);
        assert!(!passed.exists());
        let _ = std::fs::remove_dir_all(root);
    }

    #[tokio::test]
    async fn fetch_removes_the_copy_even_on_error() {
        let root = std::env::temp_dir().join(format!("dv-feed-cookies-err-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(root.join("cookies")).unwrap();
        std::fs::write(root.join("cookies").join("youtube.com.txt"), "x").unwrap();
        let tools = AnalyzeTools {
            yt_dlp: root.join("yt-dlp-nonexistent.exe"),
            cookies_dir: Some(root.join("cookies")),
            temp_dir: Some(root.join("temp")),
            ..tools()
        };
        let err = fetch_feed("https://www.youtube.com/@channel", &tools)
            .await
            .unwrap_err();
        assert_eq!(err.error.message, YT_DLP_MISSING);
        assert!(!err.passing);
        // Only the folder for yt-dlp's own files stays.
        let left: Vec<_> = std::fs::read_dir(root.join("temp"))
            .unwrap()
            .map(|entry| entry.unwrap().file_name())
            .collect();
        assert_eq!(left, ["runtime"]);
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn args_reject_invalid_urls() {
        assert!(feed_args("channel", &tools(), None).is_err());
        assert!(feed_args("--exec=calc", &tools(), None).is_err());
    }

    /// Real feed of a channel **root** (normalized to `/videos`): only with `DV_E2E=1`.
    #[tokio::test]
    async fn e2e_real_channel_root() {
        if std::env::var_os("DV_E2E").is_none() {
            return;
        }
        let bin = concat!(env!("CARGO_MANIFEST_DIR"), "/../../binaries");
        let tools = AnalyzeTools {
            yt_dlp: format!("{bin}/yt-dlp-x86_64-pc-windows-msvc.exe").into(),
            deno: Some(format!("{bin}/deno-x86_64-pc-windows-msvc.exe").into()),
            ffmpeg: None,
            proxy: None,
            cookies_dir: None,
            temp_dir: None,
        };
        let Feed { title, items, .. } =
            fetch_feed("https://www.youtube.com/@blenderstudio", &tools)
                .await
                .unwrap();
        eprintln!("{title:?}: {} items", items.len());
        assert_eq!(title.as_deref(), Some("Blender Studio"));
        assert_eq!(items.len(), 15);
        assert!(
            items
                .iter()
                .all(|i| i.url.starts_with("https://www.youtube.com/watch?v="))
        );
    }
}
