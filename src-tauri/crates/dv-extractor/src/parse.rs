//! Parser of the `yt-dlp -J` JSON and grouping of formats.

use std::collections::BTreeMap;
use std::fmt::Write as _;

use dv_core::choice::{AudioCodec, AudioOption, FormatChoices, VideoCodec, VideoOption};
use dv_core::media::{
    AnalyzeResult, DynamicRange, Format, MediaInfo, PlaylistEntry, PlaylistInfo, SubtitleTrack,
};
use serde::Deserialize;

/// Key of an audio row: family, name of the "other" codec (empty for known ones), abr, language.
type AudioKey = (AudioCodec, String, u32, Option<String>);

/// Parsing error of the yt-dlp JSON.
#[derive(Debug, thiserror::Error)]
pub enum ParseError {
    #[error("invalid yt-dlp JSON: {0}")]
    Json(#[from] serde_json::Error),
    #[error("missing required field: {0}")]
    MissingField(&'static str),
}

// ---------------------------------------------------------------------------
// "Raw" structs: everything optional, yt-dlp omits fields differently for every site.
// ---------------------------------------------------------------------------

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
struct RawInfo {
    #[serde(rename = "_type")]
    kind: Option<String>,
    id: Option<String>,
    title: Option<String>,
    extractor: Option<String>,
    extractor_key: Option<String>,
    webpage_url: Option<String>,
    original_url: Option<String>,
    uploader: Option<String>,
    channel: Option<String>,
    channel_url: Option<String>,
    duration: Option<f64>,
    thumbnail: Option<String>,
    thumbnails: Option<Vec<RawThumbnail>>,
    upload_date: Option<String>,
    is_live: Option<bool>,
    live_status: Option<String>,
    formats: Option<Vec<RawFormat>>,
    subtitles: Option<BTreeMap<String, Vec<RawSubtitle>>>,
    automatic_captions: Option<BTreeMap<String, Vec<RawSubtitle>>>,
    chapters: Option<Vec<serde_json::Value>>,
    playlist_count: Option<f64>,
    entries: Option<Vec<Option<RawEntry>>>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
struct RawThumbnail {
    url: Option<String>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
struct RawFormat {
    format_id: Option<String>,
    format_note: Option<String>,
    ext: Option<String>,
    vcodec: Option<String>,
    acodec: Option<String>,
    width: Option<f64>,
    height: Option<f64>,
    fps: Option<f64>,
    dynamic_range: Option<String>,
    tbr: Option<f64>,
    vbr: Option<f64>,
    abr: Option<f64>,
    filesize: Option<f64>,
    filesize_approx: Option<f64>,
    protocol: Option<String>,
    language: Option<String>,
    audio_channels: Option<f64>,
    language_preference: Option<f64>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
struct RawSubtitle {
    ext: Option<String>,
    name: Option<String>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
struct RawEntry {
    id: Option<String>,
    url: Option<String>,
    webpage_url: Option<String>,
    title: Option<String>,
    duration: Option<f64>,
    thumbnail: Option<String>,
    thumbnails: Option<Vec<RawThumbnail>>,
    uploader: Option<String>,
    channel: Option<String>,
}

// ---------------------------------------------------------------------------
// Conversion
// ---------------------------------------------------------------------------

/// Converts the output of `yt-dlp -J` (single or `--flat-playlist`) into `AnalyzeResult`.
pub fn parse_analysis(json: &str) -> Result<AnalyzeResult, ParseError> {
    let raw: RawInfo = serde_json::from_str(json)?;
    if raw.kind.as_deref() == Some("playlist") || raw.entries.is_some() {
        parse_playlist(raw).map(AnalyzeResult::Playlist)
    } else {
        parse_video(raw).map(AnalyzeResult::Video)
    }
}

fn non_empty(s: Option<String>) -> Option<String> {
    s.filter(|v| !v.is_empty())
}

/// Last thumbnail of the list (in yt-dlp the best one) if `thumbnail` is missing.
fn pick_thumbnail(
    thumbnail: Option<String>,
    thumbnails: Option<Vec<RawThumbnail>>,
) -> Option<String> {
    non_empty(thumbnail).or_else(|| {
        thumbnails
            .unwrap_or_default()
            .into_iter()
            .rev()
            .find_map(|t| non_empty(t.url))
    })
}

fn extractor_name(extractor: Option<String>, key: Option<String>) -> String {
    non_empty(extractor)
        .or_else(|| non_empty(key))
        .unwrap_or_else(|| "unknown".to_owned())
}

fn parse_video(raw: RawInfo) -> Result<MediaInfo, ParseError> {
    let id = non_empty(raw.id).ok_or(ParseError::MissingField("id"))?;
    let title = non_empty(raw.title).ok_or(ParseError::MissingField("title"))?;
    let duration = raw.duration;
    let formats = raw
        .formats
        .unwrap_or_default()
        .into_iter()
        .filter_map(|f| convert_format(f, duration))
        .collect();
    let mut subtitles = convert_subtitles(raw.subtitles, false);
    subtitles.extend(convert_subtitles(raw.automatic_captions, true));
    Ok(MediaInfo {
        id,
        extractor: extractor_name(raw.extractor, raw.extractor_key),
        webpage_url: non_empty(raw.webpage_url)
            .or_else(|| non_empty(raw.original_url))
            .unwrap_or_default(),
        title,
        uploader: non_empty(raw.uploader).or_else(|| non_empty(raw.channel)),
        channel_url: non_empty(raw.channel_url),
        duration_s: duration,
        thumbnail: pick_thumbnail(raw.thumbnail, raw.thumbnails),
        upload_date: non_empty(raw.upload_date),
        is_live: raw.is_live == Some(true) || raw.live_status.as_deref() == Some("is_live"),
        formats,
        subtitles,
        has_chapters: raw.chapters.is_some_and(|c| !c.is_empty()),
    })
}

fn parse_playlist(raw: RawInfo) -> Result<PlaylistInfo, ParseError> {
    let id = non_empty(raw.id).ok_or(ParseError::MissingField("id"))?;
    let title = non_empty(raw.title).ok_or(ParseError::MissingField("title"))?;
    let entries = raw
        .entries
        .unwrap_or_default()
        .into_iter()
        .enumerate()
        .filter_map(|(i, e)| e.and_then(|e| convert_entry(i, e)))
        .collect();
    Ok(PlaylistInfo {
        id,
        extractor: extractor_name(raw.extractor, raw.extractor_key),
        webpage_url: non_empty(raw.webpage_url)
            .or_else(|| non_empty(raw.original_url))
            .unwrap_or_default(),
        title,
        uploader: non_empty(raw.uploader).or_else(|| non_empty(raw.channel)),
        entry_count: raw.playlist_count.and_then(to_u32),
        entries,
    })
}

/// Playlist item: without an `id` or without a URL it cannot be downloaded, so it is dropped.
fn convert_entry(position: usize, e: RawEntry) -> Option<PlaylistEntry> {
    let id = non_empty(e.id)?;
    let url = non_empty(e.url).or_else(|| non_empty(e.webpage_url))?;
    Some(PlaylistEntry {
        index: u32::try_from(position + 1).unwrap_or(u32::MAX),
        id,
        url,
        title: non_empty(e.title),
        duration_s: e.duration,
        thumbnail: pick_thumbnail(e.thumbnail, e.thumbnails),
        uploader: non_empty(e.uploader).or_else(|| non_empty(e.channel)),
    })
}

/// Line of `--print "%(.{_type,id,…,webpage_url,original_url})j"`: the fields of [`RawEntry`] plus
/// the type and the requested address.
#[derive(Debug, Default, Deserialize)]
#[serde(default)]
struct RawPrinted {
    #[serde(rename = "_type")]
    kind: Option<String>,
    original_url: Option<String>,
    #[serde(flatten)]
    entry: RawEntry,
}

/// Reads a line printed by `yt-dlp --print` with a JSON of video fields (verification of a
/// page's links, `analyze::verify_links`); `position` is 0-based.
///
/// `None` if the line is not a resolved video: invalid JSON, "flat" playlist entry
/// (`_type: "url"`, an analysed video has no `_type`), no `id` or no address. The URL is
/// `webpage_url` (never `url`, which for a resolved video is the media file), then `original_url`.
pub fn parse_printed_entry(line: &str, position: usize) -> Option<PlaylistEntry> {
    let printed: RawPrinted = serde_json::from_str(line.trim()).ok()?;
    if printed.kind.as_deref().is_some_and(|kind| kind != "video") {
        return None;
    }
    let mut entry = printed.entry;
    entry.url = None;
    entry.webpage_url = non_empty(entry.webpage_url).or_else(|| non_empty(printed.original_url));
    convert_entry(position, entry)
}

#[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
fn to_u32(v: f64) -> Option<u32> {
    (v.is_finite() && (0.0..=f64::from(u32::MAX)).contains(&v)).then_some(v as u32)
}

#[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
fn to_u64(v: f64) -> Option<u64> {
    (v.is_finite() && (0.0..1.8e19).contains(&v)).then_some(v as u64)
}

#[allow(clippy::cast_possible_truncation)]
fn to_i32(v: f64) -> Option<i32> {
    (v.is_finite() && (f64::from(i32::MIN)..=f64::from(i32::MAX)).contains(&v))
        .then_some(v.round() as i32)
}

/// `"none"` (or empty) becomes `None`; unknown values are left as they were.
fn normalize_codec(c: Option<String>) -> Option<String> {
    c.filter(|v| !v.is_empty() && v != "none")
}

/// Subtitles of a section. Excludes `live_chat`; ordered by language code (the map is sorted).
fn convert_subtitles(
    map: Option<BTreeMap<String, Vec<RawSubtitle>>>,
    automatic: bool,
) -> Vec<SubtitleTrack> {
    map.unwrap_or_default()
        .into_iter()
        .filter(|(lang, _)| lang != "live_chat")
        .map(|(lang, items)| {
            let name = items.iter().find_map(|i| non_empty(i.name.clone()));
            let mut exts: Vec<String> = Vec::new();
            for ext in items.into_iter().filter_map(|i| non_empty(i.ext)) {
                if !exts.contains(&ext) {
                    exts.push(ext);
                }
            }
            SubtitleTrack {
                lang,
                name,
                automatic,
                exts,
            }
        })
        .collect()
}

/// Converts a format; `None` for storyboards or formats without a `format_id`.
fn convert_format(f: RawFormat, duration: Option<f64>) -> Option<Format> {
    let format_id = non_empty(f.format_id)?;
    let ext = f.ext.unwrap_or_default();
    let is_storyboard = ext == "mhtml"
        || f.format_note
            .as_deref()
            .is_some_and(|n| n.to_lowercase().contains("storyboard"));
    if is_storyboard {
        return None;
    }

    let height = f.height.and_then(to_u32);
    let mut vcodec = normalize_codec(f.vcodec.clone());
    let mut acodec = normalize_codec(f.acodec.clone());
    // Sites like PeerTube do not declare the codecs of direct files: if both are missing
    // (not "none") but there is a height, it is a combined stream of unknown codec, as
    // yt-dlp also assumes.
    // The same holds for a direct video file without a height (a link to an `.mp4`, a video found
    // in the page): the extension says it is a video.
    let video_ext = matches!(
        ext.to_ascii_lowercase().as_str(),
        "mp4" | "m4v" | "webm" | "mkv" | "mov" | "flv"
    );
    if f.vcodec.is_none() && f.acodec.is_none() && (height.is_some() || video_ext) {
        vcodec = Some("unknown".to_owned());
        acodec = Some("unknown".to_owned());
    }
    let has_video = vcodec.is_some();

    let dynamic_range = f
        .dynamic_range
        .as_deref()
        .and_then(DynamicRange::from_ytdlp)
        .or(has_video.then_some(DynamicRange::Sdr));

    let (filesize, filesize_is_estimate) = estimate_size(
        f.filesize,
        f.filesize_approx,
        f.tbr.or(f.vbr).or(f.abr),
        duration,
    );

    Some(Format {
        format_id,
        ext,
        vcodec,
        acodec,
        width: f.width.and_then(to_u32),
        height,
        fps: f.fps,
        dynamic_range,
        tbr: f.tbr,
        vbr: f.vbr,
        abr: f.abr,
        filesize,
        filesize_is_estimate,
        protocol: non_empty(f.protocol),
        format_note: non_empty(f.format_note),
        language: non_empty(f.language),
        audio_channels: f.audio_channels.and_then(to_u32),
        language_preference: f.language_preference.and_then(to_i32),
    })
}

/// Size: exact, then `filesize_approx`, then `bitrate (kbit/s) * duration / 8 * 1000`.
/// Also returns whether the value is an estimate.
fn estimate_size(
    filesize: Option<f64>,
    approx: Option<f64>,
    bitrate_k: Option<f64>,
    duration: Option<f64>,
) -> (Option<u64>, bool) {
    if let Some(v) = filesize.and_then(to_u64) {
        return (Some(v), false);
    }
    if let Some(v) = approx.and_then(to_u64) {
        return (Some(v), true);
    }
    let est = bitrate_k
        .zip(duration)
        .map(|(b, d)| b * d / 8.0 * 1000.0)
        .and_then(to_u64);
    (est, est.is_some())
}

// ---------------------------------------------------------------------------
// Grouping of formats
// ---------------------------------------------------------------------------

/// Family of the yt-dlp video codec (`avc1.64001f`, `vp09.00.40.08`, `av01.0.12M.08`...).
pub fn video_codec_family(codec: &str) -> VideoCodec {
    let c = codec.to_lowercase();
    if c.starts_with("avc") || c == "h264" {
        VideoCodec::Avc
    } else if c.starts_with("vp9") || c.starts_with("vp09") {
        VideoCodec::Vp9
    } else if c.starts_with("av01") || c == "av1" {
        VideoCodec::Av1
    } else if c.starts_with("hev1") || c.starts_with("hvc1") || c == "h265" || c == "hevc" {
        VideoCodec::Hevc
    } else {
        VideoCodec::Other
    }
}

/// Family of the yt-dlp audio codec (`mp4a.40.2`, `opus`, `vorbis`, `mp3`, `flac`...).
pub fn audio_codec_family(codec: &str) -> AudioCodec {
    let c = codec.to_lowercase();
    if c.starts_with("mp4a") || c == "aac" {
        AudioCodec::Aac
    } else if c == "opus" {
        AudioCodec::Opus
    } else if c == "vorbis" {
        AudioCodec::Vorbis
    } else if c == "mp3" {
        AudioCodec::Mp3
    } else if c == "flac" {
        AudioCodec::Flac
    } else {
        AudioCodec::Other
    }
}

/// Codec efficiency, to choose at equal quality (higher = better).
fn video_codec_rank(c: VideoCodec) -> u8 {
    match c {
        VideoCodec::Av1 => 4,
        VideoCodec::Vp9 => 3,
        VideoCodec::Avc => 2,
        VideoCodec::Hevc => 1,
        VideoCodec::Other => 0,
    }
}

fn audio_codec_label(c: AudioCodec) -> &'static str {
    match c {
        AudioCodec::Aac => "AAC",
        AudioCodec::Opus => "Opus",
        AudioCodec::Vorbis => "Vorbis",
        AudioCodec::Mp3 => "MP3",
        AudioCodec::Flac => "FLAC",
        AudioCodec::Other => "Audio",
    }
}

fn rounded_fps(f: &Format) -> u32 {
    f.fps.and_then(|v| to_u32(v.round())).unwrap_or(0)
}

fn is_hdr(f: &Format) -> bool {
    f.dynamic_range.is_some_and(DynamicRange::is_hdr)
}

/// Grouping key of the video rows: `(height, rounded fps, hdr)`.
fn video_group_key(f: &Format) -> Option<(u32, u32, bool)> {
    Some((f.height?, rounded_fps(f), is_hdr(f)))
}

/// `true` for the direct download protocols (`http`, `https`), preferred over HLS/DASH.
fn is_direct(f: &Format) -> bool {
    matches!(f.protocol.as_deref(), Some("https" | "http"))
}

/// Label like `"2160p60 HDR"`: fps appear only above 30.
pub fn video_label(height: u32, fps: u32, hdr: bool) -> String {
    let mut s = format!("{height}p");
    if fps > 30 {
        s.push_str(&fps.to_string());
    }
    if hdr {
        s.push_str(" HDR");
    }
    s
}

/// Readable name of an audio codec outside the known families (`ac-3` -> "AC-3", `ec-3` -> "E-AC-3").
fn other_codec_name(raw: &str) -> String {
    let c = raw.to_lowercase();
    if c == "ac-3" || c == "ac3" {
        "AC-3".to_owned()
    } else if c == "ec-3" || c == "eac3" || c == "e-ac-3" {
        "E-AC-3".to_owned()
    } else if c.starts_with("dts") {
        "DTS".to_owned()
    } else {
        raw.to_uppercase()
    }
}

/// Label like `"Opus 160 kbit/s"` or `"AAC 128 kbit/s (en)"`.
pub fn audio_label(
    codec: AudioCodec,
    abr: Option<f64>,
    language: Option<&str>,
    channels: Option<u32>,
) -> String {
    audio_label_named(codec, "", abr, language, channels)
}

/// Like [`audio_label`], with the raw codec name for the `Other` families (empty = generic).
pub fn audio_label_named(
    codec: AudioCodec,
    raw_name: &str,
    abr: Option<f64>,
    language: Option<&str>,
    channels: Option<u32>,
) -> String {
    let mut s = if codec == AudioCodec::Other && !raw_name.is_empty() {
        other_codec_name(raw_name)
    } else {
        audio_codec_label(codec).to_owned()
    };
    if let Some(a) = abr.and_then(|a| to_u32(a.round())) {
        let _ = write!(s, " {a} kbit/s");
    }
    match channels {
        Some(6) => s.push_str(" 5.1"),
        Some(n) if n > 2 => {
            let _ = write!(s, " {n}ch");
        }
        _ => {}
    }
    if let Some(l) = language {
        let _ = write!(s, " ({l})");
    }
    s
}

fn cmp_f64(a: Option<f64>, b: Option<f64>) -> std::cmp::Ordering {
    a.unwrap_or(0.0).total_cmp(&b.unwrap_or(0.0))
}

/// The format is marked as default (e.g. `format_note` "Default").
fn is_default_audio(f: &Format) -> bool {
    f.format_note
        .as_deref()
        .is_some_and(|n| n.to_lowercase().contains("default"))
}

/// Quality comparison between two video streams of the same group (`Greater` = better):
/// direct protocol, then more efficient codec, then `tbr`.
fn cmp_video_quality(a: &Format, b: &Format) -> std::cmp::Ordering {
    let rank = |f: &Format| {
        f.vcodec
            .as_deref()
            .map_or(0, |c| video_codec_rank(video_codec_family(c)))
    };
    is_direct(a)
        .cmp(&is_direct(b))
        .then_with(|| rank(a).cmp(&rank(b)))
        .then_with(|| cmp_f64(a.tbr, b.tbr))
}

/// DRC track (dynamic range compression): `format_id` with a `-drc` suffix or note with "DRC".
fn is_drc(f: &Format) -> bool {
    f.format_id.to_lowercase().ends_with("-drc")
        || f.format_note
            .as_deref()
            .is_some_and(|n| n.to_lowercase().contains("drc"))
}

/// Stereo or mono (unknown channels: stereo is assumed).
fn is_stereo_or_mono(f: &Format) -> bool {
    f.audio_channels.is_none_or(|c| c <= 2)
}

/// Quality comparison between two audio streams to pair with the video (`Greater` = better):
/// original language, non-DRC, at most 2 channels, "default", `abr`, direct protocol.
fn cmp_audio_quality(a: &Format, b: &Format) -> std::cmp::Ordering {
    a.language_preference
        .cmp(&b.language_preference)
        .then_with(|| (!is_drc(a)).cmp(&!is_drc(b)))
        .then_with(|| is_stereo_or_mono(a).cmp(&is_stereo_or_mono(b)))
        .then_with(|| is_default_audio(a).cmp(&is_default_audio(b)))
        .then_with(|| cmp_f64(a.abr.or(a.tbr), b.abr.or(b.tbr)))
        .then_with(|| is_direct(a).cmp(&is_direct(b)))
}

fn sum_sizes(a: Option<u64>, b: Option<u64>) -> Option<u64> {
    Some(a?.saturating_add(b?))
}

/// Audio rows: one per (codec, rounded abr, language), with the "other" codecs told apart by name.
fn audio_choices(info: &MediaInfo) -> Vec<AudioOption> {
    let is_audio_only = |f: &&Format| f.vcodec.is_none() && f.acodec.is_some();
    // One row per (codec, name of the "other" codec, rounded abr, language).
    let mut audio_groups: Vec<(AudioKey, &Format)> = Vec::new();
    for f in info.formats.iter().filter(is_audio_only) {
        let codec = f
            .acodec
            .as_deref()
            .map_or(AudioCodec::Other, audio_codec_family);
        let raw_name = if codec == AudioCodec::Other {
            f.acodec.as_deref().unwrap_or("").to_lowercase()
        } else {
            String::new()
        };
        let abr = f.abr.or(f.tbr).and_then(|a| to_u32(a.round())).unwrap_or(0);
        let key = (codec, raw_name, abr, f.language.clone());
        match audio_groups.iter_mut().find(|(k, _)| *k == key) {
            Some((_, cur)) => {
                if cmp_audio_quality(f, cur).is_gt() {
                    *cur = f;
                }
            }
            None => audio_groups.push((key, f)),
        }
    }
    // Hides the DRC variants when the same non-DRC track exists (abr within 10%).
    let plain: Vec<(AudioCodec, String, f64, Option<String>)> = audio_groups
        .iter()
        .filter(|(_, f)| !is_drc(f))
        .map(|((codec, name, _, lang), f)| {
            (
                *codec,
                name.clone(),
                f.abr.or(f.tbr).unwrap_or(0.0),
                lang.clone(),
            )
        })
        .collect();
    audio_groups.retain(|((codec, name, _, lang), f)| {
        let abr = f.abr.or(f.tbr).unwrap_or(0.0);
        !is_drc(f)
            || !plain.iter().any(|(c, n, a, l)| {
                c == codec && n == name && l == lang && (a - abr).abs() <= 0.1 * a.max(abr)
            })
    });
    audio_groups.sort_by(|((_, _, a, _), _), ((_, _, b, _), _)| b.cmp(a));
    audio_groups
        .into_iter()
        .map(|((codec, raw_name, abr, language), f)| {
            let abr_opt = (abr > 0).then(|| f64::from(abr));
            AudioOption {
                label: audio_label_named(
                    codec,
                    &raw_name,
                    abr_opt,
                    language.as_deref(),
                    f.audio_channels,
                ),
                codec,
                abr: f.abr.or(f.tbr),
                format_id: f.format_id.clone(),
                language,
                estimated_size: f.filesize,
            }
        })
        .collect()
}

/// Groups the formats of an item into the rows to show to the user.
/// Label of a video whose resolution is unknown (direct file).
pub const ORIGINAL_LABEL: &str = "Original";

/// The only choice for a video with no declared height (direct link to a file): the largest
/// format, downloaded as is.
fn original_quality(info: &MediaInfo) -> Option<VideoOption> {
    let f = info
        .formats
        .iter()
        .filter(|f| f.vcodec.is_some() && f.height.is_none())
        .max_by_key(|f| f.filesize.unwrap_or(0))?;
    let audio = if f.acodec.is_none() {
        info.formats
            .iter()
            .filter(|a| a.vcodec.is_none() && a.acodec.is_some())
            .max_by(|a, b| cmp_audio_quality(a, b))
    } else {
        None
    };
    Some(VideoOption {
        label: ORIGINAL_LABEL.to_owned(),
        height: 0,
        fps: f.fps,
        dynamic_range: f.dynamic_range.unwrap_or(DynamicRange::Sdr),
        codec: f
            .vcodec
            .as_deref()
            .map_or(VideoCodec::Other, video_codec_family),
        video_format_id: f.format_id.clone(),
        audio_format_id: audio.map(|a| a.format_id.clone()),
        estimated_size: f.filesize,
    })
}

pub fn format_choices(info: &MediaInfo) -> FormatChoices {
    let is_audio_only = |f: &&Format| f.vcodec.is_none() && f.acodec.is_some();
    let best_audio = info
        .formats
        .iter()
        .filter(is_audio_only)
        .max_by(|a, b| cmp_audio_quality(a, b));

    // One group -> its best stream. BTreeMap: iteration ordered by key.
    let mut groups: BTreeMap<(u32, u32, bool), &Format> = BTreeMap::new();
    for f in info.formats.iter().filter(|f| f.vcodec.is_some()) {
        let Some(key) = video_group_key(f) else {
            continue;
        };
        groups
            .entry(key)
            .and_modify(|cur| {
                if cmp_video_quality(f, cur).is_gt() {
                    *cur = f;
                }
            })
            .or_insert(f);
    }

    let video = groups
        .into_iter()
        .rev() // height, then fps, then HDR: from best to worst
        .map(|((height, fps, hdr), f)| {
            let needs_audio = f.acodec.is_none();
            let audio = if needs_audio { best_audio } else { None };
            let estimated_size = if needs_audio {
                audio.and_then(|a| sum_sizes(f.filesize, a.filesize))
            } else {
                f.filesize
            };
            VideoOption {
                label: video_label(height, fps, hdr),
                height,
                fps: (fps > 0).then(|| f64::from(fps)),
                dynamic_range: f.dynamic_range.unwrap_or(DynamicRange::Sdr),
                codec: f
                    .vcodec
                    .as_deref()
                    .map_or(VideoCodec::Other, video_codec_family),
                video_format_id: f.format_id.clone(),
                audio_format_id: audio.map(|a| a.format_id.clone()),
                estimated_size,
            }
        })
        .collect::<Vec<_>>();
    let video = if video.is_empty() {
        original_quality(info).into_iter().collect()
    } else {
        video
    };

    let audio = audio_choices(info);

    FormatChoices { video, audio }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    #[test]
    fn printed_entry_is_a_resolved_video_with_its_page() {
        let entry = parse_printed_entry(
            r#"{"id": "a1", "title": "Uno", "duration": 12.5, "thumbnail": "https://i.x/a.jpg", "channel": "Canale", "url": "https://cdn.x/file.mp4", "webpage_url": "https://social.example/u/reel/a1/"}"#,
            3,
        )
        .expect("video");
        assert_eq!(entry.index, 4);
        assert_eq!(entry.url, "https://social.example/u/reel/a1/");
        assert_eq!(entry.title.as_deref(), Some("Uno"));
        assert_eq!(entry.duration_s, Some(12.5));
        assert_eq!(entry.uploader.as_deref(), Some("Canale"));
        // Without `webpage_url` the requested address applies, never the media file.
        let entry = parse_printed_entry(
            r#"{"_type": "video", "id": "b2", "url": "https://cdn.x/b.mp4", "original_url": "https://social.example/u/reel/b2/"}"#,
            0,
        )
        .expect("video");
        assert_eq!(entry.url, "https://social.example/u/reel/b2/");
    }

    #[test]
    fn printed_entry_rejects_flat_entries_and_garbage() {
        for line in [
            r#"{"_type": "url", "id": "c3", "webpage_url": "https://social.example/u/reel/c3/"}"#,
            r#"{"_type": "playlist", "id": "p", "webpage_url": "https://social.example/u/"}"#,
            r#"{"title": "no id", "webpage_url": "https://social.example/u/reel/x/"}"#,
            r#"{"id": "no-address", "url": "https://cdn.x/x.mp4"}"#,
            "ERROR: Unsupported URL: https://social.example/u/",
            "",
        ] {
            assert_eq!(parse_printed_entry(line, 0), None, "{line}");
        }
    }

    const FIXTURES: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/../../../tests/fixtures/ytdlp");

    fn load(name: &str) -> String {
        std::fs::read_to_string(format!("{FIXTURES}/{name}.json")).expect("fixture")
    }

    fn video(name: &str) -> MediaInfo {
        match parse_analysis(&load(name)).expect("parse") {
            AnalyzeResult::Video(v) => v,
            AnalyzeResult::Playlist(_) => panic!("expected a video: {name}"),
        }
    }

    macro_rules! snapshot_single {
        ($($name:ident),+ $(,)?) => {$(
            #[test]
            fn $name() {
                let info = video(stringify!($name));
                insta::assert_json_snapshot!(concat!(stringify!($name), "_analysis"), info);
                insta::assert_json_snapshot!(concat!(stringify!($name), "_choices"), format_choices(&info));
            }
        )+};
    }

    snapshot_single!(
        archive_org,
        bandcamp_track,
        dailymotion_video,
        peertube_video,
        soundcloud_track,
        wikimedia_video,
        yt_4k_hdr,
        yt_60fps,
        yt_8k,
        yt_basic,
        yt_chapters,
        yt_short,
        yt_subs,
    );

    macro_rules! snapshot_playlist {
        ($($name:ident),+ $(,)?) => {$(
            #[test]
            fn $name() {
                let res = parse_analysis(&load(stringify!($name))).expect("parse");
                assert!(matches!(res, AnalyzeResult::Playlist(_)));
                insta::assert_json_snapshot!(stringify!($name), res);
            }
        )+};
    }

    snapshot_playlist!(yt_channel, yt_playlist_small);

    #[test]
    fn codec_families() {
        assert_eq!(video_codec_family("avc1.64001f"), VideoCodec::Avc);
        assert_eq!(video_codec_family("vp9"), VideoCodec::Vp9);
        assert_eq!(video_codec_family("vp09.00.40.08"), VideoCodec::Vp9);
        assert_eq!(video_codec_family("av01.0.12M.08"), VideoCodec::Av1);
        assert_eq!(video_codec_family("hev1.1.6.L93"), VideoCodec::Hevc);
        assert_eq!(video_codec_family("hvc1.1.6.L93"), VideoCodec::Hevc);
        assert_eq!(video_codec_family("theora"), VideoCodec::Other);
        assert_eq!(audio_codec_family("mp4a.40.2"), AudioCodec::Aac);
        assert_eq!(audio_codec_family("opus"), AudioCodec::Opus);
        assert_eq!(audio_codec_family("vorbis"), AudioCodec::Vorbis);
        assert_eq!(audio_codec_family("mp3"), AudioCodec::Mp3);
        assert_eq!(audio_codec_family("flac"), AudioCodec::Flac);
        assert_eq!(audio_codec_family("ac-3"), AudioCodec::Other);
    }

    #[test]
    fn labels() {
        assert_eq!(video_label(2160, 60, true), "2160p60 HDR");
        assert_eq!(video_label(1080, 30, false), "1080p");
        assert_eq!(video_label(1080, 0, false), "1080p");
        assert_eq!(video_label(720, 60, false), "720p60");
        assert_eq!(
            audio_label(AudioCodec::Opus, Some(160.0), None, Some(2)),
            "Opus 160 kbit/s"
        );
        assert_eq!(
            audio_label(AudioCodec::Aac, Some(127.6), Some("en"), None),
            "AAC 128 kbit/s (en)"
        );
        assert_eq!(audio_label(AudioCodec::Other, None, None, None), "Audio");
        assert_eq!(
            audio_label_named(AudioCodec::Other, "ac-3", Some(384.0), None, Some(6)),
            "AC-3 384 kbit/s 5.1"
        );
        assert_eq!(
            audio_label_named(AudioCodec::Other, "ec-3", Some(128.0), None, Some(6)),
            "E-AC-3 128 kbit/s 5.1"
        );
        assert_eq!(
            audio_label_named(AudioCodec::Other, "dts-hd", None, None, None),
            "DTS"
        );
    }

    #[test]
    fn size_estimation_order() {
        assert_eq!(
            estimate_size(Some(1000.0), Some(2000.0), Some(8.0), Some(10.0)),
            (Some(1000), false)
        );
        assert_eq!(
            estimate_size(None, Some(2000.0), Some(8.0), Some(10.0)),
            (Some(2000), true)
        );
        // 8 kbit/s * 10 s / 8 * 1000 = 10000 bytes
        assert_eq!(
            estimate_size(None, None, Some(8.0), Some(10.0)),
            (Some(10_000), true)
        );
        assert_eq!(estimate_size(None, None, Some(8.0), None), (None, false));
        assert_eq!(estimate_size(None, None, None, Some(10.0)), (None, false));
    }

    #[test]
    fn none_codecs_become_none() {
        let json = r#"{"id":"a","title":"t","formats":[
            {"format_id":"v","ext":"mp4","vcodec":"avc1.4d401f","acodec":"none","height":720},
            {"format_id":"a","ext":"m4a","vcodec":"none","acodec":"mp4a.40.2","abr":128},
            {"format_id":"x","ext":"mp4","vcodec":"weird","acodec":"mystery","height":360}]}"#;
        let AnalyzeResult::Video(info) = parse_analysis(json).unwrap() else {
            panic!("expected a video");
        };
        assert_eq!(info.formats[0].acodec, None);
        assert_eq!(info.formats[0].dynamic_range, Some(DynamicRange::Sdr));
        assert_eq!(info.formats[1].vcodec, None);
        assert_eq!(info.formats[1].dynamic_range, None);
        assert_eq!(info.formats[2].vcodec.as_deref(), Some("weird"));
    }

    #[test]
    fn minimal_video_with_missing_fields() {
        let AnalyzeResult::Video(info) = parse_analysis(r#"{"id":"a","title":"t"}"#).unwrap()
        else {
            panic!("expected a video");
        };
        assert!(info.formats.is_empty());
        assert!(!info.is_live && !info.has_chapters);
        assert_eq!(info.extractor, "unknown");
        assert!(format_choices(&info).video.is_empty());
    }

    #[test]
    fn direct_video_file_without_height_has_original_quality() {
        // Like `yt-dlp -J` on a direct link to an `.mp4` (generic extractor).
        let json = r#"{"id":"Ep_01","title":"Ep_01","extractor":"generic",
            "webpage_url":"https://cdn.example/Ep_01.mp4",
            "formats":[{"format_id":"mp4","ext":"mp4","protocol":"https","url":"https://cdn.example/Ep_01.mp4"}]}"#;
        let AnalyzeResult::Video(info) = parse_analysis(json).unwrap() else {
            panic!("expected a video");
        };
        assert_eq!(info.formats[0].vcodec.as_deref(), Some("unknown"));
        let choices = format_choices(&info);
        assert_eq!(choices.video.len(), 1);
        let option = &choices.video[0];
        assert_eq!(option.label, ORIGINAL_LABEL);
        assert_eq!(option.video_format_id, "mp4");
        assert_eq!(option.audio_format_id, None);
        assert_eq!(option.codec, VideoCodec::Other);
    }

    #[test]
    fn audio_file_without_codecs_stays_audio_less() {
        // A direct `.mp3` does not become a video choice.
        let json = r#"{"id":"a","title":"a","formats":[{"format_id":"mp3","ext":"mp3"}]}"#;
        let AnalyzeResult::Video(info) = parse_analysis(json).unwrap() else {
            panic!("expected a video");
        };
        assert!(format_choices(&info).video.is_empty());
    }

    #[test]
    fn storyboards_are_excluded() {
        let json = r#"{"id":"a","title":"t","formats":[
            {"format_id":"sb0","ext":"mhtml","format_note":"storyboard","vcodec":"none","acodec":"none"},
            {"format_id":"sb1","ext":"jpg","format_note":"Storyboard","height":90},
            {"format_id":"22","ext":"mp4","vcodec":"avc1","acodec":"mp4a","height":720}]}"#;
        let AnalyzeResult::Video(info) = parse_analysis(json).unwrap() else {
            panic!("expected a video");
        };
        assert_eq!(info.formats.len(), 1);
    }

    #[test]
    fn live_detection() {
        for json in [
            r#"{"id":"a","title":"t","is_live":true}"#,
            r#"{"id":"a","title":"t","live_status":"is_live"}"#,
        ] {
            let AnalyzeResult::Video(info) = parse_analysis(json).unwrap() else {
                panic!("expected a video");
            };
            assert!(info.is_live);
        }
    }

    #[test]
    fn subtitles_order_and_live_chat() {
        let json = r#"{"id":"a","title":"t",
            "subtitles":{"it":[{"ext":"vtt","name":"Italiano"},{"ext":"srt"},{"ext":"vtt"}],"en":[{"ext":"vtt"}],"live_chat":[{"ext":"json"}]},
            "automatic_captions":{"de":[{"ext":"vtt"}],"live_chat":[{"ext":"json"}]}}"#;
        let AnalyzeResult::Video(info) = parse_analysis(json).unwrap() else {
            panic!("expected a video");
        };
        let got: Vec<_> = info
            .subtitles
            .iter()
            .map(|s| (s.lang.as_str(), s.automatic))
            .collect();
        assert_eq!(got, [("en", false), ("it", false), ("de", true)]);
        assert_eq!(info.subtitles[1].exts, ["vtt", "srt"]);
        assert_eq!(info.subtitles[1].name.as_deref(), Some("Italiano"));
    }

