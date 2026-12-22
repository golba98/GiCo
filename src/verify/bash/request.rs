//! Compares a command with the request it should answer.

use std::path::{Path, PathBuf};

use super::lexer::{navigation_target, tokenize, Word};
use super::parser::{parse, simple_commands};
use super::programs::{program_name, unwrap, INTERPRETERS, SHELLS};
use super::{Issue, Severity};

/// Each command in a line as plain text: its words without `sudo` and similar
/// wrappers, and the files it writes.
fn plain_commands(command: &str) -> Vec<(Vec<String>, Vec<String>)> {
    let nodes = parse(command, 0).unwrap_or_default();
    let mut commands = Vec::new();
    simple_commands(&nodes, &mut commands);
    commands
        .iter()
        .map(|c| {
            (
                unwrap(&c.words).words.iter().map(Word::text).collect(),
                c.redirects
                    .iter()
                    .filter(|r| r.writes())
                    .map(|r| r.target.text())
                    .collect(),
            )
        })
        .collect()
}

/// Programs that wait for keys on the terminal behind stderr, or that start
/// `less`, which does.
const PAGERS: &[&str] = &[
    "git",
    "journalctl",
    "less",
    "man",
    "more",
    "most",
    "nvim",
    "vi",
    "view",
    "vim",
];

/// True if the command shows something page by page through `sudo`.
pub(crate) fn pages_through_sudo(command: &str) -> bool {
    let nodes = parse(command, 0).unwrap_or_default();
    let mut commands = Vec::new();
    simple_commands(&nodes, &mut commands);
    commands.iter().any(|c| {
        let found = unwrap(&c.words);
        let words: Vec<String> = found.words.iter().map(Word::text).collect();
        let Some((program, arguments)) = words.split_first() else {
            return false;
        };
        let pages = match program_name(program).as_str() {
            "systemctl" => arguments
                .iter()
                .find(|a| !a.starts_with('-'))
                .is_none_or(|a| {
                    matches!(a.as_str(), "status" | "show" | "cat" | "help")
                        || a.starts_with("list-")
                }),
            name => PAGERS.contains(&name),
        };
        pages && found.wrappers.iter().any(|w| w == "sudo")
    })
}

/// Programs that only show something.
const LOOKS: &[&str] = &[
    "cat", "cd", "date", "df", "du", "echo", "file", "find", "grep", "head", "less", "ls", "more",
    "printf", "ps", "pwd", "stat", "tail", "tree", "wc", "which", "whoami",
];

/// Programs that build something without starting it.
const BUILDERS: &[&str] = &[
    "ar", "c++", "cc", "clang", "clang++", "cmake", "g++", "gcc", "javac", "ld", "meson", "mkdir",
    "ninja", "tsc",
];

/// True when this command is known to write, delete, install or stop something.
fn changes_something(words: &[String], written: &[String]) -> bool {
    let harmless = |file: &String| {
        matches!(
            file.as_str(),
            "/dev/null" | "/dev/stdout" | "/dev/stderr" | "/dev/tty"
        )
    };
    if !written.iter().all(harmless) {
        return true;
    }
    let Some((program, args)) = words.split_first() else {
        return false;
    };
    let short = |flag: char| {
        args.iter()
            .any(|a| a.starts_with('-') && !a.starts_with("--") && a.contains(flag))
    };
    let any = |list: &[&str]| args.iter().any(|a| list.contains(&a.as_str()));
    match program_name(program).as_str() {
        "rm" | "rmdir" | "mv" | "cp" | "touch" | "chmod" | "chown" | "chgrp" | "kill" | "pkill"
        | "killall" | "dd" | "mkdir" | "install" | "ln" | "truncate" | "shred" | "reboot"
        | "shutdown" | "poweroff" => true,
        "tee" => !args.iter().all(|a| a.starts_with('-') || harmless(a)),
        "sed" | "perl" => short('i') || args.iter().any(|a| a.starts_with("--in-place")),
        "sort" => short('o') || args.iter().any(|a| a.starts_with("--output")),
        "fuser" => short('k'),
        "find" => {
            any(&["-delete"])
                || args
                    .iter()
                    .position(|a| matches!(a.as_str(), "-exec" | "-execdir" | "-ok" | "-okdir"))
                    .is_some_and(|i| changes_something(&args[i + 1..], &[]))
        }
        "git" => {
            let mut args = args.iter().map(String::as_str);
            let mut action = args.next();
            while matches!(action, Some("-C" | "-c")) {
                action = args.nth(1);
            }
            match action {
                Some("branch" | "tag" | "remote") => {
                    args.any(|a| matches!(a, "-d" | "-D" | "-m" | "-M" | "add" | "remove"))
                }
                Some("stash") => !matches!(args.next(), Some("list" | "show")),
                Some(action) => matches!(
                    action,
                    "add"
                        | "am"
                        | "apply"
                        | "checkout"
                        | "cherry-pick"
                        | "clean"
                        | "commit"
                        | "merge"
                        | "mv"
                        | "pull"
                        | "push"
                        | "rebase"
                        | "reset"
                        | "restore"
                        | "revert"
                        | "rm"
                        | "switch"
                ),
                None => false,
            }
        }
        "apt" | "apt-get" | "dnf" | "yum" | "zypper" | "brew" | "apk" | "snap" | "flatpak"
        | "npm" | "pnpm" | "yarn" | "pip" | "pip3" | "cargo" => any(&[
            "install",
            "add",
            "del",
            "remove",
            "uninstall",
            "purge",
            "upgrade",
            "autoremove",
            "publish",
        ]),
        "pacman" => args.first().is_some_and(|a| {
            a.starts_with("-R") || a.starts_with("-S") && !a.contains(['s', 'i', 'l', 'g'])
        }),
        "systemctl" | "service" => any(&[
            "start", "stop", "restart", "reload", "enable", "disable", "mask", "unmask", "kill",
            "reboot", "poweroff",
        ]),
        "docker" | "podman" => any(&[
            "rm", "rmi", "stop", "kill", "restart", "start", "run", "prune", "down", "up", "push",
        ]),
        shell if SHELLS.contains(&shell) => args.windows(2).any(|pair| {
            pair[0] == "-c"
                && plain_commands(&pair[1])
                    .iter()
                    .any(|(words, written)| changes_something(words, written))
        }),
        _ => false,
    }
}

