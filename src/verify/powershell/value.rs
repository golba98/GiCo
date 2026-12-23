//! What the checker knows about a value and about the state of the session.

use std::collections::{HashMap, HashSet};

/// More alternatives than this are not followed.
const MOST_TEXTS: usize = 100;

/// Everything a value may be.
#[derive(Clone, Debug, Default)]
pub struct Value {
    /// The elements of a list, or alternatives. Files found by a pattern are
    /// one text, such as `C:\src\*.log`.
    pub texts: Vec<String>,
    /// It may also be something else.
    pub open: bool,
    /// Contains something from the network.
    pub download: bool,
    /// Every process there is.
    pub processes: bool,
    /// Files that were searched for in all folders below.
    pub deep: bool,
    /// Only some of what the texts describe.
    pub narrow: bool,
    /// Objects for files, registry keys and similar, not text.
    pub files: bool,
    /// Contains a script block. Its commands were checked where it is written.
    pub code: bool,
}

impl Value {
    pub fn nothing() -> Self {
        Self::default()
    }
    pub fn text(text: impl Into<String>) -> Self {
        Self {
            texts: vec![text.into()],
            ..Self::default()
        }
    }
    pub fn open() -> Self {
        Self {
            open: true,
            ..Self::default()
        }
    }
    /// The only text it can be.
    pub fn one(&self) -> Option<&str> {
        match self.texts.as_slice() {
            [text] if !self.open && !self.code => Some(text),
            _ => None,
        }
    }
    pub fn is_nothing(&self) -> bool {
        self.texts.is_empty() && !self.open && !self.code
    }
    pub fn add(&mut self, other: &Self) {
        for text in &other.texts {
            if !self.texts.contains(text) {
                self.texts.push(text.clone());
            }
        }
        if self.texts.len() > MOST_TEXTS {
            self.texts.truncate(MOST_TEXTS);
            self.open = true;
        }
        self.open |= other.open;
        self.narrow |= other.narrow;
        self.code |= other.code;
        self.files |= other.files;
        self.deep |= other.deep;
        self.taint(other);
    }
    pub fn and(mut self, other: &Self) -> Self {
        self.add(other);
        self
    }
    /// Remember where the parts of a new value came from.
    pub fn taint(&mut self, other: &Self) {
        self.download |= other.download;
        self.processes |= other.processes;
    }
    /// Something unknown that was made from this.
    pub fn changed(&self) -> Self {
        let mut value = Self::open();
        value.taint(self);
        value
    }
    /// This text, then the other one.
    pub fn then(&self, other: &Self) -> Self {
        // A list becomes one text with spaces, or whatever `$OFS` says.
        let lists = self.texts.len() > 1 || other.texts.len() > 1;
        let mut value = Self {
            open: self.open || other.open || self.code || other.code || lists,
            ..Self::default()
        };
        let empty = [String::new()];
        let of = |value: &Self| -> Vec<String> {
            if value.texts.is_empty() && !value.open {
                empty.to_vec()
            } else {
                value.texts.clone()
            }
        };
        for a in of(self) {
            for b in of(other) {
                if value.texts.len() < MOST_TEXTS {
                    value.texts.push(format!("{a}{b}"));
                }
            }
        }
        value.taint(self);
        value.taint(other);
        value
    }
}

/// Where a file that the command itself creates comes from.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Origin {
    Written,
    Downloaded,
}

#[derive(Clone, Debug, Default)]
pub struct State {
    pub vars: HashMap<String, Value>,
    /// Environment variables that the command changes.
    pub env: HashMap<String, Value>,
    pub cwd: Value,
    pub stack: Vec<Value>,
    pub aliases: HashMap<String, String>,
    pub functions: HashSet<String>,
    pub created: HashMap<String, Origin>,
    /// A program may have created files that GiCo cannot name.
    pub may_create: bool,
    /// Only tools that build this project may have done that.
    pub built: bool,
    /// Variables may have been set in a place GiCo does not see.
    pub loose: bool,
}

fn join_maps(into: &mut HashMap<String, Value>, other: HashMap<String, Value>, unset: &Value) {
    for (name, value) in into.iter_mut() {
        value.add(other.get(name).unwrap_or(unset));
    }
    for (name, value) in other {
        into.entry(name).or_insert_with(|| value.and(unset));
    }
}

impl State {
    /// Either this state or the other one.
    pub fn join(&mut self, other: State) {
        join_maps(&mut self.vars, other.vars, &Value::text(""));
        join_maps(&mut self.env, other.env, &Value::open());
        self.cwd.add(&other.cwd);
        if self.stack.len() != other.stack.len() {
            self.stack.clear();
        } else {
            for (mine, its) in self.stack.iter_mut().zip(&other.stack) {
                mine.add(its);
            }
        }
        self.aliases.extend(other.aliases);
        self.functions.extend(other.functions);
        self.created.extend(other.created);
        self.may_create |= other.may_create;
        self.built &= other.built;
        self.loose |= other.loose;
    }
}
