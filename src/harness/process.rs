use std::io::{self, IsTerminal};
use std::path::Path;
use std::process::Command;
use std::time::Duration;

use serde::{Deserialize, Serialize};

use super::readiness::{Observer, Readiness};
use super::CancelToken;
use crate::platform;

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

    /// The user ended it, with Ctrl+C or by cancelling.
    pub fn interrupted(&self) -> bool {
        self.cancelled || platform::was_interrupted(self)
    }
}

/// Execute an approved command in the user's shell.
pub fn exec_shell(
    command: &str,
    cwd: &Path,
    cancel: &CancelToken,
    timeout: Duration,
) -> io::Result<ExecOutcome> {
    exec_command(command, cwd, cancel, timeout, None)
}

pub(super) fn exec_command(
    command: &str,
    cwd: &Path,
    cancel: &CancelToken,
    timeout: Duration,
    readiness: Option<Readiness>,
) -> io::Result<ExecOutcome> {
    // sudo gives a pager a terminal of its own, except for a stderr that is not
    // the user's terminal. The pager would wait there for keys sudo has taken.
    let share_stderr = io::stderr().is_terminal() && crate::verify::pages_through_sudo(command);
    let options = platform::Run {
        cwd,
        timeout,
        share_stderr,
    };
    exec(platform::shell(command), options, cancel, readiness)
}

/// Execute an approved program without a shell.
pub(super) fn exec_program(
    argv: &[String],
    cwd: &Path,
    cancel: &CancelToken,
    timeout: Duration,
    readiness: Option<Readiness>,
) -> io::Result<ExecOutcome> {
    let mut builder = Command::new(&argv[0]);
    builder.args(&argv[1..]);
    let options = platform::Run {
        cwd,
        timeout,
        share_stderr: false,
    };
    exec(builder, options, cancel, readiness)
}

fn exec(
    command: Command,
    options: platform::Run<'_>,
    cancel: &CancelToken,
    readiness: Option<Readiness>,
) -> io::Result<ExecOutcome> {
    // Approval refuses this already. Nothing may run that was never checked.
    if !crate::verify::can_check() {
        return Err(io::Error::other(
            "GiCo cannot check commands for this shell, so it does not run them",
        ));
    }
    let mut observer = readiness.and_then(Observer::new);
    let mut outcome = platform::run(command, options, cancel, &mut |group| {
        if let Some(observer) = observer.as_mut() {
            observer.check(group);
        }
    })?;
    if outcome.started {
        outcome.readiness = observer.and_then(Observer::finish);
    }
    Ok(outcome)
}
