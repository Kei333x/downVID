//! Classification of yt-dlp errors into `dv_core::ErrorCode`.
//!
//! yt-dlp writes lines like `ERROR: [extractor] id: message` to stderr (possibly with ANSI
//! color codes when the output is a terminal). The `ERROR:` lines are the decisive ones;
//! `WARNING:` or progress lines are only a fallback when there is no `ERROR:` at all.
//!
//! The [`RULES`] table is compiled once and is ordered by priority: when a line contains
//! several hints (e.g. `Private video ... Use --cookies`) the most specific rule wins, that is
//! the one that appears first in the table.

use std::sync::LazyLock;

use dv_core::{ErrorCode, UserError};
use regex::{Regex, RegexBuilder};

/// Classification rule: the first pattern that matches decides the code.
struct Rule {
    code: ErrorCode,
    pattern: Regex,
    /// Dedicated user message; if absent, the generic one of the code applies.
    message: Option<&'static str>,
}

/// A private playlist gets the same answer from the site as a nonexistent one: the code is
/// `Private` and the text explains that a login may be needed.
const PLAYLIST_MESSAGE: &str = "The playlist does not exist or is private. If it is yours, log in to the site from the Accounts section and try again; if you are already logged in, check that you used the right account.";

/// The ids chosen in the analysis can disappear before the download starts.
const FORMAT_GONE_MESSAGE: &str =
    "The chosen quality is no longer available. Analyze the link again and choose another one.";

/// Table of patterns, in decreasing priority order (first = most specific).
///
/// Order matters: `Private`, `AgeRestricted` and `RateLimited` (anti-bot) must come before
/// `LoginRequired`, because yt-dlp always adds the `--cookies` hint; `Unavailable`
/// (HTTP 404), `RateLimited` (HTTP 429) and `LoginRequired` (HTTP 401) must come before `Network`, because the lines all
/// start with `Unable to download webpage`.
static RULES: LazyLock<Vec<Rule>> = LazyLock::new(|| {
    let table: &[(ErrorCode, &str, Option<&'static str>)] = &[
        (
            ErrorCode::DiskFull,
            r"No space left on device|not enough space on the disk|\[Errno 28\]|\[WinError 112\]|ENOSPC",
            None,
        ),
        (
            ErrorCode::WriteFailed,
            r"Permission denied|\[Errno 13\]|\[WinError 5\]|Access is denied|unable to open for writing|File name too long|\[Errno 36\]|\[WinError 206\]",
            None,
        ),
        (
            ErrorCode::Drm,
            r"DRM.?protect(?:ed|ion)|protected by DRM|DRM.?encrypted|encrypted with DRM",
            None,
        ),
        (
            ErrorCode::FfmpegFailed,
            r"ffmpeg exited with code|Postprocessing:|Conversion failed|ffmpeg not found|ffprobe not found|audio conversion failed",
            None,
        ),
        (
            ErrorCode::Geo,
            r"not (?:made this video )?available (?:in|from) your (?:country|location|region)|geo.?restrict|blocked in your country",
            None,
        ),
        (
            ErrorCode::Private,
            r"Private video|This video is private|is private\b",
            None,
        ),
        (
            ErrorCode::Private,
            r"The playlist does not exist",
            Some(PLAYLIST_MESSAGE),
        ),
        (
            ErrorCode::AgeRestricted,
            r"confirm your age|age.?restricted|inappropriate for some users|age.?gated?\b",
            None,
        ),
        (
            ErrorCode::NotStarted,
            r"Premieres in|live event will begin|live event has not started|has not started yet|is an upcoming premiere|is not currently live",
            None,
        ),
        (
            ErrorCode::RateLimited,
            r"HTTP Error 429|Too Many Requests|rate.?limit|not a bot|captcha|isn.t available, try again later",
            None,
        ),
        (
            ErrorCode::LoginRequired,
            r"members.?only|Join this channel|only available for registered users|login required|requires authentication|requires payment|HTTP Error 401|--cookies|\bsign in\b",
            None,
        ),
        (
            ErrorCode::Unavailable,
            r"Video unavailable|video is unavailable|video is not available|has been removed|has been terminated|HTTP Error 404|HTTP Error 410|does not exist|no longer available|Requested entity was not found",
            None,
        ),
        (
            ErrorCode::Unknown,
            r"Requested format is not available",
            Some(FORMAT_GONE_MESSAGE),
        ),
        (
            ErrorCode::Unsupported,
            r"Unsupported URL|is not a valid URL|Invalid URL|looks truncated|No suitable extractor",
            None,
        ),
        (
            ErrorCode::Network,
            r"Unable to download webpage|Unable to download API page|Unable to download JSON metadata|unable to download video data|timed out|getaddrinfo failed|Failed to resolve|Connection reset|Connection refused|Failed to establish a new connection|\[SSL:|SSLError|CERTIFICATE_VERIFY_FAILED|CertificateVerifyError|Remote end closed connection|IncompleteRead|Network is unreachable|Temporary failure in name resolution|\[WinError 100(?:54|60|61|65)\]|\[Errno 11001\]|TransportError",
            None,
        ),
    ];
    table
        .iter()
        .map(|(code, pattern, message)| Rule {
            code: *code,
            message: *message,
            pattern: RegexBuilder::new(pattern)
                .case_insensitive(true)
                .build()
                .expect("valid classification pattern"),
        })
        .collect()
});

/// ANSI escape sequences (colors) that yt-dlp emits with `--color always`.
static ANSI: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"\x1b\[[0-9;]*[A-Za-z]").expect("valid ANSI regex"));

