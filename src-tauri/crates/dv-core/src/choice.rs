//! Choices presented to the user, and the format request to translate into yt-dlp arguments.

use serde::{Deserialize, Serialize};
use specta::Type;

use crate::media::DynamicRange;

/// Video codec family, for preference and display.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub enum VideoCodec {
    Avc,
    Vp9,
    Av1,
    Hevc,
    Other,
}

/// Audio codec family.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub enum AudioCodec {
    Aac,
    Opus,
    Vorbis,
    Mp3,
    Flac,
    Other,
}

/// The user's video codec preference.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub enum CodecPreference {
    /// Any codec, favouring quality.
    #[default]
    Any,
    /// H.264: maximum compatibility (TVs, old players).
    Avc,
    Vp9,
    Av1,
}

/// Container of the final file.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub enum Container {
    Mp4,
    Mkv,
    Webm,
    Mp3,
    M4a,
    Opus,
    Ogg,
    Flac,
    Wav,
}

impl Container {
    pub fn is_audio_only(self) -> bool {
        matches!(
            self,
            Self::Mp3 | Self::M4a | Self::Opus | Self::Ogg | Self::Flac | Self::Wav
        )
    }

    /// Name used by yt-dlp (`--merge-output-format`, `--audio-format`).
    pub fn as_ytdlp(self) -> &'static str {
        match self {
            Self::Mp4 => "mp4",
            Self::Mkv => "mkv",
            Self::Webm => "webm",
            Self::Mp3 => "mp3",
            Self::M4a => "m4a",
            Self::Opus => "opus",
            Self::Ogg => "vorbis",
            Self::Flac => "flac",
            Self::Wav => "wav",
        }
    }
}

/// A row of the "video quality" list in the analysis window.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct VideoOption {
    /// UI-ready label, e.g. "2160p60 HDR".
    pub label: String,
    pub height: u32,
    pub fps: Option<f64>,
    pub dynamic_range: DynamicRange,
    pub codec: VideoCodec,
    /// `format_id` of the video stream chosen for this row.
    pub video_format_id: String,
    /// `format_id` of the audio to merge (`None` if the format already contains audio).
    pub audio_format_id: Option<String>,
    /// Estimated size of the result (video + audio), in bytes.
    #[specta(type = Option<f64>)]
    pub estimated_size: Option<u64>,
}

/// A row of the "audio quality" list.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct AudioOption {
    /// UI-ready label, e.g. "Opus 160 kbit/s".
    pub label: String,
    pub codec: AudioCodec,
    pub abr: Option<f64>,
    pub format_id: String,
    pub language: Option<String>,
    #[specta(type = Option<f64>)]
    pub estimated_size: Option<u64>,
}

/// Grouped options to show for a `MediaInfo`.
/// Order: from best quality to worst.
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct FormatChoices {
    pub video: Vec<VideoOption>,
    pub audio: Vec<AudioOption>,
}

/// What the user wants to download: translated into yt-dlp `-f`/`-S`/`-x`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Type)]
#[serde(
    tag = "mode",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
pub enum FormatRequest {
    /// Video with limits and preferences (presets, Smart Mode).
    Video {
        max_height: Option<u32>,
        max_fps: Option<u32>,
        codec: CodecPreference,
        /// `true`: prefer HDR if available. `false`: SDR only.
        hdr: bool,
        container: Container,
    },
    /// Audio only, converted to the given container.
    Audio {
        container: Container,
        /// Target bitrate in kbit/s for lossy formats (`None` = best).
        bitrate_k: Option<u32>,
    },
    /// Exact formats picked from the list (`VideoOption`/`AudioOption`).
    Exact {
        video_format_id: Option<String>,
        audio_format_id: Option<String>,
        container: Container,
    },
}

impl FormatRequest {
    /// Container the final file will really have. A container that is inconsistent with the
    /// requested streams is a UI mistake, not the user's, and is corrected instead of failing:
    /// - with a video stream (`Video`, `Exact` with a video id or no id) an audio container becomes MP4;
    /// - audio only (`Audio`, `Exact` with only an audio id) a video container becomes M4A.
    ///
    /// This is the single definition: both the translation into yt-dlp arguments and the check
    /// of the downloaded file use it.
    #[must_use]
    pub fn effective_container(&self) -> Container {
        let (has_video, container) = match self {
            Self::Video { container, .. } => (true, *container),
            Self::Audio { container, .. } => (false, *container),
            // With no id at all, the request translates like a `Video` with no limits.
            Self::Exact {
                video_format_id,
                audio_format_id,
                container,
            } => (
                video_format_id.is_some() || audio_format_id.is_none(),
                *container,
            ),
        };
        match (has_video, container.is_audio_only()) {
            (true, true) => Container::Mp4,
            (false, false) => Container::M4a,
            _ => container,
        }
    }
}

/// Full response of `analyze_url`: the result and, for a single item,
/// the options already grouped for the choice window.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct Analysis {
    pub result: crate::media::AnalyzeResult,
    pub choices: Option<FormatChoices>,
}

#[cfg(test)]
mod tests {
    use super::*;

    fn exact(video: Option<&str>, audio: Option<&str>, container: Container) -> FormatRequest {
        FormatRequest::Exact {
            video_format_id: video.map(str::to_owned),
            audio_format_id: audio.map(str::to_owned),
            container,
        }
    }

    #[test]
    fn exact_video_with_audio_container_becomes_mp4() {
        assert_eq!(
            exact(Some("137"), Some("140"), Container::Mp3).effective_container(),
            Container::Mp4
        );
        assert_eq!(
            exact(Some("137"), None, Container::M4a).effective_container(),
            Container::Mp4
        );
    }

    #[test]
    fn exact_audio_only_with_video_container_becomes_m4a() {
        assert_eq!(
            exact(None, Some("140"), Container::Mkv).effective_container(),
            Container::M4a
        );
    }

    #[test]
    fn coherent_containers_are_kept() {
        assert_eq!(
            exact(Some("137"), Some("140"), Container::Mkv).effective_container(),
            Container::Mkv
        );
        assert_eq!(
            exact(None, Some("140"), Container::Flac).effective_container(),
            Container::Flac
        );
        let video = FormatRequest::Video {
            max_height: None,
            max_fps: None,
            codec: CodecPreference::Any,
            hdr: false,
            container: Container::Wav,
        };
        assert_eq!(video.effective_container(), Container::Mp4);
        let audio = FormatRequest::Audio {
            container: Container::Webm,
            bitrate_k: None,
        };
        assert_eq!(audio.effective_container(), Container::M4a);
    }
}
