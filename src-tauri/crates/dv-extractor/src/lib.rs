//! Wrapper around `yt-dlp`: argument building, JSON and progress parsing, error classification.

pub mod analyze;
pub mod capture;
pub mod download;
pub mod errors;
pub mod feed;
pub mod format;
mod lenient;
pub mod parse;
pub mod progress;
