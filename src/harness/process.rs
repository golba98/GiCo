use std::fs::File;
use std::io::{self, IsTerminal, Read, Write};
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd, RawFd};
use std::os::unix::process::{CommandExt, ExitStatusExt};
use std::path::Path;
use std::process::{Command, ExitStatus, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};

use super::CancelToken;

#[allow(dead_code)]
#[path = "../vendor/codex_head_tail_buffer.rs"]
mod buffer;
#[path = "../vendor/codex_process_group.rs"]
mod group;

use buffer::HeadTailBuffer;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ExecOutcome {
    pub exit_code: Option<i32>,
    pub success: bool,
    /// What the command wrote to stderr, without terminal colour codes.
    /// stdout goes straight to the terminal and is never seen by GiCo.
    pub stderr_tail: String,
    pub stderr_omitted_bytes: usize,
    pub signal: Option<i32>,
    pub timed_out: bool,
    pub killed: bool,
    pub started: bool,
    pub cancelled: bool,
    #[serde(default)]
    pub readiness: Option<(bool, String)>,
}

impl ExecOutcome {
    pub fn shell_code(&self) -> i32 {
        if self.timed_out {
            124
        } else if self.cancelled {
            130
        } else {
            self.exit_code
                .or_else(|| self.signal.map(|signal| 128 + signal))
                .unwrap_or(2)
        }
    }
}

static INTERRUPTED: AtomicBool = AtomicBool::new(false);

extern "C" fn handle_interrupt(_: libc::c_int) {
    INTERRUPTED.store(true, Ordering::Relaxed);
}

/// Scoped SIGINT handler for the CLI. Child processes restore the default at exec.
pub struct InterruptGuard(libc::sigaction);

impl InterruptGuard {
    pub fn install() -> io::Result<Self> {
        let mut action: libc::sigaction = unsafe { std::mem::zeroed() };
        let mut previous: libc::sigaction = unsafe { std::mem::zeroed() };
        action.sa_sigaction = handle_interrupt as *const () as libc::sighandler_t;
        INTERRUPTED.store(false, Ordering::Relaxed);
        let result = unsafe {
            libc::sigemptyset(&mut action.sa_mask);
            libc::sigaction(libc::SIGINT, &action, &mut previous)
        };
        syscall(result)?;
        Ok(Self(previous))
    }

    pub(super) fn received() -> bool {
        INTERRUPTED.load(Ordering::Relaxed)
    }
}

impl Drop for InterruptGuard {
    fn drop(&mut self) {
        unsafe { libc::sigaction(libc::SIGINT, &self.0, std::ptr::null_mut()) };
        INTERRUPTED.store(false, Ordering::Relaxed);
    }
}

struct Foreground(libc::pid_t);

impl Foreground {
    fn current() -> Option<Self> {
        if !std::io::stdin().is_terminal() {
            return None;
        }
        let parent_group = unsafe { libc::getpgrp() };
        (unsafe { libc::tcgetpgrp(libc::STDIN_FILENO) } == parent_group)
            .then_some(Self(parent_group))
    }
}

impl Drop for Foreground {
    fn drop(&mut self) {
        let _ = set_foreground(self.0);
    }
}

fn syscall(result: libc::c_int) -> io::Result<()> {
    if result == -1 {
        Err(io::Error::last_os_error())
    } else {
        Ok(())
    }
}

// Block SIGTTOU only for the terminal handoff, including when reclaiming it
// from a foreground child. This also runs after fork, before the child's exec.
fn set_foreground(group: libc::pid_t) -> io::Result<()> {
    unsafe {
        let mut mask = std::mem::zeroed();
        let mut previous = std::mem::zeroed();
        libc::sigemptyset(&mut mask);
        libc::sigaddset(&mut mask, libc::SIGTTOU);
        syscall(libc::sigprocmask(libc::SIG_BLOCK, &mask, &mut previous))?;
        let result = syscall(libc::tcsetpgrp(libc::STDIN_FILENO, group));
        let restored = syscall(libc::sigprocmask(
            libc::SIG_SETMASK,
            &previous,
            std::ptr::null_mut(),
        ));
        result.and(restored)
    }
}

fn window_size(fd: RawFd) -> Option<libc::winsize> {
    unsafe {
        let mut size: libc::winsize = std::mem::zeroed();
        (libc::ioctl(fd, libc::TIOCGWINSZ, &mut size) == 0).then_some(size)
    }
}

