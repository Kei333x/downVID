//! Fake yt-dlp for the `dv-queue` tests. Never used by the app.
//!
//! Accepts the arguments of `download_args` and `analyze_args`. With `-J` (analysis) it prints
//! the JSON of a real fixture from `tests/fixtures/ytdlp/`; otherwise it simulates a download
//! and writes the final file in the `-P` folder without the `temp:` prefix.
//!
//! # Configuration
//! Each variable is read from the environment or, if missing, from the `fake-ytdlp.env` file
//! next to the executable (`NAME=value` lines): this way each test uses a copy of the binary
//! with its own configuration, which also applies to the analysis, which receives no variables
//! from the caller.
//! - `FAKE_YTDLP_SCENARIO`: `ok` (default), `slow`, `fail-network-then-ok`, `private`,
//!   `hang`, `crash`, `rewrite-cookies` (like `ok`, then rewrites the `--cookies` file as
//!   yt-dlp does on exit).
//! - `FAKE_YTDLP_STEP_MS` (50): spacing between the lines of `slow` and of those before an error.
//! - `FAKE_YTDLP_STEPS` (20): `DVPROG` lines per stream in `slow`.
//! - `FAKE_YTDLP_FAILS` (1): download invocations that fail in `fail-network-then-ok`.
//! - `FAKE_YTDLP_FAIL_LINES` (0): `DVPROG` lines printed before the error.
//! - `FAKE_YTDLP_EXIT_AFTER_MS`: with `ok`/`slow`, one line and then a successful exit after
//!   this time from the start.
//! - `FAKE_YTDLP_ANALYZE`: `video` (default, `yt_basic.json`), `playlist`
//!   (`yt_playlist_small.json`) or `page` (one page with two videos, the first without a title).
//! - `FAKE_YTDLP_ANALYZE_MS` (0): analysis delay.
//! - `FAKE_YTDLP_UNSUPPORTED`: the analysis of a URL containing this text fails with the real
//!   "Unsupported URL" error (unsupported site).
//! - `FAKE_YTDLP_UNEXTRACTABLE`: the analysis of a URL containing this text fails as when yt-dlp
//!   knows the site but cannot read its data ("Unable to extract").
//! - `FAKE_YTDLP_SUBS` (0): with `1`, before the streams (in `ok`, `slow` and `hang`) it
//!   downloads an `.en.vtt` subtitle and converts it (`DVPP SubtitlesConvertor`), in yt-dlp's
//!   real order.
//! - `FAKE_YTDLP_SINGLE_STREAM`: with any value, `ok`/`slow` download a single stream
//!   (`mp4`, like a direct file) instead of video and audio.
//! - `FAKE_YTDLP_FINAL_NAME`: final file name relative to the `-P` folder (may contain `..`,
//!   like a template field that evaluates to `..`); defaults to the video name.
//! - `FAKE_YTDLP_KEEP_EXISTING`: with any value, if the final file already exists it is not
//!   rewritten and `DVFILE` is still printed (like yt-dlp with "has already been downloaded").
//! - `FAKE_YTDLP_CONTENT`: path of a file whose content becomes the final file (default: a short
//!   text, which is not a media file).
//! - `FAKE_YTDLP_LIST_COUNT`: number of items of the list the address turned out to be, printed
//!   on the `DVLIST` line (default 0: not a list, or of unknown length).
//! - `FAKE_YTDLP_STDERR`: lines (separated by `|`) printed on stderr at the start of the
//!   download, in every scenario, followed by a pause of `FAKE_YTDLP_STEP_MS`: text that on
//!   stderr can come from sites.
//! - `FAKE_YTDLP_STATE_DIR`: folder where invocations are recorded (see below).
//!
//! # State folder
//! - `invocations` / `analyses`: number of downloads and analyses started;
//! - `pids`: one PID per line, with the kind (`download`/`analyze`);
//! - `running/<pid>`: open for the whole life of the process and not deletable while open
//!   (on Windows without `FILE_SHARE_DELETE`): if it can be deleted, the process is dead;
//! - `max_concurrent`: maximum number of live instances counted at the start of each one;
//! - `completed`: one PID for each download that finished on its own successfully, written
//!   after `DVFILE`;
//! - `urls`: one `analyze|download <url>` line per invocation (the URL after `--`);
//! - `temps`: one `analyze|download <exists> <TEMP> <TMP>` line per invocation (separated by tabs;
//!   `exists`: the `TEMP` folder was there at the start);
//! - `analyze_cookies`: one URL per line, the analyses that received `--cookies`;
//! - `cookies_args`: one path per line, the `--cookies` value of each download that receives
//!   it; `cookies_seen`: content of that file at the start of the last download.
//!
//! Updates happen under a file lock (`lock`), released by the system even if the process is
//! terminated.