/// True when the request only asks to look at something.
fn only_asks_to_look(request: &str) -> bool {
    let text = crate::intent::plain(request);
    let words: Vec<_> = text.split(' ').collect();
    let looks = match words[0] {
        "how" => matches!(
            words.get(1),
            Some(&("many" | "much" | "big" | "large" | "long"))
        ),
        first => matches!(
            first,
            "show"
                | "print"
                | "emit"
                | "read"
                | "count"
                | "report"
                | "display"
                | "find"
                | "list"
                | "sort"
                | "filter"
                | "collapse"
                | "reverse"
                | "compare"
                | "search"
                | "view"
                | "see"
                | "tell"
                | "describe"
                | "what"
                | "what's"
                | "which"
                | "who"
                | "who's"
                | "where"
                | "is"
                | "are"
                | "does"
        ),
    };
    // "find the logs and delete them", "show the names in a file called names.txt"
    let then_changes = words.windows(2).any(|pair| {
        matches!(pair[0], "and" | "then" | "to" | "&")
            && matches!(
                pair[1],
                "add"
                    | "append"
                    | "change"
                    | "clean"
                    | "commit"
                    | "compress"
                    | "convert"
                    | "copy"
                    | "create"
                    | "delete"
                    | "edit"
                    | "export"
                    | "fix"
                    | "install"
                    | "kill"
                    | "make"
                    | "move"
                    | "overwrite"
                    | "pull"
                    | "push"
                    | "put"
                    | "remove"
                    | "rename"
                    | "replace"
                    | "restart"
                    | "save"
                    | "send"
                    | "set"
                    | "start"
                    | "stop"
                    | "store"
                    | "update"
                    | "upgrade"
                    | "write"
            )
    });
    let into_a_file = [" in place", " in-place", " into ", " to a file", " to file"]
        .iter()
        .any(|phrase| text.contains(phrase))
        || crate::constraints::requested_files(&text)
            .iter()
            .any(|file| text.contains(&format!(" to {file}")));
    looks && !then_changes && !into_a_file
}

/// True for commands like `cargo test --test basic` for "tests/basic.rs".
fn names_without_extension(request: &str, command: &str) -> bool {
    let words = tokenize(command);
    crate::constraints::requested_files(request)
        .iter()
        .all(|file| {
            Path::new(file)
                .file_stem()
                .and_then(|stem| stem.to_str())
                .is_some_and(|stem| words.iter().any(|word| word == stem))
        })
}

/// Compare what the user asked for with what the command does. The meaning of
/// a request is only a guess, so a mismatch is a Warning. The exception is a
/// request that only asks to look: a command that changes something then needs
/// a typed `yes`.
pub fn intent_issues(request: &str, command: &str) -> Vec<Issue> {
    let cwd = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
    intent_issues_at(crate::intent::classify_str(request), request, command, &cwd)
}

