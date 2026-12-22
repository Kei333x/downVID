//! Result of analysing a URL (output of `yt-dlp -J`, normalized).

use serde::{Deserialize, Serialize};
use specta::Type;

/// Outcome of `analyze_url`: a single item or a list.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Type)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum AnalyzeResult {
    Video(MediaInfo),
    Playlist(PlaylistInfo),
}

/// A single item (video or audio) with its available formats.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct MediaInfo {
    /// Id of the item on the site (e.g. the `YouTube` id).
    pub id: String,
    /// Name of the yt-dlp extractor (es. "youtube", "vimeo").
    pub extractor: String,
    pub webpage_url: String,
    /// Link the user gave, when the video was found in that page and [`Self::webpage_url`] is
    /// its address; `None` = the video is the link itself. Set by the caller of the page search.
    pub page_url: Option<String>,
    pub title: String,
    pub uploader: Option<String>,
    pub channel_url: Option<String>,
    pub duration_s: Option<f64>,
    pub thumbnail: Option<String>,
    /// Publication date `YYYYMMDD`, as returned by yt-dlp.
    pub upload_date: Option<String>,
    pub is_live: bool,
    pub formats: Vec<Format>,
    pub subtitles: Vec<SubtitleTrack>,
    pub has_chapters: bool,
}

/// A format as exposed by yt-dlp (`formats[]`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct Format {
    pub format_id: String,
    pub ext: String,
    /// `None` if the format has no video (yt-dlp uses "none").
    pub vcodec: Option<String>,
    /// `None` if the format has no audio (yt-dlp uses "none").
    pub acodec: Option<String>,
    pub width: Option<u32>,
    pub height: Option<u32>,
    pub fps: Option<f64>,
    pub dynamic_range: Option<DynamicRange>,
    /// Total/video/audio bitrate in kbit/s.
    pub tbr: Option<f64>,
    pub vbr: Option<f64>,
    pub abr: Option<f64>,
    /// Size in bytes: exact (`filesize`) or estimated (`filesize_approx`).
    #[specta(type = Option<f64>)]
    pub filesize: Option<u64>,
    pub filesize_is_estimate: bool,
    /// yt-dlp protocol: `https`, `m3u8_native`, `http_dash_segments`...
    pub protocol: Option<String>,
    pub format_note: Option<String>,
    pub language: Option<String>,
    /// Number of audio channels (`audio_channels`): 2 = stereo, 6 = 5.1.
    pub audio_channels: Option<u32>,
    /// yt-dlp language preference (`language_preference`): higher = original language.
    pub language_preference: Option<i32>,
    /// Format preference given by the yt-dlp extractor (`preference`), used only to choose among
    /// equal rows: it is not sent to the UI.
    #[serde(skip)]
    pub preference: Option<i32>,
    /// Preference of the source of the format (`source_preference`), like [`Self::preference`].
    #[serde(skip)]
    pub source_preference: Option<i32>,
}

/// Dynamic range (yt-dlp `dynamic_range`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub enum DynamicRange {
    Sdr,
    Hdr10,
    Hdr10Plus,
    Hdr12,
    Hlg,
    DolbyVision,
}

impl DynamicRange {
    /// Converts the yt-dlp text value ("SDR", "HDR10", "HDR10+", "HDR12", "HLG", "DV").
    pub fn from_ytdlp(value: &str) -> Option<Self> {
        match value {
            "SDR" => Some(Self::Sdr),
            "HDR10" => Some(Self::Hdr10),
            "HDR10+" => Some(Self::Hdr10Plus),
            "HDR12" => Some(Self::Hdr12),
            "HLG" => Some(Self::Hlg),
            "DV" => Some(Self::DolbyVision),
            _ => None,
        }
    }

    pub fn is_hdr(self) -> bool {
        !matches!(self, Self::Sdr)
    }
}

/// An available subtitle language.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct SubtitleTrack {
    /// yt-dlp language code (e.g. "it", "en", "en-US").
    pub lang: String,
    pub name: Option<String>,
    /// `true` if automatically generated (`automatic_captions`).
    pub automatic: bool,
    /// Available extensions (e.g. "vtt", "srv3", "json3").
    pub exts: Vec<String>,
}

/// Playlist or channel, analysed with `--flat-playlist`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct PlaylistInfo {
    pub id: String,
    pub extractor: String,
    pub webpage_url: String,
    pub title: String,
    pub uploader: Option<String>,
    /// Total count declared by the site, if known (`playlist_count`).
    pub entry_count: Option<u32>,
    pub entries: Vec<PlaylistEntry>,
}

/// A playlist item ("flat" data: no formats).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct PlaylistEntry {
    /// 1-based position in the playlist.
    pub index: u32,
    pub id: String,
    pub url: String,
    pub title: Option<String>,
    pub duration_s: Option<f64>,
    pub thumbnail: Option<String>,
    pub uploader: Option<String>,
}
