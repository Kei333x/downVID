//! Queued downloads: identifier, status, progress and rows for the UI.
//!
//! Contract shared by `dv-store` (persistence), `dv-queue` (scheduler) and the UI. The valid
//! transitions between states live in `crate::state`.

use serde::{Deserialize, Serialize};
use specta::Type;

use crate::choice::FormatRequest;
use crate::error::UserError;

/// Download identifier: UUID v7 in text form, so it sorts by creation time.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize, Type)]
#[serde(transparent)]
pub struct DownloadId(pub String);

impl std::fmt::Display for DownloadId {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

/// Status of a download (column `downloads.status`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub enum DownloadStatus {
    /// Waiting for a free slot.
    Queued,
    /// URL analysis in progress (downloads added without analysis, e.g. Smart Mode).
    Analyzing,
    Downloading,
    /// Merging tracks, conversion, embedding metadata.
    Postprocessing,
    /// Stopped by the user (or at app start): partial files are kept.
    Paused,
    Done,
    /// Failed: can be retried, manually or automatically.
    Error,
    Canceled,
}

impl DownloadStatus {
    pub const ALL: [Self; 8] = [
        Self::Queued,
        Self::Analyzing,
        Self::Downloading,
        Self::Postprocessing,
        Self::Paused,
        Self::Done,
        Self::Error,
        Self::Canceled,
    ];

    /// Value stored in the database.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Queued => "queued",
            Self::Analyzing => "analyzing",
            Self::Downloading => "downloading",
            Self::Postprocessing => "postprocessing",
            Self::Paused => "paused",
            Self::Done => "done",
            Self::Error => "error",
            Self::Canceled => "canceled",
        }
    }

    /// Inverse of [`Self::as_str`].
    pub fn parse(value: &str) -> Option<Self> {
        Self::ALL
            .into_iter()
            .find(|status| status.as_str() == value)
    }

    /// Final states: there is no way out (a failed download, instead, can be retried).
    pub fn is_terminal(self) -> bool {
        matches!(self, Self::Done | Self::Canceled)
    }

    /// States in which a yt-dlp process is (or should be) running.
    pub fn is_running(self) -> bool {
        matches!(
            self,
            Self::Analyzing | Self::Downloading | Self::Postprocessing
        )
    }
}

/// Work phase, for the progress event.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub enum ProgressPhase {
    Download,
    Postprocess,
}

// Note: 64-bit integer fields are exported to TypeScript as `number` (`#[specta(type = f64)]`):
// bytes, seconds and milliseconds stay well below 2^53, so no precision is lost.

/// Payload of `download://progress`, at most 4 per second per download.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct DownloadProgress {
    pub id: DownloadId,
    /// Overall progress, from 0 to 1.
    pub progress: f64,
    #[specta(type = Option<f64>)]
    pub bytes_done: Option<u64>,
    #[specta(type = Option<f64>)]
    pub bytes_total: Option<u64>,
    /// Speed in bytes per second.
    pub speed_bps: Option<f64>,
    /// Estimated time remaining, in seconds.
    #[specta(type = Option<f64>)]
    pub eta_s: Option<u64>,
    pub phase: ProgressPhase,
}

/// Data to add a download to the queue.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct NewDownload {
    pub url: String,
    /// Address of the video found in the page at [`Self::url`], downloaded instead of it;
    /// `None` = the link itself.
    #[serde(default)]
    pub media_url: Option<String>,
    /// Data known from the analysis; `None` if the download is added without analysis.
    pub extractor: Option<String>,
    pub media_id: Option<String>,
    pub title: Option<String>,
    pub uploader: Option<String>,
    pub duration_s: Option<f64>,
    pub thumbnail_url: Option<String>,
    pub request: FormatRequest,
    /// Label shown in the list, e.g. "1080p60 HDR" or "MP3 320 kbit/s".
    pub quality_label: Option<String>,
    pub output_dir: String,
    pub priority: i32,
    /// Subtitles to download; `None` = none.
    pub subtitles: Option<SubtitleRequest>,
    /// Playlist item: the file goes into a subfolder named after the playlist
    /// and the file name starts with the index.
    pub playlist: Option<PlaylistRef>,
}

