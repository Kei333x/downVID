//! Updating yt-dlp from GitHub.
//!
//! # Threat model
//! - **Authenticity**: comes from TLS to `github.com` and from the **fixed** repositories in
//!   [`Channel::repo`]. All URLs are built here: from the responses only the release tag is
//!   taken (validated with `^[0-9]+(\.[0-9]+){2,3}$`), never a URL. Download redirects (GitHub
//!   redirects to its object servers) are allowed only to `https`, at most [`MAX_REDIRECTS`].
//! - **Integrity**: the SHA-256 of `yt-dlp.exe`, read from `SHA2-256SUMS` of the same release,
//!   protects against corrupted or truncated downloads (not against a compromised GitHub, which
//!   could change both files). It is computed while streaming and compared **before** the
//!   downloaded file is ever run.
//! - **Resources**: size limits (`SHA2-256SUMS` ≤ 64 KiB, `yt-dlp.exe` ≤ 100 MB), checked both
//!   on `Content-Length` and during the stream, plus connect, read and total timeouts.
//! - **Local files**: whoever can write to `%LOCALAPPDATA%\downVID\bin` can already replace
//!   `yt-dlp.exe` directly, so the window between verifying and running the `.new` file (same
//!   folder) grants no extra power: there is no real TOCTOU to defend against.
//!
//! # Flow
//! 1. [`Updater::latest_tag`]: `HEAD https://github.com/<repo>/releases/latest` **without
//!    following the redirect**; the tag comes from the `Location` header (no API, no rate
//!    limit).
//! 2. [`apply_update`]: decides what to do (see [`plan_update`]), downloads `SHA2-256SUMS` and
//!    then `yt-dlp.exe` into `yt-dlp.exe.new` verifying its SHA-256, and installs it with
//!    [`crate::install`].

use std::path::{Path, PathBuf};
use std::time::Duration;

use futures_util::StreamExt;
use sha2::{Digest, Sha256};
use tokio::io::AsyncWriteExt;

use crate::install::{self, InstallError};
use crate::locate::{SearchDirs, Tool};
use crate::resolve::{Channel, InstalledYtDlp, YtDlpCopies, YtDlpPreference};
use crate::version::{Version, is_valid_tag};

/// Base of the real URLs.
pub const GITHUB_WEB: &str = "https://github.com";
/// Name of the yt-dlp Windows asset in the releases.
pub const ASSET_EXE: &str = "yt-dlp.exe";
/// Name of the file with the assets' SHA-256 hashes.
pub const ASSET_SUMS: &str = "SHA2-256SUMS";
/// Redirects allowed for a download (all `https`).
pub const MAX_REDIRECTS: usize = 10;
/// Default size limit for `SHA2-256SUMS`.
pub const MAX_SUMS_BYTES: u64 = 64 * 1024;
/// Default size limit for `yt-dlp.exe`.
pub const MAX_EXE_BYTES: u64 = 100 * 1024 * 1024;

const CONNECT_TIMEOUT: Duration = Duration::from_secs(15);
const READ_TIMEOUT: Duration = Duration::from_secs(30);
/// Total time for small requests (tag, `SHA2-256SUMS`).
const SMALL_TIMEOUT: Duration = Duration::from_secs(30);
/// Total time for `yt-dlp.exe` (about 18 MB, even on slow connections).
const EXE_TIMEOUT: Duration = Duration::from_secs(600);

/// Where to download from, with the size limits (injectable for tests).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UpdateSource {
    /// Base of the web URLs, without trailing `/` (real one: [`GITHUB_WEB`]).
    pub web_base: String,
    pub max_sums_bytes: u64,
    pub max_exe_bytes: u64,
}

impl UpdateSource {
    /// GitHub, with the default limits.
    pub fn github() -> Self {
        Self::with_base(GITHUB_WEB)
    }

    /// A different base (local server in tests), with the default limits.
    pub fn with_base(web_base: &str) -> Self {
        Self {
            web_base: web_base.trim_end_matches('/').to_owned(),
            max_sums_bytes: MAX_SUMS_BYTES,
            max_exe_bytes: MAX_EXE_BYTES,
        }
    }

