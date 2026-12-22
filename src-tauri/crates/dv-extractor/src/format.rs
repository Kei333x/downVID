//! Translation of `dv_core::FormatRequest` into yt-dlp arguments.
//!
//! Pure function: returns only the **format selection and conversion** arguments
//! (`-f`, `-S`, `--merge-output-format`, `--remux-video`, `-x`, `--audio-format`,
//! `--audio-quality`). URL, output, cookies and sidecars are added elsewhere.
//!
//! Basic choices, valid for all variants:
//! - every video `-f` ends with the `bv*+ba/b` fallback, so limits that are too tight never
//!   produce "Requested format is not available";
//! - preferences (codec, HDR/SDR, container) travel in `-S`, which yt-dlp **prepends**
//!   to its own default ordering: they are preferences, not filters, and cannot
//!   empty the selection;
//! - the argument order is fixed, to make tests deterministic.

use dv_core::{CodecPreference, Container, FormatRequest};
use thiserror::Error;

/// Translation errors of a `FormatRequest`.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum FormatError {
    /// A `format_id` of `FormatRequest::Exact` is empty or contains a character that has a
    /// meaning in the `-f` expression (`/`, `+`, `[`, spaces…).
    #[error("invalid format_id: {0:?}")]
    InvalidFormatId(String),
}

/// Final fallback of every video selection: best video + best audio, otherwise the
/// best already-merged format. It can always be satisfied when the content is downloadable.
const VIDEO_FALLBACK: &str = "bv*+ba/b";

/// Translates a `FormatRequest` into the selection/conversion arguments for yt-dlp.
///
/// Argument order (deterministic):
/// 1. `-f <selector>`
/// 2. `-S <sort>` (only if there is at least one preference)
/// 3. video: `--merge-output-format <c>` and `--remux-video <c>`;
///    audio: `-x`, `--audio-format <c>` and, where it makes sense, `--audio-quality <q>`.
///
/// # Container and codec
/// `WebM` with an H.264/AAC stream fails in ffmpeg (merge or remux). The behaviour here does
/// not change: it must be avoided upstream, the UI must not offer `WebM` with `Avc` and, for
/// `Exact`, the container compatible with the chosen streams is decided upstream.
///
/// # Errors
/// `FormatError::InvalidFormatId` if an `Exact` id is not valid.
pub fn format_args(req: &FormatRequest) -> Result<Vec<String>, FormatError> {
    // Container consistent with the streams: the same one that `dv-media::verify` expects.
    let effective = req.effective_container();
    match req {
        FormatRequest::Video {
            max_height,
            max_fps,
            codec,
            hdr,
            ..
        } => Ok(video_args(*max_height, *max_fps, *codec, *hdr, effective)),
        FormatRequest::Audio { bitrate_k, .. } => Ok(audio_args(effective, *bitrate_k)),
        FormatRequest::Exact {
            video_format_id,
            audio_format_id,
            ..
        } => exact_args(
            video_format_id.as_deref(),
            audio_format_id.as_deref(),
            effective,
        ),
    }
}

/// Arguments for a `Video` request.
fn video_args(
    max_height: Option<u32>,
    max_fps: Option<u32>,
    codec: CodecPreference,
    hdr: bool,
    container: Container,
) -> Vec<String> {
    let mut args = vec![
        "-f".to_owned(),
        video_selector(max_height, max_fps, container),
    ];
    let sort = video_sort(max_height, max_fps, codec, hdr, container);
    if !sort.is_empty() {
        args.push("-S".to_owned());
        args.push(sort.join(","));
    }
    args.extend(video_container_args(container));
    args
}

/// `-f` selector for a video with optional limits, from the strictest alternative to the general
/// fallback (`bv*+ba/b`); each one is `bv*<filters>+ba/b<filters>`.
///
/// The height limit means the **shorter side** (a vertical 1080x1920 video is "1080p"). yt-dlp
/// filters cannot compare the shorter side, so there are two alternatives:
/// `[aspect_ratio<=1][width<=?H]`, which only matches vertical formats of known size, then
/// `[height<=?H]` for everything else. `-S res:H` (see [`video_sort`]) is not enough on its own:
/// yt-dlp puts the preference of the extractor before the user's order, so an "original" 4K file
/// marked as preferred would win over the 1080p one.
///
/// The `<=?` operators (instead of `<=`) also accept formats for which yt-dlp does not know
/// the value: many sites do not expose `fps`, and a strict filter would exclude them all,
/// triggering the final fallback with no limits (the opposite of what the user wants).
///
/// With the MP4 container the streams it cannot hold are excluded first ([`MP4_COMPATIBLE`]).
/// The order is: compatible within the limits, compatible beyond the limits, then the general
/// fallback.
fn video_selector(max_height: Option<u32>, max_fps: Option<u32>, container: Container) -> String {
    let fps = max_fps.map_or_else(String::new, |f| format!("[fps<=?{f}]"));
    let mut limits = match max_height {
        Some(h) => vec![
            format!("[aspect_ratio<=1][width<=?{h}]{fps}"),
            format!("[height<=?{h}]{fps}"),
        ],
        None if fps.is_empty() => Vec::new(),
        None => vec![fps],
    };
    let compatible = if container == Container::Mp4 {
        limits.push(String::new());
        MP4_COMPATIBLE
    } else {
        ""
    };
    let mut alternatives: Vec<String> = limits
        .iter()
        .map(|limit| format!("bv*{limit}{compatible}+ba/b{limit}{compatible}"))
        .collect();
    alternatives.push(VIDEO_FALLBACK.to_owned());
    alternatives.join("/")
}

