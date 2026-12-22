use std::fs::File;
use std::io::{self, IsTerminal, Read, Write};
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd, RawFd};
use std::os::unix::process::{CommandExt, ExitStatusExt};
use std::path::Path;
use std::process::{Command, ExitStatus, Stdio};
use std::sync::atomic::{AtomicUsize, Ordering};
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

static INTERRUPTS: AtomicUsize = AtomicUsize::new(0);

extern "C" fn handle_interrupt(_: libc::c_int) {
    INTERRUPTS.fetch_add(1, Ordering::Relaxed);
}

/// Scoped SIGINT handler for the CLI. Child processes restore the default at exec.
pub struct InterruptGuard(libc::sigaction);

impl InterruptGuard {
    pub fn install() -> io::Result<Self> {
        let mut action: libc::sigaction = unsafe { std::mem::zeroed() };
        let mut previous: libc::sigaction = unsafe { std::mem::zeroed() };
        action.sa_sigaction = handle_interrupt as *const () as libc::sighandler_t;
        INTERRUPTS.store(0, Ordering::Relaxed);
        let result = unsafe {
            libc::sigemptyset(&mut action.sa_mask);
            libc::sigaction(libc::SIGINT, &action, &mut previous)
        };
        syscall(result)?;
        Ok(Self(previous))
    }

    pub(super) fn received() -> bool {
        INTERRUPTS.load(Ordering::Relaxed) > 0
    }
}

impl Drop for InterruptGuard {
    fn drop(&mut self) {
        unsafe { libc::sigaction(libc::SIGINT, &self.0, std::ptr::null_mut()) };
        INTERRUPTS.store(0, Ordering::Relaxed);
    }
}

/// The terminal while it is shared with an approved command. Only one process
/// group can use it at a time, and Ctrl+C and Ctrl+Z reach only that group.
struct Terminal {
    ours: libc::pid_t,
    /// Terminal modes as they were before the command.
    modes: libc::termios,
    /// Modes of a suspended command, put back when it continues.
    suspended_modes: Option<libc::termios>,
    lent: bool,
    signals: libc::sigset_t,
}

impl Terminal {
    /// None unless GiCo has the terminal now.
    fn current() -> io::Result<Option<Self>> {
        let ours = unsafe { libc::getpgrp() };
        if !io::stdin().is_terminal() || foreground_group() != ours {
            return Ok(None);
        }
        let modes = terminal_modes()?;
        // GiCo shows stderr and changes terminal modes while the command has
        // the terminal. SIGTTOU would stop GiCo for that.
        let signals = unsafe {
            let mut block = std::mem::zeroed();
            let mut previous = std::mem::zeroed();
            libc::sigemptyset(&mut block);
            libc::sigaddset(&mut block, libc::SIGTTOU);
            syscall(libc::sigprocmask(libc::SIG_BLOCK, &block, &mut previous))?;
            previous
        };
        Ok(Some(Self {
            ours,
            modes,
            suspended_modes: None,
            lent: false,
            signals,
        }))
    }

    /// Hand the terminal to the command if the shell has given it to GiCo.
    fn lend(&mut self, command: libc::pid_t) -> io::Result<()> {
        if self.lent || foreground_group() != self.ours {
            return Ok(());
        }
        if let Some(modes) = self.suspended_modes.take() {
            set_terminal_modes(&modes)?;
        }
        set_foreground(command)?;
        self.lent = true;
        // It may have stopped because it could not use the terminal.
        group::signal_process_group_id(command, libc::SIGCONT).map(drop)
    }

    fn take_back(&mut self) {
        if self.lent {
            let _ = set_foreground(self.ours);
            self.lent = false;
        }
    }

    /// The command was suspended. Suspend GiCo too, so the shell gets its
    /// terminal back, and continue the command when the shell continues GiCo.
    fn suspend(&mut self, command: libc::pid_t) -> io::Result<()> {
        // Programs such as editors tidy up the terminal before they stop.
        let deadline = Instant::now() + Duration::from_millis(250);
        while Instant::now() < deadline
            && super::readiness::group_members(command)
                .iter()
                .any(|(_, state)| !matches!(state, 'T' | 't' | 'Z' | 'X'))
        {
            std::thread::sleep(Duration::from_millis(5));
        }
        if self.lent {
            self.suspended_modes = Some(terminal_modes()?);
            self.take_back();
            set_terminal_modes(&self.modes)?;
        }
        // SIGTSTP and never SIGSTOP: with no shell to return to, the kernel
        // ignores SIGTSTP and the command simply goes on.
        syscall(unsafe { libc::kill(0, libc::SIGTSTP) })?;
        // GiCo stops here until `fg` or `bg`.
        self.lend(command)?;
        group::signal_process_group_id(command, libc::SIGCONT).map(drop)
    }
}

impl Drop for Terminal {
    fn drop(&mut self) {
        self.take_back();
        unsafe {
            libc::sigprocmask(libc::SIG_SETMASK, &self.signals, std::ptr::null_mut());
        }
    }
}

fn foreground_group() -> libc::pid_t {
    unsafe { libc::tcgetpgrp(libc::STDIN_FILENO) }
}

fn terminal_modes() -> io::Result<libc::termios> {
    unsafe {
        let mut modes = std::mem::zeroed();
        syscall(libc::tcgetattr(libc::STDIN_FILENO, &mut modes))?;
        Ok(modes)
    }
}

fn set_terminal_modes(modes: &libc::termios) -> io::Result<()> {
    syscall(unsafe { libc::tcsetattr(libc::STDIN_FILENO, libc::TCSANOW, modes) })
}

