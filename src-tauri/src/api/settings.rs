//! Commands for settings, Smart Mode, importing a URL list, files and folders.
//!
//! The signatures are fixed because the UI bindings depend on them. `AppHandle` parameters
//! added where a plugin is needed do not appear in the bindings.

use std::path::Path;

use dv_core::{
    DownloadId, DownloadRow, ErrorCode, FormatRequest, NewDownload, Settings, SettingsError,
    UserError,
};
use serde::{Deserialize, Serialize};
use specta::Type;
use tauri::{AppHandle, State};
use tauri_plugin_autostart::ManagerExt as _;
use tauri_plugin_dialog::DialogExt as _;
use tauri_plugin_opener::OpenerExt as _;
use tauri_specta::Event;

use super::{default_dir, queue_error};
use crate::clipboard::single_url;
use crate::downloads::{Downloads, SETTINGS_KEY, download_options};

/// Maximum number of URLs read from a list.
pub const MAX_IMPORT_URLS: usize = 10_000;

/// `clipboard://url`: a link copied to the clipboard.
#[derive(Debug, Clone, Serialize, Deserialize, Type, Event)]
#[tauri_specta(event_name = "clipboard://url")]
#[serde(rename_all = "camelCase")]
pub struct ClipboardUrl {
    pub url: String,
}

fn user_error(message: impl Into<String>, detail: Option<String>) -> UserError {
    UserError {
        code: ErrorCode::Unknown,
        message: message.into(),
        detail,
    }
}

/// Current settings (defaults if never saved).
#[tauri::command]
#[specta::specta]
pub async fn get_settings(state: State<'_, Downloads>) -> Result<Settings, UserError> {
    Ok(state.settings.lock().await.clone())
}

/// Validates, saves and applies the settings. If any value is invalid, returns the list of
/// problems and saves nothing.
#[tauri::command]
#[specta::specta]
pub async fn set_settings(
    app: AppHandle,
    state: State<'_, Downloads>,
    settings: Settings,
) -> Result<Settings, Vec<SettingsError>> {
    let errors = settings.validate();
    if !errors.is_empty() {
        return Err(errors);
    }
    let mut current = state.settings.lock().await;
    persist_settings(&state.store, &current, &settings, |enable| {
        set_autostart(&app, enable)
    })
    .await?;
    apply_settings(&state, &settings).await;
    if settings.proxy != current.proxy {
        state.auth.proxy_changed(settings.proxy.as_deref()).await;
    }
    let channel_changed = settings.ytdlp_channel != current.ytdlp_channel;
    *current = settings.clone();
    drop(current);
    if channel_changed {
        // Fetch the latest version of the new channel right away (see `sidecars::spawn_channel_change_update`).
        crate::sidecars::spawn_channel_change_update(app);
    }
    Ok(settings)
}

/// Saves `new` to the database and only then applies the Windows autostart. If that fails,
/// restores the `previous` record (system and database stay consistent) and returns the error
/// on the `autostart` field. If saving itself fails, autostart is left untouched.
async fn persist_settings(
    store: &dv_store::Store,
    previous: &Settings,
    new: &Settings,
    apply_autostart: impl FnOnce(bool) -> Result<(), String>,
) -> Result<(), Vec<SettingsError>> {
    store.set_setting(SETTINGS_KEY, new).await.map_err(|err| {
        log::error!("settings not saved: {err}");
        vec![SettingsError {
            field: String::new(),
            message: "Could not save the settings: try again.".to_owned(),
        }]
    })?;
    if new.autostart != previous.autostart
        && let Err(message) = apply_autostart(new.autostart)
    {
        if let Err(err) = store.set_setting(SETTINGS_KEY, previous).await {
            log::error!("previous settings not restored: {err}");
        }
        return Err(vec![SettingsError {
            field: "autostart".to_owned(),
            message,
        }]);
    }
    Ok(())
}

/// Applies the settings to the queue and the switches right away (autostart excluded: the caller handles it).
async fn apply_settings(state: &Downloads, settings: &Settings) {
    state
        .queue
        .set_max_concurrent(settings.max_concurrent as usize)
        .await;
    state.queue.set_download_options(download_options(settings));
    state.flags.apply(settings);
}

