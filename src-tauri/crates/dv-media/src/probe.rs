//! Verification of the downloaded file with `ffprobe`.

use std::collections::{HashMap, VecDeque};
use std::path::Path;
use std::time::Duration;

use dv_core::{Container, FormatRequest};
use dv_sidecar::process::{CommandSpec, ExitInfo, OutputLine, ProcessError, RunningProcess};
use serde::Deserialize;

/// Maximum time of a probe: past it, the process tree is killed.
pub const PROBE_TIMEOUT: Duration = Duration::from_secs(30);

/// stderr lines kept for the error message (the last ones).
const MAX_STDERR_LINES: usize = 20;

/// Errors of the `ffprobe` verification.
#[derive(Debug, thiserror::Error)]
pub enum ProbeError {
    #[error("cannot run ffprobe: {0}")]
    Process(#[from] ProcessError),
    /// `ffprobe` read the file and refused it: the last stderr line.
    #[error("invalid file: {0}")]
    Invalid(String),
    /// `ffprobe` ended without judging the file: crash, kill, or an error of the system.
    #[error("ffprobe did not complete the check: {0}")]
    Aborted(String),
    #[error("invalid ffprobe response: {0}")]
    Json(#[from] serde_json::Error),
    #[error("the file contains no audio or video streams")]
    NoStreams,
    /// `ffprobe` did not answer within the time limit.
    #[error("ffprobe did not answer within {} seconds", .0.as_secs())]
    Timeout(Duration),
}

/// Information about an audio or video stream.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StreamInfo {
    pub codec: String,
    pub width: Option<u32>,
    pub height: Option<u32>,
}

/// Summary of what `ffprobe` found in the file.
#[derive(Debug, Clone, PartialEq)]
pub struct ProbeReport {
    /// Format names (`"mov,mp4,m4a,..."` split on commas).
    pub format_names: Vec<String>,
    pub duration_s: Option<f64>,
    /// First video stream that is not a cover.
    pub video: Option<StreamInfo>,
    /// First audio stream.
    pub audio: Option<StreamInfo>,
    /// There is a video stream with `disposition.attached_pic == 1`.
    pub has_cover: bool,
    pub chapters: u32,
    /// The format has a `title` tag (key matched case-insensitively).
    pub has_title_tag: bool,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
struct RawProbe {
    streams: Vec<RawStream>,
    chapters: Vec<serde_json::Value>,
    format: RawFormat,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
struct RawStream {
    codec_name: Option<String>,
    codec_type: Option<String>,
    width: Option<u32>,
    height: Option<u32>,
    disposition: RawDisposition,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
struct RawDisposition {
    attached_pic: u8,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
struct RawFormat {
    format_name: Option<String>,
    duration: Option<String>,
    tags: HashMap<String, serde_json::Value>,
}

impl RawStream {
    fn info(&self) -> StreamInfo {
        StreamInfo {
            codec: self.codec_name.clone().unwrap_or_default(),
            width: self.width,
            height: self.height,
        }
    }

