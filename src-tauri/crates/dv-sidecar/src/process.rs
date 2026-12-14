//! Running child processes (yt-dlp, ffmpeg, deno): line-by-line reading of stdout and stderr,
//! timeout, cancellation and guaranteed termination of the whole process tree.
//!
//! On Windows every process is assigned to a Job Object with `KILL_ON_JOB_CLOSE`
//! (see [`job`]): if the [`RunningProcess`] is dropped, or the app exits, the processes started
//! by the child (yt-dlp → ffmpeg) die too. On other platforms the fallback kills only the direct
//! child.
//!
//! # Architecture
//! The shared state (Job Object, kill request, already-decided outcome, `timed_out` flag) lives
//! in an `Arc` pointed to by the [`RunningProcess`], its [`KillHandle`]s and a "supervisor" task
//! that owns the `Child`: it waits for the exit, applies the timeout even if nobody is reading
//! or waiting, performs the kill and **decides the outcome** (`killed`/`timed_out`). Two reader
//! tasks turn stdout/stderr into lines ([`OutputLine`]).
//!
//! # Semantics of `killed`
//! Only the supervisor can query the child (`try_wait`), so it decides whether a kill request
//! (or the timeout) found the process still alive. A process that exited on its own **before**
//! the request is never reported as `killed`, even if the caller did not yield between the end
//! of reading and the `kill_tree`.
//!
//! Edge case: the streams are already at EOF but the process handle is not yet signalled (the
//! system closes the pipes during exit, a moment before signalling the process). In that case
//! the supervisor waits up to `EXIT_GRACE` (100 ms) for the exit before declaring `killed`.
//! A process that closes stdout/stderr but stays alive is therefore terminated with that delay.
//!
//! # Order of kill and tree termination
//! Terminating the job before the supervisor looks at the child's state would make a kill
//! indistinguishable from a spontaneous exit. For this reason [`KillHandle::kill_tree`]:
//! - if the outcome is not yet decided, records the request and wakes the supervisor, which
//!   checks the child and then terminates the tree (`TerminateJobObject` + kill of the direct
//!   child);
//! - if the outcome is already decided (direct child exited), terminates the job immediately:
//!   any descendants still alive (yt-dlp exited, ffmpeg still running) die.
//!
//! Request and decision go through the same mutex: if the request arrives while the supervisor
//! is closing for a spontaneous exit, one of the two sees the other and terminates the job.
//! Dropping the [`RunningProcess`], instead, **always and immediately** terminates the job (the
//! outcome can no longer be read by anyone), even if the direct child has already exited.
//!
//! # Known limitation: window between spawn and job assignment
//! std/tokio cannot start the process suspended, so the child starts and is assigned to the job
//! right after (microseconds). A process started by the child in that window would not enter the
//! job. For yt-dlp (which starts ffmpeg after seconds) this is irrelevant; the complete solution
//! would require `CreateProcessW` with `CREATE_SUSPENDED`.
//! If in that window the child exits on its own (e.g. wrong arguments),
//! `AssignProcessToJobObject` may fail: the spawn still succeeds and the real outcome is
//! available from [`RunningProcess::wait`].
//! If instead the assignment fails while the child is still alive, the child is terminated and
//! the spawn fails with [`ProcessError::JobObject`].
//!
//! # Very long lines
//! A line exceeding [`CommandSpec::max_line_bytes`] (default [`MAX_LINE_BYTES`], 1 MiB) is split
//! into several [`OutputLine`]s, so a process that never writes a terminator cannot make memory
//! grow without bound.
//!
//! Typical use:
//! ```no_run
//! # async fn example() -> Result<(), dv_sidecar::process::ProcessError> {
//! use dv_sidecar::process::{CommandSpec, OutputLine, RunningProcess};
//! use std::time::Duration;
//!
//! let spec = CommandSpec::new("yt-dlp.exe")
//!     .args(["--newline", "https://example.com/video"])
//!     .timeout(Duration::from_secs(600));
//! let mut process = RunningProcess::spawn(spec).await?;
//! let pause = process.kill_handle(); // usable from another task
//! while let Some(line) = process.next_line().await {
//!     match line {
//!         OutputLine::Stdout(text) => println!("{text}"),
//!         OutputLine::Stderr(text) => eprintln!("{text}"),
//!     }
//! }
//! let exit = process.wait().await?;
//! assert!(exit.success());
//! # drop(pause);
//! # Ok(())
//! # }
//! ```

