//! Turns words and operators into a tree of commands.

use super::lexer::{lex, Tok, Word};

#[derive(Debug)]
pub(super) struct Redirect {
    pub(super) op: &'static str,
    pub(super) target: Word,
}

impl Redirect {
    /// `2>&1` and `>&-` move descriptors. No file is involved.
    pub(super) fn is_descriptor(&self) -> bool {
        self.op.ends_with('&')
            && self
                .target
                .bare()
                .is_some_and(|t| t.chars().all(|c| c.is_ascii_digit() || c == '-'))
    }
    pub(super) fn writes(&self) -> bool {
        self.op.contains('>') && !self.is_descriptor()
    }
}

#[derive(Debug, Default)]
pub(super) struct Simple {
    pub(super) assignments: Vec<(String, Word)>,
    pub(super) words: Vec<Word>,
    pub(super) redirects: Vec<Redirect>,
}

#[derive(Debug)]
pub(super) enum Node {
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
pub(super) const MAX_WRAPPER_DEPTH: usize = 8;
const TOO_DEEP: &str = "its brackets or wrappers are nested too deeply";

struct Parser<'a> {
    pub(super) toks: &'a [Tok],
    pub(super) i: usize,
    pub(super) depth: usize,
}

pub(super) fn parse(script: &str, depth: usize) -> Result<Vec<Node>, String> {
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

    pub(super) fn word(&mut self) -> Result<Word, String> {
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

    pub(super) fn command(&mut self) -> Result<Node, String> {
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

    pub(super) fn block(&mut self, body: &mut Vec<Node>) -> Result<(), String> {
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

    pub(super) fn redirects(&mut self) -> Result<Vec<Redirect>, String> {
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

    pub(super) fn simple(&mut self) -> Result<Node, String> {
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
pub(super) fn simple_commands<'a>(nodes: &'a [Node], found: &mut Vec<&'a Simple>) {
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