/// Prefix `ERROR: [extractor] id: ` (or `WARNING: ...`) of a yt-dlp line.
/// The id is removed only if it is preceded by the extractor name in square brackets,
/// so `Postprocessing: ...` or `Unsupported URL: ...` stay intact.
static LINE_PREFIX: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"^\s*(?:ERROR|WARNING):\s*(?:\[[^\]]*\]\s*(?:[^\s:]+:\s+)?)?")
        .expect("valid prefix regex")
});

/// Classifies the whole stderr of a failed run (multiple lines).
///
/// Only the `ERROR:` lines are decisive: if there is more than one, the one with the most
/// specific code wins (on a tie, the last); if there are some but none matches a rule,
/// the result is [`ErrorCode::Unknown`] with the last `ERROR:` line as detail (earlier
/// `WARNING:` lines, often transient, must not decide in place of the real error).
/// Only without any `ERROR:` line are the known patterns searched in all lines; if nothing
/// matches, the detail is the last non-empty line.
pub fn classify_stderr(stderr: &str) -> UserError {
    let lines: Vec<String> = stderr
        .lines()
        .map(strip_ansi)
        .filter(|line| !line.trim().is_empty())
        .collect();

    let error_lines: Vec<&str> = lines
        .iter()
        .map(String::as_str)
        .filter(|line| is_error_line(line))
        .collect();

    if let Some(last_error) = error_lines.last().copied() {
        // ERROR: lines: the highest-priority rule wins; on a tie, the last line.
        return match best_match(error_lines.iter().copied()) {
            Some((index, line)) => build(index, Some(line)),
            None => build_unknown(Some(last_error)),
        };
    }
    // No ERROR: line: look for the known patterns in the whole stderr.
    match best_match(lines.iter().map(String::as_str)) {
        Some((index, matched)) => build(index, Some(matched)),
        None => build_unknown(lines.last().map(String::as_str)),
    }
}

/// Classifies a single line; `None` if it is not a recognized error.
pub fn classify_line(line: &str) -> Option<ErrorCode> {
    let line = strip_ansi(line);
    rule_index(&line).map(|index| RULES[index].code)
}

/// User-facing message, with the suggested action.
pub fn user_message(code: ErrorCode) -> &'static str {
    match code {
        ErrorCode::Geo => {
            "The content is not available in your country. Set a proxy in Settings and try again."
        }
        ErrorCode::Private => {
            "The video is private. If the owner gave you access, log in to the site from the Accounts section and try again."
        }
        ErrorCode::AgeRestricted => {
            "The video has an age restriction. Log in to the site from the Accounts section and try again."
        }
        ErrorCode::LoginRequired => {
            "The content is restricted to registered users or subscribers. Log in to the site from the Accounts section and try again."
        }
        ErrorCode::Unavailable => {
            "The content is not available: it was removed, does not exist or the account was closed. Check the address."
        }
        ErrorCode::RateLimited => {
            "The site is limiting requests. Wait a few minutes or log in from the Accounts section."
        }
        ErrorCode::Network => {
            "Network problem: check your connection (or proxy) and try again. The download will resume where it stopped."
        }
        ErrorCode::NotStarted => {
            "The live stream or premiere has not started yet. Try again when it is on air."
        }
        ErrorCode::FfmpegFailed => {
            "ffmpeg error while merging or converting. Try again with a different format or container."
        }
        ErrorCode::Unsupported => {
            "Unsupported address. Check that it is the link of a video or a playlist."
        }
        ErrorCode::Drm => "The content is DRM-protected and cannot be downloaded.",
        ErrorCode::DiskFull => {
            "Disk full. Free up space or change the destination folder in Settings."
        }
        ErrorCode::WriteFailed => {
            "Cannot write the file. Check that the destination folder exists and is writable, or choose another one in Settings."
        }
        ErrorCode::Unknown => {
            "Unrecognized error. Open the details to read the original message and try again."
        }
    }
}

