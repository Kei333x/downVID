//! App settings.
//!
//! They are stored as a single JSON document (key `app` of the `settings` table). Fields missing
//! from a JSON saved by an earlier version take their default value (`#[serde(default)]`).

use serde::{Deserialize, Deserializer, Serialize};
use specta::Type;

use crate::choice::{CodecPreference, Container, FormatRequest};
use crate::download::SubtitleRequest;

/// Window theme.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub enum Theme {
    #[default]
    System,
    Light,
    Dark,
}

/// Interface language.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub enum Language {
    It,
    #[default]
    En,
}

/// yt-dlp update channel.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub enum YtDlpChannel {
    /// Stable releases (`yt-dlp/yt-dlp`).
    #[default]
    Stable,
    /// Nightly builds (`yt-dlp/yt-dlp-nightly-builds`).
    Nightly,
}

/// All settings the user can change.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase", default)]
#[allow(
    clippy::struct_excessive_bools,
    reason = "independent setting switches, one per UI option"
)]
pub struct Settings {
    /// Download folder; `None` = `%USERPROFILE%\Videos\downVID`.
    pub output_dir: Option<String>,
    /// Concurrent downloads, from 1 to [`MAX_CONCURRENT`].
    pub max_concurrent: u32,
    /// Automatically resume at startup the downloads interrupted on exit.
    pub resume_on_start: bool,
    /// yt-dlp filename template (e.g. `%(title).100s [%(id)s].%(ext)s`).
    #[serde(deserialize_with = "saved_filename_template")]
    #[specta(type = String)]
    pub filename_template: String,
    pub embed_metadata: bool,
    pub embed_thumbnail: bool,
    pub embed_chapters: bool,
    /// Speed limit per download in KiB/s; `None` = no limit.
    pub rate_limit_kib: Option<u32>,
    /// Proxy for yt-dlp (`http://`, `https://`, `socks5://`, `socks5h://`); `None` = none.
    pub proxy: Option<String>,
    /// Smart Mode: a pasted link (or a copied one, with [`Self::clipboard_watch`]) starts at once with
    /// [`Self::smart_request`], without a choice window.
    pub smart_mode: bool,
    pub smart_request: FormatRequest,
    pub smart_subtitles: Option<SubtitleRequest>,
    /// Watch the clipboard and offer copied links.
    pub clipboard_watch: bool,
    /// Windows notification when a download finishes or fails.
    pub notifications: bool,
    /// Start with Windows.
    pub autostart: bool,
    /// Closing the window keeps the app in the system tray.
    pub close_to_tray: bool,
    pub theme: Theme,
    pub language: Language,
    /// Automatically check for and install yt-dlp updates (at most once a day).
    pub auto_update_ytdlp: bool,
    /// Channel to update yt-dlp from.
    pub ytdlp_channel: YtDlpChannel,
}

/// Maximum number of concurrent downloads allowed.
pub const MAX_CONCURRENT: u32 = 10;

/// Default filename template. The title is limited to 100 characters (not bytes: yt-dlp fails when
/// it has to cut to bytes a title with half an emoji): a file name cannot exceed 255 characters
/// and, where Windows has no long paths, the whole path (also that of the partial files in the job
/// folder) cannot exceed 260. The id is never cut.
pub const DEFAULT_FILENAME_TEMPLATE: &str = "%(title).100s [%(id)s].%(ext)s";

/// Default of earlier versions, without the limit. Settings are saved in full, so whoever never
/// changed the template has this text saved.
const OLD_DEFAULT_FILENAME_TEMPLATE: &str = "%(title)s [%(id)s].%(ext)s";

