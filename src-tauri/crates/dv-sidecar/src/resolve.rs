//! Installed versions and choice of the yt-dlp copy to use.
//!
//! [`SearchDirs::locate`] always gives precedence to the user copy. For yt-dlp, which the app
//! updates by itself, a comparison is needed instead: [`resolve_ytdlp`] runs `--version` on the
//! bundled copy and on the user copy **in parallel** and uses the user copy only if it is newer
//! (and if its channel is the chosen one: see [`YtDlpPreference`]).
//!
//! yt-dlp for Windows is a `PyInstaller` executable and `--version` takes 1–2 s: the versions
//! read are kept in a process-wide cache keyed by path + modification time + size, so a replaced
//! copy (same path, different file) is read again.

use std::collections::HashMap;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::{LazyLock, Mutex, PoisonError};
use std::time::{Duration, SystemTime};

use crate::locate::{SearchDirs, Tool};
use crate::process::{CommandSpec, ExitInfo, OutputLine, ProcessError, RunningProcess};
use crate::version::{Version, parse_deno_output, parse_ffmpeg_output, parse_ytdlp_output};

/// Maximum time for `--version` (yt-dlp `PyInstaller`, antivirus on first launch).
pub const VERSION_TIMEOUT: Duration = Duration::from_secs(15);

/// yt-dlp channel.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Channel {
    Stable,
    Nightly,
}

impl Channel {
    /// Fixed GitHub repository of the channel.
    pub fn repo(self) -> &'static str {
        match self {
            Self::Stable => "yt-dlp/yt-dlp",
            Self::Nightly => "yt-dlp/yt-dlp-nightly-builds",
        }
    }
}

/// User copy installed by the app: version and channel (`ytdlp_installed` key of the
/// `settings` table, saved by the app).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InstalledYtDlp {
    pub version: String,
    pub channel: Channel,
}

/// Preferences driving the choice of the yt-dlp copy.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct YtDlpPreference {
    /// Channel chosen in the settings.
    pub channel: Channel,
    /// What the app knows about the user copy; `None` = no information (the copy, if it
    /// exists, is judged by version only).
    pub installed: Option<InstalledYtDlp>,
    /// Known version of the bundled copy (from the app: `sidecars.lock.json`). If present,
    /// `--version` is not run on the bundled copy; `None` = read by running it.
    pub bundled_version: Option<Version>,
}

impl YtDlpPreference {
    /// True if the user copy is from a different channel than the chosen one: it must not be preferred.
    pub fn user_copy_off_channel(&self) -> bool {
        self.installed
            .as_ref()
            .is_some_and(|installed| installed.channel != self.channel)
    }
}

/// Chosen yt-dlp copy, with the version read.
#[derive(Debug, Clone)]
pub struct YtDlpChoice {
    pub path: PathBuf,
    pub version: Option<Version>,
    /// True if it is the copy in `%LOCALAPPDATA%\downVID\bin`.
    pub user_copy: bool,
}

/// The two yt-dlp copies with their versions (read in parallel).
#[derive(Debug, Clone, Default)]
pub struct YtDlpCopies {
    /// Bundled copy next to the executable, if it exists.
    pub bundled: Option<(PathBuf, Option<Version>)>,
    /// User copy, if it exists.
    pub user: Option<(PathBuf, Option<Version>)>,
}

impl YtDlpCopies {
    /// Finds the copies and reads their versions, in parallel. With a known `bundled_version`
    /// the bundled copy is not run: `--version` runs only on the user copy, if it exists.
    pub async fn probe(dirs: &SearchDirs, bundled_version: Option<&Version>) -> Self {
        let bundled = existing(dirs.exe_dir.as_deref());
        let user = existing(dirs.user_bin.as_deref());
        let runtime = dirs.runtime.as_deref();
        let bundled_probe = async {
            match bundled_version {
                Some(known) => Some(known.clone()),
                None => maybe_ytdlp_version(bundled.as_deref(), runtime).await,
            }
        };
        let (bundled_version, user_version) =
            tokio::join!(bundled_probe, maybe_ytdlp_version(user.as_deref(), runtime));
        Self {
            bundled: bundled.map(|path| (path, bundled_version)),
            user: user.map(|path| (path, user_version)),
        }
    }

