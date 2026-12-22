//! Video found in the page when yt-dlp does not recognise the site (pure functions).
//!
//! Some sites load the player only via JavaScript after a click: yt-dlp's generic extractor
//! reads the static HTML and finds at most a video embedded from another site (often
//! the trailer on `YouTube`). The app then opens the page in a hidden `WebView2` window,
//! starts the player with generic rules (no code for a single site) and collects the
//! addresses of the video files (`.mp4`, `.m3u8`, …) that the page really uses. The window's
//! script reports what it finds in the document title, with the [`REPORT_PREFIX`] prefix.
//!
//! The rules live here: when to search the page, how to read the report, which address to
//! pick and how to present the result. The window lives in the app (`src-tauri/src/capture.rs`).
//!
//! The script also reports the page's links: if the page **lists** videos (a
//! profile, a category) and yt-dlp cannot read it, [`list_links`] picks the links that have
//! the shape of list items and `analyze::verify_links` tries them with yt-dlp.

use std::collections::{HashMap, HashSet};

use dv_core::{Analysis, AnalyzeResult, ErrorCode, MediaInfo, UserError, cookie_domain};
use serde::Deserialize;
use url::Url;

use crate::analyze::validate_url;
use crate::lenient;

/// Title prefix with which the page script reports the videos it found.
pub const REPORT_PREFIX: &str = "downvid-capture:";

/// Minimum duration (s) for a video found in the page to be considered the main content
/// and for the search to be closed right away (ads and previews are shorter).
pub const MAIN_VIDEO_MIN_S: f64 = 60.0;

/// An embedded video longer than this (s) is not a trailer: it is the page's content and
/// nothing else is searched (avoids waiting on blogs with a `YouTube` video).
pub const LONG_EMBED_S: f64 = 600.0;

/// Longer addresses are dropped (and the report stays small).
const MAX_URL_LEN: usize = 4096;

/// Longer titles are truncated.
const MAX_TITLE_CHARS: usize = 200;

/// What to do after the yt-dlp analysis.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CaptureNeed {
    /// The yt-dlp result is fine.
    No,
    /// yt-dlp only found a video embedded from another site: the page is searched
    /// without bothering the user; if nothing better is found, the embedded video stays.
    Quiet,
    /// yt-dlp does not support the link: the page is searched and, if the automatic rules are
    /// not enough, the window is shown so that the user starts the video.
    Interactive,
    /// The yt-dlp extractor could not read the page (e.g. broken extractor): only
    /// from "Analyze" ([`analyze_capture_need`]), silent search for a list of videos or the
    /// main video; if nothing is found, the yt-dlp error stays. Never a visible window.
    Silent,
}

/// Decides whether to search the page for the video after analysing `url`.
pub fn capture_need(url: &str, result: &Result<Analysis, UserError>) -> CaptureNeed {
    if validate_url(url).is_err() {
        return CaptureNeed::No;
    }
    match result {
        Err(err) if err.code == ErrorCode::Unsupported => CaptureNeed::Interactive,
        Ok(Analysis {
            result: AnalyzeResult::Video(info),
            ..
        }) if is_foreign_embed(url, &info.webpage_url)
            && info.duration_s.is_none_or(|d| d < LONG_EMBED_S) =>
        {
            CaptureNeed::Quiet
        }
        _ => CaptureNeed::No,
    }
}

/// Like [`capture_need`], plus the silent search ([`CaptureNeed::Silent`]) after
/// a failed extraction. Only for "Analyze": the queue uses [`capture_need`] and does not change.
///
/// It applies only when the error detail says that yt-dlp recognised the site but did not
/// extract its data ("Unable to extract …", typical of a broken extractor or of a page that
/// needs a login): the other unknown errors (missing yt-dlp, unreadable JSON, process
/// errors) are not solved by searching the page and must not cost 12 s more.
pub fn analyze_capture_need(url: &str, result: &Result<Analysis, UserError>) -> CaptureNeed {
    match capture_need(url, result) {
        CaptureNeed::No if validate_url(url).is_ok() && is_failed_extraction(result) => {
            CaptureNeed::Silent
        }
        need => need,
    }
}

/// `true` if yt-dlp failed to extract the page data.
fn is_failed_extraction(result: &Result<Analysis, UserError>) -> bool {
    matches!(result, Err(err) if err.code == ErrorCode::Unknown
    && err.detail.as_deref().is_some_and(|detail| {
        detail.to_ascii_lowercase().contains("unable to extract")
    }))
}

/// Shortened links and short domains: they lead to another site by definition, they do not contain an
/// embedded video (avoids useless searches, especially from an import of many links).
const REDIRECTORS: &[&str] = &[
    "t.co",
    "bit.ly",
    "tinyurl.com",
    "goo.gl",
    "ow.ly",
    "buff.ly",
    "is.gd",
    "rebrand.ly",
    "cutt.ly",
    "shorturl.at",
    "lnkd.in",
    "amzn.to",
    "dai.ly",
    "vkvideo.ru",
];

/// `true` if `media_url` is on a different site than `page_url` (aliases like `youtu.be` →
/// `youtube.com` and shortened links excluded): yt-dlp followed a video embedded in the
/// page.
pub fn is_foreign_embed(page_url: &str, media_url: &str) -> bool {
    let (Some(page), Some(media)) = (cookie_domain(page_url), cookie_domain(media_url)) else {
        return false;
    };
    page != media
        && !REDIRECTORS.contains(&page.as_str())
        && !dv_auth::lookup::candidate_domains(&page).contains(&media.as_str())
}

/// A video address used by the page.
#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct Candidate {
    #[serde(default, deserialize_with = "lenient::text_or_empty")]
    pub url: String,
    /// Duration in seconds read from the player; 0 if unknown.
    #[serde(default, deserialize_with = "lenient::number_or_zero")]
    pub duration: f64,
}

/// Extensions of the addresses the page script collects (`MEDIA_PATH` in `capture.js`).
const MEDIA_EXTENSIONS: &[&str] = &["mp4", "m4v", "webm", "mkv", "mov", "flv", "m3u8", "mpd"];

impl Candidate {
    /// HLS playlist or DASH manifest (the complete stream, not a single file).
    pub fn is_manifest(&self) -> bool {
        self.has_extension(&["m3u8", "mpd"])
    }

    /// Extension of the last segment of the path: the host (`https://site.mov`) does not count.
    fn has_extension(&self, extensions: &[&str]) -> bool {
        let Ok(url) = Url::parse(&self.url) else {
            return false;
        };
        let file = url.path().rsplit('/').next().unwrap_or_default();
        std::path::Path::new(file).extension().is_some_and(|ext| {
            extensions
                .iter()
                .any(|known| ext.eq_ignore_ascii_case(known))
        })
    }