/// Removes the ANSI escape sequences from a line.
fn strip_ansi(line: &str) -> String {
    ANSI.replace_all(line, "").into_owned()
}

/// Removes `ERROR: [extractor] id: ` (or `WARNING: ...`) from the start of the line.
fn strip_line_prefix(line: &str) -> String {
    LINE_PREFIX.replace(line, "").trim().to_owned()
}

fn is_error_line(line: &str) -> bool {
    line.trim_start().starts_with("ERROR:")
}

/// Index of the first rule (= highest priority) that matches the line.
fn rule_index(line: &str) -> Option<usize> {
    RULES.iter().position(|rule| rule.pattern.is_match(line))
}

/// Among several lines, picks the one with the highest-priority rule; on a tie the last wins.
fn best_match<'a>(lines: impl Iterator<Item = &'a str>) -> Option<(usize, &'a str)> {
    let mut best: Option<(usize, &str)> = None;
    for line in lines {
        if let Some(index) = rule_index(line)
            && best.is_none_or(|(best_index, _)| index <= best_index)
        {
            best = Some((index, line));
        }
    }
    best
}

/// Error built from rule `rule_index`, with its dedicated message if present.
fn build(rule_index: usize, detail: Option<&str>) -> UserError {
    let rule = &RULES[rule_index];
    UserError {
        code: rule.code,
        message: rule
            .message
            .unwrap_or_else(|| user_message(rule.code))
            .to_owned(),
        detail: detail.map(strip_line_prefix),
    }
}

