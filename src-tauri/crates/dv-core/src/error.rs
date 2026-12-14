//! Classification of the errors shown to the user.

use serde::{Deserialize, Serialize};
use specta::Type;

/// Error category, derived from the output of yt-dlp/ffmpeg.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub enum ErrorCode {
    /// Not available in the country.
    Geo,
    /// Private content.
    Private,
    /// Age restriction: a login is required.
    AgeRestricted,
    /// A login is required (subscription, members-only, restricted content).
    LoginRequired,
    /// Removed, nonexistent, account closed.
    Unavailable,
    /// Too many requests (HTTP 429) or anti-bot check.
    RateLimited,
    /// No network, timeout, connection dropped.
    Network,
    /// Live stream not started yet, or scheduled premiere.
    NotStarted,
    /// ffmpeg error while merging/converting.
    FfmpegFailed,
    /// URL not supported by any extractor.
    Unsupported,
    /// DRM-protected: not downloadable, by project design.
    Drm,
    /// Disk full.
    DiskFull,
    /// Cannot write the file: permissions, missing folder, path too long.
    WriteFailed,
    Unknown,
}

impl ErrorCode {
    /// Errors worth retrying automatically.
    pub fn is_retryable(self) -> bool {
        matches!(self, Self::Network | Self::RateLimited)
    }
}

/// Error ready for the UI.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct UserError {
    pub code: ErrorCode,
    /// User-facing message.
    pub message: String,
    /// Original error line (for details and logs).
    pub detail: Option<String>,
}