#[cfg(windows)]
mod job;
mod lines;

use std::ffi::OsString;
use std::fmt;
use std::io;
use std::path::PathBuf;
use std::process::{ExitStatus, Stdio};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use tokio::io::{AsyncRead, AsyncReadExt};
use tokio::process::{Child, Command};
use tokio::sync::{Notify, mpsc, oneshot};
use tokio::time::Instant;

use lines::LineSplitter;

/// Maximum number of lines waiting to be read with [`RunningProcess::next_line`].
/// Beyond this limit the readers wait (the child blocks on the full pipe).
const LINE_CHANNEL_CAPACITY: usize = 1024;
/// Size of the buffer used to read from the pipes.
const READ_BUFFER_SIZE: usize = 8 * 1024;
/// Maximum length of a line: longer lines are split (see [`lines::LineSplitter`]).
pub const MAX_LINE_BYTES: usize = 1024 * 1024;
/// Maximum wait for the exit when, at kill request time, the streams are already at EOF but the
/// process has not yet been seen to exit (see the module documentation).
const EXIT_GRACE: Duration = Duration::from_millis(100);
/// `CREATE_NO_WINDOW`: no console window for the child.
#[cfg(windows)]
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

/// Errors from starting and managing a process.
#[derive(Debug, thiserror::Error)]
pub enum ProcessError {
    /// The executable does not exist (or is not reachable through `PATH`).
    #[error("program not found: {0}")]
    ProgramNotFound(PathBuf),
    /// The system refused to start the process.
    #[error("failed to start {program}: {source}")]
    SpawnFailed {
        program: PathBuf,
        #[source]
        source: io::Error,
    },
    /// Could not create or configure the Job Object, or assign the process to it.
    #[error("Job Object unavailable: {0}")]
    JobObject(#[source] io::Error),
    /// Other I/O error (waiting for the process, termination).
    #[error("I/O error: {0}")]
    Io(#[from] io::Error),
}

/// Description of a command to run.
#[derive(Debug, Clone)]
pub struct CommandSpec {
    /// Path (or `PATH` name) of the executable.
    pub program: PathBuf,
    /// Arguments, without the program name.
    pub args: Vec<OsString>,
    /// Working directory; `None` inherits the current one.
    pub cwd: Option<PathBuf>,
    /// Environment variables added (or overridden) relative to the inherited ones.
    pub env: Vec<(OsString, OsString)>,
    /// Maximum run time, measured from the spawn; when it expires the tree is terminated.
    pub timeout: Option<Duration>,
    /// Maximum line length in bytes, beyond which the line is split
    /// (default [`MAX_LINE_BYTES`]).
    pub max_line_bytes: usize,
}

impl CommandSpec {
    /// New command with no arguments, inherited cwd and no timeout.
    pub fn new(program: impl Into<PathBuf>) -> Self {
        Self {
            program: program.into(),
            args: Vec::new(),
            cwd: None,
            env: Vec::new(),
            timeout: None,
            max_line_bytes: MAX_LINE_BYTES,
        }
    }

    /// Adds an argument.
    #[must_use]
    pub fn arg(mut self, arg: impl Into<OsString>) -> Self {
        self.args.push(arg.into());
        self
    }

    /// Adds several arguments.
    #[must_use]
    pub fn args<I, S>(mut self, args: I) -> Self
    where
        I: IntoIterator<Item = S>,
        S: Into<OsString>,
    {
        self.args.extend(args.into_iter().map(Into::into));
        self
    }

    /// Sets the working directory.
    #[must_use]
    pub fn cwd(mut self, dir: impl Into<PathBuf>) -> Self {
        self.cwd = Some(dir.into());
        self
    }

    /// Adds an environment variable.
    #[must_use]
    pub fn env(mut self, key: impl Into<OsString>, value: impl Into<OsString>) -> Self {
        self.env.push((key.into(), value.into()));
        self
    }

    /// Sets the overall timeout.
    #[must_use]
    pub fn timeout(mut self, timeout: Duration) -> Self {
        self.timeout = Some(timeout);
        self
    }

    /// Sets the maximum line length, for commands that write very long lines (e.g. the JSON of
    /// `yt-dlp -J`, a single line that easily exceeds 1 MiB for a channel).
    #[must_use]
    pub fn max_line_bytes(mut self, max: usize) -> Self {
        self.max_line_bytes = max;
        self
    }
}

/// A line of output, already decoded and without terminator.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum OutputLine {
    Stdout(String),
    Stderr(String),
}

impl OutputLine {
    /// Text of the line, whichever the stream.
    pub fn text(&self) -> &str {
        match self {
            Self::Stdout(text) | Self::Stderr(text) => text,
        }
    }

