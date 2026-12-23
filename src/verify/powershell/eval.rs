//! Walks the syntax tree from left to right, follows values and collects the
//! issues. Every kind of syntax that is not named here needs confirmation.

use super::names;
use super::parser::Parser;
use super::places::{self, Place};
use super::tree::Tree;
use super::value::{Origin, State, Value};
use super::{Issue, Kind, Severity, World};

/// Parts looked at for one command, counting each pass of a loop.
const MOST_STEPS: usize = 30_000;
/// Text inside text, as in `iex 'iex "..."'`.
const MOST_DEPTH: usize = 6;
/// Parts inside each other.
const MOST_NESTING: usize = 150;

pub struct Checker<'a> {
    pub world: &'a World<'a>,
    pub parser: &'a Parser,
    pub state: State,
    pub issues: Vec<Issue>,
    /// Windows PowerShell 5.1, which has more aliases.
    pub old: bool,
    pub depth: usize,
    nesting: usize,
    steps: usize,
    /// This part surely runs, so a missing file is a mistake.
    pub sure: bool,
    /// Script blocks run where they are written, with `$_` as `current`.
    pub immediate: bool,
    pub current: Value,
}

impl<'a> Checker<'a> {
    pub fn new(world: &'a World<'a>, parser: &'a Parser) -> Self {
        Self {
            world,
            parser,
            state: State {
                cwd: Value::text(&world.cwd),
                ..State::default()
            },
            issues: Vec::new(),
            old: false,
            depth: 0,
            nesting: 0,
            steps: 0,
            sure: true,
            immediate: false,
            current: Value::open(),
        }
    }

    // --- reporting ---------------------------------------------------------

    pub fn report(&mut self, severity: Severity, message: String, suggestion: Option<&str>) {
        if !self.issues.iter().any(|issue| issue.message == message) {
            self.issues.push(Issue {
                severity,
                message,
                suggestion: suggestion.map(str::to_owned),
            });
        }
    }
    pub fn block(&mut self, message: impl Into<String>, suggestion: Option<&str>) {
        self.report(Severity::Error, message.into(), suggestion);
    }
    pub fn confirm(&mut self, message: impl Into<String>) {
        self.report(Severity::Confirm, message.into(), None);
    }
    pub fn warn(&mut self, message: impl Into<String>) {
        self.report(Severity::Warning, message.into(), None);
    }
    fn unread(&mut self, reason: &str) {
        self.report(
            Severity::Confirm,
            format!("GiCo cannot check this command: {reason}"),
            Some("read it carefully, or edit it into a simpler form"),
        );
    }
    pub fn remote_code(&mut self) {
        self.block(
            "untrusted: runs code from the network without anybody reading it first",
            Some("download it to a file, read it, then run it"),
        );
    }

    // --- text --------------------------------------------------------------

    /// Check PowerShell code. It runs in the current state.
    pub fn script(&mut self, text: &str) -> Value {
        if self.depth >= MOST_DEPTH {
            self.unread("it has too many layers");
            return Value::open();
        }
        if let Some(reason) = loads_when_parsed(text) {
            self.unread(reason);
            self.obvious(text);
            return Value::open();
        }
        let parsed = match self.parser.parse(text) {
            Ok(parsed) => parsed,
            Err(reason) => {
                self.unread(&reason);
                self.obvious(text);
                return Value::open();
            }
        };
        if self.depth == 0 {
            self.old = self
                .parser
                .version()
                .is_ok_and(|version| version.starts_with("5."));
        }
        if let Some(error) = parsed.errors.first() {
            self.unread(&format!("PowerShell reports a mistake: {error}"));
            self.obvious(text);
        }
        let tree = Tree::new(&parsed, text);
        if tree.is_empty() {
            self.unread("PowerShell's parser returned nothing");
            return Value::open();
        }
        self.depth += 1;
        let value = self.eval(&tree, 0);
        self.depth -= 1;
        value
    }

