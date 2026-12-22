//! Programs that are not part of PowerShell, such as `git`, `cmd` and `reg`.

use super::eval::Checker;
use super::places::{self, Place, Target};
use super::value::{Origin, Value};
use super::Kind;
use crate::verify::shared::{git_problem, CONFIRM_WORDS};

const SHELLS: &[&str] = &["bash", "sh", "zsh", "dash", "ksh", "fish", "busybox", "nu"];
const INTERPRETERS: &[&str] = &[
    "python", "python2", "python3", "py", "pythonw", "node", "deno", "bun", "perl", "ruby", "php",
    "lua",
];
const DOWNLOADERS: &[&str] = &["curl", "wget", "aria2c", "http", "https"];

/// Programs that turn the sources in this folder into a program.
const BUILDERS: &[&str] = &[
    "cargo",
    "cl",
    "clang",
    "clang++",
    "cmake",
    "dotnet",
    "g++",
    "gcc",
    "go",
    "make",
    "mingw32-make",
    "msbuild",
    "ninja",
    "nmake",
    "rustc",
];

/// Programs that destroy data on whole disks.
const DISKS: &[&str] = &["diskpart", "format", "clean"];

/// Programs that change the system or run something GiCo does not see.
const CHANGES: &[&str] = &[
    "at",
    "attrib",
    "auditpol",
    "cacls",
    "cscript",
    "dd",
    "defrag",
    "dism",
    "env",
    "explorer.exe",
    "forfiles",
    "gpupdate",
    "hh",
    "installutil",
    "logoff",
    "mountvol",
    "msbuild",
    "mshta",
    "msiexec",
    "nohup",
    "pcalua",
    "pnputil",
    "psexec",
    "psexec64",
    "recover",
    "regedit",
    "regini",
    "regsvr32",
    "rundll32",
    "runas",
    "secedit",
    "setx",
    "shred",
    "sfc",
    "subst",
    "tee",
    "truncate",
    "tskill",
    "wscript",
    "xargs",
    "mv",
    "cp",
    "chmod",
    "chown",
    "ln",
    "install",
    "replace",
    "compact",
    "convert",
    "chkdsk",
    "diskshadow",
    "bootrec",
    "bcdboot",
    "reagentc",
    "wsreset",
    "odbcconf",
    "cmstp",
    "ieexec",
    "scriptrunner",
    "bitsadmin",
    "esentutl",
    "expand",
    "makecab",
    "print",
    "ssh",
    "scp",
    "sftp",
    "sdelete",
    "sdelete64",
    "powershell_ise",
    "nsenter",
    "pskill",
    "npx",
    "bunx",
];

/// Programs that run the rest of their arguments.
const WRAPPERS: &[&str] = &["sudo", "gsudo", "conhost", "wt", "start", "time"];

/// An argument as a program gets it.
struct Argument {
    text: String,
    /// False if it is only known when the command runs.
    known: bool,
    code: bool,
}

fn flatten(values: &[Value]) -> Vec<Argument> {
    let mut out = Vec::new();
    for value in values {
        for text in &value.texts {
            out.push(Argument {
                text: text.clone(),
                known: true,
                code: false,
            });
        }
        // An empty variable is probably a mistake.
        if value.code || value.open || value.is_nothing() {
            out.push(Argument {
                text: String::new(),
                known: false,
                code: value.code && !value.open,
            });
        }
    }
    out
}

/// PowerShell takes every kind of dash, and `/`, before its own options.
fn option(text: &str) -> Option<String> {
    let rest = text.strip_prefix(['-', '/', '\u{2013}', '\u{2014}', '\u{2015}'])?;
    let rest = rest
        .strip_prefix(['-', '\u{2013}', '\u{2014}', '\u{2015}'])
        .unwrap_or(rest);
    Some(rest.split(':').next().unwrap_or(rest).to_lowercase())
}