    fn latest_url(&self, channel: Channel) -> String {
        format!("{}/{}/releases/latest", self.web_base, channel.repo())
    }

    fn asset_url(&self, channel: Channel, tag: &str, asset: &str) -> String {
        format!(
            "{}/{}/releases/download/{tag}/{asset}",
            self.web_base,
            channel.repo()
        )
    }
}

/// HTTP options from the app.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HttpOptions {
    /// Proxy from the settings (`http://`, `https://`, `socks5://`, `socks5h://`).
    pub proxy: Option<String>,
    /// E.g. `downVID/0.1.0 (Windows)`.
    pub user_agent: String,
}

/// Update errors.
#[derive(Debug, thiserror::Error)]
pub enum UpdateError {
    #[error("user components folder unavailable")]
    NoUserDir,
    #[error("invalid HTTP configuration (proxy?): {0}")]
    Client(#[source] reqwest::Error),
    #[error("network error: {0}")]
    Network(#[source] reqwest::Error),
    #[error("unexpected HTTP response from {url}: {status}")]
    HttpStatus { url: String, status: u16 },
    #[error("invalid release tag: {0:?}")]
    BadTag(String),
    #[error("{file} exceeds the limit of {limit} bytes")]
    TooLarge { file: &'static str, limit: u64 },
    #[error("SHA-256 of yt-dlp.exe not found in SHA2-256SUMS")]
    ChecksumMissing,
    #[error(
        "SHA-256 of yt-dlp.exe differs from the published one (expected {expected}, got {actual})"
    )]
    ChecksumMismatch { expected: String, actual: String },
    #[error(transparent)]
    Install(#[from] InstallError),
    #[error("I/O error on {path}: {source}")]
    Io {
        path: PathBuf,
        #[source]
        source: std::io::Error,
    },
}

impl UpdateError {
    /// True if the request got no HTTP response (network, DNS, TLS, timeout): in that case the
    /// time of the last check must not be updated.
    pub fn is_network(&self) -> bool {
        matches!(self, Self::Network(_))
    }
}

fn io_error(path: &Path) -> impl FnOnce(std::io::Error) -> UpdateError + '_ {
    move |source| UpdateError::Io {
        path: path.to_path_buf(),
        source,
    }
}

/// HTTP client for the update.
#[derive(Debug, Clone)]
pub struct Updater {
    source: UpdateSource,
    /// Does not follow redirects (used to read the tag).
    head_client: reqwest::Client,
    /// Follows at most [`MAX_REDIRECTS`] redirects, `https` only.
    download_client: reqwest::Client,
}

impl Updater {
    pub fn new(source: UpdateSource, options: &HttpOptions) -> Result<Self, UpdateError> {
        let build = |policy: reqwest::redirect::Policy| {
            let mut builder = reqwest::Client::builder()
                .user_agent(options.user_agent.clone())
                .connect_timeout(CONNECT_TIMEOUT)
                .read_timeout(READ_TIMEOUT)
                .redirect(policy);
            if let Some(proxy) = &options.proxy {
                builder = builder.proxy(reqwest::Proxy::all(proxy).map_err(UpdateError::Client)?);
            }
            builder.build().map_err(UpdateError::Client)
        };
        let head_client = build(reqwest::redirect::Policy::none())?;
        let download_client = build(reqwest::redirect::Policy::custom(
            |attempt| match check_redirect(attempt.previous().len(), attempt.url().scheme()) {
                Ok(()) => attempt.follow(),
                Err(reason) => attempt.error(reason),
            },
        ))?;
        Ok(Self {
            source,
            head_client,
            download_client,
        })
    }

    pub fn source(&self) -> &UpdateSource {
        &self.source
    }

    /// Tag of the channel's latest release, from the `Location` of `releases/latest`.
    pub async fn latest_tag(&self, channel: Channel) -> Result<String, UpdateError> {
        let url = self.source.latest_url(channel);
        let response = self
            .head_client
            .head(&url)
            .timeout(SMALL_TIMEOUT)
            .send()
            .await
            .map_err(UpdateError::Network)?;
        if !response.status().is_redirection() {
            return Err(UpdateError::HttpStatus {
                url,
                status: response.status().as_u16(),
            });
        }
        let location = response
            .headers()
            .get(reqwest::header::LOCATION)
            .and_then(|value| value.to_str().ok())
            .ok_or_else(|| UpdateError::BadTag(String::new()))?;
        tag_from_location(location)
    }