    fn known_duration(&self) -> f64 {
        if self.duration.is_finite() && self.duration > 0.0 {
            self.duration
        } else {
            0.0
        }
    }
}

/// Report of the page script.
#[derive(Debug, Clone, PartialEq, Default, Deserialize)]
pub struct CaptureReport {
    /// Page title (`og:title` or the document title).
    #[serde(default, deserialize_with = "lenient::text")]
    pub title: Option<String>,
    /// Preview image (`og:image`).
    #[serde(default, deserialize_with = "lenient::text")]
    pub image: Option<String>,
    #[serde(default, deserialize_with = "lenient::items")]
    pub items: Vec<Candidate>,
}

/// Complete report of the script: the videos ([`CaptureReport`]) plus the page links.
///
/// The links live here and not in [`CaptureReport`], which the queue (`dv-queue`) builds and receives
/// as is: the queue does not search for lists.
#[derive(Debug, Clone, PartialEq, Default, Deserialize)]
pub struct PageReport {
    #[serde(flatten)]
    pub report: CaptureReport,
    /// `<a href>` links of the main frame, in order of appearance (absent in reports
    /// without links and in earlier ones). Entries that are not text are ignored.
    #[serde(default, deserialize_with = "only_strings")]
    pub links: Vec<String>,
}

/// List of strings from any value: a malformed field does not make the videos unreadable.
fn only_strings<'de, D: serde::Deserializer<'de>>(de: D) -> Result<Vec<String>, D::Error> {
    let value = serde_json::Value::deserialize(de)?;
    Ok(match value {
        serde_json::Value::Array(items) => items
            .into_iter()
            .filter_map(|item| match item {
                serde_json::Value::String(s) => Some(s),
                _ => None,
            })
            .collect(),
        _ => Vec::new(),
    })
}

/// Reads the report from the document title; `None` if the title is the page's.
///
/// Addresses that are too long, not `http(s)` or without a video extension are dropped: any frame
/// of the page can write them, and yt-dlp would open whatever they point to.
pub fn parse_report(document_title: &str) -> Option<CaptureReport> {
    parse_page_report(document_title).map(|page| page.report)
}

/// Like [`parse_report`], with the page links: only `http(s)` links of at most
/// [`MAX_LINK_LEN`] are kept, at most [`MAX_REPORT_LINKS`].
pub fn parse_page_report(document_title: &str) -> Option<PageReport> {
    let json = document_title.strip_prefix(REPORT_PREFIX)?;
    let mut page: PageReport = lenient::from_str(json).ok()?;
    page.report.items.retain(|c| {
        c.url.len() <= MAX_URL_LEN
            && validate_url(&c.url).is_ok()
            && c.has_extension(MEDIA_EXTENSIONS)
    });
    page.links
        .retain(|link| link.len() <= MAX_LINK_LEN && validate_url(link).is_ok());
    page.links.truncate(MAX_REPORT_LINKS);
    Some(page)
}

/// The main video among those found: the longest; on a tie (or without durations) an HLS/DASH
/// manifest before a single file, then the first found.
pub fn best_candidate(report: &CaptureReport) -> Option<&Candidate> {
    report.items.iter().reduce(|best, c| {
        let (cd, bd) = (c.known_duration(), best.known_duration());
        // Durations equal to the hundredth: look at the type.
        let same = (cd - bd).abs() < 0.01;
        if (cd > bd && !same) || (same && c.is_manifest() && !best.is_manifest()) {
            c
        } else {
            best
        }
    })
}

/// `true` if the report already contains the main video (the search can stop).
pub fn has_main_video(report: &CaptureReport) -> bool {
    best_candidate(report).is_some_and(|c| c.known_duration() >= MAIN_VIDEO_MIN_S)
}

/// `true` if, once the automatic search is over, the user must be asked to start the video: the link
/// is not supported and the main video is missing (at most short extras: backgrounds, ads).
pub fn needs_user(need: CaptureNeed, report: Option<&CaptureReport>) -> bool {
    need == CaptureNeed::Interactive && !report.is_some_and(has_main_video)
}

/// The video found in the page to use in place of the yt-dlp result, if any.
///
/// Like [`prefer_capture`] on the best of the candidates; after a failed extraction
/// ([`CaptureNeed::Silent`]) only the main video counts: a short extra found with
/// nobody watching does not become the page's "video".
pub fn chosen_candidate<'a>(
    need: CaptureNeed,
    original: &Result<Analysis, UserError>,
    report: &'a CaptureReport,
) -> Option<&'a Candidate> {
    if need == CaptureNeed::Silent && !has_main_video(report) {
        return None;
    }
    best_candidate(report).filter(|c| prefer_capture(original, c))
}

// ---------------------------------------------------------------------------
// Pages that list videos
// ---------------------------------------------------------------------------

/// Page links accepted at most in the report (the script sends fewer: the document title
/// is truncated to 4096 characters).
pub const MAX_REPORT_LINKS: usize = 200;

/// Longer links are dropped (the addresses of list items are short).
pub const MAX_LINK_LEN: usize = 512;

/// List links tried at most with yt-dlp (about 1–3 s each, in sequence).
pub const MAX_LIST_LINKS: usize = 60;

/// Links with more path segments are dropped: no video list is that deep, and the number of shapes
/// to compare grows with the square of the segments (a hostile page could keep the app busy).
const MAX_LINK_SEGMENTS: usize = 12;

/// Links with the same shape needed to form a group, and list links needed to
/// attempt the verification with yt-dlp.
pub const MIN_LIST_LINKS: usize = 3;

/// A decomposed link: lowercase host (with the port) and non-empty path segments.
struct PageLink {
    /// The link without the fragment.
    url: String,
    host: String,
    segments: Vec<String>,
    /// Duplicate key: host, segments and query (no fragment, trailing slash or `//`).
    key: String,
}

impl PageLink {
    /// `None` if it is not a valid `http(s)`, has credentials or is too long or too deep.
    fn parse(raw: &str) -> Option<Self> {
        let raw = validate_url(raw).ok()?;
        if raw.len() > MAX_LINK_LEN {
            return None;
        }
        let url = raw.split('#').next().unwrap_or_default();
        let (_, rest) = url.split_once("://")?;
        let (authority, tail) = rest
            .find(['/', '?'])
            .map_or((rest, ""), |i| rest.split_at(i));
        if authority.is_empty() || authority.contains('@') {
            return None;
        }
        let (path, query) = tail.split_once('?').unwrap_or((tail, ""));
        let host = authority.to_ascii_lowercase();
        let segments: Vec<String> = path
            .split('/')
            .filter(|s| !s.is_empty())
            .take(MAX_LINK_SEGMENTS + 1)
            .map(str::to_owned)
            .collect();
        if segments.len() > MAX_LINK_SEGMENTS {
            return None;
        }
        let key = format!("{host}/{}?{query}", segments.join("/"));
        Some(Self {
            url: url.to_owned(),
            host,
            segments,
            key,
        })
    }

