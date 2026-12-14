//! Full command line of a download.
//!
//! Pure function: no process is started here (the scheduler does that).

use std::ffi::OsString;
use std::path::Path;

use dv_core::{
    Container, FormatRequest, PlaylistRef, SubtitleMode, SubtitleRequest, UserError,
    playlist_index_prefix, safe_dir_name,
};
use thiserror::Error;

use crate::analyze::{AnalyzeTools, validate_url};
use crate::format::{FormatError, format_args};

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
    /// E.g. `"%(title)s [%(id)s].%(ext)s"`.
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

/// Final container of the file.
fn target_container(request: &FormatRequest) -> Container {
    match request {
        FormatRequest::Video { container, .. }
        | FormatRequest::Audio { container, .. }
        | FormatRequest::Exact { container, .. } => *container,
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
/// - `--embed-chapters` is omitted for `Wav` (no chapter support).
///
/// Subtitles (only with at least one language): `--write-subs`, `--write-auto-subs` if `automatic`,
/// `--sub-langs`, `--convert-subs srt` and `--embed-subs` only in `Embed` mode with a video
/// container. They add `-i` (`--ignore-errors`): without it, a subtitle that answers
/// HTTP 429 (typical of translated automatic subtitles) fails the whole download; with `-i`
/// yt-dlp prints a warning, downloads the video and embeds the available subtitles (verified
/// with yt-dlp 2026.10.26, exit code 0).
///
/// Playlist: `-P` points to the subfolder and `-o` prefixes the index to the file name template.
///
/// # Errors
/// Invalid URL, invalid `format_id` or invalid language code.
pub fn download_args(spec: &DownloadSpec) -> Result<Vec<OsString>, DownloadArgsError> {
    let url = validate_url(spec.url).map_err(DownloadArgsError::InvalidUrl)?;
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
        "after_move:DVFILE %(filepath)s",
        "--continue",
        "--retries",
        "10",
        "--fragment-retries",
        "10",
        "--concurrent-fragments",
        "4",
        "--no-playlist",
        "-P",
    ]
    .into_iter()
    .map(OsString::from)
    .collect();
    match spec.playlist {
        Some(playlist) => args.push(
            spec.output_dir
                .join(safe_dir_name(&playlist.title))
                .into_os_string(),
        ),
        None => args.push(spec.output_dir.into()),
    }
    args.push("-P".into());
    let mut temp = OsString::from("temp:");
    temp.push(spec.temp_dir);
    args.push(temp);
    args.push("-o".into());
    match spec.playlist {
        Some(playlist) => args.push(
            format!(
                "{} - {}",
                playlist_index_prefix(playlist),
                spec.filename_template
            )
            .into(),
        ),
        None => args.push(spec.filename_template.into()),
    }
    args.extend(format.into_iter().map(OsString::from));

    push_tools_and_network(&mut args, spec);

    let container = target_container(spec.request);
    if spec.embed_metadata {
        args.push("--embed-metadata".into());
    }
    if spec.embed_thumbnail && !matches!(container, Container::Wav | Container::Webm) {
        args.push("--embed-thumbnail".into());
    }
    if spec.embed_chapters && container != Container::Wav {
        args.push("--embed-chapters".into());
    }
    if let Some(subs) = subtitles {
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
        args.push("--convert-subs".into());
        args.push("srt".into());
        if subs.mode == SubtitleMode::Embed && !container.is_audio_only() {
            args.push("--embed-subs".into());
        }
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
            filename_template: "%(title)s [%(id)s].%(ext)s",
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
        assert!(joined.contains(r"-P C:\out -P temp:C:\tmp -o %(title)s [%(id)s].%(ext)s -f "));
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
        }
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
        const OPTIONAL: [&str; 5] = [
            "-i",
            "--write-subs",
            "--write-auto-subs",
            "--convert-subs",
            "--embed-subs",
        ];
        const FILE: [&str; 3] = ["-i", "--write-subs", "--convert-subs"];
        // (request, subtitles, expected options among OPTIONAL, value of --sub-langs)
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
                [&FILE[..], &["--embed-subs"]].concat(),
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
                    assert_eq!(args[pos(&args, "--convert-subs") + 1], "srt");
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
                format!("{prefix} - %(title)s [%(id)s].%(ext)s")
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
}
