//! Sidecar versions: comparison and parsing from the output of `--version` (pure functions).
//!
//! yt-dlp uses date-based versions: stable `YYYY.MM.DD` (sometimes `YYYY.MM.DD.N`), nightly
//! `YYYY.MM.DD.HHMMSS`. The comparison is numeric per component, with missing components
//! counted as 0 (`2026.10.26` < `2026.10.26.1`, `2026.10.26` = `2026.10.26.0`).
//!
//! An unreadable version is represented by `None`: `Option<Version>` already orders it before
//! any valid version, which is the intended rule ("unreadable = older").

use std::cmp::Ordering;
use std::fmt;

/// Numeric version made of dot-separated components.
#[derive(Debug, Clone)]
pub struct Version {
    parts: Vec<u64>,
    text: String,
}

impl Version {
    /// Parses a version `N(.N)*`. Empty or non-numeric components, or ones outside the `u64`
    /// range, make it unreadable.
    pub fn parse(text: &str) -> Option<Self> {
        let text = text.trim();
        if text.is_empty() {
            return None;
        }
        let parts = text
            .split('.')
            .map(|part| {
                if part.is_empty() || !part.bytes().all(|b| b.is_ascii_digit()) {
                    None
                } else {
                    part.parse::<u64>().ok()
                }
            })
            .collect::<Option<Vec<_>>>()?;
        Some(Self {
            parts,
            text: text.to_owned(),
        })
    }

    /// Original text (trimmed).
    pub fn as_str(&self) -> &str {
        &self.text
    }

    /// Numeric components.
    pub fn parts(&self) -> &[u64] {
        &self.parts
    }
}

impl fmt::Display for Version {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.text)
    }
}

impl Ord for Version {
    fn cmp(&self, other: &Self) -> Ordering {
        let len = self.parts.len().max(other.parts.len());
        (0..len)
            .map(|i| {
                let a = self.parts.get(i).copied().unwrap_or(0);
                let b = other.parts.get(i).copied().unwrap_or(0);
                a.cmp(&b)
            })
            .find(|ordering| ordering.is_ne())
            .unwrap_or(Ordering::Equal)
    }
}

impl PartialOrd for Version {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

impl PartialEq for Version {
    fn eq(&self, other: &Self) -> bool {
        self.cmp(other) == Ordering::Equal
    }
}

impl Eq for Version {}

/// True if `tag` is an acceptable yt-dlp release tag: `^[0-9]+(\.[0-9]+){2,3}$`.
pub fn is_valid_tag(tag: &str) -> bool {
    let parts: Vec<&str> = tag.split('.').collect();
    (3..=4).contains(&parts.len())
        && parts
            .iter()
            .all(|part| !part.is_empty() && part.bytes().all(|b| b.is_ascii_digit()))
}

/// Version from the output of `yt-dlp --version`: the first non-empty line.
pub fn parse_ytdlp_output(output: &str) -> Option<String> {
    output
        .lines()
        .map(str::trim)
        .find(|line| !line.is_empty())
        .map(str::to_owned)
}

/// Version from the output of `ffmpeg -version` / `ffprobe -version`:
/// `ffmpeg version <v> Copyright …` → `<v>` (the token after `version`).
pub fn parse_ffmpeg_output(output: &str) -> Option<String> {
    let line = output.lines().find(|line| !line.trim().is_empty())?;
    let mut tokens = line.split_whitespace();
    let _program = tokens.next()?;
    if tokens.next()? != "version" {
        return None;
    }
    tokens.next().map(str::to_owned)
}

/// Version from the output of `deno --version`: `deno <v> (…)` → `<v>`.
pub fn parse_deno_output(output: &str) -> Option<String> {
    let line = output.lines().find(|line| !line.trim().is_empty())?;
    let mut tokens = line.split_whitespace();
    if tokens.next()? != "deno" {
        return None;
    }
    tokens.next().map(str::to_owned)
}

#[cfg(test)]
#[allow(clippy::unwrap_used)] // `unwrap` is allowed in tests
mod tests {
    use super::*;

