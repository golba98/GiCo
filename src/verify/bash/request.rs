//! What the commands in a line do, for comparing them with the request.

use std::path::Path;

use super::lexer::{navigation_target, tokenize, Word};
use super::parser::{parse, simple_commands};
use super::programs::{program_name, unwrap, INTERPRETERS, SHELLS};
use crate::verify::request::{is_no_file, program_changes, Facts, Step, BUILDERS, LOOKS};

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

/// True when this command is known to write, delete, install or stop something.
fn changes_something(words: &[String], written: &[String]) -> bool {
    if !written.iter().all(|file| is_no_file(file)) {
        return true;
    }
    let Some((program, args)) = words.split_first() else {
        return false;
    };
    let program = program_name(program);
    if SHELLS.contains(&program.as_str()) {
        return args.windows(2).any(|pair| {
            pair[0] == "-c"
                && plain_commands(&pair[1])
                    .iter()
                    .any(|(words, written)| changes_something(words, written))
        });
    }
    program_changes(&program, args)
}

/// What the commands in a line do.
pub(crate) fn facts(command: &str, cwd: &Path) -> Facts {
    let steps = plain_commands(command)
        .iter()
        .map(|(words, written)| {
            let program = words.first().map(|p| program_name(p)).unwrap_or_default();
            let is = |list: &[&str]| words.is_empty() || list.contains(&program.as_str());
            Step {
                changes: changes_something(words, written),
                looks: is(LOOKS),
                builds: is(BUILDERS),
                waits_for_input: SHELLS.contains(&program.as_str())
                    || INTERPRETERS.contains(&program.as_str()),
                args: words.get(1..).unwrap_or_default().to_vec(),
                program,
            }
        })
        .collect();
    Facts {
        steps,
        words: tokenize(command),
        navigates: navigation_target(command, cwd).is_some(),
    }
}
