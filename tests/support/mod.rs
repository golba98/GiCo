//! Shared by the tests: a terminal driven with real keystrokes, and the prompt
//! a model would get.
#![allow(dead_code)] // Not every test program uses all of it.

use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::mpsc;
use std::time::{Duration, Instant};

use portable_pty::{CommandBuilder, PtySize};

pub struct PtySession {
    pub writer: Box<dyn Write + Send>,
    pub child: Box<dyn portable_pty::Child + Send + Sync>,
    pub rx: mpsc::Receiver<u8>,
    pub master: Box<dyn portable_pty::MasterPty + Send>,
}

pub fn spawn_pty(cmd: CommandBuilder) -> PtySession {
    spawn_pty_at_width(cmd, 100)
}

pub fn spawn_pty_at_width(cmd: CommandBuilder, cols: u16) -> PtySession {
    let pair = portable_pty::native_pty_system()
        .openpty(PtySize {
            rows: 24,
            cols,
            pixel_width: 0,
            pixel_height: 0,
        })
        .expect("openpty");
    let child = pair.slave.spawn_command(cmd).expect("spawn");
    drop(pair.slave);
    let mut reader = pair.master.try_clone_reader().expect("reader");
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        let mut buf = [0u8; 4096];
        loop {
            match reader.read(&mut buf) {
                Ok(0) | Err(_) => break,
                Ok(n) => {
                    for b in &buf[..n] {
                        if tx.send(*b).is_err() {
                            return;
                        }
                    }
                }
            }
        }
    });
    let mut writer = pair.master.take_writer().expect("writer");
    if cfg!(windows) {
        // A console of Windows first asks where the cursor is, and waits.
        writer.write_all(b"\x1b[1;1R").unwrap();
        writer.flush().unwrap();
    }
    PtySession {
        writer,
        child,
        rx,
        master: pair.master,
    }
}

impl PtySession {
    pub fn send(&mut self, s: &str) {
        self.writer.write_all(s.as_bytes()).unwrap();
        self.writer.flush().unwrap();
    }

    /// Collect output until `needle` appears or timeout elapses.
    pub fn read_until(&self, needle: &str, timeout: Duration) -> String {
        let deadline = Instant::now() + timeout;
        let mut out = Vec::new();
        while Instant::now() < deadline {
            match self.rx.recv_timeout(Duration::from_millis(100)) {
                Ok(b) => {
                    out.push(b);
                    if String::from_utf8_lossy(&out).contains(needle) {
                        break;
                    }
                }
                Err(mpsc::RecvTimeoutError::Timeout) => {}
                Err(mpsc::RecvTimeoutError::Disconnected) => break,
            }
        }
        String::from_utf8_lossy(&out).into_owned()
    }

    /// Collect output for a fixed duration.
    pub fn read_for(&self, dur: Duration) -> String {
        let deadline = Instant::now() + dur;
        let mut out = Vec::new();
        while Instant::now() < deadline {
            if let Ok(b) = self.rx.recv_timeout(Duration::from_millis(50)) {
                out.push(b);
            }
        }
        String::from_utf8_lossy(&out).into_owned()
    }

    pub fn wait(&mut self) -> Option<i32> {
        let mut killer = self.child.clone_killer();
        let deadline = Instant::now() + Duration::from_secs(20);
        loop {
            match self.child.try_wait() {
                Ok(Some(status)) => return Some(status.exit_code() as i32),
                Ok(None) => {}
                Err(_) => return None,
            }
            if Instant::now() > deadline {
                let _ = killer.kill();
                return None;
            }
            std::thread::sleep(Duration::from_millis(100));
        }
    }
}

/// What this system calls the same thing.
pub fn pick<T>(unix: T, windows: T) -> T {
    if cfg!(windows) {
        windows
    } else {
        unix
    }
}

/// Steps that each run only if the one before succeeded.
pub fn steps(steps: &[&str]) -> String {
    match steps {
        [first, rest @ ..] if cfg!(windows) && !rest.is_empty() => {
            format!("{first}; if ($?) {{ {} }}", self::steps(rest))
        }
        _ => steps.join(" && "),
    }
}

/// Settings that make `home` the home folder of a program, with everything GiCo
/// saves inside it.
pub fn home_settings(home: &Path) -> Vec<(&'static str, PathBuf)> {
    if cfg!(windows) {
        return vec![
            ("USERPROFILE", home.to_owned()),
            ("APPDATA", home.join(".config")),
            ("LOCALAPPDATA", home.join(".data")),
        ];
    }
    vec![
        ("HOME", home.to_owned()),
        ("ZDOTDIR", home.to_owned()),
        ("XDG_CONFIG_HOME", home.join(".config")),
        ("XDG_DATA_HOME", home.join(".data")),
    ]
}

/// The path as GiCo writes it: without links, and on Windows without `\\?\`.
pub fn real(path: &Path) -> PathBuf {
    gico::platform::canonicalize(path).unwrap()
}

/// A file that counts as a program, by its path without an ending.
pub fn make_program(root: &Path, path: &str) {
    let file = root.join(format!("{path}{}", std::env::consts::EXE_SUFFIX));
    std::fs::create_dir_all(file.parent().unwrap()).unwrap();
    std::fs::write(&file, "#!/bin/sh\ntouch ran-unapproved\n").unwrap();
    gico::platform::make_program(&file).unwrap();
}

/// Every PowerShell to test with: both versions on Windows, and elsewhere the
/// one that `GICO_PWSH` names.
pub fn powershells() -> Vec<PathBuf> {
    if !cfg!(windows) {
        return std::env::var_os("GICO_PWSH")
            .map(Into::into)
            .into_iter()
            .collect();
    }
    let old = std::env::var_os("SystemRoot").unwrap();
    let old = Path::new(&old).join(r"System32\WindowsPowerShell\v1.0\powershell.exe");
    let new = gico::platform::find_program(Path::new(r"C:\"), "pwsh");
    [Some(old), new].into_iter().flatten().collect()
}

/// macOS and Windows usually treat `a.txt` and `A.TXT` as the same file, but
/// both can be told not to. So this asks the disk that holds the test's files.
pub fn ignores_case(dir: &Path) -> bool {
    std::fs::write(dir.join(".case-check"), "").unwrap();
    let ignores = dir.join(".CASE-CHECK").exists();
    std::fs::remove_file(dir.join(".case-check")).unwrap();
    ignores
}

/// The first message for the model, exactly as it is sent.
pub fn prompt_for(dir: &Path, request: &str) -> String {
    prompt_with_budget(
        dir,
        request,
        gico::context::EngineConfig::default().budget_tokens,
    )
}

pub fn prompt_with_budget(dir: &Path, request: &str, budget_tokens: usize) -> String {
    let engine = gico::context::ContextEngine::new(gico::context::EngineConfig {
        cache_dir: None,
        budget_tokens,
        ..Default::default()
    });
    let raw = engine.scan(dir).unwrap();
    let client =
        gico::llm::LlmClient::new(gico::llm::Backend::Ollama, "http://127.0.0.1:9", "fixture");
    gico::discovery::prompt(&client, &engine, &raw, request, None, false).0
}
