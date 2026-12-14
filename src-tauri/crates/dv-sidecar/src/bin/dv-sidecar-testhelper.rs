//! Helper used only by the `dv-sidecar` integration tests (`tests/process.rs`).
//!
//! Subcommands:
//! - `emit`: writes interleaved lines to stdout and stderr, with `\n`, `\r\n` and bare `\r`.
//! - `emit-bad-utf8`: writes bytes that are not valid UTF-8.
//! - `sleep <ms>`: sleeps for the given number of milliseconds.
//! - `tree <ms>`: starts itself as `sleep <ms>` (grandchild), prints `child-pid=<pid>`, then sleeps.
//! - `orphan <ms>`: starts itself as `sleep <ms>` (grandchild), prints `child-pid=<pid>` and exits
//!   immediately, leaving the grandchild alive in the job (like yt-dlp exiting and leaving ffmpeg).
//! - `long <bytes>`: writes a single line of about `bytes` bytes, then `end`.
//! - `flood <n>`: writes `n` lines to stdout without pauses.
//! - `exit <code>`: exits with the given code.
//! - `env <NAME>`: prints the value of the environment variable.
//! - `cwd`: prints the current directory.

use std::env;
use std::io::{self, Write};
use std::process::{Command, Stdio};
use std::thread;
use std::time::Duration;

fn main() {
    let args: Vec<String> = env::args().skip(1).collect();
    let code = match args
        .iter()
        .map(String::as_str)
        .collect::<Vec<_>>()
        .as_slice()
    {
        ["emit"] => emit(),
        ["emit-bad-utf8"] => emit_bad_utf8(),
        ["sleep", ms] => sleep(ms),
        ["tree", ms] => tree(ms),
        ["orphan", ms] => orphan(ms),
        ["flood", n] => flood(n),
        ["long", bytes] => long_line(bytes),
        ["exit", code] => code.parse().unwrap_or(99),
        ["env", name] => {
            println!("{}", env::var(name).unwrap_or_default());
            0
        }
        ["cwd"] => {
            println!(
                "{}",
                env::current_dir()
                    .map(|d| d.display().to_string())
                    .unwrap_or_default()
            );
            0
        }
        _ => {
            eprintln!(
                "usage: dv-sidecar-testhelper <emit|emit-bad-utf8|sleep ms|tree ms|orphan ms|flood n|long bytes|exit code|env NAME|cwd>"
            );
            2
        }
    };
    std::process::exit(code);
}

fn emit() -> i32 {
    let mut out = io::stdout().lock();
    let mut err = io::stderr().lock();
    let steps: [(&str, &[u8]); 6] = [
        ("out", b"out1\n"),
        ("err", b"err1\n"),
        ("out", b"out2\r\n"),
        ("err", b"err2\r\n"),
        ("out", b"progress 1\rprogress 2\rfinal\n"),
        ("out", b"no newline at end"),
    ];
    for (stream, bytes) in steps {
        let result = if stream == "out" {
            out.write_all(bytes).and_then(|()| out.flush())
        } else {
            err.write_all(bytes).and_then(|()| err.flush())
        };
        if result.is_err() {
            return 3;
        }
    }
    0
}

fn emit_bad_utf8() -> i32 {
    let mut out = io::stdout().lock();
    if out
        .write_all(b"\xff\xfeok\n")
        .and_then(|()| out.flush())
        .is_err()
    {
        return 3;
    }
    0
}

fn sleep(ms: &str) -> i32 {
    let Ok(ms) = ms.parse::<u64>() else {
        return 2;
    };
    thread::sleep(Duration::from_millis(ms));
    0
}

/// A single line of `bytes` bytes of the character "é" (2 bytes each in UTF-8), then `end`.
fn long_line(bytes: &str) -> i32 {
    let Ok(bytes) = bytes.parse::<usize>() else {
        return 2;
    };
    let line = "é".repeat(bytes / 2);
    let mut out = io::stdout().lock();
    if writeln!(out, "{line}")
        .and_then(|()| writeln!(out, "end"))
        .is_err()
    {
        return 3;
    }
    0
}

fn flood(n: &str) -> i32 {
    let Ok(n) = n.parse::<u64>() else {
        return 2;
    };
    let mut out = io::BufWriter::new(io::stdout().lock());
    for i in 0..n {
        if writeln!(out, "line number {i} with some text to fill the pipe").is_err() {
            return 3;
        }
    }
    if out.flush().is_err() {
        return 3;
    }
    0
}

/// Starts `sleep <ms>` as a grandchild and prints its PID.
fn spawn_sleeper(ms: u64) -> Option<std::process::Child> {
    let me = env::current_exe().ok()?;
    let child = Command::new(me)
        .arg("sleep")
        .arg(ms.to_string())
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .ok()?;
    println!("child-pid={}", child.id());
    io::stdout().flush().ok()?;
    Some(child)
}

fn orphan(ms: &str) -> i32 {
    let Ok(ms) = ms.parse::<u64>() else {
        return 2;
    };
    // Exit without waiting for or killing the grandchild: it must stay alive in the job.
    if spawn_sleeper(ms).is_some() { 0 } else { 3 }
}

fn tree(ms: &str) -> i32 {
    let Ok(ms) = ms.parse::<u64>() else {
        return 2;
    };
    let Some(mut child) = spawn_sleeper(ms) else {
        return 3;
    };
    thread::sleep(Duration::from_millis(ms));
    // Not reached in the tests (we are killed first), but avoids leaving orphans anyway.
    let _ = child.kill();
    0
}