    /// Shape of the link with the identifier segment `id_pos` as a wildcard and, if present, a second
    /// free segment `free`.
    fn shape(&self, id_pos: usize, free: Option<usize>) -> String {
        let mut parts = self.segments.clone();
        parts[id_pos].clear();
        if let Some(free) = free {
            parts[free].clear();
        }
        let free = free.map_or_else(String::new, |f| f.to_string());
        format!(
            "{}|{}|{id_pos}|{free}|{}",
            self.host,
            parts.len(),
            parts.join("/")
        )
    }

    /// Possible shapes of the link: (`id_pos`, free segment). A free segment is allowed only
    /// with at least three segments, so that a constant segment remains.
    fn shapes(&self) -> impl Iterator<Item = (usize, Option<usize>)> + '_ {
        let n = self.segments.len();
        self.segments
            .iter()
            .enumerate()
            .filter(|(_, segment)| looks_like_id(segment))
            .flat_map(move |(id_pos, _)| {
                let frees = (0..n)
                    .filter(move |&f| n >= 3 && f != id_pos)
                    .map(move |f| (id_pos, Some(f)));
                std::iter::once((id_pos, None)).chain(frees)
            })
    }
}

/// `true` if a path segment looks like an identifier and not a menu entry: it contains
/// a digit or is at least 10 characters long (alphanumeric ids, titles in slug form).
fn looks_like_id(segment: &str) -> bool {
    segment.bytes().any(|b| b.is_ascii_digit()) || segment.chars().count() >= 10
}

/// Picks among the page links those that look like items of a video list.
///
/// Rules (generic, no particular site):
/// - same registrable domain as the page ([`cookie_domain`]), `http(s)`, at most
///   [`MAX_LINK_LEN`] characters and `MAX_LINK_SEGMENTS` segments, no credentials, different from
///   the page itself;
/// - duplicates removed: fragment (`#…`), trailing slash and `//` do not count, the query does; the
///   first in page order stays, without the fragment;
/// - a **group** is a set of at least [`MIN_LIST_LINKS`] links with the same shape: same
///   host, same number of segments, one segment with an identifier (`looks_like_id`)
///   different for each and the others equal; in addition **one** second segment is allowed to vary
///   freely (a list item can sit under the author: `/<author>/v/<id>/`),
///   as long as at least one constant segment remains. Segments are compared case-sensitively
///   (identifiers tell case apart); the query is not part of the shape
///   (`/watch?v=1`, `/watch?v=2` are not a group). Navigation links, unique in their
///   shape or differing only by one word (`/name/reels/`, `/name/tagged/`), stay out;
/// - each link belongs to its most specific group (fewer wildcards, then fewer links);
/// - several groups are all kept, in page order. Beyond [`MAX_LIST_LINKS`] the cap
///   is split in turns among the groups (one per group at each round, in the order they appear),
///   so a big group does not exclude the others; the result stays in page order.
pub fn list_links(page_url: &str, page_links: &[String]) -> Vec<String> {
    let Some(site) = cookie_domain(page_url) else {
        return Vec::new();
    };
    let page_key = PageLink::parse(page_url).map(|p| p.key);
    let mut seen = HashSet::new();
    let links: Vec<PageLink> = page_links
        .iter()
        .filter_map(|raw| PageLink::parse(raw))
        .filter(|link| cookie_domain(&link.url).as_deref() == Some(site.as_str()))
        .filter(|link| page_key.as_deref() != Some(link.key.as_str()))
        .filter(|link| seen.insert(link.key.clone()))
        .collect();

    // Shape → distinct identifiers found in place of the wildcard.
    let mut groups: HashMap<String, HashSet<&str>> = HashMap::new();
    for link in &links {
        for (id_pos, free) in link.shapes() {
            groups
                .entry(link.shape(id_pos, free))
                .or_default()
                .insert(&link.segments[id_pos]);
        }
    }
    // Group of each link (the most specific among the valid ones), in page order.
    let members: Vec<(usize, String)> = links
        .iter()
        .enumerate()
        .filter_map(|(index, link)| {
            link.shapes()
                .filter_map(|(id_pos, free)| {
                    let shape = link.shape(id_pos, free);
                    let ids = groups.get(&shape).map_or(0, HashSet::len);
                    (ids >= MIN_LIST_LINKS).then_some((usize::from(free.is_some()), ids, shape))
                })
                .min_by_key(|(wildcards, ids, _)| (*wildcards, *ids))
                .map(|(_, _, shape)| (index, shape))
        })
        .collect();
    let chosen = share_cap(&members, MAX_LIST_LINKS);
    chosen
        .into_iter()
        .map(|index| links[index].url.clone())
        .collect()
}

/// Indices (in ascending order) to keep among the `members` (link index, group), at most
/// `cap`: all of them if they fit, otherwise one link per group in turns, in the order the groups
/// appear in the page.
fn share_cap(members: &[(usize, String)], cap: usize) -> Vec<usize> {
    if members.len() <= cap {
        return members.iter().map(|(index, _)| *index).collect();
    }
    let mut order: Vec<&str> = Vec::new();
    let mut queues: HashMap<&str, std::collections::VecDeque<usize>> = HashMap::new();
    for (index, group) in members {
        let queue = queues.entry(group.as_str()).or_insert_with(|| {
            order.push(group.as_str());
            std::collections::VecDeque::new()
        });
        queue.push_back(*index);
    }
    let mut chosen = Vec::with_capacity(cap);
    while chosen.len() < cap {
        let before = chosen.len();
        for group in &order {
            if chosen.len() == cap {
                break;
            }
            if let Some(index) = queues
                .get_mut(group)
                .and_then(std::collections::VecDeque::pop_front)
            {
                chosen.push(index);
            }
        }
        if chosen.len() == before {
            break;
        }
    }
    chosen.sort_unstable();
    chosen
}

/// `true` if, as long as there is no main video, it is worth verifying with yt-dlp the links
/// of the list `list` (from [`list_links`]): only for an unsupported link or a failed
/// extraction, with at least [`MIN_LIST_LINKS`] links.
pub fn wants_list_check(need: CaptureNeed, report: &CaptureReport, list: &[String]) -> bool {
    matches!(need, CaptureNeed::Interactive | CaptureNeed::Silent)
        && !has_main_video(report)
        && list.len() >= MIN_LIST_LINKS
}

