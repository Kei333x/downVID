//! App components (sidecars): choice of the yt-dlp copy, component status and the yt-dlp
//! update, both automatic and manual.
//!
//! # Use after an update
//! The queue and the subscriptions keep the yt-dlp path chosen at startup ([`YtDlpRuntime`]).
//! If the user copy was in use at startup, an update replaces it in place and new downloads use
//! it right away; if the bundled copy was in use, the new user copy applies to new downloads
//! **from the next launch** (`restart_needed` in [`UpdateReport`] and in the log). URL analysis
//! re-reads the choice on every call and uses the new copy immediately.
//!
//! If a channel change requires deleting the user copy and that is the very copy chosen at
//! startup, it is not touched while running: the `ytdlp_installed` record stays (with
//! `removePending`) and the copy is deleted by [`cleanup_at_startup`] at the next launch,
//! before the choice is made.
//!
//! When `ytdlp_channel` changes, the update starts right away ([`spawn_channel_change_update`]).
//! The manual command does not wait: if an update is already running it answers
//! "Update already in progress.".
//!
//! The bundled copy's version comes from `sidecars.lock.json` ([`bundled_ytdlp_version`]):
//! at startup `--version` runs only on the user copy, if there is one.

use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use dv_core::settings::YtDlpChannel;
use dv_core::{ErrorCode, Settings, UserError};
use dv_sidecar::install::{self, InstallError};
use dv_sidecar::{
    Channel, HttpOptions, InstalledYtDlp, SearchDirs, Tool, UpdateAction, UpdateError,
    UpdateSource, Updater, Version, YtDlpCopies, YtDlpPreference, apply_update, tool_version,
};
use dv_store::Store;
use serde::{Deserialize, Serialize};
use specta::Type;
use tauri::{AppHandle, Manager};
use tauri_specta::Event;

use crate::MAIN_WINDOW;
use crate::downloads::Downloads;

/// Key in the `settings` table: version and channel of the user copy of yt-dlp.
pub const INSTALLED_KEY: &str = "ytdlp_installed";
/// Key in the `settings` table: time (Unix seconds) of the last successful check.
pub const LAST_CHECK_KEY: &str = "ytdlp_last_check";
/// Minimum interval between two automatic checks.
pub const CHECK_INTERVAL_SECS: i64 = 24 * 60 * 60;

/// Status of a component (Settings → Components).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct SidecarInfo {
    /// `yt-dlp`, `ffmpeg`, `ffprobe` o `deno`.
    pub name: String,
    /// Version read from the program; `null` if missing or unreadable.
    pub version: Option<String>,
    /// Path in use; `null` if the component is missing.
    pub path: Option<String>,
    /// True if this is the updated copy in `%LOCALAPPDATA%\downVID\bin`.
    pub updated: bool,
}

/// Result of a yt-dlp update.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct UpdateReport {
    /// Version in use before.
    pub from: Option<String>,
    /// Version in use after.
    pub to: Option<String>,
    /// True if the yt-dlp copy changed.
    pub updated: bool,
    /// True if new downloads will use the new version only from the next launch.
    pub restart_needed: bool,
}

/// `sidecar://update`: a component was updated.
#[derive(Debug, Clone, Serialize, Deserialize, Type, Event)]
#[tauri_specta(event_name = "sidecar://update")]
#[serde(rename_all = "camelCase")]
pub struct SidecarUpdated {
    pub name: String,
    pub from: Option<String>,
    pub to: Option<String>,
}

/// Information saved about the user copy of yt-dlp (key [`INSTALLED_KEY`]).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct InstalledRecord {
    pub version: String,
    pub channel: YtDlpChannel,
    /// The copy must be deleted by the next launch's cleanup (deletion deferred because the
    /// queue and subscriptions are using it, see [`UpdateAction::RemovalDeferred`]).
    #[serde(default)]
    pub remove_pending: bool,
}