    /// Consumes the line and returns its text.
    pub fn into_text(self) -> String {
        match self {
            Self::Stdout(text) | Self::Stderr(text) => text,
        }
    }
}

/// Outcome of a process's termination.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ExitInfo {
    /// Exit code. If we terminated the process (`killed`), on Windows it is the code imposed by
    /// the termination (1) and has no application meaning.
    pub code: Option<i32>,
    /// True if we terminated the tree (kill or timeout) **before** the process exited on its
    /// own. A `kill_tree` arriving after the spontaneous exit does not set it.
    pub killed: bool,
    /// True if the termination is due to [`CommandSpec::timeout`] expiring: in that case
    /// `killed` is true too. A process that exited on its own before the deadline does not set
    /// it, and a kill requested before the deadline wins over the timeout.
    pub timed_out: bool,
}

impl ExitInfo {
    /// True if the process exited on its own with code 0.
    pub fn success(&self) -> bool {
        self.code == Some(0) && !self.killed
    }
}

/// On Windows the tree "container" is the Job Object.
#[cfg(windows)]
type Tree = job::Job;

/// Outside Windows there is no Job Object: the fallback (in the supervisor) terminates only the
/// direct child.
#[cfg(not(windows))]
#[derive(Debug)]
struct Tree;

/// Kill request and outcome, protected by the same mutex (see the module documentation).
#[derive(Debug, Default)]
struct KillState {
    /// Someone asked to terminate the tree.
    kill_requested: bool,
    /// The supervisor decided the outcome: the direct child exited (on its own or by our hand).
    decided: bool,
}

/// State shared between [`RunningProcess`], [`KillHandle`] and the supervisor task.
#[derive(Debug)]
struct Shared {
    tree: Tree,
    pid: Option<u32>,
    /// The timeout fired with the process still alive.
    timed_out: AtomicBool,
    state: Mutex<KillState>,
    /// Wakes the supervisor so it checks the child and terminates the tree.
    kill_signal: Notify,
}

impl Shared {
    /// The state stays consistent even if a thread panicked while holding the lock (each
    /// critical section writes a single boolean), so poisoning is ignored.
    fn lock_state(&self) -> MutexGuard<'_, KillState> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Requests termination of the tree. Idempotent.
    ///
    /// If the outcome is not yet decided, the supervisor performs the termination as soon as it
    /// runs (after checking whether the child had already exited on its own). If it is already
    /// decided, terminates the job immediately, since it may still contain descendants of the
    /// direct child.
    ///
    /// Retryable: no flag prevents a new `TerminateJobObject` if the previous one failed. The
    /// error is returned only in the synchronous case; in the asynchronous case the supervisor
    /// still terminates the direct child and a new `kill_tree` retries on the job.
    fn kill_tree(&self) -> Result<(), ProcessError> {
        let decided = {
            let mut state = self.lock_state();
            state.kill_requested = true;
            state.decided
        };
        if decided {
            terminate_tree(&self.tree)?;
        } else {
            self.kill_signal.notify_one();
        }
        Ok(())
    }
}

/// Cloneable handle (`Send + Sync`) to terminate the tree from another task or thread
/// (pause/cancel) while the owner of the [`RunningProcess`] is reading or waiting. Obtained
/// with [`RunningProcess::kill_handle`].
///
/// While a `KillHandle` exists the Job Object stays open; the tree is nevertheless already
/// terminated when the `RunningProcess` has been dropped or `wait` has returned.
/// A `kill_tree` called after the direct child exited on its own does not mark the outcome as
/// `killed`, but terminates any descendants still alive.
#[derive(Debug, Clone)]
pub struct KillHandle {
    shared: Arc<Shared>,
}