/// Filter of the streams that the MP4 container can hold: for the others ffmpeg answers "codec not
/// currently supported in container" and the download fails (verified with the bundled ffmpeg).
///
/// `ogv` files (Theora) are excluded by extension too, because some sites do not declare the
/// codec. A real case found by the regression runs: Internet Archive offers a 240p mp4 and a 360p
/// ogv, both with an unknown `vcodec`.
const MP4_COMPATIBLE: &str = "[ext!=ogv][vcodec!~=?'^(vp0?8|theora|h263|flv|wmv|msmpeg4)']";

/// `-S` fields for a video, in decreasing priority order.
///
/// **Resolution dominates**: codec and HDR/SDR are preferences at equal resolution and fps, not
/// filters. yt-dlp puts the `-S` fields before its own default ordering, so
/// `res` and `fps` must be the first two fields: if `acodec` came before them, with `bv*+ba/b`
/// the combined format 18 (360p) would win, because video-only streams have `acodec=none`.
/// Examples: "Avc with no limit" gives the highest resolution, and AVC only if it exists at that
/// resolution; the 1080p + Avc preset gives `299+140` on `YouTube`.
///
/// - `res` (the shorter side) / `res:H` and `fps` / `fps:F`, always first and in this order. With
///   the limit,
///   in the fallback branch (no format within the limits) they pick the format closest
///   to the limit, instead of the absolute best; without a limit (bare field) they sort by the
///   highest value.
/// - `hdr:12` if the user wants HDR (up to HDR12, Dolby Vision last: it is the least
///   supported by players); otherwise `hdr:sdr`. Sorting is used instead of the filter
///   `[dynamic_range=SDR]`, because a filter excludes formats and, with HDR-only content,
///   would trigger the fallback with no limits; a preference instead picks SDR at equal
///   resolution and fps when it exists and otherwise the best HDR, keeping all the other
///   constraints.
/// - `vcodec:<family>`: `avc`, `vp9` or `av01`, with the yt-dlp "limit" syntax (codecs
///   "above" the limit are put last).
/// - `lang` before the audio codec: the original language matters more than the codec, and a
///   dubbed AAC track must not win over the original in Opus.
/// - `acodec:aac` for MP4 and `acodec:opus` for `WebM`: avoids Opus audio inside MP4 (poorly
///   supported) and AAC inside `WebM` (not allowed). `aac` is used and not `m4a` because in the
///   yt-dlp sort list `aac` precedes `mp?4a?`: a limit at `aac` keeps both `aac`
///   and `mp4a.40.2` (`YouTube`) preferred and pushes only Opus/Vorbis/FLAC to the end, while a limit at
///   `m4a` would also penalize `aac`.
fn video_sort(
    max_height: Option<u32>,
    max_fps: Option<u32>,
    codec: CodecPreference,
    hdr: bool,
    container: Container,
) -> Vec<String> {
    let mut sort = vec![
        max_height.map_or_else(|| "res".to_owned(), |h| format!("res:{h}")),
        max_fps.map_or_else(|| "fps".to_owned(), |f| format!("fps:{f}")),
    ];
    sort.push(if hdr { "hdr:12" } else { "hdr:sdr" }.to_owned());
    match codec {
        CodecPreference::Any => {}
        CodecPreference::Avc => sort.push("vcodec:avc".to_owned()),
        CodecPreference::Vp9 => sort.push("vcodec:vp9".to_owned()),
        CodecPreference::Av1 => sort.push("vcodec:av01".to_owned()),
    }
    match container {
        Container::Mp4 => sort.extend(["lang".to_owned(), "acodec:aac".to_owned()]),
        Container::Webm => sort.extend(["lang".to_owned(), "acodec:opus".to_owned()]),
        _ => {}
    }
    sort
}

/// Container arguments for a video result.
///
/// `--merge-output-format` only acts when yt-dlp merges two streams; if the selection falls
/// on an already-merged format (the `/b` branch), the file would keep the original extension.
/// `--remux-video` with the same container covers that case and is a no-op when the extension
/// already matches.
fn video_container_args(container: Container) -> Vec<String> {
    let name = container.as_ytdlp().to_owned();
    vec![
        "--merge-output-format".to_owned(),
        name.clone(),
        "--remux-video".to_owned(),
        name,
    ]
}