    /// Find a disaster in text that PowerShell does not parse.
    fn obvious(&mut self, text: &str) {
        let text = text.to_lowercase().replace(['"', '\'', '`'], "");
        let deletes = [
            "remove-item",
            "rm",
            "ri",
            "del",
            "erase",
            "rd",
            "rmdir",
            "format-volume",
            "clear-disk",
        ];
        for piece in text.split([';', '|', '&', '(', ')', '{', '}', '\n']) {
            let words: Vec<&str> = piece.split_whitespace().collect();
            let Some(first) = words.iter().position(|word| deletes.contains(word)) else {
                continue;
            };
            let vital = words[first..].iter().any(|word| {
                let place = places::place(word, Some(&self.world.cwd), &self.world.home);
                let home = word.starts_with("$home") || word.starts_with("$env:userprofile");
                home || matches!(place, Place::File(path)
                    if self.world.target(&path, false, &[]) == places::Target::Protected)
            });
            if vital {
                self.block("destructive: deletes a system or home folder", None);
            }
        }
    }

    // --- state -------------------------------------------------------------

    /// Check something that may run, or may not.
    pub fn maybe<T>(&mut self, check: impl FnOnce(&mut Self) -> T) -> T {
        let before = self.state.clone();
        let sure = std::mem::replace(&mut self.sure, false);
        let result = check(self);
        self.sure = sure;
        self.state.join(before);
        result
    }

    /// Check something that may run several times.
    fn repeated(&mut self, mut check: impl FnMut(&mut Self) -> Value) -> Value {
        self.maybe(|c| {
            let first = check(c);
            // The second pass sees what the first one left behind.
            first.and(&check(c))
        })
    }

    /// Check something that runs later, when the variables may be different.
    fn later(&mut self, check: impl FnOnce(&mut Self) -> Value) -> Value {
        let loose = std::mem::replace(&mut self.state.loose, true);
        let current = std::mem::replace(&mut self.current, Value::open());
        let value = self.maybe(check);
        self.state.loose = loose;
        self.current = current;
        value
    }

    pub fn set(&mut self, name: &str, value: Value) {
        self.state.vars.insert(plain_name(name), value);
    }

    fn variable(&mut self, name: &str) -> Value {
        let lower = name.to_lowercase();
        if let Some(name) = lower.strip_prefix("env:") {
            if let Some(value) = self.state.env.get(name) {
                return value.clone();
            }
            return match (self.world.variable)(name) {
                Some(value) => Value::text(value),
                None if self.state.loose => Value::open(),
                None => Value::nothing(),
            };
        }
        let name = plain_name(&lower);
        if name.contains(':') {
            return Value::open();
        }
        if matches!(
            name.as_str(),
            "psdefaultparametervalues" | "executioncontext" | "pscmdlet"
        ) {
            self.confirm(format!("uses '${name}', which can change what commands do"));
            return Value::open();
        }
        let mut value = match name.as_str() {
            "_" | "psitem" => return self.current.clone(),
            "home" => self
                .state
                .vars
                .get("home")
                .cloned()
                .unwrap_or_default()
                .and(&Value::text(&self.world.home)),
            "pwd" => self.state.cwd.clone(),
            "true" => return Value::text("True"),
            "false" => return Value::text("False"),
            "null" => return Value::nothing(),
            "args" | "input" | "this" | "foreach" | "switch" | "error" | "matches" | "profile"
            | "host" | "pid" | "pshome" | "psversiontable" | "lastexitcode" | "?" | "$" | "^"
            | "psculture" | "psuiculture" | "shellid" | "stacktrace" | "sender" | "event"
            | "eventargs" | "eventsubscriber" | "psboundparameters" | "myinvocation"
            | "psscriptroot" | "pscommandpath" | "iswindows" | "islinux" | "ismacos"
            | "iscoreclr" | "psedition" | "ofs" | "outputencoding" => Value::open(),
            _ => match self.state.vars.get(&name) {
                Some(value) => value.clone(),
                None if self.state.loose => Value::open(),
                None => Value::nothing(),
            },
        };
        value.open |= self.state.loose;
        value
    }

