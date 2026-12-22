//! Analysing a URL with `yt-dlp -J`.
//!
//! A single invocation covers all cases:
//! - `--no-playlist`: a URL that points to both a video and a playlist (`watch?v=…&list=…`)
//!   analyses only the video; a playlist-only URL stays a playlist;
//! - `--flat-playlist`: for playlists and channels it lists the entries without analysing
//!   them one by one (fast); it has no effect on a single video.

use std::collections::VecDeque;
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::time::Duration;

use dv_core::{Analysis, AnalyzeResult, ErrorCode, PlaylistEntry, PlaylistInfo, UserError};
use dv_sidecar::RUNTIME_DIR;
use dv_sidecar::process::{CommandSpec, OutputLine, ProcessError, RunningProcess};

use crate::errors::{classify_stderr, user_message};
use crate::parse::{format_choices, parse_analysis, parse_printed_entry, split_item_url};

pub use crate::parse::marked_item;
pub use dv_auth::CookieCopy;
/// Name of the cookie copy in a job's folder (the cleanup at startup recognises it).
pub use dv_auth::lookup::JOB_COPY_NAME;
/// Encrypted cookie archive and cookie record: the queue and its tests prepare the files with
/// these types without depending directly on `dv-auth`.
pub use dv_auth::{CookieRecord, CookieStore};

/// Message for a cookie file that exists but cannot be decrypted.
pub const COOKIES_UNREADABLE: &str = "The login data saved for this site cannot be read (login made with another Windows user or on another PC, or damaged file). Log in to the site again from the Accounts section and try again.";

/// Paths of the binaries used by the analysis.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AnalyzeTools {
    pub yt_dlp: PathBuf,
    /// JavaScript runtime for the extractors that need it (`YouTube`).
    pub deno: Option<PathBuf>,
    pub ffmpeg: Option<PathBuf>,
    /// Network proxy for yt-dlp (`--proxy`), from the settings; applies to analysis and download.
    pub proxy: Option<String>,
    /// Folder of the per-domain cookie files (`%APPDATA%\downVID\cookies`); `None` = no
    /// cookies.
    pub cookies_dir: Option<PathBuf>,
    /// Folder of the temporary cookie copies for analysis and feed
    /// (`%LOCALAPPDATA%\downVID\temp`). `None` is only for tests and tools: the copies go to
    /// [`fallback_temp_dir`]. The app always sets it and cleans both at startup.
    ///
    /// yt-dlp itself unpacks into [`runtime_dir`] of this folder.
    pub temp_dir: Option<PathBuf>,
}

/// Folder of the cookie copies when `AnalyzeTools::temp_dir` is `None`:
/// `%TEMP%\downVID`.
pub fn fallback_temp_dir() -> PathBuf {
    std::env::temp_dir().join("downVID")
}

/// Folder that yt-dlp gets as `TEMP`. The one-file executable unpacks itself (about 30 MB) into a
/// `_MEI…` subfolder and deletes it on exit, but not when it is killed: here the app can clean up
/// ([`runtime_leftovers`]), in the user's `%TEMP%` the folders would pile up.
#[must_use]
pub fn runtime_dir(temp_root: &Path) -> PathBuf {
    temp_root.join(RUNTIME_DIR)
}

/// Folders left in [`runtime_dir`] by killed processes, to delete. Call it when no yt-dlp is
/// running. Links and junctions are left out.
#[must_use]
pub fn runtime_leftovers(temp_root: &Path) -> Vec<PathBuf> {
    let dir = runtime_dir(temp_root);
    // Not `metadata`, which would follow a junction in place of the folder.
    if !std::fs::symlink_metadata(&dir).is_ok_and(|meta| meta.is_dir()) {
        return Vec::new();
    }
    let Ok(entries) = std::fs::read_dir(&dir) else {
        return Vec::new();
    };
    entries
        .flatten()
        .filter(|entry| entry.file_name().to_string_lossy().starts_with("_MEI"))
        .filter(|entry| entry.file_type().is_ok_and(|kind| kind.is_dir()))
        .map(|entry| entry.path())
        .collect()
}

/// Prefix of a leftover folder that [`detach_runtime_leftovers`] has taken out of use.
const DETACHED: &str = "_MEI-unused-";

/// Like [`runtime_leftovers`], while yt-dlp may be running: takes out of use, by renaming them, the
/// folders at least `min_age` old that no process uses, and returns them.
///
/// Windows does not rename a folder with an open file, and a running yt-dlp always has its
/// libraries open: only while it unpacks itself may it have none, for a moment, hence `min_age`.
#[must_use]
pub fn detach_runtime_leftovers(temp_root: &Path, min_age: Duration) -> Vec<PathBuf> {
    runtime_leftovers(temp_root)
        .into_iter()
        .filter_map(|dir| {
            let name = dir.file_name()?.to_str()?;
            if name.starts_with(DETACHED) {
                return Some(dir);
            }
            let created = std::fs::symlink_metadata(&dir).ok()?.created().ok()?;
            if created.elapsed().ok()? < min_age {
                return None;
            }
            let detached = dir.with_file_name(format!("{DETACHED}{name}"));
            std::fs::rename(&dir, &detached).ok()?;
            Some(detached)
        })
        .collect()
}

