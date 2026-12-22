//! Commands for Bash, Zsh and other POSIX shells.

use std::path::Path;

use super::Action;
use crate::context::env;
use crate::context::fs::shell_quote;
use crate::platform::{System, SYSTEM};
use crate::query::{MatchOutput, Query, Search, Transform, Write};

/// Size and name of each file that `find` finds. The full path, because the
/// `stat` of GNU, which may come first on `PATH`, has other options.
const SIZES_ON_MACOS: &str = "-exec /usr/bin/stat -f '%z %N' {} +";

/// A program with its arguments.
pub fn program(argv: &[String]) -> String {
    argv.iter()
        .map(|a| shell_quote(a))
        .collect::<Vec<_>>()
        .join(" ")
}

/// Each step runs only if the one before succeeded.
pub fn steps(steps: &[String]) -> String {
    steps.join(" && ")
}

/// A program in the project, by its path from the project's folder.
pub fn own_program(path: &str) -> String {
    shell_quote(&format!("./{path}"))
}

pub fn action(action: &Action) -> Option<Result<String, String>> {
    Some(Ok(match action {
        Action::ListFolder => "ls -la".into(),
        Action::FindFiles(patterns) => {
            let names = patterns
                .iter()
                .map(|pattern| format!("-name '{pattern}'"))
                .collect::<Vec<_>>();
            let names = match &names[..] {
                [name] => name.clone(),
                several => format!("\\( {} \\)", several.join(" -o ")),
            };
            format!("find . -type f {names} -not -path '*/node_modules/*' -not -path '*/.git/*'")
        }
        Action::LargestFiles { limit, logs } => {
            let filter = if *logs { " -name '*.log'" } else { "" };
            format!(
                "find . -type f{filter} {} | sort -rn | head -n {limit}",
                match SYSTEM {
                    System::MacOs => SIZES_ON_MACOS,
                    _ => "-printf '%s %p\\n'",
                }
            )
        }
        Action::Port(port) => {
            if SYSTEM == System::MacOs {
                format!("lsof -nP -iTCP:{port} -sTCP:LISTEN")
            } else if env::on_path("ss") {
                format!("ss -lntup 'sport = :{port}'")
            } else if env::on_path("lsof") {
                format!("lsof -i :{port}")
            } else {
                return None;
            }
        }
        Action::CountProcesses | Action::TopProcesses if !env::on_path("ps") => return None,
        Action::CountProcesses => "ps -e -o pid= | wc -l".into(),
        Action::TopProcesses => match SYSTEM {
            System::MacOs => "ps aux -r | head -15",
            _ => "ps aux --sort=-%cpu | head -15",
        }
        .into(),
        Action::Install(packages) => {
            // Prefer the distribution's native package manager.
            let managers: &[&str] = match SYSTEM {
                System::MacOs => &["brew"],
                _ => &["dnf", "apt", "pacman", "zypper", "brew", "apk"],
            };
            match managers.iter().find(|manager| env::on_path(manager)) {
                Some(manager) => install(manager, packages),
                None => {
                    return Some(Err(format!(
                        "no supported package manager found for '{packages}'"
                    )))
                }
            }
        }
        Action::DiskUsage if env::on_path("df") => "df -h".into(),
        Action::Memory if SYSTEM == System::MacOs => "memory_pressure -Q".into(),
        Action::Memory if env::on_path("free") => "free -h".into(),
        Action::DiskUsage | Action::Memory => return None,
        Action::GoTo(path) => format!("cd {}", shell_quote(path)),
        Action::CompilePython => "python3 -m compileall -q .".into(),
        Action::TestPython => "python3 -m pytest".into(),
        Action::CleanPython => "find . -name '__pycache__' -type d -prune -exec rm -rf {} +".into(),
        Action::CompileCpp { compiler, nested } => {
            if *nested {
                format!("{compiler} $(find . -name '*.cpp' -not -path './build*/*' -not -path './.*') -o output")
            } else {
                format!("{compiler} *.cpp -o output")
            }
        }
    }))
}

/// The command that installs `packages` with this package manager.
pub fn install(manager: &str, packages: &str) -> String {
    match manager {
        "brew" => format!("brew install {packages}"),
        "pacman" => format!("sudo pacman -S {packages}"),
        "apk" => format!("sudo apk add {packages}"),
        _ => format!("sudo {manager} install {packages}"),
    }
}

