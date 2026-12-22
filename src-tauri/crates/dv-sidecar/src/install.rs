//! Installing yt-dlp into the user folder (`%LOCALAPPDATA%\downVID\bin`) on Windows.
//!
//! The new executable, already downloaded and verified (SHA-256), is in `yt-dlp.exe.new`:
//! 1. `yt-dlp.exe.new --version` must print the expected tag, otherwise the `.new` file is
//!    deleted and the previous copy is left intact;
//! 2. a direct `rename(.new → yt-dlp.exe)` is tried first (atomic: there is never a moment
//!    without `yt-dlp.exe`); only if it fails because of a lock (copy running, antivirus) the
//!    sequence `yt-dlp.exe → yt-dlp.exe.old-<unix ms>` is used (unique name: an earlier `.old`
//!    may still be running), then `.new → yt-dlp.exe`; if that fails the backup is restored.
//!
//! Windows errors 32 (`ERROR_SHARING_VIOLATION`) and 5 (`ERROR_ACCESS_DENIED`) are typical of
//! an antivirus holding a freshly written `.exe` open: spawn and rename are retried with
//! increasing delays ([`RETRY_DELAYS`], 5 attempts). Other errors are not retried.

use std::future::Future;
use std::io;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use crate::locate::Tool;
use crate::resolve::{VERSION_TIMEOUT, YTDLP_VERSION_ARGS, run_capture, spawn_os_error};
use crate::version::parse_ytdlp_output;

/// Delays between attempts (5 attempts in total, from 200 ms to 2 s).
pub const RETRY_DELAYS: [Duration; 4] = [
    Duration::from_millis(200),
    Duration::from_millis(500),
    Duration::from_millis(1000),
    Duration::from_millis(2000),
];

/// `ERROR_ACCESS_DENIED`.
const ERROR_ACCESS_DENIED: i32 = 5;
/// `ERROR_SHARING_VIOLATION`.
const ERROR_SHARING_VIOLATION: i32 = 32;

/// Installation errors.
#[derive(Debug, thiserror::Error)]
pub enum InstallError {
    /// File still locked after the retries: the previous copy is intact.
    #[error("yt-dlp is in use or locked, try again later ({0})")]
    Locked(#[source] io::Error),
    /// The new yt-dlp does not start or does not print the expected version.
    #[error("the new yt-dlp does not work: {0}")]
    VersionCheck(String),
    #[error("I/O error on {path}: {source}")]
    Io {
        path: PathBuf,
        #[source]
        source: io::Error,
    },
}

/// True for errors that an antivirus or a running process can cause.
pub fn is_lock_error(error: &io::Error) -> bool {
    matches!(
        error.raw_os_error(),
        Some(ERROR_SHARING_VIOLATION | ERROR_ACCESS_DENIED)
    )
}

/// Runs `op` up to 5 times while it fails with a lock error ([`is_lock_error`]).
async fn with_retry<T, F, Fut>(mut op: F) -> io::Result<T>
where
    F: FnMut() -> Fut,
    Fut: Future<Output = io::Result<T>>,
{
    let mut delays = RETRY_DELAYS.iter();
    loop {
        match op().await {
            Err(error) if is_lock_error(&error) => match delays.next() {
                Some(delay) => tokio::time::sleep(*delay).await,
                None => return Err(error),
            },
            result => return result,
        }
    }
}

fn exe_name() -> String {
    Tool::YtDlp.file_name()
}

/// Name of the temporary file holding the new version (`yt-dlp.exe.new`).
pub fn staged_name() -> String {
    format!("{}.new", exe_name())
}

/// Prefix of the backups (`yt-dlp.exe.old`).
fn old_prefix() -> String {
    format!("{}.old", exe_name())
}

/// Deletes (best effort) the `yt-dlp.exe.old*` backups and an orphan `yt-dlp.exe.new`. A `.old`
/// that is still running cannot be deleted and stays until the next cleanup.
/// Returns how many files were deleted.
pub fn cleanup_leftovers(bin_dir: &Path) -> usize {
    let Ok(entries) = std::fs::read_dir(bin_dir) else {
        return 0;
    };
    let staged = staged_name();
    let old = old_prefix();
    entries
        .flatten()
        .filter(|entry| {
            let name = entry.file_name();
            let name = name.to_string_lossy();
            name == staged || name.starts_with(&old)
        })
        .filter(|entry| entry.file_type().is_ok_and(|kind| kind.is_file()))
        .filter(|entry| std::fs::remove_file(entry.path()).is_ok())
        .count()
}

/// Unique path for the backup of the current copy.
fn backup_path(bin_dir: &Path) -> PathBuf {
    let mut millis = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |elapsed| elapsed.as_millis());
    loop {
        let path = bin_dir.join(format!("{}-{millis}", old_prefix()));
        if !path.exists() {
            return path;
        }
        millis += 1;
    }
}