impl From<&InstalledYtDlp> for InstalledRecord {
    fn from(installed: &InstalledYtDlp) -> Self {
        Self {
            version: installed.version.clone(),
            channel: match installed.channel {
                Channel::Stable => YtDlpChannel::Stable,
                Channel::Nightly => YtDlpChannel::Nightly,
            },
            remove_pending: false,
        }
    }
}

/// What to do with the [`INSTALLED_KEY`] record after an update.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RecordChange {
    Keep,
    Clear,
    Set(InstalledRecord),
}

/// Record to save after an update.
///
/// The record is cleared only if the user copy really no longer exists
/// ([`UpdateAction::RemovedUserCopy`]). With a deferred deletion it is kept, marked for
/// deletion: its channel differs from the chosen one, so the choice does not prefer the copy.
pub fn record_after(action: &UpdateAction, current: Option<InstalledRecord>) -> RecordChange {
    match action {
        UpdateAction::UpToDate => RecordChange::Keep,
        UpdateAction::Installed(installed) => RecordChange::Set(InstalledRecord::from(installed)),
        UpdateAction::RemovedUserCopy => RecordChange::Clear,
        UpdateAction::RemovalDeferred => current.map_or(RecordChange::Keep, |record| {
            RecordChange::Set(InstalledRecord {
                remove_pending: true,
                ..record
            })
        }),
    }
}

/// Version of the yt-dlp bundled in the app, from `sidecars.lock.json` in `src-tauri/`.
///
/// The lock lives in this crate (not in `dv-sidecar`) because it describes the binaries that
/// **this app** packages: `include_str!` stays inside the package, and `dv-sidecar` must not
/// know the lock format or `serde_json`. With the version known there is no need to run
/// `--version` on the bundled copy (1-2 s at startup).
///
/// Limitation: in `tauri dev`, or if someone replaces `src-tauri/binaries/` by hand, the binary
/// may not match the lock (`scripts/fetch-sidecars.ps1` checks this): the choice still uses the
/// lock's version.
pub fn bundled_ytdlp_version() -> Option<Version> {
    parse_lock_ytdlp_version(SIDECARS_LOCK)
}

const SIDECARS_LOCK: &str = include_str!("../sidecars.lock.json");

fn parse_lock_ytdlp_version(lock: &str) -> Option<Version> {
    let lock: serde_json::Value = serde_json::from_str(lock).ok()?;
    lock.get("sidecars")?
        .as_array()?
        .iter()
        .find(|entry| entry.get("name").and_then(serde_json::Value::as_str) == Some("yt-dlp"))?
        .get("version")?
        .as_str()
        .and_then(Version::parse)
}

/// yt-dlp state shared by the commands.
#[derive(Debug)]
pub struct YtDlpRuntime {
    /// Path chosen at startup, used by the queue and subscriptions until the next launch.
    pub startup_path: Option<PathBuf>,
    /// One update at a time (automatic check and command).
    pub update_lock: tokio::sync::Mutex<()>,
}

impl YtDlpRuntime {
    pub fn new(startup_path: Option<PathBuf>) -> Self {
        Self {
            startup_path,
            update_lock: tokio::sync::Mutex::new(()),
        }
    }
}

pub fn channel(channel: YtDlpChannel) -> Channel {
    match channel {
        YtDlpChannel::Stable => Channel::Stable,
        YtDlpChannel::Nightly => Channel::Nightly,
    }
}

/// Information saved about the user copy (missing or unreadable → `None`).
pub async fn installed_record(store: &Store) -> Option<InstalledRecord> {
    match store
        .get_setting::<Option<InstalledRecord>>(INSTALLED_KEY)
        .await
    {
        Ok(record) => record.flatten(),
        Err(err) => {
            log::warn!("{INSTALLED_KEY} unreadable: {err}");
            None
        }
    }
}

