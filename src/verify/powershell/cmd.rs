//! Command lines for `cmd.exe`. They have other rules than PowerShell: `^` and
//! `%NAME%`, and options that need no space, as in `rd/s/q`.

use super::eval::Checker;
use super::places::Place;
use super::value::{Origin, Value};
use super::Kind;

/// Commands that `cmd.exe` has itself.
const BUILTINS: &[&str] = &[
    "assoc", "break", "call", "cd", "chdir", "cls", "color", "copy", "date", "del", "dir", "dpath",
    "echo", "endlocal", "erase", "exit", "for", "ftype", "goto", "if", "md", "mkdir", "mklink",
    "move", "path", "pause", "popd", "prompt", "pushd", "rd", "rem", "ren", "rename", "rmdir",
    "set", "setlocal", "shift", "start", "time", "title", "type", "ver", "verify", "vol",
];

/// Split like a Windows program does: at spaces outside double quotes.
pub fn words(text: &str) -> Vec<String> {
    split(text, false)
}

fn split(text: &str, builtin: bool) -> Vec<String> {
    let mut found = Vec::new();
    let mut word = String::new();
    let (mut quoted, mut started) = (false, false);
    for c in text.chars() {
        let ends = c.is_whitespace() || builtin && ",;=".contains(c);
        if c == '"' {
            quoted = !quoted;
            started = true;
        } else if ends && !quoted {
            if started {
                found.push(std::mem::take(&mut word));
            }
            started = false;
        } else {
            word.push(c);
            started = true;
        }
    }
    if started {
        found.push(word);
    }
    found
}

#[derive(Default)]
struct Step {
    text: String,
    /// Files that output goes to, and whether it is added at the end.
    writes: Vec<(String, bool)>,
    /// It reads what the step before writes.
    piped: bool,
}

/// Split a line at `&`, `|`, brackets and redirections.
fn steps(line: &str, quotes: bool) -> Vec<Step> {
    let chars: Vec<char> = line.chars().collect();
    let mut found = vec![Step::default()];
    let mut quoted = false;
    let mut i = 0;
    while let Some(&c) = chars.get(i) {
        i += 1;
        let step = found.last_mut().expect("never empty");
        match c {
            '"' if quotes => {
                quoted = !quoted;
                step.text.push(c);
            }
            '"' => step.text.push(' '),
            '^' if !quoted => {
                step.text.extend(chars.get(i));
                i += 1;
            }
            '&' | '|' | '(' | ')' | '\n' | '\r' if !quoted => {
                let double = chars.get(i) == Some(&c);
                i += usize::from(double);
                found.push(Step {
                    piped: c == '|' && !double,
                    ..Step::default()
                });
            }
            '>' | '<' if !quoted => {
                let adds = c == '>' && chars.get(i) == Some(&'>');
                i += usize::from(adds);
                if step.text.ends_with(['1', '2']) {
                    step.text.pop();
                }
                while chars.get(i).is_some_and(|c| c.is_whitespace()) {
                    i += 1;
                }
                let mut file = String::new();
                let mut quoted = false;
                while let Some(&c) = chars.get(i) {
                    if c == '"' {
                        quoted = !quoted;
                    } else if !quoted && (c.is_whitespace() || "&|<>()".contains(c)) {
                        if !(c == '&' && file.is_empty()) {
                            break;
                        }
                        file.push(c);
                    } else {
                        file.push(c);
                    }
                    i += 1;
                }
                if c == '>' && !file.starts_with('&') {
                    step.writes.push((file, adds));
                }
            }
            _ => step.text.push(c),
        }
    }
    found
}