pub fn query(query: &Query) -> Result<String, String> {
    let path = |s: &str| {
        shell_quote(&if s.starts_with('-') {
            format!("./{s}")
        } else {
            s.to_owned()
        })
    };
    match query {
        Query::UpgradePackages => crate::platform::upgrade_packages()
            .map(str::to_owned)
            .ok_or_else(|| "Which system package manager should handle the upgrade?".into()),
        Query::Journal {
            severity,
            limit,
            unit,
        } => {
            if SYSTEM == System::MacOs {
                if severity != "err" {
                    return Err(
                        "macOS does not mark messages as warnings. Ask for errors instead.".into(),
                    );
                }
                let process = unit
                    .as_ref()
                    .map_or(String::new(), |unit| format!(" AND process == \"{unit}\""));
                // With its folder, because `log` is a command of Zsh. All
                // messages of a day would take minutes.
                return Ok(format!(
                        "/usr/bin/log show --last 1h --style compact --predicate '(messageType == error OR messageType == fault){process}' | tail -n {limit}"
                    ));
            }
            let mut command = format!("journalctl --no-pager -p {severity} -n {limit}");
            if let Some(u) = unit {
                command.push_str(&format!(" -u {}", shell_quote(u)));
            }
            Ok(command)
        }
        Query::Architecture => Ok("uname -m".into()),
        Query::DirectoryName => Ok("basename -- \"$PWD\"".into()),
        Query::DiskSpace => Ok("df -h .".into()),
        Query::Ranked {
            scope,
            limit,
            largest,
        } => {
            if SYSTEM == System::MacOs {
                return Ok(format!(
                    "find {} -type f {} | sort {} | head -n {limit}",
                    path(scope),
                    SIZES_ON_MACOS,
                    if *largest { "-nr" } else { "-n" }
                ));
            }
            Ok(format!("find {} -type f -printf '%s %p\\0' | sort -z {} | head -z -n {limit} | tr '\\0' '\\n'",path(scope),if *largest{"-nr"}else{"-n"}))
        }
        Query::AggregateLines(p) => Ok(format!(
            "find . -type f -name {} -exec cat -- '{{}}' + | wc -l",
            shell_quote(p)
        )),
        Query::TreeSize => Ok("du -sh .".into()),
        Query::Launch { input, python } => {
            if *python {
                return Ok(format!("python3 -- {}", path(input)));
            }
            Ok(
                if Path::new(input).is_absolute() || input.starts_with("./") {
                    path(input)
                } else {
                    path(&format!("./{input}"))
                },
            )
        }
        Query::Write {
            inputs,
            destination,
            method,
        } => {
            let out = path(destination);
            Ok(match method {
                Write::Text(value) => format!("printf '%s\\n' {} > {out}", shell_quote(value)),
                Write::Empty => format!("touch -- {out}"),
                Write::Copy => format!("cp -- {} {out}", path(&inputs[0])),
                Write::Join => {
                    format!("cat -- {} {} > {out}", path(&inputs[0]), path(&inputs[1]))
                }
                Write::Append(value) => {
                    format!("printf '%s\\n' {} >> {out}", shell_quote(value))
                }
            })
        }
        Query::Stream {
            input,
            operation,
            destination,
        } => {
            let f = path(input);
            let mut cmd = match operation {
                Transform::AdjacentUnique => format!("uniq -- {f}"),
                Transform::JsonIndex(index) => format!("jq -r '.[{index}]' -- {f}"),
                Transform::Contents => format!("cat -- {f}"),
                Transform::Extension => format!("basename -- {f} | awk -F . '{{print $NF}}'"),
                Transform::JsonKey(key) => {
                    format!("jq -r --arg key {} '.[$key]' -- {f}", shell_quote(key))
                }
                // Characters denote Unicode code points even in a C-locale shell.
                Transform::Count("-m") => format!("LC_ALL=C.UTF-8 wc -m < {f}"),
                Transform::Count(flag) => format!("wc {flag} < {f}"),
                Transform::DistinctCount => format!("sort -u -- {f} | wc -l"),
                Transform::Slice { end, amount, unit } => {
                    if unit.starts_with("character") {
                        // POSIX cut works on each line. Keep character selection on
                        // the full stream so UTF-8 and embedded newlines are counted.
                        let script = if *end {
                            format!("import sys, collections; sys.stdout.write(\"\".join(collections.deque(iter(lambda: sys.stdin.read(1), \"\"), maxlen={amount})))")
                        } else {
                            format!("import sys; sys.stdout.write(sys.stdin.read({amount}))")
                        };
                        format!("python3 -c {} < {f}", shell_quote(&script))
                    } else {
                        format!(
                            "{} {} {amount} -- {f}",
                            if *end { "tail" } else { "head" },
                            if unit.starts_with("byte") { "-c" } else { "-n" }
                        )
                    }
                }
                // `sed` of macOS takes `--` for a file. A name never starts with a dash.
                Transform::Line(n) if SYSTEM == System::MacOs => format!("sed -n '{n}p' {f}"),
                Transform::Line(n) => format!("sed -n '{n}p' -- {f}"),
                Transform::Field { index, separator } => {
                    if *separator == '\t' {
                        format!("cut -f {index} -- {f}")
                    } else {
                        format!(
                            "cut -d {} -f {index} -- {f}",
                            shell_quote(&separator.to_string())
                        )
                    }
                }
                Transform::Extreme { highest } => format!(
                    "sort {} -- {f} | head -n 1",
                    if *highest { "-nr" } else { "-n" }
                ),
                Transform::Sort {
                    numeric,
                    reverse,
                    unique,
                } => {
                    let flags = format!(
                        "{}{}{}",
                        if *numeric { " -n" } else { "" },
                        if *reverse { " -r" } else { "" },
                        if *unique { " -u" } else { "" }
                    );
                    format!("sort{flags} -- {f}")
                }
                Transform::SortField {
                    index,
                    separator,
                    numeric,
                    reverse,
                } => {
                    let key = format!(
                        "{index},{index}{}{}",
                        if *numeric { "n" } else { "" },
                        if *reverse { "r" } else { "" }
                    );
                    if *separator == '\t' {
                        format!("python3 -c 'import os,sys; os.execvp(\"sort\", [\"sort\", \"-t\", \"\\t\", \"-k\", *sys.argv[1:]])' {key} -- {f}")
                    } else {
                        format!(
                            "sort -t {} -k {key} -- {f}",
                            shell_quote(&separator.to_string())
                        )
                    }
                }
                Transform::Nonempty => format!("grep -v -e '^$' -- {f}"),
                Transform::Match {
                    pattern,
                    regex,
                    exclude,
                    output,
                } => match_command(&f, pattern, *regex, *exclude, output),
            };
            if let Some(dest) = destination {
                cmd.push_str(&format!(" > {}", path(&dest.path)));
            }
            Ok(cmd)
        }
        Query::Search {
            scope,
            shallow,
            predicate,
            exclude,
        } => {
            if let Search::Content(p, regex) = predicate {
                return Ok(match_command(
                    &path(scope),
                    p,
                    *regex,
                    false,
                    &MatchOutput::Files,
                ));
            }
            let mut cmd = format!("find {}", path(scope));
            if *shallow {
                cmd.push_str(" -maxdepth 1");
            }
            cmd.push_str(&match predicate {
                Search::Link => " -type l".into(),
                Search::Empty => " -type f -empty".into(),
                Search::Name(p) => format!(" -type f -name {}", shell_quote(p)),
                Search::Larger(n) => format!(" -type f -size +{n}c"),
                Search::Content(..) => unreachable!(),
            });
            if let Some(skip) = exclude {
                cmd.push_str(&format!(" ! -name {}", shell_quote(skip)));
            }
            Ok(cmd)
        }
    }
}
fn match_command(
    file: &str,
    pattern: &str,
    regex: bool,
    exclude: bool,
    output: &MatchOutput,
) -> String {
    let mode = if regex { "-E" } else { "-F" };
    let negative = if exclude { " -v" } else { "" };
    let flag = match output {
        MatchOutput::Files => " -rl",
        MatchOutput::Numbers => " -n",
        MatchOutput::Count => " -c",
        MatchOutput::Lines => "",
    };
    let suffix = if *output == MatchOutput::Numbers {
        " | cut -d : -f 1"
    } else {
        ""
    };
    format!(
        "grep {mode}{negative}{flag} -e {} -- {file}{suffix}",
        shell_quote(pattern)
    )
}
