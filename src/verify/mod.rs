//! Post-generation command verification.
//!
//! A tokenizer that remembers quoting feeds a small recursive shell parser. The
//! checker then walks the commands from left to right, following `cd` and the
//! files earlier steps create. Every command gets a verdict:
//!
//! - [`Verdict::Valid`]   — no issues; Enter may execute it.
//! - [`Verdict::Warning`] — worth a note; Enter may execute it.
//! - [`Verdict::Confirm`] — destructive, or not fully checkable; needs a typed `yes`.
//! - [`Verdict::Blocked`] — must never be executed.
//!
//! Verification never executes anything.

mod checker;
mod lexer;
mod parser;
mod programs;
mod request;

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::context::fs::FileEntry;

use checker::{Checker, Stdin};

pub(crate) use lexer::literal_words;
pub use lexer::{navigation_target, tokenize};
pub use request::intent_issues;
pub(crate) use request::{intent_issues_at, pages_through_sudo};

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

/// Paths that existed when a candidate was displayed. Recheck these at approval
/// even if the current scan no longer contains any paths with the same suffix.
pub(crate) fn existing_paths(command: &str, cwd: &Path) -> Vec<(PathBuf, PathBuf)> {
    let mut checker = Checker::new(cwd, &[]);
    checker.script(command, Stdin::Terminal);
    checker.seen
}

/// Verify `command` against the real filesystem rooted at `cwd`.
pub fn verify(command: &str, cwd: &Path, known: &[FileEntry]) -> Report {
    let mut checker = Checker::new(cwd, known);
    if command.trim().is_empty() {
        checker.block("no command to verify", None);
    } else if command
        .chars()
        .any(|c| c.is_control() && !matches!(c, '\n' | '\t'))
    {
        // Escape codes could make the preview show something else.
        checker.block("cannot verify: it contains control characters", None);
    } else {
        checker.script(command, Stdin::Terminal);
        if checker.steps > checker.max_steps {
            checker.unparsed(command, "it has too many steps");
        }
    }
    Report {
        command: command.to_owned(),
        issues: checker.issues,
    }
}