/// A new pseudo-terminal as (our side, the command's side). Bytes pass through
/// it unchanged: the real terminal already turns a newline into a new row.
fn open_pty() -> io::Result<(OwnedFd, OwnedFd)> {
    let flags = libc::O_RDWR | libc::O_NOCTTY | libc::O_CLOEXEC;
    unsafe {
        let ours = libc::posix_openpt(flags);
        syscall(ours)?;
        let ours = OwnedFd::from_raw_fd(ours);
        syscall(libc::grantpt(ours.as_raw_fd()))?;
        syscall(libc::unlockpt(ours.as_raw_fd()))?;
        let mut name = [0; 128];
        let error = libc::ptsname_r(ours.as_raw_fd(), name.as_mut_ptr(), name.len());
        if error != 0 {
            return Err(io::Error::from_raw_os_error(error));
        }
        let theirs = libc::open(name.as_ptr(), flags);
        syscall(theirs)?;
        let theirs = OwnedFd::from_raw_fd(theirs);
        let mut modes: libc::termios = std::mem::zeroed();
        syscall(libc::tcgetattr(theirs.as_raw_fd(), &mut modes))?;
        modes.c_oflag &= !libc::OPOST;
        modes.c_lflag &= !libc::ECHO;
        syscall(libc::tcsetattr(theirs.as_raw_fd(), libc::TCSANOW, &modes))?;
        Ok((ours, theirs))
    }
}

/// The command's stderr: shown at once, with the first and last part kept so a
/// failure can be explained.
struct ErrorOutput {
    source: File,
    bytes: HeadTailBuffer<4096>,
    eof: bool,
    /// Rows, columns and pixels last given to the command's pseudo-terminal.
    size: Option<[u16; 4]>,
}

impl ErrorOutput {
    fn new(source: OwnedFd) -> io::Result<Self> {
        let fd = source.as_raw_fd();
        unsafe {
            let flags = libc::fcntl(fd, libc::F_GETFL);
            syscall(flags)?;
            syscall(libc::fcntl(fd, libc::F_SETFL, flags | libc::O_NONBLOCK))?;
        }
        Ok(Self {
            source: source.into(),
            bytes: HeadTailBuffer::default(),
            eof: false,
            size: None,
        })
    }

    /// Give the pseudo-terminal the size of the real one. True if it changed.
    /// While a command runs, the kernel reports a resize to it and not to GiCo.
    fn follow_window_size(&mut self) -> bool {
        let Some(size) = window_size(libc::STDERR_FILENO) else {
            return false;
        };
        let new = [size.ws_row, size.ws_col, size.ws_xpixel, size.ws_ypixel];
        if self.size == Some(new) {
            return false;
        }
        self.size = Some(new);
        unsafe { libc::ioctl(self.source.as_raw_fd(), libc::TIOCSWINSZ, &size) == 0 }
    }

    /// Show what has arrived, waiting up to `patience` for something to arrive.
    fn forward(&mut self, patience: Duration) -> io::Result<()> {
        if self.eof {
            std::thread::sleep(patience);
            return Ok(());
        }
        wait_for(self.source.as_raw_fd(), libc::POLLIN, patience);
        let mut chunk = [0; 8192];
        for _ in 0..8 {
            match self.source.read(&mut chunk) {
                Ok(0) => self.eof = true,
                Ok(n) => {
                    self.bytes.push_chunk(&chunk[..n]);
                    show(&chunk[..n])?;
                    continue;
                }
                Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
                Err(error) if error.kind() == io::ErrorKind::WouldBlock => {}
                // A pseudo-terminal reports its end like this.
                Err(error) if error.raw_os_error() == Some(libc::EIO) => self.eof = true,
                Err(error) => return Err(error),
            }
            break;
        }
        Ok(())
    }

    fn preview(&self) -> String {
        crate::ui::strip_ansi(&String::from_utf8_lossy(
            &self.bytes.to_bytes_with_omission_marker(),
        ))
    }
}

fn wait_for(fd: RawFd, events: libc::c_short, patience: Duration) {
    let mut poll = libc::pollfd {
        fd,
        events,
        revents: 0,
    };
    unsafe { libc::poll(&mut poll, 1, patience.as_millis() as libc::c_int) };
}

/// Write to our stderr. The command shares the terminal and may have made it
/// non-blocking, so a full terminal is waited for and is not an error.
fn show(mut bytes: &[u8]) -> io::Result<()> {
    let mut stderr = io::stderr();
    while !bytes.is_empty() {
        match stderr.write(bytes) {
            Ok(0) => return Err(io::ErrorKind::WriteZero.into()),
            Ok(written) => bytes = &bytes[written..],
            Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
            Err(error) if error.kind() == io::ErrorKind::WouldBlock => {
                wait_for(libc::STDERR_FILENO, libc::POLLOUT, PAUSE);
            }
            Err(error) => return Err(error),
        }
    }
    Ok(())
}