    fn is_cover(&self) -> bool {
        self.disposition.attached_pic == 1
    }
}

/// Parses the JSON output of `ffprobe -show_format -show_streams -show_chapters`.
pub fn parse_probe(json: &str) -> Result<ProbeReport, ProbeError> {
    let raw: RawProbe = serde_json::from_str(json)?;
    if raw.streams.is_empty() {
        return Err(ProbeError::NoStreams);
    }
    let of_type = |kind: &'static str| {
        raw.streams
            .iter()
            .filter(move |s| s.codec_type.as_deref() == Some(kind))
    };
    let video = of_type("video")
        .find(|s| !s.is_cover())
        .map(RawStream::info);
    let audio = of_type("audio").next().map(RawStream::info);
    let has_cover = of_type("video").any(RawStream::is_cover);
    Ok(ProbeReport {
        format_names: raw
            .format
            .format_name
            .as_deref()
            .unwrap_or_default()
            .split(',')
            .filter(|n| !n.is_empty())
            .map(str::to_owned)
            .collect(),
        duration_s: raw
            .format
            .duration
            .as_deref()
            .and_then(|d| d.trim().parse().ok()),
        video,
        audio,
        has_cover,
        chapters: u32::try_from(raw.chapters.len()).unwrap_or(u32::MAX),
        has_title_tag: raw
            .format
            .tags
            .keys()
            .any(|k| k.eq_ignore_ascii_case("title")),
    })
}

/// Runs `ffprobe` on `file` (30 s timeout) and parses its output.
pub async fn probe(ffprobe: &Path, file: &Path) -> Result<ProbeReport, ProbeError> {
    probe_with_timeout(ffprobe, file, PROBE_TIMEOUT).await
}

async fn probe_with_timeout(
    ffprobe: &Path,
    file: &Path,
    timeout: Duration,
) -> Result<ProbeReport, ProbeError> {
    let spec = CommandSpec::new(ffprobe)
        .args([
            "-v",
            "error",
            "-print_format",
            "json",
            "-show_format",
            "-show_streams",
            "-show_chapters",
        ])
        .arg(file)
        .timeout(timeout);
    let mut process = RunningProcess::spawn(spec).await?;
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
    let exit = process.wait().await?;
    if exit.timed_out {
        return Err(ProbeError::Timeout(timeout));
    }
    if !exit.success() {
        let last = stderr.iter().rev().find(|l| !l.trim().is_empty());
        return Err(failure(&exit, last.map(|l| l.trim())));
    }
    parse_probe(&stdout)
}

/// Endings of the ffprobe messages that report an error of the system. They come with the same
/// exit code as a damaged file.
const SYSTEM_ERRORS: &[&str] = &[
    "Cannot allocate memory",
    "Not enough space",
    "Permission denied",
    "Input/output error",
    "I/O error",
    "No such file or directory",
    "Too many open files",
    "Resource temporarily unavailable",
    "Device or resource busy",
    "Resource device",
];

/// The file is invalid only if ffprobe refused it: exit code 1 and a message. A crash, a kill or
/// an error of the system says nothing about the file.
fn failure(exit: &ExitInfo, message: Option<&str>) -> ProbeError {
    match message {
        Some(text)
            if exit.code == Some(1)
                && !exit.killed
                && !SYSTEM_ERRORS.iter().any(|error| text.ends_with(error)) =>
        {
            ProbeError::Invalid(text.to_owned())
        }
        _ => {
            let code = exit
                .code
                .map_or_else(|| "none".to_owned(), |code| format!("{code:#x}"));
            let message = message.unwrap_or("no message");
            ProbeError::Aborted(format!("exit code {code}, {message}"))
        }
    }
}

/// What the caller expects to find besides the streams.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Expectations {
    pub metadata: bool,
    pub thumbnail: bool,
    /// Enable only if the video has chapters.
    pub chapters: bool,
}

/// A defect of the file compared to what was requested.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Problem {
    MissingVideo,
    MissingAudio,
    /// Like [`Self::MissingAudio`] when the request did not name an audio track: the source may
    /// be silent (animated image, clip without sound) and the file is then complete.
    NoSound,
    UnexpectedVideo,
    WrongContainer {
        expected: Container,
        found: Vec<String>,
    },
    ZeroDuration,
    MissingCover,
    MissingMetadata,
    MissingChapters,
}

impl Problem {
    /// True if the file is unusable; false for warnings.
    pub fn is_blocking(&self) -> bool {
        !matches!(
            self,
            Self::NoSound | Self::MissingCover | Self::MissingMetadata | Self::MissingChapters
        )
    }