/// How long a command may take to clean up when GiCo ends it.
const GRACE: Duration = Duration::from_secs(5);

/// A command that is being ended because of a timeout or a cancel.
struct Stopping {
    since: Instant,
    timed_out: bool,
    interrupts: usize,
}

impl Stopping {
    fn begin(group: libc::pid_t, timed_out: bool) -> Self {
        let _ = group::signal_process_group_id(group, libc::SIGTERM);
        // A suspended program only sees the request once it continues.
        let _ = group::signal_process_group_id(group, libc::SIGCONT);
        Self {
            since: Instant::now(),
            timed_out,
            interrupts: INTERRUPTS.load(Ordering::Relaxed),
        }
    }

    /// The time is up, or Ctrl+C was pressed again.
    fn out_of_patience(&self) -> bool {
        self.since.elapsed() >= GRACE || INTERRUPTS.load(Ordering::Relaxed) > self.interrupts
    }
}

fn is_running(group: libc::pid_t) -> bool {
    super::readiness::group_members(group)
        .iter()
        .any(|(_, state)| !matches!(state, 'Z' | 'X'))
}

enum ChildState {
    Running,
    Stopped,
    Ended(ExitStatus),
}

/// `Child::try_wait` cannot see that a command was suspended.
fn child_state(pid: libc::pid_t) -> io::Result<ChildState> {
    let mut status = 0;
    match unsafe { libc::waitpid(pid, &mut status, libc::WNOHANG | libc::WUNTRACED) } {
        0 => Ok(ChildState::Running),
        -1 => match io::Error::last_os_error() {
            error if error.kind() == io::ErrorKind::Interrupted => Ok(ChildState::Running),
            error => Err(error),
        },
        _ if libc::WIFSTOPPED(status) => Ok(ChildState::Stopped),
        _ => Ok(ChildState::Ended(ExitStatus::from_raw(status))),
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
    let mut terminal = Terminal::current()?;
    let handoff = terminal.is_some();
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
    if let Some(terminal) = terminal.as_mut() {
        terminal.lent = true;
    }
    let start = Instant::now();
    let mut suspended = Duration::ZERO;
    let mut reaped = false;
    let mut observer = readiness.map(super::readiness::Observer::new);
    let result = (|| {
        let mut stderr = match stderr {
            Some(stderr) => stderr,
            None => ErrorOutput::new(child.stderr.take().expect("piped stderr").into())?,
        };
        let mut stopping: Option<Stopping> = None;
        let status = loop {
            match child_state(pgid)? {
                ChildState::Ended(status) => {
                    reaped = true;
                    break Some(status);
                }
                ChildState::Stopped if stopping.is_some() => {
                    let _ = group::signal_process_group_id(pgid, libc::SIGCONT);
                }
                ChildState::Stopped => {
                    if let Some(terminal) = terminal.as_mut() {
                        let since = Instant::now();
                        terminal.suspend(pgid)?;
                        suspended += since.elapsed();
                    }
                }
                ChildState::Running => {}
            }
            // After `bg`, a later `fg` continues GiCo without stopping it first.
            if let Some(terminal) = terminal.as_mut() {
                terminal.lend(pgid)?;
            }
            if let Some(stopping) = &stopping {
                if stopping.out_of_patience() {
                    // Fails for a program running as another user, such as sudo.
                    if group::signal_process_group_id(pgid, libc::SIGKILL).is_err() {
                        eprintln!("gico: no permission to stop the command, it is still running");
                        reaped = true;
                        break None;
                    }
                }
            } else {
                let ran = start.elapsed().saturating_sub(suspended);
                let timed_out = !timeout.is_zero() && ran >= timeout;
                if timed_out || cancel.is_cancelled() {
                    stopping = Some(Stopping::begin(pgid, !cancel.is_cancelled()));
                } else if let Some(observer) = observer.as_mut() {
                    observer.check(pgid);
                }
            }
            // The command heard about the new size before stderr had it.
            if on_terminal && stderr.follow_window_size() {
                let _ = group::signal_process_group_id(pgid, libc::SIGWINCH);
            }
            stderr.forward(PAUSE)?;
        };
        if let Some(stopping) = stopping.as_ref().filter(|_| status.is_some()) {
            // The shell has ended. Its children get the rest of the time.
            while is_running(pgid) && !stopping.out_of_patience() {
                stderr.forward(PAUSE)?;
            }
            let _ = group::signal_process_group_id(pgid, libc::SIGKILL);
        }

        // A program left in the background can hold stderr open after the end.
        let drain_start = Instant::now();
        while !stderr.eof && drain_start.elapsed() < Duration::from_millis(50) {
            stderr.forward(Duration::from_millis(5))?;
        }
        let mut outcome = outcome(
            status,
            stopping.as_ref().is_some_and(|s| !s.timed_out),
            stopping.as_ref().is_some_and(|s| s.timed_out),
            true,
            stderr.preview(),
            stderr.bytes.omitted_bytes(),
        );
        outcome.readiness = observer.map(super::readiness::Observer::finish);
        // A program that was killed could not put the terminal back in order.
        if let Some(terminal) = terminal.as_mut() {
            if terminal.lent && (outcome.killed || outcome.exit_code.is_some_and(|c| c > 128)) {
                terminal.take_back();
                set_terminal_modes(&terminal.modes)?;
            }
        }
        Ok(outcome)
    })();
    if !reaped {
        // Never wait for a program that GiCo is not allowed to end.
        if group::signal_process_group_id(pgid, libc::SIGKILL).is_ok() {
            let _ = child.wait();
        }
    }
    drop(terminal);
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
