//! Windows Job Object: guarantees the whole process tree dies.
//!
//! The only module in the crate that uses `unsafe` (the workspace sets `unsafe_code = "deny"`):
//! every kernel call is wrapped in a block with its own `SAFETY:` comment.
//!
//! The job is created with `JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE`: when the last handle is closed
//! (drop of [`Job`], or app exit, even abrupt) Windows terminates all assigned processes and their
//! descendants. [`Job::terminate`] uses `TerminateJobObject` to do it immediately.
#![allow(unsafe_code)]

use std::io;
use std::os::windows::io::RawHandle;
use std::ptr;

use windows::Win32::Foundation::HANDLE;
use windows::Win32::System::JobObjects::{
    AssignProcessToJobObject, CreateJobObjectW, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
    JOBOBJECT_EXTENDED_LIMIT_INFORMATION, JobObjectExtendedLimitInformation,
    SetInformationJobObject, TerminateJobObject,
};
use windows::core::{Owned, PCWSTR};

/// Exit code given to processes terminated with `TerminateJobObject`.
const TERMINATED_EXIT_CODE: u32 = 1;

/// Handle to an anonymous Job Object with `KILL_ON_JOB_CLOSE`. Closes the handle on drop.
#[derive(Debug)]
pub(super) struct Job {
    handle: Owned<HANDLE>,
}

// SAFETY: a job handle refers to a kernel object and can be used from any thread; the APIs
// called here are thread-safe and `Owned` closes the handle exactly once.
unsafe impl Send for Job {}
// SAFETY: see above; `terminate` and `assign` take `&self` and do not mutate user-space state.
unsafe impl Sync for Job {}

impl Job {
    /// Creates an anonymous job with `JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE`.
    pub(super) fn create() -> io::Result<Self> {
        // SAFETY: `CreateJobObjectW` accepts `None` (default security attributes) and a null
        // name (anonymous job); it reads no other memory.
        let raw = unsafe { CreateJobObjectW(None, PCWSTR::null()) }?;
        // SAFETY: `raw` is a freshly created handle that we solely own; `Owned` will close it
        // with `CloseHandle` exactly once, on drop.
        let handle = unsafe { Owned::new(raw) };

        let mut info = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
        info.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
        let len = u32::try_from(size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>())
            .map_err(io::Error::other)?;
        // SAFETY: pointer and length describe exactly `info`, which lives for the whole call;
        // the `JobObjectExtendedLimitInformation` class matches the type passed.
        unsafe {
            SetInformationJobObject(
                *handle,
                JobObjectExtendedLimitInformation,
                ptr::from_ref(&info).cast(),
                len,
            )
        }?;
        Ok(Self { handle })
    }

    /// Assigns to the job the process identified by `process` (an open process handle).
    pub(super) fn assign(&self, process: RawHandle) -> io::Result<()> {
        // SAFETY: `process` is the handle of the just-spawned child, kept open by the caller's
        // `tokio::process::Child`; `self.handle` is valid for the lifetime of `self`.
        // No pointer is dereferenced.
        unsafe { AssignProcessToJobObject(*self.handle, HANDLE(process)) }?;
        Ok(())
    }

    /// Immediately terminates all processes in the job. Idempotent: does nothing on an empty job.
    pub(super) fn terminate(&self) -> io::Result<()> {
        // SAFETY: `self.handle` is a job handle valid for the lifetime of `self`; the call
        // involves no pointers.
        unsafe { TerminateJobObject(*self.handle, TERMINATED_EXIT_CODE) }?;
        Ok(())
    }
}
