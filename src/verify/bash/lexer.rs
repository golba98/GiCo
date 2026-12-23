//! Splits a command line into words and operators, and remembers the quoting.

use std::path::{Path, PathBuf};

#[derive(Debug, Clone, PartialEq)]
pub(super) enum Part {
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
pub(super) struct Word {
    pub(super) parts: Vec<Part>,
    pub(super) quoted: bool,
    /// An unset variable was replaced by nothing.
    pub(super) guess: bool,
}

/// A word whose value is only known when the command runs.
pub(super) fn unknown(text: &str) -> Word {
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
pub(super) fn expand_braces(word: &Word) -> Vec<Word> {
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
    pub(super) fn lit(text: &str) -> Self {
        Word {
            parts: vec![Part::Lit(text.to_owned())],
            quoted: true,
            guess: false,
        }
    }

    pub(super) fn push(&mut self, text: &str) {
        if let Some(Part::Lit(last)) = self.parts.last_mut() {
            last.push_str(text);
        } else {
            self.parts.push(Part::Lit(text.to_owned()));
        }
    }

    pub(super) fn is_empty(&self) -> bool {
        self.parts.is_empty() && !self.quoted
    }

    /// The word as written, without its quotes.
    pub(super) fn text(&self) -> String {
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
    pub(super) fn bare(&self) -> Option<&str> {
        match self.parts.as_slice() {
            [Part::Lit(text)] if !self.quoted => Some(text),
            _ => None,
        }
    }

    /// The value, when all of it is known.
    pub(super) fn literal(&self) -> Option<String> {
        self.parts
            .iter()
            .map(|part| match part {
                Part::Lit(text) => Some(text.as_str()),
                _ => None,
            })
            .collect()
    }

    pub(super) fn has_literal(&self) -> bool {
        self.parts
            .iter()
            .any(|p| matches!(p, Part::Lit(text) if !text.is_empty()))
    }

    pub(super) fn strip_prefix(&self, prefix: &str) -> Option<Word> {
        let Some(Part::Lit(first)) = self.parts.first() else {
            return None;
        };
        let rest = first.strip_prefix(prefix)?.to_owned();
        let mut word = self.clone();
        word.parts[0] = Part::Lit(rest);
        Some(word)
    }

    pub(super) fn has_glob(&self) -> bool {
        self.parts.iter().any(|p| matches!(p, Part::Glob(_)))
    }

    pub(super) fn is_flag(&self) -> bool {
        let text = self.text();
        text.starts_with('-') && text.len() > 1
    }

    pub(super) fn scripts(&self) -> impl Iterator<Item = &str> {
        self.parts.iter().filter_map(|p| match p {
            Part::Sub { script, .. } => Some(script.as_str()),
            _ => None,
        })
    }

    /// Split `NAME=value` at the first `=`.
    pub(super) fn assignment(&self) -> Option<(String, Word)> {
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
pub(super) enum Tok {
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
    pub(super) chars: Vec<char>,
    pub(super) i: usize,
}

/// Tokenize a command line. Returns a readable reason for syntax GiCo does not
/// understand.
pub(super) fn lex(input: &str) -> Result<Vec<Tok>, String> {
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

    pub(super) fn slice(&self, from: usize, to: usize) -> String {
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

    pub(super) fn word(&mut self) -> Result<Word, String> {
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
    crate::platform::canonicalize(&cwd.join(destination))
        .ok()
        .filter(|path| {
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

pub(super) fn is_env_assignment(word: &str) -> bool {
    word.split_once('=')
        .is_some_and(|(name, _)| is_name(name.strip_suffix('+').unwrap_or(name)))
}
