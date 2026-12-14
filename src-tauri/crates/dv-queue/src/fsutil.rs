//! Deleting files and folders with a few retries.
//!
//! On Windows, right after a process ends, a file can still appear to be in use (handles
//! closing, antivirus, indexing). It retries a few times with a short wait, then logs the
//! error: it is never an error of the download state.

use std::io;
use std::path::Path;
use std::time::Duration;

/// Total attempts.
const ATTEMPTS: u32 = 5;
/// Wait between one attempt and the next.
const RETRY_WAIT: Duration = Duration::from_millis(100);

/// Deletes the folder and all its contents. A folder that does not exist is fine.
pub(crate) async fn remove_dir(path: &Path) {
    retry(path, "folder", || async {
        match tokio::fs::remove_dir_all(path).await {
            Err(err) if err.kind() == io::ErrorKind::NotFound => Ok(()),
            other => other,
        }
    })
    .await;
}

/// Deletes a file. A file that does not exist is fine.
pub(crate) async fn remove_file(path: &Path) {
    retry(path, "file", || async {
        match tokio::fs::remove_file(path).await {
            Err(err) if err.kind() == io::ErrorKind::NotFound => Ok(()),
            other => other,
        }
    })
    .await;
}

async fn retry<F, Fut>(path: &Path, what: &str, mut op: F)
where
    F: FnMut() -> Fut,
    Fut: Future<Output = io::Result<()>>,
{
    for attempt in 1..=ATTEMPTS {
        match op().await {
            Ok(()) => return,
            Err(err) if attempt == ATTEMPTS => {
                log::warn!(
                    "cannot delete {what} {}: {err} (after {ATTEMPTS} attempts)",
                    path.display()
                );
            }
            Err(err) => {
                log::debug!(
                    "deleting {what} {} failed ({err}), retrying",
                    path.display()
                );
                // Intentional wait: give the system time to close the process handles.
                tokio::time::sleep(RETRY_WAIT).await;
            }
        }
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    fn scratch(name: &str) -> std::path::PathBuf {
        let dir =
            std::env::temp_dir().join(format!("dv-queue-fsutil-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        dir
    }

    #[tokio::test]
    async fn removes_a_directory_tree() {
        let dir = scratch("tree");
        std::fs::create_dir_all(dir.join("a/b")).unwrap();
        std::fs::write(dir.join("a/b/file.part"), b"x").unwrap();
        remove_dir(&dir).await;
        assert!(!dir.exists());
    }

    #[tokio::test]
    async fn missing_paths_are_fine() {
        let dir = scratch("missing");
        remove_dir(&dir).await;
        remove_file(&dir.join("nothing.mp4")).await;
        assert!(!dir.exists());
    }

    #[tokio::test]
    async fn removes_a_file() {
        let dir = scratch("file");
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("video.mp4");
        std::fs::write(&file, b"x").unwrap();
        remove_file(&file).await;
        assert!(!file.exists());
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