    /// Where the texts of a value lead. `None` stands for an unknown place.
    pub fn places(&self, value: &Value) -> Vec<(String, Place)> {
        let mut found = Vec::new();
        for text in value.texts.iter().filter(|text| !text.trim().is_empty()) {
            if self.state.cwd.open || self.state.cwd.texts.is_empty() {
                let place = places::place(text, None, &self.world.home);
                found.push((text.clone(), place));
            }
            for cwd in &self.state.cwd.texts {
                let place = places::place(text, Some(cwd), &self.world.home);
                if !found.iter().any(|(_, known)| *known == place) {
                    found.push((text.clone(), place));
                }
            }
        }
        found
    }

    pub fn kind(&self, path: &str) -> Option<Kind> {
        self.world.disk.kind(path)
    }

    pub fn created(&self, path: &str) -> Option<Origin> {
        let mut path = path.to_lowercase();
        loop {
            if let Some(origin) = self.state.created.get(&path) {
                return Some(*origin);
            }
            path.truncate(path.rfind('\\').filter(|at| *at > 0)?);
        }
    }

    /// Report files that must exist but do not.
    pub fn require(&mut self, value: &Value) {
        if !self.sure || self.state.may_create || self.state.loose || value.open || value.narrow {
            return;
        }
        for (text, place) in self.places(value) {
            let Place::File(path) = place else { continue };
            // Another computer may just be slow or need a password.
            if places::has_wildcard(&path) || path.starts_with(r"\\") {
                continue;
            }
            if self.kind(&path).is_none() && self.created(&path).is_none() {
                self.block(format!("path does not exist: '{text}'"), None);
            }
        }
    }

    /// Check writing to a file.
    pub fn write(&mut self, value: &Value, truncates: bool, origin: Origin) {
        if value.is_nothing() {
            return;
        }
        if value.open || value.texts.is_empty() {
            self.confirm("writes to a file that is only known when it runs");
        }
        for (text, place) in self.places(value) {
            if matches!(text.to_lowercase().as_str(), "nul" | "con") {
                continue;
            }
            match place {
                Place::File(path) => {
                    if self.world.is_system_file(&path) {
                        self.confirm(format!("changes the system file '{text}'"));
                    } else if places::has_wildcard(&path) {
                        self.confirm(format!("changes every file that matches '{text}'"));
                    } else if truncates
                        && self.created(&path).is_none()
                        && matches!(self.kind(&path), Some(Kind::File { empty: false }))
                    {
                        self.report(
                            Severity::Confirm,
                            format!("replaces the contents of '{text}'"),
                            Some("use >> to add to the file, or choose a new name"),
                        );
                    }
                    self.state.created.insert(path.to_lowercase(), origin);
                }
                Place::Device => {
                    self.block(format!("writes directly to a disk: '{text}'"), None);
                }
                Place::Environment => {}
                Place::Registry(_) | Place::Other | Place::Unknown => {
                    self.confirm(format!("changes '{text}'"));
                }
            }
        }
    }

    // --- syntax ------------------------------------------------------------

    pub fn eval(&mut self, t: &Tree, i: usize) -> Value {
        self.steps += 1;
        if self.steps > MOST_STEPS || self.nesting > MOST_NESTING {
            self.unread("it is too long");
            return Value::open();
        }
        self.nesting += 1;
        let value = self.part(t, i);
        self.nesting -= 1;
        value
    }

    /// All parts in turn: everything they return.
    fn all(&mut self, t: &Tree, parts: &[usize]) -> Value {
        let mut value = Value::nothing();
        for &part in parts {
            value.add(&self.eval(t, part));
        }
        value
    }

