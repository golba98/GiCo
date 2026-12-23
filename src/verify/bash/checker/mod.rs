//! Walks a parsed command line from left to right and collects the issues.

mod arguments;
mod command;
mod danger;
mod files;
mod macos;

use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

use crate::context::fs::FileEntry;

use super::lexer::{expand_braces, unknown, Part, Word};
use super::parser::{parse, simple_commands, Node, Redirect, MAX_WRAPPER_DEPTH};
use super::programs::{downloads, home, nodes_download, SHELL_VARS};
use super::{Issue, Severity};

/// Where a file created earlier in the same command line comes from.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Origin {
    Built,
    Written,
    Downloaded,
}

#[derive(Debug, Clone, Copy)]
struct Created {
    origin: Origin,
    /// A folder whose contents are unknown.
    tree: bool,
}

/// What a command reads from standard input.
#[derive(Debug, Clone, PartialEq)]
pub(super) enum Stdin {
    Terminal,
    Download,
    Text(String),
    File(Word),
    Unknown,
}

/// What a destructive command would act on.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Target {
    /// A system folder, a home folder, or something above one.
    Protected,
    /// The working directory, or something above it.
    Working,
    Rebuildable,
    Other,
    Unknown,
}

#[derive(Clone, Default)]
struct Scope {
    /// `None` when an earlier `cd` cannot be followed.
    cwd: Option<PathBuf>,
    vars: HashMap<String, Word>,
}

/// Total commands checked for one line, counting each pass of a loop.
const MAX_STEPS: usize = 2_000;

pub(super) struct Checker<'a> {
    known: &'a [FileEntry],
    start: PathBuf,
    scope: Scope,
    created: HashMap<PathBuf, Created>,
    /// An earlier step may have created files GiCo cannot name.
    may_create: Option<Origin>,
    executable: HashSet<PathBuf>,
    /// Paths without symlinks, or None if they cannot be resolved.
    real: RefCell<HashMap<PathBuf, Option<PathBuf>>>,
    functions: HashSet<String>,
    pub(super) issues: Vec<Issue>,
    /// Existing paths the command names, with their real location.
    pub(super) seen: Vec<(PathBuf, PathBuf)>,
    depth: usize,
    pub(super) steps: usize,
    pub(super) max_steps: usize,
    /// A failure is handled, as in `a || b`.
    optional: bool,
    /// Only look for danger; do not check files or programs.
    danger_only: bool,
}

impl<'a> Checker<'a> {
    pub(super) fn new(cwd: &Path, known: &'a [FileEntry]) -> Self {
        Checker {
            known,
            start: cwd.to_path_buf(),
            scope: Scope {
                cwd: Some(cwd.to_path_buf()),
                vars: HashMap::new(),
            },
            created: HashMap::new(),
            may_create: None,
            executable: HashSet::new(),
            real: RefCell::default(),
            functions: HashSet::new(),
            issues: Vec::new(),
            seen: Vec::new(),
            depth: 0,
            steps: 0,
            max_steps: MAX_STEPS,
            optional: false,
            danger_only: false,
        }
    }

    fn report(&mut self, severity: Severity, message: String, suggestion: Option<&str>) {
        if !self.issues.iter().any(|issue| issue.message == message) {
            self.issues.push(Issue {
                severity,
                message,
                suggestion: suggestion.map(str::to_owned),
            });
        }
    }
    pub(super) fn block(&mut self, message: impl Into<String>, suggestion: Option<&str>) {
        self.report(Severity::Error, message.into(), suggestion);
    }
    fn confirm(&mut self, message: impl Into<String>, suggestion: Option<&str>) {
        self.report(Severity::Confirm, message.into(), suggestion);
    }
    fn warn(&mut self, message: impl Into<String>, suggestion: Option<&str>) {
        self.report(Severity::Warning, message.into(), suggestion);
    }

    // --- walking -----------------------------------------------------------

    pub(super) fn script(&mut self, text: &str, stdin: Stdin) {
        self.depth += 1;
        match parse(text, self.depth) {
            Ok(nodes) => self.nodes(&nodes, &stdin),
            Err(reason) => self.unparsed(text, &reason),
        }
        self.depth -= 1;
    }

    /// Run a check whose `cd` and variables do not reach the rest of the line.
    fn isolated(&mut self, check: impl FnOnce(&mut Self)) {
        let scope = self.scope.clone();
        check(self);
        self.scope = scope;
    }

    fn nodes(&mut self, nodes: &[Node], stdin: &Stdin) {
        for node in nodes {
            self.node(node, stdin.clone());
        }
    }

