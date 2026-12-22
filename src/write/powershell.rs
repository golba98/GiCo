//! Commands for PowerShell. Every one works in Windows PowerShell 5.1 and in
//! PowerShell 7, so there is no `&&`, and files are read as UTF-8 explicitly:
//! the old version would take them for the code page of the country.

use super::Action;
use crate::context::env;
use crate::platform;
use crate::query::{MatchOutput, Query, Search, Transform, Write};

/// PowerShell takes curved quotes for straight ones, also inside quotes.
const QUOTES: &[char] = &['\'', '\u{2018}', '\u{2019}', '\u{201a}', '\u{201b}'];

fn in_quotes(text: &str) -> String {
    let mut out = String::from("'");
    for c in text.chars() {
        out.push(c);
        if QUOTES.contains(&c) {
            out.push(c);
        }
    }
    out.push('\'');
    out
}

fn is_plain(text: &str) -> bool {
    let mut chars = text.chars();
    // `%` alone is a command, and a dot in front can mean "run this file here".
    chars
        .next()
        .is_some_and(|c| c.is_ascii_alphanumeric() || "-_./\\".contains(c))
        && chars.all(|c| c.is_ascii_alphanumeric() || "-_./\\:+=%".contains(c))
        && text != "."
}

/// One argument for a command of PowerShell. Without quotes, a dash starts an
/// option, and `1kb` is a number.
pub fn quote(text: &str) -> String {
    if is_plain(text) && !text.starts_with(|c: char| c == '-' || c.is_ascii_digit()) {
        text.to_owned()
    } else {
        in_quotes(text)
    }
}

/// An argument for another program. The old version does not mark quotes
/// inside it, and leaves out an empty one.
fn argument(text: &str, old: bool) -> String {
    // The old version puts a text with spaces in quotes as it is, and `\` in front
    // of the last quote would protect it.
    let ends = old && text.ends_with('\\') && text.contains(char::is_whitespace);
    if !old || !text.is_empty() && !text.contains('"') && !ends {
        // PowerShell would take `-Dx=1.2` apart at the dot.
        let whole = is_plain(text) && !(text.starts_with('-') && text.contains(['.', ':', '%']));
        return if whole || text == "." {
            text.to_owned()
        } else {
            in_quotes(text)
        };
    }
    if text.is_empty() {
        return "'\"\"'".into();
    }
    let mut out = String::new();
    let mut backslashes = 0;
    for c in text.chars() {
        if c == '"' {
            // Backslashes before a quote count twice.
            out.push_str(&"\\".repeat(backslashes + 1));
        }
        backslashes = if c == '\\' { backslashes + 1 } else { 0 };
        out.push(c);
    }
    if ends {
        out.push_str(&"\\".repeat(backslashes));
    }
    in_quotes(&out)
}

/// Windows PowerShell 5.1.
fn is_old() -> bool {
    platform::shell_path()
        .file_stem()
        .is_some_and(|name| name.eq_ignore_ascii_case("powershell"))
}

/// A program with its arguments.
pub fn program(argv: &[String]) -> String {
    program_for(argv, is_old())
}

pub fn program_for(argv: &[String], old: bool) -> String {
    let Some((name, arguments)) = argv.split_first() else {
        return String::new();
    };
    let name = match name.strip_prefix("./") {
        Some(own) => own_program(own),
        // The old version may not run `npm.ps1`, which PowerShell would choose.
        None if old
            && matches!(name.as_str(), "npm" | "npx" | "pnpm" | "yarn")
            && crate::context::env::on_path(&format!("{name}.cmd")) =>
        {
            format!("{name}.cmd")
        }
        None => call(name),
    };
    std::iter::once(name)
        .chain(arguments.iter().map(|text| argument(text, old)))
        .collect::<Vec<_>>()
        .join(" ")
}

/// A name in quotes is only a text without `&`.
fn call(name: &str) -> String {
    if is_plain(name) {
        name.to_owned()
    } else {
        format!("& {}", in_quotes(name))
    }
}

/// A program in the project, by its path from the project's folder.
pub fn own_program(path: &str) -> String {
    let path = path.replace('/', "\\");
    let path = path.strip_prefix(".\\").unwrap_or(&path);
    call(&format!(".\\{path}"))
}

/// Each step runs only if the one before succeeded.
pub fn steps(steps: &[String]) -> String {
    match steps {
        [] => String::new(),
        [last] => last.clone(),
        [first, rest @ ..] => format!("{first}; if ($?) {{ {} }}", self::steps(rest)),
    }
}

