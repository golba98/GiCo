//! Post-generation command verification.
//!
//! Each kind of shell has its own checker, and a command only ever reaches the
//! one for the shell that would run it. Every command gets a verdict:
//!
//! - [`Verdict::Valid`]   — no issues; Enter may execute it.
//! - [`Verdict::Warning`] — worth a note; Enter may execute it.
//! - [`Verdict::Confirm`] — destructive, or not fully checkable; needs a typed `yes`.
//! - [`Verdict::Blocked`] — must never be executed.
//!
//! Verification never executes anything.

mod bash;
pub mod powershell;
mod request;
mod shared;

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::context::fs::FileEntry;
use crate::intent::Intent;
use crate::platform;

/// The kind of shell that will run a command.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Dialect {
    /// Bash, Zsh and other POSIX shells.
    Bash,
    PowerShell,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Severity {
    Error,
    Confirm,
    Warning,
    Info,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub enum Verdict {
    Valid,
    Warning,
    Confirm,
    Blocked,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Issue {
    pub severity: Severity,
    pub message: String,
    pub suggestion: Option<String>,
}

impl Issue {
    /// True for a problem that a model can usually correct once it is told.
    pub(crate) fn repairable(&self) -> bool {
        [
            "does not address the request",
            "irrelevant to the request",
            "requested literal file",
            "file not found",
            "path does not exist",
            "missing required operand",
            "unquoted working directory",
        ]
        .iter()
        .any(|problem| self.message.contains(problem))
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Report {
    pub command: String,
    pub issues: Vec<Issue>,
}

impl Report {
    fn with(&self, severity: Severity) -> Vec<&Issue> {
        self.issues
            .iter()
            .filter(|i| i.severity == severity)
            .collect()
    }
    pub fn has_errors(&self) -> bool {
        !self.errors().is_empty()
    }
    pub fn errors(&self) -> Vec<&Issue> {
        self.with(Severity::Error)
    }
    pub fn confirmations(&self) -> Vec<&Issue> {
        self.with(Severity::Confirm)
    }
    pub fn warnings(&self) -> Vec<&Issue> {
        self.with(Severity::Warning)
    }
    pub fn verdict(&self) -> Verdict {
        if self.has_errors() {
            Verdict::Blocked
        } else if !self.confirmations().is_empty() {
            Verdict::Confirm
        } else if !self.warnings().is_empty() {
            Verdict::Warning
        } else {
            Verdict::Valid
        }
    }
}

/// Get the checker ready while something else is waited for, such as the model.
pub fn prepare() {
    if platform::dialect() == Dialect::PowerShell {
        std::thread::spawn(powershell::prepare);
    }
}

/// The version of the shell, if commands depend on it.
pub(crate) fn shell_version() -> Option<String> {
    match platform::dialect() {
        Dialect::Bash => None,
        Dialect::PowerShell => powershell::version(),
    }
}

/// Verify `command` against the real filesystem rooted at `cwd`.
pub fn verify(command: &str, cwd: &Path, known: &[FileEntry]) -> Report {
    match platform::dialect() {
        Dialect::Bash => bash::verify(command, cwd, known),
        Dialect::PowerShell => powershell::verify(command, cwd),
    }
}

/// Paths that existed when a candidate was displayed. Recheck these at approval
/// even if the current scan no longer contains any paths with the same suffix.
pub(crate) fn existing_paths(command: &str, cwd: &Path) -> Vec<(PathBuf, PathBuf)> {
    match platform::dialect() {
        Dialect::Bash => bash::existing_paths(command, cwd),
        Dialect::PowerShell => powershell::existing_paths(command, cwd),
    }
}

/// The words of one plain command, or None if the shell would change them.
pub(crate) fn literal_words(command: &str) -> Option<Vec<String>> {
    match platform::dialect() {
        Dialect::Bash => bash::literal_words(command),
        Dialect::PowerShell => powershell::literal_words(command),
    }
}

/// Where a command that only changes the directory goes.
pub fn navigation_target(command: &str, cwd: &Path) -> Option<PathBuf> {
    match platform::dialect() {
        Dialect::Bash => bash::navigation_target(command, cwd),
        Dialect::PowerShell => powershell::navigation_target(command, cwd),
    }
}

/// The words and operators of a command, without quotes.
pub fn tokenize(command: &str) -> Vec<String> {
    match platform::dialect() {
        Dialect::Bash => bash::tokenize(command),
        Dialect::PowerShell => powershell::tokenize(command),
    }
}

/// Signs that a command does not do what was asked.
pub fn intent_issues(request: &str, command: &str) -> Vec<Issue> {
    let cwd = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
    intent_issues_at(crate::intent::classify_str(request), request, command, &cwd)
}

pub(crate) fn intent_issues_at(
    intent: Intent,
    request: &str,
    command: &str,
    cwd: &Path,
) -> Vec<Issue> {
    let facts = match platform::dialect() {
        Dialect::Bash => bash::facts(command, cwd),
        Dialect::PowerShell => powershell::facts(command, cwd),
    };
    request::issues(intent, request, command, cwd, &facts)
}

/// True if the command shows something page by page through `sudo`.
pub(crate) fn pages_through_sudo(command: &str) -> bool {
    match platform::dialect() {
        Dialect::Bash => bash::pages_through_sudo(command),
        // Windows has no pager that reads from another terminal.
        Dialect::PowerShell => false,
    }
}