    fn node(&mut self, node: &Node, stdin: Stdin) {
        self.steps += 1;
        if self.steps > self.max_steps {
            return;
        }
        match node {
            Node::Simple(command) => self.simple(command, stdin),
            Node::Optional(body) => {
                let before = std::mem::replace(&mut self.optional, true);
                self.nodes(body, &stdin);
                self.optional = before;
            }
            Node::Pipe(stages) => {
                let mut stdin = stdin;
                for stage in stages {
                    self.isolated(|c| c.node(stage, stdin.clone()));
                    stdin = self.output(stage, &stdin);
                }
            }
            Node::Subshell(body, redirects) => {
                let stdin = self.block_redirects(node, redirects, stdin);
                self.isolated(|c| c.nodes(body, &stdin));
            }
            Node::Group(body, redirects) => {
                let stdin = self.block_redirects(node, redirects, stdin);
                self.nodes(body, &stdin);
            }
            Node::For {
                name,
                items,
                body,
                redirects,
            } => {
                let stdin = self.block_redirects(node, redirects, stdin);
                items.iter().for_each(|item| self.substitutions(item));
                let mut values = self.expand_all(items);
                if values.is_empty() {
                    values.push(unknown(&format!("${name}")));
                }
                for value in values {
                    if self.steps > self.max_steps {
                        break;
                    }
                    self.scope.vars.insert(name.clone(), value);
                    self.nodes(body, &stdin);
                }
            }
            Node::Words(words) => words.iter().for_each(|word| self.substitutions(word)),
            Node::Function(name, body) => {
                let mut commands = Vec::new();
                simple_commands(body, &mut commands);
                let calls = commands
                    .iter()
                    .filter(|c| c.words.first().is_some_and(|w| w.text() == *name))
                    .count();
                if calls > 1 {
                    self.block("fork bomb pattern detected", None);
                }
                self.functions.insert(name.clone());
                self.isolated(|c| c.nodes(body, &Stdin::Unknown));
            }
        }
    }

    /// What the next stage of a pipeline reads.
    fn output(&self, stage: &Node, stdin: &Stdin) -> Stdin {
        if *stdin == Stdin::Download || nodes_download(std::slice::from_ref(stage), self.depth) {
            return Stdin::Download;
        }
        if let Node::Simple(command) = stage {
            let words = self.expand_all(&command.words);
            if matches!(
                words.first().map(Word::text).as_deref(),
                Some("echo" | "printf")
            ) && words.iter().all(|w| w.literal().is_some())
            {
                let text: Vec<_> = words[1..]
                    .iter()
                    .filter(|w| !w.is_flag())
                    .map(Word::text)
                    .collect();
                return Stdin::Text(text.join(" "));
            }
        }
        Stdin::Unknown
    }

    fn block_redirects(&mut self, node: &Node, redirects: &[Redirect], stdin: Stdin) -> Stdin {
        let origin = if nodes_download(std::slice::from_ref(node), self.depth) {
            Origin::Downloaded
        } else {
            Origin::Written
        };
        self.redirects(redirects, origin).unwrap_or(stdin)
    }

    fn redirects(&mut self, redirects: &[Redirect], origin: Origin) -> Option<Stdin> {
        let mut stdin = None;
        for redirect in redirects {
            self.substitutions_fed(&redirect.target, origin);
            if redirect.is_descriptor() {
                continue;
            }
            let target = self.expand(&redirect.target);
            if redirect.writes() {
                self.note(&target);
                if target.scripts().next().is_none() {
                    let truncates = !matches!(redirect.op, ">>" | "&>>" | "<>");
                    self.write(&target, truncates, origin);
                }
            } else if downloads(&target, self.depth) {
                stdin = Some(Stdin::Download);
            } else if redirect.op == "<<<" {
                stdin = Some(match target.literal() {
                    Some(text) => Stdin::Text(text),
                    None => Stdin::Unknown,
                });
            } else if target.literal().is_some() {
                self.note(&target);
                self.require(&target, true);
                stdin = Some(Stdin::File(target));
            } else {
                stdin = Some(Stdin::Unknown);
            }
        }
        stdin
    }

    /// Check the commands inside `$(...)`, backticks, `<(...)` and `>(...)`.
    fn substitutions(&mut self, word: &Word) {
        self.substitutions_fed(word, Origin::Written);
    }

    /// `origin` tells what `>(...)` receives.
    fn substitutions_fed(&mut self, word: &Word, origin: Origin) {
        for part in &word.parts {
            let Part::Sub { script, raw, .. } = part else {
                continue;
            };
            let stdin = match origin {
                _ if !raw.starts_with('>') => Stdin::Terminal,
                Origin::Downloaded => Stdin::Download,
                _ => Stdin::Unknown,
            };
            self.isolated(|c| c.script(script, stdin));
        }
    }