fn set_autostart(app: &AppHandle, enable: bool) -> Result<(), String> {
    let manager = app.autolaunch();
    let result = if enable {
        manager.enable()
    } else {
        manager.disable()
    };
    result.map_err(|err| {
        log::warn!("autostart not changed: {err}");
        "Could not change the start-with-Windows setting.".to_owned()
    })
}

/// The link must be `http(s)` and contain no spaces (same rule as `dv_extractor::analyze`).
pub fn validate_link(url: &str) -> Result<String, UserError> {
    single_url(url).map(str::to_owned).ok_or_else(|| UserError {
        code: ErrorCode::Unsupported,
        message: "The link is not valid: paste an address that starts with http:// or https://."
            .to_owned(),
        detail: Some(url.trim().to_owned()),
    })
}

/// Human-readable label of the Smart quality, e.g. "Smart · 1080p".
pub fn smart_label(request: &FormatRequest) -> String {
    match request {
        FormatRequest::Video {
            max_height: Some(h),
            ..
        } => format!("Smart · {h}p"),
        FormatRequest::Video { .. } => "Smart · best".to_owned(),
        FormatRequest::Audio {
            container,
            bitrate_k,
        } => {
            let name = format!("{container:?}").to_uppercase();
            match bitrate_k {
                Some(k) => format!("Smart · {name} {k} kbit/s"),
                None => format!("Smart · {name}"),
            }
        }
        FormatRequest::Exact { .. } => "Smart · chosen format".to_owned(),
    }
}

/// Smart Mode `NewDownload`: no prior analysis (`title: None`), the queue analyzes it on its own.
pub fn smart_download(settings: &Settings, url: &str, output_dir: String) -> NewDownload {
    NewDownload {
        media_url: None,
        url: url.to_owned(),
        extractor: None,
        media_id: None,
        title: None,
        uploader: None,
        duration_s: None,
        thumbnail_url: None,
        request: settings.smart_request.clone(),
        quality_label: Some(smart_label(&settings.smart_request)),
        output_dir,
        priority: 0,
        subtitles: settings.smart_subtitles.clone(),
        playlist: None,
    }
}

fn output_dir_of(settings: &Settings) -> Result<String, UserError> {
    match &settings.output_dir {
        Some(dir) => Ok(dir.clone()),
        None => default_dir(),
    }
}

/// Enqueues `urls` with the Smart Mode settings.
async fn enqueue_smart_urls(
    state: &Downloads,
    settings: &Settings,
    urls: &[String],
) -> Result<Vec<DownloadRow>, UserError> {
    let dir = output_dir_of(settings)?;
    let new: Vec<NewDownload> = urls
        .iter()
        .map(|url| smart_download(settings, url, dir.clone()))
        .collect();
    state
        .queue
        .enqueue_many(new)
        .await
        .map_err(|err| queue_error(&err))
}

/// Smart Mode for a single link (also used by the clipboard watcher).
pub async fn enqueue_smart_url(
    state: &Downloads,
    settings: &Settings,
    url: &str,
) -> Result<Vec<DownloadRow>, UserError> {
    let url = validate_link(url)?;
    enqueue_smart_urls(state, settings, &[url]).await
}

/// Smart Mode: adds `url` with the Smart Mode settings, without a choice dialog.
#[tauri::command]
#[specta::specta]
pub async fn enqueue_smart(
    state: State<'_, Downloads>,
    url: String,
) -> Result<Vec<DownloadRow>, UserError> {
    let settings = state.settings.lock().await.clone();
    enqueue_smart_url(&state, &settings, &url).await
}

/// Extracts `http(s)` URLs from a text: one per line, whitespace trimmed, empty lines and
/// `#comments` ignored, duplicates removed (order kept), at most [`MAX_IMPORT_URLS`].
pub fn parse_url_list(text: &str) -> Vec<String> {
    let text = text.strip_prefix('\u{feff}').unwrap_or(text);
    let mut seen = std::collections::HashSet::new();
    let mut urls = Vec::new();
    for line in text.lines() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let Some(url) = single_url(line) else {
            continue;
        };
        if seen.insert(url.to_owned()) {
            urls.push(url.to_owned());
            if urls.len() == MAX_IMPORT_URLS {
                break;
            }
        }
    }
    urls
}

