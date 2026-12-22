//! Commands for PowerShell.
//!
//! PowerShell's own parser reads the command, and Rust decides. The checker
//! follows variables, pipelines and `cd` from left to right and works out which
//! files, registry keys and processes a command would reach. It has a list of
//! what it knows: everything else needs a typed `yes`.
//!
//! Paths are handled as text here, so that the same tests run on every system.
//! Only [`Disk`] looks at real files.

mod cmd;
mod commands;
mod eval;
pub mod names;
mod native;
pub mod parser;
mod places;
mod real;
mod request;
mod tree;
mod value;

use super::{Issue, Report, Severity};
use parser::Parser;

pub(super) use real::{existing_paths, prepare, verify, version};
pub(super) use request::{facts, literal_words, navigation_target, tokenize};

/// What is at a path.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Folder,
    File { empty: bool },
}

/// What the checker asks the computer. Paths are complete, such as `C:\a\b`.
pub trait Disk {
    fn kind(&self, path: &str) -> Option<Kind>;
    /// The path without links and short names. What does not exist yet is kept
    /// behind the folder that does.
    fn real(&self, path: &str) -> Option<String>;
    /// Is there a program with this name on `PATH`?
    fn program(&self, name: &str) -> bool;
    fn process(&self, id: u32) -> bool;
}

/// Where a command would run.
pub struct World<'a> {
    pub cwd: String,
    pub home: String,
    /// The value of an environment variable. Its name has any case.
    pub variable: &'a dyn Fn(&str) -> Option<String>,
    pub disk: &'a dyn Disk,
}

/// Check `command` for the PowerShell that `parser` belongs to.
pub fn check(command: &str, world: &World, parser: &Parser) -> Report {
    let mut checker = eval::Checker::new(world, parser);
    if command.trim().is_empty() {
        checker.block("no command to verify", None);
    } else if command
        .chars()
        .any(|c| c.is_control() && !matches!(c, '\n' | '\t' | '\r'))
    {
        // Escape codes could make the preview show something else.
        checker.block("cannot verify: it contains control characters", None);
    } else {
        checker.script(command);
    }
    Report {
        command: command.to_owned(),
        issues: checker.issues,
    }
}