use std::collections::HashMap;
use std::env;
use std::fs::{self, File, OpenOptions};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::thread;
use std::time::{Duration, Instant};

const FIXTURES: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/../../../tests/fixtures");
const ENV_FILE: &str = "fake-ytdlp.env";
const STREAM_BYTES: u64 = 1_000_000;

fn main() -> ExitCode {
    let args: Vec<String> = env::args().skip(1).collect();
    let config = Config::load();
    let analyze = args.iter().any(|arg| arg == "-J");
    let state = config.get("FAKE_YTDLP_STATE_DIR").map(PathBuf::from);
    let registration = state.as_deref().map(|dir| register(dir, analyze));
    let invocation = registration.as_ref().map_or(1, |r| r.invocation);
    let url = args
        .iter()
        .skip_while(|arg| *arg != "--")
        .nth(1)
        .cloned()
        .unwrap_or_default();
    if let Some(dir) = &state
        && let Ok(mut urls) = OpenOptions::new()
            .create(true)
            .append(true)
            .open(dir.join("urls"))
    {
        let kind = if analyze { "analyze" } else { "download" };
        let _ = writeln!(urls, "{kind} {url}");
        record_environment(dir, kind);
        if analyze && cookies_arg(&args).is_some() {
            append_line(&dir.join("analyze_cookies"), &url);
        }
    }

    let unsupported = config
        .get("FAKE_YTDLP_UNSUPPORTED")
        .is_some_and(|needle| url.contains(&needle));
    let unextractable = config
        .get("FAKE_YTDLP_UNEXTRACTABLE")
        .is_some_and(|needle| url.contains(&needle));
    let code = if analyze && unextractable {
        err("ERROR: [generic] ep1: Unable to extract video data");
        1
    } else if analyze && unsupported {
        fail(&config, "unsupported__unsupported_url.txt")
    } else if analyze {
        run_analyze(&config, &url)
    } else {
        run_download(&config, &args, invocation)
    };

    // Completion marker, after `DVFILE`: a download that writes it had finished on its own.
    if code == 0
        && !analyze
        && let Some(dir) = &state
        && let Ok(mut completed) = OpenOptions::new()
            .create(true)
            .append(true)
            .open(dir.join("completed"))
    {
        let _ = writeln!(completed, "{}", std::process::id());
    }
    if let Some(registration) = registration {
        registration.release();
    }
    ExitCode::from(code)
}

fn append_line(path: &Path, line: &str) {
    if let Ok(mut file) = OpenOptions::new().create(true).append(true).open(path) {
        let _ = writeln!(file, "{line}");
    }
}

/// Records the temporary folder received from the caller.
fn record_environment(dir: &Path, kind: &str) {
    let [first, second] = ["TEMP", "TMP"].map(|name| env::var(name).unwrap_or_default());
    let exists = Path::new(&first).is_dir();
    append_line(
        &dir.join("temps"),
        &format!("{kind}\t{exists}\t{first}\t{second}"),
    );
}

/// Configuration: environment, then `fake-ytdlp.env` next to the executable.
struct Config {
    file: HashMap<String, String>,
}