    fn part(&mut self, t: &Tree, i: usize) -> Value {
        let kids = t.children(i);
        match t.kind(i) {
            "ScriptBlock" | "NamedBlock" | "StatementBlock" | "ParenExpression"
            | "SubExpression" | "ArrayExpression" | "ArrayLiteral" | "ReturnStatement" => {
                self.all(t, kids)
            }
            "ThrowStatement"
            | "ExitStatement"
            | "BreakStatement"
            | "ContinueStatement"
            | "Hashtable"
            | "TypeExpression"
            | "TypeConstraint"
            | "NamedAttributeArgument"
            | "ParamBlock" => self.all(t, kids).changed(),
            "Attribute" => {
                if !names::is_known_attribute(t.name(i)) {
                    self.confirm(format!("GiCo does not know the attribute '{}'", t.name(i)));
                }
                self.all(t, kids);
                Value::open()
            }
            "Parameter" => {
                let default = self.all(t, kids);
                self.set(t.name(i), default.and(&Value::open()));
                Value::nothing()
            }
            "StringConstantExpression" => Value::text(t.name(i)),
            "ConstantExpression" => Value::text(t.text(i)),
            "ExpandableStringExpression" => self.expandable(t, i),
            "VariableExpression" => {
                if t.detail(i) == "Splatted" {
                    self.confirm(format!(
                        "its options come from the variable '@{}'",
                        t.name(i)
                    ));
                    let mut value = self.variable(t.name(i));
                    value.open = true;
                    return value;
                }
                self.variable(t.name(i))
            }
            "UsingExpression" => self.all(t, kids),
            "ScriptBlockExpression" => self.code_block(t, i),
            "Pipeline" => self.pipeline(t, i),
            "PipelineChain" => {
                let first = kids.first().map(|&k| self.eval(t, k)).unwrap_or_default();
                let rest = self.maybe(|c| c.all(t, kids.get(1..).unwrap_or_default()));
                first.and(&rest)
            }
            "CommandExpression" => {
                let (redirects, parts): (Vec<usize>, Vec<usize>) = kids
                    .iter()
                    .partition(|&&k| t.kind(k).ends_with("Redirection"));
                let value = self.all(t, &parts);
                self.redirects(t, &redirects, &value);
                value
            }
            "Command" => self.command(t, i, None),
            "AssignmentStatement" => self.assignment(t, i),
            "BinaryExpression" => {
                let left = kids.first().map(|&k| self.eval(t, k)).unwrap_or_default();
                let right = kids.get(1).map(|&k| self.eval(t, k)).unwrap_or_default();
                if t.detail(i) == "Join" && !left.open && !left.code {
                    if let Some(between) = right.one() {
                        let mut value = Value::text(left.texts.join(between));
                        value.taint(&left);
                        return value;
                    }
                }
                if t.detail(i) == "Plus" {
                    // Lists are added element by element, text is joined.
                    let mut value = left.then(&right);
                    if left.texts.len() != 1 || right.texts.len() != 1 {
                        value.add(&left);
                        value.add(&right);
                        value.open = true;
                    }
                    return value;
                }
                left.changed().and(&right.changed())
            }
            "UnaryExpression" => self.all(t, kids).changed(),
            "TernaryExpression" => {
                let [test, yes, no] = kids else {
                    return self.unknown(t, i);
                };
                self.eval(t, *test);
                let yes = self.maybe(|c| c.eval(t, *yes));
                yes.and(&self.maybe(|c| c.eval(t, *no)))
            }
            "IndexExpression" => {
                let list = kids.first().map(|&k| self.eval(t, k)).unwrap_or_default();
                self.all(t, kids.get(1..).unwrap_or_default());
                // The index of a text gives one letter.
                list.and(&Value::open())
            }
            "ConvertExpression" | "AttributedExpression" => self.convert(t, i),
            "MemberExpression" => {
                let of = kids.first().map(|&k| self.eval(t, k)).unwrap_or_default();
                if let [class, member] = kids {
                    let member_value = self.eval(t, *member);
                    if t.detail(i) == "Static" {
                        self.static_member(t, *class, member_value.one(), &[]);
                        return Value::open();
                    }
                    return property(&of, member_value.one());
                }
                self.unknown(t, i)
            }
            "InvokeMemberExpression" => self.invoke_member(t, i),
            "IfStatement" => {
                // Pairs of a condition and a block, then perhaps `else`.
                let mut value = Value::nothing();
                for (n, &kid) in kids.iter().enumerate() {
                    if n == 0 {
                        self.eval(t, kid);
                    } else {
                        let result = self.maybe(|c| c.eval(t, kid));
                        if t.kind(kid) == "StatementBlock" {
                            value.add(&result);
                        }
                    }
                }
                value
            }
            "ForEachStatement" => {
                let [variable, list, body @ ..] = kids else {
                    return self.unknown(t, i);
                };
                let list = self.eval(t, *list);
                self.repeated(|c| {
                    let mut item = list.clone();
                    // `$x` keeps its old value if the list is empty.
                    item.open |= list.texts.is_empty();
                    c.set(t.name(*variable), item);
                    c.all(t, body)
                })
            }
            "ForStatement" | "WhileStatement" | "DoWhileStatement" | "DoUntilStatement" => {
                self.repeated(|c| c.all(t, kids))
            }
            "SwitchStatement" => {
                let current = kids.first().map(|&k| self.eval(t, k)).unwrap_or_default();
                let current = std::mem::replace(&mut self.current, current);
                let mut value = Value::nothing();
                for &kid in kids.get(1..).unwrap_or_default() {
                    value.add(&self.repeated(|c| c.eval(t, kid)));
                }
                self.current = current;
                value
            }
            "TryStatement" => {
                let mut value = Value::nothing();
                for &kid in kids {
                    value.add(&self.maybe(|c| c.eval(t, kid)));
                }
                value
            }
            "CatchClause" | "TrapStatement" => {
                let current = std::mem::replace(&mut self.current, Value::open());
                let value = self.maybe(|c| c.all(t, kids));
                self.current = current;
                value
            }
            "FunctionDefinition" => {
                let name = t.name(i).to_lowercase();
                let name = plain_name(&name);
                if names::is_known(&name)
                    || names::alias(&name, true).is_some()
                    || self.world.disk.program(&name)
                {
                    self.confirm(format!("gives the command '{name}' another meaning"));
                }
                self.state.functions.insert(name);
                self.later(|c| c.all(t, kids));
                Value::nothing()
            }
            "FileRedirection" | "MergingRedirection" => {
                self.redirects(t, &[i], &Value::nothing());
                Value::nothing()
            }
            _ => self.unknown(t, i),
        }
    }