pub(crate) fn intent_issues_at(
    intent: crate::intent::Intent,
    request: &str,
    command: &str,
    cwd: &Path,
) -> Vec<Issue> {
    use crate::intent::Intent;
    let mismatch = |message: &str, suggestion: Option<&str>| {
        vec![Issue {
            severity: Severity::Warning,
            message: message.to_owned(),
            suggestion: suggestion.map(str::to_owned),
        }]
    };
    let commands = plain_commands(command);
    let looks_only = only_asks_to_look(request)
        || matches!(
            intent,
            Intent::Explain
                | Intent::ListDir
                | Intent::InspectProcess
                | Intent::InspectPort
                | Intent::GitLog
                | Intent::GitDiff
                | Intent::GitStatus
                | Intent::MemoryInfo
                | Intent::DiskUsage
        );
    if looks_only
        && commands
            .iter()
            .any(|(words, written)| changes_something(words, written))
    {
        return vec![Issue {
            severity: Severity::Confirm,
            message: "the request only asks to look, but this command changes something".into(),
            suggestion: None,
        }];
    }
    let project_work = matches!(
        intent,
        Intent::Build | Intent::BuildAndRun | Intent::Run | Intent::Test | Intent::Clean
    );
    if intent == Intent::NavigateDir {
        return if navigation_target(command, cwd).is_some() {
            Vec::new()
        } else {
            mismatch(
                "navigation requires a single literal cd to an existing directory",
                Some("resolve the directory from the filesystem first"),
            )
        };
    }
    if !project_work {
        let names_a_file = !matches!(intent, Intent::Explain | Intent::RepairCommand)
            && !request.to_ascii_lowercase().contains("extension")
            && !crate::constraints::preserves_files(request, command)
            && !names_without_extension(request, command);
        return if names_a_file {
            mismatch(
                "command does not address the requested literal file",
                Some("retain the requested path as one operand"),
            )
        } else {
            Vec::new()
        };
    }
    if let [(words, _)] = &commands[..] {
        let program = words.first().map(|p| program_name(p)).unwrap_or_default();
        if program == "cd" {
            return mismatch(
                "irrelevant to the request: 'cd' does not build or run anything (and a subprocess cannot change your shell's directory)",
                Some("use the detected build system instead"),
            );
        }
        if words.len() == 1
            && (SHELLS.contains(&program.as_str()) || INTERPRETERS.contains(&program.as_str()))
        {
            return mismatch(
                &format!(
                    "irrelevant to the request: '{program}' alone does not build or run anything"
                ),
                None,
            );
        }
    }
    let only = |list: &[&str], words: &[String]| {
        words
            .first()
            .is_none_or(|program| list.contains(&program_name(program).as_str()))
    };
    if commands.iter().all(|(words, _)| only(LOOKS, words)) {
        return mismatch(
            "command does not build or run anything — it does not address the request",
            Some("use the detected build system / preferred build command"),
        );
    }
    // "build AND run" requests must contain a run step, not only build steps.
    let starts_the_program = |words: &[String]| {
        let Some((program, args)) = words.split_first() else {
            return false;
        };
        let sub = args.first().map(String::as_str);
        match program_name(program).as_str() {
            "cargo" | "go" | "dotnet" | "just" => sub == Some("run"),
            "make" => {
                sub == Some("run")
                    && crate::context::fs::read_text(&cwd.join("Makefile"), 65536)
                        .is_ok_and(|text| text.lines().any(|line| line.starts_with("run:")))
            }
            "npm" | "pnpm" | "yarn" | "bun" => {
                let script = if matches!(sub, Some("run" | "run-script")) {
                    args.get(1).map(String::as_str)
                } else {
                    sub
                };
                script.is_some_and(|s| {
                    matches!(s, "start" | "dev" | "serve" | "server")
                        && crate::context::fs::read_text(&cwd.join("package.json"), 65536)
                            .ok()
                            .and_then(|text| serde_json::from_str::<serde_json::Value>(&text).ok())
                            .is_some_and(|pkg| pkg["scripts"][s].is_string())
                })
            }
            "python" | "python3" | "node" => args.first().is_some_and(|s| cwd.join(s).is_file()),
            _ => !only(LOOKS, words) && !only(BUILDERS, words),
        }
    };
    if intent == Intent::BuildAndRun && !commands.iter().any(|(words, _)| starts_the_program(words))
    {
        return mismatch(
            "request asks to build AND run, but this command only builds — it does not address the request",
            Some("append the run step, e.g. '&& ./<executable>' with a real target"),
        );
    }
    Vec::new()
}