/// What people call a program, and its name for `winget`, which finds several
/// for these names or none.
const WINGET: &[(&str, &str)] = &[
    ("7zip", "7zip.7zip"),
    ("bat", "sharkdp.bat"),
    ("cmake", "Kitware.CMake"),
    ("docker", "Docker.DockerDesktop"),
    ("fd", "sharkdp.fd"),
    ("ffmpeg", "Gyan.FFmpeg"),
    ("firefox", "Mozilla.Firefox"),
    ("fzf", "junegunn.fzf"),
    ("gh", "GitHub.cli"),
    ("git", "Git.Git"),
    ("go", "GoLang.Go"),
    ("jq", "jqlang.jq"),
    ("neovim", "Neovim.Neovim"),
    ("node", "OpenJS.NodeJS"),
    ("npm", "OpenJS.NodeJS"),
    ("nodejs", "OpenJS.NodeJS"),
    ("powershell", "Microsoft.PowerShell"),
    ("python", "Python.Python.3.14"),
    ("ripgrep", "BurntSushi.ripgrep.MSVC"),
    ("rust", "Rustlang.Rustup"),
    ("rustup", "Rustlang.Rustup"),
    ("vim", "vim.vim"),
    ("vlc", "VideoLAN.VLC"),
    ("vscode", "Microsoft.VisualStudioCode"),
];

/// The command that installs `packages` with this package manager.
pub fn install(manager: &str, packages: &str) -> String {
    if manager != "winget" {
        return format!("{manager} install {packages}");
    }
    let mut ids: Vec<&str> = Vec::new();
    for name in packages.split(' ') {
        let known = WINGET.iter().find(|(n, _)| n.eq_ignore_ascii_case(name));
        let id = known.map_or(name, |(_, id)| id);
        if !ids.contains(&id) {
            ids.push(id);
        }
    }
    format!("winget install {}", ids.join(" "))
}

pub fn action(action: &Action) -> Option<Result<String, String>> {
    Some(Ok(match action {
        Action::ListFolder => "Get-ChildItem -Force".into(),
        Action::FindFiles(patterns) => {
            let names: Vec<String> = patterns.iter().map(|p| in_quotes(p)).collect();
            format!(
                "Get-ChildItem -Recurse -File -Include {} | Where-Object FullName -notmatch '\\\\(node_modules|\\.git)\\\\' | ForEach-Object FullName",
                names.join(", ")
            )
        }
        Action::LargestFiles { limit, logs } => {
            let filter = if *logs { " -Filter *.log" } else { "" };
            format!("Get-ChildItem -Recurse -File{filter} | Sort-Object Length -Descending | Select-Object -First {limit} Length, FullName | Format-Table -AutoSize -Wrap")
        }
        Action::Port(port) => format!("Get-NetTCPConnection -LocalPort {port} | Select-Object LocalAddress, LocalPort, State, OwningProcess, @{{ n = 'Program'; e = {{ (Get-Process -Id $_.OwningProcess).ProcessName }} }}"),
        Action::CountProcesses => "(Get-Process).Count".into(),
        Action::TopProcesses => {
            "Get-Process | Sort-Object CPU -Descending | Select-Object -First 15".into()
        }
        Action::Install(packages) => {
            match ["winget", "scoop", "choco"].iter().find(|m| env::on_path(m)) {
                Some(manager) => install(manager, packages),
                None => {
                    return Some(Err(format!(
                        "no supported package manager found for '{packages}'"
                    )))
                }
            }
        }
        Action::DiskUsage => "Get-PSDrive -PSProvider FileSystem".into(),
        Action::Memory => "Get-CimInstance Win32_OperatingSystem | Select-Object @{ n = 'Free GB'; e = { [math]::Round($_.FreePhysicalMemory / 1MB, 1) } }, @{ n = 'Total GB'; e = { [math]::Round($_.TotalVisibleMemorySize / 1MB, 1) } }".into(),
        Action::GoTo(path) => {
            if path.contains(['[', ']', '*', '?', '`']) {
                format!("Set-Location -LiteralPath {}", quote(path))
            } else {
                format!("cd {}", quote(path))
            }
        }
        Action::CompilePython => format!("{} -m compileall -q .", super::python()),
        Action::TestPython => format!("{} -m pytest", super::python()),
        Action::CleanPython => {
            "Get-ChildItem -Recurse -Directory -Filter __pycache__ | Remove-Item -Recurse -Force"
                .into()
        }
        Action::CompileCpp { compiler, nested } => {
            let deep = if *nested { " -Recurse" } else { "" };
            format!("{compiler} (Get-ChildItem{deep} -Filter *.cpp).FullName -o output.exe")
        }
    }))
}

/// A path that `-LiteralPath` takes. A name that starts with `-` would be an
/// option.
fn path(text: &str) -> String {
    if text.starts_with('-') {
        quote(&format!(".\\{text}"))
    } else {
        quote(text)
    }
}

