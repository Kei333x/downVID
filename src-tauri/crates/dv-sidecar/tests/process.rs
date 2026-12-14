//! Integration tests for the process runner (`dv_sidecar::process`).
//!
//! They use the `dv-sidecar-testhelper` helper binary (see `src/bin/`). Long-running processes
//! sleep for at most `LONG_SLEEP_MS`: even if a test fails, nothing stays alive for long.
//! On Windows, the Job Object also dies with the test process.
#![allow(clippy::unwrap_used)] // `unwrap` is allowed in tests

use std::path::Path;
use std::time::{Duration, Instant};

use dv_sidecar::process::{CommandSpec, ExitInfo, OutputLine, ProcessError, RunningProcess};

const HELPER: &str = env!("CARGO_BIN_EXE_dv-sidecar-testhelper");
/// Duration of the "long" processes: long enough for the tests, short enough not to leave orphans.
const LONG_SLEEP_MS: &str = "20000";

fn helper() -> CommandSpec {
    CommandSpec::new(HELPER)
}

async fn collect(process: &mut RunningProcess) -> Vec<OutputLine> {
    let mut lines = Vec::new();
    while let Some(line) = process.next_line().await {
        lines.push(line);
    }
    lines
}

fn texts(lines: &[OutputLine], pick: fn(&OutputLine) -> Option<&str>) -> Vec<&str> {
    lines.iter().filter_map(pick).collect()
}

fn stdout(line: &OutputLine) -> Option<&str> {
    match line {
        OutputLine::Stdout(text) => Some(text),
        OutputLine::Stderr(_) => None,
    }
}

fn stderr(line: &OutputLine) -> Option<&str> {
    match line {
        OutputLine::Stderr(text) => Some(text),
        OutputLine::Stdout(_) => None,
    }
}

#[tokio::test]
async fn reads_interleaved_stdout_and_stderr_with_cr_handling() {
    let mut process = RunningProcess::spawn(helper().arg("emit")).await.unwrap();
    let lines = collect(&mut process).await;

    assert_eq!(
        texts(&lines, stdout),
        [
            "out1",
            "out2",
            "progress 1",
            "progress 2",
            "final",
            "no newline at end"
        ]
    );
    assert_eq!(texts(&lines, stderr), ["err1", "err2"]);

    let exit = process.wait().await.unwrap();
    assert_eq!(
        exit,
        ExitInfo {
            code: Some(0),
            killed: false,
            timed_out: false
        }
    );
    assert!(exit.success());
}

#[tokio::test]
async fn invalid_utf8_is_replaced() {
    let mut process = RunningProcess::spawn(helper().arg("emit-bad-utf8"))
        .await
        .unwrap();
    let lines = collect(&mut process).await;
    assert_eq!(lines, [OutputLine::Stdout("\u{FFFD}\u{FFFD}ok".into())]);
    assert!(process.wait().await.unwrap().success());
}

#[tokio::test]
async fn exit_code_is_reported() {
    let process = RunningProcess::spawn(helper().args(["exit", "7"]))
        .await
        .unwrap();
    let exit = process.wait().await.unwrap();
    assert_eq!(exit.code, Some(7));
    assert!(!exit.killed);
    assert!(!exit.timed_out);
    assert!(!exit.success());
}

#[tokio::test]
async fn env_and_cwd_are_applied() {
    let dir = std::env::temp_dir();
    let mut process = RunningProcess::spawn(
        helper()
            .args(["env", "DV_SIDECAR_TEST_VAR"])
            .env("DV_SIDECAR_TEST_VAR", "hello")
            .cwd(&dir),
    )
    .await
    .unwrap();
    assert_eq!(
        collect(&mut process).await,
        [OutputLine::Stdout("hello".into())]
    );
    assert!(process.wait().await.unwrap().success());

    let mut process = RunningProcess::spawn(helper().arg("cwd").cwd(&dir))
        .await
        .unwrap();
    let lines = collect(&mut process).await;
    let reported = Path::new(lines[0].text());
    assert_eq!(
        reported.canonicalize().unwrap(),
        dir.canonicalize().unwrap()
    );
    assert!(process.wait().await.unwrap().success());
}

#[tokio::test]
async fn missing_program_is_a_typed_error() {
    let missing = std::env::temp_dir().join("dv-sidecar-does-not-exist-12345.exe");
    let error = RunningProcess::spawn(CommandSpec::new(&missing))
        .await
        .err()
        .unwrap();
    assert!(
        matches!(&error, ProcessError::ProgramNotFound(path) if path == &missing),
        "unexpected error: {error:?}"
    );
}

