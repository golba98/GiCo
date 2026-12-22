//! Post-generation command verification.
//!
//! A tokenizer that remembers quoting feeds a small recursive shell parser. The
//! checker then walks the commands from left to right, following `cd` and the
//! files earlier steps create. Every command gets a verdict:
//!
//! - [`Verdict::Valid`]   — no issues; Enter may execute it.
//! - [`Verdict::Warning`] — worth a note; Enter may execute it.
//! - [`Verdict::Confirm`] — destructive, or not fully checkable; needs a typed `yes`.
//! - [`Verdict::Blocked`] — must never be executed.
//!
//! Verification never executes anything.

use std::collections::{HashMap, HashSet};
use std::path::{Component, Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::context::env;
use crate::context::fs::FileEntry;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Severity {
    Error,
    Confirm,
    Warning,
    Info,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub enum Verdict {
    Valid,
    Warning,
    Confirm,
    Blocked,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Issue {
    pub severity: Severity,
    pub message: String,
    pub suggestion: Option<String>,
}

impl Issue {
    /// True for a problem that a model can usually correct once it is told.
    pub(crate) fn repairable(&self) -> bool {
        [
            "does not address the request",
            "irrelevant to the request",
            "requested literal file",
            "file not found",
            "path does not exist",
            "missing required operand",
            "unquoted working directory",
        ]
        .iter()
        .any(|problem| self.message.contains(problem))
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Report {
    pub command: String,
    pub issues: Vec<Issue>,
}

impl Report {
    fn with(&self, severity: Severity) -> Vec<&Issue> {
        self.issues
            .iter()
            .filter(|i| i.severity == severity)
            .collect()
    }
    pub fn has_errors(&self) -> bool {
        !self.errors().is_empty()
    }
    pub fn errors(&self) -> Vec<&Issue> {
        self.with(Severity::Error)
    }
    pub fn confirmations(&self) -> Vec<&Issue> {
        self.with(Severity::Confirm)
    }
    pub fn warnings(&self) -> Vec<&Issue> {
        self.with(Severity::Warning)
    }
    pub fn verdict(&self) -> Verdict {
        if self.has_errors() {
            Verdict::Blocked
        } else if !self.confirmations().is_empty() {
            Verdict::Confirm
        } else if !self.warnings().is_empty() {
            Verdict::Warning
        } else {
            Verdict::Valid
        }
    }
}

// ---------------------------------------------------------------------------
// Tokenizer
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq)]
enum Part {
    /// Text with quotes and escapes resolved.
    Lit(String),
    /// An unquoted `*`, `?` or `[`.
    Glob(char),
    /// An unquoted leading `~`.
    Home,
    /// `$NAME` or `${NAME}`.
    Var { name: String, raw: String },
    /// `$(...)`, backticks, `<(...)` or `>(...)`.
    Sub {
        script: String,
        raw: String,
        quoted: bool,
    },
    /// `{a,b}`
    Brace(Vec<String>),
    /// Any other expansion. Its value is unknown.
    Opaque(String),
}

#[derive(Debug, Clone, Default, PartialEq)]
struct Word {
    parts: Vec<Part>,
    quoted: bool,
    /// An unset variable was replaced by nothing.
    guess: bool,
}

/// A word whose value is only known when the command runs.
fn unknown(text: &str) -> Word {
    Word {
        parts: vec![Part::Opaque(text.to_owned())],
        ..Word::default()
    }
}

/// Plain text outside quotes, with its patterns and a leading `~`.
fn unquoted_parts(text: &str) -> Vec<Part> {
    let mut word = Word::default();
    for (i, c) in text.char_indices() {
        match c {
            '~' if i == 0 && matches!(text.as_bytes().get(1), None | Some(b'/')) => {
                word.parts.push(Part::Home);
            }
            '*' | '?' | '[' => word.parts.push(Part::Glob(c)),
            c => word.push(c.encode_utf8(&mut [0; 4])),
        }
    }
    word.parts
}

/// `src/{a,b}` as `src/a src/b`.
fn expand_braces(word: &Word) -> Vec<Word> {
    let mut count = 1usize;
    for part in &word.parts {
        if let Part::Brace(choices) = part {
            count = count.saturating_mul(choices.len());
        }
    }
    if count == 1 {
        return vec![word.clone()];
    }
    if count > 64 {
        // Too many to check one by one.
        return vec![unknown(&word.text())];
    }
    let mut words = vec![Word {
        parts: Vec::new(),
        ..word.clone()
    }];
    for part in &word.parts {
        let choices: Vec<Vec<Part>> = match part {
            Part::Brace(choices) => choices.iter().map(|c| unquoted_parts(c)).collect(),
            part => vec![vec![part.clone()]],
        };
        words = words
            .iter()
            .flat_map(|word| {
                choices.iter().map(|choice| {
                    let mut word = word.clone();
                    word.parts.extend(choice.iter().cloned());
                    word
                })
            })
            .collect();
    }
    words
}

impl Word {
    fn lit(text: &str) -> Self {
        Word {
            parts: vec![Part::Lit(text.to_owned())],
            quoted: true,
            guess: false,
        }
    }

    fn push(&mut self, text: &str) {
        if let Some(Part::Lit(last)) = self.parts.last_mut() {
            last.push_str(text);
        } else {
            self.parts.push(Part::Lit(text.to_owned()));
        }
    }

    fn is_empty(&self) -> bool {
        self.parts.is_empty() && !self.quoted
    }

    /// The word as written, without its quotes.
    fn text(&self) -> String {
        self.parts
            .iter()
            .map(|part| match part {
                Part::Lit(s) | Part::Opaque(s) => s.clone(),
                Part::Glob(c) => c.to_string(),
                Part::Home => "~".to_owned(),
                Part::Brace(choices) => format!("{{{}}}", choices.join(",")),
                Part::Var { raw, .. } | Part::Sub { raw, .. } => raw.clone(),
            })
            .collect()
    }

    /// The word when it is plain unquoted text, such as a shell keyword.
    fn bare(&self) -> Option<&str> {
        match self.parts.as_slice() {
            [Part::Lit(text)] if !self.quoted => Some(text),
            _ => None,
        }
    }

    /// The value, when all of it is known.
    fn literal(&self) -> Option<String> {
        self.parts
            .iter()
            .map(|part| match part {
                Part::Lit(text) => Some(text.as_str()),
                _ => None,
            })
            .collect()
    }

    fn has_literal(&self) -> bool {
        self.parts
            .iter()
            .any(|p| matches!(p, Part::Lit(text) if !text.is_empty()))
    }

    fn strip_prefix(&self, prefix: &str) -> Option<Word> {
        let Some(Part::Lit(first)) = self.parts.first() else {
            return None;
        };
        let rest = first.strip_prefix(prefix)?.to_owned();
        let mut word = self.clone();
        word.parts[0] = Part::Lit(rest);
        Some(word)
    }

    fn has_glob(&self) -> bool {
        self.parts.iter().any(|p| matches!(p, Part::Glob(_)))
    }

    fn is_flag(&self) -> bool {
        let text = self.text();
        text.starts_with('-') && text.len() > 1
    }

    fn scripts(&self) -> impl Iterator<Item = &str> {
        self.parts.iter().filter_map(|p| match p {
            Part::Sub { script, .. } => Some(script.as_str()),
            _ => None,
        })
    }

    /// Split `NAME=value` at the first `=`.
    fn assignment(&self) -> Option<(String, Word)> {
        let Some(Part::Lit(first)) = self.parts.first() else {
            return None;
        };
        if !is_env_assignment(first) {
            return None;
        }
        let (name, rest) = first.split_once('=')?;
        let mut value = Word {
            parts: Vec::new(),
            quoted: true,
            guess: self.guess,
        };
        if !rest.is_empty() {
            value.push(rest);
        }
        value.parts.extend(self.parts[1..].iter().cloned());
        Some((name.trim_end_matches('+').to_owned(), value))
    }
}

#[derive(Debug, Clone, PartialEq)]
enum Tok {
    Word(Word),
    Op(&'static str),
    Redirect(&'static str),
    /// `(( ... ))`
    Arithmetic,
}

const OPS: &[&str] = &[";;", "&&", "||", "|&", ";", "&", "|", "(", ")"];
/// Longest first. A leading file descriptor number is dropped.
const REDIRECTS: &[&str] = &[
    "&>>", "<<<", "&>", "<<", ">>", ">&", ">|", "<&", "<>", ">", "<",
];

/// Inside `{a,b}`, these need more than splitting at commas.
const BRACE_SPECIAL: [char; 6] = ['{', '$', '`', '\'', '"', '\\'];

struct Lexer {
    chars: Vec<char>,
    i: usize,
}

/// Tokenize a command line. Returns a readable reason for syntax GiCo does not
/// understand.
fn lex(input: &str) -> Result<Vec<Tok>, String> {
    if input.len() > 16_384 || input.chars().any(|c| c.is_control() && c != '\t') {
        return Err("it is too long, or spans several lines".into());
    }
    let mut lexer = Lexer {
        chars: input.chars().collect(),
        i: 0,
    };
    let mut toks = Vec::new();
    while let Some(c) = lexer.peek(0) {
        if c.is_whitespace() {
            lexer.i += 1;
        } else if c == '#' {
            break;
        } else if let Some(end) = lexer.arithmetic(toks.last()) {
            toks.push(Tok::Arithmetic);
            lexer.i = end;
        } else if let Some(op) = lexer.redirect() {
            if op == "<<" {
                return Err("heredocs (<<) are not supported".into());
            }
            toks.push(Tok::Redirect(op));
        } else if let Some(op) = OPS.iter().find(|op| lexer.at(op)) {
            lexer.i += op.len();
            toks.push(Tok::Op(op));
        } else {
            let word = lexer.word()?;
            // `2>file`: the number names a descriptor, it is not an argument.
            let descriptor = matches!(lexer.peek(0), Some('<' | '>'))
                && !lexer.process_substitution()
                && word
                    .bare()
                    .is_some_and(|w| w.chars().all(|c| c.is_ascii_digit()));
            if !descriptor {
                toks.push(Tok::Word(word));
            }
        }
    }
    Ok(toks)
}

impl Lexer {
    fn peek(&self, offset: usize) -> Option<char> {
        self.chars.get(self.i + offset).copied()
    }

    fn at(&self, text: &str) -> bool {
        text.chars()
            .enumerate()
            .all(|(k, c)| self.peek(k) == Some(c))
    }

    fn slice(&self, from: usize, to: usize) -> String {
        self.chars[from..to].iter().collect()
    }

    fn process_substitution(&self) -> bool {
        matches!(self.peek(0), Some('<' | '>')) && self.peek(1) == Some('(')
    }

    fn redirect(&mut self) -> Option<&'static str> {
        if self.process_substitution() {
            return None;
        }
        let op = REDIRECTS.iter().find(|op| self.at(op))?;
        self.i += op.len();
        Some(op)
    }

    /// `(( i += 1 ))` at the start of a command. Anything that could be a
    /// nested subshell instead is left to the parser.
    fn arithmetic(&self, previous: Option<&Tok>) -> Option<usize> {
        let in_for = matches!(previous, Some(Tok::Word(w)) if w.bare() == Some("for"));
        if !self.at("((") || matches!(previous, Some(Tok::Word(_))) && !in_for {
            return None;
        }
        let window = &self.chars[..self.chars.len().min(self.i + 256)];
        let (inner, end) = read_balanced(window, self.i + 1).ok()?;
        let body = inner.strip_prefix('(')?.strip_suffix(')')?;
        let symbols = "_$+-*/%=<>!&|^~?:,[]() \t";
        let words: Vec<_> = body.split_whitespace().collect();
        let command_like = words.windows(2).any(|pair| {
            pair[0].ends_with(|c: char| c.is_alphanumeric())
                && pair[1]
                    .trim_start_matches('-')
                    .starts_with(|c: char| c.is_alphabetic() || c == '/' || c == '~')
        });
        (!command_like
            && body.contains(['=', '<', '>', '+', '-', '*', '%'])
            && body
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || symbols.contains(c) || in_for && c == ';'))
        .then_some(end)
    }

    fn word(&mut self) -> Result<Word, String> {
        let mut word = Word::default();
        while let Some(c) = self.peek(0) {
            match c {
                '<' | '>' if self.process_substitution() => {
                    let start = self.i;
                    let (script, end) = read_balanced(&self.chars, self.i + 2)?;
                    self.i = end;
                    word.parts.push(Part::Sub {
                        script,
                        raw: self.slice(start, end),
                        quoted: true,
                    });
                }
                c if c.is_whitespace() || ";|&()<>".contains(c) => break,
                '\'' => {
                    word.quoted = true;
                    let start = self.i + 1;
                    self.i = start;
                    while self.peek(0).ok_or("unterminated quote")? != '\'' {
                        self.i += 1;
                    }
                    word.push(&self.slice(start, self.i));
                    self.i += 1;
                }
                '"' => self.double_quoted(&mut word)?,
                '\\' => {
                    word.quoted = true;
                    let escaped = self.peek(1).ok_or("trailing backslash")?;
                    word.push(&escaped.to_string());
                    self.i += 2;
                }
                '$' => self.dollar(&mut word, false)?,
                '`' => self.backtick(&mut word, false)?,
                '*' | '?' | '[' => {
                    word.parts.push(Part::Glob(c));
                    self.i += 1;
                }
                '~' if self.tilde_expands(&word) => {
                    self.i += 1;
                    if self
                        .peek(0)
                        .is_none_or(|c| c == '/' || c.is_whitespace() || ";|&()<>".contains(c))
                    {
                        word.parts.push(Part::Home);
                    } else {
                        // `~someone` is another account's home.
                        word.parts.push(Part::Opaque("~".into()));
                    }
                }
                '{' => match self.brace_expansion() {
                    Some(end) => {
                        let inner = self.slice(self.i + 1, end - 1);
                        word.parts
                            .push(if inner.contains(',') && !inner.contains(BRACE_SPECIAL) {
                                Part::Brace(inner.split(',').map(str::to_owned).collect())
                            } else {
                                Part::Opaque(self.slice(self.i, end))
                            });
                        self.i = end;
                    }
                    None => {
                        word.push("{");
                        self.i += 1;
                    }
                },
                c => {
                    word.push(&c.to_string());
                    self.i += 1;
                }
            }
        }
        // `[ -f x ]` and `[[ ... ]]` are commands, not patterns.
        let text = word.text();
        if !word.quoted && matches!(text.as_str(), "[" | "[[") {
            word.parts = vec![Part::Lit(text)];
        }
        Ok(word)
    }

    fn tilde_expands(&self, word: &Word) -> bool {
        word.is_empty()
            || matches!(word.parts.as_slice(), [Part::Lit(s)]
                if !word.quoted && s.ends_with('=') && is_env_assignment(s))
    }

    /// End of `{a,b}` or `{1..9}` starting here.
    fn brace_expansion(&self) -> Option<usize> {
        let mut depth = 0usize;
        let mut list = false;
        for k in self.i..self.chars.len() {
            match self.chars[k] {
                c if c.is_whitespace() || ";|&<>()".contains(c) => return None,
                '{' => depth += 1,
                ',' => list = true,
                '.' if self.chars.get(k + 1) == Some(&'.') => list = true,
                '}' => {
                    depth -= 1;
                    if depth == 0 {
                        return list.then_some(k + 1);
                    }
                }
                _ => {}
            }
        }
        None
    }

    fn double_quoted(&mut self, word: &mut Word) -> Result<(), String> {
        word.quoted = true;
        self.i += 1;
        loop {
            match self.peek(0).ok_or("unterminated quote")? {
                '"' => {
                    self.i += 1;
                    return Ok(());
                }
                '\\' => {
                    let next = self.peek(1).ok_or("unterminated quote")?;
                    if !"$`\"\\".contains(next) {
                        word.push("\\");
                    }
                    word.push(&next.to_string());
                    self.i += 2;
                }
                '$' => self.dollar(word, true)?,
                '`' => self.backtick(word, true)?,
                c => {
                    word.push(&c.to_string());
                    self.i += 1;
                }
            }
        }
    }

    fn backtick(&mut self, word: &mut Word, quoted: bool) -> Result<(), String> {
        let start = self.i;
        self.i += 1;
        while self.peek(0).ok_or("unterminated backtick substitution")? != '`' {
            self.i += if self.peek(0) == Some('\\') { 2 } else { 1 };
        }
        self.i += 1;
        word.parts.push(Part::Sub {
            script: self.slice(start + 1, self.i - 1).replace("\\`", "`"),
            raw: self.slice(start, self.i),
            quoted,
        });
        Ok(())
    }

    fn dollar(&mut self, word: &mut Word, quoted: bool) -> Result<(), String> {
        let start = self.i;
        match self.peek(1) {
            Some('(') => {
                let (script, end) = read_balanced(&self.chars, self.i + 2)?;
                self.i = end;
                let raw = self.slice(start, end);
                let inner: Vec<char> = script.chars().collect();
                let arithmetic = script.starts_with('(')
                    && !script.contains("$(")
                    && !script.contains('`')
                    && read_balanced(&inner, 1).is_ok_and(|(_, end)| end == inner.len());
                word.parts.push(if arithmetic {
                    Part::Opaque(raw)
                } else {
                    Part::Sub {
                        script,
                        raw,
                        quoted,
                    }
                });
            }
            Some('{') => {
                let mut end = self.i + 2;
                let mut depth = 1usize;
                while depth > 0 {
                    match self.chars.get(end).ok_or("unterminated ${...}")? {
                        '{' => depth += 1,
                        '}' => depth -= 1,
                        _ => {}
                    }
                    end += 1;
                }
                let inner = self.slice(self.i + 2, end - 1);
                if inner.contains("$(") || inner.contains('`') {
                    return Err("a command is hidden inside ${...}".into());
                }
                self.i = end;
                let raw = self.slice(start, end);
                let name = inner.split([':', '-', '?']).next().unwrap_or(&inner);
                word.parts.push(if is_name(name) {
                    Part::Var {
                        name: name.to_owned(),
                        raw,
                    }
                } else {
                    Part::Opaque(raw)
                });
            }
            Some('\'') if !quoted => {
                self.i += 2;
                while self.peek(0).ok_or("unterminated quote")? != '\'' {
                    self.i += if self.peek(0) == Some('\\') { 2 } else { 1 };
                }
                let body = self.slice(start + 2, self.i);
                self.i += 1;
                word.quoted = true;
                if body.contains('\\') {
                    word.parts.push(Part::Opaque(self.slice(start, self.i)));
                } else {
                    word.push(&body);
                }
            }
            Some('"') if !quoted => self.i += 1,
            Some(c) if c.is_ascii_alphabetic() || c == '_' => {
                self.i += 1;
                while self
                    .peek(0)
                    .is_some_and(|c| c.is_ascii_alphanumeric() || c == '_')
                {
                    self.i += 1;
                }
                word.parts.push(Part::Var {
                    name: self.slice(start + 1, self.i),
                    raw: self.slice(start, self.i),
                });
            }
            Some(c) if c.is_ascii_digit() || "@*#?$!-".contains(c) => {
                self.i += 2;
                word.parts.push(Part::Opaque(self.slice(start, self.i)));
            }
            _ => {
                word.push("$");
                self.i += 1;
            }
        }
        Ok(())
    }
}

/// Read a balanced (...) region starting just after the opening paren.
/// Returns (inner_text, index_after_closing_paren).
fn read_balanced(chars: &[char], start: usize) -> Result<(String, usize), String> {
    let mut i = start;
    let mut open = 1usize;
    let mut quote = None;
    while let Some(&c) = chars.get(i) {
        match (quote, c) {
            (Some('\''), '\'') | (Some('"'), '"') => quote = None,
            (Some('\''), _) => {}
            (_, '\\') => i += 1,
            (Some(_), _) => {}
            (None, '\'' | '"') => quote = Some(c),
            (None, '(') => open += 1,
            (None, ')') => {
                open -= 1;
                if open == 0 {
                    return Ok((chars[start..i].iter().collect(), i + 1));
                }
            }
            _ => {}
        }
        i += 1;
    }
    Err("unterminated quote or bracket inside a substitution".into())
}

/// Split a single literal command without shell expansion or control operators.
pub(crate) fn literal_words(command: &str) -> Option<Vec<String>> {
    let mut quote = None;
    let mut chars = command.chars();
    while let Some(c) = chars.next() {
        if c.is_control() {
            return None;
        }
        match (quote, c) {
            (Some('\''), '\'') | (Some('"'), '"') => quote = None,
            (Some('\''), _) => {}
            (_, '\\') => {
                if chars.next()?.is_control() {
                    return None;
                }
            }
            (Some('"'), '$' | '\x60') => return None,
            (None, '\'' | '"') => quote = Some(c),
            (
                None,
                '$' | '\x60' | '&' | '|' | ';' | '<' | '>' | '(' | ')' | '~' | '*' | '?' | '['
                | ']' | '{' | '}' | '!' | '#',
            ) => return None,
            _ => {}
        }
    }
    quote.is_none().then(|| shlex::split(command)).flatten()
}

pub fn navigation_target(command: &str, cwd: &Path) -> Option<PathBuf> {
    let words = literal_words(command)?;
    let [program, destination] = words.as_slice() else {
        return None;
    };
    if program != "cd" || destination.is_empty() || destination.starts_with('-') {
        return None;
    }
    cwd.join(destination).canonicalize().ok().filter(|path| {
        path.is_dir()
            && path
                .to_str()
                .is_some_and(|path| !path.chars().any(char::is_control))
    })
}

/// Quote-aware tokenizer (words only, operators kept).
pub fn tokenize(command: &str) -> Vec<String> {
    match lex(command) {
        Ok(toks) => toks
            .into_iter()
            .map(|tok| match tok {
                Tok::Word(word) => word.text(),
                Tok::Op(op) | Tok::Redirect(op) => op.to_string(),
                Tok::Arithmetic => "((".to_string(),
            })
            .collect(),
        Err(_) => command.split_whitespace().map(|s| s.to_string()).collect(),
    }
}

fn is_name(text: &str) -> bool {
    text.starts_with(|c: char| c.is_ascii_alphabetic() || c == '_')
        && text.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
}

fn is_env_assignment(word: &str) -> bool {
    word.split_once('=')
        .is_some_and(|(name, _)| is_name(name.strip_suffix('+').unwrap_or(name)))
}

// ---------------------------------------------------------------------------
// Parser: tokens -> commands
// ---------------------------------------------------------------------------

#[derive(Debug)]
struct Redirect {
    op: &'static str,
    target: Word,
}

impl Redirect {
    /// `2>&1` and `>&-` move descriptors. No file is involved.
    fn is_descriptor(&self) -> bool {
        self.op.ends_with('&')
            && self
                .target
                .bare()
                .is_some_and(|t| t.chars().all(|c| c.is_ascii_digit() || c == '-'))
    }
    fn writes(&self) -> bool {
        self.op.contains('>') && !self.is_descriptor()
    }
}

#[derive(Debug, Default)]
struct Simple {
    assignments: Vec<(String, Word)>,
    words: Vec<Word>,
    redirects: Vec<Redirect>,
}

#[derive(Debug)]
enum Node {
    Simple(Simple),
    Pipe(Vec<Node>),
    /// The left side of `||`, where failing is expected.
    Optional(Vec<Node>),
    /// `( ... )`: directory changes stay inside.
    Subshell(Vec<Node>, Vec<Redirect>),
    /// `{ }`, `if`, `while` and `case`, reduced to the commands they may run.
    Group(Vec<Node>, Vec<Redirect>),
    For {
        name: String,
        items: Vec<Word>,
        body: Vec<Node>,
        redirects: Vec<Redirect>,
    },
    /// Words that are evaluated but not run, as in `[[ ... ]]`.
    Words(Vec<Word>),
    Function(String, Vec<Node>),
}

/// Maximum nesting depth for every kind of bracket, block, substitution and
/// wrapper together. Mirrors Codex's MAX_DANGEROUS_COMMAND_WRAPPER_DEPTH so
/// hostile nesting is refused instead of recursing without bound (see NOTICE.md).
const MAX_WRAPPER_DEPTH: usize = 8;
const TOO_DEEP: &str = "its brackets or wrappers are nested too deeply";

struct Parser<'a> {
    toks: &'a [Tok],
    i: usize,
    depth: usize,
}

fn parse(script: &str, depth: usize) -> Result<Vec<Node>, String> {
    if depth > MAX_WRAPPER_DEPTH {
        return Err(TOO_DEEP.into());
    }
    let toks = lex(script)?;
    let mut parser = Parser {
        toks: &toks,
        i: 0,
        depth,
    };
    let nodes = parser.list(&[])?;
    if parser.i < toks.len() {
        return Err(parser.unexpected());
    }
    Ok(nodes)
}

impl Parser<'_> {
    fn unexpected(&self) -> String {
        match self.toks.get(self.i) {
            Some(Tok::Word(w)) => format!("unexpected '{}'", w.text()),
            Some(Tok::Op(op) | Tok::Redirect(op)) => format!("unexpected '{op}'"),
            Some(Tok::Arithmetic) => "unexpected '(('".into(),
            None => "it ends too early".into(),
        }
    }

    fn keyword(&self) -> Option<&str> {
        match self.toks.get(self.i) {
            Some(Tok::Word(w)) => w.bare(),
            _ => None,
        }
    }

    fn is_op(&self, op: &str) -> bool {
        matches!(self.toks.get(self.i), Some(Tok::Op(o)) if *o == op)
    }

    fn eat_op(&mut self, op: &str) -> bool {
        let found = self.is_op(op);
        self.i += usize::from(found);
        found
    }

    fn eat(&mut self, keyword: &str) -> bool {
        let found = self.keyword() == Some(keyword);
        self.i += usize::from(found);
        found
    }

    fn expect(&mut self, keyword: &str) -> Result<(), String> {
        if self.eat(keyword) {
            Ok(())
        } else {
            Err(format!("missing '{keyword}'"))
        }
    }

    fn word(&mut self) -> Result<Word, String> {
        match self.toks.get(self.i) {
            Some(Tok::Word(w)) => {
                self.i += 1;
                Ok(w.clone())
            }
            _ => Err(self.unexpected()),
        }
    }

    fn list(&mut self, stops: &[&str]) -> Result<Vec<Node>, String> {
        let mut nodes = Vec::new();
        // Where the current `&&` / `||` chain starts.
        let mut chain = 0;
        loop {
            let stopped = self.keyword().is_some_and(|k| stops.contains(&k));
            if self.i >= self.toks.len() || stopped || self.is_op(")") || self.is_op(";;") {
                return Ok(nodes);
            }
            nodes.push(self.pipeline()?);
            let or = self.eat_op("||");
            if or {
                let handled = nodes.split_off(chain);
                nodes.push(Node::Optional(handled));
            }
            if or || self.eat_op("&&") {
                if self.i >= self.toks.len() {
                    return Err(self.unexpected());
                }
                continue;
            }
            chain = nodes.len();
            if !self.eat_op(";") && !self.eat_op("&") {
                if self.i < self.toks.len() && !self.is_op(")") && !self.is_op(";;") {
                    return Err(self.unexpected());
                }
                return Ok(nodes);
            }
        }
    }

    fn pipeline(&mut self) -> Result<Node, String> {
        while self.eat("!") {}
        if self.keyword() == Some("time") && matches!(self.toks.get(self.i + 1), Some(Tok::Op("(")))
        {
            self.i += 1;
        }
        let mut stages = vec![self.command()?];
        while self.eat_op("|") || self.eat_op("|&") {
            stages.push(self.command()?);
        }
        Ok(if stages.len() == 1 {
            stages.remove(0)
        } else {
            Node::Pipe(stages)
        })
    }

    fn command(&mut self) -> Result<Node, String> {
        self.depth += 1;
        if self.depth > MAX_WRAPPER_DEPTH + 1 {
            return Err(TOO_DEEP.into());
        }
        let node = self.command_body();
        self.depth -= 1;
        node
    }

    fn command_body(&mut self) -> Result<Node, String> {
        if self.eat_op("(") {
            let body = self.list(&[])?;
            if !self.eat_op(")") || body.is_empty() {
                return Err("unbalanced parentheses".into());
            }
            return Ok(Node::Subshell(body, self.redirects()?));
        }
        if self.toks.get(self.i) == Some(&Tok::Arithmetic) {
            self.i += 1;
            return Ok(Node::Words(Vec::new()));
        }
        let mut body = Vec::new();
        match self.keyword().unwrap_or("").to_owned().as_str() {
            "{" => {
                self.i += 1;
                body = self.list(&["}"])?;
                self.expect("}")?;
            }
            "if" => {
                self.i += 1;
                body = self.list(&["then"])?;
                self.expect("then")?;
                loop {
                    body.extend(self.list(&["elif", "else", "fi"])?);
                    if self.eat("elif") {
                        body.extend(self.list(&["then"])?);
                        self.expect("then")?;
                    } else if !self.eat("else") {
                        break;
                    }
                }
                self.expect("fi")?;
            }
            "while" | "until" => {
                self.i += 1;
                body = self.list(&["do"])?;
                self.block(&mut body)?;
            }
            "for" => return self.for_loop(),
            "case" => {
                self.i += 1;
                body.push(Node::Words(vec![self.word()?]));
                self.expect("in")?;
                while !self.eat("esac") {
                    self.eat_op("(");
                    while !self.eat_op(")") {
                        if !self.eat_op("|") {
                            self.word()?;
                        }
                    }
                    body.extend(self.list(&["esac"])?);
                    if !self.eat_op(";;") && self.keyword() != Some("esac") {
                        return Err("missing 'esac'".into());
                    }
                }
            }
            "[[" => {
                let mut words = Vec::new();
                while !self.eat("]]") {
                    if let Tok::Word(w) = self.toks.get(self.i).ok_or("missing ']]'")? {
                        words.push(w.clone());
                    }
                    self.i += 1;
                }
                return Ok(Node::Words(words));
            }
            "function" => {
                self.i += 1;
                let name = self.word()?.text();
                if self.eat_op("(") && !self.eat_op(")") {
                    return Err(self.unexpected());
                }
                return Ok(Node::Function(name, vec![self.command()?]));
            }
            word @ ("select" | "coproc") => return Err(format!("'{word}' is not supported")),
            "then" | "do" | "done" | "fi" | "esac" | "elif" | "else" | "}" | "]]" => {
                return Err(self.unexpected())
            }
            _ => return self.simple(),
        }
        Ok(Node::Group(body, self.redirects()?))
    }

    fn block(&mut self, body: &mut Vec<Node>) -> Result<(), String> {
        self.expect("do")?;
        body.extend(self.list(&["done"])?);
        self.expect("done")
    }

    fn for_loop(&mut self) -> Result<Node, String> {
        self.i += 1;
        let mut items = Vec::new();
        let mut name = String::new();
        if self.toks.get(self.i) == Some(&Tok::Arithmetic) {
            self.i += 1;
        } else {
            name = self.word()?.text();
            if self.eat("in") {
                while let Some(Tok::Word(word)) = self.toks.get(self.i) {
                    items.push(word.clone());
                    self.i += 1;
                }
            }
        }
        self.eat_op(";");
        let mut body = Vec::new();
        self.block(&mut body)?;
        Ok(Node::For {
            name,
            items,
            body,
            redirects: self.redirects()?,
        })
    }

    fn redirects(&mut self) -> Result<Vec<Redirect>, String> {
        let mut found = Vec::new();
        while let Some(Tok::Redirect(op)) = self.toks.get(self.i) {
            self.i += 1;
            let target = self
                .word()
                .map_err(|_| format!("redirect '{op}' is missing a target"))?;
            found.push(Redirect { op, target });
        }
        Ok(found)
    }

    fn simple(&mut self) -> Result<Node, String> {
        let mut simple = Simple::default();
        let start = self.i;
        loop {
            match self.toks.get(self.i) {
                Some(Tok::Redirect(_)) => simple.redirects.extend(self.redirects()?),
                Some(Tok::Word(word)) => {
                    self.i += 1;
                    match word.assignment().filter(|_| simple.words.is_empty()) {
                        Some(assignment) => simple.assignments.push(assignment),
                        None => simple.words.push(word.clone()),
                    }
                }
                Some(Tok::Op("(")) if self.i == start + 1 && simple.words.len() == 1 => {
                    self.i += 1;
                    if !self.eat_op(")") {
                        return Err(self.unexpected());
                    }
                    return Ok(Node::Function(
                        simple.words[0].text(),
                        vec![self.command()?],
                    ));
                }
                Some(Tok::Op("(")) => return Err(self.unexpected()),
                _ if self.i == start => return Err(self.unexpected()),
                _ => return Ok(Node::Simple(simple)),
            }
        }
    }
}

/// Every plain command in a parsed line, in order, including nested ones.
fn simple_commands<'a>(nodes: &'a [Node], found: &mut Vec<&'a Simple>) {
    for node in nodes {
        match node {
            Node::Simple(simple) => found.push(simple),
            Node::Pipe(body)
            | Node::Optional(body)
            | Node::Subshell(body, _)
            | Node::Group(body, _)
            | Node::For { body, .. }
            | Node::Function(_, body) => simple_commands(body, found),
            Node::Words(_) => {}
        }
    }
}