/// Preferences for choosing yt-dlp, from the settings and the database.
pub async fn preference(store: &Store, settings: &Settings) -> YtDlpPreference {
    YtDlpPreference {
        channel: channel(settings.ytdlp_channel),
        installed: installed_record(store).await.map(|record| InstalledYtDlp {
            version: record.version,
            channel: channel(record.channel),
        }),
        bundled_version: bundled_ytdlp_version(),
    }
}

/// The yt-dlp copy to use now.
pub async fn resolve(dirs: &SearchDirs, store: &Store, settings: &Settings) -> Option<PathBuf> {
    let preference = preference(store, settings).await;
    dv_sidecar::resolve_ytdlp(dirs, &preference).await
}

/// Startup cleanup, **before** yt-dlp is chosen: `yt-dlp.exe.old*`, an orphan `.new` and the
/// user copy whose deletion had been deferred (`remove_pending`). It is safe here: no app
/// process is using it. The record is cleared only if the file is gone.
pub async fn cleanup_at_startup(dirs: &SearchDirs, store: &Store) {
    let Some(user_bin) = &dirs.user_bin else {
        return;
    };
    let record = installed_record(store).await;
    let pending = record.as_ref().is_some_and(|record| record.remove_pending);
    let cleanup = install::startup_cleanup(user_bin, pending).await;
    if cleanup.leftovers > 0 {
        log::info!(
            "deleted {} temporary yt-dlp update files",
            cleanup.leftovers
        );
    }
    if pending {
        if cleanup.user_copy_gone {
            log::info!("deleted the yt-dlp user copy of another channel");
            if let Err(err) = store
                .set_setting(INSTALLED_KEY, &None::<InstalledRecord>)
                .await
            {
                log::warn!("{INSTALLED_KEY} not saved: {err}");
            }
        } else {
            log::warn!("yt-dlp user copy cannot be deleted: will retry at the next launch");
        }
    }
}

fn is_user_copy(path: &Path, dirs: &SearchDirs) -> bool {
    dirs.user_bin
        .as_deref()
        .is_some_and(|user_bin| path.parent() == Some(user_bin))
}

/// Status of all components, with the versions read in parallel.
pub async fn status(dirs: &SearchDirs, preference: &YtDlpPreference) -> Vec<SidecarInfo> {
    let ytdlp = YtDlpCopies::probe(dirs, preference.bundled_version.as_ref())
        .await
        .choose(preference)
        .map(|choice| choice.path);
    let others = [Tool::Ffmpeg, Tool::Ffprobe, Tool::Deno].map(|tool| (tool, dirs.locate(tool)));
    let info = |tool: Tool, path: Option<PathBuf>| async move {
        let version = match &path {
            Some(path) => tool_version(tool, path, dirs.runtime.as_deref()).await,
            None => None,
        };
        SidecarInfo {
            name: tool.name().to_owned(),
            version,
            updated: path.as_deref().is_some_and(|path| is_user_copy(path, dirs)),
            path: path.map(|path| path.display().to_string()),
        }
    };
    let [
        (ffmpeg, ffmpeg_path),
        (ffprobe, ffprobe_path),
        (deno, deno_path),
    ] = others;
    let (ytdlp, ffmpeg, ffprobe, deno) = tokio::join!(
        info(Tool::YtDlp, ytdlp),
        info(ffmpeg, ffmpeg_path),
        info(ffprobe, ffprobe_path),
        info(deno, deno_path),
    );
    vec![ytdlp, ffmpeg, ffprobe, deno]
}

fn now_secs() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |elapsed| {
            i64::try_from(elapsed.as_secs()).unwrap_or(i64::MAX)
        })
}

/// True if an automatic check is due: never done, older than 24 hours, or in the future
/// (clock set back).
pub fn check_due(last_check: Option<i64>, now: i64) -> bool {
    last_check.is_none_or(|last| last > now || now.saturating_sub(last) >= CHECK_INTERVAL_SECS)
}

