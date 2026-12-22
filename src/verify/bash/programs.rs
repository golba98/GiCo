//! What GiCo knows about programs, their options and paths.

use std::path::PathBuf;

pub(super) use crate::platform::{
    is_device, is_same_place, is_system_dir, is_system_file, normalize, place_key, reaches,
    real_path,
};
use crate::platform::{System, SYSTEM};

use super::lexer::{is_env_assignment, Word};
use super::parser::{parse, simple_commands, Node, Simple};

pub(super) const SHELLS: &[&str] = &["sh", "bash", "zsh", "dash", "ksh", "ash", "fish"];
pub(super) const INTERPRETERS: &[&str] = &[
    "python", "python2", "python3", "node", "perl", "ruby", "php",
];
const DOWNLOADERS: &[&str] = &["curl", "wget", "aria2c", "http", "https"];

/// Programs that run the rest of their arguments as a command: the options that
/// take a separate value, and how many operands come before the command.
const WRAPPERS: &[(&str, &[&str], usize)] = &[
    (
        "sudo",
        &[
            "-u", "-g", "-h", "-p", "-C", "-D", "-R", "-T", "-U", "-r", "-t", "--user", "--group",
            "--host", "--prompt", "--chdir", "--chroot",
        ],
        0,
    ),
    ("doas", &["-u", "-C"], 0),
    ("env", &["-u", "-C", "--unset", "--chdir"], 0),
    ("command", &[], 0),
    ("builtin", &[], 0),
    ("exec", &["-a"], 0),
    ("time", &["-f", "-o", "--format", "--output"], 0),
    ("nohup", &[], 0),
    ("nice", &["-n", "--adjustment"], 0),
    ("ionice", &["-c", "-n", "-t", "--class", "--classdata"], 0),
    ("timeout", &["-k", "-s", "--kill-after", "--signal"], 1),
    ("setsid", &[], 0),
    (
        "stdbuf",
        &["-i", "-o", "-e", "--input", "--output", "--error"],
        0,
    ),
    (
        "xargs",
        &[
            "-I",
            "-n",
            "-P",
            "-d",
            "-a",
            "-E",
            "-L",
            "-s",
            "--max-args",
            "--max-procs",
            "--delimiter",
            "--arg-file",
            "--max-lines",
        ],
        0,
    ),
    ("busybox", &[], 0),
    ("toybox", &[], 0),
    ("unbuffer", &[], 0),
    ("strace", &["-o", "-e", "-p", "-s"], 0),
    ("watch", &["-n", "--interval"], 0),
    ("flock", &["-w", "-E", "--timeout"], 1),
    ("chroot", &[], 1),
];

/// The same for programs that only macOS has, or that work differently there.
const MACOS_WRAPPERS: &[(&str, &[&str], usize)] = &[
    ("caffeinate", &["-t", "-w"], 0),
    ("arch", &["-arch", "-d", "-e"], 0),
    ("xcrun", &["-sdk", "--sdk", "-toolchain", "--toolchain"], 0),
    ("sandbox-exec", &["-f", "-n", "-p", "-D"], 0),
    ("script", &["-t", "-T"], 1),
    (
        "xargs",
        &["-E", "-I", "-J", "-L", "-n", "-P", "-R", "-S", "-s"],
        0,
    ),
];

/// Commands that destroy something other than a named file. Every word must
/// appear among the arguments.
pub(super) const CONFIRM_WORDS: &[(&str, &[&str])] = &[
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
pub(super) const REBUILDABLE: &[&str] = &[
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

/// Variables the shell sets itself, so their value is unknown here.
pub(super) const SHELL_VARS: &[&str] = &[
    "RANDOM",
    "SECONDS",
    "LINENO",
    "HOSTNAME",
    "UID",
    "EUID",
    "GID",
    "PPID",
    "OLDPWD",
    "IFS",
    "OSTYPE",
    "MACHTYPE",
    "COLUMNS",
    "LINES",
    "REPLY",
    "EPOCHSECONDS",
];

/// How a program reads its operands (the arguments that are not options).
#[derive(Clone, Copy, PartialEq)]
pub(super) enum Operands {
    /// Files that must exist.
    Inputs,
    /// Text first (a pattern, mode or owner), then files that must exist.
    TextThenInputs,
    /// One file to run, then its own arguments.
    Script,
    /// Files or folders that will be created.
    Outputs,
    /// Sources that must exist, then a destination.
    Copy,
    /// Paths worth a note when missing.
    Listed,
    /// Never paths.
    Text,
    /// A program GiCo does not know.
    Unknown,
}

pub(super) struct Usage {
    pub(super) operands: Operands,
    /// Options whose separate value is not a path.
    pub(super) text: &'static [&'static str],
    /// Options whose separate value must exist.
    pub(super) input: &'static [&'static str],
    /// Options whose separate value is created.
    pub(super) output: &'static [&'static str],
    /// It may create files GiCo cannot predict.
    pub(super) creates: bool,
}