impl Config {
    fn load() -> Self {
        let file = env::current_exe()
            .ok()
            .and_then(|exe| fs::read_to_string(exe.with_file_name(ENV_FILE)).ok())
            .map(|text| {
                text.lines()
                    .filter(|line| !line.trim_start().starts_with('#'))
                    .filter_map(|line| line.split_once('='))
                    .map(|(key, value)| (key.trim().to_owned(), value.trim().to_owned()))
                    .collect()
            })
            .unwrap_or_default();
        Self { file }
    }

    fn get(&self, key: &str) -> Option<String> {
        env::var(key)
            .ok()
            .or_else(|| self.file.get(key).cloned())
            .filter(|value| !value.is_empty())
    }

    fn number(&self, key: &str, default: u64) -> u64 {
        self.get(key)
            .and_then(|value| value.parse().ok())
            .unwrap_or(default)
    }
}

fn sleep_ms(ms: u64) {
    thread::sleep(Duration::from_millis(ms));
}

fn out(line: &str) {
    let mut stdout = io::stdout().lock();
    let _ = writeln!(stdout, "{line}");
    let _ = stdout.flush();
}

fn err(line: &str) {
    let mut stderr = io::stderr().lock();
    let _ = writeln!(stderr, "{line}");
    let _ = stderr.flush();
}

// ---------------------------------------------------------------------------------------------
// Analysis

fn run_analyze(config: &Config, url: &str) -> u8 {
    sleep_ms(config.number("FAKE_YTDLP_ANALYZE_MS", 0));
    if config.get("FAKE_YTDLP_ANALYZE").as_deref() == Some("page") {
        out(&format!(
            r#"{{"_type":"playlist","id":"post","title":"Post","extractor":"posts",
            "webpage_url":"{url}","entries":[
            {{"id":"clip-1","webpage_url":"{url}"}},
            {{"id":"clip-2","webpage_url":"{url}","title":"Second clip","duration":7}}]}}"#
        ));
        return 0;
    }
    let name = match config.get("FAKE_YTDLP_ANALYZE").as_deref() {
        Some("playlist") => "yt_playlist_small.json",
        _ => "yt_basic.json",
    };
    match fs::read_to_string(format!("{FIXTURES}/ytdlp/{name}")) {
        Ok(json) => {
            out(json.trim_end());
            0
        }
        Err(error) => {
            err(&format!("ERROR: fixture {name} not readable: {error}"));
            1
        }
    }
}

// ---------------------------------------------------------------------------------------------
// Download

/// Folders and URL derived from the `download_args` arguments.
struct Target {
    output_dir: PathBuf,
    temp_dir: Option<PathBuf>,
    /// Literal text of `-o` before the first `%(`: like yt-dlp, the file name includes it
    /// (e.g. the playlist index `03 - `).
    name_prefix: String,
}

fn parse_target(args: &[String]) -> Target {
    let mut output_dir = PathBuf::from(".");
    let mut temp_dir = None;
    let mut name_prefix = String::new();
    let mut iter = args.iter();
    while let Some(arg) = iter.next() {
        if arg == "--" {
            break;
        }
        if arg == "-o"
            && let Some(template) = iter.next()
        {
            template
                .split("%(")
                .next()
                .unwrap_or_default()
                .clone_into(&mut name_prefix);
        }
        if arg == "-P"
            && let Some(value) = iter.next()
        {
            match value.strip_prefix("temp:") {
                Some(temp) => temp_dir = Some(PathBuf::from(temp)),
                None => output_dir = PathBuf::from(value),
            }
        }
    }
    Target {
        output_dir,
        temp_dir,
        name_prefix,
    }
}

/// Value of `--cookies` (before `--`).
fn cookies_arg(args: &[String]) -> Option<PathBuf> {
    let mut iter = args.iter().take_while(|arg| *arg != "--");
    while let Some(arg) = iter.next() {
        if arg == "--cookies" {
            return iter.next().map(PathBuf::from);
        }
    }
    None
}