/// User-Agent of the update requests.
pub fn user_agent() -> String {
    format!("downVID/{} (Windows)", env!("CARGO_PKG_VERSION"))
}

/// Update error in a user-presentable form.
pub fn update_error(err: &UpdateError) -> UserError {
    let (code, message) = match err {
        UpdateError::Network(_) => (
            ErrorCode::Network,
            "Could not reach GitHub to update yt-dlp: check your connection and try again.",
        ),
        UpdateError::Client(_) => (
            ErrorCode::Unknown,
            "Invalid proxy: check the network settings.",
        ),
        UpdateError::Install(InstallError::Locked(_)) => (
            ErrorCode::Unknown,
            "yt-dlp is in use or locked, try again later.",
        ),
        UpdateError::Install(InstallError::VersionCheck(_)) => (
            ErrorCode::Unknown,
            "The new yt-dlp version does not work: the current one stays in use.",
        ),
        UpdateError::ChecksumMissing | UpdateError::ChecksumMismatch { .. } => (
            ErrorCode::Unknown,
            "The downloaded yt-dlp file does not match the published one: update cancelled.",
        ),
        UpdateError::HttpStatus { .. } | UpdateError::BadTag(_) | UpdateError::TooLarge { .. } => (
            ErrorCode::Unknown,
            "Unexpected response from GitHub: yt-dlp update cancelled.",
        ),
        UpdateError::NoUserDir
        | UpdateError::Io { .. }
        | UpdateError::Install(InstallError::Io { .. }) => (
            ErrorCode::WriteFailed,
            "Could not write the new yt-dlp version.",
        ),
    };
    UserError {
        code,
        message: message.to_owned(),
        detail: Some(err.to_string()),
    }
}

/// Manual update: if one is already running (automatic or from a channel change) it fails
/// immediately instead of waiting.
pub async fn update_ytdlp_now(
    app: &AppHandle,
    downloads: &Downloads,
) -> Result<UpdateReport, UserError> {
    let Ok(guard) = downloads.ytdlp.update_lock.try_lock() else {
        return Err(UserError {
            code: ErrorCode::Unknown,
            message: "Update already in progress.".to_owned(),
            detail: None,
        });
    };
    update_locked(app, downloads, guard).await
}

/// Background update (automatic check, channel change): waits its turn.
pub async fn update_ytdlp_queued(
    app: &AppHandle,
    downloads: &Downloads,
) -> Result<UpdateReport, UserError> {
    let guard = downloads.ytdlp.update_lock.lock().await;
    update_locked(app, downloads, guard).await
}