/// Reads a saved template: exactly the old default becomes the current one.
fn saved_filename_template<'de, D: Deserializer<'de>>(de: D) -> Result<String, D::Error> {
    let template = String::deserialize(de)?;
    Ok(if template == OLD_DEFAULT_FILENAME_TEMPLATE {
        DEFAULT_FILENAME_TEMPLATE.to_owned()
    } else {
        template
    })
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            output_dir: None,
            max_concurrent: 3,
            resume_on_start: false,
            filename_template: DEFAULT_FILENAME_TEMPLATE.to_owned(),
            embed_metadata: true,
            embed_thumbnail: true,
            embed_chapters: true,
            rate_limit_kib: None,
            proxy: None,
            smart_mode: false,
            smart_request: FormatRequest::Video {
                max_height: Some(1080),
                max_fps: None,
                codec: CodecPreference::Any,
                hdr: false,
                container: Container::Mp4,
            },
            smart_subtitles: None,
            clipboard_watch: false,
            notifications: true,
            autostart: false,
            close_to_tray: true,
            theme: Theme::System,
            language: Language::En,
            auto_update_ytdlp: true,
            ytdlp_channel: YtDlpChannel::Stable,
        }
    }
}

/// An invalid setting, with the field and the reason (user-facing text, for the UI).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type, thiserror::Error)]
#[serde(rename_all = "camelCase")]
#[error("{field}: {message}")]
pub struct SettingsError {
    pub field: String,
    pub message: String,
}

impl Settings {
    /// Checks the values; returns all problems found (empty = valid).
    pub fn validate(&self) -> Vec<SettingsError> {
        let mut errors = Vec::new();
        let mut fail = |field: &str, message: &str| {
            errors.push(SettingsError {
                field: field.to_owned(),
                message: message.to_owned(),
            });
        };
        if !(1..=MAX_CONCURRENT).contains(&self.max_concurrent) {
            fail("maxConcurrent", "Choose a value from 1 to 10.");
        }
        if let Some(problem) = template_problem(&self.filename_template) {
            fail("filenameTemplate", problem);
        }
        if self.rate_limit_kib == Some(0) {
            fail("rateLimitKib", "The limit must be greater than zero.");
        }
        if let Some(proxy) = &self.proxy
            && !is_valid_proxy(proxy)
        {
            fail(
                "proxy",
                "Use an address like http://host:port or socks5://host:port.",
            );
        }
        if let Some(dir) = &self.output_dir
            && dir.trim().is_empty()
        {
            fail("outputDir", "The folder cannot be empty.");
        }
        if let Some(subs) = &self.smart_subtitles
            && subs.languages.iter().any(|l| {
                l.is_empty()
                    || !l
                        .chars()
                        .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
            })
        {
            fail("smartSubtitles", "Invalid language codes (e.g. it, en).");
        }
        errors
    }
}

/// The template must contain `%(ext)s`, cannot escape the folder (`..`, absolute path)
/// and cannot contain characters forbidden by Windows outside the `%(...)` fields.
fn template_problem(template: &str) -> Option<&'static str> {
    if template.trim().is_empty() {
        return Some("The template cannot be empty.");
    }
    if !template.contains("%(ext)s") {
        return Some("The template must contain %(ext)s.");
    }
    let parts: Vec<&str> = template.split(['/', '\\']).collect();
    if template.starts_with(['/', '\\'])
        || template.chars().nth(1) == Some(':')
        || parts.contains(&"..")
    {
        return Some("The template must stay inside the download folder.");
    }
    let literal: String = strip_fields(template);
    if literal
        .chars()
        .any(|c| matches!(c, '<' | '>' | ':' | '"' | '|' | '?' | '*') || c.is_control())
    {
        return Some("The template contains characters not allowed by Windows.");
    }
    None
}

/// Template text without the `%(...)x` fields.
fn strip_fields(template: &str) -> String {
    let mut out = String::new();
    let mut rest = template;
    while let Some(start) = rest.find("%(") {
        out.push_str(&rest[..start]);
        match rest[start..].find(')') {
            Some(end) => rest = &rest[start + end + 1..],
            None => return out,
        }
    }
    out.push_str(rest);
    out
}