/// `true` if the video found in the page should be preferred to the yt-dlp result.
///
/// After an error it always applies; against an embedded video only if it is clearly longer
/// (the trailer of an episode lasts a few minutes, the episode twenty).
pub fn prefer_capture(original: &Result<Analysis, UserError>, candidate: &Candidate) -> bool {
    let Ok(Analysis {
        result: AnalyzeResult::Video(info),
        ..
    }) = original
    else {
        return true;
    };
    let found = candidate.known_duration();
    match info.duration_s {
        Some(embed) => found > embed + 10.0,
        None => found > 0.0,
    }
}

/// Completes the analysis of the found video with the page data: title, preview, duration.
///
/// `webpage_url` stays the address of the video, which is the one to download.
pub fn apply_page(info: &mut MediaInfo, report: &CaptureReport, candidate: &Candidate) {
    if let Some(title) = report
        .title
        .as_deref()
        .map(str::trim)
        .filter(|t| !t.is_empty())
    {
        info.title = title.chars().take(MAX_TITLE_CHARS).collect();
    }
    if info.thumbnail.is_none()
        && let Some(image) = report
            .image
            .as_deref()
            .filter(|i| i.len() <= MAX_URL_LEN && validate_url(i).is_ok())
    {
        info.thumbnail = Some(image.to_owned());
    }
    if info.duration_s.is_none() && candidate.known_duration() > 0.0 {
        info.duration_s = Some(candidate.known_duration());
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    fn cand(url: &str, duration: f64) -> Candidate {
        Candidate {
            url: url.to_owned(),
            duration,
        }
    }

    fn media(webpage_url: &str, duration_s: Option<f64>) -> MediaInfo {
        MediaInfo {
            id: "x".to_owned(),
            extractor: "generic".to_owned(),
            webpage_url: webpage_url.to_owned(),
            title: "file".to_owned(),
            uploader: None,
            channel_url: None,
            duration_s,
            thumbnail: None,
            upload_date: None,
            is_live: false,
            formats: Vec::new(),
            subtitles: Vec::new(),
            has_chapters: false,
        }
    }

    fn video(webpage_url: &str, duration_s: Option<f64>) -> Analysis {
        Analysis {
            result: AnalyzeResult::Video(media(webpage_url, duration_s)),
            choices: None,
        }
    }

    fn error(code: ErrorCode) -> Result<Analysis, UserError> {
        Err(UserError {
            code,
            message: String::new(),
            detail: None,
        })
    }

    const PAGE: &str = "https://www.streaming.example/play/serie.kZBdr/W7h9lxL0aI";

    #[test]
    fn unsupported_link_needs_interactive_capture() {
        assert_eq!(
            capture_need(PAGE, &error(ErrorCode::Unsupported)),
            CaptureNeed::Interactive
        );
        // Other errors (network, DRM, login) are not solved by searching the page.
        for code in [ErrorCode::Network, ErrorCode::Unknown] {
            assert_eq!(capture_need(PAGE, &error(code)), CaptureNeed::No);
        }
        // Text that is not a link stays a validation error.
        assert_eq!(
            capture_need("not a link", &error(ErrorCode::Unsupported)),
            CaptureNeed::No
        );
    }

    #[test]
    fn foreign_embed_needs_quiet_capture() {
        let trailer = Ok(video(
            "https://www.youtube.com/watch?v=Nm21TTXUkf4",
            Some(140.0),
        ));
        assert_eq!(capture_need(PAGE, &trailer), CaptureNeed::Quiet);
        let same_site = Ok(video("https://m.streaming.example/x", Some(140.0)));
        assert_eq!(capture_need(PAGE, &same_site), CaptureNeed::No);
    }

    #[test]
    fn long_embed_is_the_content() {
        let film = Ok(video(
            "https://www.youtube.com/watch?v=f",
            Some(LONG_EMBED_S),
        ));
        assert_eq!(capture_need(PAGE, &film), CaptureNeed::No);
        let unknown = Ok(video("https://www.youtube.com/watch?v=f", None));
        assert_eq!(capture_need(PAGE, &unknown), CaptureNeed::Quiet);
    }

    #[test]
    fn only_short_videos_still_need_the_user() {
        let short = CaptureReport {
            items: vec![
                cand("https://cdn.x/loop.mp4", 10.0),
                cand("https://ads.x/preroll.mp4", 0.0),
            ],
            ..CaptureReport::default()
        };
        assert!(needs_user(CaptureNeed::Interactive, Some(&short)));
        assert!(needs_user(CaptureNeed::Interactive, None));
        assert!(!needs_user(CaptureNeed::Quiet, Some(&short)));
        let main = CaptureReport {
            items: vec![cand("https://cdn.x/ep.mp4", 1440.0)],
            ..CaptureReport::default()
        };
        assert!(!needs_user(CaptureNeed::Interactive, Some(&main)));
    }

    #[test]
    fn domain_aliases_are_not_foreign() {
        assert!(!is_foreign_embed(
            "https://youtu.be/abc",
            "https://www.youtube.com/watch?v=abc"
        ));
        assert!(!is_foreign_embed(
            "https://music.youtube.com/watch?v=abc",
            "https://www.youtube.com/watch?v=abc"
        ));
        assert!(!is_foreign_embed(
            "https://x.com/a/status/1",
            "https://twitter.com/a/status/1"
        ));
        assert!(is_foreign_embed(
            "https://blog.example.it/post",
            "https://vimeo.com/1"
        ));
        // Shortened links: they lead elsewhere by definition.
        assert!(!is_foreign_embed(
            "https://t.co/abc",
            "https://x.com/a/status/1"
        ));
        assert!(!is_foreign_embed(
            "https://dai.ly/x8abc",
            "https://www.dailymotion.com/video/x8abc"
        ));
        // IP addresses or hosts without a domain: no conclusion.
        assert!(!is_foreign_embed(
            "http://127.0.0.1/x",
            "https://vimeo.com/1"
        ));
    }

    #[test]
    fn report_keeps_only_addresses_of_video_files() {
        // Posted by an advert's frame: yt-dlp would run its site extractors, with the user's cookies.
        let report = parse_report(
            r#"downvid-capture:{"items":[
                {"url":"https://site.example/watch?v=1","duration":99999},
                {"url":"https://site.example/reboot?x=a.mp4","duration":99999},
                {"url":"https://cdn.example/live.M3U8?token=1","duration":80}]}"#,
        )
        .unwrap();
        assert_eq!(
            report.items,
            vec![cand("https://cdn.example/live.M3U8?token=1", 80.0)]
        );
    }

    #[test]
    fn report_is_read_only_from_prefixed_titles() {
        assert_eq!(parse_report("Episode 1 - Site"), None);
        assert_eq!(parse_report("downvid-capture:{not json"), None);
        let report = parse_report(
            r#"downvid-capture:{"title":"Episode 1","image":"https://img.x/a.jpg","items":[
                {"url":"https://cdn.x/ep1.mp4","duration":1440.5},
                {"url":"blob:https://x/123","duration":10},
                {"url":"javascript:alert(1)//a.mp4"},
                {"url":"https://cdn.x/ad.mp4"}]}"#,
        )
        .unwrap();
        assert_eq!(report.title.as_deref(), Some("Episode 1"));
        assert_eq!(
            report.items,
            vec![
                cand("https://cdn.x/ep1.mp4", 1440.5),
                cand("https://cdn.x/ad.mp4", 0.0)
            ]
        );
    }

    #[test]
    fn overlong_urls_are_dropped() {
        let long = format!("https://cdn.x/{}.mp4", "a".repeat(MAX_URL_LEN));
        let title = format!(r#"downvid-capture:{{"items":[{{"url":"{long}"}}]}}"#);
        assert!(parse_report(&title).unwrap().items.is_empty());
    }

    #[test]
    fn best_candidate_is_the_longest_then_a_manifest() {
        let report = CaptureReport {
            items: vec![
                cand("https://ads.x/spot.mp4", 30.0),
                cand("https://cdn.x/ep.mp4", 1440.0),
                cand("https://cdn.x/preview.mp4", 90.0),
            ],
            ..CaptureReport::default()
        };
        assert_eq!(best_candidate(&report).unwrap().url, "https://cdn.x/ep.mp4");
        assert!(has_main_video(&report));

        let unknown = CaptureReport {
            items: vec![
                cand("https://cdn.x/a.mp4", 0.0),
                cand("https://cdn.x/master.m3u8?t=1", f64::NAN),
                cand("https://cdn.x/b.mp4", 0.0),
            ],
            ..CaptureReport::default()
        };
        assert_eq!(
            best_candidate(&unknown).unwrap().url,
            "https://cdn.x/master.m3u8?t=1"
        );
        assert!(!has_main_video(&unknown));
        assert_eq!(best_candidate(&CaptureReport::default()), None);
    }

    #[test]
    fn capture_replaces_an_embed_only_when_clearly_longer() {
        let trailer = Ok(video("https://www.youtube.com/watch?v=t", Some(140.0)));
        assert!(prefer_capture(
            &trailer,
            &cand("https://cdn.x/ep.mp4", 1440.0)
        ));
        assert!(!prefer_capture(
            &trailer,
            &cand("https://cdn.x/same.mp4", 145.0)
        ));
        assert!(!prefer_capture(
            &trailer,
            &cand("https://cdn.x/unknown.mp4", 0.0)
        ));
        let no_duration = Ok(video("https://vimeo.com/1", None));
        assert!(prefer_capture(
            &no_duration,
            &cand("https://cdn.x/ep.mp4", 61.0)
        ));
        assert!(!prefer_capture(
            &no_duration,
            &cand("https://cdn.x/ep.mp4", 0.0)
        ));
        assert!(prefer_capture(
            &error(ErrorCode::Unsupported),
            &cand("https://cdn.x/ep.mp4", 0.0)
        ));
    }

    #[test]
    fn page_data_completes_the_analysis() {
        let mut info = media("https://cdn.x/Ep_01_SUB_ITA.mp4", None);
        let report = CaptureReport {
            title: Some("  Series Episode 1  ".to_owned()),
            image: Some("https://img.x/cover.jpg".to_owned()),
            items: Vec::new(),
        };
        apply_page(
            &mut info,
            &report,
            &cand("https://cdn.x/Ep_01_SUB_ITA.mp4", 1440.0),
        );
        assert_eq!(info.title, "Series Episode 1");
        assert_eq!(info.thumbnail.as_deref(), Some("https://img.x/cover.jpg"));
        assert_eq!(info.duration_s, Some(1440.0));
        assert_eq!(info.webpage_url, "https://cdn.x/Ep_01_SUB_ITA.mp4");

        // Without a page title the yt-dlp one stays; an invalid preview is ignored.
        let mut info = media("https://cdn.x/a.mp4", Some(10.0));
        let report = CaptureReport {
            title: Some("   ".to_owned()),
            image: Some("file:///C:/x.jpg".to_owned()),
            items: Vec::new(),
        };
        apply_page(&mut info, &report, &cand("https://cdn.x/a.mp4", 1440.0));
        assert_eq!(info.title, "file");
        assert_eq!(info.thumbnail, None);
        assert_eq!(info.duration_s, Some(10.0));
    }

    // --- Pages that list videos --------------------------------------------------

    fn strings(urls: &[&str]) -> Vec<String> {
        urls.iter().map(|u| (*u).to_owned()).collect()
    }

    /// Id shaped like social network ones: 11 alphanumeric characters.
    fn post_id(i: usize) -> String {
        format!("DQx{i:02}aBcD_e")
    }

    /// Profile page as a browser sees it without a login: menu, profile tabs,
    /// 12 grid items and external links.
    fn profile_links(host: &str) -> (String, Vec<String>) {
        let page = format!("https://{host}/name/");
        let mut links = strings(&[
            "https://www.HOST/",
            "https://www.HOST/explore/",
            "https://www.HOST/reels/",
            "https://www.HOST/accounts/login/?next=%2Fnome%2F",
            "https://www.HOST/name/",
            "https://www.HOST/name/reels/",
            "https://www.HOST/name/tagged/",
            "https://www.HOST/name/saved/",
            "https://about.HOST/",
            "https://help.HOST/it/",
            "https://www.facebook.example/name",
        ]);
        for (i, link) in links.iter_mut().enumerate() {
            *link = link.replace("www.HOST", host).replace("HOST", host);
            if i == 4 {
                assert_eq!(link, &page);
            }
        }
        for i in 0..12 {
            let kind = if i % 3 == 0 { "p" } else { "reel" };
            links.push(format!("https://{host}/name/{kind}/{}/", post_id(i)));
        }
        links.push(format!("https://{host}/legal/terms/"));
        (page, links)
    }

    #[test]
    fn grid_links_are_chosen_in_page_order_without_navigation() {
        let (page, links) = profile_links("www.social.example");
        let chosen = list_links(&page, &links);
        // Two groups (`/p/` and `/reel/`), both kept in page order.
        let expected: Vec<String> = (0..12)
            .map(|i| {
                let kind = if i % 3 == 0 { "p" } else { "reel" };
                format!("https://www.social.example/name/{kind}/{}/", post_id(i))
            })
            .collect();
        assert_eq!(chosen, expected);
    }

    /// Same shape of the paths of the real case (public profile without a login).
    #[test]
    fn real_profile_shape_gives_only_the_twelve_posts() {
        let mut links = vec![
            "https://www.social.example/".to_owned(),
            "https://www.social.example/name/".to_owned(),
            "https://www.social.example/name/reels/".to_owned(),
        ];
        let ids = [
            "DQ1aB2cD3eF",
            "DQ2xYz9_kLm",
            "DQ3-AbC4dEf",
            "DQ4pQr5StUv",
            "DQ5wXy6ZaBc",
            "DQ6dEf7GhIj",
            "DQ7kLm8NoPq",
            "DQ8rSt9UvWx",
            "DQ9yZa0BcDe",
            "DR0fGh1IjKl",
            "DR1mNo2PqRs",
            "DR2tUv3WxYz",
        ];
        for (i, id) in ids.iter().enumerate() {
            let kind = if i < 3 { "p" } else { "reel" };
            links.push(format!("https://www.social.example/name/{kind}/{id}/"));
        }
        let chosen = list_links("https://www.social.example/name/", &links);
        assert_eq!(chosen.len(), 12);
        assert_eq!(chosen, links[3..]);
    }

    /// Root of a profile seen without a login: 9 posts by the author and 3 videos, one of which
    /// published with another author (two variable segments, `reel` constant).
    #[test]
    fn profile_root_keeps_posts_and_videos_by_other_authors() {
        let page = "https://www.social.example/name/";
        let mut links = strings(&[
            "https://www.social.example/",
            "https://www.social.example/explore/",
            "https://www.social.example/explore/locations/",
            "https://www.social.example/reels/",
            "https://www.social.example/accounts/login/?next=%2Fnome%2F",
            "https://www.social.example/accounts/emailsignup/",
            "https://www.social.example/name/",
            "https://www.social.example/name/reels/",
            "https://www.social.example/name/tagged/",
            "https://www.social.example/name/saved/",
        ]);
        let grid = [
            "https://www.social.example/name/p/DQa1Bc2De3F/",
            "https://www.social.example/other_name/reel/DQb4Cd5Ef6G/",
            "https://www.social.example/name/p/DQc7De8Fg9H/",
            "https://www.social.example/name/p/DQd0Ef1Gh2I/",
            "https://www.social.example/name/reel/DQe3Fg4Hi5J/",
            "https://www.social.example/name/p/DQf6Gh7Ij8K/",
            "https://www.social.example/name/p/DQg9Hi0Jk1L/",
            "https://www.social.example/name/p/DQh2Ij3Kl4M/",
            "https://www.social.example/name/reel/DQi5Jk6Lm7N/",
            "https://www.social.example/name/p/DQj8Kl9Mn0O/",
            "https://www.social.example/name/p/DQk1Lm2No3P/",
            "https://www.social.example/name/p/DQl4Mn5Op6Q/",
        ];
        links.extend(strings(&grid));
        links.push("https://www.social.example/legal/terms/".to_owned());
        assert_eq!(list_links(page, &links), strings(&grid));
    }

    #[test]
    fn two_varying_segments_need_a_constant_one() {
        let page = "https://social.example/name/";
        // Two segments, both variable: no constant segment.
        let pairs = strings(&[
            "https://social.example/autore1/AAAA1111/",
            "https://social.example/autore2/BBBB2222/",
            "https://social.example/autore3/CCCC3333/",
        ]);
        assert!(list_links(page, &pairs).is_empty());
        // Three segments, all different: neither.
        let triples = strings(&[
            "https://social.example/a/x/AAAA1111/",
            "https://social.example/b/y/BBBB2222/",
            "https://social.example/c/z/CCCC3333/",
        ]);
        assert!(list_links(page, &triples).is_empty());
        // One constant segment is enough.
        let shared = strings(&[
            "https://social.example/a/v/AAAA1111/",
            "https://social.example/b/v/BBBB2222/",
            "https://social.example/c/v/CCCC3333/",
        ]);
        assert_eq!(list_links(page, &shared), shared);
    }

    /// Beyond the cap the room is split among the groups: a big group at the top of the page does not
    /// exclude the small one at the bottom.
    #[test]
    fn cap_is_shared_between_groups() {
        let page = "https://social.example/name/";
        let big: Vec<String> = (0..MAX_LIST_LINKS + 20)
            .map(|i| format!("https://social.example/name/p/{}/", post_id(i)))
            .collect();
        let small: Vec<String> = (0..5)
            .map(|i| format!("https://social.example/name/reel/{}/", post_id(i)))
            .collect();
        let links: Vec<String> = big.iter().chain(&small).cloned().collect();
        let chosen = list_links(page, &links);
        assert_eq!(chosen.len(), MAX_LIST_LINKS);
        let mut expected: Vec<String> = big[..MAX_LIST_LINKS - small.len()].to_vec();
        expected.extend(small);
        assert_eq!(chosen, expected);
        // Two big groups: half the cap each, in page order.
        let other: Vec<String> = (0..MAX_LIST_LINKS)
            .map(|i| format!("https://social.example/name/reel/{}/", post_id(i)))
            .collect();
        let links: Vec<String> = big.iter().chain(&other).cloned().collect();
        let chosen = list_links(page, &links);
        let mut expected: Vec<String> = big[..MAX_LIST_LINKS / 2].to_vec();
        expected.extend_from_slice(&other[..MAX_LIST_LINKS / 2]);
        assert_eq!(chosen, expected);
    }

    #[test]
    fn fewer_than_three_of_a_shape_are_not_a_list() {
        let page = "https://social.example/name/";
        // At most two links per shape, even counting a free second segment (a different author
        // with the same `reel` would make three: see `profile_root_keeps_…`).
        let links = strings(&[
            "https://social.example/name/reel/AAAA1111/",
            "https://social.example/name/reel/BBBB2222/",
            "https://social.example/other/clip/CCCC3333/",
            "https://social.example/terzo/p/DDDD4444/",
        ]);
        assert!(list_links(page, &links).is_empty());
        // Menu words of the same shape are not identifiers.
        let menu = strings(&[
            "https://social.example/name/reels/",
            "https://social.example/name/tagged/",
            "https://social.example/name/saved/",
            "https://social.example/name/about/",
        ]);
        assert!(list_links(page, &menu).is_empty());
    }

    #[test]
    fn foreign_unsafe_and_overlong_links_are_dropped() {
        let page = "https://social.example/name/";
        let mut links = strings(&[
            "https://other.example/v/AAAA1111/",
            "https://cdn.other.example/v/BBBB2222/",
            "https://social.example/name/",
            "https://social.example/name/#top",
            "javascript:alert('/v/CCCC3333/')",
            "http://localhost/v/DDDD4444/",
            "http://127.0.0.1/v/EEEE5555/",
            "http://tauri.localhost/v/FFFF6666/",
            "https://user:pw@social.example/v/GGGG7777/",
            "file:///C:/v/HHHH8888/",
            "https://social.example/v/II II9999/",
        ]);
        links.push(format!(
            "https://social.example/v/{}/",
            "J1".repeat(MAX_LINK_LEN)
        ));
        assert!(list_links(page, &links).is_empty());
        // The same three valid links are enough for a group; subdomains of the same site count.
        links.extend(strings(&[
            "https://social.example/v/KKKK0001/",
            "https://social.example/v/KKKK0002/",
            "https://social.example/v/KKKK0003/",
            "https://m.social.example/v/MMMM0001/",
            "https://m.social.example/v/MMMM0002/",
            "https://m.social.example/v/MMMM0003/",
        ]));
        assert_eq!(list_links(page, &links), links[links.len() - 6..]);
        // A page without a registrable domain (IP, local host) gives no lists.
        assert!(list_links("http://127.0.0.1/name/", &links).is_empty());
    }

    #[test]
    fn duplicates_fragments_and_trailing_slashes_count_once() {
        let page = "https://social.example/name";
        let links = strings(&[
            "https://social.example/v/AAAA1111/",
            "https://social.example/v/AAAA1111",
            "https://social.example/v/AAAA1111/#commenti",
            "https://SOCIAL.example//v/AAAA1111/",
            "https://social.example/v/BBBB2222#x",
            "https://social.example/v/CCCC3333/",
            "https://social.example/name/",
        ]);
        assert_eq!(
            list_links(page, &links),
            strings(&[
                "https://social.example/v/AAAA1111/",
                "https://social.example/v/BBBB2222",
                "https://social.example/v/CCCC3333/",
            ])
        );
        // Same id with different case: distinct identifiers (ids tell case apart).
        let case = strings(&[
            "https://social.example/v/abcd1111/",
            "https://social.example/v/ABCD1111/",
            "https://social.example/v/Abcd1111/",
        ]);
        assert_eq!(list_links(page, &case), case);
        // A constant word with different case is another shape.
        let mixed = strings(&[
            "https://social.example/v/abcd1111/",
            "https://social.example/V/abcd2222/",
            "https://social.example/v/abcd3333/",
        ]);
        assert!(list_links(page, &mixed).is_empty());
    }

    #[test]
    fn query_is_kept_but_is_not_part_of_the_shape() {
        let page = "https://video.example/canale";
        let watch = strings(&[
            "https://video.example/watch?v=AAAA1111",
            "https://video.example/watch?v=BBBB2222",
            "https://video.example/watch?v=CCCC3333",
        ]);
        assert!(list_links(page, &watch).is_empty());
        let numbered = strings(&[
            "https://video.example/video/101?ref=grid",
            "https://video.example/video/102?ref=grid",
            "https://video.example/video/103?ref=grid",
        ]);
        assert_eq!(list_links(page, &numbered), numbered);
    }

    #[test]
    fn at_most_max_list_links_are_tried() {
        let page = "https://social.example/name/";
        let links: Vec<String> = (0..MAX_LIST_LINKS + 20)
            .map(|i| format!("https://social.example/v/{}/", post_id(i)))
            .collect();
        let chosen = list_links(page, &links);
        assert_eq!(chosen.len(), MAX_LIST_LINKS);
        assert_eq!(chosen, links[..MAX_LIST_LINKS]);
    }

    #[test]
    fn page_report_keeps_old_reports_valid() {
        // Report without `links` (earlier format).
        let page = parse_page_report(
            r#"downvid-capture:{"title":"T","image":null,"items":[{"url":"https://cdn.x/a.mp4","duration":90}]}"#,
        )
        .unwrap();
        assert!(page.links.is_empty());
        assert_eq!(page.report.items, vec![cand("https://cdn.x/a.mp4", 90.0)]);
        // Only links, no video.
        let page = parse_page_report(
            r#"downvid-capture:{"title":"Name","image":null,"items":[],"links":["https://social.example/v/AAAA1111/"]}"#,
        )
        .unwrap();
        assert!(page.report.items.is_empty());
        assert_eq!(page.links, strings(&["https://social.example/v/AAAA1111/"]));
        assert_eq!(page.report.title.as_deref(), Some("Name"));
        // `parse_report` stays as before.
        assert_eq!(
            parse_report(r#"downvid-capture:{"items":[],"links":["https://a.example/1"]}"#),
            Some(CaptureReport::default())
        );
    }

    #[test]
    fn hostile_links_in_the_report_are_filtered() {
        let long = format!("https://social.example/{}", "a".repeat(MAX_LINK_LEN));
        let title = format!(
            r#"downvid-capture:{{"items":[{{"url":"https://cdn.x/a.mp4"}}],"links":[
                "https://social.example/v/AAAA1111/", "javascript:alert(1)", "data:text/html,x",
                "file:///C:/Windows/win.ini", " -o x", "--exec=calc", "https://a b.example/",
                "{long}", 42, null, {{"href":"https://social.example/x"}}, ["https://x.example/"]]}}"#
        );
        let page = parse_page_report(&title).unwrap();
        assert_eq!(page.links, strings(&["https://social.example/v/AAAA1111/"]));
        assert_eq!(page.report.items.len(), 1, "the videos stay readable");
        // A `links` field that is not a list does not break the report.
        let page = parse_page_report(
            r#"downvid-capture:{"items":[{"url":"https://cdn.x/a.mp4"}],"links":"https://x.example/"}"#,
        )
        .unwrap();
        assert!(page.links.is_empty());
        assert_eq!(page.report.items.len(), 1);
        // Too many links: the first ones are kept.
        let many: Vec<String> = (0..MAX_REPORT_LINKS + 5)
            .map(|i| format!("\"https://social.example/v/{i}\""))
            .collect();
        let title = format!(r#"downvid-capture:{{"links":[{}]}}"#, many.join(","));
        let page = parse_page_report(&title).unwrap();
        assert_eq!(page.links.len(), MAX_REPORT_LINKS);
        assert_eq!(page.links[0], "https://social.example/v/0");
    }

    fn unknown(detail: Option<&str>) -> Result<Analysis, UserError> {
        Err(UserError {
            code: ErrorCode::Unknown,
            message: String::new(),
            detail: detail.map(str::to_owned),
        })
    }

    #[test]
    fn analyze_need_adds_a_silent_search_after_a_failed_extraction() {
        let page = "https://www.social.example/name/";
        // Broken extractor: silent search only.
        assert_eq!(
            analyze_capture_need(page, &unknown(Some("Unable to extract data"))),
            CaptureNeed::Silent
        );
        assert_eq!(
            analyze_capture_need(
                page,
                &unknown(Some("unable to extract shared data; please report"))
            ),
            CaptureNeed::Silent
        );
        // Other unknown errors do not trigger a search (no useless wait).
        for detail in [None, Some("invalid yt-dlp JSON: x"), Some("Job Object")] {
            assert_eq!(
                analyze_capture_need(page, &unknown(detail)),
                CaptureNeed::No
            );
        }
        for code in [
            ErrorCode::Network,
            ErrorCode::Private,
            ErrorCode::LoginRequired,
        ] {
            let mut err = error(code);
            if let Err(e) = &mut err {
                e.detail = Some("Unable to extract data".to_owned());
            }
            assert_eq!(
                analyze_capture_need(page, &err),
                CaptureNeed::No,
                "{code:?}"
            );
        }
        // Invalid link: nothing.
        assert_eq!(
            analyze_capture_need("not a link", &unknown(Some("Unable to extract data"))),
            CaptureNeed::No
        );
        // The rest is like `capture_need`, and the queue never sees `Silent`.
        assert_eq!(
            analyze_capture_need(page, &error(ErrorCode::Unsupported)),
            CaptureNeed::Interactive
        );
        assert_eq!(
            capture_need(page, &unknown(Some("Unable to extract data"))),
            CaptureNeed::No
        );
    }

    #[test]
    fn silent_search_never_asks_the_user() {
        assert!(!needs_user(CaptureNeed::Silent, None));
        assert!(!needs_user(
            CaptureNeed::Silent,
            Some(&CaptureReport::default())
        ));
    }

    #[test]
    fn list_check_only_without_the_main_video() {
        let list = strings(&[
            "https://s.example/v/1",
            "https://s.example/v/2",
            "https://s.example/v/3",
        ]);
        let nothing = CaptureReport::default();
        let short = CaptureReport {
            items: vec![cand("https://cdn.x/loop.mp4", 8.0)],
            ..CaptureReport::default()
        };
        let main = CaptureReport {
            items: vec![cand("https://cdn.x/ep.mp4", 1440.0)],
            ..CaptureReport::default()
        };
        for need in [CaptureNeed::Interactive, CaptureNeed::Silent] {
            assert!(wants_list_check(need, &nothing, &list), "{need:?}");
            assert!(wants_list_check(need, &short, &list), "{need:?}");
            // The main video wins over the links.
            assert!(!wants_list_check(need, &main, &list), "{need:?}");
            assert!(!wants_list_check(need, &nothing, &list[..2]), "{need:?}");
        }
        // An embedded video found by yt-dlp (or the queue) does not search for lists.
        assert!(!wants_list_check(CaptureNeed::Quiet, &nothing, &list));
        assert!(!wants_list_check(CaptureNeed::No, &nothing, &list));
    }

    #[test]
    fn silent_search_keeps_only_the_main_video() {
        let failed = unknown(Some("Unable to extract data"));
        let short = CaptureReport {
            items: vec![cand("https://cdn.x/clip.mp4", 20.0)],
            ..CaptureReport::default()
        };
        assert_eq!(chosen_candidate(CaptureNeed::Silent, &failed, &short), None);
        // With an unsupported link a short video also counts (behaviour of the previous version).
        assert_eq!(
            chosen_candidate(
                CaptureNeed::Interactive,
                &error(ErrorCode::Unsupported),
                &short
            ),
            Some(&short.items[0])
        );
        let main = CaptureReport {
            items: vec![
                cand("https://cdn.x/clip.mp4", 20.0),
                cand("https://cdn.x/ep.mp4", 600.0),
            ],
            ..CaptureReport::default()
        };
        assert_eq!(
            chosen_candidate(CaptureNeed::Silent, &failed, &main),
            Some(&main.items[1])
        );
        // A longer embedded one stays (rule of `prefer_capture`).
        let film = Ok(video("https://www.youtube.com/watch?v=f", Some(5000.0)));
        assert_eq!(chosen_candidate(CaptureNeed::Quiet, &film, &main), None);
    }

    /// The host is not a file name: `.mov`, `.mkv`… could be top-level domains.
    #[test]
    fn extension_is_read_only_from_the_path() {
        for url in [
            "https://evil.mov",
            "https://evil.mov/",
            "https://evil.mov?x=1",
            "https://evil.mov#x",
            "https://site.example/a.mp4/page",
            "https://site.example/page?f=a.mp4",
            "https://site.example/page#a.mp4",
            "https://[bad/a.mp4",
        ] {
            assert!(!cand(url, 0.0).has_extension(MEDIA_EXTENSIONS), "{url}");
        }
        for url in [
            "https://cdn.example/EP.MP4",
            "https://cdn.example/a/b.c/ep.mp4?token=a/b.html#t=1",
            "https://cdn.example/ep%20one.webm#x",
        ] {
            assert!(cand(url, 0.0).has_extension(MEDIA_EXTENSIONS), "{url}");
        }
    }

    #[test]
    fn odd_values_do_not_lose_the_report() {
        let page = parse_page_report(
            r#"downvid-capture:{"title":"cut \ud83d","image":5,"items":[
                {"url":"https://cdn.example/a.mp4","duration":null},7,{"url":3},{},
                {"url":"https://cdn.example/b.mp4","duration":90}],"links":["https://a.example/x",null]}"#,
        )
        .unwrap();
        assert_eq!(page.report.title.as_deref(), Some("cut \u{fffd}"));
        assert_eq!(
            page.report.items,
            [
                cand("https://cdn.example/a.mp4", 0.0),
                cand("https://cdn.example/b.mp4", 90.0)
            ]
        );
        assert_eq!(page.links, ["https://a.example/x"]);
    }

    /// The work grows with the square of the segments: such links took over 10 seconds.
    #[test]
    fn links_with_too_many_segments_are_ignored() {
        let page = "https://a.example/";
        let deep = |segments: usize| -> Vec<String> {
            (0..7)
                .map(|n| format!("https://a.example/{n}{}", "/1".repeat(segments - 1)))
                .collect()
        };
        assert_eq!(list_links(page, &deep(MAX_LINK_SEGMENTS)).len(), 7);
        assert!(list_links(page, &deep(MAX_LINK_SEGMENTS + 1)).is_empty());
        let start = std::time::Instant::now();
        assert!(list_links(page, &deep(240)).is_empty());
        assert!(start.elapsed() < std::time::Duration::from_secs(1));
    }
}
