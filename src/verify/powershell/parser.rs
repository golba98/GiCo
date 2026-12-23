//! PowerShell's own parser, in a helper process that serves the whole session.
//!
//! The helper only parses: it never runs the text. Commands go in through its
//! standard input as numbers and come back as plain ASCII, so that no encoding
//! can change them, and never appear in a script or on a command line.

use std::collections::HashMap;
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::mpsc::{Receiver, RecvTimeoutError};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use serde::Deserialize;

const SCRIPT: &str = include_str!("parser.ps1");
/// How long PowerShell may take, also for starting.
const PATIENCE: Duration = Duration::from_secs(5);

/// One part of a command.
#[derive(Clone, Debug, Deserialize)]
pub struct Node(
    /// The number of the part around it, or -1.
    pub i32,
    /// The class of PowerShell's syntax tree, without `Ast` at the end.
    pub String,
    /// Where it starts and ends, in UTF-16 units.
    pub usize,
    pub usize,
    /// Its name or value.
    pub String,
    pub String,
);

#[derive(Debug, Default, Deserialize)]
pub struct Parsed {
    /// Why PowerShell refuses the text.
    #[serde(default)]
    pub errors: Vec<String>,
    #[serde(default)]
    pub nodes: Vec<Node>,
    #[serde(default)]
    failed: Option<String>,
}

#[derive(Deserialize)]
struct Hello {
    version: String,
}

struct Running {
    child: Child,
    input: ChildStdin,
    lines: Receiver<String>,
}

impl Running {
    fn start(host: &Path) -> Result<(Self, String), String> {
        let mut command = Command::new(host);
        command
            .args(["-NoLogo", "-NoProfile", "-NonInteractive", "-Command"])
            .arg(SCRIPT)
            .env_remove("OPENAI_API_KEY")
            // Windows does not let anybody delete the folder a program is in.
            .current_dir(host.parent().unwrap_or(Path::new("/")))
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null());
        crate::platform::keep_from_interrupts(&mut command);
        let mut child = command
            .spawn()
            .map_err(|error| format!("PowerShell did not start: {error}"))?;
        let input = child.stdin.take().expect("piped");
        let output = child.stdout.take().expect("piped");
        let (send, lines) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            for line in BufReader::new(output).lines().map_while(Result::ok) {
                if send.send(line).is_err() {
                    break;
                }
            }
        });
        let running = Self {
            child,
            input,
            lines,
        };
        let hello = running.line(PATIENCE)?;
        let hello: Hello = serde_json::from_str(&hello)
            .map_err(|_| "PowerShell's parser is not available".to_owned())?;
        Ok((running, hello.version))
    }

    fn line(&self, patience: Duration) -> Result<String, String> {
        self.lines
            .recv_timeout(patience)
            .map_err(|error| match error {
                RecvTimeoutError::Timeout => "PowerShell's parser took too long".into(),
                RecvTimeoutError::Disconnected => "PowerShell's parser ended".into(),
            })
    }

    fn parse(&mut self, text: &str) -> Result<Parsed, String> {
        let mut line = String::new();
        for unit in text.encode_utf16() {
            if !line.is_empty() {
                line.push(' ');
            }
            line.push_str(&unit.to_string());
        }
        line.push('\n');
        self.input
            .write_all(line.as_bytes())
            .and_then(|()| self.input.flush())
            .map_err(|_| "PowerShell's parser ended".to_owned())?;
        let parsed: Parsed = serde_json::from_str(&self.line(PATIENCE)?)
            .map_err(|_| "PowerShell's parser gave no clear answer".to_owned())?;
        match parsed.failed {
            Some(reason) => Err(format!("PowerShell's parser failed: {reason}")),
            None => Ok(parsed),
        }
    }
}

impl Drop for Running {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

#[derive(Default)]
struct State {
    running: Option<Running>,
    version: Option<String>,
    /// How long the last start took.
    started_in: Duration,
    answers: HashMap<String, Arc<Parsed>>,
}

/// The parser of one PowerShell. It starts when it is needed first.
pub struct Parser {
    host: PathBuf,
    state: Mutex<State>,
}

impl Parser {
    pub fn new(host: impl Into<PathBuf>) -> Self {
        Self {
            host: host.into(),
            state: Mutex::default(),
        }
    }

    fn state(&self) -> std::sync::MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn start(&self, state: &mut State) -> Result<(), String> {
        if state.running.is_none() {
            let began = Instant::now();
            let (running, version) = Running::start(&self.host)?;
            state.started_in = began.elapsed();
            state.version = Some(version);
            state.running = Some(running);
        }
        Ok(())
    }

    /// The version of PowerShell, such as `7.6.11` or `5.1.26100.1`.
    pub fn version(&self) -> Result<String, String> {
        let mut state = self.state();
        if state.version.is_none() {
            self.start(&mut state)?;
        }
        Ok(state.version.clone().unwrap_or_default())
    }

    /// How long PowerShell needed to start.
    pub fn started_in(&self) -> Duration {
        self.state().started_in
    }

    pub fn parse(&self, text: &str) -> Result<Arc<Parsed>, String> {
        let mut state = self.state();
        if let Some(known) = state.answers.get(text) {
            return Ok(known.clone());
        }
        self.start(&mut state)?;
        let running = state.running.as_mut().expect("just started");
        match running.parse(text) {
            Ok(parsed) => {
                let parsed = Arc::new(parsed);
                state.answers.insert(text.to_owned(), parsed.clone());
                Ok(parsed)
            }
            Err(reason) => {
                // The next command gets a new helper.
                state.running = None;
                Err(reason)
            }
        }
    }
}
