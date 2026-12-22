//! Commands of PowerShell itself: which parameters they were given, and what
//! they do to files, processes and settings.

use super::eval::Checker;
use super::names::{self, Parameter};
use super::places::{self, Place, Target};
use super::tree::Tree;
use super::value::{Origin, Value};
use super::Kind;

/// The arguments of a command.
#[derive(Default)]
struct Arguments {
    named: Vec<(String, Option<Value>)>,
    /// Without a name, and not known to belong to a parameter.
    rest: Vec<Value>,
    /// Some parameter is not known, or can mean several ones.
    unsure: Option<String>,
}

impl Arguments {
    fn get(&self, name: &str) -> Option<&Value> {
        self.named
            .iter()
            .find(|(known, _)| known == name)
            .and_then(|(_, value)| value.as_ref())
    }
    fn has(&self, name: &str) -> bool {
        self.named.iter().any(|(known, _)| known == name)
    }
    /// Is a switch on? `-Recurse:$false` is off.
    fn on(&self, name: &str) -> bool {
        self.named.iter().any(|(known, value)| {
            known == name && value.as_ref().and_then(Value::one) != Some("False")
        })
    }
    /// The paths of a command, also from the pipeline.
    fn paths(&self, input: Option<&Value>) -> Value {
        let mut paths = self.get("path").cloned().unwrap_or_default();
        if let Some(exact) = self.get("literalpath") {
            let mut exact = exact.clone();
            for text in &mut exact.texts {
                *text = text.replace('[', "`[");
            }
            paths.add(&exact);
        }
        for value in &self.rest {
            paths.add(value);
        }
        if let Some(input) = input {
            paths.add(input);
        }
        paths
    }
    fn everything(&self) -> impl Iterator<Item = &Value> {
        self.named
            .iter()
            .filter_map(|(_, value)| value.as_ref())
            .chain(&self.rest)
    }
}

enum Found<'a> {
    One(&'a Parameter),
    None,
    Several,
}

/// PowerShell accepts every start of a parameter's name that is clear.
fn find_parameter<'a>(list: &'a [Parameter], name: &str) -> Found<'a> {
    let name = name.to_lowercase();
    let exact = |p: &&Parameter| p.name == name || p.aliases.contains(&name);
    if let Some(found) = list.iter().find(exact) {
        return Found::One(found);
    }
    let mut starts = list.iter().filter(|p| {
        p.name.starts_with(&name) || p.aliases.iter().any(|alias| alias.starts_with(&name))
    });
    match (starts.next(), starts.next()) {
        (Some(one), None) => Found::One(one),
        (None, _) => Found::None,
        _ => Found::Several,
    }
}

/// `-OutVariable x` and similar set a variable. True for every start of them.
fn sets_variable(name: &str) -> bool {
    let name = name.to_lowercase();
    [
        "outvariable",
        "errorvariable",
        "warningvariable",
        "informationvariable",
        "pipelinevariable",
        "sessionvariable",
        "responseheadersvariable",
        "statuscodevariable",
    ]
    .iter()
    .any(|full| full.starts_with(&name))
        || matches!(
            name.as_str(),
            "ov" | "ev" | "wv" | "iv" | "pv" | "sv" | "rhv"
        )
}

/// What a name on the command line stands for.
enum Meaning {
    Command(String),
    Function,
    /// `Verb-Noun`, but GiCo does not know it.
    Unknown(String),
    Program(String),
}