    /// Expected SHA-256 of `yt-dlp.exe` for the release `tag`.
    pub async fn expected_sha256(
        &self,
        channel: Channel,
        tag: &str,
    ) -> Result<[u8; 32], UpdateError> {
        check_tag(tag)?;
        let url = self.source.asset_url(channel, tag, ASSET_SUMS);
        let limit = self.source.max_sums_bytes;
        let response = self
            .get_checked(&url, ASSET_SUMS, limit, SMALL_TIMEOUT)
            .await?;
        let mut body = Vec::new();
        let mut stream = response.bytes_stream();
        while let Some(chunk) = stream.next().await {
            let chunk = chunk.map_err(UpdateError::Network)?;
            check_limit(body.len(), chunk.len(), ASSET_SUMS, limit)?;
            body.extend_from_slice(&chunk);
        }
        let text = String::from_utf8_lossy(&body);
        find_sha256(&text, ASSET_EXE).ok_or(UpdateError::ChecksumMissing)
    }

    /// Downloads `yt-dlp.exe` of the release `tag` into `dest` and verifies its SHA-256. On
    /// error (network, limit, SHA mismatch) `dest` is deleted. The file is **not** run.
    pub async fn download_verified(
        &self,
        channel: Channel,
        tag: &str,
        expected: &[u8; 32],
        dest: &Path,
    ) -> Result<(), UpdateError> {
        check_tag(tag)?;
        let result = self.download_to(channel, tag, expected, dest).await;
        if result.is_err() {
            let _ = tokio::fs::remove_file(dest).await;
        }
        result
    }

    async fn download_to(
        &self,
        channel: Channel,
        tag: &str,
        expected: &[u8; 32],
        dest: &Path,
    ) -> Result<(), UpdateError> {
        let url = self.source.asset_url(channel, tag, ASSET_EXE);
        let limit = self.source.max_exe_bytes;
        let response = self
            .get_checked(&url, ASSET_EXE, limit, EXE_TIMEOUT)
            .await?;
        let mut file = tokio::fs::File::create(dest)
            .await
            .map_err(io_error(dest))?;
        let mut hasher = Sha256::new();
        let mut total = 0usize;
        let mut stream = response.bytes_stream();
        while let Some(chunk) = stream.next().await {
            let chunk = chunk.map_err(UpdateError::Network)?;
            check_limit(total, chunk.len(), ASSET_EXE, limit)?;
            total += chunk.len();
            hasher.update(&chunk);
            file.write_all(&chunk).await.map_err(io_error(dest))?;
        }
        file.flush().await.map_err(io_error(dest))?;
        file.sync_all().await.map_err(io_error(dest))?;
        drop(file);
        let actual: [u8; 32] = hasher.finalize().into();
        if &actual != expected {
            return Err(UpdateError::ChecksumMismatch {
                expected: hex(expected),
                actual: hex(&actual),
            });
        }
        Ok(())
    }

    /// `GET url`: 2xx response with `Content-Length` (if present) within `limit`.
    async fn get_checked(
        &self,
        url: &str,
        file: &'static str,
        limit: u64,
        timeout: Duration,
    ) -> Result<reqwest::Response, UpdateError> {
        let response = self
            .download_client
            .get(url)
            .timeout(timeout)
            .send()
            .await
            .map_err(UpdateError::Network)?;
        if !response.status().is_success() {
            return Err(UpdateError::HttpStatus {
                url: url.to_owned(),
                status: response.status().as_u16(),
            });
        }
        if response.content_length().is_some_and(|len| len > limit) {
            return Err(UpdateError::TooLarge { file, limit });
        }
        Ok(response)
    }
}

/// Error if `received + chunk` bytes exceed `limit` (the stream is interrupted).
fn check_limit(
    received: usize,
    chunk: usize,
    file: &'static str,
    limit: u64,
) -> Result<(), UpdateError> {
    let total = u64::try_from(received.saturating_add(chunk)).unwrap_or(u64::MAX);
    if total > limit {
        Err(UpdateError::TooLarge { file, limit })
    } else {
        Ok(())
    }
}

/// Redirect policy for downloads: `previous` = URLs already visited (the original included),
/// i.e. the ordinal of the redirect; allowed only to `https` and up to [`MAX_REDIRECTS`].
pub fn check_redirect(previous: usize, scheme: &str) -> Result<(), &'static str> {
    if previous > MAX_REDIRECTS {
        Err("too many redirects")
    } else if scheme != "https" {
        Err("redirect to a non-https address")
    } else {
        Ok(())
    }
}