pub(super) fn usage(program: &str) -> Usage {
    use Operands::*;
    let of = |operands, text, input, output| Usage {
        operands,
        text,
        input,
        output,
        creates: false,
    };
    match program {
        "head" | "tail" => of(Inputs, &["-n", "-c", "--lines", "--bytes"], &[], &[]),
        "sort" => of(Inputs, &["-k", "-t", "-S", "-T"], &[], &["-o", "--output"]),
        "uniq" => of(Inputs, &["-f", "-s", "-w"], &[], &[]),
        "cut" => of(Inputs, &["-d", "-f", "-c", "-b"], &[], &[]),
        "paste" | "fold" | "fmt" | "nl" | "column" => {
            of(Inputs, &["-d", "-w", "-b", "-s", "-c", "-o"], &[], &[])
        }
        "od" | "xxd" | "hexdump" => of(
            Inputs,
            &["-A", "-t", "-N", "-j", "-l", "-s", "-c", "-n"],
            &[],
            &[],
        ),
        "stat" if SYSTEM == System::MacOs => of(
            Inputs,
            &["-f", "-t", "-c", "--format", "--printf"],
            &[],
            &[],
        ),
        "stat" => of(Inputs, &["-c", "--format", "--printf"], &[], &[]),
        "diff" | "cmp" | "comm" => of(Inputs, &["-U", "-C", "-I", "-x", "-n"], &[], &[]),
        "cat" | "tac" | "rev" | "less" | "more" | "bat" | "batcat" | "wc" | "strings" | "file"
        | "md5sum" | "sha1sum" | "sha256sum" | "sha512sum" | "b2sum" | "cksum" | "rm" | "rmdir"
        | "unlink" | "gzip" | "gunzip" | "zcat" | "bzip2" | "bunzip2" | "xz" | "unxz" => {
            of(Inputs, &["-l", "--language"], &[], &[])
        }
        "shred" => of(Inputs, &["-n", "-s"], &[], &[]),
        "chmod" | "chown" | "chgrp" => of(TextThenInputs, &[], &[], &[]),
        "grep" | "egrep" | "fgrep" | "zgrep" | "rg" => of(
            TextThenInputs,
            &[
                "-e",
                "--regexp",
                "-m",
                "--max-count",
                "-A",
                "-B",
                "-C",
                "--include",
                "--exclude",
                "--exclude-dir",
                "-d",
                "-g",
                "--glob",
                "-t",
                "--type",
                "-T",
                "-M",
            ],
            &["-f", "--file"],
            &[],
        ),
        "sed" | "gsed" => of(
            TextThenInputs,
            &["-e", "--expression", "-l"],
            &["-f", "--file"],
            &[],
        ),
        "awk" | "gawk" | "mawk" => of(TextThenInputs, &["-F", "-v"], &["-f", "--file"], &[]),
        "jq" | "yq" => of(TextThenInputs, &["--indent"], &["-f"], &[]),
        "source" | "." => of(Script, &[], &[], &[]),
        "python" | "python2" | "python3" => of(Script, &["-W", "-X"], &[], &[]),
        "node" | "perl" | "ruby" | "php" => of(Script, &["-r", "--require"], &[], &[]),
        "sh" | "bash" | "zsh" | "dash" | "ksh" | "ash" | "fish" => of(
            Script,
            &["-o", "+o", "-O"],
            &["--rcfile", "--init-file"],
            &[],
        ),
        "gcc" | "g++" | "cc" | "c++" | "clang" | "clang++" | "gfortran" => of(
            Inputs,
            &[
                "-I",
                "-L",
                "-D",
                "-U",
                "-x",
                "-l",
                "-isystem",
                "-target",
                "-arch",
                "-framework",
                "-MF",
                "-MT",
                "-Xlinker",
            ],
            &["-include"],
            &["-o"],
        ),
        "rustc" => of(
            Inputs,
            &[
                "--edition",
                "--crate-name",
                "--crate-type",
                "-C",
                "-L",
                "-l",
                "--extern",
                "--emit",
                "--target",
                "--cfg",
                "-A",
                "-W",
                "-D",
            ],
            &[],
            &["-o", "--out-dir"],
        ),
        "javac" => of(
            Inputs,
            &[
                "-cp",
                "-classpath",
                "--class-path",
                "--release",
                "-source",
                "-target",
            ],
            &[],
            &["-d"],
        ),
        "mkdir" => of(Outputs, &["-m", "--mode"], &[], &[]),
        "touch" => of(
            Outputs,
            &["-d", "-t", "--date"],
            &["-r", "--reference"],
            &[],
        ),
        "cp" | "mv" | "ln" | "install" => of(Copy, &["-S", "--suffix", "-m", "-o", "-g"], &[], &[]),
        "scp" => of(Copy, &["-P", "-F", "-o", "-l", "-J", "-c"], &["-i"], &[]),
        "rsync" => of(
            Copy,
            &["-e", "--rsh", "--exclude", "--include", "--port"],
            &[],
            &[],
        ),
        "ls" | "du" | "tree" | "realpath" | "readlink" | "exa" | "eza" | "lsd" => {
            of(Listed, &["-I", "-L", "-d", "-P"], &[], &[])
        }
        "echo" | "printf" | "date" | "basename" | "dirname" | "true" | "false" | ":" | "exit"
        | "return" | "break" | "continue" | "shift" | "wait" | "test" | "[" | "set" | "alias"
        | "unalias" | "kill" | "killall" | "pkill" | "pgrep" | "pidof" | "seq" | "sleep"
        | "cal" | "bc" | "expr" | "man" | "which" | "type" | "command" | "whereis" | "hash"
        | "tr" | "yes" | "systemctl" | "service" | "journalctl" | "ssh" | "ping" | "dig"
        | "host" | "nslookup" | "id" | "whoami" | "uname" | "hostname" | "ps" | "top" | "htop"
        | "free" | "uptime" | "env" | "printenv" | "tput" | "stty" | "nproc" | "lsof" | "ss"
        | "ip" | "netstat" | "userdel" | "useradd" | "usermod" | "groupdel" | "crontab"
        | "trap" | "let" | "df" | "lsblk" | "lscpu" | "lsusb" | "lspci" | "nano" | "vim" | "vi"
        | "nvim" | "emacs" | "code" | "sudo" | "history" | "jobs" | "fg" | "bg" | "umask"
        | "ulimit" | "popd" | "xargs" | "dd" | "tee" | "truncate" | "eval" => {
            of(Text, &[], &[], &[])
        }
        // These take subcommands, targets and package names.
        "git" => Usage {
            creates: true,
            ..of(Text, &["-c"], &["-C"], &[])
        },
        "make" | "gmake" => Usage {
            creates: true,
            ..of(Text, &["-j"], &["-C", "-f", "--directory", "--file"], &[])
        },
        "cmake" => Usage {
            creates: true,
            ..of(
                Text,
                &["-G", "-D", "--target", "--config"],
                &["-S"],
                &["-B"],
            )
        },
        "cargo" => Usage {
            creates: true,
            ..of(Text, &[], &["--manifest-path"], &["--target-dir"])
        },
        "npm" | "npx" | "pnpm" | "yarn" | "bun" | "bunx" | "go" | "rustup" | "just" | "ninja"
        | "meson" | "mvn" | "gradle" | "dotnet" | "deno" | "zig" | "swift" | "docker"
        | "podman" | "kubectl" | "ctest" | "apt" | "apt-get" | "dnf" | "yum" | "pacman" | "apk"
        | "zypper" | "brew" | "snap" | "flatpak" | "gh" => Usage {
            creates: true,
            ..of(Text, &[], &[], &[])
        },
        "pip" | "pip3" | "uv" => Usage {
            creates: true,
            ..of(Text, &[], &["-r", "--requirement"], &[])
        },
        _ => Usage {
            creates: true,
            ..of(Unknown, &[], &[], &[])
        },
    }
}