    /// User-facing description.
    pub fn message(&self) -> String {
        match self {
            Self::MissingVideo => "The file does not contain the video track.".to_owned(),
            Self::MissingAudio => "The file does not contain the audio track.".to_owned(),
            Self::NoSound => "The video has no sound.".to_owned(),
            Self::UnexpectedVideo => {
                "The file contains a video track, but only audio was requested.".to_owned()
            }
            Self::WrongContainer { expected, found } => format!(
                "The file container ({}) does not match the requested one ({}).",
                found.join(", "),
                container_name(*expected)
            ),
            Self::ZeroDuration => "The file has zero duration.".to_owned(),
            Self::MissingCover => "The cover art was not embedded in the file.".to_owned(),
            Self::MissingMetadata => "The metadata was not embedded in the file.".to_owned(),
            Self::MissingChapters => "The chapters were not embedded in the file.".to_owned(),
        }
    }
}

/// Container name for the user (not the yt-dlp argument).
fn container_name(container: Container) -> &'static str {
    match container {
        Container::Mp4 => "MP4",
        Container::Mkv => "MKV",
        Container::Webm => "WebM",
        Container::Mp3 => "MP3",
        Container::M4a => "M4A",
        Container::Opus => "Opus",
        Container::Ogg => "OGG",
        Container::Flac => "FLAC",
        Container::Wav => "WAV",
    }
}

fn container_matches(container: Container, names: &[String]) -> bool {
    let has = |wanted: &[&str]| names.iter().any(|n| wanted.contains(&n.as_str()));
    match container {
        Container::Mp4 | Container::M4a => has(&["mp4", "mov"]),
        Container::Mkv => has(&["matroska"]),
        Container::Webm => has(&["webm"]),
        Container::Mp3 => has(&["mp3"]),
        Container::Opus | Container::Ogg => has(&["ogg"]),
        Container::Flac => has(&["flac"]),
        Container::Wav => has(&["wav"]),
    }
}

/// Compares the file with the request; empty = all good.
pub fn verify(
    report: &ProbeReport,
    request: &FormatRequest,
    expect: &Expectations,
) -> Vec<Problem> {
    // Problem to report for a file without audio, if any.
    let (want_video, no_audio) = match request {
        FormatRequest::Video { .. } => (true, Some(Problem::NoSound)),
        FormatRequest::Audio { .. } => (false, Some(Problem::MissingAudio)),
        FormatRequest::Exact {
            video_format_id,
            audio_format_id,
            ..
        } => match (video_format_id, audio_format_id) {
            (video, Some(_)) => (video.is_some(), Some(Problem::MissingAudio)),
            (Some(_), None) => (true, None),
            // Downloaded like a `Video` without limits.
            (None, None) => (true, Some(Problem::NoSound)),
        },
    };
    // The same container that `format_args` asked yt-dlp for.
    let container = request.effective_container();
    let mut problems = Vec::new();
    if want_video && report.video.is_none() {
        problems.push(Problem::MissingVideo);
    }
    if report.audio.is_none() {
        problems.extend(no_audio);
    }
    if !want_video && report.video.is_some() {
        problems.push(Problem::UnexpectedVideo);
    }
    if !container_matches(container, &report.format_names) {
        problems.push(Problem::WrongContainer {
            expected: container,
            found: report.format_names.clone(),
        });
    }
    // No duration at all is not a defect: live recordings (WebM, MKV) do not declare it.
    if report.duration_s.is_some_and(|d| d <= 0.0) {
        problems.push(Problem::ZeroDuration);
    }
    if expect.thumbnail && !report.has_cover {
        problems.push(Problem::MissingCover);
    }
    if expect.metadata && !report.has_title_tag {
        problems.push(Problem::MissingMetadata);
    }
    if expect.chapters && report.chapters == 0 {
        problems.push(Problem::MissingChapters);
    }
    problems
}

#[cfg(test)]
mod tests {
    use super::*;
    use dv_core::CodecPreference;

    const DIR: &str = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../../tests/fixtures/ffprobe"
    );

    fn fixture(name: &str) -> String {
        std::fs::read_to_string(format!("{DIR}/{name}")).expect("fixture")
    }

    fn report(name: &str) -> ProbeReport {
        parse_probe(&fixture(name)).expect("parse")
    }

    fn video(container: Container) -> FormatRequest {
        FormatRequest::Video {
            max_height: None,
            max_fps: None,
            codec: CodecPreference::Any,
            hdr: false,
            container,
        }
    }

    fn audio(container: Container) -> FormatRequest {
        FormatRequest::Audio {
            container,
            bitrate_k: None,
        }
    }

    fn exact(v: Option<&str>, a: Option<&str>, container: Container) -> FormatRequest {
        FormatRequest::Exact {
            video_format_id: v.map(str::to_owned),
            audio_format_id: a.map(str::to_owned),
            container,
        }
    }

