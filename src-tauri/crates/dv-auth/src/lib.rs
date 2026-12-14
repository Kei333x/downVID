//! Site login and cookie export in Netscape format.
//!
//! - [`netscape`]: converts browser cookies to the `cookies.txt` format accepted by yt-dlp
//!   (pure functions);
//! - [`store`]: one encrypted file per domain in `%APPDATA%\downVID\cookies\` (atomic writes,
//!   migration of old plaintext files);
//! - [`lookup`]: picks the file for a URL (with domain aliases) and makes temporary plaintext
//!   copies to pass to yt-dlp, which rewrites the `--cookies` file on exit;
//! - [`acl`]: permissions of folders holding login data (current user and `SYSTEM` only).
//!
//! The login window and reading cookies from `WebView2` live in the app (`src-tauri/src`):
//! this crate does not depend on Tauri.
//!
//! Security: cookie names and values never appear in errors or `Debug` output. `unsafe` only in
//! `dpapi` and [`acl`].

pub mod acl;
mod dpapi;
pub mod lookup;
pub mod netscape;
mod sealed;
pub mod store;

pub use acl::restrict_to_current_user;
pub use lookup::{CookieCopy, cookies_file_for, remove_stale_copies, write_plain_copy};
pub use netscape::{CookieRecord, to_netscape};
pub use sealed::{EXTENSION, LEGACY_EXTENSION};
pub use store::{AuthError, CookieStore, Migration};