fn io_error(path: &Path, source: io::Error) -> InstallError {
    InstallError::Io {
        path: path.to_path_buf(),
        source,
    }
}

/// Error for a failed rename: a lock becomes [`InstallError::Locked`].
fn rename_error(path: &Path, error: io::Error) -> InstallError {
    if is_lock_error(&error) {
        InstallError::Locked(error)
    } else {
        io_error(path, error)
    }
}

/// Checks that `staged --version` prints `expected`. The spawn is retried on locks.
/// `runtime` as in [`crate::tool_version`].
pub async fn check_staged_version(
    staged: &Path,
    expected: &str,
    runtime: Option<&Path>,
) -> Result<(), InstallError> {
    let mut attempt = 0;
    let (exit, stdout) = loop {
        match run_capture(staged, YTDLP_VERSION_ARGS, runtime, VERSION_TIMEOUT).await {
            Ok(output) => break output,
            Err(error) => {
                let locked = spawn_os_error(&error).is_some_and(is_lock_error);
                match RETRY_DELAYS.get(attempt) {
                    Some(delay) if locked => {
                        attempt += 1;
                        tokio::time::sleep(*delay).await;
                    }
                    _ if locked => {
                        return Err(InstallError::Locked(io::Error::other(error.to_string())));
                    }
                    _ => return Err(InstallError::VersionCheck(error.to_string())),
                }
            }
        }
    };
    if !exit.success() {
        return Err(InstallError::VersionCheck(format!(
            "--version exited with code {:?}",
            exit.code
        )));
    }
    match parse_ytdlp_output(&stdout) {
        Some(version) if version == expected => Ok(()),
        other => Err(InstallError::VersionCheck(format!(
            "version {other:?} instead of {expected}"
        ))),
    }
}

/// Installs `staged` (already verified) as `bin_dir\yt-dlp.exe`. On error `staged` is deleted
/// and the previous copy is left intact.
pub async fn install_ytdlp(
    bin_dir: &Path,
    staged: &Path,
    expected_version: &str,
    runtime: Option<&Path>,
) -> Result<(), InstallError> {
    let result = async {
        check_staged_version(staged, expected_version, runtime).await?;
        replace(bin_dir, staged).await
    }
    .await;
    if result.is_err() {
        let _ = with_retry(|| tokio::fs::remove_file(staged)).await;
    } else {
        // The backup of a successful replacement is deleted right away if possible (not if it is
        // running). After a failure it is kept: it may be the only copy left.
        cleanup_leftovers(bin_dir);
    }
    result
}

/// Replaces `bin_dir\yt-dlp.exe` with `staged` (see the module documentation).
async fn replace(bin_dir: &Path, staged: &Path) -> Result<(), InstallError> {
    let target = bin_dir.join(exe_name());
    let direct = match tokio::fs::rename(staged, &target).await {
        Ok(()) => return Ok(()),
        Err(error) => error,
    };
    if !is_lock_error(&direct) {
        return Err(io_error(&target, direct));
    }
    if !target.exists() {
        // The lock is on the `.new` file (antivirus): retrying is enough.
        return with_retry(|| tokio::fs::rename(staged, &target))
            .await
            .map_err(|error| rename_error(&target, error));
    }
    let backup = backup_path(bin_dir);
    with_retry(|| tokio::fs::rename(&target, &backup))
        .await
        .map_err(|error| rename_error(&target, error))?;
    match with_retry(|| tokio::fs::rename(staged, &target)).await {
        Ok(()) => Ok(()),
        Err(error) => {
            // Restore the backup: without it, no user copy would be left.
            let _ = with_retry(|| tokio::fs::rename(&backup, &target)).await;
            Err(rename_error(&target, error))
        }
    }
}

