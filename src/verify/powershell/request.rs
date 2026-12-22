//! What the commands in a line do, for comparing them with the request.

use std::path::{Path, PathBuf};

use super::names;
use super::parser::Parsed;
use super::places::{self, Place};
use super::real::PARSER;
use super::tree::Tree;
use crate::platform;
use crate::verify::request::{is_no_file, program_changes, Facts, Step, BUILDERS, LOOKS};

/// Commands that change something outside the command.
fn command_changes(name: &str, options: &[String]) -> bool {
    let has = |start: &str| {
        options
            .iter()
            .any(|o| o.to_lowercase().starts_with(&format!("-{start}")))
    };
    match name {
        _ if names::is_harmless(name) => false,
        "set-location" | "push-location" | "pop-location" | "new-object" | "set-variable"
        | "new-variable" | "clear-variable" | "remove-variable" | "new-alias" | "set-alias"
        | "invoke-command" | "start-job" | "start-threadjob" | "invoke-expression"
        | "invoke-item" | "start-process" | "stop-transcript" => false,
        "invoke-webrequest" | "invoke-restmethod" => has("o") || has("me") || has("b"),
        "tee-object" => !has("v"),
        _ => true,
    }
}

/// Programs of Windows that install, delete or stop something.
fn windows_program_changes(program: &str, args: &[String]) -> bool {
    let any = |list: &[&str]| {
        args.iter()
            .any(|a| list.contains(&a.to_lowercase().as_str()))
    };
    match program {
        "winget" | "choco" | "scoop" => any(&[
            "install",
            "uninstall",
            "upgrade",
            "update",
            "remove",
            "import",
            "add",
        ]),
        "taskkill" | "robocopy" | "xcopy" | "shutdown" | "setx" | "msiexec" => true,
        "reg" => any(&["add", "delete", "import", "copy", "restore"]),
        "schtasks" => any(&["/create", "/delete", "/change", "/run", "/end"]),
        "sc" => any(&["create", "delete", "start", "stop", "config"]),
        "cmd" => {
            let line = args.join(" ").to_lowercase();
            line.split(|c: char| !c.is_alphanumeric()).any(|word| {
                matches!(
                    word,
                    "del" | "erase" | "rd" | "rmdir" | "move" | "copy" | "ren" | "md" | "mkdir"
                )
            })
        }
        _ => program_changes(program, args),
    }
}

/// The plain name of what a word on the command line starts.
fn plain_name(word: &str, old: bool) -> String {
    let name = word.to_lowercase();
    if let Some(command) = names::alias(&name, old) {
        return command.to_owned();
    }
    let name = name.rsplit(['\\', '/']).next().unwrap_or(&name);
    [".exe", ".cmd", ".bat", ".com", ".ps1"]
        .iter()
        .find_map(|ending| name.strip_suffix(ending))
        .unwrap_or(name)
        .to_owned()
}

fn is_old() -> bool {
    PARSER
        .version()
        .is_ok_and(|version| version.starts_with("5."))
}

/// The words of a command as far as they are known, and the files it writes.
fn step(t: &Tree, i: usize, old: bool) -> Step {
    let mut words = Vec::new();
    let mut writes = false;
    for &part in t.children(i) {
        match t.kind(part) {
            "FileRedirection" => {
                let file = t.children(part).first().map(|&k| t.text(k));
                writes |= !file.is_some_and(|file| is_no_file(&file));
            }
            "MergingRedirection" => {}
            "StringConstantExpression" => words.push(t.name(part).to_owned()),
            _ => words.push(t.text(part)),
        }
    }
    let program = words
        .first()
        .map(|word| plain_name(word, old))
        .unwrap_or_default();
    let args = words.get(1..).unwrap_or_default().to_vec();
    let is_command = names::is_command_name(&program) || names::is_known(&program);
    let changes = if is_command {
        command_changes(&program, &args)
    } else {
        windows_program_changes(&program, &args)
    };
    let looks = if is_command {
        names::is_harmless(&program) || program == "set-location"
    } else {
        program.is_empty() || LOOKS.contains(&program.as_str())
    };
    Step {
        changes: changes || writes,
        looks,
        builds: BUILDERS.contains(&program.as_str()) || program == "msbuild",
        waits_for_input: matches!(
            program.as_str(),
            "python"
                | "python3"
                | "py"
                | "node"
                | "perl"
                | "ruby"
                | "php"
                | "cmd"
                | "powershell"
                | "pwsh"
                | "bash"
                | "wsl"
        ),
        program,
        args,
    }
}