    #[test]
    fn full_playlist_entries_are_converted() {
        let json = r#"{"_type":"playlist","id":"p","title":"P","playlist_count":2,"entries":[
            {"id":"1","title":"uno","webpage_url":"https://x/1","duration":10},
            null,
            {"id":"3","url":"https://x/3","formats":[]}]}"#;
        let AnalyzeResult::Playlist(p) = parse_analysis(json).unwrap() else {
            panic!("expected a playlist");
        };
        assert_eq!(p.entry_count, Some(2));
        assert_eq!(p.entries.len(), 2);
        assert_eq!(p.entries[0].index, 1);
        assert_eq!(p.entries[0].url, "https://x/1");
        assert_eq!(p.entries[1].index, 3);
    }

    #[test]
    fn muxed_only_site_has_no_separate_audio() {
        let info = video("dailymotion_video");
        let c = format_choices(&info);
        assert!(!c.video.is_empty());
        assert!(c.video.iter().all(|v| v.audio_format_id.is_none()));
        assert!(c.audio.is_empty());
    }

    #[test]
    fn audio_only_site_has_no_video() {
        let c = format_choices(&video("soundcloud_track"));
        assert!(c.video.is_empty());
        assert_eq!(c.audio.len(), 1);
    }

    #[test]
    fn best_stream_prefers_direct_protocol_then_codec() {
        let c = format_choices(&video("peertube_video"));
        let p1080 = c.video.iter().find(|v| v.height == 1080).unwrap();
        assert_eq!(p1080.video_format_id, "1080p"); // https instead of HLS "9"
        let c = format_choices(&video("yt_60fps"));
        let v = c
            .video
            .iter()
            .find(|v| v.height == 1080 && v.fps == Some(60.0))
            .unwrap();
        assert_eq!(v.codec, VideoCodec::Av1);
        assert!(v.audio_format_id.is_some());
    }

    #[test]
    fn invalid_json_is_error() {
        assert!(matches!(
            parse_analysis("{not json"),
            Err(ParseError::Json(_))
        ));
    }

    #[test]
    fn missing_id_or_title_is_error() {
        assert!(matches!(
            parse_analysis(r#"{"title":"t"}"#),
            Err(ParseError::MissingField("id"))
        ));
        assert!(matches!(
            parse_analysis(r#"{"id":"a"}"#),
            Err(ParseError::MissingField("title"))
        ));
    }

    fn media_with(formats: &str) -> MediaInfo {
        let json = format!(r#"{{"id":"a","title":"t","formats":{formats}}}"#);
        let AnalyzeResult::Video(info) = parse_analysis(&json).unwrap() else {
            panic!("expected a video");
        };
        info
    }

    const AUDIO_MIX: &str = r#"[
        {"format_id":"v","ext":"mp4","vcodec":"avc1","acodec":"none","height":720,"protocol":"https"},
        {"format_id":"s6","ext":"m4a","vcodec":"none","acodec":"mp4a.40.2","abr":384,"audio_channels":6,"language_preference":10},
        {"format_id":"d","ext":"m4a","vcodec":"none","acodec":"mp4a.40.2","abr":300,"audio_channels":2,"language_preference":10,"format_note":"medium, DRC"},
        {"format_id":"o","ext":"m4a","vcodec":"none","acodec":"mp4a.40.2","abr":128,"audio_channels":2,"language_preference":10},
        {"format_id":"dub","ext":"m4a","vcodec":"none","acodec":"mp4a.40.2","abr":256,"audio_channels":2,"language_preference":-1}]"#;

    #[test]
    fn audio_channels_and_language_preference_are_parsed() {
        let info = media_with(AUDIO_MIX);
        assert_eq!(info.formats[1].audio_channels, Some(6));
        assert_eq!(info.formats[1].language_preference, Some(10));
        assert_eq!(info.formats[0].audio_channels, None);
    }

    #[test]
    fn default_audio_priority_language_then_non_drc_then_stereo() {
        let c = format_choices(&media_with(AUDIO_MIX));
        // lp 10 beats -1; among the lp 10 ones the non-DRC stereo (o) wins over surround (s6) and DRC (d).
        assert_eq!(c.video[0].audio_format_id.as_deref(), Some("o"));
    }

    #[test]
    fn surround_used_only_when_nothing_else() {
        let info = media_with(
            r#"[{"format_id":"v","ext":"mp4","vcodec":"avc1","acodec":"none","height":720},
            {"format_id":"s6","ext":"m4a","vcodec":"none","acodec":"mp4a.40.2","abr":384,"audio_channels":6}]"#,
        );
        let c = format_choices(&info);
        assert_eq!(c.video[0].audio_format_id.as_deref(), Some("s6"));
    }

    #[test]
    fn drc_hidden_when_plain_exists_kept_otherwise() {
        let info = media_with(
            r#"[{"format_id":"140","ext":"m4a","vcodec":"none","acodec":"mp4a.40.2","abr":129.4,"audio_channels":2},
            {"format_id":"140-drc","ext":"m4a","vcodec":"none","acodec":"mp4a.40.2","abr":129.5,"audio_channels":2,"format_note":"medium, DRC"},
            {"format_id":"139-drc","ext":"m4a","vcodec":"none","acodec":"mp4a.40.2","abr":48.8,"audio_channels":2},
            {"format_id":"x","ext":"m4a","vcodec":"none","acodec":"opus","abr":64,"format_note":"low, drc"}]"#,
        );
        let ids: Vec<_> = format_choices(&info)
            .audio
            .into_iter()
            .map(|a| a.format_id)
            .collect();
        assert_eq!(ids, ["140", "x", "139-drc"]);
    }

    #[test]
    fn surround_label_suffix() {
        assert_eq!(
            audio_label(AudioCodec::Aac, Some(384.0), None, Some(6)),
            "AAC 384 kbit/s 5.1"
        );
        assert_eq!(
            audio_label(AudioCodec::Opus, Some(500.0), Some("en"), Some(8)),
            "Opus 500 kbit/s 8ch (en)"
        );
        assert_eq!(
            audio_label(AudioCodec::Aac, Some(128.0), None, Some(2)),
            "AAC 128 kbit/s"
        );
    }

    #[test]
    fn yt_60fps_default_audio_is_stereo_non_drc() {
        let c = format_choices(&video("yt_60fps"));
        assert!(
            c.video
                .iter()
                .all(|v| matches!(v.audio_format_id.as_deref(), Some("251" | "140")))
        );
        assert!(c.audio.iter().any(|a| a.label.ends_with("5.1")));
        assert!(c.audio.iter().all(|a| !a.format_id.ends_with("-drc")));
    }
}
