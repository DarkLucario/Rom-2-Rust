//! Starts other programs so that none of them can stay behind. Nothing else in this program may start one.
//!
//! Each program starts inside a Windows job of its own. Windows itself ends everything in that job when the job's last handle closes,
//! and it closes them all when the pipeline ends in ANY way: finished, crashed, or killed.
use std::ffi::{OsString, c_void};
use std::io;
use std::os::windows::io::AsRawHandle;
use std::os::windows::process::CommandExt;
use std::path::Path;
use std::process::{Child, Command};

use windows_sys::Win32::Foundation::{CloseHandle, HANDLE};
use windows_sys::Win32::System::Console::{CTRL_BREAK_EVENT, CTRL_C_EVENT, SetConsoleCtrlHandler};
use windows_sys::Win32::System::JobObjects::*;
use windows_sys::Win32::System::Threading::CREATE_SUSPENDED;

use crate::common::{Res, which};

#[link(name = "ntdll")]
unsafe extern "system" {
    fn NtResumeProcess(process: HANDLE) -> i32;
}

struct Job(HANDLE);

impl Job {
    /// JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE is always on. `more` adds other limits.
    fn new(more: u32) -> io::Result<Job> {
        let handle = unsafe { CreateJobObjectW(std::ptr::null(), std::ptr::null()) };
        if handle.is_null() {
            return Err(io::Error::last_os_error());
        }
        let job = Job(handle);
        let mut limits = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
        limits.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE | more;
        let size = size_of_val(&limits) as u32;
        if unsafe { SetInformationJobObject(job.0, JobObjectExtendedLimitInformation, (&raw const limits).cast::<c_void>(), size) } == 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(job)
    }

    /// The program waits until it is inside the job, so nothing that it starts can slip out.
    fn start(&self, command: &mut Command) -> io::Result<Child> {
        let mut child = command.creation_flags(CREATE_SUSPENDED).spawn()?;
        if unsafe { AssignProcessToJobObject(self.0, child.as_raw_handle()) } == 0 {
            let error = io::Error::last_os_error();
            let _ = child.kill();
            return Err(error);
        }
        unsafe { NtResumeProcess(child.as_raw_handle()) };
        Ok(child)
    }
}

impl Drop for Job {
    fn drop(&mut self) {
        unsafe { CloseHandle(self.0) };
    }
}

/// Ctrl+C goes to every program in the window. Python ends by itself after its own clean-up, and this program waits for that.
/// A handler and not SetConsoleCtrlHandler(NULL, TRUE): other programs inherit that one, and then nothing could be stopped any more.
unsafe extern "system" fn let_python_decide(event: u32) -> i32 {
    (event == CTRL_C_EVENT || event == CTRL_BREAK_EVENT) as i32
}

/// Runs the Python version with the same arguments, in the same window, and gives its exit code.
///
/// Python ends when this program does. What Python starts is not in this job (that is the breakaway): pipeline/leash.py has jobs of its own for
/// those, and the local model server, which it starts without one, has to stay on.
pub fn pass_on(root: &Path, args: &[OsString]) -> Res<u32> {
    let python = which("python").ok_or("Python is missing from PATH. This command still needs it.")?;
    if std::env::var_os("ROM2RUST_TRACE").is_some() {
        eprintln!("passed on");
    }
    let failed = |e: io::Error| format!("Python did not start: {e}");
    let job = Job::new(JOB_OBJECT_LIMIT_SILENT_BREAKAWAY_OK).map_err(failed)?;
    unsafe { SetConsoleCtrlHandler(Some(let_python_decide), 1) };
    let mut child = job.start(Command::new(python).args(["-I", "-X", "utf8"]).arg(root.join("rom2rust.py")).args(args)).map_err(failed)?;
    Ok(child.wait().map_err(failed)?.code().unwrap_or(1) as u32)
}
