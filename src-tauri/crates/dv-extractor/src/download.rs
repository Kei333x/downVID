//! Full command line of a download.
//!
//! Pure function: no process is started here (the scheduler does that).

use std::ffi::OsString;
use std::path::Path;

use dv_core::settings::DEFAULT_FILENAME_TEMPLATE;
use dv_core::{
    Container, FormatRequest, PlaylistRef, SubtitleMode, SubtitleRequest, UserError,
    playlist_index_prefix, safe_dir_name,
};
use thiserror::Error;

use crate::analyze::{AnalyzeTools, validate_url};
use crate::format::{FormatError, format_args};
use crate::parse::split_item_url;

/// Errors while building the download arguments.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum DownloadArgsError {
    /// The URL is not `http`/`https` or contains spaces.
    #[error("invalid URL: {}", .0.message)]
    InvalidUrl(UserError),
    /// The format request cannot be translated.
    #[error(transparent)]
    Format(#[from] FormatError),
    /// A subtitle language code contains characters that are not allowed.
    #[error("invalid subtitle language code: {0:?}")]
    InvalidSubtitleLanguage(String),
}

/// Everything needed to build the arguments of a download.
#[derive(Debug, Clone, Copy)]
pub struct DownloadSpec<'a> {
    pub url: &'a str,
    pub request: &'a FormatRequest,
    pub output_dir: &'a Path,
    pub temp_dir: &'a Path,
    /// E.g. [`DEFAULT_FILENAME_TEMPLATE`].
    pub filename_template: &'a str,
    pub embed_metadata: bool,
    pub embed_thumbnail: bool,
    pub embed_chapters: bool,
    /// yt-dlp, deno, ffmpeg (same paths as the analysis).
    pub tools: &'a AnalyzeTools,
    /// Requested subtitles; `None` or without languages = none.
    pub subtitles: Option<&'a SubtitleRequest>,
    /// Playlist item: subfolder named after the playlist and index in the file name.
    pub playlist: Option<&'a PlaylistRef>,
    /// Speed limit in KiB/s (`--limit-rate`); `None` = no limit.
    pub rate_limit_kib: Option<u32>,
    /// Copy of the domain's cookie file (`--cookies`), never the original: yt-dlp rewrites it
    /// on exit. `None` = no cookies.
    pub cookies_file: Option<&'a Path>,
}

/// A language code is `[A-Za-z0-9_-]+` (e.g. `it`, `en-orig`, `pt_BR`), but does not start with `-`:
/// the list is the value of `--sub-langs` and a value starting with `-` would look like an option.
fn valid_language(code: &str) -> bool {
    !code.is_empty()
        && !code.starts_with('-')
        && code
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
}

/// JS runtime, ffmpeg, proxy and speed limit.
fn push_tools_and_network(args: &mut Vec<OsString>, spec: &DownloadSpec) {
    if let Some(deno) = &spec.tools.deno {
        let mut runtime = OsString::from("deno:");
        runtime.push(deno);
        args.push("--js-runtimes".into());
        args.push(runtime);
    }
    if let Some(ffmpeg) = &spec.tools.ffmpeg {
        args.push("--ffmpeg-location".into());
        args.push(ffmpeg.into());
    }
    crate::analyze::push_proxy(args, spec.tools);
    crate::analyze::push_cookies(args, spec.cookies_file);
    if let Some(kib) = spec.rate_limit_kib.filter(|k| *k > 0) {
        args.push("--limit-rate".into());
        args.push(format!("{kib}K").into());
    }
}

/// `--trim-filenames` for a custom template: characters kept of the name without its extension,
/// for fields other than the title. yt-dlp only cuts the part before the last two dots, so it is
/// not enough for a title with a dot in it: see [`limit_title`].
const CUSTOM_NAME_LIMIT: &str = "150";

/// Limits a whole title in a custom template like the default one does (same reasons).
fn limit_title(template: &str) -> String {
    template.replace("%(title)s", "%(title).100s")
}

/// A folder as a `-P` value. yt-dlp expands `$NAME` and `%NAME%` in it with Python's
/// `ntpath.expandvars`: doubled signs stand for themselves, except between single quotes (closed or
/// not), where nothing is expanded.
fn path_value(prefix: &str, dir: &Path) -> OsString {
    // A path that is not valid Unicode cannot be escaped: it stays as it is.
    let Some(text) = dir.to_str() else {
        let mut value = OsString::from(prefix);
        value.push(dir);
        return value;
    };
    let mut value = prefix.to_owned();
    let mut quoted = false;
    for c in text.chars() {
        if c == '\'' {
            quoted = !quoted;
        } else if !quoted && matches!(c, '$' | '%') {
            value.push(c);
        }
        value.push(c);
    }
    value.into()
}

/// Final container of the file.
fn target_container(request: &FormatRequest) -> Container {
    match request {
        FormatRequest::Video { container, .. }
        | FormatRequest::Audio { container, .. }
        | FormatRequest::Exact { container, .. } => *container,
    }
}