fn check_tag(tag: &str) -> Result<(), UpdateError> {
    if is_valid_tag(tag) {
        Ok(())
    } else {
        Err(UpdateError::BadTag(tag.to_owned()))
    }
}

/// Tag from a `Location` header of `releases/latest`
/// (`https://github.com/<repo>/releases/tag/<tag>`, also relative).
pub fn tag_from_location(location: &str) -> Result<String, UpdateError> {
    let bad = || UpdateError::BadTag(location.to_owned());
    let path = location.split(['?', '#']).next().unwrap_or_default();
    let (_, tag) = path.rsplit_once("/releases/tag/").ok_or_else(bad)?;
    if is_valid_tag(tag) {
        Ok(tag.to_owned())
    } else {
        Err(bad())
    }
}

/// SHA-256 of `file` in a `SHA2-256SUMS` (`<sha>  <file>` or `<sha> *<file>`, on any line).
pub fn find_sha256(sums: &str, file: &str) -> Option<[u8; 32]> {
    sums.lines().find_map(|line| {
        let mut tokens = line.split_whitespace();
        let hash = tokens.next()?;
        let name = tokens.next()?;
        if tokens.next().is_some() || name.trim_start_matches('*') != file {
            return None;
        }
        parse_hex32(hash)
    })
}

fn parse_hex32(text: &str) -> Option<[u8; 32]> {
    if text.len() != 64 {
        return None;
    }
    let mut out = [0u8; 32];
    for (i, byte) in out.iter_mut().enumerate() {
        *byte = u8::from_str_radix(text.get(i * 2..i * 2 + 2)?, 16).ok()?;
    }
    Some(out)
}

/// Lowercase hexadecimal.
pub fn hex(bytes: &[u8]) -> String {
    use std::fmt::Write;
    bytes
        .iter()
        .fold(String::with_capacity(bytes.len() * 2), |mut out, byte| {
            let _ = write!(out, "{byte:02x}");
            out
        })
}

/// What to do with the latest available version.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UpdatePlan {
    /// The copy in use is already the channel's latest.
    UpToDate,
    /// Install the latest version in the user folder.
    Install,
    /// The user copy is from another channel and the chosen channel's latest is older than the
    /// bundled copy: delete the user copy and go back to the bundled one.
    RemoveUserCopy,
}

/// Pure decision.
///
/// - User copy from a channel other than the chosen one: install the chosen channel's latest
///   **even if older** than the user copy; if it is also older than the bundled one, delete
///   the user copy.
/// - Otherwise install only if the latest is newer than the copy in use (the newer of bundled
///   and user).
pub fn plan_update(
    copies: &YtDlpCopies,
    preference: &YtDlpPreference,
    latest: &Version,
) -> UpdatePlan {
    let bundled = copies.bundled.as_ref().and_then(|(_, v)| v.as_ref());
    let user = copies.user.as_ref().map(|(_, v)| v.as_ref());
    if user.is_some() && preference.user_copy_off_channel() {
        return if bundled.is_some_and(|bundled| latest < bundled) {
            UpdatePlan::RemoveUserCopy
        } else {
            UpdatePlan::Install
        };
    }
    let current = bundled.max(user.flatten());
    if current.is_none_or(|current| latest > current) {
        UpdatePlan::Install
    } else {
        UpdatePlan::UpToDate
    }
}

