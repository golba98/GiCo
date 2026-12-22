//! What both checkers know about programs that are the same everywhere.

/// Commands that destroy something other than a named file. Every word must
/// appear among the arguments.
pub const CONFIRM_WORDS: &[(&str, &[&str])] = &[
    ("docker", &["prune"]),
    ("docker", &["volume", "rm"]),
    ("docker", &["down", "-v"]),
    ("docker", &["down", "--volumes"]),
    ("podman", &["prune"]),
    ("podman", &["volume", "rm"]),
    ("kubectl", &["delete"]),
    ("terraform", &["destroy"]),
    ("rsync", &["--delete"]),
    ("crontab", &["-r"]),
    ("npm", &["publish"]),
    ("npm", &["unpublish"]),
    ("cargo", &["publish"]),
    ("gh", &["repo", "delete"]),
    ("gh", &["release", "delete"]),
    ("userdel", &[]),
    ("deluser", &[]),
    ("groupdel", &[]),
    ("delgroup", &[]),
    ("dropdb", &[]),
    ("fdisk", &[]),
    ("sfdisk", &[]),
    ("cfdisk", &[]),
    ("sgdisk", &[]),
    ("parted", &[]),
    ("cryptsetup", &["luksFormat"]),
];

/// Folders a build or a test run recreates.
pub const REBUILDABLE: &[&str] = &[
    "build",
    "dist",
    "target",
    "node_modules",
    "__pycache__",
    ".pytest_cache",
    ".mypy_cache",
    ".ruff_cache",
    ".tox",
    ".next",
    ".nuxt",
    ".parcel-cache",
    ".turbo",
    "coverage",
    "htmlcov",
    "cmake-build-debug",
    "cmake-build-release",
];

/// Is an option given, alone, in a group like `-rf`, or shortened (`--recurs`)?
pub fn has(flags: &[String], short: char, long: &str) -> bool {
    flags.iter().any(|flag| {
        if flag.starts_with("--") {
            let flag = flag.split('=').next().unwrap_or(flag);
            flag.len() > 3 && long.starts_with(flag)
        } else {
            flag[1..].contains(short)
        }
    })
}

/// Why this git command can destroy work. `exists` tells whether the operand
/// with that number is a file.
pub fn git_problem(
    subcommand: &str,
    flags: &[String],
    operands: &[String],
    dashes: bool,
    exists: &dyn Fn(usize) -> bool,
) -> Option<&'static str> {
    let force = has(flags, 'f', "--force");
    let first = operands.first().map(String::as_str).unwrap_or_default();
    Some(match subcommand {
        "clean" if force && !has(flags, 'n', "--dry-run") => {
            "deletes files that git does not track"
        }
        "push"
            if force
                || flags.iter().any(|f| f.starts_with("--force"))
                || has(flags, 'd', "--delete")
                || has(flags, '\0', "--mirror")
                || has(flags, '\0', "--prune")
                || operands.iter().any(|w| w.starts_with(['+', ':'])) =>
        {
            "overwrites or deletes history on the remote"
        }
        "reset" if has(flags, '\0', "--hard") => "discards changes that are not committed",
        "checkout"
            if force
                || dashes && !operands.is_empty()
                || !has(flags, 'b', "--orphan") && (0..operands.len()).any(exists) =>
        {
            "discards changes that are not committed"
        }
        "switch" if force || has(flags, '\0', "--discard-changes") => {
            "discards changes that are not committed"
        }
        "restore" if !has(flags, 'S', "--staged") || has(flags, 'W', "--worktree") => {
            "discards changes that are not committed"
        }
        "branch" if has(flags, 'D', "--delete") && (force || has(flags, 'D', "-D")) => {
            "deletes a branch even if it is not merged"
        }
        "stash" if matches!(first, "drop" | "clear") => "deletes stashed changes",
        "reflog" if matches!(first, "expire" | "delete") => {
            "deletes the history git uses for recovery"
        }
        "gc" if flags.iter().any(|f| f.starts_with("--prune=")) => {
            "deletes the history git uses for recovery"
        }
        "filter-branch" | "filter-repo" => "rewrites the history of the repository",
        "rm" if force => "deletes files with changes that are not committed",
        "worktree" if first == "remove" && force => {
            "deletes a working folder with changes that are not committed"
        }
        _ => return None,
    })
}
