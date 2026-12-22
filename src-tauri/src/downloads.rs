//! The app's download queue: opens the database, starts `dv-queue` and emits events to the UI.

use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use dv_auth::CookieStore;
use dv_core::{
    DownloadId, DownloadNotice, DownloadProgress, DownloadRow, DownloadStatus, Settings, UserError,
};
use dv_extractor::analyze::AnalyzeTools;
use dv_queue::{DownloadOptions, EventSink, Queue, QueueConfig};
use dv_sidecar::{SearchDirs, Tool};
use dv_store::Store;
use serde::{Deserialize, Serialize};
use specta::Type;
use tauri::AppHandle;
use tauri_plugin_notification::NotificationExt;
use tauri_specta::Event;

use crate::MAIN_WINDOW;
use crate::auth::Auth;
use crate::sidecars::{self, YtDlpRuntime};
use crate::subs::Subs;

/// Key in the `settings` table that holds the app settings.
pub const SETTINGS_KEY: &str = "app";

/// `download://added`: a download entered the list.
#[derive(Debug, Clone, Serialize, Deserialize, Type, Event)]
#[tauri_specta(event_name = "download://added")]
#[serde(rename_all = "camelCase")]
pub struct DownloadAdded {
    pub row: DownloadRow,
}

/// `download://removed`: a download was removed from the list.
#[derive(Debug, Clone, Serialize, Deserialize, Type, Event)]
#[tauri_specta(event_name = "download://removed")]
#[serde(rename_all = "camelCase")]
pub struct DownloadRemoved {
    pub id: DownloadId,
}

/// `download://status`: on every status change.
#[derive(Debug, Clone, Serialize, Deserialize, Type, Event)]
#[tauri_specta(event_name = "download://status")]
#[serde(rename_all = "camelCase")]
pub struct DownloadStatusChanged {
    pub id: DownloadId,
    pub status: DownloadStatus,
    pub error: Option<UserError>,
    /// Present only with `Done`, like [`DownloadRow::notice`].
    pub notice: Option<DownloadNotice>,
}

/// `download://progress`: at most 4 per second per download (the queue enforces the limit).
#[derive(Debug, Clone, Serialize, Deserialize, Type, Event)]
#[tauri_specta(event_name = "download://progress")]
#[serde(rename_all = "camelCase")]
pub struct DownloadProgressed {
    pub progress: DownloadProgress,
}

/// Settings switches read often from other threads (sink, clipboard task, window close)
/// without taking a lock.
#[derive(Debug, Default)]
pub struct Flags {
    notifications: AtomicBool,
    clipboard_watch: AtomicBool,
    smart_mode: AtomicBool,
    close_to_tray: AtomicBool,
}

impl Flags {
    pub fn from_settings(settings: &Settings) -> Self {
        let flags = Self::default();
        flags.apply(settings);
        flags
    }

    pub fn apply(&self, settings: &Settings) {
        self.notifications
            .store(settings.notifications, Ordering::Relaxed);
        self.clipboard_watch
            .store(settings.clipboard_watch, Ordering::Relaxed);
        self.smart_mode
            .store(settings.smart_mode, Ordering::Relaxed);
        self.close_to_tray
            .store(settings.close_to_tray, Ordering::Relaxed);
    }

    pub fn notifications(&self) -> bool {
        self.notifications.load(Ordering::Relaxed)
    }

    pub fn clipboard_watch(&self) -> bool {
        self.clipboard_watch.load(Ordering::Relaxed)
    }

    pub fn smart_mode(&self) -> bool {
        self.smart_mode.load(Ordering::Relaxed)
    }

    pub fn close_to_tray(&self) -> bool {
        self.close_to_tray.load(Ordering::Relaxed)
    }
}

/// State shared by the commands.
pub struct Downloads {
    pub queue: Queue,
    pub store: Store,
    /// Current settings; the lock also serializes `set_settings`.
    pub settings: tokio::sync::Mutex<Settings>,
    pub flags: Arc<Flags>,
    /// Subscriptions: checks and the periodic task.
    pub subs: Subs,
    /// Accounts: stored cookies and the sign-in window.
    pub auth: Arc<Auth>,
    /// `%LOCALAPPDATA%\downVID\temp`: job folders and temporary cookie copies.
    pub temp_root: PathBuf,
    /// `WebView2` profile used to search the page for the video (`crate::capture`).
    pub capture_profile: PathBuf,
    /// yt-dlp: path chosen at startup and the update mutex.
    pub ytdlp: YtDlpRuntime,
}

