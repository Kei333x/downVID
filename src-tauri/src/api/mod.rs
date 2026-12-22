//! Tauri commands: thin wrappers that delegate to the `dv-*` crates.

pub mod accounts;
pub mod settings;
pub mod sidecars;
pub mod subscriptions;

use dv_core::{
    Analysis, AppInfo, DownloadFilter, DownloadId, DownloadPage, DownloadRow, ErrorCode, MediaInfo,
    NewDownload, UserError, same_site,
};
use dv_extractor::analyze::{AnalyzeTools, YT_DLP_MISSING, analyze};
use dv_extractor::capture::{
    Candidate, CaptureReport, analyze_capture_need, apply_page, chosen_candidate,
};
use dv_queue::QueueError;
use dv_sidecar::{SearchDirs, Tool};
use tauri::{AppHandle, State};

use crate::capture::PageFind;
use crate::downloads::Downloads;

/// Checks that IPC works and returns the app version.
#[tauri::command]
#[specta::specta]
pub fn ping() -> AppInfo {
    AppInfo::new(env!("CARGO_PKG_VERSION"))
}

/// Analyzes a URL with yt-dlp and returns the available formats and options.
#[tauri::command]
#[specta::specta]
pub async fn analyze_url(
    app: AppHandle,
    state: State<'_, Downloads>,
    url: String,
) -> Result<Analysis, UserError> {
    let settings = state.settings.lock().await.clone();
    let proxy = settings.proxy.clone();
    let dirs = SearchDirs::from_env();
    // The choice is re-read on every analysis, so a freshly installed update applies at once.
    let Some(yt_dlp) = crate::sidecars::resolve(&dirs, &state.store, &settings).await else {
        return Err(UserError {
            code: ErrorCode::Unknown,
            message: YT_DLP_MISSING.to_owned(),
            detail: None,
        });
    };
    let tools = AnalyzeTools {
        yt_dlp,
        deno: dirs.locate(Tool::Deno),
        ffmpeg: dirs.locate(Tool::Ffmpeg),
        proxy,
        cookies_dir: Some(state.auth.cookies_dir().to_path_buf()),
        temp_dir: Some(state.temp_root.clone()),
    };
    let original = analyze(&url, &tools).await;
    // Unsupported site, failed extraction, or only a video embedded from another site
    // (often the trailer): look for the video the page actually loads or, if the page lists
    // several videos, for that list (`crate::capture`).
    let need = analyze_capture_need(&url, &original);
    let report = match crate::capture::find_in_page(
        &app,
        &state.capture_profile,
        &url,
        need,
        &tools,
    )
    .await
    {
        PageFind::Nothing => return original,
        PageFind::List(list) => return Ok(*list),
        PageFind::Video(report) => report,
    };
    let Some(candidate) = chosen_candidate(need, &original, &report) else {
        return original;
    };
    // Any frame of the page can suggest an address: it must not get the user's cookies for a site
    // that is not the one they asked for.
    let tools = if same_site(&url, &candidate.url) {
        tools
    } else {
        AnalyzeTools {
            cookies_dir: None,
            ..tools
        }
    };
    match analyze(&candidate.url, &tools).await {
        Ok(mut found) => {
            if let dv_core::AnalyzeResult::Video(info) = &mut found.result {
                found_in_page(info, &report, candidate, &url);
            }
            Ok(found)
        }
        Err(err) => {
            log::warn!(
                "video lookup: analysis of the address found failed: {}",
                crate::logging::error_text(&err)
            );
            original
        }
    }
}

/// [`apply_page`], keeping the link of the page the video was found in.
fn found_in_page(info: &mut MediaInfo, report: &CaptureReport, candidate: &Candidate, page: &str) {
    apply_page(info, report, candidate);
    info.page_url = Some(page.trim().to_owned());
}

/// Default download folder: `%USERPROFILE%\Videos\downVID`.
// The command returns `settings.output_dir` if set, otherwise the default.
#[tauri::command]
#[specta::specta]
pub async fn default_output_dir(state: State<'_, Downloads>) -> Result<String, UserError> {
    match state.settings.lock().await.output_dir.clone() {
        Some(dir) => Ok(dir),
        None => default_dir(),
    }
}

/// Default download folder: `%USERPROFILE%\Videos\downVID`.
pub(crate) fn default_dir() -> Result<String, UserError> {
    let home = std::env::var_os("USERPROFILE").ok_or_else(|| UserError {
        code: ErrorCode::Unknown,
        message: "User folder not found.".to_owned(),
        detail: None,
    })?;
    Ok(std::path::PathBuf::from(home)
        .join("Videos")
        .join("downVID")
        .display()
        .to_string())
}