impl KillHandle {
    /// Terminates the whole process tree. Idempotent and retryable.
    ///
    /// If the direct child is still running, the supervisor performs the termination at the
    /// first opportunity the runtime gives it; if it has already exited, the remaining
    /// descendants are terminated immediately. See the module documentation.
    pub fn kill_tree(&self) -> Result<(), ProcessError> {
        self.shared.kill_tree()
    }

    /// PID of the direct child process.
    pub fn pid(&self) -> Option<u32> {
        self.shared.pid
    }

    /// True if the timeout fired with the process still alive (and the tree was terminated).
    pub fn timed_out(&self) -> bool {
        self.shared.timed_out.load(Ordering::SeqCst)
    }
}

/// A started process, with its stdout/stderr readers and the Job Object containing its tree.
/// On drop the whole tree is terminated.
pub struct RunningProcess {
    shared: Arc<Shared>,
    lines: mpsc::Receiver<OutputLine>,
    /// Outcome from the supervisor; `None` only after `wait` has consumed it.
    exit: Option<oneshot::Receiver<io::Result<ExitInfo>>>,
}

impl fmt::Debug for RunningProcess {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("RunningProcess")
            .field("pid", &self.shared.pid)
            .field("timed_out", &self.shared.timed_out)
            .field("state", &self.shared.state)
            .finish_non_exhaustive()
    }
}

impl RunningProcess {
    /// Starts the process described by `spec` and assigns it to a new Job Object.
    ///
    /// Must be called inside a tokio runtime: readers and supervisor are tasks.
    /// It is `async` (though without `.await`) to make this constraint explicit in the
    /// signature.
    #[allow(clippy::unused_async)]
    pub async fn spawn(spec: CommandSpec) -> Result<Self, ProcessError> {
        let tree = create_tree().map_err(ProcessError::JobObject)?;

        let mut command = Command::new(&spec.program);
        command
            .args(&spec.args)
            .envs(spec.env.iter().map(|(key, value)| (key, value)))
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true);
        if let Some(cwd) = &spec.cwd {
            command.current_dir(cwd);
        }
        #[cfg(windows)]
        command.creation_flags(CREATE_NO_WINDOW);

        let mut child = command.spawn().map_err(|source| {
            if source.kind() == io::ErrorKind::NotFound {
                ProcessError::ProgramNotFound(spec.program.clone())
            } else {
                ProcessError::SpawnFailed {
                    program: spec.program.clone(),
                    source,
                }
            }
        })?;

        // Spawn→assign window: see the module documentation. If the assignment fails because
        // the process has already exited (e.g. immediate error), the outcome is still valid and
        // the spawn succeeds: `try_wait` has already collected the status, which the supervisor
        // will read again. If instead the process is alive outside the job we cannot guarantee
        // its tree: we stop it and give up.
        if let Err(error) = assign_to_tree(&tree, &child) {
            let already_exited = matches!(child.try_wait(), Ok(Some(_)));
            if !already_exited {
                let _ = child.start_kill();
                return Err(ProcessError::JobObject(error));
            }
        }

        let shared = Arc::new(Shared {
            tree,
            pid: child.id(),
            timed_out: AtomicBool::new(false),
            state: Mutex::new(KillState::default()),
            kill_signal: Notify::new(),
        });

        // Counter separate from `Shared`: the readers must not keep the Job Object open.
        let open_streams = Arc::new(AtomicUsize::new(0));
        let (sender, lines) = mpsc::channel(LINE_CHANNEL_CAPACITY);
        if let Some(stdout) = child.stdout.take() {
            open_streams.fetch_add(1, Ordering::SeqCst);
            tokio::spawn(pump_lines(
                stdout,
                sender.clone(),
                OutputLine::Stdout,
                Arc::clone(&open_streams),
                spec.max_line_bytes,
            ));
        }
        if let Some(stderr) = child.stderr.take() {
            open_streams.fetch_add(1, Ordering::SeqCst);
            tokio::spawn(pump_lines(
                stderr,
                sender,
                OutputLine::Stderr,
                Arc::clone(&open_streams),
                spec.max_line_bytes,
            ));
        }

        let deadline = spec.timeout.map(|timeout| Instant::now() + timeout);
        let (exit_sender, exit) = oneshot::channel();
        tokio::spawn(supervise(
            child,
            Arc::clone(&shared),
            open_streams,
            deadline,
            exit_sender,
        ));