/// Outcome of [`apply_update`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum UpdateAction {
    UpToDate,
    /// The given version was installed: this is the new information to save (`ytdlp_installed`).
    Installed(InstalledYtDlp),
    /// User copy deleted (the file no longer exists): the saved information must be cleared.
    RemovedUserCopy,
    /// The user copy should be deleted but it is the one the queue and subscriptions have been
    /// using since startup (or it could not be deleted): it stays where it is, the app marks it
    /// for deletion and does so in the next startup cleanup ([`install::startup_cleanup`]). The
    /// saved information must be **kept**: because its channel differs from the chosen one, the
    /// choice will not prefer it.
    RemovalDeferred,
}

/// Result of an update.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UpdateOutcome {
    pub action: UpdateAction,
    /// Version of the copy in use before (`None` if unreadable or absent).
    pub from: Option<String>,
    /// Version of the copy in use after.
    pub to: Option<String>,
    /// Leftover `.old` or `.new` files from before, deleted.
    pub cleaned: usize,
}

impl UpdateOutcome {
    /// True if the yt-dlp copy has changed, or will change at the next startup.
    pub fn updated(&self) -> bool {
        !matches!(self.action, UpdateAction::UpToDate)
    }
}

/// Performs the update to `latest_tag` (already read with [`Updater::latest_tag`]).
///
/// Must be called **one at a time** (the caller holds a mutex): cleans leftover `.old`/`.new`
/// files, decides with [`plan_update`], downloads and verifies, installs with
/// [`install::install_ytdlp`].
///
/// `in_use` is the path of the yt-dlp that the queue and subscriptions have been using since
/// startup: if it is the user copy and the plan is to delete it, the deletion is deferred
/// ([`UpdateAction::RemovalDeferred`]).
pub async fn apply_update(
    updater: &Updater,
    dirs: &SearchDirs,
    preference: &YtDlpPreference,
    latest_tag: &str,
    in_use: Option<&Path>,
) -> Result<UpdateOutcome, UpdateError> {
    check_tag(latest_tag)?;
    let latest =
        Version::parse(latest_tag).ok_or_else(|| UpdateError::BadTag(latest_tag.to_owned()))?;
    let user_bin = dirs.user_bin.as_deref().ok_or(UpdateError::NoUserDir)?;
    tokio::fs::create_dir_all(user_bin)
        .await
        .map_err(io_error(user_bin))?;
    let cleaned = install::cleanup_leftovers(user_bin);

    let copies = YtDlpCopies::probe(dirs, preference.bundled_version.as_ref()).await;
    let from = copies
        .choose(preference)
        .and_then(|choice| choice.version)
        .map(|version| version.to_string());
    let bundled_version = copies
        .bundled
        .as_ref()
        .and_then(|(_, version)| version.as_ref())
        .map(ToString::to_string);

    let action = match plan_update(&copies, preference, &latest) {
        UpdatePlan::UpToDate => UpdateAction::UpToDate,
        UpdatePlan::RemoveUserCopy => {
            let user_copy = user_bin.join(Tool::YtDlp.file_name());
            let action = if in_use.is_some_and(|path| path == user_copy) {
                UpdateAction::RemovalDeferred
            } else {
                install::remove_user_copy(user_bin).await?;
                if user_copy.exists() {
                    UpdateAction::RemovalDeferred
                } else {
                    UpdateAction::RemovedUserCopy
                }
            };
            return Ok(UpdateOutcome {
                action,
                from,
                to: bundled_version,
                cleaned,
            });
        }
        UpdatePlan::Install => {
            let expected = updater
                .expected_sha256(preference.channel, latest_tag)
                .await?;
            let staged = user_bin.join(install::staged_name());
            updater
                .download_verified(preference.channel, latest_tag, &expected, &staged)
                .await?;
            install::install_ytdlp(user_bin, &staged, latest_tag, dirs.runtime.as_deref()).await?;
            UpdateAction::Installed(InstalledYtDlp {
                version: latest_tag.to_owned(),
                channel: preference.channel,
            })
        }
    };
    let to = match &action {
        UpdateAction::Installed(installed) => Some(installed.version.clone()),
        _ => from.clone(),
    };
    Ok(UpdateOutcome {
        action,
        from,
        to,
        cleaned,
    })
}