impl Checker<'_> {
    fn meaning(&self, written: &str) -> Meaning {
        let mut name = written.trim().to_lowercase();
        if let Some((module, last)) = name.rsplit_once('\\') {
            // `Microsoft.PowerShell.Management\Remove-Item`
            let is_module = !module.contains([':', '/']) && !module.starts_with(['.', '~', '\\']);
            if is_module && (names::is_command_name(last) || module.starts_with("microsoft.")) {
                name = last.to_owned();
            }
        }
        for _ in 0..5 {
            let next = match self.state.aliases.get(&name) {
                Some(target) => target.clone(),
                None => match names::alias(&name, self.old) {
                    Some(target) => target.to_owned(),
                    None => break,
                },
            };
            name = next;
        }
        if names::is_known(&name) {
            return Meaning::Command(name);
        }
        // `C:` alone goes to that drive.
        if name.len() == 2 && name.ends_with(':') {
            return Meaning::Command("set-location".into());
        }
        if self.state.functions.contains(&name) {
            return Meaning::Function;
        }
        if names::is_command_name(&name) && !self.world.disk.program(&name) {
            return Meaning::Unknown(name);
        }
        Meaning::Program(name)
    }

    /// One command in a pipeline.
    pub fn command(&mut self, t: &Tree, i: usize, input: Option<&Value>) -> Value {
        let (redirects, parts): (Vec<usize>, Vec<usize>) = t
            .children(i)
            .iter()
            .partition(|&&k| t.kind(k).ends_with("Redirection"));
        let Some((&first, parts)) = parts.split_first() else {
            return Value::open();
        };
        if t.detail(i) == "Dot" {
            // A script in the same session can set variables and functions.
            self.state.loose |= t.kind(first) != "ScriptBlockExpression";
        }
        let output = if t.kind(first) == "ScriptBlockExpression" {
            self.run_block(t, first, parts, input)
        } else {
            let name = self.eval(t, first);
            self.named_command(t, &name, first, parts, input)
        };
        self.redirects(t, &redirects, &output);
        output
    }

    /// `& { ... }` and `. { ... }`
    fn run_block(
        &mut self,
        t: &Tree,
        block: usize,
        parts: &[usize],
        input: Option<&Value>,
    ) -> Value {
        for &part in parts {
            self.eval(t, part);
        }
        let mut value = self.with_block_input(input, |c| c.eval(t, block));
        value.code = false;
        value
    }

    /// Script blocks run at once here, with `$_` from the pipeline.
    fn with_block_input<T>(
        &mut self,
        input: Option<&Value>,
        check: impl FnOnce(&mut Self) -> T,
    ) -> T {
        let current = input.cloned().unwrap_or_else(Value::open);
        let current = std::mem::replace(&mut self.current, current);
        let immediate = std::mem::replace(&mut self.immediate, true);
        let result = check(self);
        self.immediate = immediate;
        self.current = current;
        result
    }

    fn named_command(
        &mut self,
        t: &Tree,
        name: &Value,
        first: usize,
        parts: &[usize],
        input: Option<&Value>,
    ) -> Value {
        if name.download {
            self.remote_code();
        }
        if name.code && name.texts.is_empty() {
            // The block was checked where it is written.
            for &part in parts {
                self.eval(t, part);
            }
            return Value::open();
        }
        if name.open || name.texts.is_empty() {
            self.confirm(format!(
                "the program is only known when it runs: '{}'",
                t.text(first)
            ));
        }
        let mut output = Value::nothing();
        for text in name.texts.iter().take(10) {
            output.add(&self.call(t, text, parts, input));
        }
        if name.texts.is_empty() {
            self.immediate = false;
            for &part in parts {
                self.eval(t, part);
            }
            output = Value::open();
        }
        output
    }

    fn call(&mut self, t: &Tree, written: &str, parts: &[usize], input: Option<&Value>) -> Value {
        match self.meaning(written) {
            Meaning::Command(name) => {
                let runs_now = matches!(
                    name.as_str(),
                    "foreach-object"
                        | "where-object"
                        | "select-object"
                        | "sort-object"
                        | "group-object"
                        | "measure-object"
                        | "measure-command"
                        | "invoke-command"
                        | "format-table"
                        | "format-list"
                        | "format-wide"
                        | "format-custom"
                );
                let arguments = if runs_now {
                    self.with_block_input(input, |c| c.arguments(t, &name, parts))
                } else {
                    self.arguments(t, &name, parts)
                };
                self.known_command(t, &name, &arguments, parts, input)
            }
            Meaning::Function => {
                self.arguments(t, "", parts);
                Value::open()
            }
            Meaning::Unknown(name) => {
                self.arguments(t, "", parts);
                self.confirm(format!("GiCo does not know what '{name}' does"));
                self.state.loose = true;
                self.state.may_create = true;
                self.state.built = false;
                Value::open()
            }
            Meaning::Program(name) => {
                let mut values = Vec::new();
                let mut rest_as_written = false;
                for &part in parts {
                    match t.kind(part) {
                        "CommandParameter" => {
                            // Programs get options as they are written.
                            match t.children(part).first() {
                                Some(&value) => {
                                    let (start, _) = t.span(part);
                                    let (from, _) = t.span(value);
                                    let option = t.slice(start, from).unwrap_or_default();
                                    let value = self.eval(t, value);
                                    values.push(Value::text(option).then(&value));
                                }
                                None => values.push(Value::text(t.text(part))),
                            }
                        }
                        _ => {
                            let value = self.eval(t, part);
                            if value.one() == Some("--%") {
                                rest_as_written = true;
                            } else if rest_as_written {
                                let text = value.one().unwrap_or_default();
                                values.extend(text.split_whitespace().map(Value::text));
                            } else {
                                values.push(value);
                            }
                        }
                    }
                }
                if rest_as_written {
                    self.confirm("'--%' passes text on without any change");
                }
                self.program(&name, &values, input)
            }
        }
    }

    /// Match the arguments with the parameters of a command.
    fn arguments(&mut self, t: &Tree, command: &str, parts: &[usize]) -> Arguments {
        let list = names::parameters(command);
        let mut found = Arguments::default();
        let mut plain = Vec::new();
        let mut i = 0;
        while let Some(&part) = parts.get(i) {
            i += 1;
            if t.kind(part) != "CommandParameter" {
                let value = self.eval(t, part);
                if t.detail(part) == "Splatted" && t.kind(part) == "VariableExpression" {
                    found.unsure = Some(t.text(part));
                }
                plain.push(value);
                continue;
            }
            let written = t.name(part).to_owned();
            let attached = t.children(part).first().copied();
            let next = parts
                .get(i)
                .copied()
                .filter(|&next| t.kind(next) != "CommandParameter");
            if sets_variable(&written) {
                let name = attached
                    .or(next)
                    .map(|k| self.eval(t, k))
                    .unwrap_or_default();
                for name in &name.texts {
                    let name = name.trim_start_matches('+').to_owned();
                    self.set(&name, Value::open());
                }
                if name.one().is_none() {
                    self.state.loose = true;
                }
            }
            let Some(list) = list else {
                let value = attached.map(|k| self.eval(t, k));
                found.named.push((written.to_lowercase(), value));
                continue;
            };
            match find_parameter(list, &written) {
                Found::One(parameter) => {
                    let value = match attached {
                        Some(value) => Some(self.eval(t, value)),
                        None if parameter.takes_value => {
                            i += usize::from(next.is_some());
                            next.map(|k| self.eval(t, k))
                        }
                        None => None,
                    };
                    found.named.push((parameter.name.clone(), value));
                }
                Found::None | Found::Several => {
                    let value = attached.map(|k| self.eval(t, k));
                    found.named.push((written.to_lowercase(), value));
                    found.unsure = Some(format!("-{written}"));
                }
            }
        }
        // Values without a name go to the free positions, in order.
        let mut positions: Vec<&Parameter> = list
            .unwrap_or_default()
            .iter()
            .filter(|p| p.position.is_some() && !found.has(&p.name))
            .filter(|p| p.name != "literalpath" && !(p.name == "path" && found.has("literalpath")))
            .collect();
        positions.sort_by_key(|p| p.position);
        let mut positions = positions.into_iter();
        for value in plain {
            match positions.next() {
                Some(parameter) => found.named.push((parameter.name.clone(), Some(value))),
                None => found.rest.push(value),
            }
        }
        found
    }

    fn known_command(
        &mut self,
        t: &Tree,
        name: &str,
        a: &Arguments,
        parts: &[usize],
        input: Option<&Value>,
    ) -> Value {
        let nothing = Value::nothing();
        let given = input.unwrap_or(&nothing);
        // What a command returns contains what it was given.
        let mut result = given.changed();
        for value in a.everything() {
            result.taint(value);
        }
        if !names::is_harmless(name) {
            if let Some(option) = &a.unsure {
                self.confirm(format!(
                    "GiCo cannot tell what '{option}' means for '{name}'"
                ));
            }
            // With `-WhatIf`, PowerShell only says what it would do.
            let only_shows = a.on("whatif") && a.get("whatif").is_none();
            if only_shows && a.unsure.is_none() && !name.starts_with("invoke-") {
                return result;
            }
        }
        let destination = || a.get("destination").cloned();
        match name {
            // --- finding files
            "get-childitem" => return self.lists(a, input),
            "get-item" => {
                let mut value = a.paths(input);
                self.require(&value);
                value = self.absolute(&value);
                value.files = true;
                value.narrow |= a.has("filter") || a.has("include");
                return value;
            }
            "resolve-path" | "convert-path" => {
                let value = a.paths(input);
                self.require(&value);
                return self.absolute(&value);
            }
            "get-location" => return self.state.cwd.clone(),
            "join-path" => {
                let mut value = a.get("path").cloned().unwrap_or_default();
                for part in [a.get("childpath"), a.get("additionalchildpath")]
                    .into_iter()
                    .flatten()
                {
                    value = value.then(&Value::text(r"\")).then(part);
                }
                value.open |= !a.rest.is_empty();
                return value;
            }
            "split-path" => return result,
            "get-content"
            | "import-csv"
            | "import-clixml"
            | "get-filehash"
            | "get-acl"
            | "get-itemproperty"
            | "get-itempropertyvalue" => {
                let paths = a.paths(input.filter(|input| input.files));
                self.require(&paths);
            }

            // --- passing values on
            "write-output" | "tee-object" | "sort-object" => {
                if name == "tee-object" {
                    let file = a.get("filepath").or(a.get("literalpath"));
                    self.saves(file, !a.on("append"), given);
                    if let Some(variable) = a.get("variable") {
                        self.sets(variable, Value::open());
                    }
                }
                let mut value = given.clone();
                if name == "write-output" {
                    a.everything().for_each(|v| value.add(v));
                }
                return value;
            }
            "select-object" => {
                let mut value = given.clone();
                let some = [
                    "first",
                    "last",
                    "skip",
                    "skiplast",
                    "index",
                    "skipindex",
                    "unique",
                ];
                if some.iter().any(|name| a.has(name)) || a.unsure.is_some() {
                    value.narrow = true;
                    value.processes = false;
                }
                return value;
            }
            "where-object" => {
                let mut value = given.clone();
                if narrows(t, parts, a) {
                    value.narrow = true;
                    value.processes = false;
                }
                return value;
            }
            "foreach-object" => {
                if let Some(member) = a.get("membername").or(a.get("process")) {
                    if !member.code {
                        let arguments: Vec<Value> =
                            a.get("argumentlist").cloned().into_iter().collect();
                        let member = member.one().map(str::to_owned);
                        if member.as_deref().is_some_and(is_method) || member.is_none() {
                            return self.method(given, member.as_deref(), &arguments);
                        }
                        return result;
                    }
                }
                let mut value = Value::nothing();
                a.everything().for_each(|v| value.add(v));
                value.code = false;
                return value;
            }
            "get-process" => {
                let every = match a.get("name").or(a.rest.first()) {
                    Some(name) => name.texts.iter().any(|name| places::is_everything(name)),
                    None => !a.has("id") && !a.has("inputobject"),
                };
                result.processes = every;
                return result;
            }
            "receive-job" | "read-host" | "measure-command" | "invoke-command" | "start-job"
            | "start-threadjob" => {
                let remote = [
                    "computername",
                    "session",
                    "hostname",
                    "vmname",
                    "vmid",
                    "containerid",
                    "connectionuri",
                    "sshconnection",
                ];
                let code = a.everything().any(|value| value.code);
                if name == "invoke-command"
                    && (!code || remote.iter().any(|r| a.has(r)) && !only_code(a, &remote))
                {
                    self.confirm("runs commands on another computer or from a file");
                }
                if name.starts_with("start-") && !code {
                    self.confirm("runs code that GiCo does not see");
                }
            }

            // --- changing files
            "remove-item" => {
                let mut paths = a.paths(input);
                if let Some(filter) = a.get("filter").or(a.get("include")) {
                    paths.narrow |= !filter.texts.iter().any(|f| places::is_everything(f));
                }
                let recursive = a.on("recurse") || a.unsure.is_some();
                self.remove(&paths, recursive, false);
                return Value::nothing();
            }
            "clear-item" | "clear-content" => {
                let paths = a.paths(input);
                self.require(&paths);
                self.write(&paths, true, Origin::Written);
                return Value::nothing();
            }
            "set-content" | "add-content" | "out-file" | "export-csv" | "export-clixml" => {
                let file = a.get("path").or(a.get("filepath")).or(a.get("literalpath"));
                let adds = name == "add-content" || a.on("append") || a.on("noclobber");
                let mut from = given.clone();
                a.everything().for_each(|v| from.taint(v));
                self.saves(file, !adds, &from);
                return if a.on("passthru") {
                    result
                } else {
                    Value::nothing()
                };
            }
            "start-transcript" => {
                if a.has("path") || a.has("literalpath") {
                    self.saves(
                        a.get("path").or(a.get("literalpath")),
                        !a.on("append"),
                        given,
                    );
                }
            }
            "stop-transcript" => {}
            "new-item" | "mkdir" => return self.makes(name == "mkdir", a, input),
            "copy-item" => {
                let from = a.paths(input);
                self.require(&from);
                if a.has("tosession") || a.has("fromsession") {
                    self.confirm("copies files to or from another computer");
                    return Value::nothing();
                }
                let to = destination().unwrap_or_else(|| Value::text("."));
                self.lands(&from, &to);
                return Value::nothing();
            }
            "move-item" => {
                self.moves(&a.paths(input), destination().as_ref(), false);
                return Value::nothing();
            }
            "rename-item" => {
                let from = a.paths(input);
                self.moved_away(&from);
                let to = a.get("newname").cloned().unwrap_or_else(Value::open);
                // A script block makes a new name for each file.
                if let (Some(to), Some(from)) = (to.one(), from.one()) {
                    let folder = from.replace('/', "\\");
                    let folder = folder.rsplit_once('\\').map_or("", |(dir, _)| dir);
                    let to = if folder.is_empty() {
                        to.to_owned()
                    } else {
                        format!(r"{folder}\{to}")
                    };
                    self.write(&Value::text(to), true, Origin::Written);
                } else {
                    self.confirm("renames files to names that are only known when it runs");
                }
                return Value::nothing();
            }
            "set-item"
            | "set-itemproperty"
            | "new-itemproperty"
            | "remove-itemproperty"
            | "clear-itemproperty" => {
                let paths = a.paths(input);
                let only_environment = !paths.open
                    && !paths.texts.is_empty()
                    && self.places(&paths).iter().all(|(text, place)| {
                        let name = text.rsplit([':', '\\']).next().unwrap_or(text);
                        *place == Place::Environment && !names::is_vital_variable(name)
                    });
                if !only_environment {
                    self.confirm(format!("changes settings: '{}'", paths.texts.join("', '")));
                }
                self.state.loose = true;
            }
            "compress-archive" => {
                self.require(&a.paths(input));
                let adds = !a.on("force") || a.on("update");
                self.saves(a.get("destinationpath"), !adds, given);
                return result;
            }
            "expand-archive" => {
                self.require(&a.paths(input));
                if a.on("force") {
                    self.confirm("replaces existing files with the ones in the archive");
                }
                self.state.may_create = true;
                self.state.built = false;
            }

            // --- the network
            "invoke-webrequest" | "invoke-restmethod" => {
                if a.has("infile") {
                    self.confirm("sends a file to another computer");
                }
                match a.get("outfile") {
                    Some(file) => {
                        self.write(&file.clone(), true, Origin::Downloaded);
                        result = Value::nothing();
                        result.download = a.on("passthru");
                    }
                    None => result.download = true,
                }
                return result;
            }

            // --- where the command is
            "set-location" | "push-location" => {
                let to = a.paths(input);
                if name == "push-location" {
                    self.state.stack.push(self.state.cwd.clone());
                }
                if to.texts.is_empty() && !to.open {
                    if name == "set-location" {
                        self.state.cwd = Value::text(&self.world.home);
                    }
                    return Value::nothing();
                }
                if matches!(to.one(), Some("-" | "+")) {
                    self.state.cwd = Value::open();
                    return Value::nothing();
                }
                self.require(&to);
                let mut cwd = self.absolute(&to);
                cwd.files = false;
                self.state.cwd = cwd;
                return if a.on("passthru") {
                    result
                } else {
                    Value::nothing()
                };
            }
            "pop-location" => {
                self.state.cwd = self.state.stack.pop().unwrap_or_else(Value::open);
                return Value::nothing();
            }

            // --- variables and names
            "set-variable" | "new-variable" | "clear-variable" | "remove-variable" => {
                let value = a.get("value").cloned().unwrap_or_default();
                match a.get("name") {
                    Some(name) => self.sets(name, value.and(given).and(&Value::open())),
                    None => self.state.loose = true,
                }
                return Value::nothing();
            }
            "set-alias" | "new-alias" => {
                let of = |name| a.get(name).and_then(Value::one).map(str::to_lowercase);
                self.confirm("gives a command another name");
                match (of("name"), of("value")) {
                    (Some(name), Some(value)) => {
                        self.state.aliases.insert(name, value);
                    }
                    _ => self.state.loose = true,
                }
                return Value::nothing();
            }
            "new-object" => {
                let class = a.get("typename").and_then(Value::one).map(names::type_name);
                let first = a.get("argumentlist").cloned().unwrap_or_default();
                match class.as_deref() {
                    Some(class) if names::is_file_type(class) => {
                        let mut value = first;
                        value.files = true;
                        return value;
                    }
                    Some(class) if names::is_safe_type(class) => {}
                    _ => self.confirm(format!(
                        "creates an object of the class '{}'",
                        class.unwrap_or_else(|| "unknown".into())
                    )),
                }
            }

            // --- running things
            "invoke-expression" => {
                let mut code = a.get("command").cloned().unwrap_or_default().and(given);
                a.rest.iter().for_each(|v| code.add(v));
                let mut value = self.run_text(&code);
                value.code = false;
                value.open = true;
                return value;
            }
            "invoke-item" => {
                let paths = a.paths(input);
                self.opens(&paths, &[], given);
            }
            "start-process" => {
                let file = a.get("filepath").cloned().unwrap_or_default();
                if a.has("verb") || a.has("credential") {
                    self.confirm("starts a program with other rights");
                }
                if a.get("windowstyle")
                    .is_some_and(|v| v.one() != Some("Normal") && v.one() != Some("Maximized"))
                {
                    self.confirm("starts a program in a hidden or small window");
                }
                for option in ["redirectstandardoutput", "redirectstandarderror"] {
                    if let Some(file) = a.get(option) {
                        self.write(&file.clone(), true, Origin::Written);
                    }
                }
                let mut values = Vec::new();
                for value in a.get("argumentlist").into_iter().chain(&a.rest) {
                    // The list becomes one line, which the program splits.
                    for text in &value.texts {
                        values.extend(super::cmd::words(text).into_iter().map(Value::text));
                    }
                    if value.open || value.download {
                        values.push(value.changed());
                    }
                }
                self.opens(&file, &values, given);
            }
            "stop-process" => {
                let force = a.on("force");
                if let Some(ids) = a.get("id") {
                    if ids.processes {
                        self.stops(ids, force);
                    } else if ids.open || ids.texts.is_empty() {
                        self.confirm("stops a process that is only known when it runs");
                    }
                    for id in &ids.texts {
                        match id.parse::<u32>() {
                            Ok(id) if id > 4 && (!self.sure || self.world.disk.process(id)) => {
                                self.warn(format!("stops the process {id}"));
                            }
                            _ => self.block(format!("there is no process '{id}' to stop"), None),
                        }
                    }
                    return Value::nothing();
                }
                match a.get("name") {
                    Some(names) if names.texts.iter().any(|name| places::is_everything(name)) => {
                        self.block("stops every process", None);
                    }
                    Some(names) if force || names.one().is_none_or(places::has_wildcard) => self
                        .confirm(format!(
                            "stops every process with the name '{}'",
                            names.texts.join("', '")
                        )),
                    Some(names) => self.warn(format!(
                        "stops every process with the name '{}'",
                        names.texts.join("', '")
                    )),
                    None => self.stops(a.get("inputobject").unwrap_or(given), force),
                }
                return Value::nothing();
            }

            "format-volume" | "clear-disk" | "initialize-disk" | "remove-partition"
            | "reset-physicaldisk" | "remove-storagepool" | "remove-virtualdisk" => {
                self.block(format!("'{name}' destroys everything on a disk"), None);
            }
            _ => {}
        }
        result
    }

    // --- files -------------------------------------------------------------

    /// The same places as complete paths, which stay right after `cd`.
    fn absolute(&self, value: &Value) -> Value {
        let mut out = Value {
            texts: Vec::new(),
            ..value.clone()
        };
        for (text, place) in self.places(value) {
            match place {
                Place::File(path) => out.texts.push(path),
                Place::Registry(key) => out.texts.push(format!("Registry::{key}")),
                Place::Environment | Place::Other => out.texts.push(text),
                Place::Device | Place::Unknown => out.open = true,
            }
        }
        out
    }

    /// The files that `Get-ChildItem` finds.
    fn lists(&mut self, a: &Arguments, input: Option<&Value>) -> Value {
        let mut paths = a.paths(input);
        if paths.is_nothing() {
            paths = self.state.cwd.clone();
        }
        self.require(&paths);
        let mut found = self.absolute(&paths);
        let filter = a.get("filter").or(a.get("include"));
        found.texts = found
            .texts
            .iter()
            .flat_map(|path| {
                let last = path.rsplit('\\').next().unwrap_or(path);
                let single = matches!(self.kind(path), Some(Kind::File { .. }));
                let folder = path.trim_end_matches('\\');
                let filters: Vec<&String> = filter.map_or(Vec::new(), |f| f.texts.iter().collect());
                if single {
                    vec![path.clone()]
                } else if filters.is_empty() {
                    if places::has_wildcard(last) {
                        vec![path.clone()]
                    } else {
                        vec![format!(r"{folder}\*")]
                    }
                } else {
                    let folder = if places::is_everything(last) {
                        folder.rsplit_once('\\').map_or(folder, |(dir, _)| dir)
                    } else {
                        folder
                    };
                    filters.iter().map(|f| format!(r"{folder}\{f}")).collect()
                }
            })
            .collect();
        found.open |= filter.is_some_and(|f| f.open);
        found.deep |= a.on("recurse") || a.has("depth");
        found.files = true;
        found
    }

    /// Check deleting files. `exact` paths have no wildcards.
    pub fn remove(&mut self, value: &Value, recursive: bool, exact: bool) {
        let mut value = value.clone();
        if exact {
            for text in &mut value.texts {
                *text = text.replace('[', "`[");
            }
        }
        if value.open || value.texts.is_empty() {
            self.confirm("deletes files that are only known when it runs");
        }
        let recursive = recursive || value.deep;
        let mut here = self.state.cwd.texts.clone();
        here.push(self.world.cwd.clone());
        for (text, place) in self.places(&value) {
            let path = match place {
                Place::File(path) => path,
                Place::Registry(key) => {
                    self.removes_key(&key);
                    continue;
                }
                Place::Environment => continue,
                Place::Device => {
                    self.block(format!("destroys data on a disk: '{text}'"), None);
                    continue;
                }
                Place::Other | Place::Unknown => {
                    self.confirm(format!("deletes '{text}'"));
                    continue;
                }
            };
            let pattern = places::has_wildcard(&path);
            let kind = self.kind(&path);
            match self.world.target(&path, value.narrow, &here) {
                Target::Protected if !recursive && matches!(kind, Some(Kind::File { .. })) => {
                    self.confirm(format!("deletes the system file '{text}'"));
                }
                Target::Protected => self.block(
                    format!("destructive: deletes a system or home folder: '{text}'"),
                    Some("narrow the target to a specific project directory"),
                ),
                Target::Working if recursive => self.block(
                    format!("destructive: deleting '{text}' would delete the current directory"),
                    Some("narrow the target to a specific build or temp directory"),
                ),
                _ if kind.is_none()
                    && !pattern
                    && !value.files
                    && self.sure
                    && !self.state.may_create
                    && !self.state.loose
                    && !value.open
                    && self.created(&path).is_none() =>
                {
                    self.block(format!("path does not exist: '{text}'"), None);
                }
                Target::Rebuildable => {
                    self.warn(format!(
                        "destructive: deletes '{text}' and everything in it"
                    ));
                }
                _ if recursive => {
                    self.confirm(format!(
                        "destructive: deletes '{text}' and everything in it"
                    ));
                }
                _ if pattern => self.confirm(format!("deletes every file that matches '{text}'")),
                _ if kind == Some(Kind::Folder) => {
                    self.confirm(format!("deletes the folder '{text}'"));
                }
                _ => self.warn(format!("deletes '{text}'")),
            }
        }
    }

    pub fn removes_key(&mut self, key: &str) {
        if places::is_vital_key(key) {
            self.block(
                format!("destructive: deletes a part of the registry that Windows needs: '{key}'"),
                None,
            );
        } else {
            self.confirm(format!("deletes the registry key '{key}'"));
        }
    }

    /// Files that will no longer be where they are.
    fn moved_away(&mut self, from: &Value) {
        self.require(from);
        if from.open || from.texts.is_empty() {
            self.confirm("moves files that are only known when it runs");
        }
        for (text, place) in self.places(from) {
            match place {
                Place::File(path) => match self.world.target(&path, from.narrow, &[]) {
                    Target::Protected => {
                        self.block(format!("moves a system or home folder: '{text}'"), None);
                    }
                    _ if self.world.is_system_file(&path) => {
                        self.confirm(format!("moves the system file '{text}'"));
                    }
                    _ => {}
                },
                Place::Registry(key) if places::is_vital_key(&key) => {
                    self.block(format!("moves a part of the registry: '{key}'"), None);
                }
                _ => self.confirm(format!("moves '{text}'")),
            }
        }
    }

    pub fn moves(&mut self, from: &Value, to: Option<&Value>, exact: bool) {
        self.moved_away(from);
        let to = to.cloned().unwrap_or_else(|| {
            if exact {
                Value::open()
            } else {
                Value::text(".")
            }
        });
        self.lands(from, &to);
    }

    /// Check what files copied or moved to `to` would replace.
    pub fn lands(&mut self, from: &Value, to: &Value) {
        if to.open || to.texts.is_empty() {
            self.confirm("puts files in a place that is only known when it runs");
        }
        for (text, place) in self.places(to) {
            let folder = match &place {
                Place::File(path) if self.kind(path) == Some(Kind::Folder) => path.clone(),
                _ => {
                    self.write(&Value::text(text), true, Origin::Written);
                    continue;
                }
            };
            if self.world.is_system_file(&folder) {
                self.confirm(format!("puts files in the system folder '{text}'"));
            }
            if from.open || from.texts.iter().any(|text| places::has_wildcard(text)) {
                self.confirm(format!("may replace files in '{text}'"));
            }
            for (_, source) in self.places(from) {
                let Place::File(source) = source else {
                    continue;
                };
                let name = source.rsplit('\\').next().unwrap_or_default();
                if name.is_empty() || places::has_wildcard(name) {
                    continue;
                }
                let path = format!(r"{}\{name}", folder.trim_end_matches('\\'));
                if self.kind(&path) == Some(Kind::Folder)
                    && self.kind(&source) == Some(Kind::Folder)
                    && !path.eq_ignore_ascii_case(&source)
                {
                    self.confirm(format!("may replace files in '{path}'"));
                }
                self.write(&Value::text(path), true, Origin::Written);
            }
        }
    }

    fn saves(&mut self, file: Option<&Value>, truncates: bool, from: &Value) {
        let origin = if from.download {
            Origin::Downloaded
        } else {
            Origin::Written
        };
        let file = file.cloned().unwrap_or_else(Value::open);
        self.write(&file, truncates, origin);
    }

    fn makes(&mut self, folder: bool, a: &Arguments, input: Option<&Value>) -> Value {
        let mut paths = a.get("path").cloned().unwrap_or_default();
        for value in &a.rest {
            paths.add(value);
        }
        if let Some(name) = a.get("name") {
            paths = if paths.is_nothing() {
                name.clone()
            } else {
                paths.then(&Value::text(r"\")).then(name)
            };
        } else if let Some(input) = input.filter(|_| paths.is_nothing()) {
            paths = input.clone();
        }
        let kind = a
            .get("itemtype")
            .map(|v| v.one().unwrap_or("?").to_lowercase());
        let folder = folder || kind.as_deref() == Some("directory");
        if !folder && !matches!(kind.as_deref(), None | Some("file")) {
            self.confirm("creates a link: what is done to it later happens somewhere else");
        }
        if folder {
            if paths.open || paths.texts.is_empty() {
                self.confirm("creates a folder with a name that is only known when it runs");
            }
            for (text, place) in self.places(&paths) {
                match place {
                    Place::File(path) => {
                        if self.world.is_system_file(&path) {
                            self.confirm(format!("creates the system folder '{text}'"));
                        }
                        self.state
                            .created
                            .insert(path.to_lowercase(), Origin::Written);
                    }
                    _ => self.confirm(format!("creates '{text}'")),
                }
            }
        } else {
            // Without `-Force` an existing file is left alone.
            self.write(&paths, a.on("force"), Origin::Written);
        }
        let mut value = self.absolute(&paths);
        value.files = true;
        value
    }

    /// `-Name` of `Set-Variable` and `-Variable` of `Tee-Object`.
    fn sets(&mut self, names: &Value, value: Value) {
        if names.open || names.texts.iter().any(|name| places::has_wildcard(name)) {
            self.state.loose = true;
        }
        for name in names.texts.clone() {
            let name = name.to_lowercase();
            if matches!(
                name.as_str(),
                "psdefaultparametervalues" | "executioncontext"
            ) {
                self.confirm(format!("changes '${name}', which changes what commands do"));
            }
            self.set(&name, value.clone());
        }
    }

    // --- processes and programs --------------------------------------------

    pub fn stops(&mut self, value: &Value, _force: bool) {
        if value.processes {
            self.block("stops every process", None);
        } else {
            self.confirm("stops processes that are only known when it runs");
        }
    }

    /// `Start-Process` and `Invoke-Item` open documents, folders and web pages
    /// and start programs.
    fn opens(&mut self, what: &Value, values: &[Value], input: &Value) {
        if what.download {
            self.remote_code();
        }
        if what.open || what.texts.is_empty() {
            self.confirm("opens something that is only known when it runs");
        }
        for text in &what.texts {
            let lower = text.to_lowercase();
            if lower.starts_with("https://") || lower.starts_with("http://") {
                continue;
            }
            let scheme = lower
                .split_once(':')
                .is_some_and(|(name, _)| name.len() > 1);
            if scheme && !lower.contains('\\') {
                self.confirm(format!("opens '{text}' with a program GiCo does not know"));
                continue;
            }
            let places = self.places(&Value::text(text));
            let known = places.iter().any(|(_, place)| {
                matches!(place, Place::File(path) if self.kind(path).is_some() || self.created(path).is_some())
            });
            let has_folder = text.contains(['\\', '/']) || text.starts_with(['.', '~']);
            if known || has_folder {
                self.runs_file(text);
                if !known {
                    continue;
                }
            }
            let program = !known || lower.ends_with(".exe");
            if program {
                self.program(&lower, values, Some(input).filter(|v| v.download));
            }
        }
    }

    /// Can this be a program that a build in the same command makes?
    fn builds(&self, path: &str) -> bool {
        let below = |dir: &str, path: &str| {
            let dir = format!(r"{}\", dir.trim_end_matches('\\')).to_lowercase();
            path.starts_with(&dir)
        };
        // Either can be written with short names.
        let real = |path: &str| {
            let real = self.world.disk.real(path);
            real.as_deref().unwrap_or(path).to_lowercase()
        };
        let cwd = &self.world.cwd;
        let target = real(path);
        let name = target.rsplit('\\').next().unwrap_or_default();
        self.state.built
            && !self.state.loose
            && below(&real(cwd), &target)
            && below(cwd, &path.to_lowercase())
            && (name.ends_with(".exe") || !name.contains('.'))
    }

    /// Check running or opening a file by its path. True if it is there.
    pub fn runs_file(&mut self, text: &str) -> bool {
        let mut there = false;
        for (_, place) in self.places(&Value::text(text)) {
            let Place::File(path) = place else {
                self.confirm(format!("runs '{text}'"));
                continue;
            };
            // The ending can be left out.
            let endings = ["", ".exe", ".cmd", ".bat", ".com", ".ps1"];
            let made = endings
                .iter()
                .find_map(|ending| self.created(&format!("{path}{ending}")));
            let exists = endings
                .iter()
                .any(|ending| self.kind(&format!("{path}{ending}")).is_some());
            there |= exists || made.is_some();
            if let Some(origin) = made {
                let how = match origin {
                    Origin::Downloaded => "downloads",
                    Origin::Written => "creates",
                };
                self.confirm(format!("runs '{text}', which this command {how} first"));
            } else if path.starts_with(r"\\") {
                self.confirm(format!("runs '{text}' from another computer"));
            } else if !exists && self.builds(&path) {
                // The build before it makes this program.
            } else if !exists {
                if self.sure && !self.state.may_create && !self.state.loose {
                    self.block(format!("program path does not exist: '{text}'"), None);
                } else {
                    self.confirm(format!("runs '{text}', which does not exist yet"));
                }
            }
        }
        there
    }
}

/// Were only parameters for code used, not one that names a computer? The code
/// can stand where a computer name could.
fn only_code(a: &Arguments, remote: &[&str]) -> bool {
    a.named
        .iter()
        .filter(|(name, _)| remote.contains(&name.as_str()))
        .all(|(_, value)| value.as_ref().is_some_and(|value| value.code))
}

/// `ForEach-Object Name` reads a property, `ForEach-Object Delete` calls a
/// method. Only properties that surely are none are let through.
fn is_method(name: &str) -> bool {
    !matches!(
        name.to_lowercase().as_str(),
        "name"
            | "fullname"
            | "length"
            | "basename"
            | "extension"
            | "directory"
            | "directoryname"
            | "lastwritetime"
            | "creationtime"
            | "id"
            | "processname"
            | "path"
            | "cpu"
            | "count"
            | "line"
            | "linenumber"
            | "filename"
            | "status"
            | "displayname"
            | "version"
            | "source"
            | "value"
            | "key"
            | "message"
            | "mode"
            | "definition"
            | "title"
            | "url"
    )
}

/// Does `Where-Object` leave anything out?
fn narrows(t: &Tree, parts: &[usize], a: &Arguments) -> bool {
    let compares = |t: &Tree, i: usize| {
        matches!(
            t.kind(i),
            "BinaryExpression" | "UnaryExpression" | "InvokeMemberExpression" | "Command"
        )
    };
    let current = |t: &Tree, i: usize| {
        t.kind(i) == "VariableExpression"
            && matches!(t.name(i).to_lowercase().as_str(), "_" | "psitem")
    };
    let block = parts.iter().any(|&part| {
        t.kind(part) == "ScriptBlockExpression" && t.any(part, &compares) && t.any(part, &current)
    });
    let value = a
        .get("value")
        .is_some_and(|value| !value.texts.iter().any(|text| places::is_everything(text)));
    block || value
}