    /// Syntax that GiCo does not follow. Its parts are still looked at.
    fn unknown(&mut self, t: &Tree, i: usize) -> Value {
        let kind = t.kind(i).to_owned();
        self.confirm(format!(
            "GiCo cannot check this part of the command ({kind})"
        ));
        self.later(|c| {
            for &kid in t.children(i) {
                c.eval(t, kid);
            }
            Value::open()
        })
    }

    fn code_block(&mut self, t: &Tree, i: usize) -> Value {
        let kids = t.children(i);
        let mut value = if self.immediate {
            self.immediate = false;
            let value = self.repeated(|c| c.all(t, kids));
            self.immediate = true;
            value
        } else {
            self.later(|c| c.all(t, kids))
        };
        value.code = true;
        value
    }

    /// Text in double quotes, or a bare word with variables.
    fn expandable(&mut self, t: &Tree, i: usize) -> Value {
        let (start, end) = t.span(i);
        let raw = t.text(i);
        let (open, close) = match t.detail(i) {
            "DoubleQuoted" => (1, 1),
            "DoubleQuotedHereString" => {
                let first = raw
                    .find('\n')
                    .map_or(2, |at| raw[..=at].encode_utf16().count());
                (first, if raw.ends_with("\r\n\"@") { 4 } else { 3 })
            }
            _ => (0, 0),
        };
        let quoted = open == 1;
        let mut value = Value::text("");
        let mut at = start + open;
        let end = end.saturating_sub(close);
        for &kid in t.children(i) {
            let part = self.eval(t, kid);
            let (from, to) = t.span(kid);
            let Some(text) = (from >= at && to <= end)
                .then(|| t.slice(at, from))
                .flatten()
            else {
                return part.changed();
            };
            value = value
                .then(&Value::text(unescape(&text, quoted)))
                .then(&part);
            at = to;
        }
        let text = t.slice(at, end.max(at)).unwrap_or_default();
        value.then(&Value::text(unescape(&text, quoted)))
    }

    fn assignment(&mut self, t: &Tree, i: usize) -> Value {
        let [left, right] = t.children(i) else {
            return self.unknown(t, i);
        };
        let mut value = self.eval(t, *right);
        self.assign(t, *left, &mut value, t.detail(i));
        Value::nothing()
    }