/// Path of the user copy of yt-dlp.
pub fn user_ytdlp_path(dirs: &SearchDirs) -> Option<PathBuf> {
    dirs.user_bin
        .as_deref()
        .map(|dir| dir.join(Tool::YtDlp.file_name()))
}

#[cfg(test)]
#[allow(clippy::unwrap_used)] // `unwrap` is allowed in tests
mod tests {
    use super::*;

    #[test]
    fn tag_from_valid_location() {
        assert_eq!(
            tag_from_location("https://github.com/yt-dlp/yt-dlp/releases/tag/2026.10.26").unwrap(),
            "2026.10.26"
        );
        assert_eq!(
            tag_from_location(
                "https://github.com/yt-dlp/yt-dlp-nightly-builds/releases/tag/2026.10.26.123456"
            )
            .unwrap(),
            "2026.10.26.123456"
        );
        assert_eq!(
            tag_from_location("/yt-dlp/yt-dlp/releases/tag/2026.10.26.1?x=1#y").unwrap(),
            "2026.10.26.1"
        );
    }

    #[test]
    fn tag_from_malformed_location() {
        for bad in [
            "",
            "https://github.com/yt-dlp/yt-dlp/releases",
            "https://github.com/yt-dlp/yt-dlp/releases/tag/",
            "https://github.com/yt-dlp/yt-dlp/releases/tag/v2026.10.26",
            "https://github.com/yt-dlp/yt-dlp/releases/tag/2026.10",
            "https://github.com/yt-dlp/yt-dlp/releases/tag/2026.10.26/../../x",
            "https://github.com/yt-dlp/yt-dlp/releases/tag/2026.10.26%2F..",
            "https://evil.example/releases/tag/latest",
        ] {
            assert!(
                matches!(tag_from_location(bad), Err(UpdateError::BadTag(_))),
                "{bad:?}"
            );
        }
    }

    const SHA_A: &str = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";
    const SHA_B: &str = "fedcba9876543210fedcba9876543210fedcba9876543210fedcba9876543210";

    #[test]
    fn sums_with_many_lines() {
        let sums = format!(
            "{SHA_B}  yt-dlp\n{SHA_B}  yt-dlp.tar.gz\n{SHA_A}  yt-dlp.exe\n{SHA_B}  yt-dlp_x86.exe\n"
        );
        assert_eq!(hex(&find_sha256(&sums, "yt-dlp.exe").unwrap()), SHA_A);
    }

    #[test]
    fn sums_line_in_the_middle_crlf_and_binary_marker() {
        let sums =
            format!("{SHA_B}  yt-dlp_linux\r\n{SHA_A} *yt-dlp.exe\r\n{SHA_B}  yt-dlp_macos\r\n");
        assert_eq!(hex(&find_sha256(&sums, "yt-dlp.exe").unwrap()), SHA_A);
        // The first and last names must not be confused with prefixes or suffixes.
        let sums =
            format!("{SHA_B}  yt-dlp.exe.zip\n{SHA_B}  old-yt-dlp.exe\n{SHA_A}  yt-dlp.exe\n");
        assert_eq!(hex(&find_sha256(&sums, "yt-dlp.exe").unwrap()), SHA_A);
    }

    #[test]
    fn sums_line_missing_or_bad() {
        let sums = format!("{SHA_B}  yt-dlp\n{SHA_B}  yt-dlp_x86.exe\n");
        assert_eq!(find_sha256(&sums, "yt-dlp.exe"), None);
        assert_eq!(find_sha256("zz  yt-dlp.exe\n", "yt-dlp.exe"), None);
        let short = &SHA_A[..62];
        assert_eq!(
            find_sha256(&format!("{short}  yt-dlp.exe"), "yt-dlp.exe"),
            None
        );
        let non_hex = format!("{}gg", &SHA_A[..62]);
        assert_eq!(
            find_sha256(&format!("{non_hex}  yt-dlp.exe"), "yt-dlp.exe"),
            None
        );
        assert_eq!(find_sha256("", "yt-dlp.exe"), None);
    }

