//! Temporary folders that no download will use again.
//!
//! They are left by a yt-dlp that was killed (its own unpacked files), by a deletion that failed
//! because the files were still in use, or by an app that died right after deleting a row.

use std::path::{Path, PathBuf};
use std::sync::Weak;

use dv_core::DownloadId;
use dv_extractor::analyze::{detach_runtime_leftovers, runtime_leftovers};
use dv_store::Store;

use crate::{Inner, QueueConfig, fsutil};

/// Folders to delete at startup: those of killed yt-dlp and those of jobs whose row is gone,
/// completed or canceled (states that never change). To be called while no yt-dlp is running.
pub(crate) async fn find(store: &Store, config: &QueueConfig) -> Vec<PathBuf> {
    let temp_root = &config.temp_root;
    let mut found = runtime_leftovers(config.tools_temp_dir());
    let jobs = job_folders(temp_root);
    match store.unfinished_among(&jobs).await {
        Ok(unfinished) => found.extend(
            jobs.iter()
                .filter(|id| !unfinished.contains(id))
                .map(|id| temp_root.join(&id.0)),
        ),
        Err(err) => log::warn!("leftover job folders not checked: {err}"),
    }
    found
}

/// Deletes the folders of killed yt-dlp while the queue runs: an app that stays open for weeks
/// would pile them up. It ends when the queue is gone or shut down.
pub(crate) async fn sweep_periodically(inner: Weak<Inner>) {
    loop {
        let Some(interval) = inner.upgrade().map(|inner| inner.config.sweep_interval) else {
            return;
        };
        tokio::time::sleep(interval).await;
        let Some(inner) = inner.upgrade() else {
            return;
        };
        if inner.control.lock().await.shutting_down {
            return;
        }
        let temp_dir = inner.config.tools_temp_dir().to_owned();
        drop(inner);
        let detached =
            tokio::task::spawn_blocking(move || detach_runtime_leftovers(&temp_dir, interval))
                .await
                .unwrap_or_default();
        if !detached.is_empty() {
            log::info!("{} folders of killed yt-dlp to delete", detached.len());
        }
        for dir in detached {
            fsutil::remove_dir(&dir).await;
        }
    }
}

/// Real folders (no links or junctions) named after a download id.
fn job_folders(temp_root: &Path) -> Vec<DownloadId> {
    let Ok(entries) = std::fs::read_dir(temp_root) else {
        return Vec::new();
    };
    entries
        .flatten()
        .filter(|entry| entry.file_type().is_ok_and(|kind| kind.is_dir()))
        .filter_map(|entry| entry.file_name().into_string().ok())
        .filter(|name| is_download_id(name))
        .map(DownloadId)
        .collect()
}

/// UUID as the database writes it. Lowercase only: a name that differs from the id of a row would
/// look like a folder without a row.
fn is_download_id(name: &str) -> bool {
    name.len() == 36
        && name.bytes().enumerate().all(|(i, b)| match i {
            8 | 13 | 18 | 23 => b == b'-',
            _ => matches!(b, b'0'..=b'9' | b'a'..=b'f'),
        })
}

#[cfg(test)]
mod tests {
    use super::is_download_id;

    #[test]
    fn only_lowercase_uuids_are_download_ids() {
        assert!(is_download_id("01900000-0000-7000-8000-00000000000a"));
        for other in [
            "",
            "runtime",
            "01900000-0000-7000-8000-00000000000A",
            "01900000-0000-7000-8000-00000000000",
            "01900000-0000-7000-8000-00000000000g",
            "0190000000000-7000-8000-00000000000a",
        ] {
            assert!(!is_download_id(other), "{other}");
        }
    }
}