    /// Copy to use: the user copy only if it is newer than the bundled one (an unreadable
    /// version counts as older than any valid one) and from the chosen channel. Without a
    /// bundled copy the user copy is used whatever it is.
    pub fn choose(&self, preference: &YtDlpPreference) -> Option<YtDlpChoice> {
        let bundled = self.bundled.as_ref().map(|(path, version)| YtDlpChoice {
            path: path.clone(),
            version: version.clone(),
            user_copy: false,
        });
        let user = self.user.as_ref().map(|(path, version)| YtDlpChoice {
            path: path.clone(),
            version: version.clone(),
            user_copy: true,
        });
        match (bundled, user) {
            (Some(bundled), Some(user)) => {
                if !preference.user_copy_off_channel() && user.version > bundled.version {
                    Some(user)
                } else {
                    Some(bundled)
                }
            }
            (bundled, user) => bundled.or(user),
        }
    }
}

fn existing(dir: Option<&Path>) -> Option<PathBuf> {
    dir.map(|dir| dir.join(Tool::YtDlp.file_name()))
        .filter(|path| path.is_file())
}

async fn maybe_ytdlp_version(path: Option<&Path>, runtime: Option<&Path>) -> Option<Version> {
    match path {
        Some(path) => ytdlp_version(path, runtime).await,
        None => None,
    }
}

/// Path of the yt-dlp to use (see [`YtDlpCopies::choose`]); `None` if there is none.
pub async fn resolve_ytdlp(dirs: &SearchDirs, preference: &YtDlpPreference) -> Option<PathBuf> {
    YtDlpCopies::probe(dirs, preference.bundled_version.as_ref())
        .await
        .choose(preference)
        .map(|choice| choice.path)
}

/// yt-dlp version at `path` (from the cache if the file has not changed). `runtime` as in
/// [`tool_version`].
pub async fn ytdlp_version(path: &Path, runtime: Option<&Path>) -> Option<Version> {
    tool_version(Tool::YtDlp, path, runtime)
        .await
        .and_then(|text| Version::parse(&text))
}

/// Arguments to read the yt-dlp version: no user configuration and no plugins
/// (a plugin in a standard folder would be run even just for `--version`).
pub(crate) const YTDLP_VERSION_ARGS: &[&str] =
    &["--ignore-config", "--no-plugin-dirs", "--version"];

/// Cache key: the file is "the same" if path, modification time and size all match.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
struct CacheKey {
    path: PathBuf,
    modified: Option<SystemTime>,
    len: u64,
}

/// Versions read, global to the process. A `None` value = program exited with code 0 but the
/// version is unreadable (this is remembered too: running it again would give the same result).
static VERSION_CACHE: LazyLock<Mutex<HashMap<CacheKey, Option<String>>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));

fn cache_key(path: &Path) -> Option<CacheKey> {
    let metadata = std::fs::metadata(path).ok()?;
    Some(CacheKey {
        path: path.to_path_buf(),
        modified: metadata.modified().ok(),
        len: metadata.len(),
    })
}

/// Version (text) of the sidecar `tool` at `path`, from the cache if the file has not changed.
/// `runtime` is the `TEMP` of the process ([`SearchDirs::runtime`]).
///
/// Only runs that exited with code 0 enter the cache; start errors, timeouts and non-zero
/// codes (which may be transient, e.g. antivirus) do not: the next call tries again.
pub async fn tool_version(tool: Tool, path: &Path, runtime: Option<&Path>) -> Option<String> {
    let key = cache_key(path)?;
    if let Some(cached) = VERSION_CACHE
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .get(&key)
    {
        return cached.clone();
    }
    let flags: &[&str] = match tool {
        Tool::YtDlp => YTDLP_VERSION_ARGS,
        Tool::Deno => &["--version"],
        Tool::Ffmpeg | Tool::Ffprobe => &["-version"],
    };
    let (exit, stdout) = run_capture(path, flags, runtime, VERSION_TIMEOUT)
        .await
        .ok()?;
    // Only an exit with code 0 enters the cache (even with unreadable output, which would stay
    // so if run again). A non-zero code, a kill or a timeout may be transient: no caching, the
    // next call tries again.
    if !exit.success() {
        return None;
    }
    let version = match tool {
        Tool::YtDlp => parse_ytdlp_output(&stdout),
        Tool::Ffmpeg | Tool::Ffprobe => parse_ffmpeg_output(&stdout),
        Tool::Deno => parse_deno_output(&stdout),
    };
    // The file may have changed during the run: store only if it is still the same.
    if cache_key(path).as_ref() == Some(&key) {
        VERSION_CACHE
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .insert(key, version.clone());
    }
    version
}