/// Forwards queue events to the window and sends Windows notifications.
struct TauriSink {
    app: AppHandle,
    store: Store,
    flags: Arc<Flags>,
}

impl TauriSink {
    fn emit<E: Event + Serialize + Clone>(&self, event: &E, name: &str) {
        // Main window only (defense in depth: the sign-in window loads remote pages).
        if let Err(err) = event.emit_to(&self.app, MAIN_WINDOW) {
            log::warn!("{name} event not sent: {err}");
        }
    }

    fn notify(&self, id: &DownloadId, status: DownloadStatus, error: Option<&UserError>) {
        let app = self.app.clone();
        let store = self.store.clone();
        let id = id.clone();
        let message = error.map(|e| e.message.clone());
        tauri::async_runtime::spawn(async move {
            notify(&app, &store, &id, status, message).await;
        });
    }
}

impl EventSink for TauriSink {
    fn added(&self, row: &DownloadRow) {
        self.emit(&DownloadAdded { row: row.clone() }, "added");
    }

    fn removed(&self, id: &DownloadId) {
        self.emit(&DownloadRemoved { id: id.clone() }, "removed");
    }

    fn status(
        &self,
        id: &DownloadId,
        status: DownloadStatus,
        error: Option<&UserError>,
        notice: Option<DownloadNotice>,
        will_retry: bool,
    ) {
        let event = DownloadStatusChanged {
            id: id.clone(),
            status,
            error: error.cloned(),
            notice,
        };
        self.emit(&event, "status");
        if should_notify(status, will_retry, self.flags.notifications()) {
            self.notify(id, status, error);
        }
    }

    /// The window already shows the error: only the notification was put off.
    /// One notification, whatever their number.
    fn given_up(&self, failed: &[(DownloadId, UserError)]) {
        if !should_notify(DownloadStatus::Error, false, self.flags.notifications()) {
            return;
        }
        match failed {
            [] => {}
            [(id, error)] => self.notify(id, DownloadStatus::Error, Some(error)),
            _ => show_notification(&self.app, failures_text(failed.len()), None),
        }
    }

    fn progress(&self, progress: &DownloadProgress) {
        let event = DownloadProgressed {
            progress: progress.clone(),
        };
        self.emit(&event, "progress");
    }
}

/// Whether a status change deserves a Windows notification: a completed download, or a failed
/// one with no automatic retry already scheduled (the final error arrives later, if any).
pub fn should_notify(status: DownloadStatus, will_retry: bool, enabled: bool) -> bool {
    enabled
        && match status {
            DownloadStatus::Done => true,
            DownloadStatus::Error => !will_retry,
            _ => false,
        }
}

/// Notification text for a finished or failed download.
pub fn notification_text(
    title: &str,
    status: DownloadStatus,
    error: Option<&str>,
) -> (String, Option<String>) {
    match status {
        DownloadStatus::Done => (format!("Download completed: {title}"), None),
        _ => (
            format!("Download failed: {title}"),
            error.map(str::to_owned),
        ),
    }
}

/// Notification text for several downloads that failed.
fn failures_text(count: usize) -> String {
    format!("{count} downloads failed")
}

fn show_notification(app: &AppHandle, heading: String, body: Option<String>) {
    let mut builder = app.notification().builder().title(heading);
    if let Some(body) = body {
        builder = builder.body(body);
    }
    if let Err(err) = builder.show() {
        log::warn!("notification not shown: {err}");
    }
}

async fn notify(
    app: &AppHandle,
    store: &Store,
    id: &DownloadId,
    status: DownloadStatus,
    error: Option<String>,
) {
    let title = match store.get_download(id).await {
        Ok(Some(row)) => row.title.unwrap_or(row.url),
        Ok(None) => return,
        Err(err) => {
            log::warn!("notification title not read: {err}");
            "download".to_owned()
        }
    };
    let (heading, body) = notification_text(&title, status, error.as_deref());
    show_notification(app, heading, body);
}

/// Loads the saved settings; uses the defaults if they are missing or unreadable.
pub async fn load_settings(store: &Store) -> Settings {
    match store.get_setting::<Settings>(SETTINGS_KEY).await {
        Ok(Some(settings)) => settings,
        Ok(None) => Settings::default(),
        Err(err) => {
            log::warn!("settings unreadable, using defaults: {err}");
            Settings::default()
        }
    }
}

