//! Fake yt-dlp for the update integration tests (`tests/update.rs`).
//!
//! The version is written **at the end of the executable** (Windows ignores data after the PE image):
//! `<version> <length: u8> "DVFAKE01"`. This way every "release" served by the test server is a
//! different file with its own SHA-256, as in real life.
//!
//! - `--version`: prints the version; if it is `FAIL` it exits with code 1; with no trailer it exits with 3.
//! - `--sleep-ms <ms>`: sleeps (to keep the executable running during an update).
//!
//! Each time a copy starts it writes a marker (see `record_run`): the tests use it to check
//! that an unverified file is never executed.

use std::env;
use std::io::Write;
use std::path::Path;
use std::thread;
use std::time::Duration;

/// Final marker of the version trailer.
const MAGIC: &[u8] = b"DVFAKE01";

fn main() {
    record_run();
    // Like the real yt-dlp, ignore the isolation flags the app adds to every run.
    let args: Vec<String> = env::args()
        .skip(1)
        .filter(|a| a != "--ignore-config" && a != "--no-plugin-dirs")
        .collect();
    let code = match args
        .iter()
        .map(String::as_str)
        .collect::<Vec<_>>()
        .as_slice()
    {
        ["--version"] => version(),
        ["--sleep-ms", ms] => {
            thread::sleep(Duration::from_millis(ms.parse().unwrap_or(0)));
            0
        }
        _ => {
            eprintln!("usage: dv-fake-ytdlp <--version|--sleep-ms ms>");
            2
        }
    };
    std::process::exit(code);
}

fn version() -> i32 {
    let Some(version) = trailer() else {
        eprintln!("missing version");
        return 3;
    };
    if version == "FAIL" {
        eprintln!("ERROR: broken on purpose");
        return 1;
    }
    println!("{version}");
    0
}

/// Run marker: appends the executed `<folder>/<file>` to `<folder>/../fake-runs.log`
/// (in the tests: the root containing `exe/` and `user/`) and its `TEMP` to `fake-temp.log`. Only for copies with a version
/// trailer, not for the compiled binary.
fn record_run() {
    if trailer().is_none() {
        return;
    }
    let Ok(exe) = env::current_exe() else { return };
    let (Some(name), Some(dir)) = (exe.file_name(), exe.parent()) else {
        return;
    };
    let (Some(dir_name), Some(root)) = (dir.file_name(), dir.parent()) else {
        return;
    };
    let run = format!("{}/{}", dir_name.to_string_lossy(), name.to_string_lossy());
    append(&root.join("fake-runs.log"), &run);
    append(
        &root.join("fake-temp.log"),
        &env::temp_dir().to_string_lossy(),
    );
}

fn append(path: &Path, line: &str) {
    if let Ok(mut log) = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)
    {
        let _ = writeln!(log, "{line}");
    }
}

/// Version read from the trailer of the running executable.
fn trailer() -> Option<String> {
    let bytes = std::fs::read(env::current_exe().ok()?).ok()?;
    let rest = bytes.strip_suffix(MAGIC)?;
    let (&len, rest) = rest.split_last()?;
    let start = rest.len().checked_sub(usize::from(len))?;
    String::from_utf8(rest[start..].to_vec()).ok()
}