    const ALL: Expectations = Expectations {
        metadata: true,
        thumbnail: true,
        chapters: true,
    };
    const NONE: Expectations = Expectations {
        metadata: false,
        thumbnail: false,
        chapters: false,
    };

    #[test]
    fn parse_mp4() {
        let r = report("youtube_mp4.json");
        assert_eq!(r.format_names, ["mov", "mp4", "m4a", "3gp", "3g2", "mj2"]);
        assert_eq!(
            r.video,
            Some(StreamInfo {
                codec: "av1".into(),
                width: Some(320),
                height: Some(240)
            })
        );
        assert_eq!(r.audio.as_ref().map(|a| a.codec.as_str()), Some("opus"));
        assert!(r.has_cover);
        assert_eq!(r.chapters, 3);
        assert!(r.has_title_tag);
        assert!((r.duration_s.expect("duration") - 19.014).abs() < 1e-9);
    }

    #[test]
    fn parse_opus_cover() {
        let r = report("youtube_opus_cover.json");
        assert_eq!(r.format_names, ["ogg"]);
        assert!(r.video.is_none());
        assert_eq!(r.audio.as_ref().map(|a| a.codec.as_str()), Some("opus"));
        assert!(r.has_cover);
        assert_eq!(r.chapters, 0);
        assert!((r.duration_s.expect("duration") - 19.0205).abs() < 1e-9);
    }

    #[test]
    fn parse_webm() {
        let r = report("youtube_webm.json");
        assert_eq!(r.format_names, ["matroska", "webm"]);
        assert_eq!(r.video.as_ref().map(|v| v.codec.as_str()), Some("vp9"));
        assert_eq!(r.audio.as_ref().map(|a| a.codec.as_str()), Some("opus"));
        assert!(!r.has_cover);
        assert_eq!(r.chapters, 0);
        assert!((r.duration_s.expect("duration") - 19.021).abs() < 1e-9);
    }

    #[test]
    fn parse_invalid_has_no_streams() {
        assert!(matches!(
            parse_probe(&fixture("invalid.stdout.json")),
            Err(ProbeError::NoStreams)
        ));
        assert!(matches!(parse_probe("{"), Err(ProbeError::Json(_))));
    }

    #[test]
    fn title_tag_is_case_insensitive() {
        let json = r#"{"streams":[{"codec_type":"audio","codec_name":"mp3"}],"format":{"format_name":"mp3","tags":{"TITLE":"x"}}}"#;
        assert!(parse_probe(json).expect("parse").has_title_tag);
    }

    #[test]
    fn verify_valid_combinations() {
        assert!(verify(&report("youtube_mp4.json"), &video(Container::Mp4), &ALL).is_empty());
        let opus_expect = Expectations {
            metadata: false,
            ..ALL
        };
        assert!(
            verify(
                &report("youtube_opus_cover.json"),
                &audio(Container::Opus),
                &Expectations {
                    chapters: false,
                    ..opus_expect
                }
            )
            .is_empty()
        );
        assert!(verify(&report("youtube_webm.json"), &video(Container::Webm), &NONE).is_empty());
        let mut r = report("youtube_mp4.json");
        r.audio = None;
        assert!(verify(&r, &exact(Some("137"), None, Container::Mp4), &NONE).is_empty());
    }