/// A download as the UI sees it (a row of the Downloads list).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct DownloadRow {
    pub id: DownloadId,
    pub url: String,
    pub extractor: Option<String>,
    pub media_id: Option<String>,
    pub title: Option<String>,
    pub uploader: Option<String>,
    pub duration_s: Option<f64>,
    pub thumbnail_url: Option<String>,
    pub request: FormatRequest,
    pub quality_label: Option<String>,
    pub output_dir: String,
    /// Path of the final file, known once the download is complete.
    pub output_path: Option<String>,
    pub status: DownloadStatus,
    /// From 0 to 1.
    pub progress: f64,
    #[specta(type = Option<f64>)]
    pub bytes_total: Option<u64>,
    #[specta(type = Option<f64>)]
    pub bytes_done: Option<u64>,
    pub speed_bps: Option<f64>,
    #[specta(type = Option<f64>)]
    pub eta_s: Option<u64>,
    /// Last error, present only in the `Error` status.
    pub error: Option<UserError>,
    /// Consecutive failures since the user's last action (`retry`/`resume` reset it):
    /// drives the automatic retries ([`crate::state::auto_retry_delay`]). Pauses and resumes do not count.
    pub attempts: u32,
    pub priority: i32,
    /// Timestamps in milliseconds since the Unix epoch.
    #[specta(type = f64)]
    pub created_at: i64,
    #[specta(type = Option<f64>)]
    pub started_at: Option<i64>,
    #[specta(type = Option<f64>)]
    pub finished_at: Option<i64>,
    pub subtitles: Option<SubtitleRequest>,
    pub playlist: Option<PlaylistRef>,
    /// Something to tell the user about a completed download.
    pub notice: Option<DownloadNotice>,
}

/// Defect of a completed file that does not make it a failure (column `downloads.notice`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub enum DownloadNotice {
    /// The video has no audio track.
    NoSound,
}

impl DownloadNotice {
    /// Value stored in the database.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::NoSound => "noSound",
        }
    }

    /// Inverse of [`Self::as_str`].
    pub fn parse(value: &str) -> Option<Self> {
        [Self::NoSound]
            .into_iter()
            .find(|notice| notice.as_str() == value)
    }
}

/// How to save subtitles.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub enum SubtitleMode {
    /// `.srt` file next to the video.
    File,
    /// Embedded in the video file (MP4, MKV, `WebM`).
    Embed,
}

/// Subtitles requested for a download.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct SubtitleRequest {
    /// Language codes as yt-dlp reports them (e.g. "it", "en", "en-orig").
    pub languages: Vec<String>,
    /// Also include automatic subtitles for the given languages.
    pub automatic: bool,
    pub mode: SubtitleMode,
}

/// Position of a download within a playlist.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct PlaylistRef {
    /// Playlist title (subfolder name, after [`safe_dir_name`]).
    pub title: String,
    /// Position in the playlist, starting at 1.
    pub index: u32,
    /// Number of playlist items (decides the digits of the index in the file name).
    pub count: u32,
}

/// Windows-valid folder name derived from a title: forbidden characters replaced with
/// `_`, no trailing dots or spaces, reserved names (`CON`, `NUL`, `COM1`…) avoided, at most
/// 80 characters. An empty title becomes "Playlist".
///
/// The name must come out of yt-dlp unchanged, because the finished file is accepted only inside
/// this folder: `$` and `%` are replaced too (yt-dlp expands environment variables in `-P`) and
/// "spaces" means all the Unicode ones (it strips them at the end of the path).
pub fn safe_dir_name(title: &str) -> String {
    const MAX_CHARS: usize = 80;
    let mut name: String = title
        .chars()
        .map(|c| {
            if c.is_control()
                || matches!(
                    c,
                    '<' | '>' | ':' | '"' | '/' | '\\' | '|' | '?' | '*' | '$' | '%'
                )
            {
                '_'
            } else {
                c
            }
        })
        .take(MAX_CHARS)
        .collect();
    let trimmed_len = name
        .trim_end_matches(|c: char| c == '.' || c.is_whitespace())
        .len();
    name.truncate(trimmed_len);
    let name = name.trim_start().to_owned();
    if name.is_empty() {
        return "Playlist".to_owned();
    }
    let stem = name
        .split('.')
        .next()
        .unwrap_or_default()
        .to_ascii_uppercase();
    let reserved = matches!(stem.as_str(), "CON" | "PRN" | "AUX" | "NUL")
        || ((stem.starts_with("COM") || stem.starts_with("LPT"))
            && stem.len() == 4
            && stem.as_bytes()[3].is_ascii_digit());
    if reserved { format!("_{name}") } else { name }
}

