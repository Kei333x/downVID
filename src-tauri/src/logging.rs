//! File logging: `%LOCALAPPDATA%\downVID\logs\downvid.log`, rotated at 5 MB keeping the last
//! 5 files, a panic hook, and a startup line with the versions and sidecars found.
//!
//! Cookies and secrets never reach the logs: only the version, the sidecar paths and the
//! operating system are written here.

use std::panic::PanicHookInfo;
use std::path::{Path, PathBuf};

use dv_core::{ErrorCode, UserError};
use dv_sidecar::{SearchDirs, Tool};
use log::LevelFilter;
use tauri::{AppHandle, Runtime};
use tauri_plugin_log::{RotationStrategy, Target, TargetKind, TimezoneStrategy};
use tauri_plugin_opener::OpenerExt as _;

/// An error as it may appear in the log: without `detail`, which often repeats the whole address
/// (with its access tokens).
pub fn error_text(err: &UserError) -> String {
    format!("{:?}: {}", err.code, err.message)
}

/// Log file name, without extension (the plugin adds `.log`).
const LOG_FILE_STEM: &str = "downvid";

/// Maximum size of a log file before rotation.
const MAX_LOG_FILE_BYTES: u128 = 5 * 1024 * 1024;

/// Log files kept (the current one plus the rotated ones).
const KEPT_LOG_FILES: usize = 5;

/// Noisy third-party modules, limited to `Warn`.
const NOISY_MODULES: &[&str] = &["tao", "wry", "sqlx", "reqwest", "hyper", "hyper_util"];

/// Overall level: `Debug` in debug builds, `Info` in release.
const fn default_level(debug: bool) -> LevelFilter {
    if debug {
        LevelFilter::Debug
    } else {
        LevelFilter::Info
    }
}

/// Log folder: `<local>\downVID\logs`.
fn logs_dir_in(local: &Path) -> PathBuf {
    local.join("downVID").join("logs")
}

/// Actual log folder (`%LOCALAPPDATA%`, falling back to the temp folder).
pub(crate) fn logs_dir() -> PathBuf {
    let local = std::env::var_os("LOCALAPPDATA").map_or_else(std::env::temp_dir, PathBuf::from);
    logs_dir_in(&local)
}

/// Log plugin: rotating file always on, console only in debug.
pub(crate) fn plugin<R: Runtime>() -> tauri::plugin::TauriPlugin<R> {
    let debug = cfg!(debug_assertions);
    let mut builder = tauri_plugin_log::Builder::new()
        .clear_targets()
        .target(Target::new(TargetKind::Folder {
            path: logs_dir(),
            file_name: Some(LOG_FILE_STEM.to_owned()),
        }))
        .max_file_size(MAX_LOG_FILE_BYTES)
        .rotation_strategy(RotationStrategy::KeepSome(KEPT_LOG_FILES))
        .timezone_strategy(TimezoneStrategy::UseLocal)
        .level(default_level(debug));
    if debug {
        builder = builder.target(Target::new(TargetKind::Stdout));
    }
    for module in NOISY_MODULES {
        builder = builder.level_for(*module, LevelFilter::Warn);
    }
    builder.build()
}

/// Text of a panic: message and location.
fn panic_message(info: &PanicHookInfo<'_>) -> String {
    let payload = info.payload();
    let message = payload
        .downcast_ref::<&str>()
        .copied()
        .or_else(|| payload.downcast_ref::<String>().map(String::as_str))
        .unwrap_or("(message not available)");
    match info.location() {
        Some(loc) => format!(
            "panic: {message} ({}:{}:{})",
            loc.file(),
            loc.line(),
            loc.column()
        ),
        None => format!("panic: {message}"),
    }
}

/// Records panics in the log before termination (also with `panic = "abort"`).
pub(crate) fn install_panic_hook() {
    let previous = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        log::error!("{}", panic_message(info));
        log::logger().flush();
        previous(info);
    }));
}

/// Startup line: version, sidecars found (file path) and operating system.
fn startup_line(version: &str, sidecars: &[(Tool, Option<PathBuf>)], os: &str) -> String {
    let tools = sidecars
        .iter()
        .map(|(tool, path)| match path {
            Some(path) => format!("{}={}", tool.name(), path.display()),
            None => format!("{}=missing", tool.name()),
        })
        .collect::<Vec<_>>()
        .join(", ");
    format!("downVID {version} started; sidecars: {tools}; system: {os}")
}

/// Writes the startup line to the log.
pub(crate) fn log_startup() {
    let dirs = SearchDirs::from_env();
    let sidecars: Vec<_> = [Tool::YtDlp, Tool::Ffmpeg, Tool::Ffprobe, Tool::Deno]
        .into_iter()
        .map(|tool| (tool, dirs.locate(tool)))
        .collect();
    let os = format!("{} {}", std::env::consts::OS, std::env::consts::ARCH);
    log::info!(
        "{}",
        startup_line(env!("CARGO_PKG_VERSION"), &sidecars, &os)
    );
}

/// Opens the log folder in File Explorer (creating it if missing).
#[tauri::command]
#[specta::specta]
pub async fn open_logs_folder(app: AppHandle) -> Result<(), UserError> {
    let dir = logs_dir();
    let fail = |err: String| UserError {
        code: ErrorCode::Unknown,
        message: "Could not open the log folder.".to_owned(),
        detail: Some(err),
    };
    std::fs::create_dir_all(&dir).map_err(|err| fail(err.to_string()))?;
    app.opener()
        .open_path(dir.to_string_lossy(), None::<&str>)
        .map_err(|err| fail(err.to_string()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn logged_errors_do_not_contain_the_address() {
        let text = error_text(&UserError {
            code: ErrorCode::Unsupported,
            message: "Site not supported.".to_owned(),
            detail: Some("Unsupported URL: https://cdn.example/a.mp4?token=SECRET".to_owned()),
        });
        assert_eq!(text, "Unsupported: Site not supported.");
    }

    #[test]
    fn levels_by_build_type() {
        assert_eq!(default_level(true), LevelFilter::Debug);
        assert_eq!(default_level(false), LevelFilter::Info);
    }

    #[test]
    fn noisy_modules_are_listed() {
        for module in ["tao", "wry", "sqlx", "reqwest", "hyper"] {
            assert!(NOISY_MODULES.contains(&module), "{module}");
        }
    }

    #[test]
    fn logs_dir_is_under_downvid() {
        let dir = logs_dir_in(Path::new("C:\\L"));
        assert!(dir.ends_with(Path::new("downVID").join("logs")));
    }

    #[test]
    fn startup_line_lists_version_sidecars_and_os() {
        let sidecars = vec![
            (Tool::YtDlp, Some(PathBuf::from("C:\\bin\\yt-dlp.exe"))),
            (Tool::Deno, None),
        ];
        let line = startup_line("1.2.3", &sidecars, "windows x86_64");
        assert!(line.contains("1.2.3"));
        assert!(line.contains("yt-dlp=C:\\bin\\yt-dlp.exe"));
        assert!(line.contains("deno=missing"));
        assert!(line.contains("windows x86_64"));
    }
}