/// Options for a request with at least one language (see [`download_args`]).
fn push_subtitles(args: &mut Vec<OsString>, subs: &SubtitleRequest, container: Container) {
    args.push("-i".into());
    args.push("--write-subs".into());
    if subs.automatic {
        args.push("--write-auto-subs".into());
    }
    args.push("--sub-langs".into());
    args.push(subs.languages.join(",").into());
    // `--convert-subs` enables `SubtitlesConvertor`, a `before_dl` postprocessor that yt-dlp
    // runs BEFORE the video: it is in `progress::BEFORE_DOWNLOAD_POSTPROCESSORS`. Any other
    // `before_dl`/`pre_process` postprocessor added here must be added to that list too.
    let embed = subs.mode == SubtitleMode::Embed && !container.is_audio_only();
    args.push("--convert-subs".into());
    args.push(
        if embed && container == Container::Webm {
            "vtt"
        } else {
            "srt"
        }
        .into(),
    );
    if embed {
        args.push("--embed-subs".into());
        args.push("--compat-options".into());
        args.push("no-keep-subs".into());
    }
}

/// `yt-dlp` arguments to download `spec.url`.
///
/// Order: fixed options (`DVPROG`/`DVPP` templates, final path `DVFILE`, resume and
/// retries), paths, format arguments, tools, `--embed-*`, then `--` and the URL (so that
/// a URL starting with `-` does not become an option).
///
/// `--progress` is needed because `--print` enables `--quiet` and would suppress progress.
///
/// Choices on `--embed-*`, so that post-processing does not fail:
/// - `--embed-thumbnail` is omitted for `Wav` (no tags) and `Webm` (verified with yt-dlp
///   2026.10.26: "Supported filetypes for thumbnail embedding are: mp3, mkv/mka, ogg/opus/flac,
///   m4a/mp4/m4v/mov"; on Opus the cover is embedded with mutagen);
/// - `--no-embed-chapters` is explicit when chapters are not wanted and for `Wav` (no chapter
///   support): `--embed-metadata` alone would embed them too.
///
/// Subtitles (only with at least one language): `--write-subs`, `--write-auto-subs` if `automatic`,
/// `--sub-langs`, `--convert-subs` (SRT, or `WebVTT` to embed in `WebM`, which accepts nothing else)
/// and, only in `Embed` mode with a video container, `--embed-subs` with `no-keep-subs`: having
/// asked for `--write-subs`, yt-dlp would otherwise leave the subtitle file next to the video.
/// They add `-i` (`--ignore-errors`): without it, a subtitle that answers
/// HTTP 429 (typical of translated automatic subtitles) fails the whole download; with `-i`
/// yt-dlp prints a warning, downloads the video and embeds the available subtitles (verified
/// with yt-dlp 2026.10.26, exit code 0).
///
/// One download is one video: `--playlist-items` takes a single item from an address that turns out
/// to be a list, because only one file is recorded and verified. It has no effect on a video. The
/// size of the list goes on the `DVLIST` line, so that the queue can tell that items are missing
/// (a `multi_video`, the parts of one video, is a list too: verified with yt-dlp 2026.12.12).
///
/// Playlist: `-P` points to the subfolder and `-o` prefixes the index to the file name template.
///
/// # Errors
/// Invalid URL, invalid `format_id` or invalid language code.
pub fn download_args(spec: &DownloadSpec) -> Result<Vec<OsString>, DownloadArgsError> {
    let url = validate_url(spec.url).map_err(DownloadArgsError::InvalidUrl)?;
    let (url, item) = split_item_url(url);
    let format = format_args(spec.request)?;
    let subtitles = spec.subtitles.filter(|s| !s.languages.is_empty());
    if let Some(subs) = subtitles
        && let Some(bad) = subs.languages.iter().find(|l| !valid_language(l))
    {
        return Err(DownloadArgsError::InvalidSubtitleLanguage(bad.clone()));
    }

    let mut args: Vec<OsString> = [
        "--ignore-config",
        "--no-plugin-dirs",
        "--color",
        "no_color",
        "--encoding",
        "utf-8",
        "--newline",
        "--progress",
        "--progress-template",
        "download:DVPROG %(progress)j",
        "--progress-template",
        "postprocess:DVPP %(progress)j",
        "--print",
        // Before `DVFILE`, which may be the last line read.
        "after_move:DVLIST %(playlist_count|0)s %(playlist_index|0)s",
        "--print",
        "after_move:DVFILE %(filepath)s",
        "--continue",
        "--retries",
        "10",
        "--fragment-retries",
        "10",
        "--concurrent-fragments",
        "4",
        "--no-playlist",
        // An emoji cut in half by the site leaves a lone surrogate in the title. Windows accepts it
        // in a file name, but ffmpeg cannot open that file and `DVFILE` cannot print its path.
        // It is a `pre_process` postprocessor: see `progress::BEFORE_DOWNLOAD_POSTPROCESSORS`.
        "--replace-in-metadata",
        "title",
        r"[\ud800-\udfff]",
        "\u{fffd}",
        "--playlist-items",
    ]
    .into_iter()
    .map(OsString::from)
    .collect();
    args.push(item.to_string().into());
    args.push("-P".into());
    args.push(match spec.playlist {
        Some(playlist) => path_value("", &spec.output_dir.join(safe_dir_name(&playlist.title))),
        None => path_value("", spec.output_dir),
    });
    args.push("-P".into());
    args.push(path_value("temp:", spec.temp_dir));
    if spec.filename_template != DEFAULT_FILENAME_TEMPLATE {
        args.push("--trim-filenames".into());
        args.push(CUSTOM_NAME_LIMIT.into());
    }
    let template = limit_title(spec.filename_template);
    args.push("-o".into());
    args.push(match spec.playlist {
        Some(playlist) => format!("{} - {template}", playlist_index_prefix(playlist)).into(),
        None => template.into(),
    });
    args.extend(format.into_iter().map(OsString::from));

    push_tools_and_network(&mut args, spec);

    let container = target_container(spec.request);
    if spec.embed_metadata {
        args.push("--embed-metadata".into());
    }
    if spec.embed_thumbnail && !matches!(container, Container::Wav | Container::Webm) {
        args.push("--embed-thumbnail".into());
    }
    args.push(
        if spec.embed_chapters && container != Container::Wav {
            "--embed-chapters"
        } else {
            "--no-embed-chapters"
        }
        .into(),
    );
    if let Some(subs) = subtitles {
        push_subtitles(&mut args, subs, container);
    }

    args.push("--".into());
    args.push(url.into());
    Ok(args)
}