fn is_valid_proxy(proxy: &str) -> bool {
    let lower = proxy.trim().to_ascii_lowercase();
    ["http://", "https://", "socks5://", "socks5h://"]
        .iter()
        .any(|scheme| lower.starts_with(scheme) && lower.len() > scheme.len())
        && !proxy.chars().any(char::is_whitespace)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defaults_are_valid() {
        assert!(Settings::default().validate().is_empty());
    }

    #[test]
    fn missing_fields_take_defaults() {
        let settings: Settings =
            serde_json::from_str(r#"{"maxConcurrent": 5}"#).expect("partial JSON");
        assert_eq!(settings.max_concurrent, 5);
        assert_eq!(
            settings.filename_template,
            Settings::default().filename_template
        );
        assert_eq!(settings.theme, Theme::System);
    }

    #[test]
    fn ytdlp_update_fields_default_and_camel_case() {
        // JSON saved by an earlier version: new fields take their defaults.
        let old: Settings =
            serde_json::from_str(r#"{"maxConcurrent": 2, "theme": "dark"}"#).expect("old JSON");
        assert!(old.auto_update_ytdlp);
        assert_eq!(old.ytdlp_channel, YtDlpChannel::Stable);

        let json = serde_json::to_value(Settings {
            auto_update_ytdlp: false,
            ytdlp_channel: YtDlpChannel::Nightly,
            ..Settings::default()
        })
        .expect("serialization");
        assert_eq!(json["autoUpdateYtdlp"], false);
        assert_eq!(json["ytdlpChannel"], "nightly");
        let back: Settings = serde_json::from_value(json).expect("round trip");
        assert!(!back.auto_update_ytdlp);
        assert_eq!(back.ytdlp_channel, YtDlpChannel::Nightly);
    }

    fn fields(settings: &Settings) -> Vec<String> {
        settings.validate().into_iter().map(|e| e.field).collect()
    }

    #[test]
    fn invalid_values_are_reported_per_field() {
        let mut s = Settings {
            max_concurrent: 0,
            rate_limit_kib: Some(0),
            proxy: Some("ftp://x".to_owned()),
            output_dir: Some("  ".to_owned()),
            ..Settings::default()
        };
        assert_eq!(
            fields(&s),
            ["maxConcurrent", "rateLimitKib", "proxy", "outputDir"]
        );
        s = Settings {
            max_concurrent: 11,
            ..Settings::default()
        };
        assert_eq!(fields(&s), ["maxConcurrent"]);
    }

    #[test]
    fn templates() {
        let ok = |t: &str| template_problem(t).is_none();
        assert!(ok("%(title)s.%(ext)s"));
        assert!(ok(
            "%(uploader)s/%(upload_date>%Y-%m-%d)s - %(title)s.%(ext)s"
        ));
        assert!(!ok(""));
        assert!(!ok("%(title)s.mp4"));
        assert!(!ok("../%(title)s.%(ext)s"));
        assert!(!ok("C:\\x\\%(title)s.%(ext)s"));
        assert!(!ok("/%(title)s.%(ext)s"));
        assert!(!ok("a?b %(title)s.%(ext)s"));
    }

    #[test]
    fn proxies() {
        assert!(is_valid_proxy("http://127.0.0.1:8080"));
        assert!(is_valid_proxy("SOCKS5H://host:1080"));
        assert!(!is_valid_proxy("http://"));
        assert!(!is_valid_proxy("127.0.0.1:8080"));
        assert!(!is_valid_proxy("http://a b"));
    }

    /// The old default is saved in the settings of whoever never touched it.
    #[test]
    fn old_default_template_becomes_the_current_one() {
        let load = |template: &str| -> String {
            let json = serde_json::json!({ "filenameTemplate": template });
            serde_json::from_value::<Settings>(json)
                .expect("settings")
                .filename_template
        };
        let current = Settings::default().filename_template;
        assert!(current.contains("%(title).100s") && current.contains("[%(id)s]"));
        assert!(template_problem(&current).is_none());
        assert_eq!(load("%(title)s [%(id)s].%(ext)s"), current);
        assert_eq!(load(&current), current);
        for custom in [
            "%(title)s.%(ext)s",
            "%(title)s [%(id)s].%(ext)s ",
            "x/%(title)s [%(id)s].%(ext)s",
        ] {
            assert_eq!(load(custom), custom);
        }
    }
}
