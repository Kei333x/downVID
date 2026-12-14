//! Component commands: status and update of yt-dlp.

use dv_core::UserError;
use dv_sidecar::SearchDirs;
use tauri::{AppHandle, State};

use crate::downloads::Downloads;
use crate::sidecars::{self, SidecarInfo, UpdateReport};

/// Version, path and origin of yt-dlp, ffmpeg, ffprobe and deno.
#[tauri::command]
#[specta::specta]
pub async fn sidecar_status(state: State<'_, Downloads>) -> Result<Vec<SidecarInfo>, UserError> {
    let settings = state.settings.lock().await.clone();
    let preference = sidecars::preference(&state.store, &settings).await;
    Ok(sidecars::status(&SearchDirs::from_env(), &preference).await)
}

/// Updates yt-dlp right away to the latest version of the chosen channel (error if an update is already running).
#[tauri::command]
#[specta::specta]
pub async fn update_ytdlp(
    app: AppHandle,
    state: State<'_, Downloads>,
) -> Result<UpdateReport, UserError> {
    sidecars::update_ytdlp_now(&app, &state).await
}