pub(super) fn base_name(program: &str) -> &str {
    program.rsplit('/').next().unwrap_or(program)
}

/// The name GiCo knows a program by, without its folder.
pub(super) fn program_name(program: &str) -> String {
    crate::platform::program_name(base_name(program))
}

/// The command behind `sudo`, `env`, `nohup` and similar wrappers.
#[derive(Default)]
pub(super) struct Unwrapped {
    pub(super) wrappers: Vec<String>,
    pub(super) words: Vec<Word>,
    /// Command text given as one argument, as in `env -S "..."`.
    pub(super) script: Option<Word>,
}

pub(super) fn unwrap(words: &[Word]) -> Unwrapped {
    let mut found = Unwrapped::default();
    let mut words = words;
    while let Some(first) = words.first() {
        let name = program_name(&first.text());
        let own = if SYSTEM == System::MacOs {
            MACOS_WRAPPERS
        } else {
            &[]
        };
        let Some((_, value_options, operands)) =
            own.iter().chain(WRAPPERS).find(|(w, ..)| *w == name)
        else {
            break;
        };
        let mut i = 1;
        while let Some(word) = words.get(i) {
            let text = word.text();
            if name == "command" && (text == "-v" || text == "-V") {
                found.words = words.to_vec();
                return found;
            }
            if name == "env" && (text == "-S" || text == "--split-string") {
                found.wrappers.push(name);
                found.script = words.get(i + 1).cloned();
                return found;
            }
            if text == "--" {
                i += 1;
                break;
            }
            if !(word.is_flag() || is_env_assignment(&text)) {
                break;
            }
            i += if value_options.contains(&text.as_str()) {
                2
            } else {
                1
            };
        }
        while words.get(i).is_some_and(|w| is_env_assignment(&w.text())) {
            i += 1;
        }
        i += operands;
        if i >= words.len() {
            break;
        }
        words = &words[i..];
        let one_string = words.len() == 1 && words[0].text().contains(char::is_whitespace);
        if name == "flock" && words[0].text() == "-c" {
            found.script = words.get(1).cloned();
        } else if name == "watch" && one_string {
            found.script = Some(words[0].clone());
        }
        found.wrappers.push(name);
        if found.script.is_some() {
            return found;
        }
    }
    found.words = words.to_vec();
    found
}