    #[test]
    fn redirect_policy() {
        // `previous` includes the original URL: the first redirect has `previous == 1`.
        for previous in 1..=MAX_REDIRECTS {
            assert_eq!(check_redirect(previous, "https"), Ok(()), "{previous}");
        }
        assert_eq!(
            check_redirect(MAX_REDIRECTS + 1, "https"),
            Err("too many redirects")
        );
        assert!(check_redirect(1, "http").is_err());
        assert!(check_redirect(1, "file").is_err());
    }

    #[test]
    fn hex_roundtrip() {
        assert_eq!(hex(&parse_hex32(SHA_A).unwrap()), SHA_A);
        assert_eq!(
            hex(&parse_hex32(&SHA_A.to_uppercase()).unwrap()),
            SHA_A,
            "uppercase accepted"
        );
    }

    fn copies(bundled: Option<&str>, user: Option<&str>) -> YtDlpCopies {
        YtDlpCopies {
            bundled: bundled.map(|v| (PathBuf::from("b"), Version::parse(v))),
            user: user.map(|v| (PathBuf::from("u"), Version::parse(v))),
        }
    }

    fn pref(channel: Channel, installed: Option<Channel>) -> YtDlpPreference {
        YtDlpPreference {
            channel,
            installed: installed.map(|channel| InstalledYtDlp {
                version: String::new(),
                channel,
            }),
            bundled_version: None,
        }
    }

    fn plan(copies: &YtDlpCopies, preference: &YtDlpPreference, latest: &str) -> UpdatePlan {
        plan_update(copies, preference, &Version::parse(latest).unwrap())
    }

    #[test]
    fn plan_same_channel() {
        let stable = pref(Channel::Stable, Some(Channel::Stable));
        let c = copies(Some("2026.10.01"), None);
        assert_eq!(plan(&c, &stable, "2026.10.26"), UpdatePlan::Install);
        assert_eq!(plan(&c, &stable, "2026.10.01"), UpdatePlan::UpToDate);
        assert_eq!(plan(&c, &stable, "2026.09.01"), UpdatePlan::UpToDate);
        let c = copies(Some("2026.10.01"), Some("2026.10.26"));
        assert_eq!(plan(&c, &stable, "2026.10.26"), UpdatePlan::UpToDate);
        assert_eq!(plan(&c, &stable, "2026.10.26.1"), UpdatePlan::Install);
        // No readable copy: install.
        assert_eq!(
            plan(&copies(Some("broken"), None), &stable, "2026.10.26"),
            UpdatePlan::Install
        );
        assert_eq!(
            plan(&copies(None, None), &stable, "2026.10.26"),
            UpdatePlan::Install
        );
    }

    #[test]
    fn plan_channel_switch() {
        // User copy is nightly, switching back to stable: the latest stable is older than the
        // nightly but must be installed anyway.
        let to_stable = pref(Channel::Stable, Some(Channel::Nightly));
        let c = copies(Some("2026.10.01"), Some("2026.10.26.123456"));
        assert_eq!(plan(&c, &to_stable, "2026.10.26"), UpdatePlan::Install);
        // Equal to the bundled copy: not "older", install.
        assert_eq!(plan(&c, &to_stable, "2026.10.01"), UpdatePlan::Install);
        // Older than the bundled copy too: remove the user copy.
        assert_eq!(
            plan(&c, &to_stable, "2026.09.01"),
            UpdatePlan::RemoveUserCopy
        );
        // From stable to nightly.
        let to_nightly = pref(Channel::Nightly, Some(Channel::Stable));
        let c = copies(Some("2026.10.01"), Some("2026.10.26"));
        assert_eq!(
            plan(&c, &to_nightly, "2026.10.20.010101"),
            UpdatePlan::Install
        );
        // Without a user copy the channel switch does not matter: normal comparison.
        let c = copies(Some("2026.10.01"), None);
        assert_eq!(plan(&c, &to_stable, "2026.09.01"), UpdatePlan::UpToDate);
    }
}