fn build_unknown(detail: Option<&str>) -> UserError {
    UserError {
        code: ErrorCode::Unknown,
        message: user_message(ErrorCode::Unknown).to_owned(),
        detail: detail.map(strip_line_prefix),
    }
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::path::{Path, PathBuf};

    use super::*;

    /// `tests/fixtures/errors/` is at the repository root (three levels above the crate).
    fn fixtures_dir() -> PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../tests/fixtures/errors")
    }

    /// Code expected from the file name prefix (`<code>__<case>.txt`).
    fn expected_code(file_name: &str) -> ErrorCode {
        let prefix = file_name
            .split_once("__")
            .map_or(file_name, |(prefix, _)| prefix);
        match prefix {
            "geo" => ErrorCode::Geo,
            "private" => ErrorCode::Private,
            "age_restricted" => ErrorCode::AgeRestricted,
            "login_required" => ErrorCode::LoginRequired,
            "unavailable" => ErrorCode::Unavailable,
            "rate_limited" => ErrorCode::RateLimited,
            "network" => ErrorCode::Network,
            "not_started" => ErrorCode::NotStarted,
            "ffmpeg_failed" => ErrorCode::FfmpegFailed,
            "unsupported" => ErrorCode::Unsupported,
            "drm" => ErrorCode::Drm,
            "disk_full" => ErrorCode::DiskFull,
            "write_failed" => ErrorCode::WriteFailed,
            "unknown" => ErrorCode::Unknown,
            other => panic!("unknown fixture prefix: {other}"),
        }
    }

    /// Reads a fixture, dropping the header lines (those starting with `# `).
    fn read_fixture(path: &Path) -> String {
        let raw = fs::read_to_string(path).expect("readable fixture");
        raw.lines()
            .filter(|line| !line.starts_with("# "))
            .collect::<Vec<_>>()
            .join("\n")
    }

    fn fixtures() -> Vec<(String, String)> {
        let mut entries: Vec<(String, String)> = fs::read_dir(fixtures_dir())
            .expect("tests/fixtures/errors folder present")
            .map(|entry| entry.expect("readable entry").path())
            .filter(|path| path.extension().is_some_and(|ext| ext == "txt"))
            .map(|path| {
                let name = path
                    .file_name()
                    .and_then(|name| name.to_str())
                    .expect("UTF-8 file name")
                    .to_owned();
                (name, read_fixture(&path))
            })
            .collect();
        entries.sort();
        entries
    }

    #[test]
    fn every_fixture_gets_the_expected_code() {
        let fixtures = fixtures();
        assert!(
            fixtures.len() >= 20,
            "at least 20 fixtures are needed, found {}",
            fixtures.len()
        );
        for (name, stderr) in &fixtures {
            let error = classify_stderr(stderr);
            assert_eq!(
                error.code,
                expected_code(name),
                "fixture {name}: dettaglio {:?}",
                error.detail
            );
            assert!(!error.message.is_empty(), "fixture {name}: empty message");
            let detail = error.detail.as_deref().unwrap_or_default();
            assert!(!detail.is_empty(), "fixture {name}: empty detail");
            assert!(
                !detail.starts_with("ERROR:") && !detail.contains('\u{1b}'),
                "fixture {name}: prefix or ANSI in the detail: {detail}"
            );
        }
    }

    #[test]
    fn fixtures_contain_no_sensitive_data() {
        for (name, stderr) in fixtures() {
            for marker in ["ip=", "expire=", "sig=", "signature=", "127.0.0.1"] {
                assert!(!stderr.contains(marker), "fixture {name} contiene {marker}");
            }
        }
    }

    #[test]
    fn every_code_is_covered_by_a_fixture() {
        let covered: Vec<ErrorCode> = fixtures()
            .iter()
            .map(|(name, _)| expected_code(name))
            .collect();
        for code in [
            ErrorCode::Geo,
            ErrorCode::Private,
            ErrorCode::AgeRestricted,
            ErrorCode::LoginRequired,
            ErrorCode::Unavailable,
            ErrorCode::RateLimited,
            ErrorCode::Network,
            ErrorCode::NotStarted,
            ErrorCode::FfmpegFailed,
            ErrorCode::Unsupported,
            ErrorCode::Drm,
            ErrorCode::DiskFull,
            ErrorCode::WriteFailed,
            ErrorCode::Unknown,
        ] {
            assert!(covered.contains(&code), "no fixture for {code:?}");
        }
    }

    fn fixture_error(name: &str) -> UserError {
        classify_stderr(&read_fixture(&fixtures_dir().join(name)))
    }

    #[test]
    fn missing_playlist_is_private_with_a_dedicated_message() {
        for name in [
            "private__youtube_playlist_missing.txt",
            "private__youtube_watch_later_wl.txt",
            "private__youtube_liked_ll.txt",
        ] {
            let error = fixture_error(name);
            assert_eq!(error.code, ErrorCode::Private, "{name}");
            assert_eq!(error.message, PLAYLIST_MESSAGE, "{name}");
            assert!(error.message.contains("Account"), "{name}");
            assert_ne!(error.message, user_message(ErrorCode::Private), "{name}");
        }
    }

    #[test]
    fn missing_channel_and_video_stay_unavailable_with_the_generic_message() {
        for name in [
            "unavailable__youtube_channel_missing.txt",
            "unavailable__youtube_id_missing.txt",
        ] {
            let error = fixture_error(name);
            assert_eq!(error.code, ErrorCode::Unavailable, "{name}");
            assert_eq!(
                error.message,
                user_message(ErrorCode::Unavailable),
                "{name}"
            );
        }
        for line in [
            "ERROR: [youtube:tab] abc: This channel does not exist.",
            "ERROR: [youtube] abc: This video does not exist.",
            "ERROR: [vimeo] 1: The user does not exist",
        ] {
            let error = classify_stderr(line);
            assert_eq!(error.code, ErrorCode::Unavailable, "{line}");
            assert_eq!(
                error.message,
                user_message(ErrorCode::Unavailable),
                "{line}"
            );
        }
    }

    #[test]
    fn playlist_message_is_used_only_when_its_rule_matches() {
        let error = classify_stderr("ERROR: [youtube] abc: Private video. Use --cookies");
        assert_eq!(error.message, user_message(ErrorCode::Private));
        assert_eq!(
            classify_line("ERROR: [youtube:tab] PL1: YouTube said: The playlist does not exist."),
            Some(ErrorCode::Private)
        );
    }

    #[test]
    fn vanished_format_has_a_dedicated_message() {
        let error = fixture_error("unknown__requested_format_not_available.txt");
        assert_eq!(error.message, FORMAT_GONE_MESSAGE);
    }

    #[test]
    fn rate_limited_beats_network_on_the_same_line() {
        let line =
            "ERROR: [youtube] abc: Unable to download webpage: HTTP Error 429: Too Many Requests";
        assert_eq!(classify_line(line), Some(ErrorCode::RateLimited));
    }

    #[test]
    fn unavailable_beats_network_on_http_404() {
        let line = "ERROR: [generic] x: Unable to download webpage: HTTP Error 404: Not Found";
        assert_eq!(classify_line(line), Some(ErrorCode::Unavailable));
    }

    #[test]
    fn most_specific_error_line_wins_across_lines() {
        let stderr = "WARNING: [youtube] HTTP Error 429: Too Many Requests. Retrying (1/3)...\n\
                      ERROR: [youtube] abc: Unable to download webpage: timed out\n\
                      ERROR: [youtube] abc: Unable to download API page: HTTP Error 429: Too Many Requests\n";
        let error = classify_stderr(stderr);
        assert_eq!(error.code, ErrorCode::RateLimited);
        assert_eq!(
            error.detail.as_deref(),
            Some("Unable to download API page: HTTP Error 429: Too Many Requests")
        );
    }

    #[test]
    fn not_a_bot_is_rate_limited_not_login() {
        let line = "ERROR: [youtube] abc: Sign in to confirm you’re not a bot. Use --cookies-from-browser or --cookies for the authentication.";
        assert_eq!(classify_line(line), Some(ErrorCode::RateLimited));
    }

    #[test]
    fn private_and_age_beat_the_cookies_hint() {
        assert_eq!(
            classify_line(
                "ERROR: [youtube] abc: Private video. If the owner of this video has granted you access, please sign in. Use --cookies for the authentication."
            ),
            Some(ErrorCode::Private)
        );
        assert_eq!(
            classify_line(
                "ERROR: [youtube] abc: Sign in to confirm your age. This video may be inappropriate for some users. Use --cookies for the authentication."
            ),
            Some(ErrorCode::AgeRestricted)
        );
        assert_eq!(
            classify_line(
                "ERROR: [youtube] abc: Join this channel to get access to members-only content. Use --cookies for the authentication."
            ),
            Some(ErrorCode::LoginRequired)
        );
    }

    #[test]
    fn classification_is_case_insensitive() {
        assert_eq!(
            classify_line("error: VIDEO UNAVAILABLE"),
            Some(ErrorCode::Unavailable)
        );
        assert_eq!(
            classify_line("no space left on device"),
            Some(ErrorCode::DiskFull)
        );
    }

    #[test]
    fn unrecognized_line_is_none() {
        assert_eq!(classify_line("[download] Destination: clip.mp4"), None);
        assert_eq!(classify_line(""), None);
    }

    #[test]
    fn detail_has_no_ansi_and_no_extractor_prefix() {
        let stderr = "\u{1b}[0;33mWARNING:\u{1b}[0m [generic] Falling back on generic information extractor\n\
                      \u{1b}[0;31mERROR:\u{1b}[0m [youtube] dQw4w9WgXcQ: Video unavailable\n";
        let error = classify_stderr(stderr);
        assert_eq!(error.code, ErrorCode::Unavailable);
        assert_eq!(error.detail.as_deref(), Some("Video unavailable"));
    }

    #[test]
    fn detail_keeps_messages_without_extractor_id() {
        let error = classify_stderr("ERROR: Postprocessing: Conversion failed!");
        assert_eq!(error.code, ErrorCode::FfmpegFailed);
        assert_eq!(
            error.detail.as_deref(),
            Some("Postprocessing: Conversion failed!")
        );

        let error = classify_stderr("ERROR: Unsupported URL: https://example.com/");
        assert_eq!(error.code, ErrorCode::Unsupported);
        assert_eq!(
            error.detail.as_deref(),
            Some("Unsupported URL: https://example.com/")
        );

        let error = classify_stderr("ERROR: [generic] 'not-a-url' is not a valid URL");
        assert_eq!(
            error.detail.as_deref(),
            Some("'not-a-url' is not a valid URL")
        );
    }

    #[test]
    fn without_error_lines_known_patterns_are_still_used() {
        let stderr = "WARNING: [youtube] HTTP Error 429: Too Many Requests. Retrying (1/3)...\n";
        let error = classify_stderr(stderr);
        assert_eq!(error.code, ErrorCode::RateLimited);
        assert_eq!(
            error.detail.as_deref(),
            Some("HTTP Error 429: Too Many Requests. Retrying (1/3)...")
        );
    }

    #[test]
    fn unmatched_error_line_is_unknown_even_if_a_warning_matches() {
        // The DRM WARNING only concerns some formats: the real error is another one.
        let stderr = "WARNING: [youtube] abc: Some web client https formats have been skipped as they are DRM protected\n\
                      ERROR: [youtube] abc: Requested format is not available. Use --list-formats for a list of available formats\n";
        let error = classify_stderr(stderr);
        assert_eq!(error.code, ErrorCode::Unknown);
        assert_eq!(
            error.detail.as_deref(),
            Some(
                "Requested format is not available. Use --list-formats for a list of available formats"
            )
        );

        // A transient timeout already retried must not make an unknown error a "network" one.
        let stderr = "WARNING: [youtube] HTTPSConnectionPool(host='www.youtube.com', port=443): Read timed out. Retrying (1/3)...\n\
                      ERROR: [youtube] abc: Something unexpected happened\n";
        let error = classify_stderr(stderr);
        assert_eq!(error.code, ErrorCode::Unknown);
        assert_eq!(
            error.detail.as_deref(),
            Some("Something unexpected happened")
        );
    }

    #[test]
    fn warning_lines_do_not_override_a_matching_error_line() {
        let stderr = "WARNING: [youtube] HTTP Error 429: Too Many Requests. Retrying (1/3)...\n\
                      ERROR: [youtube] x: Video unavailable\n";
        let error = classify_stderr(stderr);
        assert_eq!(error.code, ErrorCode::Unavailable);
        assert_eq!(error.detail.as_deref(), Some("Video unavailable"));
    }

    #[test]
    fn bare_drm_in_urls_or_ids_is_not_drm() {
        assert_eq!(
            classify_line("ERROR: Unsupported URL: https://example.com/drm/player"),
            Some(ErrorCode::Unsupported)
        );
        assert_eq!(
            classify_line(
                "ERROR: [generic] drm: Unable to download webpage: HTTP Error 404: Not Found"
            ),
            Some(ErrorCode::Unavailable)
        );
        assert_eq!(
            classify_line("ERROR: [generic] video: This video is DRM protected"),
            Some(ErrorCode::Drm)
        );
    }

    #[test]
    fn ssl_in_hostnames_or_ids_is_not_network() {
        assert_eq!(
            classify_line("ERROR: [generic] ssl: Video unavailable"),
            Some(ErrorCode::Unavailable)
        );
        assert_eq!(
            classify_line("ERROR: Unsupported URL: https://ssl.example.com/"),
            Some(ErrorCode::Unsupported)
        );
        assert_eq!(
            classify_line(
                "ERROR: [generic] x: Unable to download webpage: [SSL: CERTIFICATE_VERIFY_FAILED] certificate verify failed"
            ),
            Some(ErrorCode::Network)
        );
    }

    #[test]
    fn youtube_try_again_later_is_rate_limited() {
        assert_eq!(
            classify_line("ERROR: [youtube] abc: This content isn't available, try again later."),
            Some(ErrorCode::RateLimited)
        );
        assert_eq!(
            classify_line("ERROR: [youtube] abc: This content isn’t available, try again later."),
            Some(ErrorCode::RateLimited)
        );
    }

    #[test]
    fn unknown_error_line_keeps_its_detail() {
        let error = classify_stderr("[download] 10%\nERROR: [vimeo] 1: Unable to extract config\n");
        assert_eq!(error.code, ErrorCode::Unknown);
        assert_eq!(error.detail.as_deref(), Some("Unable to extract config"));
    }

    #[test]
    fn empty_stderr_is_unknown_without_detail() {
        let error = classify_stderr("");
        assert_eq!(error.code, ErrorCode::Unknown);
        assert_eq!(error.detail, None);
        assert!(!error.message.is_empty());
    }

    #[test]
    fn messages_are_in_english_with_a_suggested_action() {
        assert_eq!(
            user_message(ErrorCode::AgeRestricted),
            "The video has an age restriction. Log in to the site from the Accounts section and try again."
        );
        assert_eq!(
            user_message(ErrorCode::RateLimited),
            "The site is limiting requests. Wait a few minutes or log in from the Accounts section."
        );
    }
}