fn read<T: Default>(command: &str, look: impl FnOnce(&Tree, &Parsed) -> T) -> T {
    match PARSER.parse(command) {
        Ok(parsed) if parsed.errors.is_empty() => look(&Tree::new(&parsed, command), &parsed),
        _ => T::default(),
    }
}

/// What the commands in a line do.
pub fn facts(command: &str, cwd: &Path) -> Facts {
    let old = is_old();
    let steps = read(command, |t, parsed| {
        (0..parsed.nodes.len())
            .filter(|&i| t.kind(i) == "Command")
            .map(|i| step(t, i, old))
            .collect()
    });
    Facts {
        steps,
        words: tokenize(command),
        navigates: navigation_target(command, cwd).is_some(),
    }
}

/// Every fixed text and option in a command.
pub fn tokenize(command: &str) -> Vec<String> {
    read(command, |t, parsed| {
        (0..parsed.nodes.len())
            .filter_map(|i| match t.kind(i) {
                "StringConstantExpression" => Some(t.name(i).to_owned()),
                "ConstantExpression" | "CommandParameter" | "ExpandableStringExpression" => {
                    Some(t.text(i))
                }
                _ => None,
            })
            .collect()
    })
}

/// The words of one plain command, or `None` if PowerShell would change them.
pub fn literal_words(command: &str) -> Option<Vec<String>> {
    if command.chars().any(char::is_control) {
        return None;
    }
    read(command, |t, parsed| {
        let mut found = None;
        for i in 0..parsed.nodes.len() {
            match t.kind(i) {
                "ScriptBlock" | "NamedBlock" | "Pipeline" => {
                    if t.children(i).len() != 1 || t.detail(i) == "Background" {
                        return None;
                    }
                }
                "Command" if found.is_none() && t.detail(i) != "Dot" => found = Some(i),
                "StringConstantExpression" | "ConstantExpression" | "CommandParameter" => {}
                _ => return None,
            }
        }
        let mut words = Vec::new();
        for &part in t.children(found?) {
            words.push(match t.kind(part) {
                "StringConstantExpression" => t.name(part).to_owned(),
                _ => t.text(part),
            });
        }
        Some(words)
    })
}

/// Where a command that only changes the folder goes.
pub fn navigation_target(command: &str, cwd: &Path) -> Option<PathBuf> {
    let words = literal_words(command)?;
    let (exact, destination) = match words.as_slice() {
        [_, destination] => (false, destination),
        [_, option, destination] if option.eq_ignore_ascii_case("-LiteralPath") => {
            (true, destination)
        }
        [_, option, destination] if option.eq_ignore_ascii_case("-Path") => (false, destination),
        _ => return None,
    };
    let goes = plain_name(&words[0], is_old()) == "set-location";
    if !goes || destination.starts_with(['-', '+']) || !exact && places::has_wildcard(destination) {
        return None;
    }
    let cwd = platform::normalize(cwd);
    let home = platform::home().unwrap_or_default();
    let place = places::place(
        destination,
        Some(&cwd.to_string_lossy()),
        &home.to_string_lossy(),
    );
    let Place::File(path) = place else {
        return None;
    };
    platform::canonicalize(Path::new(&path))
        .ok()
        .filter(|path| path.is_dir())
}
