//! Commands that destroy something.

use std::path::{Path, PathBuf};

use super::{Checker, Origin, Stdin, Target};
use crate::platform;
use crate::verify::bash::lexer::{unknown, Part, Word};
use crate::verify::bash::programs::{
    find_starts, has, home, is_device, is_system_dir, is_system_file, normalize, options, reaches,
    real_path, CONFIRM_WORDS, FIND_FILTERS, REBUILDABLE,
};
use crate::verify::Severity;

/// What `mv` moves away: all operands but the last one, or all of them if the
/// destination is given with `-t`.
fn moved<'a>(args: &'a [Word], operands: &[&'a Word]) -> Vec<&'a Word> {
    let mut destination_first = false;
    let mut value = None;
    for (i, word) in args.iter().enumerate() {
        let text = word.text();
        if text == "--" {
            break;
        }
        let separate = if let Some(name) = text.strip_prefix("--") {
            // Long options can be shortened, but `--t` is the least that is clear.
            let name = name.split('=').next().unwrap_or(name);
            if name.is_empty() || !"target-directory".starts_with(name) {
                continue;
            }
            !text.contains('=')
        } else if word.is_flag() && text.contains('t') {
            // `-t` takes the rest of its word as the value, if there is any.
            text.ends_with('t') && text.find('t') == Some(text.len() - 1)
        } else {
            continue;
        };
        destination_first = true;
        if separate {
            value = args.get(i + 1);
        }
    }
    if !destination_first {
        return operands
            .split_last()
            .map_or(Vec::new(), |(_, rest)| rest.to_vec());
    }
    operands
        .iter()
        .copied()
        .filter(|word| !value.is_some_and(|value| std::ptr::eq(value, *word)))
        .collect()
}

impl Checker<'_> {
    /// The path without symlinks. Nothing changes while a command is checked,
    /// so each one is looked up once.
    fn real(&self, path: &Path) -> Option<PathBuf> {
        let mut known = self.real.borrow_mut();
        if let Some(real) = known.get(path) {
            return real.clone();
        }
        let real = real_path(path);
        known.insert(path.to_owned(), real.clone());
        real
    }

    /// The home folder, or anything above it.
    fn is_home(&self, path: &Path) -> bool {
        home().is_some_and(|home| {
            reaches(path, &normalize(&home))
                || self.real(&home).is_some_and(|home| reaches(path, &home))
        })
    }

    /// Classify what a recursive or bulk operation on `word` would reach.
    pub(super) fn target(&self, word: &Word) -> Target {
        const PATTERN: char = '\u{1}';
        const UNKNOWN: char = '\u{2}';
        let text: String = word
            .parts
            .iter()
            .map(|part| match part {
                Part::Lit(text) => text.clone(),
                Part::Glob(_) => PATTERN.to_string(),
                _ => UNKNOWN.to_string(),
            })
            .collect();
        if text.is_empty() {
            return Target::Unknown;
        }
        // Split at the first folder or file name that is not plain text.
        let names: Vec<&str> = text.split('/').collect();
        let plain = names
            .iter()
            .position(|name| name.contains([PATTERN, UNKNOWN]))
            .unwrap_or(names.len());
        let whole = plain == names.len();
        if !whole && names[plain].contains(UNKNOWN) {
            return Target::Unknown;
        }
        // `dir/*` reaches everything in `dir`; `dir/a*` does not.
        let everything = whole
            || names[plain]
                .chars()
                .all(|c| c == PATTERN || ".!]^".contains(c))
                && names[plain + 1..].iter().all(|name| name.is_empty());
        let mut base = names[..plain].join("/");
        if base.is_empty() {
            base = if text.starts_with('/') { "/" } else { "." }.to_owned();
        }
        let path = if base.starts_with('/') {
            PathBuf::from(&base)
        } else if let Some(cwd) = &self.scope.cwd {
            cwd.join(&base)
        } else {
            return Target::Unknown;
        };
        // Removing a symlink itself is harmless; going through it is not.
        let follows = !whole || matches!(names.last(), Some(&"" | &"." | &".."));
        let real = if follows {
            self.real(&path)
        } else {
            path.parent()
                .and_then(|dir| self.real(dir))
                .zip(path.file_name())
                .map(|(dir, name)| dir.join(name))
        };
        let places: Vec<PathBuf> = std::iter::once(normalize(&path)).chain(real).collect();
        if places
            .iter()
            .any(|p| is_system_dir(p) || everything && self.is_home(p))
        {
            return Target::Protected;
        }
        let here: Vec<PathBuf> = std::iter::once(&self.start)
            .chain(&self.scope.cwd)
            .flat_map(|dir| std::iter::once(normalize(dir)).chain(self.real(dir)))
            .collect();
        if everything && places.iter().any(|p| here.iter().any(|h| reaches(p, h))) {
            return Target::Working;
        }
        let rebuildable = places.iter().all(|p| {
            here.iter()
                .filter_map(|h| p.strip_prefix(h).ok())
                .flat_map(Path::components)
                .any(|c| REBUILDABLE.iter().any(|name| c.as_os_str() == *name))
        });
        if rebuildable {
            Target::Rebuildable
        } else {
            Target::Other
        }
    }

    pub(super) fn danger(&mut self, name: &str, args: &[Word]) {
        let (flags, operands) = options(args);
        match name {
            "rm" => self.remove(&flags, &operands),
            "find" => self.find(args),
            "git" => self.git(args),
            "kill" => self.kill(args),
            "mv" => {
                for word in moved(args, &operands) {
                    if self.target(word) == Target::Protected {
                        self.block(
                            format!("moves a system or home folder: '{}'", word.text()),
                            None,
                        );
                    }
                }
            }
            "chmod" | "chown" | "chgrp" | "chflags" if has(&flags, 'R', "--recursive") => {
                for word in operands {
                    if self.target(word) == Target::Protected {
                        self.block(
                            format!("'{name} -R' on a system or home folder: '{}'", word.text()),
                            None,
                        );
                    }
                }
            }
            "dd" => {
                let truncates = !args.iter().any(|w| w.text().contains("notrunc"));
                for word in args.iter().filter_map(|w| w.strip_prefix("of=")) {
                    self.write(&word, truncates, Origin::Written);
                }
            }
            "tee" => {
                let truncates = !has(&flags, 'a', "--append");
                for word in operands {
                    self.write(word, truncates, Origin::Written);
                }
            }
            "truncate" => {
                let grows = args.iter().any(|w| {
                    let text = w.text();
                    text.starts_with('+') || text.contains("s+") || text.contains("=+")
                });
                for word in operands {
                    self.write(word, !grows, Origin::Written);
                }
            }
            "shred" | "wipefs" | "blkdiscard" | "mkswap" => self.erase(name, &operands),
            _ if name.starts_with("mkfs") => self.erase(name, &operands),
            "pkill" | "killall" => {
                if has(&flags, 'u', "--user") || has(&flags, 'U', "--uid") || operands.is_empty() {
                    self.confirm("stops every process of a user", None);
                } else {
                    self.warn(
                        format!("stops every process that matches '{}'", operands[0].text()),
                        None,
                    );
                }
            }
            "shutdown" | "reboot" | "poweroff" | "halt" => {
                self.warn(format!("'{name}' is disruptive to the whole system"), None);
            }
            "systemctl"
                if operands.first().is_some_and(|w| {
                    matches!(w.text().as_str(), "reboot" | "poweroff" | "halt")
                }) =>
            {
                self.warn(format!("'{name}' is disruptive to the whole system"), None);
            }
            "apt" | "apt-get" | "dnf" | "yum" | "zypper"
                if has(&flags, 'y', "--yes")
                    && operands.first().is_some_and(|w| {
                        matches!(w.text().as_str(), "remove" | "purge" | "autoremove")
                    }) =>
            {
                self.confirm("removes installed packages without asking", None);
            }
            _ => {
                let texts: Vec<_> = args.iter().map(Word::text).collect();
                let matched = CONFIRM_WORDS.iter().any(|(program, words)| {
                    *program == name && words.iter().all(|w| texts.iter().any(|t| t == w))
                });
                let lists_only = texts
                    .iter()
                    .any(|t| matches!(t.as_str(), "-l" | "--list" | "--dry-run" | "print"));
                if matched && !lists_only {
                    self.confirm(
                        format!("destructive: '{name}' cannot be undone"),
                        Some("verify the target before running"),
                    );
                }
            }
        }
    }

    pub(super) fn remove(&mut self, flags: &[String], operands: &[&Word]) {
        let recursive = has(flags, 'r', "--recursive") || has(flags, 'R', "--recursive");
        for word in operands {
            let text = word.text();
            let target = self.target(word);
            if !recursive {
                let system = self
                    .path(word)
                    .is_some_and(|p| is_system_file(&normalize(&p)));
                if word.has_glob() {
                    self.confirm(format!("deletes every file that matches '{text}'"), None);
                } else if word.literal().is_none() || word.guess {
                    self.confirm(
                        format!("deletes files that are only known when it runs: '{text}'"),
                        None,
                    );
                } else if system {
                    self.confirm(format!("deletes the system file '{text}'"), None);
                } else {
                    self.warn(format!("deletes '{text}'"), None);
                }
                continue;
            }
            match target {
                Target::Protected => self.block(
                    format!("destructive: 'rm -r' targeting system or home path '{text}'"),
                    Some("narrow the target to a specific project directory"),
                ),
                Target::Working => self.block(
                    format!("destructive: 'rm -r' targeting '{text}' would delete the current directory"),
                    Some("narrow the target to a specific build or temp directory"),
                ),
                Target::Rebuildable => self.warn(
                    format!("destructive: recursive deletion of '{text}'"),
                    Some("verify the target before running"),
                ),
                Target::Other | Target::Unknown => self.confirm(
                    format!("destructive: recursive deletion of '{text}'"),
                    Some("verify the target before running"),
                ),
            }
        }
    }

    /// Tools that wipe whole disks or files.
    pub(super) fn erase(&mut self, name: &str, operands: &[&Word]) {
        for word in operands {
            let text = word.text();
            if text.starts_with("/dev/") || self.path(word).is_some_and(|p| is_device(&p)) {
                self.block(format!("'{name}' destroys data on a block device"), None);
                return;
            }
        }
        self.confirm(
            format!("'{name}' destroys the contents of its target"),
            None,
        );
    }

    pub(super) fn find(&mut self, args: &[Word]) {
        let (starts, rest) = find_starts(args);
        let mut narrowed = false;
        let mut deletes = false;
        let mut i = 0;
        while let Some(word) = rest.get(i) {
            let test = word.text();
            i += 1;
            match test.as_str() {
                "-delete" => {
                    deletes = true;
                    self.confirm("deletes every file that 'find' matches", None);
                }
                "-exec" | "-execdir" | "-ok" | "-okdir" => {
                    let end = rest[i..]
                        .iter()
                        .position(|w| matches!(w.text().as_str(), ";" | "+"))
                        .map_or(rest.len(), |n| i + n);
                    let command: Vec<Word> = rest[i..end]
                        .iter()
                        .map(|w| {
                            if w.literal().is_some_and(|t| t.contains("{}")) {
                                unknown("(each match)")
                            } else {
                                w.clone()
                            }
                        })
                        .collect();
                    i = end + 1;
                    let before = std::mem::take(&mut self.issues);
                    self.command(&command, Stdin::Unknown);
                    for issue in std::mem::replace(&mut self.issues, before) {
                        deletes |= matches!(issue.severity, Severity::Error | Severity::Confirm);
                        self.report(issue.severity, issue.message, issue.suggestion.as_deref());
                    }
                }
                "-fprint" | "-fprintf" | "-fls" | "-fprint0" => {
                    if let Some(file) = rest.get(i) {
                        self.write(file, true, Origin::Written);
                    }
                    i += 1;
                }
                _ if FIND_FILTERS.contains(&test.as_str()) => {
                    let negated = i >= 2 && matches!(rest[i - 2].text().as_str(), "!" | "-not");
                    let trivial = rest
                        .get(i)
                        .is_some_and(|w| w.text().chars().all(|c| c == '*'));
                    narrowed |= !negated && !trivial;
                    i += usize::from(test != "-empty");
                }
                _ => {}
            }
        }
        if deletes && !narrowed {
            for start in starts {
                if self.target(&start) == Target::Protected {
                    self.block(
                        format!("destructive: reaches everything under '{}'", start.text()),
                        Some("start from a specific project directory"),
                    );
                }
            }
        }
    }

    fn kill(&mut self, args: &[Word]) {
        let mut signal = false;
        let mut i = 0;
        while let Some(word) = args.get(i) {
            let text = word.text();
            i += 1;
            if text == "--" {
                signal = true;
            } else if !signal && word.is_flag() {
                signal = true;
                i += usize::from(matches!(text.as_str(), "-s" | "-n"));
            } else if text == "-1" {
                self.block("stops every process you own", None);
            } else if let Ok(pid) = text.parse::<u32>() {
                if !self.danger_only && (pid == 0 || !platform::process_exists(pid)) {
                    self.block(
                        format!("process does not exist or PID is not a single process: '{text}'"),
                        None,
                    );
                }
            }
        }
    }

    pub(super) fn git(&mut self, args: &[Word]) {
        let mut i = 0;
        while let Some(word) = args.get(i).filter(|w| w.is_flag()) {
            let text = word.text();
            i += 1;
            if matches!(text.as_str(), "-C" | "-c" | "--git-dir" | "--work-tree") {
                // `-c alias.x='!cmd'` makes git run a shell command.
                let setting = args.get(i).map(Word::text).unwrap_or_default();
                if let Some((_, script)) = setting.split_once('!').filter(|_| text == "-c") {
                    let script = script.to_owned();
                    self.isolated(|c| c.script(&script, Stdin::Terminal));
                }
                i += 1;
            }
        }
        let Some(subcommand) = args.get(i).map(Word::text) else {
            return;
        };
        let rest = &args[i + 1..];
        let (flags, operands) = options(rest);
        let force = has(&flags, 'f', "--force");
        let first = operands.first().map(|w| w.text()).unwrap_or_default();
        let problem = match subcommand.as_str() {
            "clean" if force && !has(&flags, 'n', "--dry-run") => {
                "deletes files that git does not track"
            }
            "push"
                if force
                    || flags.iter().any(|f| f.starts_with("--force"))
                    || has(&flags, 'd', "--delete")
                    || has(&flags, '\0', "--mirror")
                    || has(&flags, '\0', "--prune")
                    || operands.iter().any(|w| w.text().starts_with(['+', ':'])) =>
            {
                "overwrites or deletes history on the remote"
            }
            "reset" if has(&flags, '\0', "--hard") => "discards changes that are not committed",
            "checkout"
                if force
                    || rest.iter().any(|w| w.text() == "--") && !operands.is_empty()
                    || !has(&flags, 'b', "--orphan")
                        && operands
                            .iter()
                            .any(|w| self.path(w).is_some_and(|path| path.exists())) =>
            {
                "discards changes that are not committed"
            }
            "switch" if force || has(&flags, '\0', "--discard-changes") => {
                "discards changes that are not committed"
            }
            "restore" if !has(&flags, 'S', "--staged") || has(&flags, 'W', "--worktree") => {
                "discards changes that are not committed"
            }
            "branch" if has(&flags, 'D', "--delete") && (force || has(&flags, 'D', "-D")) => {
                "deletes a branch even if it is not merged"
            }
            "stash" if matches!(first.as_str(), "drop" | "clear") => "deletes stashed changes",
            "reflog" if matches!(first.as_str(), "expire" | "delete") => {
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
            _ => return,
        };
        self.confirm(
            format!("destructive: 'git {subcommand}' {problem}"),
            Some("check 'git status' first"),
        );
    }
}