    pub(super) fn unparsed(&mut self, text: &str, reason: &str) {
        self.confirm(
            format!("GiCo cannot check this command: {reason}"),
            Some("read it carefully, or edit it into a simpler form"),
        );
        if self.depth > MAX_WRAPPER_DEPTH + 1 || self.danger_only {
            return;
        }
        // Even without a parse, an obvious catastrophe must not be runnable.
        let mut scan = Checker::new(&self.start, self.known);
        scan.scope = self.scope.clone();
        scan.depth = self.depth;
        scan.danger_only = true;
        // The pieces hold no loops, so every one of them can be checked.
        scan.max_steps = usize::MAX;
        let plain = text.replace("<<", " ").replace(['"', '\'', '\\'], " ");
        for piece in plain.split([';', '|', '&', '(', ')', '\n', '\r', '`']) {
            let mut piece = piece.trim();
            while let Some((first, rest)) = piece.split_once(char::is_whitespace) {
                if !matches!(
                    first,
                    "{" | "!" | "if" | "then" | "elif" | "else" | "while" | "until" | "do" | "$"
                ) {
                    break;
                }
                piece = rest.trim();
            }
            if let Ok(nodes) = parse(piece, 0) {
                scan.nodes(&nodes, &Stdin::Unknown);
            }
        }
        if plain
            .split_whitespace()
            .collect::<String>()
            .contains(":|:&")
        {
            scan.block("fork bomb pattern detected", None);
        }
        for issue in scan.issues {
            if issue.severity == Severity::Error {
                self.report(issue.severity, issue.message, issue.suggestion.as_deref());
            }
        }
    }

    // --- expansion ---------------------------------------------------------

    fn expand(&self, word: &Word) -> Word {
        let mut out = Word {
            parts: Vec::new(),
            quoted: word.quoted,
            guess: word.guess,
        };
        for part in &word.parts {
            match part {
                Part::Lit(text) => out.push(text),
                Part::Home => match home().and_then(|h| h.to_str().map(str::to_owned)) {
                    Some(home) => out.push(&home),
                    None => out.parts.push(Part::Opaque("~".into())),
                },
                Part::Sub { script, .. } if script.trim() == "pwd" => {
                    match self.scope.cwd.as_ref().and_then(|p| p.to_str()) {
                        Some(cwd) => out.push(cwd),
                        None => out.parts.push(part.clone()),
                    }
                }
                Part::Var { name, raw } => {
                    if let Some(value) = self.scope.vars.get(name) {
                        out.guess |= value.guess;
                        for part in &value.parts {
                            match part {
                                Part::Lit(text) => out.push(text),
                                part => out.parts.push(part.clone()),
                            }
                        }
                    } else if name == "PWD" {
                        match self.scope.cwd.as_ref().and_then(|p| p.to_str()) {
                            Some(cwd) => out.push(cwd),
                            None => out.parts.push(Part::Opaque(raw.clone())),
                        }
                    } else if SHELL_VARS.contains(&name.as_str()) {
                        out.parts.push(Part::Opaque(raw.clone()));
                    } else if let Ok(value) = std::env::var(name) {
                        out.push(&value);
                    } else if raw.contains([':', '-', '?']) {
                        out.parts.push(Part::Opaque(raw.clone()));
                    } else {
                        // Unset: the shell puts nothing here, which turns
                        // "$DIR/" into "/".
                        out.guess = true;
                        out.push("");
                    }
                }
                part => out.parts.push(part.clone()),
            }
        }
        out
    }

    /// Expand words the way the shell does: braces, then variables, splitting
    /// unquoted values at spaces.
    fn expand_all(&self, words: &[Word]) -> Vec<Word> {
        let mut out = Vec::new();
        for word in words {
            for word in expand_braces(word) {
                let value = self.expand(&word);
                let from_variable = word.parts.iter().any(|p| matches!(p, Part::Var { .. }));
                match value.literal() {
                    Some(text)
                        if from_variable && !word.quoted && text.contains(char::is_whitespace) =>
                    {
                        out.extend(text.split_whitespace().map(Word::lit));
                    }
                    _ => out.push(value),
                }
            }
        }
        out
    }

    /// The file a word names, when that is certain.
    fn path(&self, word: &Word) -> Option<PathBuf> {
        let text = word.literal().filter(|t| !t.is_empty() && !word.guess)?;
        if text.chars().any(char::is_control) || text.contains("://") {
            return None;
        }
        if text.starts_with('/') {
            return Some(PathBuf::from(text));
        }
        self.scope.cwd.as_ref().map(|cwd| cwd.join(text))
    }

    fn paths(&self, words: &[&Word]) -> Vec<PathBuf> {
        words.iter().filter_map(|word| self.path(word)).collect()
    }

    /// Remember an existing path, to notice if it changes before approval.
    fn note(&mut self, word: &Word) {
        if word.is_flag() || word.text() == "-" {
            return;
        }
        if let Some(path) = self.path(word) {
            if let Ok(real) = crate::platform::canonicalize(&path) {
                if !self.seen.iter().any(|(seen, _)| *seen == path) {
                    self.seen.push((path, real));
                }
            }
        }
    }
}