#[tokio::test]
async fn pid_is_available_and_wait_after_kill_reports_killed() {
    let process = RunningProcess::spawn(helper().args(["sleep", LONG_SLEEP_MS]))
        .await
        .unwrap();
    assert!(process.pid().is_some());

    process.kill_tree().unwrap();
    process.kill_tree().unwrap(); // idempotent

    let started = Instant::now();
    let exit = process.wait().await.unwrap();
    assert!(
        started.elapsed() < Duration::from_secs(5),
        "wait after kill too slow"
    );
    assert!(exit.killed);
    assert!(!exit.timed_out);
    assert!(!exit.success());
}

#[tokio::test]
async fn timeout_during_wait_kills_the_process() {
    let process = RunningProcess::spawn(
        helper()
            .args(["sleep", LONG_SLEEP_MS])
            .timeout(Duration::from_millis(300)),
    )
    .await
    .unwrap();

    let started = Instant::now();
    let exit = process.wait().await.unwrap();
    assert!(
        started.elapsed() < Duration::from_secs(5),
        "the timeout did not kill the process"
    );
    assert!(exit.timed_out);
    assert!(exit.killed);
}

#[tokio::test]
async fn timeout_during_next_line_kills_the_process_and_closes_streams() {
    let mut process = RunningProcess::spawn(
        helper()
            .args(["sleep", LONG_SLEEP_MS])
            .timeout(Duration::from_millis(300)),
    )
    .await
    .unwrap();

    let started = Instant::now();
    let lines = collect(&mut process).await;
    assert!(
        started.elapsed() < Duration::from_secs(5),
        "the timeout did not close the streams"
    );
    assert!(lines.is_empty());
    assert!(process.timed_out());

    let exit = process.wait().await.unwrap();
    assert!(exit.timed_out);
    assert!(exit.killed);
}

#[tokio::test]
async fn kill_handle_from_another_task_pauses_the_process() {
    let process = RunningProcess::spawn(helper().args(["sleep", LONG_SLEEP_MS]))
        .await
        .unwrap();
    let handle = process.kill_handle();
    let clone = handle.clone();
    assert_eq!(handle.pid(), process.pid());

    // Another task (possibly on another thread) pauses the process while we wait.
    let pauser = tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(200)).await;
        clone.kill_tree().unwrap();
    });

    let started = Instant::now();
    let exit = process.wait().await.unwrap();
    pauser.await.unwrap();
    assert!(
        started.elapsed() < Duration::from_secs(5),
        "wait was not interrupted by the kill_handle"
    );
    assert!(exit.killed);
    assert!(!exit.timed_out);
    handle.kill_tree().unwrap(); // after the end: terminates the (empty) job, does not change the outcome
}

/// Reads until EOF and requests the kill **without yielding** in between: the process
/// exited on its own before the request, so it must not be reported as `killed`. Repeated
/// because the faulty implementation failed depending on scheduling.
async fn kill_right_after_eof_is_not_reported_as_killed() {
    for iteration in 0..20 {
        let mut process = RunningProcess::spawn(helper().arg("emit")).await.unwrap();
        let handle = process.kill_handle();
        let _ = collect(&mut process).await;

        handle.kill_tree().unwrap();
        process.kill_tree().unwrap();
        let exit = process.wait().await.unwrap();
        assert_eq!(exit.code, Some(0), "iteration {iteration}");
        assert!(
            !exit.killed,
            "iteration {iteration}: spontaneous exit reported as killed"
        );
        assert!(!exit.timed_out, "iteration {iteration}");
        assert!(exit.success(), "iteration {iteration}");
    }
}

