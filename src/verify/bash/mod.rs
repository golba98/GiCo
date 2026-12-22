//! Commands for Bash, Zsh and other POSIX shells.
//!
//! A tokenizer that remembers quoting feeds a small recursive shell parser. The
//! checker then walks the commands from left to right, following `cd` and the
//! files earlier steps create.
//!
//! Nothing here may ever judge a PowerShell command: the same text can mean
//! something else there. `verify` picks the right checker.

mod checker;
mod lexer;
mod parser;
mod programs;
mod request;

use std::path::{Path, PathBuf};

use crate::context::fs::FileEntry;

use super::{Issue, Report, Severity};
use checker::{Checker, Stdin};

pub(super) use lexer::{literal_words, navigation_target, tokenize};
pub(super) use request::{intent_issues, intent_issues_at, pages_through_sudo};

/// Paths that existed when a candidate was displayed. Recheck these at approval
/// even if the current scan no longer contains any paths with the same suffix.
pub(super) fn existing_paths(command: &str, cwd: &Path) -> Vec<(PathBuf, PathBuf)> {
    let mut checker = Checker::new(cwd, &[]);
    checker.script(command, Stdin::Terminal);
    checker.seen
}

/// Check `command` against the real filesystem rooted at `cwd`.
pub(super) fn verify(command: &str, cwd: &Path, known: &[FileEntry]) -> Report {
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