pub(super) fn is_download(command: &Simple, depth: usize) -> bool {
    let words = unwrap(&command.words).words;
    words
        .first()
        .is_some_and(|w| DOWNLOADERS.contains(&program_name(&w.text()).as_str()))
        || command.words.iter().any(|w| downloads(w, depth))
}

/// Does expanding this word fetch something from the network?
pub(super) fn downloads(word: &Word, depth: usize) -> bool {
    word.scripts().any(|script| match parse(script, depth + 1) {
        Ok(nodes) => nodes_download(&nodes, depth + 1),
        Err(_) => script.contains("curl") || script.contains("wget"),
    })
}

pub(super) fn nodes_download(nodes: &[Node], depth: usize) -> bool {
    let mut commands = Vec::new();
    simple_commands(nodes, &mut commands);
    commands.iter().any(|c| is_download(c, depth))
}

pub(super) fn home() -> Option<PathBuf> {
    crate::platform::home().ok()
}

pub(super) fn is_remote(text: &str) -> bool {
    text.contains("://")
        || text
            .split_once(':')
            .is_some_and(|(host, _)| !host.is_empty() && !host.contains('/'))
}

pub(super) const FIND_FILTERS: &[&str] = &[
    "-name",
    "-iname",
    "-path",
    "-ipath",
    "-wholename",
    "-regex",
    "-iregex",
    "-newer",
    "-newermt",
    "-mtime",
    "-atime",
    "-ctime",
    "-mmin",
    "-amin",
    "-cmin",
    "-size",
    "-empty",
    "-user",
    "-group",
    "-perm",
    "-inum",
    "-samefile",
];