/// Index in the file name: at least 2 digits, more if the playlist is long (`007` out of 150 items).
pub fn playlist_index_prefix(playlist: &PlaylistRef) -> String {
    let width = playlist.count.max(playlist.index).to_string().len().max(2);
    format!("{:0width$}", playlist.index)
}

/// Filter of the Downloads list.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub enum DownloadFilter {
    #[default]
    All,
    /// Queued, analyzing, downloading, post-processing or paused.
    Active,
    /// Completed.
    Completed,
    /// Failed.
    Failed,
}

impl DownloadFilter {
    /// States included by the filter.
    pub fn statuses(self) -> &'static [DownloadStatus] {
        match self {
            Self::All => &DownloadStatus::ALL,
            Self::Active => &[
                DownloadStatus::Queued,
                DownloadStatus::Analyzing,
                DownloadStatus::Downloading,
                DownloadStatus::Postprocessing,
                DownloadStatus::Paused,
            ],
            Self::Completed => &[DownloadStatus::Done],
            Self::Failed => &[DownloadStatus::Error],
        }
    }
}

/// A page of the Downloads list (concrete type: specta 2.0-rc generics generate invalid TS). `next_cursor` goes into the next request; `None` = end.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct DownloadPage {
    pub items: Vec<DownloadRow>,
    pub next_cursor: Option<DownloadId>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn status_round_trips_through_its_database_value() {
        for status in DownloadStatus::ALL {
            assert_eq!(DownloadStatus::parse(status.as_str()), Some(status));
        }
        assert_eq!(DownloadStatus::parse("Queued"), None);
        assert_eq!(DownloadStatus::parse(""), None);
    }

    #[test]
    fn status_database_value_matches_json() {
        for status in DownloadStatus::ALL {
            let json = serde_json::to_string(&status).expect("serializable");
            assert_eq!(json, format!("\"{}\"", status.as_str()));
        }
    }

    #[test]
    fn safe_dir_name_handles_windows_rules() {
        assert_eq!(safe_dir_name("The best: 2024/25?"), "The best_ 2024_25_");
        assert_eq!(safe_dir_name("  Title. . "), "Title");
        assert_eq!(safe_dir_name(""), "Playlist");
        assert_eq!(safe_dir_name("..."), "Playlist");
        assert_eq!(safe_dir_name("con"), "_con");
        assert_eq!(safe_dir_name("COM1.txt"), "_COM1.txt");
        assert_eq!(safe_dir_name("COMPILATION"), "COMPILATION");
        assert_eq!(safe_dir_name("a\tb"), "a_b");
        assert_eq!(safe_dir_name("a\\b"), "a_b");
        assert_eq!(safe_dir_name(&"é".repeat(200)).chars().count(), 80);
    }

    /// yt-dlp expands variables and strips Unicode spaces in `-P`: the names must not change.
    #[test]
    fn safe_dir_name_is_left_alone_by_yt_dlp() {
        assert_eq!(safe_dir_name("A$$AP mix"), "A__AP mix");
        assert_eq!(safe_dir_name("%TEMP% ${HOME}"), "_TEMP_ _{HOME}");
        assert_eq!(safe_dir_name("Mix\u{a0}"), "Mix");
        assert_eq!(safe_dir_name("\u{3000}名前.\u{3000}\u{2003} ."), "名前");
        assert_eq!(safe_dir_name("\u{a0}\u{3000}"), "Playlist");
    }

    #[test]
    fn index_prefix_width_follows_the_playlist_size() {
        let r = |index, count| PlaylistRef {
            title: "p".to_owned(),
            index,
            count,
        };
        assert_eq!(playlist_index_prefix(&r(3, 9)), "03");
        assert_eq!(playlist_index_prefix(&r(7, 150)), "007");
        assert_eq!(playlist_index_prefix(&r(42, 5000)), "0042");
        assert_eq!(playlist_index_prefix(&r(120, 50)), "120");
    }

    #[test]
    fn download_id_is_a_plain_string_in_json() {
        let json = serde_json::to_string(&DownloadId("0192-abc".to_owned())).expect("serializable");
        assert_eq!(json, "\"0192-abc\"");
    }
}