/// Every run of yt-dlp starts from here: UTF-8 output and `TEMP` in [`runtime_dir`], which
/// ffmpeg and deno inherit. If the folder cannot be created yt-dlp keeps the user's `TEMP`.
#[must_use]
pub fn yt_dlp_command(tools: &AnalyzeTools) -> CommandSpec {
    let spec = CommandSpec::new(&tools.yt_dlp).env("PYTHONIOENCODING", "utf-8");
    let dir = runtime_dir(&tools.temp_dir.clone().unwrap_or_else(fallback_temp_dir));
    match std::fs::create_dir_all(&dir) {
        Ok(()) => spec.env("TEMP", &dir).env("TMP", &dir),
        Err(_) => spec,
    }
}

/// Cookie file saved for `url` (with the domain aliases), if it exists.
pub fn cookies_source(url: &str, tools: &AnalyzeTools) -> Option<PathBuf> {
    let dir = tools.cookies_dir.as_deref()?;
    dv_auth::cookies_file_for(url, dir)
}

/// Temporary copy of the cookies for `url` to pass to yt-dlp (which rewrites the `--cookies`
/// file on exit), deleted on drop. `None` if there is no file for the domain.
///
/// # Errors
/// Never a silent run without cookies when the file exists:
/// - file that cannot be decrypted or is foreign: [`ErrorCode::LoginRequired`] ([`COOKIES_UNREADABLE`]);
/// - copy failed: [`ErrorCode::WriteFailed`].
pub fn cookies_copy(url: &str, tools: &AnalyzeTools) -> Result<Option<CookieCopy>, UserError> {
    let Some(source) = cookies_source(url, tools) else {
        return Ok(None);
    };
    let temp_dir = tools.temp_dir.clone().unwrap_or_else(fallback_temp_dir);
    CookieCopy::create(&source, &temp_dir)
        .map(Some)
        .map_err(|err| cookies_copy_error(&err, &temp_dir))
}

/// Writes to `dest` the plain copy of the cookie file `source` for a download (job
/// folder). **Blocking** (decryption and write): from async code call it with
/// `spawn_blocking`. Errors as in [`cookies_copy`]; on error `dest` is not left behind.
pub fn write_cookies_copy(source: &Path, dest: &Path) -> Result<(), UserError> {
    dv_auth::write_plain_copy(source, dest).map_err(|err| cookies_copy_error(&err, dest))
}

/// User-facing error of a failed cookie copy to `dest`. The detail contains
/// only paths and system errors, never the cookies.
fn cookies_copy_error(err: &dv_auth::AuthError, dest: &Path) -> UserError {
    if err.needs_new_login() {
        UserError {
            code: ErrorCode::LoginRequired,
            message: COOKIES_UNREADABLE.to_owned(),
            detail: Some(err.to_string()),
        }
    } else {
        UserError {
            code: ErrorCode::WriteFailed,
            message: user_message(ErrorCode::WriteFailed).to_owned(),
            detail: Some(format!("Cookie copy to {} failed: {err}", dest.display())),
        }
    }
}

/// `--cookies <file>` if there is a file (always a copy, never the original).
pub(crate) fn push_cookies(args: &mut Vec<OsString>, cookies: Option<&Path>) {
    if let Some(file) = cookies {
        args.push("--cookies".into());
        args.push(file.into());
    }
}

/// `yt-dlp` arguments to analyse `url`; `cookies` is the copy from [`cookies_copy`].
///
/// The URL is validated (only `http`/`https`, no spaces) and passed after `--`, so text
/// that starts with `-` cannot become an option. For one of several videos of a page
/// ([`marked_item`]) the page is analysed: the result is the list.
pub fn analyze_args(
    url: &str,
    tools: &AnalyzeTools,
    cookies: Option<&Path>,
) -> Result<Vec<OsString>, UserError> {
    let (url, _) = split_item_url(validate_url(url)?);
    let mut args = vec![OsString::from("-J")];
    push_base_args(&mut args, tools, cookies);
    args.push("--".into());
    args.push(url.into());
    Ok(args)
}

