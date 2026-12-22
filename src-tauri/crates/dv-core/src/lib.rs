//! Domain types of downVID. This crate does no I/O, so everything is testable
//! deterministically.

pub mod auth;
pub mod choice;
pub mod download;
pub mod error;
pub mod media;
pub mod settings;
pub mod state;
pub mod subscription;

pub use auth::{Account, cookie_domain, cookie_matches, same_site};
pub use choice::{
    Analysis, AudioCodec, AudioOption, CodecPreference, Container, FormatChoices, FormatRequest,
    VideoCodec, VideoOption,
};
pub use download::{
    DownloadFilter, DownloadId, DownloadNotice, DownloadPage, DownloadProgress, DownloadRow,
    DownloadStatus, NewDownload, PlaylistRef, ProgressPhase, SubtitleMode, SubtitleRequest,
    playlist_index_prefix, safe_dir_name,
};
pub use error::{ErrorCode, UserError};
pub use media::{
    AnalyzeResult, DynamicRange, Format, MediaInfo, PlaylistEntry, PlaylistInfo, SubtitleTrack,
};
pub use settings::{Language, MAX_CONCURRENT, Settings, SettingsError, Theme};
pub use subscription::{NewSubscription, Subscription, SubscriptionChecked, SubscriptionId};

use serde::{Deserialize, Serialize};
use specta::Type;

/// Application info, returned by the `ping` command.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct AppInfo {
    pub name: String,
    pub version: String,
}

impl AppInfo {
    pub fn new(version: impl Into<String>) -> Self {
        Self {
            name: "downVID".to_owned(),
            version: version.into(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn app_info_serializes_camel_case() {
        let json = serde_json::to_string(&AppInfo::new("0.1.0")).expect("serializable");
        assert_eq!(json, r#"{"name":"downVID","version":"0.1.0"}"#);
    }
}