/// Asks the user for a text file with one URL per line and adds them with the Smart Mode
/// settings. `None` if the user cancels the file selection.
#[tauri::command]
#[specta::specta]
pub async fn import_url_list(
    app: AppHandle,
    state: State<'_, Downloads>,
) -> Result<Option<Vec<DownloadRow>>, UserError> {
    let picked = tauri::async_runtime::spawn_blocking(move || {
        app.dialog()
            .file()
            .add_filter("Text files", &["txt"])
            .blocking_pick_file()
    })
    .await
    .map_err(|err| user_error("File selection failed.", Some(err.to_string())))?;
    let Some(picked) = picked else {
        return Ok(None);
    };
    let path = picked
        .into_path()
        .map_err(|err| user_error("Invalid file path.", Some(err.to_string())))?;
    let bytes = tokio::fs::read(&path).await.map_err(|err| {
        user_error(
            "Could not read the selected file.",
            Some(format!("{}: {err}", path.display())),
        )
    })?;
    let text = String::from_utf8(bytes)
        .map_err(|_| user_error("The file is not valid UTF-8 text.", None))?;
    let urls = parse_url_list(&text);
    if urls.is_empty() {
        return Err(user_error(
            "The file contains no valid links: it needs one http:// or https:// address per line.",
            None,
        ));
    }
    let settings = state.settings.lock().await.clone();
    enqueue_smart_urls(&state, &settings, &urls).await.map(Some)
}

/// Asks the user for a folder. `None` if they cancel.
#[tauri::command]
#[specta::specta]
pub async fn pick_folder(app: AppHandle) -> Result<Option<String>, UserError> {
    let picked =
        tauri::async_runtime::spawn_blocking(move || app.dialog().file().blocking_pick_folder())
            .await
            .map_err(|err| user_error("Folder selection failed.", Some(err.to_string())))?;
    let Some(picked) = picked else {
        return Ok(None);
    };
    let path = picked
        .into_path()
        .map_err(|err| user_error("Invalid folder path.", Some(err.to_string())))?;
    Ok(Some(path.display().to_string()))
}

/// Path of a row's downloaded file, if it still exists.
async fn existing_output(state: &Downloads, id: &DownloadId) -> Result<String, UserError> {
    let row = state
        .store
        .get_download(id)
        .await
        .map_err(|err| queue_error(&err.into()))?
        .ok_or_else(|| {
            user_error(
                "Download not found: it may have been removed already.",
                None,
            )
        })?;
    match row.output_path {
        Some(path) if Path::new(&path).exists() => Ok(path),
        _ => Err(user_error("The file no longer exists.", None)),
    }
}

/// Opens the downloaded file with the default program.
#[tauri::command]
#[specta::specta]
pub async fn open_file(
    app: AppHandle,
    state: State<'_, Downloads>,
    id: DownloadId,
) -> Result<(), UserError> {
    let path = existing_output(&state, &id).await?;
    app.opener()
        .open_path(&path, None::<&str>)
        .map_err(|err| user_error("Could not open the file.", Some(err.to_string())))
}

/// Shows the downloaded file in File Explorer.
#[tauri::command]
#[specta::specta]
pub async fn reveal_in_folder(
    app: AppHandle,
    state: State<'_, Downloads>,
    id: DownloadId,
) -> Result<(), UserError> {
    let path = existing_output(&state, &id).await?;
    app.opener()
        .reveal_item_in_dir(&path)
        .map_err(|err| user_error("Could not show the file.", Some(err.to_string())))
}

#[cfg(test)]
mod tests {
    use std::fmt::Write as _;

    use dv_core::{CodecPreference, Container, SubtitleMode, SubtitleRequest};

    use super::*;

    async fn saved(store: &dv_store::Store) -> Settings {
        store
            .get_setting::<Settings>(SETTINGS_KEY)
            .await
            .expect("read")
            .expect("present")
    }