    fn assign(&mut self, t: &Tree, left: usize, value: &mut Value, operator: &str) {
        match t.kind(left) {
            "VariableExpression" => {
                let name = t.name(left).to_lowercase();
                if operator != "Equals" {
                    let old = self.variable(&name);
                    let mut both = if operator == "PlusEquals" {
                        old.then(value)
                    } else {
                        Value::open()
                    };
                    both.add(&old);
                    both.add(value);
                    both.open |= operator != "PlusEquals" || old.texts.len() != 1;
                    *value = both;
                }
                if let Some(name) = name.strip_prefix("env:") {
                    if names::is_vital_variable(name) {
                        self.confirm(format!("changes the environment variable '{name}'"));
                    }
                    self.state.env.insert(name.to_owned(), value.clone());
                    return;
                }
                let plain = plain_name(&name);
                if plain.contains(':') {
                    self.confirm(format!("changes '{name}'"));
                    return;
                }
                if matches!(
                    plain.as_str(),
                    "psdefaultparametervalues" | "psmoduleautoloadingpreference"
                ) {
                    self.confirm(format!(
                        "changes '${plain}', which changes what commands do"
                    ));
                }
                self.set(&plain, value.clone());
            }
            "ConvertExpression" | "AttributedExpression" => {
                self.convert_type(t, left);
                if let Some(&inner) = t.children(left).last() {
                    self.assign(t, inner, value, operator);
                }
            }
            "ArrayLiteral" | "ParenExpression" => {
                let mut part = value.clone().and(&Value::open());
                for &kid in t.children(left) {
                    self.assign(t, kid, &mut part, "Equals");
                }
            }
            "IndexExpression" => {
                // An element of a list or table in a variable.
                let list = self.eval(t, left);
                match t.children(left) {
                    [of, ..] if t.kind(*of) == "VariableExpression" => {
                        let name = t.name(*of).to_owned();
                        if name.contains(':') {
                            self.confirm(format!("changes '{name}'"));
                        } else {
                            self.set(&name, list.and(value).and(&Value::open()));
                        }
                    }
                    _ => self.confirm("changes a value that GiCo cannot follow"),
                }
            }
            "MemberExpression" => {
                self.eval(t, left);
                self.confirm(format!("changes '{}'", t.text(left)));
            }
            _ => {
                self.eval(t, left);
                self.confirm("changes something that GiCo cannot follow");
            }
        }
    }

    /// The class in `[class] value`.
    fn convert_type(&mut self, t: &Tree, i: usize) -> String {
        let mut name = String::new();
        for &kid in t.children(i) {
            match t.kind(kid) {
                "TypeConstraint" => {
                    name = names::type_name(t.name(kid));
                    if !names::is_safe_type(&name) && name != "scriptblock" {
                        self.confirm(format!("uses the class '{}'", t.name(kid)));
                    }
                }
                "Attribute" => {
                    self.eval(t, kid);
                }
                _ => {}
            }
        }
        name
    }

    fn convert(&mut self, t: &Tree, i: usize) -> Value {
        let class = self.convert_type(t, i);
        let inner = t
            .children(i)
            .iter()
            .rfind(|&&k| !matches!(t.kind(k), "TypeConstraint" | "Attribute"));
        let mut value = inner.map(|&k| self.eval(t, k)).unwrap_or_default();
        match class.as_str() {
            "scriptblock" => self.run_text(&value),
            "void" => Value::nothing(),
            // `[char]67` is a letter.
            "string" | "object" | "string[]" | "object[]" | "array" | "" => value,
            class if names::is_file_type(class) => {
                value.files = true;
                value
            }
            _ => value.changed(),
        }
    }

    /// Code that is made from text.
    pub fn run_text(&mut self, value: &Value) -> Value {
        if value.download {
            self.remote_code();
        } else if value.open || value.texts.is_empty() && !value.code {
            self.confirm("runs code that is only known when it runs");
        }
        let mut result = Value::nothing();
        for text in &value.texts {
            let made = self.maybe(|c| c.script(text));
            result.add(&made);
        }
        result.code = true;
        result
    }