impl Checker<'_> {
    /// Check a line that `cmd.exe` would run.
    pub fn cmd_line(&mut self, line: &str, input: Option<&Value>) {
        if self.depth > 5 {
            self.confirm("the command has too many layers");
            return;
        }
        self.depth += 1;
        let line = self.cmd_variables(line);
        self.maybe(|c| c.cmd_steps(&line, true, input));
        if line.contains('"') {
            // PowerShell versions pass quotes on differently, so the line may
            // also be split inside them.
            let before = self.issues.len();
            self.maybe(|c| c.cmd_steps(&line, false, input));
            let extra = self.issues.split_off(before);
            for issue in extra {
                if issue.severity == super::Severity::Error && !issue.message.contains("not exist")
                {
                    self.issues.push(issue);
                }
            }
        }
        self.depth -= 1;
    }

    fn cmd_variables(&mut self, line: &str) -> String {
        let mut out = String::new();
        let mut rest = line;
        while let Some((before, after)) = rest.split_once('%') {
            out.push_str(before);
            let value = after
                .split_once('%')
                .filter(|(name, _)| !name.is_empty() && !name.contains([' ', ':', '"']));
            if let Some((name, after)) = value {
                if let Some(value) = (self.world.variable)(name) {
                    out.push_str(&value);
                    rest = after;
                    continue;
                }
            }
            out.push('%');
            rest = after;
        }
        out.push_str(rest);
        if out.contains(['%', '!']) {
            self.confirm("a part of the command for 'cmd' is only known when it runs");
        }
        out
    }

    fn cmd_steps(&mut self, line: &str, quotes: bool, input: Option<&Value>) {
        let mut previous = input.cloned();
        for step in steps(line, quotes) {
            let input = if step.piped {
                previous.clone()
            } else {
                input.cloned()
            };
            let output = self.cmd_step(step.text.trim(), input.as_ref());
            for (file, adds) in &step.writes {
                let origin = if output.download {
                    Origin::Downloaded
                } else {
                    Origin::Written
                };
                self.write(&Value::text(file), !adds, origin);
            }
            previous = Some(output);
        }
    }

    fn cmd_step(&mut self, text: &str, input: Option<&Value>) -> Value {
        let text = text.trim_start_matches(['@', ' ', ',', ';', '=', '\t']);
        if text.is_empty() {
            return Value::nothing();
        }
        // A name of a command of its own ends at the first other character.
        let letters = text
            .find(|c: char| !c.is_ascii_alphabetic())
            .unwrap_or(text.len());
        let name = text[..letters].to_lowercase();
        let after = &text[letters..];
        let ends = after.is_empty()
            || after.starts_with([' ', '\t', '/', '\\', '.', ',', ';', '=', ':', '+', '[', '"']);
        if ends && BUILTINS.contains(&name.as_str()) {
            return self.cmd_builtin(&name, after, input);
        }
        let mut words = words(text);
        if words.is_empty() {
            return Value::nothing();
        }
        let program = words.remove(0);
        let values: Vec<Value> = words.into_iter().map(Value::text).collect();
        self.program(&program.to_lowercase(), &values, input)
    }

    fn cmd_builtin(&mut self, name: &str, after: &str, input: Option<&Value>) -> Value {
        let mut options = Vec::new();
        let mut files = Vec::new();
        for word in split(after, true) {
            if word.starts_with('/') {
                options.extend(word.to_lowercase().split('/').skip(1).map(str::to_owned));
            } else if let Some((file, rest)) = word
                .split_once('/')
                .filter(|_| !word.contains(':') || !word.contains("//"))
            {
                files.push(file.to_owned());
                options.extend(rest.to_lowercase().split('/').map(str::to_owned));
            } else {
                files.push(word);
            }
        }
        // For `cmd`, `*.*` means every file, also those without a dot.
        let all = |files: &[String]| Value {
            texts: files.to_vec(),
            ..Value::default()
        };
        let has = |letter: &str| options.iter().any(|o| o.starts_with(letter));
        match name {
            "rd" | "rmdir" => self.remove(&all(&files), has("s"), false),
            "del" | "erase" => {
                // For a folder, `del` deletes the files in it.
                for file in &mut files {
                    let is_folder = self.places(&Value::text(file.as_str())).iter().any(
                        |(_, place)| matches!(place, Place::File(path) if self.kind(path) == Some(Kind::Folder)),
                    );
                    if is_folder {
                        file.push_str(r"\*");
                    }
                }
                self.remove(&all(&files), has("s"), false);
            }
            "cd" | "chdir" | "pushd" if !files.is_empty() => {
                let to = files.join(" ");
                if let Some((_, Place::File(path))) =
                    self.places(&Value::text(to)).into_iter().next()
                {
                    self.state.cwd = Value::text(path);
                }
            }
            "popd" => self.state.cwd = Value::open(),
            "copy" | "move" => {
                let (to, from) = match files.split_last() {
                    Some((to, from)) if !from.is_empty() => (Value::text(to), all(from)),
                    _ => (Value::text("."), all(&files)),
                };
                if name == "move" {
                    self.moves(&from, Some(&to), false);
                } else {
                    self.lands(&from, &to);
                }
            }
            "ren" | "rename" => {
                let from = files.first().cloned().unwrap_or_default();
                self.moves(
                    &Value::text(from.as_str()),
                    Some(&Value::text(from + ".renamed")),
                    false,
                );
            }
            "md" | "mkdir" => {
                for (_, place) in self.places(&all(&files)) {
                    if let Place::File(path) = place {
                        self.state
                            .created
                            .insert(path.to_lowercase(), Origin::Written);
                    }
                }
            }
            "mklink" => {
                self.confirm("creates a link: what is done to it later happens somewhere else")
            }
            "for" | "if" | "call" | "start" | "goto" => {
                self.confirm(format!("GiCo does not follow '{name}' of 'cmd'"));
                // Look for danger in every part that could be a command.
                let words: Vec<&str> = after.split_whitespace().collect();
                for i in 0..words.len() {
                    let command = words[i].trim_matches(['"', '\'', '@']);
                    let known = BUILTINS
                        .iter()
                        .any(|b| command.to_lowercase().starts_with(b))
                        || self.world.disk.program(command);
                    if known {
                        self.cmd_step(&words[i..].join(" "), input);
                    }
                }
            }
            "set" if !after.trim().is_empty() => {
                self.confirm("sets variables that change the rest of the command");
            }
            "assoc" | "ftype" | "date" | "time" | "path" | "color" | "prompt" => {
                let shows = files.is_empty() || options.iter().any(|o| o == "t");
                if !shows {
                    self.confirm(format!("'{name}' changes a setting"));
                }
            }
            _ => {}
        }
        // `echo text | program`
        match (name, input) {
            ("echo", _) => Value::text(after.trim()),
            (_, Some(input)) => input.changed(),
            _ => Value::open(),
        }
    }
}
