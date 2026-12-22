//! Runs an approved command and shares the terminal with it.

use std::fs::File;
use std::io::{self, IsTerminal, Read, Write};
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd, RawFd};
use std::os::unix::process::{CommandExt, ExitStatusExt};
use std::process::{Command, ExitStatus, Stdio};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use crate::harness::{CancelToken, ExecOutcome};
use crate::platform::{group_members, ProcessState, Run};

#[allow(dead_code)]
#[path = "../../vendor/codex_head_tail_buffer.rs"]
mod buffer;
#[path = "../../vendor/codex_process_group.rs"]
mod group;

use buffer::HeadTailBuffer;

#[cfg(target_os = "linux")]
use libc::ptsname_r;

// The `libc` crate does not declare it for macOS.
#[cfg(target_vendor = "apple")]
extern "C" {
    fn ptsname_r(fd: libc::c_int, buf: *mut libc::c_char, len: libc::size_t) -> libc::c_int;
}

/// The process group of a command: the command and what it started.
pub type Group = libc::pid_t;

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

    pub(crate) fn received() -> bool {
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
    /// Set while GiCo passes keys on to the command, see `follow_keyboard`.
    relay: Option<Relay>,
    signals: libc::sigset_t,
}

struct Relay {
    /// Modes to put back on the real terminal afterwards.
    modes: libc::termios,
    /// Keys the command has not taken yet.
    keys: Vec<u8>,
}

impl Terminal {
    /// None unless GiCo has the terminal now.
    fn current() -> io::Result<Option<Self>> {
        let ours = unsafe { libc::getpgrp() };
        if !io::stdin().is_terminal() || foreground_group() != ours {
            return Ok(None);
        }
        let modes = terminal_modes(libc::STDIN_FILENO)?;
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
            relay: None,
            signals,
        }))
    }

    /// Hand the terminal to the command if the shell has given it to GiCo.
    fn lend(&mut self, command: libc::pid_t) -> io::Result<()> {
        if self.lent || self.relay.is_some() || foreground_group() != self.ours {
            return Ok(());
        }
        if let Some(modes) = self.suspended_modes.take() {
            set_terminal_modes(&modes)?;
        }
        set_foreground(command)?;
        self.lent = true;
        // It may have stopped because it could not use the terminal.
        signal_group(command, libc::SIGCONT).map(drop)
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
            && group_members(command)
                .iter()
                .any(|(_, state)| *state == ProcessState::Running)
        {
            std::thread::sleep(Duration::from_millis(5));
        }
        self.stop_relay()?;
        if self.lent {
            self.suspended_modes = Some(terminal_modes(libc::STDIN_FILENO)?);
            self.take_back();
            set_terminal_modes(&self.modes)?;
        }
        // SIGTSTP and never SIGSTOP: with no shell to return to, the kernel
        // ignores SIGTSTP and the command simply goes on.
        syscall(unsafe { libc::kill(0, libc::SIGTSTP) })?;
        // GiCo stops here until `fg` or `bg`.
        self.lend(command)?;
        signal_group(command, libc::SIGCONT).map(drop)
    }

    /// Pagers such as `less`, and vim when it reads a pipe, take their keys
    /// from the terminal behind stderr. For an approved command that is the
    /// pseudo-terminal, so GiCo reads the keys and passes them on for as long
    /// as the program has it in single-key mode.
    fn follow_keyboard(&mut self, command: libc::pid_t, pty: &File) -> io::Result<()> {
        let theirs = terminal_modes(pty.as_raw_fd())?;
        if theirs.c_lflag & libc::ICANON != 0 {
            return self.stop_relay();
        }
        if self.relay.is_none() {
            let modes = terminal_modes(libc::STDIN_FILENO)?;
            // In single-key mode itself, so the command reads stdin after all.
            if !self.lent || modes.c_lflag & libc::ICANON == 0 {
                return Ok(());
            }
            let mut keys = modes;
            keys.c_iflag &= theirs.c_iflag & libc::IXON;
            keys.c_lflag = 0;
            keys.c_cc[libc::VMIN] = 1;
            keys.c_cc[libc::VTIME] = 0;
            self.take_back();
            set_terminal_modes(&keys)?;
            self.relay = Some(Relay {
                modes,
                keys: Vec::new(),
            });
        }
        let Some(relay) = self.relay.as_mut() else {
            return Ok(());
        };
        if relay.keys.is_empty() && wait_for(libc::STDIN_FILENO, libc::POLLIN, Duration::ZERO) {
            let mut chunk = [0; 1024];
            // Not through `io::stdin`, which would keep part of a long paste.
            let count =
                unsafe { libc::read(libc::STDIN_FILENO, chunk.as_mut_ptr().cast(), chunk.len()) };
            for key in &chunk[..usize::try_from(count).unwrap_or(0)] {
                match signal_for(*key, &theirs) {
                    Some(signal) => {
                        let _ = signal_group(command, signal);
                    }
                    None => relay.keys.push(*key),
                }
            }
        }
        if !relay.keys.is_empty() {
            match (&mut &*pty).write(&relay.keys) {
                Ok(count) => drop(relay.keys.drain(..count)),
                Err(error) if error.kind() == io::ErrorKind::WouldBlock => {}
                Err(error) => return Err(error),
            }
        }
        Ok(())
    }

    fn stop_relay(&mut self) -> io::Result<()> {
        match self.relay.take() {
            Some(relay) => set_terminal_modes(&relay.modes),
            None => Ok(()),
        }
    }
}