/// Updates yt-dlp to the latest version of the chosen channel, with the mutex already held.
async fn update_locked(
    app: &AppHandle,
    downloads: &Downloads,
    _guard: tokio::sync::MutexGuard<'_, ()>,
) -> Result<UpdateReport, UserError> {
    let settings = downloads.settings.lock().await.clone();
    let dirs = SearchDirs::from_env();
    let preference = preference(&downloads.store, &settings).await;
    let client = Updater::new(
        UpdateSource::github(),
        &HttpOptions {
            proxy: settings.proxy.clone(),
            user_agent: user_agent(),
        },
    )
    .map_err(|err| update_error(&err))?;

    let in_use = downloads.ytdlp.startup_path.as_deref();
    let result = async {
        let tag = client.latest_tag(preference.channel).await?;
        apply_update(&client, &dirs, &preference, &tag, in_use).await
    }
    .await;
    // The check time is saved after the update if all HTTP responses arrived (even with an
    // "already up to date" result or a non-network error); not on a network error.
    if !result.as_ref().is_err_and(UpdateError::is_network)
        && let Err(err) = downloads
            .store
            .set_setting(LAST_CHECK_KEY, &now_secs())
            .await
    {
        log::warn!("{LAST_CHECK_KEY} not saved: {err}");
    }
    let outcome = result.map_err(|err| update_error(&err))?;
    if outcome.cleaned > 0 {
        log::info!("deleted {} temporary yt-dlp update files", outcome.cleaned);
    }
    let current = installed_record(&downloads.store).await;
    let saved = match record_after(&outcome.action, current) {
        RecordChange::Keep => Ok(()),
        RecordChange::Clear => {
            downloads
                .store
                .set_setting(INSTALLED_KEY, &None::<InstalledRecord>)
                .await
        }
        RecordChange::Set(record) => {
            downloads
                .store
                .set_setting(INSTALLED_KEY, &Some(record))
                .await
        }
    };
    if let Err(err) = saved {
        log::warn!("{INSTALLED_KEY} not saved: {err}");
    }

    let updated = outcome.updated();
    let restart_needed = updated && {
        let now = resolve(&dirs, &downloads.store, &settings).await;
        now != downloads.ytdlp.startup_path
    };
    let report = UpdateReport {
        from: outcome.from,
        to: outcome.to,
        updated,
        restart_needed,
    };
    if updated {
        log::info!(
            "yt-dlp updated: {} → {}{}",
            report.from.as_deref().unwrap_or("?"),
            report.to.as_deref().unwrap_or("?"),
            if restart_needed {
                " (new downloads will use it from the next launch)"
            } else {
                ""
            }
        );
        let event = SidecarUpdated {
            name: Tool::YtDlp.name().to_owned(),
            from: report.from.clone(),
            to: report.to.clone(),
        };
        if let Err(err) = event.emit_to(app, MAIN_WINDOW) {
            log::warn!("sidecar://update event not sent: {err}");
        }
    } else {
        log::info!(
            "yt-dlp already up to date ({}, channel {:?})",
            report.to.as_deref().unwrap_or("?"),
            preference.channel
        );
    }
    Ok(report)
}

/// Automatic background check (after `app.manage(downloads)`): runs with
/// `auto_update_ytdlp` on and if the last check is older than 24 hours.
pub fn spawn_auto_check(app: AppHandle) {
    tauri::async_runtime::spawn(async move {
        let Some(downloads) = app.try_state::<Downloads>() else {
            return;
        };
        if !downloads.settings.lock().await.auto_update_ytdlp {
            return;
        }
        let last_check = match downloads.store.get_setting::<i64>(LAST_CHECK_KEY).await {
            Ok(last) => last,
            Err(err) => {
                log::warn!("{LAST_CHECK_KEY} unreadable: {err}");
                None
            }
        };
        if !check_due(last_check, now_secs()) {
            return;
        }
        if let Err(err) = update_ytdlp_queued(&app, &downloads).await {
            log::warn!(
                "automatic yt-dlp update failed: {} ({})",
                err.message,
                err.detail.as_deref().unwrap_or("")
            );
        }
    });
}