        Ok(Self {
            shared,
            lines,
            exit: Some(exit),
        })
    }

    /// Next line of stdout or stderr, in arrival order. `None` when both streams are closed
    /// (the process, and anyone who inherited the pipes, has terminated).
    ///
    /// When the timeout expires the supervisor terminates the tree and reading continues until
    /// the streams close.
    pub async fn next_line(&mut self) -> Option<OutputLine> {
        self.lines.recv().await
    }

    /// Cloneable handle to terminate the tree from another task.
    pub fn kill_handle(&self) -> KillHandle {
        KillHandle {
            shared: Arc::clone(&self.shared),
        }
    }

    /// Terminates the whole process tree. Idempotent and retryable; see
    /// [`KillHandle::kill_tree`].
    pub fn kill_tree(&self) -> Result<(), ProcessError> {
        self.shared.kill_tree()
    }

    /// Waits for the process to finish and returns the outcome. Lines not yet read are
    /// discarded; if the timeout expires during the wait the tree is terminated.
    ///
    /// **Dropping the returned future** (e.g. cancelling it in a `select!`) drops the
    /// `RunningProcess` and therefore terminates the tree. On return, any descendants still
    /// alive (the child exited but not its children) are terminated.
    pub async fn wait(mut self) -> Result<ExitInfo, ProcessError> {
        // The readers keep draining the pipes even without a receiver.
        self.lines.close();
        let exit = self
            .exit
            .take()
            .ok_or_else(|| io::Error::other("wait already called"))?;
        let info = exit
            .await
            .map_err(|_| io::Error::other("process supervisor terminated"))??;
        // On return `self` is dropped: the drop terminates any descendants still alive (this
        // does not count as `killed`: the outcome is already decided).
        Ok(info)
    }

    /// PID of the direct child process.
    pub fn pid(&self) -> Option<u32> {
        self.shared.pid
    }

    /// True if the timeout fired with the process still alive (and the tree was terminated).
    pub fn timed_out(&self) -> bool {
        self.shared.timed_out.load(Ordering::SeqCst)
    }
}

impl Drop for RunningProcess {
    fn drop(&mut self) {
        // Always and immediately, even if the direct child has already exited: the job may still
        // contain its descendants, and a live `KillHandle` keeps the job open, so
        // `KILL_ON_JOB_CLOSE` would not fire while that handle exists. The outcome can no longer
        // be read by anyone, so terminating before the supervisor looks at the child falsifies
        // nothing.
        let _ = terminate_tree(&self.shared.tree);
        // Wakes the supervisor to kill the direct child (the only mechanism outside Windows).
        // With the outcome already decided it retries the job termination: harmless.
        let _ = self.shared.kill_tree();
    }
}

/// What woke the supervisor.
enum Event {
    Exited(io::Result<ExitStatus>),
    KillRequested,
    TimedOut,
}

/// Owns the `Child`: waits for the exit, applies the timeout (even if nobody reads or waits),
/// performs the kill, decides the outcome and delivers it.
async fn supervise(
    mut child: Child,
    shared: Arc<Shared>,
    open_streams: Arc<AtomicUsize>,
    deadline: Option<Instant>,
    done: oneshot::Sender<io::Result<ExitInfo>>,
) {
    let event = {
        let deadline = async {
            match deadline {
                Some(deadline) => tokio::time::sleep_until(deadline).await,
                None => std::future::pending().await,
            }
        };
        // `biased`: a spontaneous exit, if already observable, always wins; a kill requested
        // before the deadline wins over the timeout. A single event decides the outcome.
        tokio::select! {
            biased;
            status = child.wait() => Event::Exited(status),
            () = shared.kill_signal.notified() => Event::KillRequested,
            () = deadline => Event::TimedOut,
        }
    };

    let info = match event {
        Event::Exited(status) => status.map(|status| ExitInfo {
            code: status.code(),
            killed: false,
            timed_out: false,
        }),
        Event::KillRequested => stop(&mut child, &shared, &open_streams, false).await,
        Event::TimedOut => stop(&mut child, &shared, &open_streams, true).await,
    };

    // Outcome decided. If a kill request arrived (even after a spontaneous exit), the job may
    // still contain descendants: we terminate it. A later `kill_tree` will see `decided` and
    // terminate the job itself.
    let kill_requested = {
        let mut state = shared.lock_state();
        state.decided = true;
        state.kill_requested
    };
    if kill_requested {
        let _ = terminate_tree(&shared.tree);
    }
    let _ = done.send(info);
}

