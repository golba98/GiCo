//! Writes the commands that GiCo makes up itself, without a model.
//!
//! The rest of GiCo describes what a command should do. Each shell has one
//! writer that puts it into words.

pub(crate) mod bash;
pub mod powershell;

use crate::context::env::on_path;
use crate::platform;
use crate::query::Query;
use crate::verify::Dialect;

/// Something GiCo knows how to do.
pub enum Action<'a> {
    ListFolder,
    /// Names with `*`, such as `*.rs`.
    FindFiles(Vec<&'a str>),
    LargestFiles {
        limit: u32,
        logs: bool,
    },
    Port(u16),
    CountProcesses,
    TopProcesses,
    /// Names separated by spaces.
    Install(&'a str),
    DiskUsage,
    Memory,
    GoTo(&'a str),
    CompilePython,
    TestPython,
    CleanPython,
    /// Compile all C++ files, also the ones in folders if `nested`.
    CompileCpp {
        compiler: &'a str,
        nested: bool,
    },
}

/// `None` if this system has no program for it. An error is a message for the
/// user.
pub fn action(action: &Action) -> Option<Result<String, String>> {
    match platform::dialect() {
        Dialect::Bash => bash::action(action),
        Dialect::PowerShell => powershell::action(action),
    }
}

/// The PowerShell for a request about files, on every system. The tests run it.
pub fn powershell_for(request: &str, cwd: &std::path::Path) -> Option<Result<String, String>> {
    let query = Query::parse(request)?;
    Some(query.check(cwd).and_then(|()| powershell::query(&query)))
}

/// Change to a folder.
pub fn go_to(path: &str) -> String {
    let command = action(&Action::GoTo(path));
    command.and_then(Result::ok).unwrap_or_default()
}

pub(crate) fn query(query: &Query) -> Result<String, String> {
    match platform::dialect() {
        Dialect::Bash => bash::query(query),
        Dialect::PowerShell => powershell::query(query),
    }
}

/// A program with its arguments, each one exactly as it is.
pub fn program(argv: &[String]) -> String {
    match platform::dialect() {
        Dialect::Bash => bash::program(argv),
        Dialect::PowerShell => powershell::program(argv),
    }
}

/// One argument.
pub fn quote(text: &str) -> String {
    match platform::dialect() {
        Dialect::Bash => crate::context::fs::shell_quote(text),
        Dialect::PowerShell => powershell::quote(text),
    }
}

/// Each step runs only if the one before succeeded.
pub fn steps(steps: &[String]) -> String {
    match platform::dialect() {
        Dialect::Bash => bash::steps(steps),
        Dialect::PowerShell => powershell::steps(steps),
    }
}

/// How to start a program in the project, by its path from the project's folder.
pub fn own_program(path: &str) -> String {
    match platform::dialect() {
        Dialect::Bash => bash::own_program(path),
        Dialect::PowerShell => powershell::own_program(path),
    }
}

/// How this system calls Python.
pub fn python() -> &'static str {
    match platform::dialect() {
        Dialect::Bash => "python3",
        // The installer of Python can add only its launcher to `PATH`.
        Dialect::PowerShell if !on_path("python") && on_path("py") => "py",
        Dialect::PowerShell => "python",
    }
}
