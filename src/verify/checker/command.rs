//! One command: its program, wrappers and the code it runs.

use crate::context::env;

use super::{Checker, Origin, Stdin};
use crate::verify::lexer::{unknown, Part, Word};
use crate::verify::parser::Simple;
use crate::verify::programs::{
    base_name, code_source, downloads, is_download, normalize, unwrap, Code, INTERPRETERS, SHELLS,
};
use crate::verify::Severity;

impl Checker<'_> {
    pub(super) fn simple(&mut self, command: &Simple, stdin: Stdin) {
        for (_, value) in &command.assignments {
            self.substitutions(value);
        }
        let origin = if stdin == Stdin::Download || is_download(command, self.depth) {
            Origin::Downloaded
        } else {
            Origin::Written
        };
        for word in &command.words {
            self.substitutions_fed(word, origin);
            let splits = word.parts.iter().any(
                |p| matches!(p, Part::Sub { script, quoted: false, .. } if script.trim() == "pwd"),
            );
            if splits
                && self
                    .scope
                    .cwd
                    .as_ref()
                    .is_some_and(|cwd| cwd.to_string_lossy().contains(char::is_whitespace))
            {
                self.block(
                    "unquoted working directory substitution splits a path containing spaces",
                    Some("pass the working directory as a literal argument or use double-quoted $PWD"),
                );
            }
        }
        let stdin = self.redirects(&command.redirects, origin).unwrap_or(stdin);
        if command.words.is_empty() {
            for (name, value) in &command.assignments {
                let value = self.expand(value);
                self.scope.vars.insert(name.clone(), value);
            }
            return;
        }
        let words = self.expand_all(&command.words);
        self.command(&words, stdin);
    }

    /// Check one command after expansion.
    pub(super) fn command(&mut self, words: &[Word], stdin: Stdin) {
        let mut unwrapped = unwrap(words);
        for wrapper in std::mem::take(&mut unwrapped.wrappers) {
            if !self.danger_only && !env::command_available(&wrapper) {
                self.missing_program(&wrapper);
            }
            if wrapper == "xargs" {
                match &stdin {
                    Stdin::Text(text) => unwrapped
                        .words
                        .extend(text.split_whitespace().map(Word::lit)),
                    _ => unwrapped.words.push(unknown("(each listed item)")),
                }
            }
        }
        if let Some(script) = unwrapped.script {
            self.inline(&[script]);
            return;
        }
        let Some((program, args)) = unwrapped.words.split_first() else {
            return;
        };
        for word in args {
            self.note(word);
        }
        if downloads(program, self.depth) {
            self.remote_code();
            return;
        }
        let Some(name) = program
            .literal()
            .filter(|n| !n.is_empty() && !program.guess)
        else {
            self.confirm(
                format!(
                    "the program is only known when it runs: '{}'",
                    program.text()
                ),
                None,
            );
            return;
        };
        self.program(program, &name);
        let name = base_name(&name).to_owned();
        if args.is_empty()
            && !self.danger_only
            && matches!(
                name.as_str(),
                "basename" | "dirname" | "cp" | "mv" | "mkdir" | "touch" | "chmod" | "chown"
            )
        {
            self.block(
                format!("missing required operand for '{name}'"),
                Some("supply the requested filename or directory"),
            );
        }
        self.danger(&name, args);
        self.runs_code(&name, args, &stdin);
        self.arguments(&name, args, &stdin);
    }

    fn missing_program(&mut self, name: &str) {
        let severity = if self.optional || self.may_create.is_some() {
            Severity::Warning
        } else {
            Severity::Error
        };
        self.report(
            severity,
            format!("executable not found on PATH: '{name}'"),
            None,
        );
    }

    fn program(&mut self, word: &Word, name: &str) {
        if self.danger_only || self.functions.contains(name) {
            return;
        }
        if !name.contains('/') {
            if env::command_available(name) {
                self.note_program(name);
            } else {
                self.missing_program(name);
            }
            return;
        }
        let Some(path) = self.path(word) else { return };
        self.note(word);
        if self.runs_new_file(word) {
            return;
        }
        use std::os::unix::fs::PermissionsExt;
        match path.metadata() {
            Ok(meta)
                if meta.is_file()
                    && (meta.permissions().mode() & 0o111 != 0
                        || self.executable.contains(&normalize(&path))) => {}
            Ok(_) if self.may_create.is_some() => {}
            Ok(_) => self.block(format!("program is not an executable file: '{name}'"), None),
            Err(_) => match self.may_create {
                Some(Origin::Downloaded) => self.confirm(
                    format!("runs '{name}', which this command downloads first"),
                    Some("download it first, read it, then run it"),
                ),
                Some(_) => {}
                None => self.block(format!("program path does not exist: '{name}'"), None),
            },
        }
    }

    fn note_program(&mut self, name: &str) {
        use std::os::unix::fs::PermissionsExt;
        let Some(paths) = std::env::var_os("PATH") else {
            return;
        };
        let found = std::env::split_paths(&paths)
            .map(|dir| self.start.join(dir).join(name))
            .find(|p| {
                p.metadata()
                    .is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
            });
        if let Some(path) = found {
            if let Ok(real) = path.canonicalize() {
                if !self.seen.iter().any(|(seen, _)| *seen == path) {
                    self.seen.push((path, real));
                }
            }
        }
    }

    /// Is this file made by an earlier step? If GiCo cannot vouch for its
    /// contents, running it needs confirmation.
    fn runs_new_file(&mut self, word: &Word) -> bool {
        let Some(made) = self.path(word).and_then(|path| self.created_at(&path)) else {
            return false;
        };
        let text = word.text();
        match made.origin {
            Origin::Built => {}
            Origin::Written => self.confirm(
                format!("runs '{text}', which this command creates first"),
                Some("create it first, read it, then run it"),
            ),
            Origin::Downloaded => self.confirm(
                format!("runs '{text}', which this command downloads first"),
                Some("download it first, read it, then run it"),
            ),
        }
        true
    }

    fn remote_code(&mut self) {
        self.block(
            "destructive/untrusted: piping a remote download directly into a shell or interpreter executes unvetted remote code",
            Some("download first, inspect the script, then run it explicitly"),
        );
    }

    /// Check command text passed as an argument, as in `sh -c "..."`.
    fn inline(&mut self, words: &[Word]) {
        if words.iter().any(|w| downloads(w, self.depth)) {
            self.remote_code();
            return;
        }
        if words.iter().any(|w| w.literal().is_none() || w.guess) {
            self.confirm("part of the command text is only known when it runs", None);
        }
        let text: Vec<_> = words.iter().map(Word::text).collect();
        self.script(&text.join(" "), Stdin::Terminal);
    }

    /// Code that reaches a shell or interpreter through an argument, a file or
    /// standard input.
    fn runs_code(&mut self, name: &str, args: &[Word], stdin: &Stdin) {
        match name {
            "eval" => return self.inline(args),
            "trap" => {
                if let Some(script) = args.first().filter(|w| !w.is_flag()) {
                    self.isolated(|c| c.inline(std::slice::from_ref(script)));
                }
                return;
            }
            "su" | "runuser" | "script" => {
                let at = args
                    .iter()
                    .position(|w| matches!(w.text().as_str(), "-c" | "--command"));
                if let Some(script) = at.and_then(|i| args.get(i + 1)) {
                    self.isolated(|c| c.inline(std::slice::from_ref(script)));
                }
                return;
            }
            "ssh" => return self.remote_command(args),
            _ => {}
        }
        let shell = SHELLS.contains(&name);
        if !shell && !matches!(name, "source" | ".") && !INTERPRETERS.contains(&name) {
            return;
        }
        match code_source(name, args) {
            Code::None => {}
            Code::Inline(code) if shell => {
                self.isolated(|c| c.inline(std::slice::from_ref(code)));
            }
            Code::Inline(code) => self.foreign_code(code),
            Code::File(file) if downloads(file, self.depth) => self.remote_code(),
            Code::File(file) if file.literal().is_none() || file.guess => self.confirm(
                format!("runs code that is only known then: '{}'", file.text()),
                None,
            ),
            Code::File(file) => {
                self.runs_new_file(file);
            }
            Code::Stdin => match stdin {
                Stdin::Terminal => {}
                Stdin::Download => self.remote_code(),
                Stdin::Text(text) if shell => {
                    self.isolated(|c| c.script(text, Stdin::Terminal));
                }
                Stdin::Text(text) => self.foreign_code(&Word::lit(text)),
                Stdin::File(file) => {
                    self.runs_new_file(file);
                }
                Stdin::Unknown => self.confirm(
                    format!("'{name}' runs text that GiCo cannot read first"),
                    None,
                ),
            },
        }
    }

    /// Python, Node, Perl or Ruby code. GiCo does not parse it.
    fn foreign_code(&mut self, code: &Word) {
        if downloads(code, self.depth) {
            return self.remote_code();
        }
        let text = code.text();
        let risky = [
            "rmtree",
            "remove",
            "unlink",
            "rmdir",
            "rmSync",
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
        ];
        if code.literal().is_none() || risky.iter().any(|word| text.contains(word)) {
            self.confirm(
                "runs code that may change files or start other programs",
                None,
            );
        }
    }

    /// `ssh host command`: the same dangers, on files GiCo cannot see.
    fn remote_command(&mut self, args: &[Word]) {
        let mut i = 0;
        while let Some(word) = args.get(i).filter(|w| w.is_flag()) {
            let text = word.text();
            let takes_value = text.len() == 2 && "iploLRDFJWbcEeImOQSw".contains(&text[1..]);
            i += if takes_value { 2 } else { 1 };
        }
        let command = args.get(i + 1..).unwrap_or_default().to_vec();
        if command.is_empty() {
            return;
        }
        let danger_only = std::mem::replace(&mut self.danger_only, true);
        self.isolated(|c| {
            c.scope.cwd = None;
            c.inline(&command);
        });
        self.danger_only = danger_only;
    }
}
