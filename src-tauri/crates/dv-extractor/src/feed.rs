//! Reading the feed of a channel or playlist for subscriptions.
//!
//! A single `yt-dlp -J --flat-playlist --playlist-end N` invocation. The **root** of a
//! `YouTube` channel returns the tabs (Videos, Live, Shorts) as nested playlists without a
//! `url`: to get the items you need the `/videos` tab (see [`feed_url`]).

use std::collections::VecDeque;
use std::ffi::OsString;
use std::path::Path;
use std::time::Duration;

use dv_core::subscription::{CHECK_WINDOW, FeedItem};
use dv_core::{ErrorCode, UserError};
use dv_sidecar::process::{CommandSpec, OutputLine, ProcessError, RunningProcess};
use serde_json::Value;

use crate::analyze::{
    AnalyzeTools, CookieCopy, YT_DLP_MISSING, cookies_copy, push_cookies, push_proxy, validate_url,
};
use crate::errors::{classify_stderr, user_message};

/// Maximum time for a feed read.
pub const FEED_TIMEOUT: Duration = Duration::from_secs(120);

/// The JSON of 15 entries is small, but the first line may also carry the channel metadata.
const MAX_JSON_BYTES: usize = 64 * 1024 * 1024;

const MAX_STDERR_LINES: usize = 200;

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

/// `yt-dlp` arguments to read the feed of `url` (whether or not it already went through
/// [`feed_url`]: this function applies it); `cookies` is the copy from [`cookies_copy`].
pub fn feed_args(
    url: &str,
    tools: &AnalyzeTools,
    cookies: Option<&Path>,
) -> Result<Vec<OsString>, UserError> {
    let url = validate_url(url)?;
    let mut args: Vec<OsString> = [
        "-J",
        "--flat-playlist",
        "--playlist-end",
        &CHECK_WINDOW.to_string(),
        "--ignore-config",
        "--no-plugin-dirs",
        "--no-warnings",
        "--encoding",
        "utf-8",
        "--color",
        "no_color",
    ]
    .into_iter()
    .map(OsString::from)
    .collect();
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

/// Title and entries of a feed. Only entries with an `id` and a `url` are kept (a nested tab
/// without a `url` is dropped).
pub fn parse_feed(json: &str) -> Result<(Option<String>, Vec<FeedItem>), serde_json::Error> {
    let root: Value = serde_json::from_str(json)?;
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
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|t| !t.is_empty())
        .map(str::to_owned);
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
            .and_then(Value::as_str)
            .filter(|v| !v.is_empty())
    };
    let id = text("id")?;
    let url = text("url")?;
    let live_status = text("live_status");
    let live = matches!(live_status, Some("is_live" | "is_upcoming"))
        || entry.get("is_live").and_then(Value::as_bool) == Some(true);
    Some(FeedItem {
        id: id.to_owned(),
        url: url.to_owned(),
        title: text("title").map(str::to_owned),
        duration_s: entry.get("duration").and_then(Value::as_f64),
        live,
    })
}

/// Reads the feed of `url`: title of the channel or playlist and entries, most recent first.
pub async fn fetch_feed(
    url: &str,
    tools: &AnalyzeTools,
) -> Result<(Option<String>, Vec<FeedItem>), UserError> {
    validate_url(url)?;
    // Declared before the process, so that the process is released first.
    let cookies = cookies_copy(url, tools)?;
    let spec = CommandSpec::new(&tools.yt_dlp)
        .args(feed_args(
            url,
            tools,
            cookies.as_ref().map(CookieCopy::path),
        )?)
        .env("PYTHONIOENCODING", "utf-8")
        .timeout(FEED_TIMEOUT)
        .max_line_bytes(MAX_JSON_BYTES);
    let mut process = RunningProcess::spawn(spec)
        .await
        .map_err(|err| process_error(&err))?;
    let mut stdout = String::new();
    let mut stderr = VecDeque::with_capacity(MAX_STDERR_LINES);
    while let Some(line) = process.next_line().await {
        match line {
            OutputLine::Stdout(text) => {
                stdout.push_str(&text);
                stdout.push('\n');
            }
            OutputLine::Stderr(text) => {
                if stderr.len() == MAX_STDERR_LINES {
                    stderr.pop_front();
                }
                stderr.push_back(text);
            }
        }
    }
    let exit = process.wait().await.map_err(|err| process_error(&err))?;
    if exit.timed_out {
        return Err(UserError {
            code: ErrorCode::Network,
            message: user_message(ErrorCode::Network).to_owned(),
            detail: Some("Reading the channel exceeded the time limit".to_owned()),
        });
    }
    if !exit.success() {
        return Err(classify_stderr(&Vec::from(stderr).join("\n")));
    }
    let root: Value = serde_json::from_str(&stdout).map_err(|err| UserError {
        code: ErrorCode::Unknown,
        message: user_message(ErrorCode::Unknown).to_owned(),
        detail: Some(err.to_string()),
    })?;
    if !is_playlist(&root) {
        return Err(UserError {
            code: ErrorCode::Unsupported,
            message: NOT_A_FEED.to_owned(),
            detail: None,
        });
    }
    let (title, items) = feed_from_root(&root);
    // The title of the `/videos` tab is "Name - Videos": the channel only gets "Name".
    let is_tab = feed_url(url) != url.trim();
    let title = title.map(|t| {
        if is_tab {
            t.strip_suffix(VIDEOS_TAB_SUFFIX).unwrap_or(&t).to_owned()
        } else {
            t
        }
    });
    Ok((title, items))
}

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

#[cfg(test)]
#[allow(clippy::unwrap_used, reason = "test")]
mod tests {
    use std::path::PathBuf;

    use super::*;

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
        let live: Vec<_> = items.iter().map(|i| (i.id.as_str(), i.live)).collect();
        assert_eq!(
            live,
            [
                ("a", true),
                ("b", true),
                ("c", true),
                ("d", false),
                ("e", false)
            ]
        );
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
        assert_eq!(err.message, YT_DLP_MISSING);
        assert_eq!(std::fs::read_dir(root.join("temp")).unwrap().count(), 0);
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
        let (title, items) = fetch_feed("https://www.youtube.com/@blenderstudio", &tools)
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