// ---------------------------------------------------------------------------
// What GiCo knows about programs
// ---------------------------------------------------------------------------

const SHELLS: &[&str] = &["sh", "bash", "zsh", "dash", "ksh", "ash", "fish"];
const INTERPRETERS: &[&str] = &[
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

/// Commands that destroy something other than a named file. Every word must
/// appear among the arguments.
const CONFIRM_WORDS: &[(&str, &[&str])] = &[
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
const REBUILDABLE: &[&str] = &[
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

const SYSTEM_DIRS: &[&str] = &[
    "/", "/bin", "/boot", "/dev", "/etc", "/home", "/lib", "/lib32", "/lib64", "/media", "/mnt",
    "/opt", "/proc", "/root", "/run", "/sbin", "/snap", "/srv", "/sys", "/usr", "/var", "/var/lib",
];

/// Variables the shell sets itself, so their value is unknown here.
const SHELL_VARS: &[&str] = &[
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
enum Operands {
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

struct Usage {
    operands: Operands,
    /// Options whose separate value is not a path.
    text: &'static [&'static str],
    /// Options whose separate value must exist.
    input: &'static [&'static str],
    /// Options whose separate value is created.
    output: &'static [&'static str],
    /// It may create files GiCo cannot predict.
    creates: bool,
}

fn usage(program: &str) -> Usage {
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
        "sed" => of(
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

fn base_name(program: &str) -> &str {
    program.rsplit('/').next().unwrap_or(program)
}

/// The command behind `sudo`, `env`, `nohup` and similar wrappers.
#[derive(Default)]
struct Unwrapped {
    wrappers: Vec<String>,
    words: Vec<Word>,
    /// Command text given as one argument, as in `env -S "..."`.
    script: Option<Word>,
}

fn unwrap(words: &[Word]) -> Unwrapped {
    let mut found = Unwrapped::default();
    let mut words = words;
    while let Some(first) = words.first() {
        let name = base_name(&first.text()).to_owned();
        let Some((_, value_options, operands)) = WRAPPERS.iter().find(|(w, ..)| *w == name) else {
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

fn is_download(command: &Simple, depth: usize) -> bool {
    let words = unwrap(&command.words).words;
    words
        .first()
        .is_some_and(|w| DOWNLOADERS.contains(&base_name(&w.text())))
        || command.words.iter().any(|w| downloads(w, depth))
}

/// Does expanding this word fetch something from the network?
fn downloads(word: &Word, depth: usize) -> bool {
    word.scripts().any(|script| match parse(script, depth + 1) {
        Ok(nodes) => nodes_download(&nodes, depth + 1),
        Err(_) => script.contains("curl") || script.contains("wget"),
    })
}

fn nodes_download(nodes: &[Node], depth: usize) -> bool {
    let mut commands = Vec::new();
    simple_commands(nodes, &mut commands);
    commands.iter().any(|c| is_download(c, depth))
}

/// Resolve `.` and `..` without touching the filesystem.
fn normalize(path: &Path) -> PathBuf {
    let mut out = PathBuf::from("/");
    for part in path.components() {
        match part {
            Component::Normal(name) => out.push(name),
            Component::ParentDir => {
                out.pop();
            }
            _ => {}
        }
    }
    out
}

fn home() -> Option<PathBuf> {
    std::env::var_os("HOME")
        .map(PathBuf::from)
        .filter(|home| home.is_absolute())
}

/// A folder the system needs, or one that holds every home folder.
fn is_system_dir(path: &Path) -> bool {
    SYSTEM_DIRS.iter().any(|dir| path == Path::new(dir))
        || path
            .parent()
            .is_some_and(|p| p == Path::new("/usr") || p == Path::new("/home"))
        || ["/boot", "/dev", "/proc", "/sys"]
            .iter()
            .any(|dir| path.starts_with(dir) && !path.starts_with("/dev/shm/"))
}

/// The home folder, or anything above it.
fn is_home(path: &Path) -> bool {
    home().is_some_and(|home| {
        normalize(&home).starts_with(path)
            || home.canonicalize().is_ok_and(|home| home.starts_with(path))
    })
}

fn is_system_file(path: &Path) -> bool {
    [
        "/etc", "/usr", "/bin", "/sbin", "/lib", "/lib64", "/boot", "/var",
    ]
    .iter()
    .any(|dir| path.starts_with(dir))
}

/// Writing here goes to hardware instead of a file.
fn is_device(path: &Path) -> bool {
    let device = |path: &Path| {
        path.starts_with("/dev")
            && path != Path::new("/dev")
            && !["null", "zero", "full", "tty", "stdin", "stdout", "stderr"]
                .iter()
                .any(|name| path == Path::new("/dev").join(name))
            && !["/dev/fd", "/dev/pts", "/dev/shm"]
                .iter()
                .any(|dir| path.starts_with(dir))
    };
    let plain = normalize(path);
    if plain.starts_with("/dev") {
        return device(&plain);
    }
    path.canonicalize().is_ok_and(|real| device(&real))
}

fn is_remote(text: &str) -> bool {
    text.contains("://")
        || text
            .split_once(':')
            .is_some_and(|(host, _)| !host.is_empty() && !host.contains('/'))
}

// ---------------------------------------------------------------------------
// Checker
// ---------------------------------------------------------------------------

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
enum Stdin {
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

struct Checker<'a> {
    known: &'a [FileEntry],
    start: PathBuf,
    scope: Scope,
    created: HashMap<PathBuf, Created>,
    /// An earlier step may have created files GiCo cannot name.
    may_create: Option<Origin>,
    executable: HashSet<PathBuf>,
    functions: HashSet<String>,
    issues: Vec<Issue>,
    /// Existing paths the command names, with their real location.
    seen: Vec<(PathBuf, PathBuf)>,
    depth: usize,
    steps: usize,
    max_steps: usize,
    /// A failure is handled, as in `a || b`.
    optional: bool,
    /// Only look for danger; do not check files or programs.
    danger_only: bool,
}

impl<'a> Checker<'a> {
    fn new(cwd: &Path, known: &'a [FileEntry]) -> Self {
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
    fn block(&mut self, message: impl Into<String>, suggestion: Option<&str>) {
        self.report(Severity::Error, message.into(), suggestion);
    }
    fn confirm(&mut self, message: impl Into<String>, suggestion: Option<&str>) {
        self.report(Severity::Confirm, message.into(), suggestion);
    }
    fn warn(&mut self, message: impl Into<String>, suggestion: Option<&str>) {
        self.report(Severity::Warning, message.into(), suggestion);
    }

    // --- walking -----------------------------------------------------------

    fn script(&mut self, text: &str, stdin: Stdin) {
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

    fn unparsed(&mut self, text: &str, reason: &str) {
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
            if let Ok(real) = path.canonicalize() {
                if !self.seen.iter().any(|(seen, _)| *seen == path) {
                    self.seen.push((path, real));
                }
            }
        }
    }

    // --- files -------------------------------------------------------------

    fn created_at(&self, path: &Path) -> Option<Created> {
        let path = normalize(path);
        self.created.get(&path).copied().or_else(|| {
            path.ancestors()
                .skip(1)
                .find_map(|dir| self.created.get(dir).filter(|c| c.tree).copied())
        })
    }

    fn create(&mut self, path: &Path, origin: Origin, tree: bool) {
        self.created
            .insert(normalize(path), Created { origin, tree });
    }

    /// Create a folder and every missing folder above it.
    fn create_dirs(&mut self, path: &Path, origin: Origin, tree: bool) {
        let path = normalize(path);
        for dir in path.ancestors().skip(1).filter(|dir| !dir.exists()) {
            self.created.entry(dir.to_path_buf()).or_insert(Created {
                origin,
                tree: false,
            });
        }
        self.create(&path, origin, tree);
    }

    /// Report a file that must exist but does not. `strict` is false when the
    /// program is allowed to be given a missing path.
    fn require(&mut self, word: &Word, strict: bool) {
        let Some(path) = self.path(word) else {
            return;
        };
        if self.danger_only || path.exists() || self.created_at(&path).is_some() {
            return;
        }
        let text = word.text();
        if self.may_create.is_some() {
            self.warn(
                format!("'{text}' does not exist yet; an earlier step must create it"),
                None,
            );
            return;
        }
        let severity = if strict && !self.optional {
            Severity::Error
        } else {
            Severity::Warning
        };
        let name = path
            .file_name()
            .map_or_else(|| text.clone(), |n| n.to_string_lossy().into_owned());
        if let Some((message, suggestion)) = self.near_miss(&path, &name) {
            self.report(severity, message, Some(&suggestion));
        } else if text.contains('/') {
            self.report(severity, format!("path does not exist: '{text}'"), None);
        } else {
            self.report(severity, format!("file not found: '{text}'"), None);
        }
    }

    /// The real file a missing name was probably meant to be.
    fn near_miss(&self, path: &Path, name: &str) -> Option<(String, String)> {
        let dir = normalize(path.parent()?);
        let start = normalize(&self.start);
        let mut best: Option<(usize, &str)> = None;
        for entry in self.known {
            if normalize(&start.join(&entry.path)).parent() != Some(&dir) {
                continue;
            }
            if entry.name.to_lowercase() == name.to_lowercase() {
                let real = &entry.name;
                return Some((
                    format!("file exists but with different capitalization: '{name}' -> actual file is '{real}'"),
                    format!("use '{real}'"),
                ));
            }
            let distance = strsim::osa_distance(&name.to_lowercase(), &entry.name.to_lowercase());
            if distance <= 2
                && distance * 3 <= name.chars().count()
                && best.is_none_or(|(d, _)| distance < d)
            {
                best = Some((distance, &entry.name));
            }
        }
        if let Some((_, real)) = best {
            return Some((
                format!("referenced name '{name}' does not exist; closest real file is '{real}' (possible invented filename)"),
                format!("use '{real}'"),
            ));
        }
        let elsewhere = self.known.iter().find(|entry| entry.name == name)?;
        (self.scope.cwd.as_deref() == Some(&self.start)).then(|| {
            (
                format!(
                    "file not found: '{name}'; a file with that name is at '{}'",
                    elsewhere.path
                ),
                format!("use '{}'", elsewhere.path),
            )
        })
    }

    fn require_parent(&mut self, path: &Path) {
        let Some(parent) = path.parent() else { return };
        if !self.danger_only
            && !parent.exists()
            && self.created_at(parent).is_none()
            && self.may_create.is_none()
        {
            let severity = if self.optional {
                Severity::Warning
            } else {
                Severity::Error
            };
            self.report(
                severity,
                format!("target directory does not exist: '{}'", parent.display()),
                None,
            );
        }
    }

    /// Check writing to a file: hardware, lost contents, missing folder.
    fn write(&mut self, word: &Word, truncates: bool, origin: Origin) {
        let text = word.text();
        let Some(path) = self.path(word) else {
            if text.starts_with("/dev/") {
                self.block(format!("writes directly to a device: '{text}'"), None);
            } else if truncates && !word.has_literal() {
                self.confirm(
                    format!("may overwrite a file: '{text}' is only known when it runs"),
                    None,
                );
            }
            return;
        };
        if is_device(&path) {
            self.block(format!("writes directly to a device: '{text}'"), None);
            return;
        }
        if truncates {
            self.overwrite(&path, &text);
        }
        self.require_parent(&path);
        self.create(&path, origin, false);
    }

    fn overwrite(&mut self, path: &Path, text: &str) {
        if self.created_at(path).is_none()
            && path.metadata().is_ok_and(|m| m.is_file() && m.len() > 0)
        {
            self.confirm(
                format!("replaces the contents of '{text}'"),
                Some("use >> to add to the file, or choose a new name"),
            );
        }
    }

    // --- one command -------------------------------------------------------

    fn simple(&mut self, command: &Simple, stdin: Stdin) {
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
    fn command(&mut self, words: &[Word], stdin: Stdin) {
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

    // --- danger ------------------------------------------------------------

    /// Classify what a recursive or bulk operation on `word` would reach.
    fn target(&self, word: &Word) -> Target {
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
            path.canonicalize().ok()
        } else {
            path.parent()
                .and_then(|dir| dir.canonicalize().ok())
                .zip(path.file_name())
                .map(|(dir, name)| dir.join(name))
        };
        let places: Vec<PathBuf> = std::iter::once(normalize(&path)).chain(real).collect();
        if places
            .iter()
            .any(|p| is_system_dir(p) || everything && is_home(p))
        {
            return Target::Protected;
        }
        let here: Vec<PathBuf> = std::iter::once(&self.start)
            .chain(&self.scope.cwd)
            .flat_map(|dir| std::iter::once(normalize(dir)).chain(dir.canonicalize().ok()))
            .collect();
        if everything && places.iter().any(|p| here.iter().any(|h| h.starts_with(p))) {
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

    fn danger(&mut self, name: &str, args: &[Word]) {
        let (flags, operands) = options(args);
        match name {
            "rm" => self.remove(&flags, &operands),
            "find" => self.find(args),
            "git" => self.git(args),
            "kill" => self.kill(args),
            "mv" => {
                let sources = operands.split_last().map_or(&[][..], |(_, rest)| rest);
                for word in sources {
                    if self.target(word) == Target::Protected {
                        self.block(
                            format!("moves a system or home folder: '{}'", word.text()),
                            None,
                        );
                    }
                }
            }
            "chmod" | "chown" | "chgrp" if has(&flags, 'R', "--recursive") => {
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

    fn remove(&mut self, flags: &[String], operands: &[&Word]) {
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
    fn erase(&mut self, name: &str, operands: &[&Word]) {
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

    fn find(&mut self, args: &[Word]) {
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
                if !self.danger_only && (pid == 0 || !Path::new("/proc").join(&text).is_dir()) {
                    self.block(
                        format!("process does not exist or PID is not a single process: '{text}'"),
                        None,
                    );
                }
            }
        }
    }

    fn git(&mut self, args: &[Word]) {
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

    // --- arguments ---------------------------------------------------------

    fn change_dir(&mut self, args: &[Word]) {
        let (_, operands) = options(args);
        let Some(word) = operands.first() else {
            self.scope.cwd = home();
            return;
        };
        let text = word.text();
        let path = self.path(word).filter(|_| text != "-");
        self.scope.cwd = None;
        let Some(path) = path else { return };
        if path.is_dir() {
            let same = path.canonicalize().ok() == self.start.canonicalize().ok();
            if same && self.steps == 1 {
                self.warn(
                    format!("'cd {text}' has no effect: already in that directory (and a subprocess cannot change your shell's directory)"),
                    None,
                );
            }
        } else if self.created_at(&path).is_none() {
            if path.exists() {
                self.block(format!("not a directory: '{text}'"), None);
                return;
            }
            let start = self.scope.cwd.replace(self.start.clone());
            self.require(&Word::lit(&path.to_string_lossy()), true);
            self.scope.cwd = start;
            if self.may_create.is_none() {
                return;
            }
        }
        self.scope.cwd = Some(path);
    }

    fn may_create(&mut self, origin: Origin) {
        self.may_create = self.may_create.max(Some(origin));
    }

    /// Check the files a command reads, and remember those it creates.
    fn arguments(&mut self, name: &str, args: &[Word], stdin: &Stdin) {
        let origin = if *stdin == Stdin::Download {
            Origin::Downloaded
        } else {
            Origin::Written
        };
        match name {
            "cd" | "pushd" => return self.change_dir(args),
            "popd" => self.scope.cwd = None,
            "export" | "local" | "declare" | "typeset" | "readonly" => {
                for (name, value) in args.iter().filter_map(Word::assignment) {
                    self.scope.vars.insert(name, value);
                }
                return;
            }
            "read" | "mapfile" | "readarray" | "getopts" => {
                for word in args.iter().filter(|w| !w.is_flag()) {
                    let name = word.text();
                    let value = unknown(&format!("${name}"));
                    self.scope.vars.insert(name, value);
                }
                return;
            }
            "unset" => {
                for word in args.iter().filter(|w| !w.is_flag()) {
                    let empty = Word {
                        guess: true,
                        ..Word::default()
                    };
                    self.scope.vars.insert(word.text(), empty);
                }
                return;
            }
            "find" => {
                for start in find_starts(args).0 {
                    self.require(&start, true);
                }
                return;
            }
            "tar" | "bsdtar" => return self.tar(args),
            "zip" => return self.zip(args),
            "unzip" => return self.unzip(args),
            "curl" | "wget" => return self.download(name, args),
            _ => {}
        }

        let usage = usage(name);
        let mut operands: Vec<&Word> = Vec::new();
        let mut flags: Vec<String> = Vec::new();
        let mut text_given = false;
        let mut target_dir = None;
        let mut after_flag = false;
        let mut only_operands = false;
        let mut i = 0;
        while let Some(word) = args.get(i) {
            let text = word.text();
            i += 1;
            if only_operands || !word.is_flag() {
                if usage.operands != Operands::Unknown || !after_flag {
                    operands.push(word);
                }
                after_flag = false;
                continue;
            }
            if text == "--" {
                only_operands = true;
                continue;
            }
            after_flag = true;
            let (flag, attached) = match text.split_once('=') {
                Some((flag, _)) if text.starts_with("--") => {
                    (flag.to_owned(), word.strip_prefix(&format!("{flag}=")))
                }
                _ if text.len() > 2 && text.starts_with("-o") && usage.output.contains(&"-o") => {
                    ("-o".to_owned(), word.strip_prefix("-o"))
                }
                _ => (text.clone(), None),
            };
            let given = flag.as_str();
            text_given |= matches!(
                given,
                "-e" | "--regexp" | "--expression" | "-f" | "--file" | "--reference"
            ) || name == "chmod" && given[1..].chars().all(|c| "rwxXst".contains(c));
            flags.push(flag.clone());
            let copies_into =
                usage.operands == Operands::Copy && matches!(given, "-t" | "--target-directory");
            let role = [usage.text, usage.input, usage.output]
                .iter()
                .position(|list| list.contains(&given));
            if role.is_none() && !copies_into {
                continue;
            }
            let value = attached.or_else(|| {
                i += 1;
                args.get(i - 1).cloned()
            });
            let Some(value) = value else { continue };
            match role {
                _ if copies_into => target_dir = Some(value),
                Some(1) => self.require(&value, true),
                Some(2) if name == "sort" => self.write(&value, true, origin),
                Some(2) if matches!(given, "-B" | "-d" | "--out-dir" | "--target-dir") => {
                    if let Some(path) = self.path(&value) {
                        self.create_dirs(&path, Origin::Built, true);
                    }
                }
                Some(2) => self.write(&value, false, Origin::Built),
                _ => {}
            }
        }

        match usage.operands {
            Operands::Inputs => {
                let optional = name == "rm" && has(&flags, 'f', "--force");
                if name == "uniq" && operands.len() == 2 {
                    let output = operands.remove(1);
                    self.write(output, true, origin);
                }
                for word in operands.iter().filter(|w| w.text() != "-") {
                    self.require(word, !optional);
                }
            }
            Operands::TextThenInputs => {
                let skip = usize::from(!text_given);
                for word in operands.iter().skip(skip) {
                    let text = word.text();
                    if text != "-" && !is_env_assignment(&text) {
                        self.require(word, true);
                    }
                }
                if name == "chmod" {
                    for path in self.paths(&operands) {
                        self.executable.insert(normalize(&path));
                    }
                }
            }
            Operands::Script => {
                if let Code::File(file) = code_source(name, args) {
                    self.require(file, true);
                }
                let module = args.iter().position(|w| w.text() == "-m");
                let venv = module
                    .and_then(|i| args.get(i + 1))
                    .is_some_and(|w| matches!(w.text().as_str(), "venv" | "virtualenv"));
                if venv {
                    if let Some(path) = operands.last().and_then(|w| self.path(w)) {
                        self.create_dirs(&path, Origin::Built, true);
                    }
                }
                self.may_create(Origin::Built);
            }
            Operands::Outputs => {
                let parents = name == "mkdir" && has(&flags, 'p', "--parents");
                for word in &operands {
                    match self.path(word) {
                        Some(path) if parents => self.create_dirs(&path, Origin::Built, false),
                        _ => self.write(word, false, Origin::Built),
                    }
                }
            }
            Operands::Copy => self.copy(name, &flags, operands.clone(), target_dir),
            Operands::Listed => {
                for word in &operands {
                    self.require(word, false);
                }
            }
            Operands::Unknown => {
                let known_extension = |text: &str| {
                    let ends = |name: &str| {
                        let name = name.to_lowercase();
                        name.rsplit_once('.').map(|(_, ext)| ext.to_owned())
                    };
                    ends(text).is_some_and(|ext| {
                        self.known
                            .iter()
                            .any(|entry| ends(&entry.name).as_ref() == Some(&ext))
                    })
                };
                let paths: Vec<_> = operands
                    .iter()
                    .filter(|word| {
                        let text = word.text();
                        !is_remote(&text)
                            && !text.contains("...")
                            && (text.contains('/') || known_extension(&text))
                    })
                    .collect();
                for word in paths {
                    self.require(word, false);
                }
            }
            Operands::Text => {}
        }

        let first = operands.first().map(|w| w.text()).unwrap_or_default();
        if name == "git" && matches!(first.as_str(), "clone" | "init") {
            let from = operands.get(1).map(|w| w.text()).unwrap_or_default();
            let folder = operands
                .get(if first == "clone" { 2 } else { 1 })
                .and_then(|w| self.path(w))
                .or_else(|| {
                    let name = url_name(&from);
                    self.path(&Word::lit(name.strip_suffix(".git").unwrap_or(&name)))
                });
            if let Some(folder) = folder {
                let origin = if first == "clone" {
                    Origin::Downloaded
                } else {
                    Origin::Built
                };
                self.create_dirs(&folder, origin, true);
            }
        } else if name == "cargo" && first == "new" {
            if let Some(folder) = operands.get(1).and_then(|w| self.path(w)) {
                self.create_dirs(&folder, Origin::Built, true);
            }
        } else if usage.creates {
            self.may_create(Origin::Built);
        }
    }

    fn copy(
        &mut self,
        name: &str,
        flags: &[String],
        mut operands: Vec<&Word>,
        target_dir: Option<Word>,
    ) {
        if name == "install" && has(flags, 'd', "--directory") {
            for path in self.paths(&operands) {
                self.create_dirs(&path, Origin::Built, false);
            }
            return;
        }
        let into = match target_dir {
            Some(dir) => dir,
            None if operands.len() > 1 => operands.pop().cloned().unwrap_or_default(),
            None => {
                operands.iter().for_each(|word| self.require(word, true));
                return;
            }
        };
        let network = matches!(name, "scp" | "rsync");
        let symbolic = name == "ln" && has(flags, 's', "--symbolic");
        for source in &operands {
            if !symbolic && !(network && is_remote(&source.text())) {
                self.require(source, true);
            }
        }
        if network && is_remote(&into.text()) {
            return;
        }
        let keeps = matches!(name, "ln" | "rsync")
            || has(flags, 'n', "--no-clobber")
            || has(flags, 'i', "--interactive")
            || has(flags, 'b', "--backup");
        let origin = operands
            .iter()
            .map(|source| {
                if network && is_remote(&source.text()) {
                    Origin::Downloaded
                } else {
                    self.path(source)
                        .and_then(|path| self.created_at(&path))
                        .map_or(Origin::Built, |made| made.origin)
                }
            })
            .max()
            .unwrap_or(Origin::Built);
        let destination = self.path(&into);
        let Some(folder) = destination
            .as_ref()
            .filter(|path| path.is_dir() || self.created_at(path).is_some_and(|c| c.tree))
        else {
            let copies_folder = operands
                .iter()
                .any(|source| self.path(source).is_some_and(|path| path.is_dir()));
            self.write(&into, !keeps, origin);
            if let Some(path) = destination.filter(|_| copies_folder || network) {
                self.create(&path, origin, true);
            }
            return;
        };
        for source in &operands {
            let Some(path) = self.path(source) else {
                continue;
            };
            let Some(name) = path.file_name() else {
                continue;
            };
            let copy = folder.join(name);
            if !keeps {
                self.overwrite(&copy, &copy.to_string_lossy());
            }
            self.create(&copy, origin, path.is_dir());
        }
    }

    fn tar(&mut self, args: &[Word]) {
        let mut mode = None;
        let mut archive = None;
        let mut folder = None;
        let mut operands = Vec::new();
        let mut i = 0;
        while let Some(word) = args.get(i) {
            let text = word.text();
            i += 1;
            if text.starts_with("--") {
                match text.as_str() {
                    "--create" => mode = Some('c'),
                    "--extract" | "--get" => mode = Some('x'),
                    "--list" => mode = Some('t'),
                    "--append" | "--update" => mode = Some('r'),
                    "--file" | "--directory" => {
                        let value = args.get(i).cloned();
                        if text == "--file" {
                            archive = value;
                        } else {
                            folder = value;
                        }
                        i += 1;
                    }
                    "--exclude" => i += 1,
                    _ => {
                        archive = word.strip_prefix("--file=").or(archive);
                        folder = word.strip_prefix("--directory=").or(folder);
                    }
                }
            } else if word.is_flag() || i == 1 {
                for letter in text.trim_start_matches('-').chars() {
                    match letter {
                        'c' | 'x' | 't' | 'r' | 'u' => mode = Some(letter),
                        'f' => {
                            archive = args.get(i).cloned();
                            i += 1;
                        }
                        'C' => {
                            folder = args.get(i).cloned();
                            i += 1;
                        }
                        'T' | 'X' | 'I' => i += 1,
                        _ => {}
                    }
                }
            } else {
                operands.push(word);
            }
        }
        let archive = archive.filter(|w| w.text() != "-");
        if let Some(folder) = &folder {
            self.require(folder, true);
        }
        if mode == Some('c') {
            if folder.is_none() {
                operands.iter().for_each(|word| self.require(word, true));
            }
            if let Some(archive) = archive {
                self.write(&archive, true, Origin::Written);
            }
            return;
        }
        if let Some(archive) = archive {
            self.require(&archive, true);
        }
        if mode == Some('x') {
            if let Some(folder) = folder.and_then(|w| self.path(&w)) {
                self.create(&folder, Origin::Written, true);
            }
            self.may_create(Origin::Written);
        }
    }

    fn zip(&mut self, args: &[Word]) {
        let files: Vec<_> = args
            .iter()
            .take_while(|w| !matches!(w.text().as_str(), "-x" | "-i" | "--exclude" | "--include"))
            .filter(|w| !w.is_flag() && w.text() != "-")
            .collect();
        if let Some((archive, inputs)) = files.split_first() {
            inputs.iter().for_each(|word| self.require(word, true));
            self.write(archive, false, Origin::Written);
        }
    }

    fn unzip(&mut self, args: &[Word]) {
        let into = args.iter().position(|w| w.text() == "-d");
        let archive = args
            .iter()
            .enumerate()
            .find(|(i, w)| !w.is_flag() && into.is_none_or(|at| *i != at + 1));
        if let Some((_, archive)) = archive {
            let named = self
                .path(archive)
                .is_some_and(|p| PathBuf::from(format!("{}.zip", p.display())).exists());
            if !named {
                self.require(archive, true);
            }
        }
        if let Some(folder) = into
            .and_then(|at| args.get(at + 1))
            .and_then(|w| self.path(w))
        {
            self.create_dirs(&folder, Origin::Written, true);
        }
        self.may_create(Origin::Written);
    }

    fn download(&mut self, name: &str, args: &[Word]) {
        const VALUES: &str = "HduAeXbcFTmxwKCErUP";
        let mut urls = Vec::new();
        let mut output = None;
        let mut named_by_url = name == "wget";
        let mut i = 0;
        while let Some(word) = args.get(i) {
            let text = word.text();
            i += 1;
            let long = if name == "curl" {
                "--output"
            } else {
                "--output-document"
            };
            let letter = if name == "curl" { 'o' } else { 'O' };
            if !word.is_flag() {
                urls.push(text);
            } else if text == long {
                output = args.get(i).cloned();
                i += 1;
            } else if text.starts_with("--") {
                output = word.strip_prefix(&format!("{long}=")).or(output);
                named_by_url |= text == "--remote-name";
            } else if let Some((_, value)) = text.split_once(letter) {
                output = if value.is_empty() {
                    i += 1;
                    args.get(i - 1).cloned()
                } else {
                    Some(Word::lit(value))
                };
            } else {
                named_by_url |= name == "curl" && text.contains('O');
                i += usize::from(text.len() == 2 && VALUES.contains(&text[1..]));
            }
        }
        match output {
            Some(output) if output.text() == "-" => {}
            Some(output) => self.write(&output, true, Origin::Downloaded),
            None if named_by_url => {
                for url in urls {
                    if let Some(path) = self.path(&Word::lit(&url_name(&url))) {
                        self.create(&path, Origin::Downloaded, false);
                    }
                }
            }
            None => {}
        }
    }
}

const FIND_FILTERS: &[&str] = &[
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
fn find_starts(args: &[Word]) -> (Vec<Word>, &[Word]) {
    let options = args
        .iter()
        .take_while(|w| matches!(w.text().as_str(), "-H" | "-L" | "-P"))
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
fn options(args: &[Word]) -> (Vec<String>, Vec<&Word>) {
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
fn has(flags: &[String], short: char, long: &str) -> bool {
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
fn url_name(url: &str) -> String {
    let path = url.split_once("://").map_or(url, |(_, rest)| rest);
    let path = path.split(['?', '#']).next().unwrap_or(path);
    match path.trim_end_matches('/').rsplit_once(['/', ':']) {
        Some((_, name)) if !name.is_empty() => name.to_owned(),
        _ => "index.html".to_owned(),
    }
}

/// Where a shell or interpreter gets the code it runs.
enum Code<'a> {
    Inline(&'a Word),
    File(&'a Word),
    Stdin,
    None,
}

fn code_source<'a>(name: &str, args: &'a [Word]) -> Code<'a> {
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

/// Paths that existed when a candidate was displayed. Recheck these at approval
/// even if the current scan no longer contains any paths with the same suffix.
pub(crate) fn existing_paths(command: &str, cwd: &Path) -> Vec<(PathBuf, PathBuf)> {
    let mut checker = Checker::new(cwd, &[]);
    checker.script(command, Stdin::Terminal);
    checker.seen
}

/// Verify `command` against the real filesystem rooted at `cwd`.
pub fn verify(command: &str, cwd: &Path, known: &[FileEntry]) -> Report {
    let mut checker = Checker::new(cwd, known);
    if command.trim().is_empty() {
        checker.block("no command to verify", None);
    } else if command
        .chars()
        .any(|c| c.is_control() && !matches!(c, '\n' | '\t'))
    {
        // Escape codes could make the preview show something else.
        checker.block("cannot verify: it contains control characters", None);
    } else {
        checker.script(command, Stdin::Terminal);
        if checker.steps > checker.max_steps {
            checker.unparsed(command, "it has too many steps");
        }
    }
    Report {
        command: command.to_owned(),
        issues: checker.issues,
    }
}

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
        let pages = match base_name(program) {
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
    match base_name(program) {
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
        let program = words.first().map_or("", |p| base_name(p));
        if program == "cd" {
            return mismatch(
                "irrelevant to the request: 'cd' does not build or run anything (and a subprocess cannot change your shell's directory)",
                Some("use the detected build system instead"),
            );
        }
        if words.len() == 1 && (SHELLS.contains(&program) || INTERPRETERS.contains(&program)) {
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
            .is_none_or(|program| list.contains(&base_name(program)))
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
        match base_name(program) {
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