    fn v(text: &str) -> Option<Version> {
        Version::parse(text)
    }

    #[test]
    fn three_and_four_components() {
        assert!(v("2026.10.26") < v("2026.10.27"));
        assert!(v("2026.09.30") < v("2026.10.01"));
        assert!(v("2026.10.26") < v("2026.10.26.1"));
        assert!(v("2026.10.26.1") < v("2026.10.26.2"));
        assert!(v("2026.10.26.235959") < v("2026.10.27"));
        assert_eq!(v("2026.10.26"), v("2026.10.26.0"));
        assert_eq!(v("2026.01.02"), v("2026.1.2"));
    }

    #[test]
    fn nightly_vs_stable() {
        // A nightly from the same day is newer than that day's stable release.
        assert!(v("2026.10.26") < v("2026.10.26.123456"));
        assert!(v("2026.10.26.123456") < v("2026.10.27.000001"));
    }

    #[test]
    fn unreadable_is_older_than_any_valid() {
        for bad in [
            "",
            "  ",
            "abc",
            "2026..26",
            "2026.10.x",
            ".1",
            "1.",
            "v2026.10.26",
        ] {
            assert!(v(bad).is_none(), "{bad:?} should be unreadable");
            assert!(v(bad) < v("0.0.1"));
        }
        assert!(v("99999999999999999999999.1").is_none());
    }

    #[test]
    fn display_keeps_original_text() {
        assert_eq!(v(" 2026.01.02 \n").unwrap().to_string(), "2026.01.02");
        assert_eq!(v("2026.10.26.1").unwrap().parts(), [2026, 10, 26, 1]);
    }

    #[test]
    fn tags() {
        assert!(is_valid_tag("2026.10.26"));
        assert!(is_valid_tag("2026.10.26.1"));
        assert!(is_valid_tag("2026.10.26.235959"));
        for bad in [
            "",
            "2026.10",
            "2026.10.26.1.2",
            "v2026.10.26",
            "2026.10.26-1",
            "2026.10..26",
            "../../evil",
            "2026.10.26/x",
            "2026.10.26 ",
        ] {
            assert!(!is_valid_tag(bad), "{bad:?} should not be valid");
        }
    }

    #[test]
    fn ytdlp_output() {
        assert_eq!(
            parse_ytdlp_output("2026.10.26\n").as_deref(),
            Some("2026.10.26")
        );
        assert_eq!(
            parse_ytdlp_output("\r\n2026.10.26.123456\r\nwarning\r\n").as_deref(),
            Some("2026.10.26.123456")
        );
        assert_eq!(parse_ytdlp_output(""), None);
    }

    #[test]
    fn ffmpeg_output() {
        let out = "ffmpeg version 8.0-full_build-www.gyan.dev Copyright (c) 2000-2025 the FFmpeg developers\nbuilt with gcc 15.2.0\n";
        assert_eq!(
            parse_ffmpeg_output(out).as_deref(),
            Some("8.0-full_build-www.gyan.dev")
        );
        let out = "ffprobe version N-121000-g1234abcd-20251001 Copyright (c) 2007-2025\n";
        assert_eq!(
            parse_ffmpeg_output(out).as_deref(),
            Some("N-121000-g1234abcd-20251001")
        );
        assert_eq!(parse_ffmpeg_output("ffmpeg: command not found"), None);
        assert_eq!(parse_ffmpeg_output("ffmpeg version"), None);
        assert_eq!(parse_ffmpeg_output(""), None);
    }

    #[test]
    fn deno_output() {
        let out =
            "deno 2.5.4 (stable, release, x86_64-pc-windows-msvc)\nv8 14.0\ntypescript 5.9.2\n";
        assert_eq!(parse_deno_output(out).as_deref(), Some("2.5.4"));
        assert_eq!(parse_deno_output("node 20.0.0"), None);
        assert_eq!(parse_deno_output("deno"), None);
    }
}