fn read(file: &str) -> String {
    format!("Get-Content -LiteralPath {} -Encoding UTF8", path(file))
}

/// The option that keeps letters other than English ones.
fn encoding(text: &str) -> &'static str {
    if text.is_ascii() {
        ""
    } else {
        " -Encoding UTF8"
    }
}

/// The number behind `-Index`, or in brackets.
fn column(index: usize, separator: char) -> String {
    let separator = match separator {
        '\t' => "\"`t\"".to_owned(),
        other => in_quotes(&other.to_string()),
    };
    format!("$_.Split({separator})[{}]", index - 1)
}

/// The first or last bytes of an array, as text.
fn part(bytes: &str, encoding: &str, end: bool, amount: usize) -> String {
    let count = format!("[Math]::Min({amount}, $b.Length)");
    let from = if end {
        format!("$b.Length - {count}")
    } else {
        "0".into()
    };
    format!("$b = {bytes}; [Text.Encoding]::{encoding}.GetString($b, {from}, {count})")
}

pub(crate) fn query(query: &Query) -> Result<String, String> {
    Ok(match query {
        Query::UpgradePackages => platform::upgrade_packages()
            .map(str::to_owned)
            .ok_or("Which package manager should handle the upgrade?")?,
        Query::Journal {
            severity,
            limit,
            unit,
        } => {
            let levels = if severity == "err" { "1, 2" } else { "1, 2, 3" };
            let source = unit
                .as_ref()
                .map_or(String::new(), |u| format!("; ProviderName = {}", in_quotes(u)));
            format!("Get-WinEvent -FilterHashtable @{{ LogName = 'System', 'Application'; Level = {levels}{source} }} -MaxEvents {limit} | Format-Table TimeCreated, ProviderName, Message -Wrap")
        }
        Query::Architecture => {
            "[Runtime.InteropServices.RuntimeInformation]::OSArchitecture".into()
        }
        Query::DirectoryName => "Split-Path -Leaf $PWD".into(),
        Query::DiskSpace => "Get-PSDrive -PSProvider FileSystem".into(),
        Query::Ranked {
            scope,
            limit,
            largest,
        } => format!(
            "Get-ChildItem -LiteralPath {} -Recurse -File -Force | Sort-Object Length{} | Select-Object -First {limit} Length, FullName | Format-Table -AutoSize -Wrap",
            path(scope),
            if *largest { " -Descending" } else { "" }
        ),
        Query::AggregateLines(pattern) => format!(
            "(Get-ChildItem -Recurse -File -Filter {} | Get-Content | Measure-Object).Count",
            in_quotes(pattern)
        ),
        Query::TreeSize => "'{0:N1} MB' -f ((Get-ChildItem -Recurse -File -Force | Measure-Object Length -Sum).Sum / 1MB)".into(),
        Query::Launch { input, python } => {
            if *python {
                format!("{} {}", super::python(), path(input))
            } else if input.contains(':') || input.starts_with(['\\', '/']) {
                call(input)
            } else {
                own_program(input)
            }
        }
        Query::Write {
            inputs,
            destination,
            method,
        } => {
            let out = path(destination);
            match method {
                Write::Text(value) => format!(
                    "Set-Content -LiteralPath {out} -Value {}{}",
                    in_quotes(value),
                    encoding(value)
                ),
                Write::Append(value) => format!(
                    "Add-Content -LiteralPath {out} -Value {}{}",
                    in_quotes(value),
                    encoding(value)
                ),
                Write::Empty => format!("New-Item -ItemType File -Path {out}"),
                Write::Copy => format!(
                    "Copy-Item -LiteralPath {} -Destination {out}",
                    path(&inputs[0])
                ),
                Write::Join => format!(
                    "Get-Content -LiteralPath {}, {} -Encoding UTF8 | Set-Content -LiteralPath {out} -Encoding UTF8",
                    path(&inputs[0]),
                    path(&inputs[1])
                ),
            }
        }
        Query::Stream {
            input,
            operation,
            destination,
        } => {
            let command = stream(input, operation);
            match destination {
                None => command,
                Some(to) => {
                    let to = path(&to.path);
                    let command = if command.contains("; ") {
                        format!("& {{ {command} }}")
                    } else {
                        command
                    };
                    format!("{command} | Set-Content -LiteralPath {to} -Encoding UTF8")
                }
            }
        }
        Query::Search {
            scope,
            shallow,
            predicate,
            exclude,
        } => {
            let recurse = if *shallow { "" } else { " -Recurse" };
            let list = format!("Get-ChildItem -LiteralPath {}{recurse} -Force", path(scope));
            let mut command = match predicate {
                Search::Content(pattern, regex) => {
                    return Ok(format!(
                        "{list} -File | {}",
                        matches(None, pattern, *regex, false, &MatchOutput::Files)
                    ))
                }
                Search::Link => format!("{list} -Attributes ReparsePoint"),
                Search::Empty => format!("{list} -File | Where-Object Length -eq 0"),
                Search::Name(name) => format!("{list} -File -Filter {}", in_quotes(name)),
                Search::Larger(size) => format!("{list} -File | Where-Object Length -gt {size}"),
            };
            if let Some(skip) = exclude {
                command.push_str(&format!(" | Where-Object Name -notlike {}", in_quotes(skip)));
            }
            command.push_str(" | ForEach-Object FullName");
            command
        }
    })
}