/// Estimate of how many streams yt-dlp downloads: 2 (separate video and audio) for `Video`, 1 for `Audio`;
/// for `Exact` 2 only with both ids. It is an estimate: `ProgressTracker` stays correct even
/// if only one arrives.
#[must_use]
pub fn expected_streams(request: &FormatRequest) -> u32 {
    match request {
        FormatRequest::Video { .. } => 2,
        FormatRequest::Audio { .. } => 1,
        FormatRequest::Exact {
            video_format_id,
            audio_format_id,
            ..
        } => {
            if video_format_id.is_some() && audio_format_id.is_some() {
                2
            } else {
                1
            }
        }
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;
    use dv_core::CodecPreference;
    use std::path::PathBuf;

    fn video(container: Container) -> FormatRequest {
        FormatRequest::Video {
            max_height: Some(1080),
            max_fps: None,
            codec: CodecPreference::Any,
            hdr: false,
            container,
        }
    }

    fn audio(container: Container) -> FormatRequest {
        FormatRequest::Audio {
            container,
            bitrate_k: Some(320),
        }
    }

    fn exact(v: Option<&str>, a: Option<&str>) -> FormatRequest {
        FormatRequest::Exact {
            video_format_id: v.map(str::to_owned),
            audio_format_id: a.map(str::to_owned),
            container: Container::Mkv,
        }
    }

    fn tools(deno: bool, ffmpeg: bool) -> AnalyzeTools {
        AnalyzeTools {
            yt_dlp: PathBuf::from(r"C:\app\yt-dlp.exe"),
            deno: deno.then(|| PathBuf::from(r"C:\app\deno.exe")),
            ffmpeg: ffmpeg.then(|| PathBuf::from(r"C:\app\ffmpeg.exe")),
            proxy: None,
            cookies_dir: None,
            temp_dir: None,
        }
    }

    fn build(
        url: &str,
        request: &FormatRequest,
        tools: &AnalyzeTools,
        embed: bool,
    ) -> Result<Vec<String>, DownloadArgsError> {
        build_with(url, request, tools, embed, None, None)
    }

    fn build_with(
        url: &str,
        request: &FormatRequest,
        tools: &AnalyzeTools,
        embed: bool,
        subtitles: Option<&SubtitleRequest>,
        playlist: Option<&PlaylistRef>,
    ) -> Result<Vec<String>, DownloadArgsError> {
        let spec = DownloadSpec {
            subtitles,
            playlist,
            url,
            request,
            output_dir: Path::new(r"C:\out"),
            temp_dir: Path::new(r"C:\tmp"),
            filename_template: DEFAULT_FILENAME_TEMPLATE,
            embed_metadata: embed,
            embed_thumbnail: embed,
            embed_chapters: embed,
            tools,
            rate_limit_kib: None,
            cookies_file: None,
        };
        download_args(&spec).map(|a| a.iter().map(|s| s.to_string_lossy().into_owned()).collect())
    }

    #[test]
    fn proxy_and_rate_limit() {
        let mut tools = tools(false, false);
        let request = FormatRequest::Audio {
            container: Container::Mp3,
            bitrate_k: None,
        };
        let plain = build("https://x.y/v", &request, &tools, false).unwrap();
        assert!(!plain.iter().any(|a| a == "--proxy" || a == "--limit-rate"));

        tools.proxy = Some(" socks5://127.0.0.1:1080 ".to_owned());
        let spec = DownloadSpec {
            url: "https://x.y/v",
            request: &request,
            output_dir: Path::new(r"C:\out"),
            temp_dir: Path::new(r"C:	mp"),
            filename_template: "%(title)s.%(ext)s",
            embed_metadata: false,
            embed_thumbnail: false,
            embed_chapters: false,
            tools: &tools,
            subtitles: None,
            playlist: None,
            rate_limit_kib: Some(512),
            cookies_file: None,
        };
        let args: Vec<String> = download_args(&spec)
            .unwrap()
            .iter()
            .map(|a| a.to_string_lossy().into_owned())
            .collect();
        assert!(
            args.windows(2)
                .any(|w| w == ["--proxy", "socks5://127.0.0.1:1080"])
        );
        assert!(args.windows(2).any(|w| w == ["--limit-rate", "512K"]));
        assert_eq!(args.last().map(String::as_str), Some("https://x.y/v"));

        let analyze = crate::analyze::analyze_args("https://x.y/v", &tools, None).unwrap();
        assert!(
            analyze
                .windows(2)
                .any(|w| w[0] == "--proxy" && w[1] == "socks5://127.0.0.1:1080")
        );
    }

    const URL: &str = "https://example.com/v";

    #[test]
    fn cookies_file_is_passed_before_the_url() {
        let tools = tools(false, false);
        let request = audio(Container::Mp3);
        let plain = build(URL, &request, &tools, false).unwrap();
        assert!(!plain.contains(&"--cookies".to_owned()));
        let spec = DownloadSpec {
            url: URL,
            request: &request,
            output_dir: Path::new(r"C:\out"),
            temp_dir: Path::new(r"C:\tmp\job"),
            filename_template: "%(title)s.%(ext)s",
            embed_metadata: false,
            embed_thumbnail: false,
            embed_chapters: false,
            tools: &tools,
            subtitles: None,
            playlist: None,
            rate_limit_kib: None,
            cookies_file: Some(Path::new(r"C:\tmp\job\cookies.txt")),
        };
        let args: Vec<String> = download_args(&spec)
            .unwrap()
            .iter()
            .map(|a| a.to_string_lossy().into_owned())
            .collect();
        assert!(
            args.windows(2)
                .any(|w| w == ["--cookies", r"C:\tmp\job\cookies.txt"])
        );
        assert_eq!(args.iter().filter(|a| *a == "--cookies").count(), 1);
        assert!(pos(&args, "--cookies") < pos(&args, "--"));
        assert_eq!(args.last().map(String::as_str), Some(URL));
    }

    fn pos(args: &[String], a: &str) -> usize {
        args.iter().position(|x| x == a).unwrap()
    }

    #[test]
    fn fixed_arguments_and_order() {
        let args = build(URL, &video(Container::Mp4), &tools(true, true), true).unwrap();
        for flag in [
            "--ignore-config",
            "--no-plugin-dirs",
            "--newline",
            "--progress",
            "--continue",
            "--no-playlist",
        ] {
            assert!(args.contains(&flag.to_owned()), "manca {flag}");
        }
        let joined = args.join(" ");
        assert!(joined.contains("--color no_color --encoding utf-8"));
        assert!(joined.contains("--progress-template download:DVPROG %(progress)j"));
        assert!(joined.contains("--progress-template postprocess:DVPP %(progress)j"));
        assert!(joined.contains("--print after_move:DVFILE %(filepath)s"));
        assert!(joined.contains("--retries 10 --fragment-retries 10 --concurrent-fragments 4"));
        assert!(joined.contains("--no-playlist --replace-in-metadata title "));
        assert!(joined.contains("--playlist-items 1 "));
        assert!(joined.contains(r"-P C:\out -P temp:C:\tmp -o %(title).100s [%(id)s].%(ext)s -f "));
        assert!(joined.contains(r"--js-runtimes deno:C:\app\deno.exe"));
        assert!(joined.contains(r"--ffmpeg-location C:\app\ffmpeg.exe"));
        assert!(pos(&args, "-f") < pos(&args, "--js-runtimes"));
        assert!(pos(&args, "--js-runtimes") < pos(&args, "--embed-metadata"));
    }

    #[test]
    fn url_is_last_after_double_dash() {
        for req in [
            video(Container::Mkv),
            audio(Container::Mp3),
            exact(Some("137"), Some("140")),
        ] {
            let args = build(URL, &req, &tools(true, true), true).unwrap();
            let n = args.len();
            assert_eq!(args[n - 1], URL);
            assert_eq!(args[n - 2], "--");
            assert_eq!(args.iter().filter(|a| *a == "--").count(), 1);
        }
    }

    #[test]
    fn optional_tools_are_omitted() {
        let args = build(URL, &video(Container::Mp4), &tools(false, false), false).unwrap();
        for flag in [
            "--js-runtimes",
            "--ffmpeg-location",
            "--embed-metadata",
            "--embed-thumbnail",
            "--embed-chapters",
        ] {
            assert!(!args.contains(&flag.to_owned()), "{flag} not expected");
        }
        let only_deno = build(URL, &video(Container::Mp4), &tools(true, false), false).unwrap();
        assert!(only_deno.contains(&"--js-runtimes".to_owned()));
        assert!(!only_deno.contains(&"--ffmpeg-location".to_owned()));
    }

    #[test]
    fn embed_flags_depend_on_container() {
        // (request, thumbnail, chapters)
        let cases = [
            (video(Container::Mp4), true, true),
            (video(Container::Mkv), true, true),
            (video(Container::Webm), false, true),
            (audio(Container::Mp3), true, true),
            (audio(Container::M4a), true, true),
            (audio(Container::Flac), true, true),
            (audio(Container::Ogg), true, true),
            (audio(Container::Opus), true, true),
            (audio(Container::Wav), false, false),
        ];
        for (req, thumb, chapters) in cases {
            let args = build(URL, &req, &tools(false, false), true).unwrap();
            assert!(args.contains(&"--embed-metadata".to_owned()));
            assert_eq!(
                args.contains(&"--embed-thumbnail".to_owned()),
                thumb,
                "{req:?}"
            );
            assert_eq!(
                args.contains(&"--embed-chapters".to_owned()),
                chapters,
                "{req:?}"
            );
            assert_eq!(
                args.contains(&"--no-embed-chapters".to_owned()),
                !chapters,
                "{req:?}"
            );
        }
        // `--embed-metadata` alone would embed the chapters too.
        let args = args_of(&DownloadSpec {
            embed_metadata: true,
            ..plain_spec(&video(Container::Mp4), &tools(false, false))
        });
        assert!(args.contains(&"--embed-metadata".to_owned()));
        assert!(args.contains(&"--no-embed-chapters".to_owned()));
        assert!(!args.contains(&"--embed-chapters".to_owned()));
    }

    #[test]
    fn format_arguments_are_included() {
        let args = build(URL, &audio(Container::Mp3), &tools(false, false), false).unwrap();
        assert!(args.contains(&"-x".to_owned()));
        assert!(args.contains(&"--audio-format".to_owned()));
        let args = build(
            URL,
            &exact(Some("137"), Some("140")),
            &tools(false, false),
            false,
        )
        .unwrap();
        assert_eq!(args[pos(&args, "-f") + 1], "137+140");
    }

    #[test]
    fn invalid_input_is_rejected() {
        for url in ["", "ftp://x/y", "--exec=calc", "https://a b", "https://"] {
            assert!(
                matches!(
                    build(url, &video(Container::Mp4), &tools(false, false), false),
                    Err(DownloadArgsError::InvalidUrl(_))
                ),
                "{url:?}"
            );
        }
        let err = build(URL, &exact(Some("a/b"), None), &tools(false, false), false);
        assert!(matches!(err, Err(DownloadArgsError::Format(_))));
    }

    fn subs(languages: &[&str], automatic: bool, mode: SubtitleMode) -> SubtitleRequest {
        SubtitleRequest {
            languages: languages.iter().map(|l| (*l).to_owned()).collect(),
            automatic,
            mode,
        }
    }

    fn subs_args(
        req: &FormatRequest,
        s: &SubtitleRequest,
    ) -> Result<Vec<String>, DownloadArgsError> {
        build_with(URL, req, &tools(false, false), false, Some(s), None)
    }

    #[test]
    fn subtitle_arguments_table() {
        const OPTIONAL: [&str; 6] = [
            "-i",
            "--write-subs",
            "--write-auto-subs",
            "--convert-subs",
            "--embed-subs",
            "--compat-options",
        ];
        const EMBED: [&str; 2] = ["--embed-subs", "--compat-options"];
        const FILE: [&str; 3] = ["-i", "--write-subs", "--convert-subs"];
        // (request, subtitles, expected options among OPTIONAL, value of --sub-langs)
        let webm = video(Container::Webm);
        let cases = [
            // file next to the video
            (
                video(Container::Mp4),
                subs(&["it", "en"], false, SubtitleMode::File),
                FILE.to_vec(),
                Some("it,en"),
            ),
            // embedded
            (
                video(Container::Mkv),
                subs(&["en"], false, SubtitleMode::Embed),
                [&FILE[..], &EMBED].concat(),
                Some("en"),
            ),
            (
                webm.clone(),
                subs(&["en"], false, SubtitleMode::Embed),
                [&FILE[..], &EMBED].concat(),
                Some("en"),
            ),
            (
                webm.clone(),
                subs(&["en"], false, SubtitleMode::File),
                FILE.to_vec(),
                Some("en"),
            ),
            // automatic
            (
                video(Container::Mp4),
                subs(&["it"], true, SubtitleMode::File),
                [&FILE[..], &["--write-auto-subs"]].concat(),
                Some("it"),
            ),
            // audio only: no embed even if requested
            (
                audio(Container::Mp3),
                subs(&["en"], false, SubtitleMode::Embed),
                FILE.to_vec(),
                Some("en"),
            ),
            // empty languages: no arguments
            (
                video(Container::Mp4),
                subs(&[], true, SubtitleMode::Embed),
                Vec::new(),
                None,
            ),
        ];
        for (req, s, expected, langs) in cases {
            let args = subs_args(&req, &s).unwrap();
            for flag in OPTIONAL {
                assert_eq!(
                    args.contains(&flag.to_owned()),
                    expected.contains(&flag),
                    "{flag} with {s:?}"
                );
            }
            match langs {
                Some(l) => {
                    assert_eq!(args[pos(&args, "--sub-langs") + 1], l);
                    let vtt = req == webm && s.mode == SubtitleMode::Embed;
                    assert_eq!(
                        args[pos(&args, "--convert-subs") + 1],
                        if vtt { "vtt" } else { "srt" }
                    );
                    if expected.contains(&"--compat-options") {
                        assert_eq!(args[pos(&args, "--compat-options") + 1], "no-keep-subs");
                    }
                }
                None => assert!(!args.contains(&"--sub-langs".to_owned()), "{s:?}"),
            }
            // The URL always stays last, after `--`.
            assert_eq!(args[args.len() - 1], URL);
            assert_eq!(args[args.len() - 2], "--");
        }
    }

    #[test]
    fn no_subtitle_request_adds_nothing() {
        let args = build(URL, &video(Container::Mp4), &tools(false, false), true).unwrap();
        for flag in [
            "-i",
            "--write-subs",
            "--sub-langs",
            "--convert-subs",
            "--embed-subs",
        ] {
            assert!(!args.contains(&flag.to_owned()), "{flag} not expected");
        }
    }

    #[test]
    fn invalid_subtitle_language_is_rejected() {
        for bad in ["", "it;rm", "en us", "--exec", "it,en", "en.*", "é"] {
            let s = subs(&["it", bad], false, SubtitleMode::File);
            let err = subs_args(&video(Container::Mp4), &s);
            assert!(
                matches!(&err, Err(DownloadArgsError::InvalidSubtitleLanguage(l)) if l == bad),
                "{bad:?}: {err:?}"
            );
        }
        for good in ["it", "en-orig", "pt_BR", "zh-Hans"] {
            let s = subs(&[good], false, SubtitleMode::File);
            assert!(subs_args(&video(Container::Mp4), &s).is_ok(), "{good}");
        }
    }

    #[test]
    fn playlist_uses_subfolder_and_index_prefix() {
        // (index, count, expected prefix)
        for (index, count, prefix) in [(3, 9, "03"), (7, 150, "007"), (42, 5000, "0042")] {
            let playlist = PlaylistRef {
                title: "Mia: playlist?".to_owned(),
                index,
                count,
            };
            let args = build_with(
                URL,
                &video(Container::Mp4),
                &tools(false, false),
                false,
                None,
                Some(&playlist),
            )
            .unwrap();
            let expected_dir = Path::new(r"C:\out").join("Mia_ playlist_");
            assert_eq!(
                args[pos(&args, "-P") + 1],
                expected_dir.to_string_lossy(),
                "{prefix}"
            );
            assert_eq!(
                args[pos(&args, "-o") + 1],
                format!("{prefix} - %(title).100s [%(id)s].%(ext)s")
            );
            // `-P temp:` stays as is.
            assert!(args.contains(&r"temp:C:\tmp".to_owned()));
        }
    }

    #[test]
    fn expected_streams_table() {
        let cases = [
            (video(Container::Mp4), 2),
            (audio(Container::Mp3), 1),
            (exact(Some("137"), Some("140")), 2),
            (exact(Some("18"), None), 1),
            (exact(None, Some("140")), 1),
            (exact(None, None), 1),
        ];
        for (req, n) in cases {
            assert_eq!(expected_streams(&req), n, "{req:?}");
        }
    }

    fn plain_spec<'a>(request: &'a FormatRequest, tools: &'a AnalyzeTools) -> DownloadSpec<'a> {
        DownloadSpec {
            url: URL,
            request,
            output_dir: Path::new(r"C:\out"),
            temp_dir: Path::new(r"C:\tmp"),
            filename_template: DEFAULT_FILENAME_TEMPLATE,
            embed_metadata: false,
            embed_thumbnail: false,
            embed_chapters: false,
            tools,
            subtitles: None,
            playlist: None,
            rate_limit_kib: None,
            cookies_file: None,
        }
    }

    fn args_of(spec: &DownloadSpec) -> Vec<String> {
        download_args(spec)
            .unwrap()
            .iter()
            .map(|a| a.to_string_lossy().into_owned())
            .collect()
    }

    #[test]
    fn custom_template_is_limited_in_length() {
        let request = video(Container::Mp4);
        let tools = tools(false, false);
        let default = args_of(&plain_spec(&request, &tools));
        assert!(!default.contains(&"--trim-filenames".to_owned()));
        let custom = args_of(&DownloadSpec {
            filename_template: "%(uploader)s/%(title)s - %(title).20s.%(ext)s",
            ..plain_spec(&request, &tools)
        });
        assert_eq!(custom[pos(&custom, "--trim-filenames") + 1], "150");
        assert_eq!(
            custom[pos(&custom, "-o") + 1],
            "%(uploader)s/%(title).100s - %(title).20s.%(ext)s"
        );
    }

    #[test]
    fn number_of_the_item_is_taken_from_the_address() {
        let args = build(
            "https://a.example/post#downvid-item=3",
            &video(Container::Mp4),
            &tools(false, false),
            false,
        )
        .unwrap();
        assert_eq!(args[pos(&args, "--playlist-items") + 1], "3");
        assert_eq!(
            args.last().map(String::as_str),
            Some("https://a.example/post")
        );
    }

    #[test]
    fn signs_of_variables_are_doubled_outside_quotes() {
        for (dir, expected) in [
            (r"C:\out", r"C:\out"),
            (r"C:\A$$AP 100%", r"C:\A$$$$AP 100%%"),
            (r"C:\%TEMP%\$HOME", r"C:\%%TEMP%%\$$HOME"),
            (r"C:\O'B 5%\$a", r"C:\O'B 5%\$a"),
            (r"C:\'a%'\b%", r"C:\'a%'\b%%"),
        ] {
            assert_eq!(path_value("", Path::new(dir)), OsString::from(expected));
        }
        assert_eq!(
            path_value("temp:", Path::new(r"C:\$x")),
            OsString::from(r"temp:C:\$$x")
        );
    }

    // --- Real yt-dlp, on local data only ----------------------------------------------------

    /// The bundled yt-dlp; `None` (test skipped) without the sidecars, which are not in git.
    fn real_tools() -> Option<AnalyzeTools> {
        let bin = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../binaries");
        let yt_dlp = bin.join("yt-dlp-x86_64-pc-windows-msvc.exe");
        yt_dlp.exists().then(|| AnalyzeTools {
            yt_dlp,
            ffmpeg: Some(bin.join("ffmpeg/ffmpeg.exe")),
            ..tools(false, false)
        })
    }

    /// Empty folder of a test, removed on drop.
    struct Folder(PathBuf);

    impl Folder {
        fn new(name: &str) -> Self {
            let dir = std::env::temp_dir().join(format!("dv-real-{name}-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&dir);
            std::fs::create_dir_all(&dir).unwrap();
            Self(dir)
        }
    }

    impl Drop for Folder {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn run_yt_dlp(spec: &DownloadSpec, extra: &[&str]) -> String {
        let output = std::process::Command::new(&spec.tools.yt_dlp)
            .args(extra)
            .args(download_args(spec).unwrap())
            .output()
            .unwrap();
        let stdout = String::from_utf8(output.stdout).unwrap();
        assert!(
            output.status.success(),
            "{stdout}\n{}",
            String::from_utf8_lossy(&output.stderr)
        );
        stdout
    }

    /// In a title given to `simulate`: half an emoji, which a Rust string cannot contain.
    const LONE_SURROGATE_MARK: &str = "@@half@@";

    /// What yt-dlp prints for `field` with the arguments of `spec`, for a video with these
    /// `formats`. Nothing is downloaded.
    fn simulate(
        folder: &Folder,
        spec: &DownloadSpec,
        field: &str,
        title: &str,
        formats: &serde_json::Value,
    ) -> String {
        let mut formats = formats.clone();
        for format in formats.as_array_mut().unwrap() {
            format["url"] = "http://127.0.0.1:9/file".into();
        }
        let info = serde_json::json!({
            "_type": "video", "id": "abc", "title": title, "extractor": "generic",
            "extractor_key": "Generic", "webpage_url": URL, "duration": 60, "formats": formats,
        });
        let file = folder
            .0
            .join(format!("{:?}.json", std::thread::current().id()));
        let info = info.to_string().replace(LONE_SURROGATE_MARK, "\\ud83d");
        std::fs::write(&file, info).unwrap();
        let args = ["--simulate", "--print", field, "--load-info-json"];
        let args = [&args[..], &[file.to_str().unwrap()]].concat();
        run_yt_dlp(spec, &args).trim_end().to_owned()
    }

    #[test]
    fn real_yt_dlp_picks_the_expected_formats() {
        let Some(tools) = real_tools() else { return };
        let folder = Folder::new("formats");
        let limited = |h: u32, container| FormatRequest::Video {
            max_height: Some(h),
            max_fps: None,
            codec: CodecPreference::Any,
            hdr: false,
            container,
        };
        let v = |id: &str, width: u32, height: u32| {
            serde_json::json!({"format_id": id, "ext": "mp4", "vcodec": "avc1", "acodec": "none",
                "width": width, "height": height})
        };
        let a = serde_json::json!({"format_id": "a", "ext": "m4a", "vcodec": "none",
            "acodec": "mp4a.40.2"});
        let vertical = serde_json::json!([v("608", 608, 1080), v("1080", 1080, 1920), a]);
        let wide = serde_json::json!([
            v("720", 1680, 720),
            v("1080", 2520, 1080),
            v("1440", 3440, 1440),
            a
        ]);
        let mut original = v("original", 3840, 2160);
        original["preference"] = 1.into();
        let landscape =
            serde_json::json!([v("720", 1280, 720), v("1080", 1920, 1080), original, a]);
        let above = serde_json::json!([v("2160", 3840, 2160), v("1440", 2560, 1440), a]);
        let old = serde_json::json!([
            {"format_id": "h264", "ext": "mp4", "vcodec": "avc1", "acodec": "mp4a.40.2", "width": 320, "height": 180},
            {"format_id": "vp8", "ext": "webm", "vcodec": "vp8", "acodec": "vorbis", "width": 640, "height": 360},
        ]);
        let dubbed = serde_json::json!([v("v", 1280, 720),
            {"format_id": "de", "ext": "m4a", "vcodec": "none", "acodec": "mp4a.40.2", "language_preference": -1},
            {"format_id": "en", "ext": "webm", "vcodec": "none", "acodec": "opus", "language_preference": 10},
        ]);
        let odd = serde_json::json!([v("v", 1280, 720),
            {"format_id": "audio:it=1*", "ext": "m4a", "vcodec": "none", "acodec": "mp4a"},
            {"format_id": "hls-audio-Español", "ext": "m4a", "vcodec": "none", "acodec": "mp4a"},
        ]);
        let mp4 = Container::Mp4;
        let cases = [
            (limited(1080, mp4), &vertical, "1080+a"),
            (limited(720, mp4), &vertical, "608+a"),
            (limited(1080, mp4), &wide, "1080+a"),
            (limited(1080, Container::Mkv), &landscape, "1080+a"),
            (limited(1080, mp4), &above, "1440+a"),
            (limited(1080, mp4), &old, "h264"),
            (limited(1080, Container::Mkv), &old, "vp8"),
            (limited(1080, mp4), &dubbed, "v+en"),
            (audio(Container::M4a), &dubbed, "en"),
            (exact(Some("v"), Some("audio:it=1*")), &odd, "v+audio:it=1*"),
            (
                exact(Some("v"), Some("hls-audio-Español")),
                &odd,
                "v+hls-audio-Español",
            ),
        ];
        let (tools, folder) = (&tools, &folder);
        // Each run takes over a second.
        for group in cases.chunks(4) {
            std::thread::scope(|scope| {
                for (request, formats, expected) in group {
                    scope.spawn(move || {
                        let spec = plain_spec(request, tools);
                        let picked = simulate(folder, &spec, "%(format_id)s", "Title", formats);
                        assert_eq!(picked, *expected, "{request:?}");
                    });
                }
            });
        }
    }

    #[test]
    fn real_yt_dlp_keeps_names_short_and_the_id() {
        let Some(tools) = real_tools() else { return };
        let folder = Folder::new("names");
        let request = video(Container::Mp4);
        let formats = serde_json::json!([{"format_id": "m", "ext": "mp4"}]);
        let custom = "%(title)s by %(id)s.%(ext)s";
        let broken = format!("cut {LONE_SURROGATE_MARK} end {}", "x".repeat(60));
        for title in [
            "長".repeat(250),
            "😀".repeat(250),
            "Word. ".repeat(60),
            broken,
        ] {
            for (template, end) in [(DEFAULT_FILENAME_TEMPLATE, " [abc].mp4"), (custom, ".mp4")] {
                let spec = DownloadSpec {
                    filename_template: template,
                    ..plain_spec(&request, &tools)
                };
                let path = simulate(&folder, &spec, "filename", &title, &formats);
                let name = path.rsplit('\\').next().unwrap();
                assert!(name.ends_with(end), "{name}");
                assert!((40..160).contains(&name.chars().count()), "{name}");
                assert!(name.encode_utf16().count() <= 255, "{name}");
            }
        }
    }

    /// Answers every request with the content of its path, until the test process ends.
    fn serve(files: Vec<(&'static str, &'static str, Vec<u8>)>) -> String {
        use std::io::{BufRead, BufReader, Write};
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let address = format!("http://{}", listener.local_addr().unwrap());
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                let Ok(mut stream) = stream else { continue };
                let mut lines = BufReader::new(&stream).lines().map_while(Result::ok);
                let request = lines.next().unwrap_or_default();
                let _ = lines.find(String::is_empty);
                let path = request.split(' ').nth(1).unwrap_or_default();
                let (status, kind, body) = files.iter().find(|(p, ..)| *p == path).map_or(
                    ("404 Not Found", "text/plain", &[][..]),
                    |(_, kind, body)| ("200 OK", *kind, &body[..]),
                );
                let _ = write!(
                    stream,
                    "HTTP/1.1 {status}\r\nContent-Type: {kind}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                    body.len()
                );
                if !request.starts_with("HEAD") {
                    let _ = stream.write_all(body);
                }
            }
        });
        address
    }

    /// From the analysis to the files: a page with two videos gives two items and each one
    /// downloads its own video, exactly where the queue expects it. The names of the folders
    /// contain everything that yt-dlp would expand or strip.
    #[tokio::test]
    async fn real_yt_dlp_downloads_one_file_per_item_in_the_expected_folder() {
        let Some(tools) = real_tools() else { return };
        let folder = Folder::new("items");
        let video_bytes = |fill: u8| vec![fill; 20_000];
        let page = "<html><head><title>Post</title></head><body>\
            <video src=\"/one.mp4\"></video><p>x</p><video src=\"/two.mp4\"></video></body></html>";
        let site = serve(vec![
            ("/post", "text/html", page.into()),
            ("/one.mp4", "video/mp4", video_bytes(1)),
            ("/two.mp4", "video/mp4", video_bytes(2)),
        ]);
        let analysis = crate::analyze::analyze(&format!("{site}/post"), &tools)
            .await
            .unwrap();
        let dv_core::AnalyzeResult::Playlist(list) = analysis.result else {
            panic!("expected a playlist");
        };
        assert_eq!(list.entries.len(), 2);

        let request = video(Container::Mp4);
        let output_dir = folder.0.join("100% $TEMP $$ %USERNAME%");
        let temp_dir = folder.0.join("job %TEMP%");
        let download = |url: &str, playlist: Option<&PlaylistRef>| {
            let stdout = run_yt_dlp(
                &DownloadSpec {
                    url,
                    output_dir: &output_dir,
                    temp_dir: &temp_dir,
                    playlist,
                    ..plain_spec(&request, &tools)
                },
                &[],
            );
            let files: Vec<PathBuf> = stdout
                .lines()
                .filter_map(|line| line.strip_prefix("DVFILE "))
                .map(PathBuf::from)
                .collect();
            assert_eq!(files.len(), 1, "{stdout}");
            files[0].clone()
        };
        for (entry, fill) in list.entries.iter().zip([1, 2]) {
            let playlist = PlaylistRef {
                title: "A$$AP 100%% %TEMP% $TEMP\u{a0}\u{3000}".to_owned(),
                index: entry.index,
                count: 2,
            };
            let file = download(&entry.url, Some(&playlist));
            assert_eq!(
                file.parent().unwrap(),
                output_dir.join(safe_dir_name(&playlist.title))
            );
            let name = file.file_name().unwrap().to_str().unwrap();
            assert!(
                name.starts_with(&format!("0{0} - Post ({0})", entry.index)),
                "{name}"
            );
            assert_eq!(std::fs::read(&file).unwrap(), video_bytes(fill));
        }
        // A plain video is not affected by `--playlist-items`.
        let file = download(&format!("{site}/two.mp4"), None);
        assert_eq!(file.parent().unwrap(), output_dir);
        assert_eq!(std::fs::read(&file).unwrap(), video_bytes(2));
        // Neither folder name was expanded into another one.
        let mut names: Vec<_> = std::fs::read_dir(&folder.0)
            .unwrap()
            .map(|e| e.unwrap().file_name().into_string().unwrap())
            .collect();
        names.sort();
        assert_eq!(names, ["100% $TEMP $$ %USERNAME%", "job %TEMP%"]);
    }
}