/// Arguments for an `Audio` request: `-f ba/b` plus extraction into the given container.
fn audio_args(container: Container, bitrate_k: Option<u32>) -> Vec<String> {
    let mut args = vec!["-f".to_owned(), "ba/b".to_owned()];
    if let Some(sort) = audio_sort(container) {
        args.push("-S".to_owned());
        args.push(sort.to_owned());
    }
    args.extend(audio_extract_args(container, bitrate_k));
    args
}

/// Audio source preference based on the target container.
///
/// When the source codec matches the target one, yt-dlp copies the stream without
/// re-encoding it: for M4A AAC is preferred and for Opus Opus is preferred, after the original
/// language (`lang`, which is also the first field of the yt-dlp default order). For the other
/// containers (MP3, OGG, FLAC, WAV) re-encoding is unavoidable anyway and the default
/// ordering is left, which favours the best-quality source.
fn audio_sort(container: Container) -> Option<&'static str> {
    match container {
        Container::M4a => Some("lang,acodec:aac"),
        Container::Opus => Some("lang,acodec:opus"),
        _ => None,
    }
}

/// `-x --audio-format <c> [--audio-quality <q>]`.
///
/// `--audio-quality` only makes sense for lossy formats: `NK` if the user asked for a
/// bitrate, otherwise `0` (the best quality of the yt-dlp scale). For FLAC and WAV it is
/// omitted altogether, and any `bitrate_k` is ignored.
///
/// `--audio-quality` has no effect when yt-dlp copies the stream without re-encoding (for
/// example M4a + AAC on `YouTube`: format 140 is copied as is).
fn audio_extract_args(container: Container, bitrate_k: Option<u32>) -> Vec<String> {
    let mut args = vec![
        "-x".to_owned(),
        "--audio-format".to_owned(),
        container.as_ytdlp().to_owned(),
    ];
    if is_lossy(container) {
        args.push("--audio-quality".to_owned());
        args.push(bitrate_k.map_or_else(|| "0".to_owned(), |k| format!("{k}K")));
    }
    args
}

/// Arguments for an `Exact` request.
///
/// - both ids: `-f <v>+<a>`;
/// - video only: `-f <v>+ba/<v>` (if `<v>` already contains audio, yt-dlp does not refuse the merge:
///   it silently drops the second audio stream and keeps the one from `<v>`);
/// - audio only: `-f <a>`, plus extraction into the requested audio container;
/// - no id: like `Video` with no limits (`Any`, HDR allowed, like the yt-dlp default).
///
/// An audio container with a video id is treated as MP4; a video container with only an
/// audio id is treated as M4A (same rules as `Video` and `Audio`).
fn exact_args(
    video_format_id: Option<&str>,
    audio_format_id: Option<&str>,
    container: Container,
) -> Result<Vec<String>, FormatError> {
    if let Some(id) = video_format_id {
        validate_format_id(id)?;
    }
    if let Some(id) = audio_format_id {
        validate_format_id(id)?;
    }
    Ok(match (video_format_id, audio_format_id) {
        (Some(v), Some(a)) => {
            let mut args = vec!["-f".to_owned(), format!("{v}+{a}")];
            args.extend(video_container_args(container));
            args
        }
        (Some(v), None) => {
            let mut args = vec!["-f".to_owned(), format!("{v}+ba/{v}")];
            args.extend(video_container_args(container));
            args
        }
        (None, Some(a)) => {
            let mut args = vec!["-f".to_owned(), a.to_owned()];
            args.extend(audio_extract_args(container, None));
            args
        }
        (None, None) => video_args(None, None, CodecPreference::Any, true, container),
    })
}

/// Lossy audio formats, for which `--audio-quality` has an effect.
fn is_lossy(container: Container) -> bool {
    matches!(
        container,
        Container::Mp3 | Container::M4a | Container::Opus | Container::Ogg
    )
}