/// How long to wait for output before looking at the command itself again.
const PAUSE: Duration = Duration::from_millis(20);

/// Execute an approved command in its own process group. It gets the real
/// stdin and stdout, and a pseudo-terminal for stderr if ours is a terminal.
pub fn exec_shell(
    command: &str,
    cwd: &Path,
    cancel: &CancelToken,
    timeout: Duration,
) -> io::Result<ExecOutcome> {
    let shell = std::env::var_os("SHELL").unwrap_or_else(|| "/bin/sh".into());
    let mut builder = Command::new(shell);
    builder.arg("-c").arg(command);
    exec_process(builder, cwd, cancel, timeout, None)
}

pub(super) fn exec_process(
    mut command_builder: Command,
    cwd: &Path,
    cancel: &CancelToken,
    timeout: Duration,
    readiness: Option<super::readiness::Readiness>,
) -> io::Result<ExecOutcome> {
    if cancel.is_cancelled() {
        return Ok(outcome(None, true, false, false, String::new(), 0));
    }
    command_builder.env_remove("OPENAI_API_KEY");
    let foreground = Foreground::current();
    let handoff = foreground.is_some();
    command_builder
        .current_dir(cwd)
        .stdin(Stdio::inherit())
        .stdout(Stdio::inherit());
    let pty = io::stderr()
        .is_terminal()
        .then(|| open_pty().ok())
        .flatten();
    let on_terminal = pty.is_some();
    let mut stderr = None;
    if let Some((ours, theirs)) = pty {
        let mut output = ErrorOutput::new(ours)?;
        output.follow_window_size();
        stderr = Some(output);
        command_builder.stderr(Stdio::from(theirs));
    } else {
        command_builder.stderr(Stdio::piped());
    }
    // The handoff happens before exec so a command that reads immediately
    // cannot be stopped by SIGTTIN while waiting for its parent.
    unsafe {
        command_builder.pre_exec(move || {
            group::set_process_group()?;
            if handoff {
                set_foreground(libc::getpgrp())?;
            }
            Ok(())
        });
    }

    let mut child = command_builder.spawn()?;
    // Our copy of the command's side has to close, or its end never shows.
    drop(command_builder);
    let pgid = child.id() as libc::pid_t;
    let start = Instant::now();
    let mut reaped = false;
    let mut observer = readiness.map(super::readiness::Observer::new);
    let result = (|| {
        let mut stderr = match stderr {
            Some(stderr) => stderr,
            None => ErrorOutput::new(child.stderr.take().expect("piped stderr").into())?,
        };
        let (status, cancelled, timed_out) = loop {
            let cancelled = cancel.is_cancelled();
            let timed_out = !cancelled && !timeout.is_zero() && start.elapsed() >= timeout;
            if cancelled || timed_out {
                group::signal_process_group_id(pgid, libc::SIGKILL)?;
                let status = child.wait()?;
                reaped = true;
                break (status, cancelled, timed_out);
            }
            if let Some(status) = child.try_wait()? {
                reaped = true;
                break (status, false, false);
            }
            if let Some(observer) = observer.as_mut() {
                observer.check(pgid);
            }
            // The command heard about the new size before stderr had it.
            if on_terminal && stderr.follow_window_size() {
                let _ = group::signal_process_group_id(pgid, libc::SIGWINCH);
            }
            stderr.forward(PAUSE)?;
        };

        // A program left in the background can hold stderr open after the end.
        let drain_start = Instant::now();
        while !stderr.eof && drain_start.elapsed() < Duration::from_millis(50) {
            stderr.forward(Duration::from_millis(5))?;
        }
        let mut outcome = outcome(
            Some(status),
            cancelled,
            timed_out,
            true,
            stderr.preview(),
            stderr.bytes.omitted_bytes(),
        );
        outcome.readiness = observer.map(super::readiness::Observer::finish);
        Ok(outcome)
    })();
    if !reaped {
        let _ = group::signal_process_group_id(pgid, libc::SIGKILL);
        let _ = child.kill();
        let _ = child.wait();
    }
    drop(foreground);
    result
}

fn outcome(
    status: Option<ExitStatus>,
    cancelled: bool,
    timed_out: bool,
    started: bool,
    stderr_tail: String,
    stderr_omitted_bytes: usize,
) -> ExecOutcome {
    let signal = status.and_then(|status| status.signal());
    ExecOutcome {
        exit_code: status.and_then(|status| status.code()),
        success: status.is_some_and(|status| status.success()) && !cancelled && !timed_out,
        stderr_tail,
        stderr_omitted_bytes,
        signal,
        timed_out,
        killed: (started && (cancelled || timed_out)) || signal.is_some(),
        started,
        cancelled,
        readiness: None,
    }
}