    #[test]
    fn verify_each_problem() {
        let mp4 = report("youtube_mp4.json");
        let opus = report("youtube_opus_cover.json");
        let webm = report("youtube_webm.json");

        let mut no_video = mp4.clone();
        no_video.video = None;
        assert_eq!(
            verify(&no_video, &video(Container::Mp4), &NONE),
            [Problem::MissingVideo]
        );
        // A cover alone does not count as video.
        // (an audio container in a video request becomes MP4: the Ogg file does not match)
        assert_eq!(
            verify(&opus, &video(Container::Ogg), &NONE),
            [
                Problem::MissingVideo,
                Problem::WrongContainer {
                    expected: Container::Mp4,
                    found: opus.format_names.clone(),
                }
            ]
        );
        assert_eq!(
            verify(
                &no_video,
                &exact(Some("1"), Some("2"), Container::Mp4),
                &NONE
            ),
            [Problem::MissingVideo]
        );

        let mut no_audio = mp4.clone();
        no_audio.audio = None;
        assert_eq!(
            verify(
                &no_audio,
                &exact(Some("1"), Some("2"), Container::Mp4),
                &NONE
            ),
            [Problem::MissingAudio]
        );
        // Audio-only Exact: with no video in the file, only MissingAudio remains.
        let mut no_streams = no_audio.clone();
        no_streams.video = None;
        assert_eq!(
            verify(&no_streams, &exact(None, Some("1"), Container::Mp4), &NONE),
            [Problem::MissingAudio]
        );

        assert_eq!(
            verify(&mp4, &audio(Container::M4a), &NONE),
            [Problem::UnexpectedVideo]
        );

        assert_eq!(
            verify(&webm, &video(Container::Mp4), &NONE),
            [Problem::WrongContainer {
                expected: Container::Mp4,
                found: vec!["matroska".into(), "webm".into()]
            }]
        );
        assert!(verify(&webm, &video(Container::Mkv), &NONE).is_empty());

        let mut zero = mp4;
        zero.duration_s = Some(0.0);
        assert_eq!(
            verify(&zero, &video(Container::Mp4), &NONE),
            [Problem::ZeroDuration]
        );
        zero.duration_s = None;
        assert_eq!(verify(&zero, &video(Container::Mp4), &NONE), []);

        let got = verify(&webm, &video(Container::Webm), &ALL);
        assert_eq!(
            got,
            [
                Problem::MissingCover,
                Problem::MissingMetadata,
                Problem::MissingChapters
            ]
        );
        assert!(got.iter().all(|p| !p.is_blocking()));
    }

    /// The source may have no sound: retrying the download would never help.
    #[test]
    fn silent_video_is_valid_when_no_audio_track_was_chosen() {
        let mut silent = report("youtube_mp4.json");
        silent.audio = None;
        for request in [
            video(Container::Mp4),
            exact(None, None, Container::Mp4),
            exact(Some("1"), None, Container::Mp4),
        ] {
            let problems = verify(&silent, &request, &NONE);
            assert!(
                problems.iter().all(|p| !p.is_blocking()),
                "{request:?}: {problems:?}"
            );
        }
        for request in [
            audio(Container::M4a),
            exact(None, Some("2"), Container::M4a),
            exact(Some("1"), Some("2"), Container::Mp4),
        ] {
            let problems = verify(&silent, &request, &NONE);
            assert!(problems.contains(&Problem::MissingAudio), "{request:?}");
            assert!(Problem::MissingAudio.is_blocking());
        }
    }

    #[test]
    fn exact_audio_only_flags_unexpected_video() {
        let mp4 = report("youtube_mp4.json");
        assert_eq!(
            verify(&mp4, &exact(None, Some("140"), Container::M4a), &NONE),
            [Problem::UnexpectedVideo]
        );
    }

    #[test]
    fn verify_uses_the_effective_container() {
        let mp4 = report("youtube_mp4.json");
        // Video + audio with an audio container: yt-dlp produces MP4, not MP3.
        assert!(
            verify(
                &mp4,
                &exact(Some("137"), Some("140"), Container::Mp3),
                &NONE
            )
            .is_empty()
        );
        // Audio only with a video container: yt-dlp produces M4A (MP4 without video).
        let mut audio_only = mp4;
        audio_only.video = None;
        assert!(
            verify(
                &audio_only,
                &exact(None, Some("140"), Container::Mkv),
                &NONE
            )
            .is_empty()
        );
    }

    #[test]
    fn wrong_container_message_uses_user_name() {
        let msg = Problem::WrongContainer {
            expected: Container::Ogg,
            found: vec!["mp4".into()],
        }
        .message();
        assert!(msg.contains("(OGG)"), "{msg}");
        assert!(!msg.contains("vorbis"), "{msg}");
    }