/// The signal a key stands for, if the program left that to the terminal.
fn signal_for(key: u8, modes: &libc::termios) -> Option<libc::c_int> {
    if key == 0 || modes.c_lflag & libc::ISIG == 0 {
        return None;
    }
    [
        (libc::VINTR, libc::SIGINT),
        (libc::VQUIT, libc::SIGQUIT),
        (libc::VSUSP, libc::SIGTSTP),
    ]
    .into_iter()
    .find_map(|(name, signal)| (modes.c_cc[name] == key).then_some(signal))
}

impl Drop for Terminal {
    fn drop(&mut self) {
        let _ = self.stop_relay();
        self.take_back();
        unsafe {
            libc::sigprocmask(libc::SIG_SETMASK, &self.signals, std::ptr::null_mut());
        }
    }
}

fn foreground_group() -> libc::pid_t {
    unsafe { libc::tcgetpgrp(libc::STDIN_FILENO) }
}

fn terminal_modes(fd: RawFd) -> io::Result<libc::termios> {
    unsafe {
        let mut modes = std::mem::zeroed();
        syscall(libc::tcgetattr(fd, &mut modes))?;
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
        let _ = signal_group(group, libc::SIGTERM);
        // A suspended program only sees the request once it continues.
        let _ = signal_group(group, libc::SIGCONT);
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
    group_members(group)
        .iter()
        .any(|(_, state)| *state != ProcessState::Ended)
}

enum ChildState {
    Running,
    /// By this signal.
    Stopped(libc::c_int),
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
        _ if libc::WIFSTOPPED(status) => Ok(ChildState::Stopped(libc::WSTOPSIG(status))),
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
        let error = ptsname_r(ours.as_raw_fd(), name.as_mut_ptr(), name.len());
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
#[derive(Default)]
struct ErrorOutput {
    /// None once it has ended, or if the command has the real terminal.
    source: Option<File>,
    /// Our own copy of the command's side, see `KEEP_OPEN`.
    theirs: Option<OwnedFd>,
    bytes: HeadTailBuffer<KEPT>,
    /// Rows, columns and pixels last given to the command's pseudo-terminal.
    size: Option<[u16; 4]>,
}

impl ErrorOutput {
    /// Give the command a pseudo-terminal of its own for stderr.
    fn connect(&mut self, command: &mut Command) -> io::Result<()> {
        let (ours, theirs) = open_pty()?;
        self.read_from(ours)?;
        if KEEP_OPEN {
            self.theirs = Some(theirs.try_clone()?);
        }
        command.stderr(Stdio::from(theirs));
        Ok(())
    }

    fn pending(&self) -> bool {
        self.source
            .as_ref()
            .is_some_and(|source| wait_for(source.as_raw_fd(), libc::POLLIN, Duration::ZERO))
    }

    /// Read what is left after the command has ended.
    fn finish(&mut self) -> io::Result<()> {
        if self.theirs.is_some() {
            // Everything the command wrote is there already.
            let deadline = Instant::now() + Duration::from_millis(50);
            while self.pending() && Instant::now() < deadline {
                self.forward(Duration::ZERO)?;
            }
            self.theirs = None;
            self.source = None;
            return Ok(());
        }
        // A program left in the background can hold it open after the end.
        let start = Instant::now();
        while self.source.is_some() && start.elapsed() < Duration::from_millis(50) {
            self.forward(Duration::from_millis(5))?;
        }
        Ok(())
    }

    fn read_from(&mut self, source: OwnedFd) -> io::Result<()> {
        let fd = source.as_raw_fd();
        unsafe {
            let flags = libc::fcntl(fd, libc::F_GETFL);
            syscall(flags)?;
            syscall(libc::fcntl(fd, libc::F_SETFL, flags | libc::O_NONBLOCK))?;
        }
        self.source = Some(source.into());
        Ok(())
    }

    /// Give the pseudo-terminal the size of the real one. True if it changed.
    /// While a command runs, the kernel reports a resize to it and not to GiCo.
    fn follow_window_size(&mut self) -> bool {
        let (Some(size), Some(pty)) = (window_size(libc::STDERR_FILENO), &self.source) else {
            return false;
        };
        let new = [size.ws_row, size.ws_col, size.ws_xpixel, size.ws_ypixel];
        if self.size == Some(new) {
            return false;
        }
        self.size = Some(new);
        unsafe { libc::ioctl(pty.as_raw_fd(), libc::TIOCSWINSZ, &size) == 0 }
    }

    /// Show what has arrived, waiting up to `patience` for something to arrive.
    fn forward(&mut self, patience: Duration) -> io::Result<()> {
        let Some(source) = self.source.as_mut() else {
            std::thread::sleep(patience);
            return Ok(());
        };
        if !wait_for(source.as_raw_fd(), libc::POLLIN, patience) {
            return Ok(());
        }
        let mut chunk = [0; 8192];
        for _ in 0..8 {
            match source.read(&mut chunk) {
                Ok(0) => self.source = None,
                Ok(n) => {
                    self.bytes.push_chunk(&chunk[..n]);
                    show(&chunk[..n])?;
                    continue;
                }
                Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
                Err(error) if error.kind() == io::ErrorKind::WouldBlock => {}
                // A pseudo-terminal reports its end like this.
                Err(error) if error.raw_os_error() == Some(libc::EIO) => self.source = None,
                Err(error) => return Err(error),
            }
            break;
        }
        Ok(())
    }

    fn preview(&self) -> String {
        let mut bytes = self.bytes.to_bytes_with_omission_marker();
        let omitted = self.bytes.omitted_bytes();
        if omitted > 0 {
            // Half a line can hold half a secret, which nobody would recognise.
            let (head, tail) = (&bytes[..KEPT / 2], &bytes[bytes.len() - KEPT / 2..]);
            let end = head.iter().rposition(|b| *b == b'\n').unwrap_or(0);
            let start = tail.iter().position(|b| *b == b'\n').unwrap_or(tail.len());
            let marker = format!("\n[... about {omitted} bytes left out ...]");
            bytes = [&head[..end], marker.as_bytes(), &tail[start..]].concat();
        }
        crate::ui::strip_ansi(&String::from_utf8_lossy(&bytes))
    }
}

/// False if nothing happened in time.
fn wait_for(fd: RawFd, events: libc::c_short, patience: Duration) -> bool {
    let mut poll = libc::pollfd {
        fd,
        events,
        revents: 0,
    };
    unsafe { libc::poll(&mut poll, 1, patience.as_millis() as libc::c_int) > 0 }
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

/// macOS throws away what nobody has read once the last program closes its side
/// of a pseudo-terminal. Linux keeps it, and reports the end that way.
const KEEP_OPEN: bool = cfg!(target_os = "macos");
/// How much of stderr is kept, half from the start and half from the end.
const KEPT: usize = 4096;
/// How long to wait for output before looking at the command itself again.
const PAUSE: Duration = Duration::from_millis(20);
/// The same while GiCo passes keys on, short enough not to be noticed.
const KEY_PAUSE: Duration = Duration::from_millis(5);

/// False if the group has no processes any more.
fn signal_group(group: Group, signal: libc::c_int) -> io::Result<bool> {
    match group::signal_process_group_id(group, signal) {
        // macOS says "not permitted" if all of them have ended.
        Err(_) if !is_running(group) => Ok(false),
        result => result,
    }
}

/// For a helper of GiCo that must survive Ctrl+C.
pub fn keep_from_interrupts(command: &mut Command) {
    command.process_group(0);
}

/// GiCo works with PowerShell only on Windows.
pub fn powershells() -> Vec<std::path::PathBuf> {
    Vec::new()
}

/// The program of the user's shell.
pub fn shell_path() -> std::path::PathBuf {
    std::env::var_os("SHELL").map_or_else(|| "/bin/sh".into(), Into::into)
}

/// The user's shell, ready to run one command line.
pub fn shell(command: &str) -> Command {
    let mut builder = Command::new(shell_path());
    builder.arg("-c").arg(command);
    builder
}

/// Ctrl+C ended the command.
pub fn was_interrupted(outcome: &ExecOutcome) -> bool {
    outcome.signal == Some(libc::SIGINT)
}

/// Run an approved command in its own process group. It gets the real stdin
/// and stdout, and a pseudo-terminal for stderr if ours is a terminal.
pub fn run(
    mut command_builder: Command,
    options: Run<'_>,
    cancel: &CancelToken,
    observe: &mut dyn FnMut(Group),
) -> io::Result<ExecOutcome> {
    let Run {
        cwd,
        timeout,
        share_stderr,
    } = options;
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
    let wants_pty = !share_stderr && io::stderr().is_terminal();
    let mut stderr = ErrorOutput::default();
    let on_terminal = wants_pty && stderr.connect(&mut command_builder).is_ok();
    if on_terminal {
        stderr.follow_window_size();
    } else if share_stderr {
        command_builder.stderr(Stdio::inherit());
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

    // Even if it cannot start, the command may have taken the terminal already.
    if let Some(terminal) = terminal.as_mut() {
        terminal.lent = true;
    }
    let mut child = command_builder.spawn()?;
    // Our copy of the command's side has to close, or its end never shows.
    drop(command_builder);
    let pgid = child.id() as libc::pid_t;
    let start = Instant::now();
    let mut suspended = Duration::ZERO;
    let mut reaped = false;
    let result = (|| {
        if let Some(pipe) = child.stderr.take() {
            stderr.read_from(pipe.into())?;
        }
        let mut stopping: Option<Stopping> = None;
        let status = loop {
            match child_state(pgid)? {
                ChildState::Ended(status) => {
                    reaped = true;
                    break Some(status);
                }
                ChildState::Stopped(_) if stopping.is_some() => {
                    let _ = signal_group(pgid, libc::SIGCONT);
                }
                ChildState::Stopped(signal) => {
                    if let Some(terminal) = terminal.as_mut() {
                        // Not suspended by the user: it needs the terminal that
                        // GiCo took to pass keys on, as `man` does at its end.
                        if terminal.relay.is_some()
                            && matches!(signal, libc::SIGTTOU | libc::SIGTTIN)
                        {
                            terminal.stop_relay()?;
                            terminal.lend(pgid)?;
                            continue;
                        }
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
                    if signal_group(pgid, libc::SIGKILL).is_err() {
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
                } else {
                    observe(pgid);
                }
            }
            // The command heard about the new size before stderr had it.
            if on_terminal && stderr.follow_window_size() {
                let _ = signal_group(pgid, libc::SIGWINCH);
            }
            let mut patience = PAUSE;
            if let (true, Some(terminal), Some(pty)) =
                (on_terminal, terminal.as_mut(), &stderr.source)
            {
                terminal.follow_keyboard(pgid, pty)?;
                if terminal.relay.is_some() {
                    patience = KEY_PAUSE;
                }
            }
            stderr.forward(patience)?;
        };
        if let Some(stopping) = stopping.as_ref().filter(|_| status.is_some()) {
            // The shell has ended. Its children get the rest of the time.
            while is_running(pgid) && !stopping.out_of_patience() {
                stderr.forward(PAUSE)?;
            }
            let _ = signal_group(pgid, libc::SIGKILL);
        }

        stderr.finish()?;
        let outcome = outcome(
            status,
            stopping.as_ref().is_some_and(|s| !s.timed_out),
            stopping.as_ref().is_some_and(|s| s.timed_out),
            true,
            stderr.preview(),
            stderr.bytes.omitted_bytes(),
        );
        // A program that was killed could not put the terminal back in order.
        if let Some(terminal) = terminal.as_mut() {
            let abnormal = outcome.killed || outcome.exit_code.is_some_and(|code| code > 128);
            if abnormal && (terminal.lent || terminal.relay.is_some()) {
                terminal.stop_relay()?;
                terminal.take_back();
                set_terminal_modes(&terminal.modes)?;
            }
        }
        Ok(outcome)
    })();
    if !reaped {
        // Never wait for a program that GiCo is not allowed to end.
        if signal_group(pgid, libc::SIGKILL).is_ok() {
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

#[cfg(test)]
mod tests {
    use super::*;

    /// Start a command the way `run` does: only the command has its side open.
    fn start(script: &str) -> (std::process::Child, ErrorOutput) {
        let mut stderr = ErrorOutput::default();
        let mut command = Command::new("/bin/sh");
        command.args(["-c", script]);
        unsafe { command.pre_exec(group::set_process_group) };
        stderr.connect(&mut command).unwrap();
        (command.spawn().unwrap(), stderr)
    }

    /// macOS throws away what nobody has read when the command closes its side
    /// of the terminal.
    #[test]
    fn the_last_lines_are_kept_even_if_they_are_read_late() {
        let start_time = Instant::now();
        for _ in 0..200 {
            let (mut child, mut stderr) = start("echo last >&2; exit 3");
            assert_eq!(child.wait().unwrap().code(), Some(3));
            stderr.finish().unwrap();
            assert_eq!(stderr.preview(), "last\n");
        }
        // The end of a command is noticed at once.
        assert!(start_time.elapsed() < Duration::from_secs(8));
    }

    /// A program left in the background keeps the terminal open. The end of the
    /// command must not wait for it.
    #[test]
    fn a_background_program_does_not_delay_the_end() {
        let (mut child, mut stderr) = start("sleep 3 & echo last >&2");
        child.wait().unwrap();
        let start = Instant::now();
        stderr.finish().unwrap();
        assert!(start.elapsed() < Duration::from_millis(500));
        assert_eq!(stderr.preview(), "last\n");
    }

    /// macOS answers "permission denied" for a group whose processes have all
    /// ended. That is not a program GiCo may not stop.
    #[test]
    fn a_group_that_has_ended_can_be_signalled() {
        let (mut child, _stderr) = start("exit 0");
        std::thread::sleep(Duration::from_millis(200));
        let group = child.id() as Group;
        assert!(signal_group(group, libc::SIGKILL).is_ok());
        child.wait().unwrap();
        assert!(!signal_group(group, libc::SIGKILL).unwrap());
    }
}