/// Records the `--cookies` file and its content in the state folder.
fn record_cookies(config: &Config, cookies: &Path) {
    let Some(dir) = config.get("FAKE_YTDLP_STATE_DIR").map(PathBuf::from) else {
        return;
    };
    if let Ok(mut file) = OpenOptions::new()
        .create(true)
        .append(true)
        .open(dir.join("cookies_args"))
    {
        let _ = writeln!(file, "{}", cookies.display());
    }
    let seen = fs::read(cookies).unwrap_or_else(|error| format!("UNREADABLE: {error}").into());
    let _ = fs::write(dir.join("cookies_seen"), seen);
}

fn run_download(config: &Config, args: &[String], invocation: u64) -> u8 {
    let target = parse_target(args);
    let cookies = cookies_arg(args);
    if let Some(cookies) = &cookies {
        record_cookies(config, cookies);
    }
    if let Some(lines) = config.get("FAKE_YTDLP_STDERR") {
        for line in lines.split('|') {
            err(line);
        }
        // Separate pipes: the pause makes these lines get read before those on stdout.
        sleep_ms(config.number("FAKE_YTDLP_STEP_MS", 50));
    }
    let scenario = config.get("FAKE_YTDLP_SCENARIO").unwrap_or_default();
    match scenario.as_str() {
        "rewrite-cookies" => {
            let code = download(config, &target, 2, false);
            // Like yt-dlp: on exit the cookie jar is saved to the `--cookies` file.
            if let Some(cookies) = &cookies {
                let _ = fs::write(
                    cookies,
                    "# Netscape HTTP Cookie File\nrewritten by the fake\n",
                );
            }
            code
        }
        "slow" => download(config, &target, config.number("FAKE_YTDLP_STEPS", 20), true),
        "fail-network-then-ok" => {
            if invocation <= config.number("FAKE_YTDLP_FAILS", 1) {
                fail(config, "network__connection_reset.txt")
            } else {
                download(config, &target, 2, false)
            }
        }
        "private" => fail(config, "private__this_video_is_private.txt"),
        "hang" => {
            subtitles(config);
            progress_line("f137", 1, 0);
            loop {
                // Silence until termination.
                sleep_ms(1000);
            }
        }
        "crash" => 3,
        _ => download(config, &target, 2, false),
    }
}

/// `DVPROG` line (same format as the `download_args` template).
fn progress_line(format_id: &str, done: u64, eta: u64) {
    let status = if done >= STREAM_BYTES {
        "finished"
    } else {
        "downloading"
    };
    out(&format!(
        "DVPROG {{\"status\": \"{status}\", \"downloaded_bytes\": {done}, \"total_bytes\": \
         {STREAM_BYTES}, \"filename\": \"Fake Video [fake0001].{format_id}.mp4\", \"speed\": \
         250000.0, \"eta\": {eta}}}"
    ));
}

/// With `FAKE_YTDLP_SUBS=1`: subtitle downloaded and converted before the streams, as yt-dlp
/// does with `--convert-subs` (postprocessor of the `before_dl` stage).
fn subtitles(config: &Config) {
    if config.number("FAKE_YTDLP_SUBS", 0) != 1 {
        return;
    }
    for (status, done) in [
        ("downloading", 1024),
        ("downloading", 1480),
        ("finished", 1480),
    ] {
        out(&format!(
            "DVPROG {{\"status\": \"{status}\", \"downloaded_bytes\": {done}, \"total_bytes\": \
             null, \"filename\": \"Fake Video [fake0001].en.vtt\"}}"
        ));
    }
    for status in ["started", "finished"] {
        err(&format!(
            "DVPP {{\"status\": \"{status}\", \"postprocessor\": \"SubtitlesConvertor\"}}"
        ));
    }
    // Stdout and stderr are separate pipes: the pause makes the `DVPP` lines get read before
    // the stream lines, as in the real order.
    sleep_ms(config.number("FAKE_YTDLP_STEP_MS", 50));
}