    #[test]
    fn blocking_and_messages() {
        let blocking = [
            Problem::MissingVideo,
            Problem::MissingAudio,
            Problem::UnexpectedVideo,
            Problem::WrongContainer {
                expected: Container::Mp4,
                found: vec!["ogg".into()],
            },
            Problem::ZeroDuration,
        ];
        assert!(blocking.iter().all(Problem::is_blocking));
        assert!(blocking.iter().all(|p| !p.message().is_empty()));
        assert!(!Problem::NoSound.is_blocking());
        assert!(!Problem::NoSound.message().is_empty());
        assert!(!Problem::MissingCover.is_blocking());
        assert!(!Problem::MissingCover.message().is_empty());
        assert!(!Problem::MissingMetadata.message().is_empty());
        assert!(!Problem::MissingChapters.message().is_empty());
    }

    #[tokio::test]
    async fn probe_timeout_is_reported_as_timeout() {
        let bin = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../binaries/ffmpeg/ffprobe.exe");
        if !bin.exists() {
            return;
        }
        let file =
            std::env::temp_dir().join(format!("dv-media-timeout-{}.mp4", std::process::id()));
        std::fs::write(&file, b"x").expect("write");
        let result = probe_with_timeout(&bin, &file, Duration::from_millis(1)).await;
        let _ = std::fs::remove_file(&file);
        assert!(matches!(result, Err(ProbeError::Timeout(_))), "{result:?}");
    }

    #[tokio::test]
    async fn probe_invalid_file_with_real_binary() {
        let bin = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../binaries/ffmpeg/ffprobe.exe");
        if !bin.exists() {
            // Sidecars are not in git and may be missing: the test returns early.
            return;
        }
        let file =
            std::env::temp_dir().join(format!("dv-media-invalid-{}.mp4", std::process::id()));
        std::fs::write(&file, b"this is not a video").expect("write");
        let result = probe(&bin, &file).await;
        let _ = std::fs::remove_file(&file);
        assert!(matches!(result, Err(ProbeError::Invalid(_))), "{result:?}");
    }

    /// A batch file in place of ffprobe: `body` decides how it ends.
    #[cfg(windows)]
    async fn probe_with_fake(name: &str, body: &str) -> Result<ProbeReport, ProbeError> {
        let dir = std::env::temp_dir().join(format!("dv-media-{name}-{}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("folder");
        let fake = dir.join("ffprobe.cmd");
        std::fs::write(&fake, format!("@echo off\r\n{body}\r\n")).expect("fake");
        let result = probe(&fake, Path::new("video.mp4")).await;
        let _ = std::fs::remove_dir_all(&dir);
        result
    }

    /// Only a file that ffprobe has read and refused is invalid.
    #[cfg(windows)]
    #[tokio::test]
    async fn ffprobe_that_dies_says_nothing_about_the_file() {
        const KILL_PARENT: &str = "powershell -NoProfile -NonInteractive -Command \"Stop-Process \
            -Force -Id (Get-CimInstance Win32_Process -Filter ('ProcessId=' + $PID)).ParentProcessId\"";
        for (name, body, code) in [
            (
                "crash",
                ">&2 echo header damaged\r\nexit -1073741819",
                "0xc0000005",
            ),
            ("silent", "exit 1", "0x1"),
            ("other-code", ">&2 echo header damaged\r\nexit 3", "0x3"),
            ("killed", KILL_PARENT, "0xffffffff"),
        ] {
            let result = probe_with_fake(name, body).await;
            assert!(
                matches!(&result, Err(ProbeError::Aborted(text)) if text.contains(code)),
                "{name}: {result:?}"
            );
        }
        let refused = probe_with_fake("refused", ">&2 echo moov atom not found\r\nexit 1").await;
        assert!(
            matches!(&refused, Err(ProbeError::Invalid(text)) if text.contains("moov atom")),
            "{refused:?}"
        );
    }

    /// The system refused, not the file: exit code 1 with a message all the same.
    #[cfg(windows)]
    #[tokio::test]
    async fn system_error_is_not_an_invalid_file() {
        for text in ["Cannot allocate memory", "Permission denied"] {
            let body = format!(">&2 echo video.mp4: {text}\r\nexit 1");
            let result = probe_with_fake("system", &body).await;
            assert!(
                matches!(result, Err(ProbeError::Aborted(_))),
                "{text}: {result:?}"
            );
        }
    }
}