/// An id is not empty and does not contain the characters that yt-dlp's `-f` parser treats as
/// syntax (it reads the expression with Python's tokenizer, hence `#` and the quotes). Everything
/// else (verified with the bundled yt-dlp) is allowed: ids include names of HLS tracks, like
/// `hls-audio-Español` or `audio:it=1`. The id is the value of `-f`, so it cannot become an option.
fn validate_format_id(id: &str) -> Result<(), FormatError> {
    let valid = !id.is_empty()
        && !id
            .chars()
            .any(|c| c.is_whitespace() || c.is_control() || ",/+[]()#'\"\\".contains(c));
    if valid {
        Ok(())
    } else {
        Err(FormatError::InvalidFormatId(id.to_owned()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Case {
        name: &'static str,
        req: FormatRequest,
        expected: &'static [&'static str],
    }

    fn video(
        max_height: Option<u32>,
        max_fps: Option<u32>,
        codec: CodecPreference,
        hdr: bool,
        container: Container,
    ) -> FormatRequest {
        FormatRequest::Video {
            max_height,
            max_fps,
            codec,
            hdr,
            container,
        }
    }

    fn audio(container: Container, bitrate_k: Option<u32>) -> FormatRequest {
        FormatRequest::Audio {
            container,
            bitrate_k,
        }
    }

    fn exact(video: Option<&str>, audio: Option<&str>, container: Container) -> FormatRequest {
        FormatRequest::Exact {
            video_format_id: video.map(str::to_owned),
            audio_format_id: audio.map(str::to_owned),
            container,
        }
    }

    /// `[mp4]` in the expected values stands for [`MP4_COMPATIBLE`].
    fn expand(expected: &[&str]) -> Vec<String> {
        expected
            .iter()
            .map(|arg| arg.replace("[mp4]", MP4_COMPATIBLE))
            .collect()
    }

    #[expect(
        clippy::too_many_lines,
        reason = "table of cases, one case per variant"
    )]
    fn cases() -> Vec<Case> {
        vec![
            // --- Video: main presets ---
            Case {
                name: "best video, mkv, hdr allowed",
                req: video(None, None, CodecPreference::Any, true, Container::Mkv),
                expected: &[
                    "-f",
                    "bv*+ba/b",
                    "-S",
                    "res,fps,hdr:12",
                    "--merge-output-format",
                    "mkv",
                    "--remux-video",
                    "mkv",
                ],
            },
            Case {
                name: "best video, mp4, sdr",
                req: video(None, None, CodecPreference::Any, false, Container::Mp4),
                expected: &[
                    "-f",
                    "bv*[mp4]+ba/b[mp4]/bv*+ba/b",
                    "-S",
                    "res,fps,hdr:sdr,lang,acodec:aac",
                    "--merge-output-format",
                    "mp4",
                    "--remux-video",
                    "mp4",
                ],
            },
            Case {
                name: "compatible 1080p (avc, mp4, sdr)",
                req: video(
                    Some(1080),
                    None,
                    CodecPreference::Avc,
                    false,
                    Container::Mp4,
                ),
                expected: &[
                    "-f",
                    "bv*[aspect_ratio<=1][width<=?1080][mp4]+ba/b[aspect_ratio<=1][width<=?1080][mp4]/bv*[height<=?1080][mp4]+ba/b[height<=?1080][mp4]/bv*[mp4]+ba/b[mp4]/bv*+ba/b",
                    "-S",
                    "res:1080,fps,hdr:sdr,vcodec:avc,lang,acodec:aac",
                    "--merge-output-format",
                    "mp4",
                    "--remux-video",
                    "mp4",
                ],
            },
            Case {
                name: "4K hdr, any, mkv",
                req: video(Some(2160), None, CodecPreference::Any, true, Container::Mkv),
                expected: &[
                    "-f",
                    "bv*[aspect_ratio<=1][width<=?2160]+ba/b[aspect_ratio<=1][width<=?2160]/bv*[height<=?2160]+ba/b[height<=?2160]/bv*+ba/b",
                    "-S",
                    "res:2160,fps,hdr:12",
                    "--merge-output-format",
                    "mkv",
                    "--remux-video",
                    "mkv",
                ],
            },
            Case {
                name: "4K 60fps hdr av1 mkv",
                req: video(
                    Some(2160),
                    Some(60),
                    CodecPreference::Av1,
                    true,
                    Container::Mkv,
                ),
                expected: &[
                    "-f",
                    "bv*[aspect_ratio<=1][width<=?2160][fps<=?60]+ba/b[aspect_ratio<=1][width<=?2160][fps<=?60]/bv*[height<=?2160][fps<=?60]+ba/b[height<=?2160][fps<=?60]/bv*+ba/b",
                    "-S",
                    "res:2160,fps:60,hdr:12,vcodec:av01",
                    "--merge-output-format",
                    "mkv",
                    "--remux-video",
                    "mkv",
                ],
            },
            Case {
                name: "720p 30fps any sdr mp4",
                req: video(
                    Some(720),
                    Some(30),
                    CodecPreference::Any,
                    false,
                    Container::Mp4,
                ),
                expected: &[
                    "-f",
                    "bv*[aspect_ratio<=1][width<=?720][fps<=?30][mp4]+ba/b[aspect_ratio<=1][width<=?720][fps<=?30][mp4]/bv*[height<=?720][fps<=?30][mp4]+ba/b[height<=?720][fps<=?30][mp4]/bv*[mp4]+ba/b[mp4]/bv*+ba/b",
                    "-S",
                    "res:720,fps:30,hdr:sdr,lang,acodec:aac",
                    "--merge-output-format",
                    "mp4",
                    "--remux-video",
                    "mp4",
                ],
            },
            Case {
                name: "fps limit only",
                req: video(None, Some(30), CodecPreference::Any, false, Container::Mkv),
                expected: &[
                    "-f",
                    "bv*[fps<=?30]+ba/b[fps<=?30]/bv*+ba/b",
                    "-S",
                    "res,fps:30,hdr:sdr",
                    "--merge-output-format",
                    "mkv",
                    "--remux-video",
                    "mkv",
                ],
            },
            Case {
                name: "480p sdr webm vp9",
                req: video(
                    Some(480),
                    None,
                    CodecPreference::Vp9,
                    false,
                    Container::Webm,
                ),
                expected: &[
                    "-f",
                    "bv*[aspect_ratio<=1][width<=?480]+ba/b[aspect_ratio<=1][width<=?480]/bv*[height<=?480]+ba/b[height<=?480]/bv*+ba/b",
                    "-S",
                    "res:480,fps,hdr:sdr,vcodec:vp9,lang,acodec:opus",
                    "--merge-output-format",
                    "webm",
                    "--remux-video",
                    "webm",
                ],
            },
            Case {
                name: "webm any hdr no limits",
                req: video(None, None, CodecPreference::Any, true, Container::Webm),
                expected: &[
                    "-f",
                    "bv*+ba/b",
                    "-S",
                    "res,fps,hdr:12,lang,acodec:opus",
                    "--merge-output-format",
                    "webm",
                    "--remux-video",
                    "webm",
                ],
            },
            Case {
                name: "mkv avc hdr: the codec is a preference, not a filter",
                req: video(
                    Some(1440),
                    Some(60),
                    CodecPreference::Avc,
                    true,
                    Container::Mkv,
                ),
                expected: &[
                    "-f",
                    "bv*[aspect_ratio<=1][width<=?1440][fps<=?60]+ba/b[aspect_ratio<=1][width<=?1440][fps<=?60]/bv*[height<=?1440][fps<=?60]+ba/b[height<=?1440][fps<=?60]/bv*+ba/b",
                    "-S",
                    "res:1440,fps:60,hdr:12,vcodec:avc",
                    "--merge-output-format",
                    "mkv",
                    "--remux-video",
                    "mkv",
                ],
            },
            Case {
                name: "mp4 vp9: non-native codec but allowed, aac audio",
                req: video(None, None, CodecPreference::Vp9, false, Container::Mp4),
                expected: &[
                    "-f",
                    "bv*[mp4]+ba/b[mp4]/bv*+ba/b",
                    "-S",
                    "res,fps,hdr:sdr,vcodec:vp9,lang,acodec:aac",
                    "--merge-output-format",
                    "mp4",
                    "--remux-video",
                    "mp4",
                ],
            },
            Case {
                name: "mp4 av1 hdr 8K",
                req: video(Some(4320), None, CodecPreference::Av1, true, Container::Mp4),
                expected: &[
                    "-f",
                    "bv*[aspect_ratio<=1][width<=?4320][mp4]+ba/b[aspect_ratio<=1][width<=?4320][mp4]/bv*[height<=?4320][mp4]+ba/b[height<=?4320][mp4]/bv*[mp4]+ba/b[mp4]/bv*+ba/b",
                    "-S",
                    "res:4320,fps,hdr:12,vcodec:av01,lang,acodec:aac",
                    "--merge-output-format",
                    "mp4",
                    "--remux-video",
                    "mp4",
                ],
            },
            Case {
                name: "video with audio container (mp3) -> mp4",
                req: video(
                    Some(1080),
                    None,
                    CodecPreference::Any,
                    false,
                    Container::Mp3,
                ),
                expected: &[
                    "-f",
                    "bv*[aspect_ratio<=1][width<=?1080][mp4]+ba/b[aspect_ratio<=1][width<=?1080][mp4]/bv*[height<=?1080][mp4]+ba/b[height<=?1080][mp4]/bv*[mp4]+ba/b[mp4]/bv*+ba/b",
                    "-S",
                    "res:1080,fps,hdr:sdr,lang,acodec:aac",
                    "--merge-output-format",
                    "mp4",
                    "--remux-video",
                    "mp4",
                ],
            },
            Case {
                name: "video with audio container (flac) -> mp4",
                req: video(None, None, CodecPreference::Avc, true, Container::Flac),
                expected: &[
                    "-f",
                    "bv*[mp4]+ba/b[mp4]/bv*+ba/b",
                    "-S",
                    "res,fps,hdr:12,vcodec:avc,lang,acodec:aac",
                    "--merge-output-format",
                    "mp4",
                    "--remux-video",
                    "mp4",
                ],
            },
            // --- Audio ---
            Case {
                name: "mp3 320",
                req: audio(Container::Mp3, Some(320)),
                expected: &[
                    "-f",
                    "ba/b",
                    "-x",
                    "--audio-format",
                    "mp3",
                    "--audio-quality",
                    "320K",
                ],
            },
            Case {
                name: "mp3 migliore",
                req: audio(Container::Mp3, None),
                expected: &[
                    "-f",
                    "ba/b",
                    "-x",
                    "--audio-format",
                    "mp3",
                    "--audio-quality",
                    "0",
                ],
            },
            Case {
                name: "m4a 128: prefers aac source",
                req: audio(Container::M4a, Some(128)),
                expected: &[
                    "-f",
                    "ba/b",
                    "-S",
                    "lang,acodec:aac",
                    "-x",
                    "--audio-format",
                    "m4a",
                    "--audio-quality",
                    "128K",
                ],
            },
            Case {
                name: "m4a best",
                req: audio(Container::M4a, None),
                expected: &[
                    "-f",
                    "ba/b",
                    "-S",
                    "lang,acodec:aac",
                    "-x",
                    "--audio-format",
                    "m4a",
                    "--audio-quality",
                    "0",
                ],
            },
            Case {
                name: "opus 160: prefers opus source",
                req: audio(Container::Opus, Some(160)),
                expected: &[
                    "-f",
                    "ba/b",
                    "-S",
                    "lang,acodec:opus",
                    "-x",
                    "--audio-format",
                    "opus",
                    "--audio-quality",
                    "160K",
                ],
            },
            Case {
                name: "ogg (vorbis) 192",
                req: audio(Container::Ogg, Some(192)),
                expected: &[
                    "-f",
                    "ba/b",
                    "-x",
                    "--audio-format",
                    "vorbis",
                    "--audio-quality",
                    "192K",
                ],
            },
            Case {
                name: "ogg best",
                req: audio(Container::Ogg, None),
                expected: &[
                    "-f",
                    "ba/b",
                    "-x",
                    "--audio-format",
                    "vorbis",
                    "--audio-quality",
                    "0",
                ],
            },
            Case {
                name: "flac: bitrate ignored",
                req: audio(Container::Flac, Some(320)),
                expected: &["-f", "ba/b", "-x", "--audio-format", "flac"],
            },
            Case {
                name: "flac without bitrate",
                req: audio(Container::Flac, None),
                expected: &["-f", "ba/b", "-x", "--audio-format", "flac"],
            },
            Case {
                name: "wav: bitrate ignored",
                req: audio(Container::Wav, Some(128)),
                expected: &["-f", "ba/b", "-x", "--audio-format", "wav"],
            },
            Case {
                name: "audio with video container (mp4) -> m4a",
                req: audio(Container::Mp4, Some(256)),
                expected: &[
                    "-f",
                    "ba/b",
                    "-S",
                    "lang,acodec:aac",
                    "-x",
                    "--audio-format",
                    "m4a",
                    "--audio-quality",
                    "256K",
                ],
            },
            Case {
                name: "audio with video container (webm) -> m4a best",
                req: audio(Container::Webm, None),
                expected: &[
                    "-f",
                    "ba/b",
                    "-S",
                    "lang,acodec:aac",
                    "-x",
                    "--audio-format",
                    "m4a",
                    "--audio-quality",
                    "0",
                ],
            },
            // --- Exact ---
            Case {
                name: "exact video+audio mp4",
                req: exact(Some("137"), Some("140"), Container::Mp4),
                expected: &[
                    "-f",
                    "137+140",
                    "--merge-output-format",
                    "mp4",
                    "--remux-video",
                    "mp4",
                ],
            },
            Case {
                name: "exact video+audio mkv with non-numeric ids",
                req: exact(Some("hls-1080p"), Some("audio-en.2"), Container::Mkv),
                expected: &[
                    "-f",
                    "hls-1080p+audio-en.2",
                    "--merge-output-format",
                    "mkv",
                    "--remux-video",
                    "mkv",
                ],
            },
            Case {
                name: "exact video only: adds ba with fallback to the id alone",
                req: exact(Some("303"), None, Container::Webm),
                expected: &[
                    "-f",
                    "303+ba/303",
                    "--merge-output-format",
                    "webm",
                    "--remux-video",
                    "webm",
                ],
            },
            Case {
                name: "exact video only with audio container -> mp4",
                req: exact(Some("18"), None, Container::Opus),
                expected: &[
                    "-f",
                    "18+ba/18",
                    "--merge-output-format",
                    "mp4",
                    "--remux-video",
                    "mp4",
                ],
            },
            Case {
                name: "exact video+audio with audio container -> mp4",
                req: exact(Some("248"), Some("251"), Container::Mp3),
                expected: &[
                    "-f",
                    "248+251",
                    "--merge-output-format",
                    "mp4",
                    "--remux-video",
                    "mp4",
                ],
            },
            Case {
                name: "exact audio only, mp3",
                req: exact(None, Some("251"), Container::Mp3),
                expected: &[
                    "-f",
                    "251",
                    "-x",
                    "--audio-format",
                    "mp3",
                    "--audio-quality",
                    "0",
                ],
            },
            Case {
                name: "exact audio only, flac (no quality)",
                req: exact(None, Some("251"), Container::Flac),
                expected: &["-f", "251", "-x", "--audio-format", "flac"],
            },
            Case {
                name: "exact audio only with video container -> m4a",
                req: exact(None, Some("140"), Container::Mkv),
                expected: &[
                    "-f",
                    "140",
                    "-x",
                    "--audio-format",
                    "m4a",
                    "--audio-quality",
                    "0",
                ],
            },
            Case {
                name: "exact no id -> best video in the container",
                req: exact(None, None, Container::Webm),
                expected: &[
                    "-f",
                    "bv*+ba/b",
                    "-S",
                    "res,fps,hdr:12,lang,acodec:opus",
                    "--merge-output-format",
                    "webm",
                    "--remux-video",
                    "webm",
                ],
            },
            Case {
                name: "exact no id with audio container -> mp4",
                req: exact(None, None, Container::Wav),
                expected: &[
                    "-f",
                    "bv*[mp4]+ba/b[mp4]/bv*+ba/b",
                    "-S",
                    "res,fps,hdr:12,lang,acodec:aac",
                    "--merge-output-format",
                    "mp4",
                    "--remux-video",
                    "mp4",
                ],
            },
        ]
    }

    #[test]
    fn table() {
        let cases = cases();
        assert!(
            cases.len() >= 30,
            "at least 30 cases needed, found {}",
            cases.len()
        );
        for case in &cases {
            let args = format_args(&case.req).unwrap_or_else(|e| {
                panic!("case {:?}: unexpected error {e}", case.name);
            });
            assert_eq!(args, expand(case.expected), "case {:?}", case.name);
        }
    }

    /// Regression: yt-dlp prepends `-S` to its own ordering, so `res` and `fps` must
    /// open the value, otherwise `acodec` makes the low-resolution combined format win.
    #[test]
    fn video_sort_starts_with_res_then_fps() {
        let mut checked = 0;
        for case in cases() {
            let is_video = matches!(
                case.req,
                FormatRequest::Video { .. }
                    | FormatRequest::Exact {
                        video_format_id: None,
                        audio_format_id: None,
                        ..
                    }
            );
            if !is_video {
                continue;
            }
            let args = format_args(&case.req).expect("valido");
            let pos = args
                .iter()
                .position(|a| a == "-S")
                .unwrap_or_else(|| panic!("case {:?}: missing -S", case.name));
            let fields: Vec<&str> = args[pos + 1].split(',').collect();
            assert!(
                fields[0] == "res" || fields[0].starts_with("res:"),
                "case {:?}: -S does not start with res: {fields:?}",
                case.name
            );
            assert!(
                fields[1] == "fps" || fields[1].starts_with("fps:"),
                "case {:?}: fps does not follow res: {fields:?}",
                case.name
            );
            checked += 1;
        }
        assert!(checked >= 15, "only {checked} cases checked");
    }

    #[test]
    fn every_video_selector_ends_with_the_fallback() {
        let mut video_cases = 0;
        for case in cases() {
            let has_video_output = matches!(
                case.req,
                FormatRequest::Video { .. }
                    | FormatRequest::Exact {
                        video_format_id: Some(_),
                        ..
                    }
                    | FormatRequest::Exact {
                        video_format_id: None,
                        audio_format_id: None,
                        ..
                    }
            );
            if !has_video_output {
                continue;
            }
            video_cases += 1;
            let args = format_args(&case.req).expect("valido");
            let selector = &args[1];
            assert_eq!(args[0], "-f", "case {:?}", case.name);
            if matches!(case.req, FormatRequest::Video { .. })
                || matches!(
                    case.req,
                    FormatRequest::Exact {
                        video_format_id: None,
                        ..
                    }
                )
            {
                assert!(
                    selector.ends_with(VIDEO_FALLBACK),
                    "case {:?}: {selector} does not end with {VIDEO_FALLBACK}",
                    case.name
                );
            }
            assert!(
                args.contains(&"--merge-output-format".to_owned()),
                "case {:?}: missing --merge-output-format",
                case.name
            );
        }
        assert!(video_cases >= 15);
    }

    #[test]
    fn video_selector_shapes() {
        let mkv = Container::Mkv;
        assert_eq!(video_selector(None, None, mkv), "bv*+ba/b");
        assert_eq!(
            video_selector(Some(1080), None, mkv),
            "bv*[aspect_ratio<=1][width<=?1080]+ba/b[aspect_ratio<=1][width<=?1080]/bv*[height<=?1080]+ba/b[height<=?1080]/bv*+ba/b"
        );
        assert_eq!(
            video_selector(None, Some(60), mkv),
            "bv*[fps<=?60]+ba/b[fps<=?60]/bv*+ba/b"
        );
        assert_eq!(
            video_selector(Some(720), Some(24), mkv),
            "bv*[aspect_ratio<=1][width<=?720][fps<=?24]+ba/b[aspect_ratio<=1][width<=?720][fps<=?24]/bv*[height<=?720][fps<=?24]+ba/b[height<=?720][fps<=?24]/bv*+ba/b"
        );
    }

    /// MP4: first the compatible streams, then beyond the limits, then any.
    #[test]
    fn mp4_selector_prefers_compatible_streams() {
        let mp4 = Container::Mp4;
        assert_eq!(
            [video_selector(None, None, mp4)],
            *expand(&["bv*[mp4]+ba/b[mp4]/bv*+ba/b"])
        );
        assert_eq!(
            [video_selector(Some(360), None, mp4)],
            *expand(&[
                "bv*[aspect_ratio<=1][width<=?360][mp4]+ba/b[aspect_ratio<=1][width<=?360][mp4]/bv*[height<=?360][mp4]+ba/b[height<=?360][mp4]/bv*[mp4]+ba/b[mp4]/bv*+ba/b"
            ])
        );
        // The other video containers do not change.
        assert_eq!(video_selector(None, None, Container::Webm), "bv*+ba/b");
    }

    #[test]
    fn every_container_is_handled() {
        let all = [
            Container::Mp4,
            Container::Mkv,
            Container::Webm,
            Container::Mp3,
            Container::M4a,
            Container::Opus,
            Container::Ogg,
            Container::Flac,
            Container::Wav,
        ];
        for c in all {
            let v = format_args(&video(None, None, CodecPreference::Any, false, c)).expect("ok");
            let merge = v
                .iter()
                .position(|a| a == "--merge-output-format")
                .expect("merge present");
            assert!(
                matches!(v[merge + 1].as_str(), "mp4" | "mkv" | "webm"),
                "{c:?}: video container {:?}",
                v[merge + 1]
            );
            assert!(
                !v.contains(&"-x".to_owned()),
                "{c:?}: video does not extract audio"
            );

            let a = format_args(&audio(c, Some(192))).expect("ok");
            let fmt = a
                .iter()
                .position(|x| x == "--audio-format")
                .expect("audio-format present");
            assert!(
                matches!(
                    a[fmt + 1].as_str(),
                    "mp3" | "m4a" | "opus" | "vorbis" | "flac" | "wav"
                ),
                "{c:?}: audio container {:?}",
                a[fmt + 1]
            );
            assert!(a.contains(&"-x".to_owned()), "{c:?}: audio extracts");
            assert!(!a.contains(&"--merge-output-format".to_owned()));
        }
    }

    #[test]
    fn audio_quality_only_for_lossy_containers() {
        for c in [Container::Flac, Container::Wav] {
            let a = format_args(&audio(c, Some(320))).expect("ok");
            assert!(!a.contains(&"--audio-quality".to_owned()), "{c:?}");
        }
        for c in [
            Container::Mp3,
            Container::M4a,
            Container::Opus,
            Container::Ogg,
        ] {
            let a = format_args(&audio(c, None)).expect("ok");
            let i = a
                .iter()
                .position(|x| x == "--audio-quality")
                .unwrap_or_else(|| panic!("{c:?}: manca --audio-quality"));
            assert_eq!(a[i + 1], "0", "{c:?}");
        }
    }

    #[test]
    fn invalid_format_ids_are_rejected() {
        let bad = [
            "", "137 140", "a/b", "137+140", "x[y]", "a\"b", "a'b", "a,b", "(a)", "a#b", "a\\b",
            "a\nb", "a\u{a0}b",
        ];
        for id in bad {
            let err = format_args(&exact(Some(id), None, Container::Mp4)).expect_err("rifiutato");
            assert_eq!(
                err,
                FormatError::InvalidFormatId(id.to_owned()),
                "video {id:?}"
            );
            let err = format_args(&exact(None, Some(id), Container::Mp3)).expect_err("rifiutato");
            assert_eq!(
                err,
                FormatError::InvalidFormatId(id.to_owned()),
                "audio {id:?}"
            );
            let err =
                format_args(&exact(Some("137"), Some(id), Container::Mp4)).expect_err("rifiutato");
            assert_eq!(
                err,
                FormatError::InvalidFormatId(id.to_owned()),
                "coppia {id:?}"
            );
        }
        // All tried with the bundled yt-dlp, except the plain ones.
        let good = [
            "137",
            "hls-1080p",
            "audio.en-US_2",
            "dash-video_1",
            "a",
            "hls-audio-Español",
            "audio:it=1",
            "a@b",
            "a*b",
            "a%b~c",
        ];
        for id in good {
            assert!(
                format_args(&exact(Some(id), Some(id), Container::Mp4)).is_ok(),
                "{id:?}"
            );
        }
    }

    #[test]
    fn format_error_message_is_english() {
        let err = FormatError::InvalidFormatId("a b".to_owned());
        assert_eq!(err.to_string(), "invalid format_id: \"a b\"");
    }

    #[test]
    fn is_deterministic() {
        let req = video(
            Some(1080),
            Some(60),
            CodecPreference::Avc,
            false,
            Container::Mp4,
        );
        let first = format_args(&req).expect("ok");
        for _ in 0..10 {
            assert_eq!(format_args(&req).expect("ok"), first);
        }
    }
}
