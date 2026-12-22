//! Account commands.
//!
//! The signatures are fixed because the UI bindings depend on them. The logic lives in
//! `crate::auth` and in the `dv-auth` crate.

use dv_core::{Account, UserError};
use tauri::State;

use crate::downloads::Downloads;

/// Opens the login window for the given site (e.g. `https://www.example`).
#[tauri::command]
#[specta::specta]
pub async fn open_login_window(state: State<'_, Downloads>, url: String) -> Result<(), UserError> {
    let proxy = state.settings.lock().await.proxy.clone();
    crate::auth::open(&state.auth, &url, proxy.as_deref()).await
}

/// Saves the site's cookies from the open login window, closes it and returns the account.
#[tauri::command]
#[specta::specta]
pub async fn save_login(state: State<'_, Downloads>) -> Result<Account, UserError> {
    state.auth.save().await
}

/// Closes the login window without saving.
#[tauri::command]
#[specta::specta]
pub async fn cancel_login(state: State<'_, Downloads>) -> Result<(), UserError> {
    state.auth.cancel().await;
    Ok(())
}

/// Saved accounts.
#[tauri::command]
#[specta::specta]
pub async fn list_accounts(state: State<'_, Downloads>) -> Result<Vec<Account>, UserError> {
    state.auth.list().await
}

/// Deletes the cookies saved for a domain.
#[tauri::command]
#[specta::specta]
pub async fn remove_account(state: State<'_, Downloads>, domain: String) -> Result<(), UserError> {
    state.auth.remove(domain).await
}