fn download(config: &Config, target: &Target, steps: u64, slow: bool) -> u8 {
    let started = Instant::now();
    subtitles(config);
    let step_ms = if slow {
        config.number("FAKE_YTDLP_STEP_MS", 50)
    } else {
        0
    };
    let steps = steps.max(1);
    let mut part = target.temp_dir.as_ref().and_then(|dir| {
        fs::create_dir_all(dir).ok()?;
        File::create(dir.join("Fake Video [fake0001].mp4.part")).ok()
    });

    if let Some(exit_after) = config.get("FAKE_YTDLP_EXIT_AFTER_MS") {
        // One line, then a successful exit `exit_after` ms after the start.
        progress_line("f137", 1, 1);
        let exit_after = Duration::from_millis(exit_after.parse().unwrap_or(0));
        if let Some(rest) = exit_after.checked_sub(started.elapsed()) {
            thread::sleep(rest);
        }
        progress_line("f137", STREAM_BYTES, 0);
        progress_line("f140", STREAM_BYTES, 0);
    } else {
        // A direct file (video found in the page) has a single stream.
        let single: &[&str] = &["mp4"];
        let pair: &[&str] = &["f137", "f140"];
        let streams = if config.get("FAKE_YTDLP_SINGLE_STREAM").is_some() {
            single
        } else {
            pair
        };
        for &format_id in streams {
            for step in 1..=steps {
                let done = STREAM_BYTES * step / steps;
                progress_line(format_id, done, steps - step);
                if let Some(file) = part.as_mut() {
                    let _ = file.write_all(&[0u8; 64]);
                }
                if step_ms > 0 {
                    // Pacing of the `slow` scenario.
                    sleep_ms(step_ms);
                }
            }
        }
    }
    drop(part);

    for (postprocessor, status) in [
        ("Merger", "started"),
        ("Merger", "finished"),
        ("MoveFiles", "started"),
        ("MoveFiles", "finished"),
    ] {
        err(&format!(
            "DVPP {{\"status\": \"{status}\", \"postprocessor\": \"{postprocessor}\"}}"
        ));
    }
    let _ = fs::create_dir_all(&target.output_dir);
    // Like yt-dlp: the file is completed in the temporary folder, `MoveFiles` moves it with a
    // rename to the destination and only afterwards `after_move` prints `DVFILE`.
    let final_path = target.output_dir.join(
        config
            .get("FAKE_YTDLP_FINAL_NAME")
            .unwrap_or_else(|| format!("{}Fake Video [fake0001].mp4", target.name_prefix)),
    );
    let staged = target.temp_dir.as_ref().map_or_else(
        || final_path.with_extension("tmp"),
        |dir| dir.join("merged.mp4"),
    );
    let keep = config.get("FAKE_YTDLP_KEEP_EXISTING").is_some() && final_path.exists();
    let moved = if keep {
        Ok(())
    } else {
        let content = config
            .get("FAKE_YTDLP_CONTENT")
            .map_or_else(|| Ok(b"fake video".to_vec()), fs::read);
        content
            .and_then(|content| fs::write(&staged, content))
            .and_then(|()| fs::rename(&staged, &final_path))
    };
    if let Err(error) = moved {
        err(&format!("ERROR: Unable to write file: {error}"));
        return 1;
    }
    let count = config.number("FAKE_YTDLP_LIST_COUNT", 0);
    out(&format!("DVLIST {count} {}", u8::from(count > 0)));
    out(&format!("DVFILE {}", final_path.display()));
    0
}

/// Prints the error lines of a real fixture (without comments) and exits with 1.
fn fail(config: &Config, fixture: &str) -> u8 {
    let lines = config.number("FAKE_YTDLP_FAIL_LINES", 0);
    let step_ms = config.number("FAKE_YTDLP_STEP_MS", 50);
    for step in 1..=lines {
        progress_line("f137", STREAM_BYTES * step / (lines + 1), lines - step);
        // Simulated work before the error.
        sleep_ms(step_ms);
    }
    match fs::read_to_string(format!("{FIXTURES}/errors/{fixture}")) {
        Ok(text) => {
            for line in text.lines().filter(|line| !line.starts_with('#')) {
                err(line);
            }
        }
        Err(error) => err(&format!("ERROR: fixture {fixture} not readable: {error}")),
    }
    1
}