/// Handles a kill request or the timeout: if the child already exited on its own the outcome
/// is spontaneous, otherwise terminates the tree and the direct child.
async fn stop(
    child: &mut Child,
    shared: &Shared,
    open_streams: &AtomicUsize,
    timeout: bool,
) -> io::Result<ExitInfo> {
    if let Some(status) = exited_on_its_own(child, open_streams).await {
        return Ok(ExitInfo {
            code: status.code(),
            killed: false,
            timed_out: false,
        });
    }
    if timeout {
        // Before the termination: whoever sees the streams close also sees the flag.
        shared.timed_out.store(true, Ordering::SeqCst);
    }
    // If `TerminateJobObject` fails, the kill of the direct child and the closing of the job
    // make up for it; a new `kill_tree` retries on the job.
    let _ = terminate_tree(&shared.tree);
    let _ = child.start_kill();
    let status = child.wait().await?;
    Ok(ExitInfo {
        code: status.code(),
        killed: true,
        timed_out: timeout,
    })
}

/// Exit status if the child already exited on its own. With the streams already at EOF it
/// grants [`EXIT_GRACE`] for the process handle to be signalled. A `try_wait` error counts as
/// "alive": better to terminate one process too many than leave one running.
async fn exited_on_its_own(child: &mut Child, open_streams: &AtomicUsize) -> Option<ExitStatus> {
    if let Ok(Some(status)) = child.try_wait() {
        return Some(status);
    }
    if open_streams.load(Ordering::SeqCst) == 0
        && let Ok(Ok(status)) = tokio::time::timeout(EXIT_GRACE, child.wait()).await
    {
        return Some(status);
    }
    None
}

#[cfg(windows)]
fn create_tree() -> io::Result<Tree> {
    job::Job::create()
}

#[cfg(not(windows))]
#[allow(clippy::unnecessary_wraps)]
fn create_tree() -> io::Result<Tree> {
    Ok(Tree)
}

#[cfg(windows)]
fn assign_to_tree(tree: &Tree, child: &Child) -> io::Result<()> {
    let handle = child
        .raw_handle()
        .ok_or_else(|| io::Error::other("process handle unavailable"))?;
    tree.assign(handle)
}

#[cfg(not(windows))]
#[allow(clippy::unnecessary_wraps)]
fn assign_to_tree(_tree: &Tree, _child: &Child) -> io::Result<()> {
    Ok(())
}

/// Terminates all processes in the tree. Outside Windows it does nothing: the supervisor kills
/// the direct child on signal.
#[cfg(windows)]
fn terminate_tree(tree: &Tree) -> io::Result<()> {
    tree.terminate()
}

#[cfg(not(windows))]
#[allow(clippy::unnecessary_wraps)]
fn terminate_tree(_tree: &Tree) -> io::Result<()> {
    Ok(())
}

/// Reads `reader` until EOF and sends each line to the channel. If the receiver has been closed
/// the lines are discarded, but reading continues: otherwise the child would block on the full
/// pipe.
///
/// At end of stream it decrements `open_streams`, which the supervisor uses to recognise a
/// process that has already closed its streams.
async fn pump_lines<R>(
    mut reader: R,
    sender: mpsc::Sender<OutputLine>,
    wrap: fn(String) -> OutputLine,
    open_streams: Arc<AtomicUsize>,
    max_line_bytes: usize,
) where
    R: AsyncRead + Unpin,
{
    let mut splitter = LineSplitter::new(max_line_bytes);
    let mut buffer = vec![0u8; READ_BUFFER_SIZE];
    let mut ready = Vec::new();
    loop {
        let read = match reader.read(&mut buffer).await {
            Ok(0) | Err(_) => break,
            Ok(read) => read,
        };
        splitter.push(&buffer[..read], &mut ready);
        for line in ready.drain(..) {
            let _ = sender.send(wrap(line)).await;
        }
    }
    if let Some(last) = splitter.finish() {
        let _ = sender.send(wrap(last)).await;
    }
    open_streams.fetch_sub(1, Ordering::SeqCst);
}