/// Initial `QueueConfig` built from the saved settings.
pub fn queue_config(
    settings: &Settings,
    temp_root: PathBuf,
    mut tools: AnalyzeTools,
) -> QueueConfig {
    tools.proxy.clone_from(&settings.proxy);
    let mut config = QueueConfig::new(temp_root, tools);
    config.max_concurrent = settings.max_concurrent as usize;
    config.resume_on_start = settings.resume_on_start;
    config
        .filename_template
        .clone_from(&settings.filename_template);
    config.embed_metadata = settings.embed_metadata;
    config.embed_thumbnail = settings.embed_thumbnail;
    config.embed_chapters = settings.embed_chapters;
    config.rate_limit_kib = settings.rate_limit_kib;
    config
}

/// Download options (applied to later jobs) taken from the settings.
pub fn download_options(settings: &Settings) -> DownloadOptions {
    DownloadOptions {
        filename_template: settings.filename_template.clone(),
        embed_metadata: settings.embed_metadata,
        embed_thumbnail: settings.embed_thumbnail,
        embed_chapters: settings.embed_chapters,
        rate_limit_kib: settings.rate_limit_kib,
        proxy: settings.proxy.clone(),
    }
}

/// Queue startup error.
#[derive(Debug, thiserror::Error)]
pub enum InitError {
    #[error("environment variable {0} is missing")]
    MissingEnv(&'static str),
    #[error("cannot create {path}: {source}")]
    CreateDir {
        path: PathBuf,
        source: std::io::Error,
    },
    #[error(transparent)]
    Store(#[from] dv_store::StoreError),
    #[error(transparent)]
    Queue(#[from] dv_queue::QueueError),
}

/// Opens `%APPDATA%\downVID\downvid.db`, prepares `%LOCALAPPDATA%\downVID\temp` and the
/// cookie folder (`%APPDATA%\downVID\cookies`), and starts the queue with the saved settings.
pub async fn init(app: AppHandle) -> Result<Downloads, InitError> {
    let data_dir = env_dir("APPDATA")?.join("downVID");
    let local_dir = env_dir("LOCALAPPDATA")?.join("downVID");
    let temp_root = local_dir.join("temp");
    let cookies_dir = data_dir.join("cookies");
    let auth_profile = local_dir.join("webview-auth");
    for dir in [&data_dir, &temp_root, &cookies_dir, &auth_profile] {
        std::fs::create_dir_all(dir).map_err(|source| InitError::CreateDir {
            path: dir.clone(),
            source,
        })?;
    }
    // Not `temp_root`: its job folders hold the videos, which would keep the restricted
    // permissions once moved to the destination. Cookie copies are protected one by one
    // (`dv_auth::write_plain_copy`).
    let secured = [cookies_dir.clone(), auth_profile.clone()];
    let migrate = CookieStore::new(cookies_dir.clone());
    // Permissions and migration touch the disk (the whole `WebView2` profile too): run them off
    // the async runtime, before the queue can use the cookies.
    if let Err(err) = tauri::async_runtime::spawn_blocking(move || {
        secure_auth_dirs(&secured);
        migrate_plain_cookies(&migrate);
    })
    .await
    {
        log::warn!("sign-in data protection interrupted: {err}");
    }
    // Cookie copies left behind by an abrupt shutdown: interrupted analyses and feeds
    // (`cookies-*.txt`) and interrupted jobs (`<id>\cookies.txt`). Also in the fallback folder,
    // which the app does not use but a missing `temp_dir` would fill. What a killed yt-dlp leaves
    // is deleted by `Queue::start`.
    let stale = dv_auth::remove_stale_copies(&temp_root)
        + dv_auth::remove_stale_copies(&dv_extractor::analyze::fallback_temp_dir());
    if stale > 0 {
        log::info!("removed {stale} temporary cookie copies");
    }

    let db_path = data_dir.join("downvid.db");
    let store = Store::open(&db_path).await?;
    let settings = load_settings(&store).await;
    let flags = Arc::new(Flags::from_settings(&settings));
    let dirs = SearchDirs::from_env();
    let ytdlp_started = std::time::Instant::now();
    sidecars::cleanup_at_startup(&dirs, &store).await;
    // The queue and subscriptions keep this choice until the next start (see `sidecars`).
    let yt_dlp = sidecars::resolve(&dirs, &store, &settings).await;
    log::info!(
        "yt-dlp in use: {} (chosen in {} ms)",
        yt_dlp
            .as_deref()
            .map_or_else(|| "not found".to_owned(), |path| path.display().to_string()),
        ytdlp_started.elapsed().as_millis()
    );
    let tools = AnalyzeTools {
        // If it is missing, every download fails with a clear error ("component not found").
        yt_dlp: yt_dlp.clone().unwrap_or_else(|| missing_yt_dlp(&db_path)),
        deno: dirs.locate(Tool::Deno),
        ffmpeg: dirs.locate(Tool::Ffmpeg),
        proxy: None,
        cookies_dir: Some(cookies_dir.clone()),
        temp_dir: Some(temp_root.clone()),
    };
    let subs_tools = tools.clone();
    let mut config = queue_config(&settings, temp_root.clone(), tools);
    config.ffprobe = dirs.locate(Tool::Ffprobe);
    let capture_profile = local_dir.join("webview-capture");
    // Smart Mode and import: for unsupported sites the queue searches the page for the video.
    config.page_search = Some(Arc::new(crate::capture::QueueSearch::new(
        app.clone(),
        capture_profile.clone(),
    )));
    let sink = TauriSink {
        app: app.clone(),
        store: store.clone(),
        flags: Arc::clone(&flags),
    };
    let queue = Queue::start(store.clone(), config, Arc::new(sink)).await?;
    let subs = Subs::start(app.clone(), store.clone(), queue.clone(), subs_tools);
    let auth = Arc::new(Auth::new(app, cookies_dir, auth_profile));
    Ok(Downloads {
        queue,
        store,
        settings: tokio::sync::Mutex::new(settings),
        flags,
        subs,
        auth,
        temp_root,
        capture_profile,
        ytdlp: YtDlpRuntime::new(yt_dlp),
    })
}

/// Folders with sign-in data (cookies, sign-in window profile): accessible only to the
/// current user and `SYSTEM`. If this fails the app carries on: cookie encryption remains the
/// main protection.
fn secure_auth_dirs(dirs: &[PathBuf]) {
    for dir in dirs {
        match dv_auth::restrict_to_current_user(dir) {
            Ok(true) => log::info!("permissions restricted to the user on {}", dir.display()),
            Ok(false) => {}
            Err(err) => log::warn!("permissions of {} not set: {err}", dir.display()),
        }
    }
}

/// Encrypts the old plaintext cookie files. A file that is not migrated stays in place (the
/// sign-in is not lost) and is retried at the next start. The log shows only domains and
/// errors, never cookies.
fn migrate_plain_cookies(store: &CookieStore) {
    let report = store.migrate_legacy();
    if !report.migrated.is_empty() {
        log::info!("cookies encrypted for {}", report.migrated.join(", "));
    }
    if !report.superseded.is_empty() {
        log::info!(
            "removed the old plaintext cookies of {} (the encrypted file already exists)",
            report.superseded.join(", ")
        );
    }
    for (domain, err) in &report.failed {
        log::warn!("cookies of {domain} not encrypted, retrying at next start: {err}");
    }
}

fn env_dir(name: &'static str) -> Result<PathBuf, InitError> {
    std::env::var_os(name)
        .map(PathBuf::from)
        .ok_or(InitError::MissingEnv(name))
}

/// Path of yt-dlp when no copy exists: absolute and impossible, so starting it always fails
/// with "component not found" (`ProgramNotFound`, Windows error 3). It is a file "inside" the
/// app database, which is a file kept open for the whole process lifetime: that folder cannot
/// exist. A bare name would be searched in `PATH` (the queue would silently use a system
/// yt-dlp) and a normal path, such as the data folder, would add a location from which the app
/// would run a file. Like the yt-dlp choice, it holds until the next start.
fn missing_yt_dlp(database: &std::path::Path) -> PathBuf {
    database.join(Tool::YtDlp.file_name())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn missing_yt_dlp_is_absolute_and_cannot_be_started() {
        let dir =
            std::env::temp_dir().join(format!("downvid-missing-ytdlp-{}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("directory");
        let database = dir.join("downvid.db");
        std::fs::write(&database, b"db").expect("database");
        let path = missing_yt_dlp(&database);
        assert!(path.is_absolute());
        assert_eq!(
            path.file_name(),
            Some(std::ffi::OsStr::new(&Tool::YtDlp.file_name()))
        );
        // The "directory" is a file: it cannot be created, so yt-dlp cannot appear there.
        assert!(std::fs::create_dir_all(&database).is_err());
        assert!(!path.exists());
        let err = std::process::Command::new(&path)
            .arg("--version")
            .output()
            .expect_err("start must be impossible");
        // `NotFound` becomes `ProgramNotFound` in dv-sidecar, hence `YT_DLP_MISSING`.
        assert_eq!(err.kind(), std::io::ErrorKind::NotFound);
        let _ = std::fs::remove_dir_all(&dir);
    }
    fn tools() -> AnalyzeTools {
        AnalyzeTools {
            yt_dlp: PathBuf::from("yt-dlp.exe"),
            deno: None,
            ffmpeg: None,
            proxy: None,
            cookies_dir: None,
            temp_dir: None,
        }
    }

    #[test]
    fn settings_drive_initial_queue_config() {
        let settings = Settings {
            max_concurrent: 7,
            resume_on_start: true,
            filename_template: "%(id)s.%(ext)s".to_owned(),
            embed_metadata: false,
            embed_thumbnail: false,
            embed_chapters: false,
            rate_limit_kib: Some(500),
            proxy: Some("socks5://127.0.0.1:1080".to_owned()),
            ..Settings::default()
        };
        let config = queue_config(&settings, PathBuf::from("t"), tools());
        assert_eq!(config.max_concurrent, 7);
        assert!(config.resume_on_start);
        assert_eq!(config.filename_template, "%(id)s.%(ext)s");
        assert!(!config.embed_metadata && !config.embed_thumbnail && !config.embed_chapters);
        assert_eq!(config.rate_limit_kib, Some(500));
        assert_eq!(
            config.tools.proxy.as_deref(),
            Some("socks5://127.0.0.1:1080")
        );
    }

    #[test]
    fn default_settings_give_default_queue_values() {
        let config = queue_config(&Settings::default(), PathBuf::from("t"), tools());
        assert_eq!(config.max_concurrent, 3);
        assert!(!config.resume_on_start);
        assert!(config.tools.proxy.is_none());
    }

    #[test]
    fn download_options_follow_settings() {
        let settings = Settings {
            rate_limit_kib: Some(100),
            proxy: Some("http://p:1".to_owned()),
            ..Settings::default()
        };
        let options = download_options(&settings);
        assert_eq!(options.rate_limit_kib, Some(100));
        assert_eq!(options.proxy.as_deref(), Some("http://p:1"));
        assert_eq!(options.filename_template, settings.filename_template);
    }

    #[test]
    fn flags_follow_settings() {
        let flags = Flags::from_settings(&Settings::default());
        assert!(flags.notifications() && flags.close_to_tray());
        assert!(!flags.clipboard_watch() && !flags.smart_mode());
        flags.apply(&Settings {
            notifications: false,
            clipboard_watch: true,
            smart_mode: true,
            close_to_tray: false,
            ..Settings::default()
        });
        assert!(!flags.notifications() && !flags.close_to_tray());
        assert!(flags.clipboard_watch() && flags.smart_mode());
    }

    #[test]
    fn errors_followed_by_an_automatic_retry_are_not_notified() {
        use DownloadStatus as S;
        assert!(should_notify(S::Error, false, true));
        assert!(!should_notify(S::Error, true, true));
        assert!(should_notify(S::Done, false, true));
        // Notifications disabled: never.
        assert!(!should_notify(S::Error, false, false));
        assert!(!should_notify(S::Done, false, false));
        for status in [
            S::Queued,
            S::Analyzing,
            S::Downloading,
            S::Postprocessing,
            S::Paused,
            S::Canceled,
        ] {
            assert!(!should_notify(status, false, true), "{status:?}");
        }
    }

    #[test]
    fn notification_texts() {
        assert_eq!(
            notification_text("Clip", DownloadStatus::Done, None),
            ("Download completed: Clip".to_owned(), None)
        );
        assert_eq!(
            notification_text("Clip", DownloadStatus::Error, Some("No network")),
            (
                "Download failed: Clip".to_owned(),
                Some("No network".to_owned())
            )
        );
        assert_eq!(failures_text(3), "3 downloads failed");
    }
}