fn stream(input: &str, operation: &Transform) -> String {
    let f = path(input);
    let lines = read(input);
    match operation {
        Transform::Contents => lines,
        Transform::AdjacentUnique => format!("{lines} | Get-Unique"),
        // The versions differ in whether they take a list apart.
        Transform::JsonIndex(index) => {
            format!("$json = {lines} -Raw | ConvertFrom-Json; @($json)[{index}]")
        }
        Transform::JsonKey(key) => {
            format!("({lines} -Raw | ConvertFrom-Json).{}", in_quotes(key))
        }
        Transform::Extension => format!("(Split-Path -Leaf {f}).Split('.')[-1]"),
        // Characters are code points, not halves of them.
        Transform::Count("-m") => {
            format!("[Text.Encoding]::UTF32.GetByteCount([string]({lines} -Raw)) / 4")
        }
        Transform::Count("-c") => format!("(Get-Item -LiteralPath {f}).Length"),
        Transform::Count("-w") => format!("({lines} | Measure-Object -Word).Words"),
        Transform::Count(_) => format!("({lines} | Measure-Object).Count"),
        Transform::DistinctCount => {
            format!("({lines} | Sort-Object -Unique -CaseSensitive | Measure-Object).Count")
        }
        Transform::Slice { end, amount, unit } => {
            if unit.starts_with("character") {
                let bytes = format!("[Text.Encoding]::UTF32.GetBytes([string]({lines} -Raw))");
                part(&bytes, "UTF32", *end, amount * 4)
            } else if unit.starts_with("byte") {
                let bytes = format!("[IO.File]::ReadAllBytes((Convert-Path -LiteralPath {f}))");
                part(&bytes, "UTF8", *end, *amount)
            } else {
                let option = if *end { "-Tail" } else { "-TotalCount" };
                format!("{lines} {option} {amount}")
            }
        }
        Transform::Line(n) => format!("{lines} | Select-Object -Index {}", n - 1),
        Transform::Field { index, separator } => format!(
            "{lines} | ForEach-Object {{ {} }}",
            column(*index, *separator)
        ),
        Transform::Extreme { highest } => format!(
            "{lines} | Sort-Object {{ $_ -as [double] }}{} | Select-Object -First 1",
            if *highest { " -Descending" } else { "" }
        ),
        Transform::Sort {
            numeric,
            reverse,
            unique,
        } => format!(
            "{lines} | Sort-Object{}{}{}",
            if *numeric {
                " { $_ -as [double] }"
            } else {
                " -CaseSensitive"
            },
            if *reverse { " -Descending" } else { "" },
            if *unique { " -Unique" } else { "" }
        ),
        Transform::SortField {
            index,
            separator,
            numeric,
            reverse,
        } => format!(
            "{lines} | Sort-Object {{ {}{} }}{}",
            column(*index, *separator),
            if *numeric { " -as [double]" } else { "" },
            if *reverse { " -Descending" } else { "" }
        ),
        Transform::Nonempty => format!("{lines} | Where-Object {{ $_ -ne '' }}"),
        Transform::Match {
            pattern,
            regex,
            exclude,
            output,
        } => matches(Some(input), pattern, *regex, *exclude, output),
    }
}

/// Lines that contain a text. Without a file they come from the pipeline.
fn matches(
    file: Option<&str>,
    pattern: &str,
    regex: bool,
    exclude: bool,
    output: &MatchOutput,
) -> String {
    let file = file.map_or(String::new(), |file| {
        format!(" -LiteralPath {}", path(file))
    });
    let simple = if regex { "" } else { " -SimpleMatch" };
    let not = if exclude { " -NotMatch" } else { "" };
    let find = format!(
        "Select-String{file} -Pattern {}{simple}{not} -CaseSensitive -Encoding UTF8",
        in_quotes(pattern)
    );
    match output {
        MatchOutput::Files => format!("{find} -List | ForEach-Object Path"),
        MatchOutput::Numbers => format!("{find} | ForEach-Object LineNumber"),
        MatchOutput::Count => format!("({find} | Measure-Object).Count"),
        MatchOutput::Lines => format!("{find} | ForEach-Object Line"),
    }
}