    // --- pipelines and redirections ----------------------------------------

    fn pipeline(&mut self, t: &Tree, i: usize) -> Value {
        let mut input: Option<Value> = None;
        for &kid in t.children(i) {
            let output = match t.kind(kid) {
                "Command" => self.command(t, kid, input.as_ref()),
                _ => self.eval(t, kid),
            };
            input = Some(output);
        }
        input.unwrap_or_default()
    }

    pub fn redirects(&mut self, t: &Tree, redirects: &[usize], output: &Value) {
        for &i in redirects {
            if t.kind(i) != "FileRedirection" {
                continue;
            }
            let target = self.all(t, t.children(i));
            let origin = if output.download {
                Origin::Downloaded
            } else {
                Origin::Written
            };
            self.write(&target, t.detail(i) != "Append", origin);
        }
    }

    // --- .NET --------------------------------------------------------------

    fn static_member(
        &mut self,
        t: &Tree,
        class: usize,
        member: Option<&str>,
        arguments: &[Value],
    ) -> Value {
        let written = t.name(class).to_owned();
        let name = names::type_name(&written);
        let mut from = Value::nothing();
        for argument in arguments {
            from.taint(argument);
        }
        let first = arguments.first().cloned().unwrap_or_default();
        let member = member.map(str::to_lowercase);
        if t.kind(class) != "TypeExpression" || member.is_none() {
            self.confirm("uses a class that is only known when it runs");
            return Value::open();
        }
        let member = member.unwrap_or_default();
        match (name.as_str(), member.as_str()) {
            ("scriptblock" | "management.automation.scriptblock", "create") => {
                return self.run_text(&first);
            }
            ("io.directory" | "io.file", "delete") => {
                // There is no recycle bin, no question and no `-WhatIf` here.
                self.confirm(format!("calls '[{written}]::{member}'"));
                self.remove(&first, name == "io.directory", true);
                return Value::nothing();
            }
            ("io.directory" | "io.file", "move") => {
                self.moves(&first, arguments.get(1), true);
                return Value::nothing();
            }
            (_, "new") if names::is_file_type(&name) => {
                let mut value = first;
                value.files = true;
                return value;
            }
            (_, "new") if names::is_safe_type(&name) => return from.changed(),
            ("io.path", "combine" | "join") => {
                let mut value = Value::text("");
                for (n, argument) in arguments.iter().enumerate() {
                    if n > 0 {
                        value = value.then(&Value::text(r"\"));
                    }
                    value = value.then(argument);
                }
                return value;
            }
            ("io.path", "getfullpath") => return first,
            ("environment", "getenvironmentvariable") => {
                return match first.one() {
                    Some(name) => self.variable(&format!("env:{name}")),
                    None => Value::open(),
                };
            }
            _ => {}
        }
        if !names::is_safe_static(&name, &member) {
            self.confirm(format!("calls '[{written}]::{member}'"));
        }
        from.changed()
    }

    fn invoke_member(&mut self, t: &Tree, i: usize) -> Value {
        let kids = t.children(i);
        let [of, member, arguments @ ..] = kids else {
            return self.unknown(t, i);
        };
        let target = self.eval(t, *of);
        let name = self.eval(t, *member);
        let immediate = matches!(
            name.one().map(str::to_lowercase).as_deref(),
            Some("foreach" | "where")
        );
        let current = immediate.then(|| std::mem::replace(&mut self.current, target.clone()));
        let before = std::mem::replace(&mut self.immediate, immediate);
        let arguments: Vec<Value> = arguments.iter().map(|&k| self.eval(t, k)).collect();
        self.immediate = before;
        if let Some(current) = current {
            self.current = current;
        }
        if t.detail(i) == "Static" {
            return self.static_member(t, *of, name.one(), &arguments);
        }
        self.method(&target, name.one(), &arguments)
    }

    /// Check calling a method of a value.
    pub fn method(&mut self, target: &Value, name: Option<&str>, arguments: &[Value]) -> Value {
        let Some(name) = name.map(str::to_lowercase) else {
            self.confirm("calls a method that is only known when it runs");
            return Value::open();
        };
        let first = arguments.first().cloned().unwrap_or_default();
        match name.as_str() {
            "invoke" | "invokereturnasis" | "getnewclosure" | "getsteppablepipeline" => {
                if target.download {
                    self.remote_code();
                } else if !target.code {
                    self.confirm("runs code that is only known when it runs");
                }
                target.clone()
            }
            "delete" => {
                self.remove(target, true, false);
                Value::nothing()
            }
            "kill" | "closemainwindow" => {
                self.stops(target, true);
                Value::nothing()
            }
            "foreach" | "where" => {
                if !first.code || first.open && first.texts.is_empty() && !first.code {
                    self.confirm("calls a method that GiCo cannot follow");
                }
                let mut value = if name == "where" {
                    target.clone()
                } else {
                    first
                };
                value.narrow = true;
                value.code = false;
                value.open = true;
                value
            }
            "downloadstring"
            | "downloaddata"
            | "openread"
            | "getstringasync"
            | "downloadstringtaskasync" => {
                let mut value = Value::open();
                value.download = true;
                value
            }
            "downloadfile" => {
                let file = arguments.get(1).cloned().unwrap_or_else(Value::open);
                self.write(&file, true, Origin::Downloaded);
                Value::nothing()
            }
            _ => {
                let reads =
                    name.starts_with("get") || matches!(name.as_str(), "tostring" | "equals");
                if !names::is_safe_method(&name) || target.files && !reads {
                    self.confirm(format!("calls the method '{name}'"));
                }
                let mut value = target.changed();
                for argument in arguments {
                    value.taint(argument);
                }
                value
            }
        }
    }
}

/// The name of a variable without its scope: `global:x` is `x`.
fn plain_name(name: &str) -> String {
    let name = name.to_lowercase();
    for scope in [
        "global:",
        "script:",
        "local:",
        "private:",
        "using:",
        "variable:",
    ] {
        if let Some(rest) = name.strip_prefix(scope) {
            return rest.to_owned();
        }
    }
    name
}

/// The value of a property. Only the ones with a path are followed.
fn property(of: &Value, name: Option<&str>) -> Value {
    let mut of = of.clone();
    of.code = false;
    match name.map(str::to_lowercase).as_deref() {
        Some("fullname" | "pspath" | "path" | "providerpath" | "definition" | "content") => {
            of.files = false;
            of
        }
        // The id of every process is every process.
        _ => of.changed(),
    }
}

/// What a backtick means in double quotes and bare words.
fn unescape(text: &str, quoted: bool) -> String {
    let text = if quoted {
        text.replace("\"\"", "\"")
    } else {
        text.to_owned()
    };
    let mut out = String::new();
    let mut chars = text.chars();
    while let Some(c) = chars.next() {
        if c != '`' {
            out.push(c);
            continue;
        }
        match chars.next() {
            Some('n') => out.push('\n'),
            Some('r') => out.push('\r'),
            Some('t') => out.push('\t'),
            Some('0') => out.push('\0'),
            Some(c) => out.push(c),
            None => {}
        }
    }
    out
}

/// Some text makes PowerShell load other files while it is only being parsed.
fn loads_when_parsed(text: &str) -> Option<&'static str> {
    let text = text.to_lowercase().replace('`', "");
    let word_at = |word: &str| {
        text.match_indices(word)
            .filter(|(at, _)| {
                let before = text[..*at].chars().next_back();
                let after = text[at + word.len()..].chars().next();
                before.is_none_or(|c| !c.is_alphanumeric() && !"_-$.\\/:".contains(c))
                    && after.is_none_or(|c| !c.is_alphanumeric() && !"_-.\\/:=".contains(c))
            })
            .map(|(at, _)| at)
            .next()
    };
    if word_at("using").is_some() && (text.contains("module") || text.contains("assembly")) {
        return Some("'using' loads other files");
    }
    if word_at("configuration").is_some_and(|at| text[at..].contains('{')) {
        return Some("it contains a 'configuration' block");
    }
    text.contains("#requires")
        .then_some("'#requires' loads other files")
}