// ---------------------------------------------------------------------------------------------
// State folder

struct Registration {
    invocation: u64,
    running: Option<(File, PathBuf)>,
}

impl Registration {
    /// Spontaneous exit: the `running/<pid>` file is closed and deleted.
    fn release(self) {
        if let Some((file, path)) = self.running {
            drop(file);
            let _ = fs::remove_file(path);
        }
    }
}

fn register(dir: &Path, analyze: bool) -> Registration {
    let running_dir = dir.join("running");
    let _ = fs::create_dir_all(&running_dir);
    let lock = acquire_lock(dir);
    let pid = std::process::id();

    let counter = dir.join(if analyze { "analyses" } else { "invocations" });
    let invocation = read_number(&counter) + 1;
    let _ = fs::write(&counter, invocation.to_string());
    if let Ok(mut pids) = OpenOptions::new()
        .create(true)
        .append(true)
        .open(dir.join("pids"))
    {
        let kind = if analyze { "analyze" } else { "download" };
        let _ = writeln!(pids, "{pid} {kind}");
    }

    let own = running_dir.join(pid.to_string());
    let running = open_running(&own).ok().map(|file| (file, own.clone()));
    let mut alive = u64::from(running.is_some());
    if let Ok(entries) = fs::read_dir(&running_dir) {
        for entry in entries.flatten() {
            let path = entry.path();
            if path != own && is_alive(&path) {
                alive += 1;
            }
        }
    }
    let max_path = dir.join("max_concurrent");
    let max = read_number(&max_path).max(alive);
    let _ = fs::write(&max_path, max.to_string());
    drop(lock);

    Registration {
        invocation,
        running,
    }
}

fn read_number(path: &Path) -> u64 {
    fs::read_to_string(path)
        .ok()
        .and_then(|text| text.trim().parse().ok())
        .unwrap_or(0)
}

/// Exclusive lock on the state folder.
#[cfg(windows)]
fn acquire_lock(dir: &Path) -> File {
    use std::os::windows::fs::OpenOptionsExt;
    loop {
        // `share_mode(0)`: nobody else can open the file while it is open; the system closes it
        // even if the process is terminated.
        match OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .share_mode(0)
            .open(dir.join("lock"))
        {
            Ok(file) => return file,
            // Lock held by another instance.
            Err(_) => sleep_ms(1),
        }
    }
}

/// Outside Windows: file created exclusively (not released if the process dies).
#[cfg(not(windows))]
fn acquire_lock(dir: &Path) -> File {
    let path = dir.join("lock.d");
    loop {
        if fs::create_dir(&path).is_ok() {
            let _ = fs::remove_dir(&path);
            if let Ok(file) = OpenOptions::new()
                .create(true)
                .append(true)
                .open(dir.join("lock"))
            {
                return file;
            }
        }
        // Lock held by another instance.
        sleep_ms(1);
    }
}

/// `running/<pid>` file: on Windows opened without delete sharing.
#[cfg(windows)]
fn open_running(path: &Path) -> io::Result<File> {
    use std::os::windows::fs::OpenOptionsExt;
    const FILE_SHARE_READ: u32 = 1;
    OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .share_mode(FILE_SHARE_READ)
        .open(path)
}

#[cfg(not(windows))]
fn open_running(path: &Path) -> io::Result<File> {
    File::create(path)
}

/// True if the process of the `running/<pid>` file is alive; if it is dead the file is deleted.
#[cfg(windows)]
fn is_alive(path: &Path) -> bool {
    fs::remove_file(path).is_err()
}

#[cfg(not(windows))]
fn is_alive(path: &Path) -> bool {
    let alive = path
        .file_name()
        .is_some_and(|pid| Path::new("/proc").join(pid).exists());
    if !alive {
        let _ = fs::remove_file(path);
    }
    alive
}
