//! Fake yt-dlp for the subscription tests. Never used by the app.
//!
//! Ignores its arguments, except for recording them in `args.txt` (and its `TEMP` in `temp.txt`),
//! and behaves according to the
//! files next to the executable (so each test uses a copy with its own configuration and can
//! change the feed between one check and the next):
//! - `feed.json`: printed on stdout (exit code 0);
//! - `error.txt`: if present, its content goes to stderr and the exit code is 1 (it takes
//!   precedence); the same happens if the URL (last argument) contains `broken`;
//! - neither: network error.

use std::fs;
use std::io::Write;
use std::process::ExitCode;

fn main() -> ExitCode {
    let Some(dir) = std::env::current_exe()
        .ok()
        .and_then(|exe| exe.parent().map(std::path::Path::to_path_buf))
    else {
        return ExitCode::from(2);
    };
    let args: Vec<String> = std::env::args().skip(1).collect();
    if let Ok(mut file) = fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(dir.join("args.txt"))
    {
        let _ = writeln!(file, "{}", args.join(" "));
    }
    let _ = fs::write(
        dir.join("temp.txt"),
        std::env::var("TEMP").unwrap_or_default(),
    );
    let broken = args.last().is_some_and(|url| url.contains("broken"));
    if broken || fs::read_to_string(dir.join("error.txt")).is_ok() {
        let error = fs::read_to_string(dir.join("error.txt")).unwrap_or_else(|_| {
            "ERROR: [youtube:tab] x: Unable to download webpage: HTTP Error 503".to_owned()
        });
        eprintln!("{error}");
        return ExitCode::from(1);
    }
    if let Ok(feed) = fs::read_to_string(dir.join("feed.json")) {
        // A single line, like `-J`.
        println!("{}", feed.replace(['\r', '\n'], " "));
        ExitCode::SUCCESS
    } else {
        eprintln!(
            "ERROR: Unable to download webpage: <urlopen error [Errno 11001] getaddrinfo failed>"
        );
        ExitCode::from(1)
    }
}