/// Deletes the user copy (falling back to the bundled one). The copy is first moved to a
/// `.old` (this works even while it is running), then deleted if possible.
pub async fn remove_user_copy(bin_dir: &Path) -> Result<(), InstallError> {
    let target = bin_dir.join(exe_name());
    if !target.exists() {
        return Ok(());
    }
    let backup = backup_path(bin_dir);
    with_retry(|| tokio::fs::rename(&target, &backup))
        .await
        .map_err(|error| rename_error(&target, error))?;
    let _ = std::fs::remove_file(&backup);
    Ok(())
}

/// Result of [`startup_cleanup`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct StartupCleanup {
    /// `.old`/`.new` files deleted.
    pub leftovers: usize,
    /// True if the user copy no longer exists: deleted now, or already absent.
    pub user_copy_gone: bool,
}

/// Cleanup at startup, **before** choosing the yt-dlp copy (no app process is using it):
/// leftover `.old`/`.new` files and, with `remove_user_copy_now`, the user copy whose deletion
/// had been deferred ([`crate::UpdateAction::RemovalDeferred`]).
pub async fn startup_cleanup(bin_dir: &Path, remove_user_copy_now: bool) -> StartupCleanup {
    let leftovers = cleanup_leftovers(bin_dir);
    let target = bin_dir.join(exe_name());
    if remove_user_copy_now && target.exists() {
        // On error (file locked) the copy stays: `user_copy_gone` remains false and the app
        // will retry at the next startup.
        let _ = remove_user_copy(bin_dir).await;
    }
    StartupCleanup {
        leftovers,
        user_copy_gone: !target.exists(),
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)] // `unwrap` is allowed in tests
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};

    #[test]
    fn lock_errors() {
        assert!(is_lock_error(&io::Error::from_raw_os_error(32)));
        assert!(is_lock_error(&io::Error::from_raw_os_error(5)));
        assert!(!is_lock_error(&io::Error::from_raw_os_error(2)));
        assert!(!is_lock_error(&io::Error::other("x")));
    }

    #[tokio::test(start_paused = true)]
    async fn retries_only_lock_errors_up_to_five_times() {
        let calls = AtomicUsize::new(0);
        let result: io::Result<()> = with_retry(|| {
            calls.fetch_add(1, Ordering::SeqCst);
            async { Err(io::Error::from_raw_os_error(32)) }
        })
        .await;
        assert!(result.is_err());
        assert_eq!(calls.load(Ordering::SeqCst), 5);

        let calls = AtomicUsize::new(0);
        let result: io::Result<()> = with_retry(|| {
            calls.fetch_add(1, Ordering::SeqCst);
            async { Err(io::Error::from_raw_os_error(2)) }
        })
        .await;
        assert!(result.is_err());
        assert_eq!(calls.load(Ordering::SeqCst), 1);

        let calls = AtomicUsize::new(0);
        let result = with_retry(|| {
            let n = calls.fetch_add(1, Ordering::SeqCst);
            async move {
                if n < 2 {
                    Err(io::Error::from_raw_os_error(5))
                } else {
                    Ok(n)
                }
            }
        })
        .await;
        assert_eq!(result.unwrap(), 2);
    }

    #[test]
    fn cleanup_removes_old_and_orphan_new_only() {
        let dir = std::env::temp_dir().join(format!("dv-sidecar-cleanup-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let exe = exe_name();
        for name in [
            exe.clone(),
            format!("{exe}.new"),
            format!("{exe}.old"),
            format!("{exe}.old-123"),
            "deno.exe".to_owned(),
        ] {
            std::fs::write(dir.join(name), b"x").unwrap();
        }
        assert_eq!(cleanup_leftovers(&dir), 3);
        assert!(dir.join(&exe).exists());
        assert!(dir.join("deno.exe").exists());
        assert!(!dir.join(format!("{exe}.new")).exists());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn backup_names_are_unique() {
        let dir = std::env::temp_dir().join(format!("dv-sidecar-backup-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let first = backup_path(&dir);
        std::fs::write(&first, b"x").unwrap();
        let second = backup_path(&dir);
        assert_ne!(first, second);
        assert!(
            second
                .file_name()
                .unwrap()
                .to_string_lossy()
                .starts_with(&old_prefix())
        );
        let _ = std::fs::remove_dir_all(&dir);
    }
}