/// Change of `ytdlp_channel` (from `set_settings`): updates right away, in the background and
/// with the same mutex, regardless of `auto_update_ytdlp` and the 24 hours.
///
/// As soon as the channel changes, a user copy of the other channel is no longer chosen (for
/// analysis immediately, for the queue and subscriptions from the next launch) and the bundled
/// copy is used: this phase lasts as little as possible, because the latest version of the
/// chosen channel arrives right away.
pub fn spawn_channel_change_update(app: AppHandle) {
    tauri::async_runtime::spawn(async move {
        let Some(downloads) = app.try_state::<Downloads>() else {
            return;
        };
        log::info!("yt-dlp channel changed: update in progress");
        if let Err(err) = update_ytdlp_queued(&app, &downloads).await {
            log::warn!(
                "yt-dlp update after the channel change failed: {} ({})",
                err.message,
                err.detail.as_deref().unwrap_or("")
            );
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn check_is_due_after_24_hours() {
        let now = 1_800_000_000;
        assert!(check_due(None, now));
        assert!(!check_due(Some(now), now));
        assert!(!check_due(Some(now - CHECK_INTERVAL_SECS + 1), now));
        assert!(check_due(Some(now - CHECK_INTERVAL_SECS), now));
        assert!(check_due(Some(now + 3600), now), "clock set back");
    }

    #[test]
    fn bundled_version_comes_from_the_lock() {
        let version = bundled_ytdlp_version().expect("yt-dlp version in the lock");
        assert!(
            dv_sidecar::version::is_valid_tag(version.as_str()),
            "{version}"
        );
        let lock = r#"{"sidecars":[{"name":"deno","version":"2.0.0"},{"name":"yt-dlp","version":"2026.10.26"}]}"#;
        assert_eq!(
            parse_lock_ytdlp_version(lock)
                .map(|v| v.to_string())
                .as_deref(),
            Some("2026.10.26")
        );
        assert!(parse_lock_ytdlp_version(r#"{"sidecars":[]}"#).is_none());
        assert!(parse_lock_ytdlp_version("not json").is_none());
    }

    fn nightly_record() -> InstalledRecord {
        InstalledRecord {
            version: "2026.10.26.123456".to_owned(),
            channel: YtDlpChannel::Nightly,
            remove_pending: false,
        }
    }

    #[test]
    fn record_is_cleared_only_when_the_copy_is_gone() {
        assert_eq!(
            record_after(&UpdateAction::UpToDate, Some(nightly_record())),
            RecordChange::Keep
        );
        assert_eq!(
            record_after(&UpdateAction::RemovedUserCopy, Some(nightly_record())),
            RecordChange::Clear
        );
        // Deferred deletion: the record is kept (its channel differs from the chosen one), marked.
        assert_eq!(
            record_after(&UpdateAction::RemovalDeferred, Some(nightly_record())),
            RecordChange::Set(InstalledRecord {
                remove_pending: true,
                ..nightly_record()
            })
        );
        assert_eq!(
            record_after(&UpdateAction::RemovalDeferred, None),
            RecordChange::Keep
        );
        let installed = InstalledYtDlp {
            version: "2026.10.20".to_owned(),
            channel: Channel::Stable,
        };
        assert_eq!(
            record_after(
                &UpdateAction::Installed(installed.clone()),
                Some(nightly_record())
            ),
            RecordChange::Set(InstalledRecord::from(&installed))
        );
    }

    fn temp_dirs(name: &str) -> SearchDirs {
        let root =
            std::env::temp_dir().join(format!("downvid-sidecars-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(root.join("user")).expect("folder");
        SearchDirs {
            user_bin: Some(root.join("user")),
            exe_dir: Some(root.join("exe")),
            runtime: None,
        }
    }

    #[tokio::test]
    async fn startup_cleanup_removes_pending_copy_and_clears_record() {
        let store = Store::open_in_memory().await.expect("database");
        let dirs = temp_dirs("pending");
        let user = dirs.user_bin.clone().expect("user folder");
        let exe = user.join(Tool::YtDlp.file_name());
        std::fs::write(&exe, b"copy of another channel").expect("copy");

        // Without a pending deletion the copy stays.
        store
            .set_setting(INSTALLED_KEY, &Some(nightly_record()))
            .await
            .expect("write");
        cleanup_at_startup(&dirs, &store).await;
        assert!(exe.exists());
        assert_eq!(installed_record(&store).await, Some(nightly_record()));

        let pending = InstalledRecord {
            remove_pending: true,
            ..nightly_record()
        };
        store
            .set_setting(INSTALLED_KEY, &Some(pending))
            .await
            .expect("write");
        cleanup_at_startup(&dirs, &store).await;
        assert!(!exe.exists());
        assert_eq!(installed_record(&store).await, None);
        let _ = std::fs::remove_dir_all(user.parent().expect("root"));
    }

    #[cfg(windows)]
    #[tokio::test]
    async fn startup_cleanup_keeps_record_if_copy_cannot_be_removed() {
        use std::os::windows::fs::OpenOptionsExt;

        let store = Store::open_in_memory().await.expect("database");
        let dirs = temp_dirs("pending-locked");
        let user = dirs.user_bin.clone().expect("user folder");
        let exe = user.join(Tool::YtDlp.file_name());
        std::fs::write(&exe, b"locked copy").expect("copy");
        let pending = InstalledRecord {
            remove_pending: true,
            ..nightly_record()
        };
        store
            .set_setting(INSTALLED_KEY, &Some(pending.clone()))
            .await
            .expect("write");
        let lock = std::fs::OpenOptions::new()
            .read(true)
            .share_mode(0)
            .open(&exe)
            .expect("lock");
        cleanup_at_startup(&dirs, &store).await;
        drop(lock);
        assert!(exe.exists());
        assert_eq!(installed_record(&store).await, Some(pending));
        let _ = std::fs::remove_dir_all(user.parent().expect("root"));
    }

    #[test]
    fn user_agent_names_app_and_platform() {
        let ua = user_agent();
        assert!(ua.starts_with("downVID/"));
        assert!(ua.ends_with(" (Windows)"));
    }

    #[test]
    fn installed_record_is_camel_case_and_nullable() {
        let record = InstalledRecord::from(&InstalledYtDlp {
            version: "2026.10.26".to_owned(),
            channel: Channel::Nightly,
        });
        let json = serde_json::to_string(&Some(record.clone())).expect("serialization");
        assert_eq!(
            json,
            r#"{"version":"2026.10.26","channel":"nightly","removePending":false}"#
        );
        // Record saved before `removePending` existed.
        let old: InstalledRecord =
            serde_json::from_str(r#"{"version":"2026.10.26","channel":"nightly"}"#)
                .expect("old record");
        assert!(!old.remove_pending);
        let back: Option<InstalledRecord> = serde_json::from_str(&json).expect("read");
        assert_eq!(back, Some(record));
        let removed: Option<InstalledRecord> = serde_json::from_str("null").expect("null");
        assert_eq!(removed, None);
    }

    #[test]
    fn user_copy_is_detected_by_folder() {
        let dirs = SearchDirs {
            user_bin: Some(PathBuf::from(r"C:\u\bin")),
            exe_dir: Some(PathBuf::from(r"C:\app")),
            runtime: None,
        };
        assert!(is_user_copy(Path::new(r"C:\u\bin\yt-dlp.exe"), &dirs));
        assert!(!is_user_copy(Path::new(r"C:\app\yt-dlp.exe"), &dirs));
        assert!(!is_user_copy(Path::new(r"C:\app\ffmpeg\ffmpeg.exe"), &dirs));
    }

    #[test]
    fn locked_error_message_is_clear() {
        let err = UpdateError::Install(InstallError::Locked(std::io::Error::from_raw_os_error(32)));
        let user = update_error(&err);
        assert_eq!(user.message, "yt-dlp is in use or locked, try again later.");
        assert!(user.detail.is_some());
    }

    #[tokio::test]
    async fn installed_record_roundtrip_in_store() {
        let store = Store::open_in_memory().await.expect("database");
        assert_eq!(installed_record(&store).await, None);
        let record = InstalledRecord {
            version: "2026.10.26".to_owned(),
            channel: YtDlpChannel::Stable,
            remove_pending: false,
        };
        store
            .set_setting(INSTALLED_KEY, &Some(record.clone()))
            .await
            .expect("write");
        assert_eq!(installed_record(&store).await, Some(record));
        let settings = Settings {
            ytdlp_channel: YtDlpChannel::Nightly,
            ..Settings::default()
        };
        let preference = preference(&store, &settings).await;
        assert_eq!(preference.channel, Channel::Nightly);
        assert!(preference.user_copy_off_channel());
        store
            .set_setting(INSTALLED_KEY, &None::<InstalledRecord>)
            .await
            .expect("deletion");
        assert_eq!(installed_record(&store).await, None);
    }
}