/// The folders `find` searches, and the tests and actions after them.
pub(super) fn find_starts(args: &[Word]) -> (Vec<Word>, &[Word]) {
    // `-E`, `-X`, `-d`, `-s` and `-x` exist on macOS, also in one word.
    let letters = if SYSTEM == System::MacOs {
        "HLPEXdsx"
    } else {
        "HLP"
    };
    let options = args
        .iter()
        .take_while(|w| {
            let text = w.text();
            let one = text.len() == 2 || SYSTEM == System::MacOs && text.len() > 2;
            one && text
                .strip_prefix('-')
                .is_some_and(|rest| rest.chars().all(|c| letters.contains(c)))
        })
        .count();
    let args = &args[options..];
    let count = args
        .iter()
        .take_while(|w| !w.is_flag() && !matches!(w.text().as_str(), "(" | ")" | "!"))
        .count();
    let starts = if count == 0 {
        vec![Word::lit(".")]
    } else {
        args[..count].to_vec()
    };
    (starts, &args[count..])
}

/// Options and operands, in the way GNU programs separate them.
pub(super) fn options(args: &[Word]) -> (Vec<String>, Vec<&Word>) {
    let end = args
        .iter()
        .position(|w| w.text() == "--")
        .unwrap_or(args.len());
    let (flags, mut operands): (Vec<&Word>, Vec<&Word>) =
        args[..end].iter().partition(|w| w.is_flag());
    operands.extend(args.iter().skip(end + 1));
    (flags.iter().map(|w| w.text()).collect(), operands)
}

/// Is an option given, alone, in a group like `-rf`, or shortened (`--recurs`)?
pub(super) fn has(flags: &[String], short: char, long: &str) -> bool {
    flags.iter().any(|flag| {
        if flag.starts_with("--") {
            let flag = flag.split('=').next().unwrap_or(flag);
            flag.len() > 3 && long.starts_with(flag)
        } else {
            flag[1..].contains(short)
        }
    })
}

/// The file name a downloader or `git clone` derives from a URL.
pub(super) fn url_name(url: &str) -> String {
    let path = url.split_once("://").map_or(url, |(_, rest)| rest);
    let path = path.split(['?', '#']).next().unwrap_or(path);
    match path.trim_end_matches('/').rsplit_once(['/', ':']) {
        Some((_, name)) if !name.is_empty() => name.to_owned(),
        _ => "index.html".to_owned(),
    }
}

/// Where a shell or interpreter gets the code it runs.
pub(super) enum Code<'a> {
    Inline(&'a Word),
    File(&'a Word),
    Stdin,
    None,
}

pub(super) fn code_source<'a>(name: &str, args: &'a [Word]) -> Code<'a> {
    let shell = SHELLS.contains(&name);
    let usage = usage(name);
    let mut i = 0;
    while let Some(word) = args.get(i) {
        let text = word.text();
        i += 1;
        if !word.is_flag() && text != "-" {
            return Code::File(word);
        }
        let group = !text.starts_with("--");
        let inline = if shell {
            group && text.contains('c')
        } else {
            match name {
                "python" | "python2" | "python3" => text == "-c",
                "php" => text == "-r",
                "node" => matches!(text.as_str(), "-e" | "-p" | "-pe" | "--eval" | "--print"),
                "perl" | "ruby" => group && text.ends_with(['e', 'E']),
                _ => false,
            }
        };
        if inline {
            return args[i..]
                .iter()
                .find(|w| !shell || !w.is_flag())
                .map_or(Code::None, Code::Inline);
        }
        if text == "-" || shell && group && text.contains('s') {
            return Code::Stdin;
        }
        if name.starts_with("python") && text == "-m"
            || matches!(text.as_str(), "--version" | "--help" | "-V" | "-v" | "-h")
        {
            return Code::None;
        }
        i += usize::from(
            usage.text.contains(&text.as_str()) || usage.input.contains(&text.as_str()),
        );
    }
    if matches!(name, "source" | ".") {
        Code::None
    } else {
        Code::Stdin
    }
}