    #[tokio::test]
    async fn failed_autostart_restores_the_previous_record() {
        let store = dv_store::Store::open_in_memory().await.expect("db");
        let previous = Settings {
            autostart: false,
            ..Settings::default()
        };
        store
            .set_setting(SETTINGS_KEY, &previous)
            .await
            .expect("set");
        let new = Settings {
            autostart: true,
            max_concurrent: 5,
            ..previous.clone()
        };
        let err = persist_settings(&store, &previous, &new, |_| Err("no".to_owned()))
            .await
            .expect_err("expected error");
        assert_eq!(err.len(), 1);
        assert_eq!(err[0].field, "autostart");
        assert_eq!(saved(&store).await, previous);
    }

    #[tokio::test]
    async fn autostart_is_applied_after_saving() {
        let store = dv_store::Store::open_in_memory().await.expect("db");
        let previous = Settings::default();
        let new = Settings {
            autostart: !previous.autostart,
            ..previous.clone()
        };
        let mut applied = None;
        persist_settings(&store, &previous, &new, |enable| {
            applied = Some(enable);
            Ok(())
        })
        .await
        .expect("ok");
        assert_eq!(applied, Some(new.autostart));
        assert_eq!(saved(&store).await, new);
        // Without an autostart change the system is left untouched.
        let mut touched = false;
        persist_settings(&store, &new, &new, |_| {
            touched = true;
            Ok(())
        })
        .await
        .expect("ok");
        assert!(!touched);
    }

    #[test]
    fn url_list_handles_bom_comments_duplicates_and_junk() {
        let text = "\u{feff}# list\r\n  https://a.example/1  \r\n\r\nnot a url\r\nhttps://a.example/2\r\nhttps://a.example/1\r\n# https://c.it\r\nftp://x.it\r\nhttps://b.example/a b\r\n";
        assert_eq!(
            parse_url_list(text),
            ["https://a.example/1", "https://a.example/2"]
        );
    }

    #[test]
    fn url_list_is_capped() {
        let mut text = String::new();
        for i in 0..MAX_IMPORT_URLS + 50 {
            writeln!(text, "https://a.example/{i}").expect("write to String");
        }
        let urls = parse_url_list(&text);
        assert_eq!(urls.len(), MAX_IMPORT_URLS);
        assert_eq!(urls[0], "https://a.example/0");
    }

    #[test]
    fn url_list_without_urls_is_empty() {
        assert!(parse_url_list("# comments only\n\nhello\n").is_empty());
        assert!(parse_url_list("").is_empty());
    }

    #[test]
    fn smart_download_uses_settings() {
        let settings = Settings {
            smart_subtitles: Some(SubtitleRequest {
                languages: vec!["it".to_owned()],
                automatic: true,
                mode: SubtitleMode::File,
            }),
            ..Settings::default()
        };
        let new = smart_download(&settings, "https://a.example/v", r"C:\out".to_owned());
        assert_eq!(new.url, "https://a.example/v");
        assert_eq!(new.title, None);
        assert_eq!(new.output_dir, r"C:\out");
        assert_eq!(new.request, settings.smart_request);
        assert_eq!(new.subtitles, settings.smart_subtitles);
        assert_eq!(new.quality_label.as_deref(), Some("Smart · 1080p"));
        assert!(new.playlist.is_none());
    }

    #[test]
    fn smart_labels() {
        let video = |max_height| FormatRequest::Video {
            max_height,
            max_fps: None,
            codec: CodecPreference::Any,
            hdr: false,
            container: Container::Mp4,
        };
        assert_eq!(smart_label(&video(Some(720))), "Smart · 720p");
        assert_eq!(smart_label(&video(None)), "Smart · best");
        assert_eq!(
            smart_label(&FormatRequest::Audio {
                container: Container::Mp3,
                bitrate_k: Some(320)
            }),
            "Smart · MP3 320 kbit/s"
        );
        assert_eq!(
            smart_label(&FormatRequest::Audio {
                container: Container::Flac,
                bitrate_k: None
            }),
            "Smart · FLAC"
        );
    }

    #[test]
    fn link_validation() {
        assert_eq!(
            validate_link("  https://a.example/x ").ok().as_deref(),
            Some("https://a.example/x")
        );
        let err = validate_link("hello").expect_err("not a URL");
        assert_eq!(err.code, ErrorCode::Unsupported);
    }
}