#[tokio::test]
async fn kill_after_natural_exit_is_not_reported_as_killed() {
    kill_right_after_eof_is_not_reported_as_killed().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn kill_after_natural_exit_is_not_reported_as_killed_multi_thread() {
    kill_right_after_eof_is_not_reported_as_killed().await;
}

#[tokio::test]
async fn timeout_fires_without_anyone_reading_or_waiting() {
    let process = RunningProcess::spawn(
        helper()
            .args(["sleep", LONG_SLEEP_MS])
            .timeout(Duration::from_millis(300)),
    )
    .await
    .unwrap();
    let handle = process.kill_handle();

    // Nobody calls next_line/wait: the watchdog must fire anyway.
    let started = Instant::now();
    while !handle.timed_out() {
        assert!(
            started.elapsed() < Duration::from_secs(5),
            "the watchdog did not fire"
        );
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    let exit = process.wait().await.unwrap();
    assert!(exit.timed_out);
    assert!(exit.killed);
}

#[tokio::test]
async fn many_unread_lines_then_wait_does_not_deadlock() {
    // Far more lines than the channel (1024) can hold.
    let process = RunningProcess::spawn(helper().args(["flood", "50000"]))
        .await
        .unwrap();
    // Scenario: nobody reads, so the channel fills up, the readers stop on `send` and the
    // child blocks on the full pipe. `wait` must unblock everything.
    tokio::time::sleep(Duration::from_millis(300)).await;
    #[cfg(windows)]
    assert!(
        tree::is_alive(process.pid().unwrap()),
        "the child should be blocked on the full pipe, not already exited"
    );
    let exit = tokio::time::timeout(Duration::from_secs(10), process.wait())
        .await
        .expect("wait deadlocked with unread lines")
        .unwrap();
    assert!(exit.success());
}

/// Tests that require the Job Object and `tasklist`: Windows only.
#[cfg(windows)]
mod tree {
    use super::{LONG_SLEEP_MS, helper};
    use dv_sidecar::process::{KillHandle, OutputLine, RunningProcess};
    use std::process::Command;
    use std::time::{Duration, Instant};

    const HELPER_IMAGE: &str = "dv-sidecar-testhelper.exe";

    /// True if a process with that PID and the helper's image exists.
    /// `tasklist` in CSV: `"image","PID","session","n.","memory"` or an informational
    /// (localized) message if there is nothing.
    pub(super) fn is_alive(pid: u32) -> bool {
        let output = Command::new("tasklist")
            .args(["/FI", &format!("PID eq {pid}"), "/FO", "CSV", "/NH"])
            .output()
            .expect("tasklist cannot be run");
        let text = String::from_utf8_lossy(&output.stdout);
        let needle = format!("\"{pid}\"");
        text.lines()
            .any(|line| line.contains(&needle) && line.contains(HELPER_IMAGE))
    }

    fn wait_until_dead(pid: u32, limit: Duration) -> bool {
        let started = Instant::now();
        while started.elapsed() < limit {
            if !is_alive(pid) {
                return true;
            }
            std::thread::sleep(Duration::from_millis(100));
        }
        false
    }

    /// Starts the tree (parent `tree` → grandchild `sleep`) and returns `(process, parent pid, grandchild pid)`,
    /// after checking that both are alive.
    async fn spawn_tree() -> (RunningProcess, u32, u32) {
        let mut process = RunningProcess::spawn(helper().args(["tree", LONG_SLEEP_MS]))
            .await
            .unwrap();
        let parent_pid = process.pid().unwrap();

        let first = process
            .next_line()
            .await
            .expect("the parent must print the child pid");
        let OutputLine::Stdout(text) = first else {
            panic!("unexpected line on stderr: {first:?}");
        };
        let grandchild_pid: u32 = text
            .strip_prefix("child-pid=")
            .and_then(|pid| pid.parse().ok())
            .unwrap_or_else(|| panic!("unexpected line: {text}"));

        assert!(is_alive(parent_pid), "parent {parent_pid} should be alive");
        assert!(
            is_alive(grandchild_pid),
            "grandchild {grandchild_pid} should be alive"
        );
        (process, parent_pid, grandchild_pid)
    }

    #[tokio::test]
    async fn kill_tree_kills_parent_and_grandchild() {
        let (process, parent_pid, grandchild_pid) = spawn_tree().await;

        let started = Instant::now();
        process.kill_tree().unwrap();
        let exit = process.wait().await.unwrap();
        assert!(exit.killed);
        // The parent would sleep for LONG_SLEEP_MS: if `wait` returns quickly, it is because we killed it.
        assert!(
            started.elapsed() < Duration::from_secs(5),
            "wait after kill_tree too slow: the parent exited on its own"
        );

        assert!(
            wait_until_dead(parent_pid, Duration::from_secs(5)),
            "parent {parent_pid} is still alive after kill_tree"
        );
        assert!(
            wait_until_dead(grandchild_pid, Duration::from_secs(5)),
            "grandchild {grandchild_pid} is still alive after kill_tree"
        );
    }

    #[tokio::test]
    async fn drop_without_kill_tree_kills_parent_and_grandchild() {
        let (process, parent_pid, grandchild_pid) = spawn_tree().await;

        drop(process);

        assert!(
            wait_until_dead(parent_pid, Duration::from_secs(5)),
            "parent {parent_pid} is still alive after the drop"
        );
        assert!(
            wait_until_dead(grandchild_pid, Duration::from_secs(5)),
            "grandchild {grandchild_pid} is still alive after the drop"
        );
    }

    /// Like `wait_until_dead`, but yields to the runtime between checks
    /// (needed when the supervisor is what terminates the process).
    async fn wait_until_dead_async(pid: u32, limit: Duration) -> bool {
        let started = Instant::now();
        while started.elapsed() < limit {
            if !is_alive(pid) {
                return true;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        false
    }

    /// Starts `orphan` (the direct child starts the grandchild and exits immediately) and waits for
    /// the direct child to exit. Returns `(process, handle, grandchild pid)` with the grandchild still alive.
    async fn spawn_orphan() -> (RunningProcess, KillHandle, u32) {
        let mut process = RunningProcess::spawn(helper().args(["orphan", LONG_SLEEP_MS]))
            .await
            .unwrap();
        let handle = process.kill_handle();
        let parent_pid = process.pid().unwrap();

        let first = process
            .next_line()
            .await
            .expect("the parent must print the child pid")
            .into_text();
        let grandchild_pid: u32 = first
            .strip_prefix("child-pid=")
            .and_then(|pid| pid.parse().ok())
            .unwrap_or_else(|| panic!("unexpected line: {first}"));

        assert!(
            wait_until_dead_async(parent_pid, Duration::from_secs(5)).await,
            "direct child {parent_pid} did not exit on its own"
        );
        // Scenario: the supervisor must have already observed the direct child's exit (this is
        // the case where the faulty implementation made kill and drop no-ops). The check with
        // `tasklist` can succeed on the first try without ever yielding to the runtime.
        tokio::time::sleep(Duration::from_millis(300)).await;
        assert!(
            is_alive(grandchild_pid),
            "grandchild {grandchild_pid} should still be alive"
        );
        (process, handle, grandchild_pid)
    }

    #[tokio::test]
    async fn drop_after_child_exit_kills_the_orphan_even_with_a_live_kill_handle() {
        let (process, handle, grandchild_pid) = spawn_orphan().await;

        drop(process);

        // The drop terminates the job synchronously: no need to yield.
        assert!(
            wait_until_dead(grandchild_pid, Duration::from_secs(5)),
            "grandchild {grandchild_pid} is still alive after the drop (KillHandle still alive)"
        );
        drop(handle);
    }

    #[tokio::test]
    async fn kill_tree_after_child_exit_kills_the_orphan() {
        let (process, handle, grandchild_pid) = spawn_orphan().await;

        handle.kill_tree().unwrap();

        assert!(
            wait_until_dead_async(grandchild_pid, Duration::from_secs(5)).await,
            "grandchild {grandchild_pid} is still alive after kill_tree"
        );
        // The direct child had exited on its own before the request.
        let exit = process.wait().await.unwrap();
        assert_eq!(exit.code, Some(0));
        assert!(!exit.killed, "spontaneous exit reported as killed");
        drop(handle);
    }

    #[tokio::test]
    async fn timeout_kills_the_grandchild_too() {
        let mut process = RunningProcess::spawn(
            helper()
                .args(["tree", LONG_SLEEP_MS])
                .timeout(Duration::from_millis(2500)),
        )
        .await
        .unwrap();
        let first = process.next_line().await.unwrap().into_text();
        let grandchild_pid: u32 = first.strip_prefix("child-pid=").unwrap().parse().unwrap();
        assert!(is_alive(grandchild_pid));

        let started = Instant::now();
        let exit = process.wait().await.unwrap();
        assert!(exit.timed_out);
        assert!(
            started.elapsed() < Duration::from_secs(5),
            "wait after the timeout too slow: the parent exited on its own"
        );
        assert!(
            wait_until_dead(grandchild_pid, Duration::from_secs(5)),
            "grandchild {grandchild_pid} is still alive after the timeout"
        );
    }
}

/// The default limit splits a 1.5 MiB line; with a higher limit it arrives whole (needed
/// for the `yt-dlp -J` JSON, a single line that can exceed 1 MiB).
#[tokio::test]
async fn max_line_bytes_is_configurable_per_command() {
    const LEN: usize = 3 * 512 * 1024;

    let mut process = RunningProcess::spawn(helper().args(["long", &LEN.to_string()]))
        .await
        .unwrap();
    let lines = collect(&mut process).await;
    assert!(process.wait().await.unwrap().success());
    assert!(
        lines.len() > 2,
        "with the default limit the line must be split"
    );

    let mut process = RunningProcess::spawn(
        helper()
            .args(["long", &LEN.to_string()])
            .max_line_bytes(4 * 1024 * 1024),
    )
    .await
    .unwrap();
    let lines = collect(&mut process).await;
    assert!(process.wait().await.unwrap().success());
    let texts: Vec<&str> = lines.iter().map(OutputLine::text).collect();
    assert_eq!(texts.len(), 2);
    assert_eq!(texts[0].len(), LEN);
    assert!(texts[0].chars().all(|c| c == 'é'));
    assert_eq!(texts[1], "end");
}
