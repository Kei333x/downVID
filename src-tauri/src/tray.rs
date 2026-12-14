//! System tray icon and main window visibility.

use tauri::menu::{Menu, MenuItem, PredefinedMenuItem};
use tauri::tray::{MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent};
use tauri::{AppHandle, Manager};

use crate::downloads::Downloads;

const MENU_SHOW: &str = "show";
const MENU_PAUSE_ALL: &str = "pause_all";
const MENU_RESUME_ALL: &str = "resume_all";
const MENU_QUIT: &str = "quit";

/// Shows the main window and gives it focus.
pub fn show_main_window(app: &AppHandle) {
    let Some(window) = app.get_webview_window("main") else {
        return;
    };
    if let Err(err) = window.unminimize().and_then(|()| window.show()) {
        log::warn!("window not shown: {err}");
    }
    if let Err(err) = window.set_focus() {
        log::warn!("window focus not set: {err}");
    }
}

/// Creates the system tray icon with its menu.
pub fn setup(app: &AppHandle) -> tauri::Result<()> {
    let show = MenuItem::with_id(app, MENU_SHOW, "Show downVID", true, None::<&str>)?;
    let pause = MenuItem::with_id(app, MENU_PAUSE_ALL, "Pause all", true, None::<&str>)?;
    let resume = MenuItem::with_id(app, MENU_RESUME_ALL, "Resume all", true, None::<&str>)?;
    let quit = MenuItem::with_id(app, MENU_QUIT, "Quit", true, None::<&str>)?;
    let separator = PredefinedMenuItem::separator(app)?;
    let menu = Menu::with_items(app, &[&show, &pause, &resume, &separator, &quit])?;

    let mut builder = TrayIconBuilder::with_id("main")
        .tooltip("downVID")
        .menu(&menu)
        .show_menu_on_left_click(false)
        .on_menu_event(|app, event| match event.id().as_ref() {
            MENU_SHOW => show_main_window(app),
            MENU_PAUSE_ALL => run_on_queue(app, true),
            MENU_RESUME_ALL => run_on_queue(app, false),
            MENU_QUIT => app.exit(0),
            _ => {}
        })
        .on_tray_icon_event(|tray, event| {
            if let TrayIconEvent::Click {
                button: MouseButton::Left,
                button_state: MouseButtonState::Up,
                ..
            } = event
            {
                show_main_window(tray.app_handle());
            }
        });
    if let Some(icon) = app.default_window_icon() {
        builder = builder.icon(icon.clone());
    }
    builder.build(app)?;
    Ok(())
}

fn run_on_queue(app: &AppHandle, pause: bool) {
    let app = app.clone();
    tauri::async_runtime::spawn(async move {
        let Some(downloads) = app.try_state::<Downloads>() else {
            return;
        };
        let result = if pause {
            downloads.queue.pause_all().await
        } else {
            downloads.queue.resume_all().await
        };
        if let Err(err) = result {
            log::warn!("tray menu operation failed: {err}");
        }
    });
}
