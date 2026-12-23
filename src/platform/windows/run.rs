//! Runs an approved command in GiCo's own console.

use std::io;
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
use std::os::windows::process::CommandExt;
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use windows_sys::Win32::Foundation::INVALID_HANDLE_VALUE;
use windows_sys::Win32::System::Console::{GenerateConsoleCtrlEvent, CTRL_C_EVENT};
use windows_sys::Win32::System::Diagnostics::ToolHelp::{
    CreateToolhelp32Snapshot, Thread32First, Thread32Next, TH32CS_SNAPTHREAD, THREADENTRY32,
};
use windows_sys::Win32::System::JobObjects::{
    AssignProcessToJobObject, CreateJobObjectW, TerminateJobObject,
};
use windows_sys::Win32::System::Threading::{
    OpenThread, ResumeThread, CREATE_NEW_PROCESS_GROUP, CREATE_SUSPENDED, THREAD_SUSPEND_RESUME,
};

use super::console::Shared;
use super::watch::group_members;
use crate::harness::{CancelToken, ExecOutcome};
use crate::platform::Run;

/// The job object of a command: the command and everything it started. This is
/// the number of its handle, which is valid while the command runs.
pub type Group = isize;

/// For a helper of GiCo that must survive Ctrl+C.
pub fn keep_from_interrupts(command: &mut Command) {
    command.creation_flags(CREATE_NEW_PROCESS_GROUP);
}

/// How long to wait before looking at the command again.
const PAUSE: Duration = Duration::from_millis(20);
/// How long a command may clean up after it was asked to stop.
const PATIENCE: Duration = Duration::from_secs(5);

/// A job without "kill on close": a program that was left open on purpose keeps
/// running after GiCo ends.
fn new_job() -> io::Result<OwnedHandle> {
    let job = unsafe { CreateJobObjectW(std::ptr::null(), std::ptr::null()) };
    if job.is_null() {
        return Err(io::Error::last_os_error());
    }
    Ok(unsafe { OwnedHandle::from_raw_handle(job) })
}

/// Let a program that was started suspended begin.
fn resume(process: u32) -> io::Result<()> {
    unsafe {
        let threads = CreateToolhelp32Snapshot(TH32CS_SNAPTHREAD, 0);
        if threads == INVALID_HANDLE_VALUE {
            return Err(io::Error::last_os_error());
        }
        let threads = OwnedHandle::from_raw_handle(threads);
        let mut entry: THREADENTRY32 = std::mem::zeroed();
        entry.dwSize = std::mem::size_of::<THREADENTRY32>() as u32;
        let mut more = Thread32First(threads.as_raw_handle(), &mut entry);
        while more != 0 {
            if entry.th32OwnerProcessID == process {
                let thread = OpenThread(THREAD_SUSPEND_RESUME, 0, entry.th32ThreadID);
                if thread.is_null() {
                    return Err(io::Error::last_os_error());
                }
                let thread = OwnedHandle::from_raw_handle(thread);
                if ResumeThread(thread.as_raw_handle()) == u32::MAX {
                    return Err(io::Error::last_os_error());
                }
                return Ok(());
            }
            more = Thread32Next(threads.as_raw_handle(), &mut entry);
        }
    }
    Err(io::Error::other("the command has no thread to start"))
}

/// Start the command inside the job, so that nothing it starts can be outside.
fn start(command: &mut Command, job: &OwnedHandle) -> io::Result<Child> {
    let mut child = command.creation_flags(CREATE_SUSPENDED).spawn()?;
    let assigned =
        unsafe { AssignProcessToJobObject(job.as_raw_handle(), child.as_raw_handle()) } != 0;
    let started = if assigned {
        resume(child.id())
    } else {
        Err(io::Error::last_os_error())
    };
    if let Err(error) = started {
        let _ = child.kill();
        let _ = child.wait();
        return Err(error);
    }
    Ok(child)
}

/// Run an approved command. It gets the console as it is, so GiCo cannot read
/// what the command writes there, not even its errors.
pub fn run(
    mut command: Command,
    options: Run<'_>,
    cancel: &CancelToken,
    observe: &mut dyn FnMut(Group),
) -> io::Result<ExecOutcome> {
    if cancel.is_cancelled() {
        return Ok(outcome(None, true, false, false));
    }
    command
        .env_remove("OPENAI_API_KEY")
        .current_dir(options.cwd)
        .stdin(Stdio::inherit())
        .stdout(Stdio::inherit())
        .stderr(Stdio::inherit());
    let job = new_job()?;
    let group = job.as_raw_handle() as Group;
    let console = Shared::new();
    let mut child = start(&mut command, &job)?;
    let began = Instant::now();
    // When it was asked to stop, whether for the time limit, and the presses of
    // Ctrl+C until then.
    let mut stopping: Option<(Instant, bool, usize)> = None;
    let status = loop {
        if let Some(status) = child.try_wait()? {
            break status;
        }
        match stopping {
            Some((since, _, presses)) => {
                // Asking the command counts as one press for GiCo as well.
                if since.elapsed() >= PATIENCE || console.presses() > presses + 1 {
                    unsafe { TerminateJobObject(job.as_raw_handle(), 1) };
                }
            }
            None => {
                let timed_out = !options.timeout.is_zero() && began.elapsed() >= options.timeout;
                if timed_out || cancel.is_cancelled() {
                    stopping = Some((Instant::now(), timed_out, console.presses()));
                    // Like the key: every program in this console gets it.
                    unsafe { GenerateConsoleCtrlEvent(CTRL_C_EVENT, 0) };
                } else {
                    observe(group);
                }
            }
        }
        std::thread::sleep(PAUSE);
    };
    if let Some((since, _, presses)) = stopping {
        // PowerShell has ended. What it started gets the rest of the time.
        while !group_members(group).is_empty()
            && since.elapsed() < PATIENCE
            && console.presses() <= presses + 1
        {
            std::thread::sleep(PAUSE);
        }
        unsafe { TerminateJobObject(job.as_raw_handle(), 1) };
    }
    drop(console);
    let timed_out = stopping.is_some_and(|(_, timed_out, _)| timed_out);
    let cancelled = stopping.is_some() && !timed_out;
    Ok(outcome(status.code(), cancelled, timed_out, true))
}

fn outcome(code: Option<i32>, cancelled: bool, timed_out: bool, started: bool) -> ExecOutcome {
    ExecOutcome {
        exit_code: code,
        success: code == Some(0) && !cancelled && !timed_out,
        stderr_tail: String::new(),
        stderr_omitted_bytes: 0,
        signal: None,
        timed_out,
        killed: cancelled || timed_out,
        started,
        cancelled,
        readiness: None,
    }
}