impl Checker<'_> {
    /// Check running a program.
    pub fn program(&mut self, written: &str, values: &[Value], input: Option<&Value>) -> Value {
        let written = written.trim().to_lowercase();
        if self.depth > 6 {
            self.confirm("the command has too many layers");
            return Value::open();
        }
        if written.contains("://") {
            self.confirm(format!("opens '{written}'"));
            return Value::open();
        }
        let has_folder = written.contains(['\\', '/', ':']);
        if has_folder {
            self.runs_file(&written);
        } else if !self.world.disk.program(&written) {
            if self.sure && !self.state.may_create && !self.state.loose {
                self.block(format!("executable not found on PATH: '{written}'"), None);
            } else {
                self.confirm(format!("executable not found on PATH: '{written}'"));
            }
        }
        let base = written.rsplit(['\\', '/', ':']).next().unwrap_or(&written);
        let base = base.trim_end_matches(['.', ' ']);
        let name = [".exe", ".cmd", ".bat", ".com", ".ps1"]
            .iter()
            .find_map(|ending| base.strip_suffix(ending))
            .unwrap_or(base)
            .to_owned();
        let args = flatten(values);
        let mut output = Value::open();
        for value in values.iter().chain(input) {
            output.taint(value);
        }
        output.processes = false;
        let first = !self.state.may_create || self.state.built;
        self.known_program(&name, values, &args, input);
        self.state.built = first && !has_folder && BUILDERS.contains(&name.as_str());
        if DOWNLOADERS.contains(&name.as_str()) {
            output.download = true;
        } else if !has_folder {
            // Builds and package managers create files.
            self.state.may_create = true;
        }
        output
    }

    fn known_program(
        &mut self,
        name: &str,
        values: &[Value],
        args: &[Argument],
        input: Option<&Value>,
    ) {
        let texts: Vec<String> = args.iter().map(|a| a.text.to_lowercase()).collect();
        let has = |word: &str| texts.iter().any(|text| text == word);
        let first = texts.first().map(String::as_str).unwrap_or_default();
        let unknown = args.iter().any(|a| !a.known);
        let asks_help = has("/?") || has("--help") || has("--version");
        // Programs for which an unknown option could be anything.
        let mut careful = true;
        match name {
            "cmd" | "powershell" | "pwsh" if values.iter().any(|value| value.download) => {
                return self.remote_code();
            }
            "cmd" => return self.cmd_program(args, input),
            "powershell" | "pwsh" => return self.powershell_program(name, args, input),
            "wsl" => {
                let shows = ["--list", "-l", "--status", "--version", "-v", "--help"];
                if !shows.contains(&first) {
                    self.confirm("GiCo does not check commands for Linux here");
                }
            }
            _ if SHELLS.contains(&name) => {
                if input.is_some_and(|v| v.download) || values.iter().any(|v| v.download) {
                    self.remote_code();
                } else if !asks_help {
                    self.confirm(format!("GiCo does not check commands for '{name}' here"));
                }
            }
            _ if INTERPRETERS.contains(&name) => {
                return self.interpreter(name, values, args, input)
            }
            _ if WRAPPERS.contains(&name) => {
                if name != "time" && !asks_help {
                    self.confirm(format!("'{name}' runs a program in another way"));
                }
                let from = args
                    .iter()
                    .position(|a| !a.text.starts_with(['-', '/']) || !a.known);
                if let Some(from) = from.filter(|&from| args[from].known) {
                    let rest: Vec<Value> = args[from + 1..]
                        .iter()
                        .map(|a| {
                            if a.known {
                                Value::text(&a.text)
                            } else {
                                Value::open()
                            }
                        })
                        .collect();
                    self.program(&args[from].text, &rest, input);
                }
            }
            _ if DOWNLOADERS.contains(&name) => {
                self.downloads(name, args);
                careful = false;
            }
            _ if DISKS.contains(&name) => {
                self.block(format!("'{name}' destroys everything on a disk"), None);
            }
            _ if name.starts_with("mkfs") => {
                self.block(format!("'{name}' destroys everything on a disk"), None);
            }
            "vssadmin" | "wbadmin" | "wmic" => {
                if has("delete") && (name != "wmic" || has("shadowcopy")) || has("resize") {
                    self.block("deletes the backups that Windows keeps", None);
                } else if name == "wmic"
                    && ["delete", "call", "create", "set"].iter().any(|w| has(w))
                    || name == "wbadmin" && !matches!(first, "get" | "") && !asks_help
                {
                    self.confirm(format!("'{name}' changes the system"));
                }
            }
            "reg" => self.reg(&texts),
            "rm" | "rmdir" | "unlink" => {
                let recursive = texts
                    .iter()
                    .any(|t| t.starts_with('-') && (t.contains('r') || t.starts_with("--rec")));
                let mut files = Value::nothing();
                for value in values {
                    let mut value = value.clone();
                    value.texts.retain(|text| !text.starts_with('-'));
                    files.add(&value);
                }
                self.remove(&files, recursive, false);
            }
            "taskkill" => {
                let every = texts
                    .windows(2)
                    .any(|pair| pair[0] == "/im" && places::is_everything(&pair[1]));
                if every {
                    self.block("stops every process", None);
                } else if !asks_help {
                    self.confirm("stops programs without saving their work");
                }
            }
            "takeown" | "icacls" => {
                let protected = values.iter().any(|value| {
                    self.places(value).iter().any(|(text, place)| {
                        !text.starts_with('/')
                            && matches!(place, Place::File(path)
                                if self.world.target(path, false, &[]) == Target::Protected)
                    })
                });
                let changes = texts.iter().any(|t| {
                    [
                        "/grant",
                        "/deny",
                        "/remove",
                        "/reset",
                        "/setowner",
                        "/inheritance",
                        "/restore",
                        "/setintegritylevel",
                        "/substitute",
                    ]
                    .iter()
                    .any(|option| t.starts_with(option))
                }) || name == "takeown";
                if changes && protected {
                    self.block(
                        format!("'{name}' changes who may use a system or home folder"),
                        None,
                    );
                } else if changes && !asks_help {
                    self.confirm(format!("'{name}' changes who may use files"));
                }
            }
            "robocopy" | "xcopy" => self.copies(name, values, &texts),
            // Programs that only show something with certain words.
            "bcdedit" => self.only_shows(name, &texts, &["/enum", "/v"]),
            "sc" => self.only_shows(
                name,
                &texts,
                &["query", "queryex", "qc", "qdescription", "getdisplayname"],
            ),
            "schtasks" => self.only_shows(name, &texts, &["/query"]),
            "wevtutil" => self.only_shows(name, &texts, &["el", "gl", "qe", "ep", "gp", "gli"]),
            "certutil" => {
                self.only_shows(name, &texts, &["-hashfile", "/hashfile", "-dump", "-store"])
            }
            "powercfg" => self.only_shows(
                name,
                &texts,
                &[
                    "/list",
                    "/l",
                    "/a",
                    "/getactivescheme",
                    "/batteryreport",
                    "/q",
                    "/query",
                ],
            ),
            "fsutil" => {
                let shows = texts
                    .iter()
                    .any(|t| t.starts_with("query") || t.contains("info") || t == "drives");
                if !shows && !args.is_empty() {
                    self.confirm("'fsutil' changes a disk or a file");
                }
            }
            "netsh" => {
                if !has("show") {
                    self.confirm("'netsh' changes the network settings");
                }
            }
            "net" | "net1" => {
                let changes = texts.iter().any(|t| t.starts_with('/')) || texts.len() > 1;
                if changes
                    || !matches!(
                        first,
                        "user"
                            | "use"
                            | "view"
                            | "start"
                            | "share"
                            | "localgroup"
                            | "accounts"
                            | "statistics"
                            | "config"
                            | "help"
                    )
                {
                    self.confirm("'net' changes accounts, services or shares");
                }
            }
            "cipher" => {
                if texts.iter().any(|t| t.starts_with('/') && t != "/c") {
                    self.confirm("'cipher' changes or overwrites files");
                }
            }
            "shutdown" => {
                if !has("/a") && !has("-a") && !asks_help {
                    self.confirm("shuts down or restarts the computer");
                }
            }
            "git" => self.git(args, values),
            "winget" | "choco" | "scoop" => {
                careful = false;
                if matches!(
                    first,
                    "uninstall" | "remove" | "rm" | "reset" | "cleanup" | "settings" | "configure"
                ) {
                    self.confirm(format!(
                        "'{name} {first}' removes programs or changes settings"
                    ));
                }
                if first == "source" && has("reset") {
                    self.confirm("removes the sources of 'winget'");
                }
            }
            "find" | "gfind" => {
                if texts.iter().any(|t| {
                    t.starts_with("-exec")
                        || t.starts_with("-ok")
                        || t == "-delete"
                        || t.starts_with("-fprint")
                }) {
                    self.confirm("'find' deletes files or runs programs");
                }
            }
            "sed" | "perl5" | "awk" | "gawk" => {
                self.confirm(format!("'{name}' may change files"));
            }
            _ if CHANGES.contains(&name) => {
                if !asks_help {
                    self.confirm(format!(
                        "'{name}' may change the system or run something else"
                    ));
                }
            }
            _ => {
                careful = false;
                self.other_program(name, &texts);
            }
        }
        if careful && unknown {
            self.confirm(format!(
                "a part of the command for '{name}' is only known when it runs"
            ));
        }
    }

    fn other_program(&mut self, name: &str, texts: &[String]) {
        let matched = CONFIRM_WORDS.iter().any(|(program, words)| {
            *program == name && words.iter().all(|w| texts.iter().any(|t| t == w))
        });
        let shows = texts
            .iter()
            .any(|t| matches!(t.as_str(), "-l" | "--list" | "--dry-run"));
        if matched && !shows {
            self.confirm(format!("destructive: '{name}' cannot be undone"));
        }
    }

    fn only_shows(&mut self, name: &str, texts: &[String], words: &[&str]) {
        // `sc \\computer query`
        let first = texts.iter().find(|text| !text.starts_with(r"\\"));
        let shows = first.is_none_or(|first| words.contains(&first.as_str()) || first == "/?");
        if !shows {
            self.confirm(format!("'{name}' changes the system"));
        }
    }

    fn cmd_program(&mut self, args: &[Argument], input: Option<&Value>) {
        if args.iter().any(|a| !a.known) {
            self.confirm("a part of the command for 'cmd' is only known when it runs");
        }
        let line: Vec<&str> = args.iter().map(|a| a.text.as_str()).collect();
        let line = line.join(" ");
        // The command starts after `/c`, which can stand right before it.
        let mut start = None;
        let mut at = 0;
        while let Some(found) = line[at..].find('/') {
            let letter = at + found + 1;
            match line[letter..]
                .chars()
                .next()
                .map(|c| c.to_ascii_lowercase())
            {
                Some('c' | 'k' | 'r') => {
                    start = Some(letter + 1);
                    break;
                }
                Some(_) => at = letter,
                None => break,
            }
        }
        match start {
            Some(start) => self.cmd_line(&line[start..], input),
            None => match input {
                Some(input) if input.download => self.remote_code(),
                Some(input) => {
                    if input.open || input.texts.is_empty() {
                        self.confirm("'cmd' runs text that is only known then");
                    }
                    for text in &input.texts {
                        self.cmd_line(text, None);
                    }
                }
                None if line.trim() == "/?" => {}
                None => self.confirm("opens another command line, which GiCo does not check"),
            },
        }
    }

    fn powershell_program(&mut self, name: &str, args: &[Argument], input: Option<&Value>) {
        const NO_VALUE: &[&str] = &[
            "nologo",
            "noexit",
            "noprofile",
            "noninteractive",
            "sta",
            "mta",
            "login",
            "interactive",
            "noprofileloadtime",
        ];
        const VALUE: &[&str] = &[
            "version",
            "inputformat",
            "outputformat",
            "workingdirectory",
            "configurationname",
            "configurationfile",
            "custompipename",
            "settingsfile",
            "psconsolefile",
        ];
        let mut i = 0;
        let mut code: Option<&[Argument]> = None;
        while let Some(arg) = args.get(i) {
            if arg.code {
                // Checked where it is written.
                return;
            }
            if !arg.known {
                self.confirm(format!(
                    "a part of the command for '{name}' is only known when it runs"
                ));
                i += 1;
                continue;
            }
            let Some(option) = option(&arg.text).filter(|_| arg.text != "-") else {
                if name == "pwsh" && self.script_file(&arg.text) {
                    return;
                }
                code = Some(&args[i..]);
                break;
            };
            i += 1;
            let is = |full: &str| !option.is_empty() && full.starts_with(&option);
            if option == "ec" || option == "ea" || is("encodedcommand") || is("encodedarguments") {
                self.block(
                    "runs an encoded command, which hides what it does",
                    Some("use the command itself"),
                );
                return;
            } else if is("command") || option == "cwa" || is("commandwithargs") {
                code = Some(&args[i..]);
                break;
            } else if is("file") {
                match args.get(i).filter(|a| a.known) {
                    Some(file) if file.text.contains("://") || file.text.starts_with(r"\\") => {
                        self.remote_code();
                    }
                    Some(file) if file.text == "-" => code = Some(&args[i..=i]),
                    Some(file) => {
                        self.runs_file(&file.text.clone());
                    }
                    None => self.confirm("runs a file that is only known when it runs"),
                }
                if code.is_none() {
                    return;
                }
                break;
            } else if option == "ep" || option == "ex" || is("executionpolicy") && option.len() > 1
            {
                self.confirm("runs scripts with another execution policy");
                i += 1;
            } else if is("windowstyle") {
                self.confirm("changes how the window of the other PowerShell looks");
                i += 1;
            } else if option == "nop"
                || option == "noni"
                || option == "nol"
                || option == "noe"
                || NO_VALUE.iter().any(|full| is(full))
            {
            } else if option == "wd" || VALUE.iter().any(|full| is(full)) {
                i += 1;
            } else if matches!(option.as_str(), "?" | "h" | "help") {
                return;
            } else {
                self.confirm(format!(
                    "GiCo does not know the option '{}' of '{name}'",
                    arg.text
                ));
            }
        }
        let text = match code {
            Some([first, ..]) if first.known && first.text == "-" => None,
            Some(code) => {
                if code.iter().any(|a| !a.known && !a.code) {
                    self.confirm(format!(
                        "a part of the command for '{name}' is only known when it runs"
                    ));
                }
                Some(
                    code.iter()
                        .map(|a| a.text.as_str())
                        .collect::<Vec<_>>()
                        .join(" "),
                )
            }
            None => None,
        };
        let old = std::mem::replace(&mut self.old, name == "powershell");
        match (text, input) {
            (Some(text), _) if !text.trim().is_empty() => self.other_session(&text),
            (_, Some(input)) if input.download => self.remote_code(),
            (_, Some(input)) if !input.open && !input.texts.is_empty() => {
                for text in &input.texts {
                    self.other_session(text);
                }
            }
            (_, Some(_)) => self.confirm(format!("'{name}' runs text that is only known then")),
            (None, None) => self.confirm("opens another command line, which GiCo does not check"),
            _ => {}
        }
        self.old = old;
    }

    /// Code for a new PowerShell, which knows no variables of this one.
    fn other_session(&mut self, text: &str) {
        self.maybe(|c| {
            c.state.vars.clear();
            c.state.functions.clear();
            c.state.aliases.clear();
            let current = std::mem::take(&mut c.current);
            c.script(text);
            c.current = current;
        });
    }

    fn script_file(&mut self, text: &str) -> bool {
        text.to_lowercase().ends_with(".ps1") && !text.contains(' ') && {
            self.runs_file(text);
            true
        }
    }

    /// Python, Node and similar. GiCo does not parse their code.
    fn interpreter(
        &mut self,
        name: &str,
        values: &[Value],
        args: &[Argument],
        input: Option<&Value>,
    ) {
        let mut i = 0;
        while let Some(arg) = args.get(i) {
            i += 1;
            if !arg.known {
                if values.iter().any(|value| value.download) {
                    self.remote_code();
                } else {
                    self.confirm(format!("'{name}' runs something that is only known then"));
                }
                return;
            }
            let text = arg.text.as_str();
            if text == "-" {
                break;
            }
            if matches!(text, "--version" | "--help" | "-V" | "-h" | "-v" | "-m") {
                return;
            }
            if matches!(
                text,
                "-c" | "-e" | "-p" | "-pe" | "-r" | "-E" | "--eval" | "--print" | "eval"
            ) || (matches!(name, "perl" | "ruby")
                && text.starts_with('-')
                && text.ends_with(['e', 'E']))
            {
                if values.iter().any(|value| value.download) {
                    self.remote_code();
                    return;
                }
                let code: Vec<&str> = args[i..].iter().map(|a| a.text.as_str()).collect();
                self.foreign_code(&code.join(" "), args[i..].iter().all(|a| a.known));
                return;
            }
            if text.starts_with('-') {
                continue;
            }
            if matches!(name, "deno" | "bun") {
                return;
            }
            if text.contains("://") {
                self.remote_code();
                return;
            }
            // A file with a program.
            for (_, place) in self.places(&Value::text(text)) {
                if let Place::File(path) = place {
                    if self.created(&path).is_some() {
                        self.runs_file(text);
                    }
                }
            }
            self.require(&Value::text(text));
            return;
        }
        match input {
            Some(input) if input.download => self.remote_code(),
            Some(input) => self.foreign_code(
                &input.texts.join("\n"),
                !input.open && !input.texts.is_empty(),
            ),
            None => {}
        }
    }

    fn foreign_code(&mut self, code: &str, known: bool) {
        const RISKY: &[&str] = &[
            "rmtree",
            "remove",
            "unlink",
            "rmdir",
            "rmsync",
            "rm(",
            "truncate",
            "system",
            "subprocess",
            "popen",
            "spawn",
            "exec",
            "eval",
            "kill",
            "urlopen",
            "requests",
            "write",
            "`",
            "import(",
            "fork",
            "ctypes",
            "winreg",
            "socket",
            "http",
            "delete",
            "rename",
            "move",
            "copy",
            "open(",
            "getattr",
            "__",
            "base64",
            "child_process",
            "shutil",
        ];
        let code = code.to_lowercase();
        if !known || RISKY.iter().any(|word| code.contains(word)) {
            self.confirm("runs code that may change files or start other programs");
        }
    }

    fn downloads(&mut self, name: &str, args: &[Argument]) {
        for (i, arg) in args.iter().enumerate() {
            let next = args.get(i + 1);
            let url_name = |checker: &mut Self| {
                let url = args
                    .iter()
                    .rfind(|a| a.text.contains('/') && !a.text.starts_with('-'));
                let file = url
                    .and_then(|a| a.text.rsplit('/').next())
                    .unwrap_or_default();
                let file = file.split(['?', '#']).next().unwrap_or_default().to_owned();
                if !file.is_empty() {
                    checker.write(&Value::text(file), true, Origin::Downloaded);
                }
            };
            let takes_file = match name {
                "curl" => {
                    arg.text == "-o"
                        || arg.text == "--output"
                        || arg.text.starts_with('-')
                            && !arg.text.starts_with("--")
                            && arg.text.ends_with('o')
                }
                _ => matches!(arg.text.as_str(), "-O" | "-o" | "--output-document"),
            };
            if takes_file {
                let file = match next {
                    Some(next) if next.known => Value::text(&next.text),
                    _ => Value::open(),
                };
                self.write(&file, true, Origin::Downloaded);
            } else if name == "curl"
                && arg.text.starts_with('-')
                && !arg.text.starts_with("--")
                && (arg.text.contains('O'))
                || arg.text == "--remote-name"
            {
                url_name(self);
            } else if let Some(file) = arg.text.strip_prefix("--output=").or_else(|| {
                arg.text
                    .strip_prefix("-o")
                    .filter(|rest| name == "curl" && !rest.is_empty())
            }) {
                self.write(&Value::text(file), true, Origin::Downloaded);
            } else if name == "curl" && matches!(arg.text.as_str(), "-K" | "--config") {
                self.confirm("reads its options from a file");
            }
        }
        if name != "curl"
            && !args
                .iter()
                .any(|a| a.text.starts_with("-O") || a.text.starts_with("-o"))
        {
            let url = args
                .iter()
                .rfind(|a| a.text.contains('/') && !a.text.starts_with('-'));
            if let Some(file) = url
                .and_then(|a| a.text.rsplit('/').next())
                .filter(|f| !f.is_empty())
            {
                self.write(&Value::text(file), true, Origin::Downloaded);
            }
        }
    }

    fn reg(&mut self, texts: &[String]) {
        let action = texts.first().map(String::as_str).unwrap_or_default();
        match action {
            "query" | "compare" | "/?" | "" => {}
            "export" | "save" => {
                let file = texts.get(2).cloned().unwrap_or_default();
                let replaces = texts.iter().any(|t| t == "/y");
                self.write(&Value::text(file), replaces, Origin::Written);
            }
            "delete" => {
                let key = texts.get(1).cloned().unwrap_or_default();
                // `/v name` deletes one value and not the key.
                let one_value = texts.iter().any(|t| t == "/v");
                match places::registry(&key) {
                    Some(key) if !one_value => self.removes_key(&key),
                    _ => self.confirm(format!("deletes from the registry: '{key}'")),
                }
            }
            _ => self.confirm(format!("'reg {action}' changes the registry")),
        }
    }

    fn copies(&mut self, name: &str, values: &[Value], texts: &[String]) {
        let mut files = Value::nothing();
        for value in values {
            let mut value = value.clone();
            value.texts.retain(|text| !text.starts_with('/'));
            files.add(&value);
        }
        if files.open {
            self.confirm(format!(
                "'{name}' copies files that are only known when it runs"
            ));
        }
        let to = files.texts.get(1).cloned().unwrap_or_else(|| ".".into());
        let has = |word: &str| texts.iter().any(|t| t == word);
        let deletes = has("/mir") || has("/purge");
        let places = self.places(&Value::text(to.as_str()));
        for (_, place) in &places {
            let Place::File(path) = place else { continue };
            let protected = self.world.target(path, false, &[]) == Target::Protected;
            if deletes && protected {
                self.block(
                    format!("deletes files in a system or home folder: '{to}'"),
                    None,
                );
            } else if deletes {
                self.confirm(format!(
                    "deletes files in '{to}' that the source does not have"
                ));
            } else if self.kind(path) == Some(Kind::Folder) {
                self.confirm(format!("may replace files in '{to}'"));
            }
        }
        if has("/mov") || has("/move") {
            if let Some(from) = files.texts.first() {
                self.moves(
                    &Value::text(from.as_str()),
                    Some(&Value::text(to.as_str())),
                    false,
                );
            }
        }
    }

    fn git(&mut self, args: &[Argument], values: &[Value]) {
        let mut i = 0;
        while let Some(arg) = args.get(i).filter(|a| a.known && a.text.starts_with('-')) {
            i += 1;
            match arg.text.as_str() {
                "-c" | "--config-env" => {
                    let setting = args
                        .get(i)
                        .map(|a| a.text.to_lowercase())
                        .unwrap_or_default();
                    let harmless = [
                        "color.",
                        "user.",
                        "core.quotepath",
                        "core.autocrlf",
                        "advice.",
                        "init.defaultbranch",
                        "log.",
                    ];
                    if !harmless.iter().any(|name| setting.starts_with(name)) {
                        self.confirm("changes how git works, which can run other programs");
                    }
                    i += 1;
                }
                "-C" | "--git-dir" | "--work-tree" | "--namespace" => i += 1,
                text if text.starts_with("--exec-path=") => {
                    self.confirm("changes how git works, which can run other programs");
                }
                _ => {}
            }
        }
        let Some(subcommand) = args.get(i) else {
            return;
        };
        if !subcommand.known {
            self.confirm("what git does is only known when it runs");
            return;
        }
        let rest: Vec<String> = args[i + 1..].iter().map(|a| a.text.clone()).collect();
        let dashes = rest.iter().any(|text| text == "--");
        let end = rest
            .iter()
            .position(|text| text == "--")
            .unwrap_or(rest.len());
        let (flags, mut operands): (Vec<String>, Vec<String>) = rest[..end]
            .iter()
            .cloned()
            .partition(|text| text.starts_with('-') && text.len() > 1);
        operands.extend(rest.iter().skip(end + 1).cloned());
        let found: Vec<bool> = operands
            .iter()
            .map(|text| {
                self.places(&Value::text(text.as_str())).iter().any(
                    |(_, place)| matches!(place, Place::File(path) if self.kind(path).is_some()),
                )
            })
            .collect();
        let name = subcommand.text.clone();
        let problem = git_problem(&name, &flags, &operands, dashes, &|i| found[i]);
        if let Some(problem) = problem {
            self.confirm(format!("destructive: 'git {name}' {problem}"));
        }
        let runs = matches!(
            name.as_str(),
            "config" | "bisect" | "submodule" | "difftool" | "mergetool"
        ) && operands.len() > 1
            || name == "rebase"
                && flags
                    .iter()
                    .any(|f| f.starts_with("-x") || f.starts_with("--exec"));
        if runs {
            self.confirm(format!(
                "'git {name}' changes settings or runs other programs"
            ));
        }
        // An option could hide in an unknown part, as in `git push $x`.
        let unknown = values.iter().any(|value| value.open || value.is_nothing());
        if unknown
            && matches!(
                name.as_str(),
                "push"
                    | "reset"
                    | "checkout"
                    | "switch"
                    | "restore"
                    | "clean"
                    | "branch"
                    | "rm"
                    | "stash"
                    | "worktree"
            )
        {
            self.confirm(format!("a part of 'git {name}' is only known when it runs"));
        }
    }
}