/// Maximum rows per page in `list_downloads`.
const MAX_PAGE: u32 = 500;

/// Adds one or more downloads to the queue.
#[tauri::command]
#[specta::specta]
pub async fn enqueue(
    state: State<'_, Downloads>,
    downloads: Vec<NewDownload>,
) -> Result<Vec<DownloadRow>, UserError> {
    state
        .queue
        .enqueue_many(downloads)
        .await
        .map_err(|err| queue_error(&err))
}

/// Paged list of downloads, newest first.
#[tauri::command]
#[specta::specta]
pub async fn list_downloads(
    state: State<'_, Downloads>,
    filter: DownloadFilter,
    cursor: Option<DownloadId>,
    limit: u32,
) -> Result<DownloadPage, UserError> {
    state
        .store
        .list_downloads(filter, cursor.as_ref(), limit.clamp(1, MAX_PAGE))
        .await
        .map_err(|err| queue_error(&err.into()))
}

#[tauri::command]
#[specta::specta]
pub async fn pause(state: State<'_, Downloads>, id: DownloadId) -> Result<(), UserError> {
    state
        .queue
        .pause(&id)
        .await
        .map_err(|err| queue_error(&err))
}

#[tauri::command]
#[specta::specta]
pub async fn resume(state: State<'_, Downloads>, id: DownloadId) -> Result<(), UserError> {
    state
        .queue
        .resume(&id)
        .await
        .map_err(|err| queue_error(&err))
}

#[tauri::command]
#[specta::specta]
pub async fn cancel(state: State<'_, Downloads>, id: DownloadId) -> Result<(), UserError> {
    state
        .queue
        .cancel(&id)
        .await
        .map_err(|err| queue_error(&err))
}

#[tauri::command]
#[specta::specta]
pub async fn retry(state: State<'_, Downloads>, id: DownloadId) -> Result<(), UserError> {
    state
        .queue
        .retry(&id)
        .await
        .map_err(|err| queue_error(&err))
}

#[tauri::command]
#[specta::specta]
pub async fn pause_all(state: State<'_, Downloads>) -> Result<(), UserError> {
    state
        .queue
        .pause_all()
        .await
        .map_err(|err| queue_error(&err))
}

#[tauri::command]
#[specta::specta]
pub async fn resume_all(state: State<'_, Downloads>) -> Result<(), UserError> {
    state
        .queue
        .resume_all()
        .await
        .map_err(|err| queue_error(&err))
}

/// Removes a download from the list; with `delete_file` it also deletes the downloaded file.
#[tauri::command]
#[specta::specta]
pub async fn remove(
    state: State<'_, Downloads>,
    id: DownloadId,
    delete_file: bool,
) -> Result<(), UserError> {
    state
        .queue
        .remove(&id, delete_file)
        .await
        .map_err(|err| queue_error(&err))
}

/// Queue error in a user-presentable form.
pub(crate) fn queue_error(err: &QueueError) -> UserError {
    let message = match err {
        QueueError::InvalidTransition(_) => {
            "This operation is not possible in the download's current state."
        }
        QueueError::NotFound(_) => "Download not found: it may have been removed already.",
        QueueError::ShutDown => "downVID is shutting down.",
        QueueError::Store(_) | QueueError::Io(_) => {
            "Internal error while handling downloads: try again or restart downVID."
        }
    };
    UserError {
        code: ErrorCode::Unknown,
        message: message.to_owned(),
        detail: Some(err.to_string()),
    }
}

#[cfg(test)]
mod tests {
    use dv_core::MediaInfo;
    use dv_extractor::capture::{Candidate, CaptureReport};

    use super::found_in_page;

    #[test]
    fn video_found_in_a_page_keeps_the_link_the_user_gave() {
        let mut info = MediaInfo {
            id: "ep".to_owned(),
            extractor: "generic".to_owned(),
            webpage_url: "https://cdn.example/ep.mp4".to_owned(),
            page_url: None,
            title: "ep".to_owned(),
            uploader: None,
            channel_url: None,
            duration_s: None,
            thumbnail: None,
            upload_date: None,
            is_live: false,
            formats: Vec::new(),
            subtitles: Vec::new(),
            has_chapters: false,
        };
        let report = CaptureReport {
            title: Some("Episode 1".to_owned()),
            image: None,
            items: Vec::new(),
        };
        let candidate = Candidate {
            url: info.webpage_url.clone(),
            duration: 1440.0,
        };
        found_in_page(&mut info, &report, &candidate, " https://page.example/ep ");
        assert_eq!(info.page_url.as_deref(), Some("https://page.example/ep"));
        assert_eq!(info.webpage_url, "https://cdn.example/ep.mp4");
        assert_eq!(info.title, "Episode 1");
    }
}