/// Runs `program args` with `runtime` as `TEMP` (the user's one if it cannot be created) and
/// returns the outcome and stdout (lines joined by `\n`).
pub(crate) async fn run_capture(
    program: &Path,
    args: &[&str],
    runtime: Option<&Path>,
    timeout: Duration,
) -> Result<(ExitInfo, String), ProcessError> {
    let mut spec = CommandSpec::new(program).timeout(timeout);
    for arg in args {
        spec = spec.arg(arg);
    }
    if let Some(dir) = runtime
        && tokio::fs::create_dir_all(dir).await.is_ok()
    {
        spec = spec.env("TEMP", dir).env("TMP", dir);
    }
    let mut process = RunningProcess::spawn(spec).await?;
    let mut stdout = String::new();
    while let Some(line) = process.next_line().await {
        if let OutputLine::Stdout(text) = line {
            stdout.push_str(&text);
            stdout.push('\n');
        }
    }
    let exit = process.wait().await?;
    Ok((exit, stdout))
}

/// Spawn error with the OS error code, if any.
pub(crate) fn spawn_os_error(error: &ProcessError) -> Option<&io::Error> {
    match error {
        ProcessError::SpawnFailed { source, .. } => Some(source),
        ProcessError::JobObject(_) | ProcessError::Io(_) | ProcessError::ProgramNotFound(_) => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ytdlp_version_runs_without_config_and_plugins() {
        assert_eq!(
            YTDLP_VERSION_ARGS,
            ["--ignore-config", "--no-plugin-dirs", "--version"]
        );
    }

    fn copies(bundled: Option<&str>, user: Option<&str>) -> YtDlpCopies {
        YtDlpCopies {
            bundled: bundled.map(|v| (PathBuf::from("exe/yt-dlp.exe"), Version::parse(v))),
            user: user.map(|v| (PathBuf::from("user/yt-dlp.exe"), Version::parse(v))),
        }
    }

    fn pref(channel: Channel, installed: Option<Channel>) -> YtDlpPreference {
        YtDlpPreference {
            channel,
            installed: installed.map(|channel| InstalledYtDlp {
                version: "x".to_owned(),
                channel,
            }),
            bundled_version: None,
        }
    }

    fn chosen_user(copies: &YtDlpCopies, preference: &YtDlpPreference) -> Option<bool> {
        copies.choose(preference).map(|choice| choice.user_copy)
    }

    #[test]
    fn user_copy_only_if_newer() {
        let stable = pref(Channel::Stable, Some(Channel::Stable));
        assert_eq!(
            chosen_user(&copies(Some("2026.10.01"), Some("2026.10.26")), &stable),
            Some(true)
        );
        assert_eq!(
            chosen_user(&copies(Some("2026.10.26"), Some("2026.10.01")), &stable),
            Some(false)
        );
        assert_eq!(
            chosen_user(&copies(Some("2026.10.26"), Some("2026.10.26")), &stable),
            Some(false)
        );
        // No channel information: judged by version only.
        assert_eq!(
            chosen_user(
                &copies(Some("2026.10.01"), Some("2026.10.26")),
                &pref(Channel::Nightly, None)
            ),
            Some(true)
        );
    }

    #[test]
    fn unreadable_user_copy_is_older() {
        let stable = pref(Channel::Stable, None);
        assert_eq!(
            chosen_user(&copies(Some("2026.10.01"), Some("broken")), &stable),
            Some(false)
        );
        // Unreadable bundled copy and valid user copy: the valid one counts as "newer".
        assert_eq!(
            chosen_user(&copies(Some("broken"), Some("2026.10.01")), &stable),
            Some(true)
        );
    }

    #[test]
    fn off_channel_user_copy_is_not_preferred() {
        let copies = copies(Some("2026.10.01"), Some("2026.10.26.123456"));
        assert_eq!(
            chosen_user(&copies, &pref(Channel::Stable, Some(Channel::Nightly))),
            Some(false)
        );
        assert_eq!(
            chosen_user(&copies, &pref(Channel::Nightly, Some(Channel::Nightly))),
            Some(true)
        );
    }

    #[test]
    fn single_copy_is_used_whatever_it_is() {
        let off = pref(Channel::Stable, Some(Channel::Nightly));
        assert_eq!(chosen_user(&copies(None, Some("broken")), &off), Some(true));
        assert_eq!(
            chosen_user(&copies(Some("broken"), None), &off),
            Some(false)
        );
        assert_eq!(chosen_user(&copies(None, None), &off), None);
    }

    #[test]
    fn repositories_are_fixed() {
        assert_eq!(Channel::Stable.repo(), "yt-dlp/yt-dlp");
        assert_eq!(Channel::Nightly.repo(), "yt-dlp/yt-dlp-nightly-builds");
    }
}