/// Options common to the analysis and to the verification of a page's links: one entry per address
/// (`--flat-playlist --no-playlist`), no user configuration or plugins, JavaScript
/// runtime, ffmpeg, proxy and cookies.
fn push_base_args(args: &mut Vec<OsString>, tools: &AnalyzeTools, cookies: Option<&Path>) {
    args.extend(
        [
            "--flat-playlist",
            "--no-playlist",
            "--no-warnings",
            "--ignore-config",
            "--no-plugin-dirs",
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
    push_proxy(args, tools);
    push_cookies(args, cookies);
}

/// `--proxy <address>` if configured (the settings check its validity).
pub(crate) fn push_proxy(args: &mut Vec<OsString>, tools: &AnalyzeTools) {
    if let Some(proxy) = tools
        .proxy
        .as_deref()
        .map(str::trim)
        .filter(|p| !p.is_empty())
    {
        args.push("--proxy".into());
        args.push(proxy.into());
    }
}

/// Message for the user when the yt-dlp binary is missing.
pub const YT_DLP_MISSING: &str = "yt-dlp component not found: reinstall downVID.";

/// Maximum time of an analysis: past it, the process tree is killed. Five minutes,
/// because a playlist or channel with thousands of items needs many pages.
pub const ANALYZE_TIMEOUT: Duration = Duration::from_secs(300);

/// The JSON of `-J` is a single line: for a channel with thousands of entries it exceeds 1 MiB.
const MAX_JSON_BYTES: usize = 256 * 1024 * 1024;

/// stderr lines kept to classify the error (the last ones).
const MAX_STDERR_LINES: usize = 200;

/// Bytes kept of a longer stderr line: the start (`ERROR: [site] id: message`) and the end (the
/// reason often follows a long address).
const STDERR_LINE_HEAD: usize = 3 * 1024;
const STDERR_LINE_TAIL: usize = 1024;

/// Analyses `url` with `yt-dlp -J` and returns the result for the UI.
pub async fn analyze(url: &str, tools: &AnalyzeTools) -> Result<Analysis, UserError> {
    validate_url(url)?;
    // Declared before the process: on return (or when the future is dropped) the process
    // is released before the copy is deleted.
    let cookies = cookies_copy(url, tools)?;
    let spec = yt_dlp_command(tools)
        .args(analyze_args(
            url,
            tools,
            cookies.as_ref().map(CookieCopy::path),
        )?)
        .timeout(ANALYZE_TIMEOUT);
    interpret(&run(spec, MAX_JSON_BYTES).await?)
}

/// Runs yt-dlp and collects stdout (at most `max_bytes` in total) and stderr (the last lines).
pub(crate) async fn run(spec: CommandSpec, max_bytes: usize) -> Result<RunOutput, UserError> {
    let spec = spec.max_line_bytes(max_bytes);
    let mut process = RunningProcess::spawn(spec)
        .await
        .map_err(|err| process_error(&err))?;
    let mut stdout = String::new();
    let mut stderr = VecDeque::with_capacity(MAX_STDERR_LINES);
    while let Some(line) = process.next_line().await {
        match line {
            OutputLine::Stdout(text) => {
                // `max_line_bytes` limits one line, not their sum. Dropping the process kills it.
                if stdout.len() + text.len() > max_bytes {
                    return Err(UserError {
                        code: ErrorCode::Unknown,
                        message: user_message(ErrorCode::Unknown).to_owned(),
                        detail: Some("The analysis produced too much data".to_owned()),
                    });
                }
                stdout.push_str(&text);
                stdout.push('\n');
            }
            OutputLine::Stderr(text) => {
                if stderr.len() == MAX_STDERR_LINES {
                    stderr.pop_front();
                }
                // `max_line_bytes` is sized for the JSON on stdout and applies to stderr too.
                stderr.push_back(shorten_stderr_line(text));
            }
        }
    }
    let exit = process.wait().await.map_err(|err| process_error(&err))?;
    Ok(RunOutput {
        success: exit.success(),
        timed_out: exit.timed_out,
        stdout,
        stderr: Vec::from(stderr).join("\n"),
    })
}

/// Drops the middle of a line longer than the two limits together.
fn shorten_stderr_line(line: String) -> String {
    if line.len() <= STDERR_LINE_HEAD + STDERR_LINE_TAIL {
        return line;
    }
    let mut head = STDERR_LINE_HEAD;
    while !line.is_char_boundary(head) {
        head -= 1;
    }
    let mut tail = line.len() - STDERR_LINE_TAIL;
    while !line.is_char_boundary(tail) {
        tail += 1;
    }
    format!("{} … {}", &line[..head], &line[tail..])
}

/// Runner error (missing binary, Job Object): does not depend on the URL.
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

/// Outcome of a `yt-dlp -J` run, already collected by the runner.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RunOutput {
    /// Normal exit with code 0.
    pub success: bool,
    /// Killed because it exceeded the time limit.
    pub timed_out: bool,
    pub stdout: String,
    pub stderr: String,
}

/// Turns the output of `yt-dlp -J` into the result for the UI.
///
/// Format choices exist only for a single video: for a playlist the entries are
/// "flat" and the formats are only known by analysing each entry.
pub fn interpret(output: &RunOutput) -> Result<Analysis, UserError> {
    if output.timed_out {
        return Err(UserError {
            code: ErrorCode::Network,
            message: user_message(ErrorCode::Network).to_owned(),
            detail: Some("The analysis exceeded the time limit".to_owned()),
        });
    }
    if !output.success {
        return Err(classify_stderr(&output.stderr));
    }
    let result = parse_analysis(&output.stdout).map_err(|err| UserError {
        code: ErrorCode::Unknown,
        message: user_message(ErrorCode::Unknown).to_owned(),
        detail: Some(err.to_string()),
    })?;
    let choices = match &result {
        AnalyzeResult::Video(info) => Some(format_choices(info)),
        AnalyzeResult::Playlist(_) => None,
    };
    Ok(Analysis { result, choices })
}

/// Checks that `url` (after `trim`) is a single `http(s)` address without spaces.
///
/// Returns the cleaned URL, or a user error. It is the single rule for links:
/// the clipboard watcher uses it too.
///
/// # Errors
/// `UserError` with code `Unsupported` if the scheme is missing or there are spaces.
pub fn validate_url(url: &str) -> Result<&str, UserError> {
    let url = url.trim();
    let lower = url.to_ascii_lowercase();
    let has_scheme = ["http://", "https://"]
        .iter()
        .any(|scheme| lower.starts_with(scheme) && lower.len() > scheme.len());
    if has_scheme && !url.chars().any(char::is_whitespace) {
        Ok(url)
    } else {
        Err(UserError {
            code: ErrorCode::Unsupported,
            message:
                "The link is not valid: paste an address that starts with http:// or https://."
                    .to_owned(),
            detail: Some(url.to_owned()),
        })
    }
}

// ---------------------------------------------------------------------------
// Verification of the links of a page that lists videos
// ---------------------------------------------------------------------------

/// `extractor` of the result built from a page's links: the UI recognises it and shows a
/// notice. **Do not change it.**
pub const PAGE_LINKS_EXTRACTOR: &str = "downvid:page";

/// Successful videos needed for a page's links to count as a list.
pub const MIN_LIST_VIDEOS: usize = 2;

/// Fields printed for each successful video, one JSON per line (read by
/// [`crate::parse::parse_printed_entry`]). No `url`: for a resolved video it is the media file.
const LINKS_PRINT: &str =
    "%(.{_type,id,title,duration,thumbnail,uploader,channel,webpage_url,original_url})j";

/// yt-dlp arguments to verify a page's links in a single run.
///
/// Same base options as the analysis plus: one JSON per successful video (`--print`, which does not
/// download: `--simulate` stays explicit), no generic extractor (`--ies all,-generic`: an arbitrary
/// page does not become a "video"), `-i` to continue after a failed link. Invalid links are
/// dropped; valid ones go after `--`, one per argument.
///
/// # Errors
/// [`ErrorCode::Unsupported`] if no link is valid.
pub fn links_args(
    links: &[String],
    tools: &AnalyzeTools,
    cookies: Option<&Path>,
) -> Result<Vec<OsString>, UserError> {
    let valid: Vec<&str> = links
        .iter()
        .filter_map(|link| validate_url(link).ok())
        .collect();
    if valid.is_empty() {
        return Err(UserError {
            code: ErrorCode::Unsupported,
            message: user_message(ErrorCode::Unsupported).to_owned(),
            detail: Some("no link to verify".to_owned()),
        });
    }
    let mut args: Vec<OsString> = [
        "--print",
        LINKS_PRINT,
        "--simulate",
        "--ies",
        "all,-generic",
        "-i",
    ]
    .into_iter()
    .map(OsString::from)
    .collect();
    push_base_args(&mut args, tools, cookies);
    args.push("--".into());
    args.extend(valid.into_iter().map(OsString::from));
    Ok(args)
}

/// Tries the links chosen on a page (`capture::list_links`) with yt-dlp and, if at least
/// [`MIN_LIST_VIDEOS`] are videos, returns the list as a playlist of `page_url`
/// (`Ok(None)` if it is not a list).
///
/// A single run, with the cookies of the page's domain if there are any and the same time
/// limit as the analysis. Links that fail are dropped silently; if the time runs out,
/// the videos already printed count.
///
/// # Errors
/// Unusable cookies for the page (as in [`cookies_copy`]), no valid link, or yt-dlp
/// failing to start.
pub async fn verify_links(
    page_url: &str,
    page_title: Option<&str>,
    links: &[String],
    tools: &AnalyzeTools,
) -> Result<Option<Analysis>, UserError> {
    // Declared before the process, as in `analyze`.
    let cookies = cookies_copy(page_url, tools)?;
    let spec = yt_dlp_command(tools)
        .args(links_args(
            links,
            tools,
            cookies.as_ref().map(CookieCopy::path),
        )?)
        .timeout(ANALYZE_TIMEOUT);
    let output = run(spec, MAX_JSON_BYTES).await?;
    Ok(interpret_links(page_url, page_title, &output.stdout))
}

/// Builds the list from the output of [`verify_links`] (one JSON line per successful video; the
/// exit code does not matter: with `-i` it is 1 as soon as one link fails).
///
/// Videos with an `http(s)` address are kept, without duplicates (same address or same
/// `id`), in yt-dlp order, which is the page order. `None` below [`MIN_LIST_VIDEOS`].
pub fn interpret_links(page_url: &str, page_title: Option<&str>, stdout: &str) -> Option<Analysis> {
    let mut entries: Vec<PlaylistEntry> = Vec::new();
    for line in stdout.lines() {
        let Some(mut entry) = parse_printed_entry(line, entries.len()) else {
            continue;
        };
        if validate_url(&entry.url).is_err()
            || entries
                .iter()
                .any(|e| e.url == entry.url || e.id == entry.id)
        {
            continue;
        }
        entry.index = u32::try_from(entries.len() + 1).unwrap_or(u32::MAX);
        entries.push(entry);
    }
    if entries.len() < MIN_LIST_VIDEOS {
        return None;
    }
    let page_url = page_url.trim();
    let title = page_title
        .map(str::trim)
        .filter(|t| !t.is_empty())
        .map_or_else(
            || host_of(page_url).to_owned(),
            |t| t.chars().take(MAX_PAGE_TITLE_CHARS).collect(),
        );
    // Author common to all items (the profile), otherwise none.
    let uploader = entries
        .first()
        .and_then(|e| e.uploader.clone())
        .filter(|u| entries.iter().all(|e| e.uploader.as_ref() == Some(u)));
    Some(Analysis {
        result: AnalyzeResult::Playlist(PlaylistInfo {
            id: page_list_id(page_url),
            extractor: PAGE_LINKS_EXTRACTOR.to_owned(),
            webpage_url: page_url.to_owned(),
            title,
            uploader,
            entry_count: u32::try_from(entries.len()).ok(),
            entries,
        }),
        choices: None,
    })
}

/// Longer page titles are truncated.
const MAX_PAGE_TITLE_CHARS: usize = 200;

/// Host of an already valid URL (without credentials or port).
pub(crate) fn host_of(url: &str) -> &str {
    let rest = url.split_once("://").map_or(url, |(_, rest)| rest);
    let authority = rest.split(['/', '?', '#']).next().unwrap_or_default();
    let host = authority.rsplit('@').next().unwrap_or_default();
    if let Some(end) = host.starts_with('[').then(|| host.find(']')).flatten() {
        return &host[..=end];
    }
    host.split(':').next().unwrap_or_default()
}

/// Stable identifier of a page's list: 64-bit FNV-1a of the address (the same
/// at every start, unlike the `std` hashers).
fn page_list_id(page_url: &str) -> String {
    let hash = page_url
        .bytes()
        .fold(0xcbf2_9ce4_8422_2325_u64, |hash, byte| {
            (hash ^ u64::from(byte)).wrapping_mul(0x0100_0000_01b3)
        });
    format!("page-{hash:016x}")
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    const SOCIAL: &str = "https://social.example/name/";

    fn links(urls: &[&str]) -> Vec<String> {
        urls.iter().map(|u| (*u).to_owned()).collect()
    }

    #[test]
    fn links_args_put_every_link_after_the_separator() {
        let list = links(&[
            "https://social.example/name/reel/a1/",
            "-o",
            "javascript:alert(1)",
            "--exec=calc",
            "https://social.example/name/p/b2/",
        ]);
        let args = strings(&links_args(&list, &tools(), None).unwrap());
        assert_eq!(
            &args[..6],
            [
                "--print",
                LINKS_PRINT,
                "--simulate",
                "--ies",
                "all,-generic",
                "-i"
            ]
        );
        let sep = args.iter().position(|a| a == "--").unwrap();
        assert_eq!(
            &args[sep + 1..],
            [
                "https://social.example/name/reel/a1/",
                "https://social.example/name/p/b2/"
            ]
        );
        // Base options of the analysis, but no `-J` (one line per video with `--print`).
        for opt in [
            "--no-plugin-dirs",
            "--ignore-config",
            "--flat-playlist",
            "--no-playlist",
        ] {
            assert!(args[..sep].contains(&opt.to_owned()), "{opt}");
        }
        assert!(!args.contains(&"-J".to_owned()));
        assert!(
            args.windows(2)
                .any(|w| w == ["--js-runtimes", r"deno:C:\app\deno.exe"])
        );
        assert!(links_args(&links(&["-J", "ftp://x/y"]), &tools(), None).is_err());
        assert!(links_args(&[], &tools(), None).is_err());
    }

    #[test]
    fn links_args_use_proxy_and_a_copy_of_the_cookies() {
        let (mut tools, root) = cookie_tools("links");
        tools.proxy = Some("socks5://127.0.0.1:9050".to_owned());
        save_cookies(&root, "social.example");
        let copy = cookies_copy(SOCIAL, &tools).unwrap().unwrap();
        let args = strings(
            &links_args(
                &links(&["https://social.example/name/reel/a1/"]),
                &tools,
                Some(copy.path()),
            )
            .unwrap(),
        );
        let passed = PathBuf::from(cookies_arg(&args).unwrap());
        assert!(passed.starts_with(root.join("temp")), "{passed:?}");
        assert!(
            args.windows(2)
                .any(|w| w == ["--proxy", "socks5://127.0.0.1:9050"])
        );
        assert!(args.iter().position(|a| a == "--cookies") < args.iter().position(|a| a == "--"));
        drop(copy);
        let _ = std::fs::remove_dir_all(root);
    }

    /// Real yt-dlp output: two successful videos (one repeated), a "flat" playlist and two
    /// failed links (see `tests/fixtures/README.md`).
    #[test]
    fn verified_links_become_a_playlist_of_the_page() {
        let stdout = fixture("page_links/print.jsonl");
        let analysis = interpret_links(SOCIAL, Some("  Name (@name)  "), &stdout).unwrap();
        assert!(analysis.choices.is_none());
        let AnalyzeResult::Playlist(list) = analysis.result else {
            panic!("expected a playlist");
        };
        assert_eq!(list.extractor, PAGE_LINKS_EXTRACTOR);
        assert_eq!(list.extractor, "downvid:page");
        assert_eq!(list.webpage_url, SOCIAL);
        assert_eq!(list.title, "Name (@name)");
        assert_eq!(list.entry_count, Some(2));
        let urls: Vec<&str> = list.entries.iter().map(|e| e.url.as_str()).collect();
        assert_eq!(
            urls,
            [
                "https://www.youtube.com/watch?v=jNQXAC9IVRw",
                "https://www.youtube.com/watch?v=GvgqDSnpRQM"
            ]
        );
        let first = &list.entries[0];
        assert_eq!((first.index, first.id.as_str()), (1, "jNQXAC9IVRw"));
        assert_eq!(first.title.as_deref(), Some("Me at the zoo"));
        assert_eq!(first.duration_s, Some(19.0));
        assert_eq!(first.uploader.as_deref(), Some("Sample Channel"));
        assert!(
            first
                .thumbnail
                .as_deref()
                .unwrap()
                .starts_with("https://i.ytimg.com/")
        );
        assert_eq!(list.entries[1].index, 2);
        // Different authors: no list author.
        assert_eq!(list.uploader, None);
        // Stable id, derived from the page.
        assert_eq!(list.id, page_list_id(SOCIAL));
        assert!(
            list.id.starts_with("page-") && list.id.len() == 21,
            "{}",
            list.id
        );
        assert_ne!(list.id, page_list_id("https://social.example/other/"));
    }

    #[test]
    fn fewer_than_two_videos_are_not_a_list() {
        let stdout = fixture("page_links/print.jsonl");
        let one = stdout
            .lines()
            .filter(|l| !l.contains("GvgqDSnpRQM") || l.contains("\"_type\""))
            .collect::<Vec<_>>()
            .join("\n");
        assert_eq!(interpret_links(SOCIAL, None, &one), None);
        assert_eq!(interpret_links(SOCIAL, None, ""), None);
        // The stderr (failed links) contains no videos.
        assert_eq!(
            interpret_links(SOCIAL, None, &fixture("page_links/print.stderr.txt")),
            None
        );
    }

    #[test]
    fn list_title_falls_back_to_the_host_and_shares_the_uploader() {
        let stdout = r#"{"id": "a1", "uploader": "name", "webpage_url": "https://social.example/name/reel/a1/"}
{"id": "b2", "uploader": "name", "webpage_url": "https://social.example/name/reel/b2/"}
{"id": "c3", "uploader": "name", "webpage_url": "javascript:alert(1)"}"#;
        let AnalyzeResult::Playlist(list) =
            interpret_links("https://user@social.example:8443/name/", Some("  "), stdout)
                .unwrap()
                .result
        else {
            panic!("expected a playlist");
        };
        assert_eq!(list.title, "social.example");
        assert_eq!(list.uploader.as_deref(), Some("name"));
        assert_eq!(list.entries.len(), 2, "the non-http(s) link is dropped");
    }

    #[test]
    fn long_stderr_lines_keep_what_the_classification_needs() {
        let short = "ERROR: [x] a: Video unavailable".to_owned();
        assert_eq!(shorten_stderr_line(short.clone()), short);
        for filler in ["a", "è", "😀"] {
            let long = filler.repeat(2_000_000 / filler.len());
            for line in [
                format!("ERROR: [x] a: Video unavailable {long}"),
                format!("ERROR: [x] {long}: Video unavailable"),
            ] {
                let kept = shorten_stderr_line(line);
                assert!(kept.len() <= STDERR_LINE_HEAD + STDERR_LINE_TAIL + 8);
                assert_eq!(classify_stderr(&kept).code, ErrorCode::Unavailable);
            }
        }
    }

    /// The line cap of the runner follows the JSON: stderr has its own.
    #[tokio::test]
    async fn long_stderr_lines_are_not_kept_whole() {
        let line = "ERROR: x ".to_owned() + &"y".repeat(7_000);
        let spec = CommandSpec::new("cmd").args(["/d", "/c", &format!("echo {line}1>&2")]);
        let output = run(spec, MAX_JSON_BYTES).await.unwrap();
        assert!(output.stderr.starts_with("ERROR: x yyy"));
        assert!(output.stderr.len() < 5_000, "{}", output.stderr.len());
    }

    #[tokio::test]
    async fn output_beyond_the_total_limit_is_refused() {
        let system = std::env::var("SystemRoot").expect("SystemRoot");
        let file = std::env::temp_dir().join(format!("dv-output-limit-{}.txt", std::process::id()));
        std::fs::write(&file, "12345678\n12345678\n12345678\n").unwrap();
        // `sort.exe FILE` prints the lines without a shell in between.
        let spec = || {
            CommandSpec::new(std::path::Path::new(&system).join("System32/sort.exe"))
                .arg(&file)
                .timeout(Duration::from_secs(30))
        };
        let output = run(spec(), 100).await.unwrap();
        assert_eq!(output.stdout, "12345678\n12345678\n12345678\n");
        // Each line is within the limit, their sum is not.
        let err = run(spec(), 20).await.unwrap_err();
        let _ = std::fs::remove_file(&file);
        assert_eq!(
            err.detail.as_deref(),
            Some("The analysis produced too much data")
        );
    }

    #[test]
    fn validate_url_accepts_only_single_http_urls() {
        assert_eq!(validate_url("  https://a.b/c  ").unwrap(), "https://a.b/c");
        assert_eq!(validate_url("HTTP://a.b").unwrap(), "HTTP://a.b");
        for bad in [
            "",
            "https://",
            "ftp://a.b",
            "a.b",
            "https://a.b c",
            "https://a.b
https://c.d",
        ] {
            assert!(validate_url(bad).is_err(), "{bad:?}");
        }
    }

    const FIXTURES: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/../../../tests/fixtures");

    fn fixture(path: &str) -> String {
        std::fs::read_to_string(format!("{FIXTURES}/{path}")).unwrap()
    }

    fn tools() -> AnalyzeTools {
        AnalyzeTools {
            yt_dlp: PathBuf::from(r"C:\app\yt-dlp.exe"),
            deno: Some(PathBuf::from(r"C:\app\deno.exe")),
            ffmpeg: Some(PathBuf::from(r"C:\app\ffmpeg.exe")),
            proxy: None,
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
    fn args_contain_runtime_ffmpeg_and_url_after_separator() {
        let args = strings(&analyze_args(" https://youtu.be/abc ", &tools(), None).unwrap());
        assert_eq!(&args[..3], ["-J", "--flat-playlist", "--no-playlist"]);
        assert!(
            args.windows(2)
                .any(|w| w == ["--js-runtimes", r"deno:C:\app\deno.exe"])
        );
        assert!(
            args.windows(2)
                .any(|w| w == ["--ffmpeg-location", r"C:\app\ffmpeg.exe"])
        );
        assert!(args.windows(2).any(|w| w == ["--encoding", "utf-8"]));
        assert!(args.contains(&"--ignore-config".to_owned()));
        assert!(args.contains(&"--no-plugin-dirs".to_owned()));
        assert_eq!(&args[args.len() - 2..], ["--", "https://youtu.be/abc"]);
    }

    #[test]
    fn args_without_optional_tools() {
        let tools = AnalyzeTools {
            deno: None,
            ffmpeg: None,
            ..tools()
        };
        let args = strings(&analyze_args("http://example.com/v", &tools, None).unwrap());
        assert!(!args.contains(&"--js-runtimes".to_owned()));
        assert!(!args.contains(&"--ffmpeg-location".to_owned()));
    }

    #[test]
    fn invalid_urls_are_rejected_before_running() {
        for url in [
            "",
            "   ",
            "-J",
            "--exec calc",
            "ftp://x/y",
            "https://",
            "youtube.com/watch?v=x",
            "https://a b",
        ] {
            let err = analyze_args(url, &tools(), None).unwrap_err();
            assert_eq!(err.code, ErrorCode::Unsupported, "url: {url:?}");
        }
    }

    /// Cookie folders and copies for a test.
    fn cookie_tools(name: &str) -> (AnalyzeTools, PathBuf) {
        let root = std::env::temp_dir().join(format!(
            "dv-extractor-cookies-{name}-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(root.join("cookies")).unwrap();
        let tools = AnalyzeTools {
            cookies_dir: Some(root.join("cookies")),
            temp_dir: Some(root.join("temp")),
            ..tools()
        };
        (tools, root)
    }

    fn cookies_arg(args: &[String]) -> Option<&str> {
        args.windows(2)
            .find(|w| w[0] == "--cookies")
            .map(|w| w[1].as_str())
    }

    #[test]
    fn cookies_are_passed_only_as_a_copy_of_an_existing_file() {
        let (tools, root) = cookie_tools("analyze");
        let url = "https://www.youtube.com/watch?v=x";

        // No file for the domain: no `--cookies`.
        let copy = cookies_copy(url, &tools).unwrap();
        assert!(copy.is_none());
        let args =
            strings(&analyze_args(url, &tools, copy.as_ref().map(CookieCopy::path)).unwrap());
        assert!(cookies_arg(&args).is_none());
        // Without a cookies folder, not even with the file present.
        let expected = save_cookies(&root, "youtube.com");
        let original = root.join("cookies").join("youtube.com.dvcookies");
        let sealed_before = std::fs::read(&original).unwrap();
        let no_dir = AnalyzeTools {
            cookies_dir: None,
            ..tools.clone()
        };
        assert!(cookies_copy(url, &no_dir).unwrap().is_none());

        // With the file: `--cookies` points to a copy in the temp folder.
        let copy = cookies_copy("https://youtu.be/x", &tools).unwrap().unwrap();
        let args = strings(&analyze_args(url, &tools, Some(copy.path())).unwrap());
        let passed = PathBuf::from(cookies_arg(&args).unwrap());
        assert_ne!(passed, original);
        assert!(passed.starts_with(root.join("temp")));
        assert!(
            passed
                .file_name()
                .unwrap()
                .to_string_lossy()
                .starts_with("cookies-")
        );
        // The copy is the decrypted Netscape text, the original stays encrypted and intact.
        assert_eq!(std::fs::read_to_string(&passed).unwrap(), expected);
        assert!(
            args.iter().position(|a| a == "--cookies") < args.iter().position(|a| a == "--"),
            "--cookies before the URL"
        );
        drop(copy);
        assert!(!passed.exists(), "copy deleted on drop");
        assert_eq!(std::fs::read(&original).unwrap(), sealed_before);
        let _ = std::fs::remove_dir_all(root);
    }

    /// Saves a cookie for `domain` with the encrypted store and returns the Netscape text.
    fn save_cookies(root: &Path, domain: &str) -> String {
        let record = CookieRecord {
            domain: format!(".{domain}"),
            name: "SID".to_owned(),
            value: "test-secret".to_owned(),
            path: "/".to_owned(),
            secure: true,
            http_only: false,
            expires: None,
        };
        CookieStore::new(root.join("cookies"))
            .save(domain, std::slice::from_ref(&record), 1)
            .unwrap();
        dv_auth::to_netscape(&[record], 1)
    }

    #[test]
    fn failed_copy_is_a_write_error() {
        let (mut tools, root) = cookie_tools("copy-error");
        save_cookies(&root, "vimeo.com");
        // The copies folder is a file: the copy cannot succeed.
        std::fs::write(root.join("blocker"), "x").unwrap();
        tools.temp_dir = Some(root.join("blocker"));
        let err = cookies_copy("https://vimeo.com/1", &tools).unwrap_err();
        assert_eq!(err.code, ErrorCode::WriteFailed);
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn undecryptable_file_asks_for_a_new_login_and_leaves_no_copy() {
        let (tools, root) = cookie_tools("copy-undecryptable");
        save_cookies(&root, "vimeo.com");
        let file = root.join("cookies").join("vimeo.com.dvcookies");
        let mut bytes = std::fs::read(&file).unwrap();
        let last = bytes.len() - 1;
        bytes[last] ^= 0x01;
        std::fs::write(&file, &bytes).unwrap();
        let err = cookies_copy("https://vimeo.com/1", &tools).unwrap_err();
        assert_eq!(err.code, ErrorCode::LoginRequired);
        assert_eq!(err.message, COOKIES_UNREADABLE);
        let detail = err.detail.unwrap();
        assert!(
            !detail.contains("test-secret") && !detail.contains("SID"),
            "{detail}"
        );
        assert_eq!(std::fs::read_dir(root.join("temp")).unwrap().count(), 0);

        // Also the copy for a job: error and no file.
        let dest = root.join("job-cookies.txt");
        let err = write_cookies_copy(&file, &dest).unwrap_err();
        assert_eq!(err.code, ErrorCode::LoginRequired);
        assert!(!dest.exists());
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn job_copy_is_the_plain_netscape_text() {
        let (_, root) = cookie_tools("job-copy");
        let expected = save_cookies(&root, "vimeo.com");
        let dest = root.join(JOB_COPY_NAME);
        write_cookies_copy(&root.join("cookies").join("vimeo.com.dvcookies"), &dest).unwrap();
        assert_eq!(std::fs::read_to_string(&dest).unwrap(), expected);
        let _ = std::fs::remove_dir_all(root);
    }

    #[tokio::test]
    async fn analysis_removes_the_copy_even_on_error() {
        let (mut tools, root) = cookie_tools("analyze-error");
        tools.yt_dlp = root.join("yt-dlp-inesistente.exe");
        save_cookies(&root, "vimeo.com");
        let err = analyze("https://vimeo.com/1", &tools).await.unwrap_err();
        assert_eq!(err.message, YT_DLP_MISSING);
        // Only the folder for yt-dlp's own files stays.
        let left: Vec<_> = std::fs::read_dir(root.join("temp"))
            .unwrap()
            .map(|entry| entry.unwrap().file_name())
            .collect();
        assert_eq!(left, ["runtime"]);
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn scheme_is_case_insensitive() {
        assert!(analyze_args("HTTPS://YOUTU.BE/abc", &tools(), None).is_ok());
    }

    #[test]
    fn video_has_choices() {
        let output = RunOutput {
            success: true,
            stdout: fixture("ytdlp/yt_basic.json"),
            ..RunOutput::default()
        };
        let analysis = interpret(&output).unwrap();
        assert!(matches!(analysis.result, AnalyzeResult::Video(_)));
        let choices = analysis.choices.unwrap();
        assert!(!choices.video.is_empty());
        assert!(!choices.audio.is_empty());
    }

    #[test]
    fn playlist_has_no_choices() {
        let output = RunOutput {
            success: true,
            stdout: fixture("ytdlp/yt_playlist_small.json"),
            ..RunOutput::default()
        };
        let analysis = interpret(&output).unwrap();
        assert!(matches!(analysis.result, AnalyzeResult::Playlist(_)));
        assert!(analysis.choices.is_none());
    }

    #[test]
    fn failure_is_classified_from_stderr() {
        let output = RunOutput {
            stderr: fixture("errors/private__youtube_private_video.txt"),
            ..RunOutput::default()
        };
        assert_eq!(interpret(&output).unwrap_err().code, ErrorCode::Private);
    }

    #[test]
    fn timeout_is_a_network_error_even_with_stdout() {
        let output = RunOutput {
            timed_out: true,
            stdout: fixture("ytdlp/yt_basic.json"),
            ..RunOutput::default()
        };
        let err = interpret(&output).unwrap_err();
        assert_eq!(err.code, ErrorCode::Network);
        assert!(err.code.is_retryable());
    }

    #[test]
    fn invalid_json_is_unknown_with_detail() {
        let output = RunOutput {
            success: true,
            stdout: "not json".to_owned(),
            ..RunOutput::default()
        };
        let err = interpret(&output).unwrap_err();
        assert_eq!(err.code, ErrorCode::Unknown);
        assert!(err.detail.unwrap().contains("JSON"));
    }

    /// End-to-end with the real yt-dlp and network: only with `DV_E2E=1` (under 5 s).
    #[tokio::test]
    async fn e2e_real_url() {
        if std::env::var_os("DV_E2E").is_none() {
            return;
        }
        let bin = concat!(env!("CARGO_MANIFEST_DIR"), "/../../binaries");
        let tools = AnalyzeTools {
            yt_dlp: format!("{bin}/yt-dlp-x86_64-pc-windows-msvc.exe").into(),
            deno: Some(format!("{bin}/deno-x86_64-pc-windows-msvc.exe").into()),
            ffmpeg: Some(format!("{bin}/ffmpeg/ffmpeg.exe").into()),
            proxy: None,
            cookies_dir: None,
            temp_dir: None,
        };
        let url = std::env::var("DV_E2E_URL")
            .unwrap_or_else(|_| "https://www.youtube.com/watch?v=jNQXAC9IVRw".to_owned());
        let start = std::time::Instant::now();
        let analysis = analyze(&url, &tools).await.unwrap();
        let elapsed = start.elapsed();
        eprintln!("analysis of {url} in {elapsed:?}");
        assert!(analysis.choices.is_some_and(|c| !c.video.is_empty()));
        assert!(
            elapsed < Duration::from_secs(5),
            "slow analysis: {elapsed:?}"
        );
    }

    /// Every run of yt-dlp must unpack itself in the app's folder: what is left there when it is
    /// killed is cleaned at startup, in the user's `%TEMP%` it would stay forever.
    #[cfg(windows)]
    #[tokio::test]
    async fn every_run_gets_the_temporary_folder_of_the_app() {
        let root = std::env::temp_dir().join(format!("dv-runtime-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        let yt_dlp = root.join("yt-dlp.cmd");
        std::fs::write(
            &yt_dlp,
            "@echo off\r\n>>\"%~dp0temps.txt\" echo %TEMP%;%TMP%\r\n\
             if exist \"%TEMP%\\\" >>\"%~dp0temps.txt\" echo exists\r\nexit /b 1\r\n",
        )
        .unwrap();
        let tools = AnalyzeTools {
            yt_dlp,
            temp_dir: Some(root.join("temp")),
            ..tools()
        };
        let link = "https://social.example/name/reel/a1/";
        assert!(analyze(link, &tools).await.is_err());
        let list = verify_links(SOCIAL, None, &links(&[link]), &tools).await;
        assert_eq!(list.unwrap(), None);
        assert!(crate::feed::fetch_feed(link, &tools).await.is_err());

        let runtime = root.join("temp").join("runtime").display().to_string();
        let run = format!("{runtime};{runtime}");
        let temps = std::fs::read_to_string(root.join("temps.txt")).unwrap();
        assert_eq!(
            temps.lines().collect::<Vec<_>>(),
            [&run, "exists", &run, "exists", &run, "exists"]
        );
        let _ = std::fs::remove_dir_all(root);
    }
}
