//! The first minutes with GiCo: clear errors, setup, and a command line that
//! accepts options in any place.

mod support;

#[cfg(unix)]
use gico::platform::{System, SYSTEM};
use std::{
    io::{BufRead, BufReader, Read, Write},
    net::TcpListener,
    path::{Path, PathBuf},
    process::{Command, Output},
    time::Duration,
};

use gico::llm::{Backend, LlmClient};
use portable_pty::CommandBuilder;
use serde_json::json;
use support::{spawn_pty, PtySession};

const LONG: Duration = Duration::from_secs(5);

/// An Ollama server with these models. Chat requests get status 404.
fn ollama(models: &'static [&'static str]) -> String {
    let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
    let endpoint = format!("http://{}", listener.local_addr().unwrap());
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let mut stream = stream.unwrap();
            let mut reader = BufReader::new(stream.try_clone().unwrap());
            let mut first = String::new();
            reader.read_line(&mut first).unwrap();
            let mut length = 0;
            loop {
                let mut line = String::new();
                reader.read_line(&mut line).unwrap();
                if let Some(value) = line.to_lowercase().strip_prefix("content-length:") {
                    length = value.trim().parse().unwrap();
                }
                if line.trim().is_empty() {
                    break;
                }
            }
            let mut body = vec![0; length];
            reader.read_exact(&mut body).unwrap();
            let mut status = "200 OK";
            let reply = if first.contains("/api/tags") {
                let list: Vec<_> = models
                    .iter()
                    .map(|m| json!({"name":m,"digest":"abc"}))
                    .collect();
                json!({ "models": list })
            } else if first.contains("/v1/models") {
                let list: Vec<_> = models.iter().map(|m| json!({ "id": m })).collect();
                json!({ "data": list })
            } else if first.contains("/api/chat") {
                status = "404 Not Found";
                json!({"error":"model not found"})
            } else if first.contains("/api/ps") {
                json!({"models":[]})
            } else {
                json!({"version":"1", "capabilities":["completion"],
                    "details":{"quantization_level":"Q4"}})
            }
            .to_string();
            write!(
                stream,
                "HTTP/1.1 {status}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{reply}",
                reply.len()
            )
            .unwrap();
        }
    });
    endpoint
}

/// An address where nothing listens.
fn closed() -> String {
    let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
    format!("http://{}", listener.local_addr().unwrap())
}

fn environment(home: &Path) -> Vec<(&'static str, PathBuf)> {
    let mut settings = support::home_settings(home);
    settings.push(("NO_COLOR", "1".into()));
    settings
}

const UNSET: &[&str] = &[
    "GICO_MOCK_COMMAND",
    "GICO_MODEL",
    "GICO_ENDPOINT",
    "GICO_BACKEND",
];

fn gico(home: &Path, arguments: &[&str]) -> Output {
    let mut command = Command::new(env!("CARGO_BIN_EXE_gico"));
    command
        .args(arguments)
        .current_dir(home)
        .envs(environment(home));
    for name in UNSET {
        command.env_remove(name);
    }
    command.output().unwrap()
}

fn text(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).into_owned()
}

#[test]
fn a_stopped_ollama_is_named_with_the_way_to_start_it() {
    let home = tempfile::tempdir().unwrap();
    let endpoint = closed();
    let start = support::pick(
        "Start it with: ollama serve",
        "Open Ollama from the Start menu, or start it with: ollama serve",
    );
    let expected = format!("Ollama is not running at {endpoint}. {start}");
    for arguments in [
        &["publish the site"][..],
        &["models"],
        &["status"],
        &["setup"],
    ] {
        let output = gico(
            home.path(),
            &[&["--endpoint", &endpoint], arguments].concat(),
        );
        let error = text(&output.stderr);
        assert!(error.contains(&expected), "{arguments:?}: {error}");
        assert_eq!(output.status.code(), Some(2), "{arguments:?}");
    }
}

#[test]
fn a_missing_model_is_named_with_the_way_to_install_it() {
    let home = tempfile::tempdir().unwrap();
    let endpoint = ollama(&["other:7b"]);
    let expected = "The model small:1b is not installed. Install it with: ollama pull small:1b";
    for request in ["publish the site", "status", "setup"] {
        let output = gico(
            home.path(),
            &["--endpoint", &endpoint, "--model", "small:1b", request],
        );
        let error = text(&output.stderr);
        assert!(error.contains(expected), "{request}: {error}");
        assert_eq!(output.status.code(), Some(2), "{request}");
    }
}

#[test]
fn a_slow_model_is_not_reported_as_a_stopped_server() {
    // Accepts connections and never answers.
    let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
    let endpoint = format!("http://{}", listener.local_addr().unwrap());
    let client = LlmClient::new(Backend::Ollama, &endpoint, "small:1b");
    let error = client
        .request(
            "hello",
            &gico::harness::CancelToken::new(),
            None,
            Duration::from_millis(300),
        )
        .unwrap_err()
        .to_string();
    let expected = format!("Ollama at {endpoint} did not answer in time");
    assert!(error.contains(&expected), "{error}");
    assert!(!error.contains("not running"), "{error}");
}

fn in_terminal(home: &Path, arguments: &[&str]) -> PtySession {
    let mut cmd = CommandBuilder::new(env!("CARGO_BIN_EXE_gico"));
    cmd.args(arguments);
    for (name, value) in environment(home) {
        cmd.env(name, value);
    }
    for name in UNSET {
        cmd.env_remove(name);
    }
    cmd.cwd(home);
    spawn_pty(cmd)
}

fn saved_model(home: &Path) -> Option<String> {
    let text = std::fs::read_to_string(home.join(".config/gico/config.toml")).ok()?;
    let config: toml::Value = toml::from_str(&text).unwrap();
    Some(config["model"].as_str().unwrap().to_owned())
}

#[test]
fn setup_lets_the_user_pick_an_installed_model() {
    let home = tempfile::tempdir().unwrap();
    let endpoint = ollama(&["first:1b", "second:3b", "third:7b"]);
    let mut session = in_terminal(home.path(), &["--endpoint", &endpoint, "setup"]);
    let shown = session.read_until("Model number", LONG);
    assert!(
        shown.contains("1  first:1b") && shown.contains("3  third:7b"),
        "{shown:?}"
    );
    // Not on the list, so it is asked again.
    session.send("9\r");
    session.read_until("Model number", LONG);
    session.send("2\r");
    assert_eq!(session.wait(), Some(0));
    assert_eq!(saved_model(home.path()).as_deref(), Some("second:3b"));
    // The second time, Enter keeps the choice. A name also works.
    for (answer, expected) in [("\r", "second:3b"), ("third:7b\r", "third:7b")] {
        let mut session = in_terminal(home.path(), &["--endpoint", &endpoint, "setup"]);
        let shown = session.read_until("Enter keeps second:3b", LONG);
        assert!(shown.contains("second:3b  (current)"), "{shown:?}");
        session.send(answer);
        assert_eq!(session.wait(), Some(0));
        assert_eq!(saved_model(home.path()).as_deref(), Some(expected));
    }
}

#[test]
fn setup_with_a_model_or_without_a_terminal_does_not_ask() {
    let home = tempfile::tempdir().unwrap();
    let endpoint = ollama(&["first:1b", "second:3b"]);
    let given = &["--endpoint", &endpoint, "--model", "second:3b", "setup"];
    let mut session = in_terminal(home.path(), given);
    let shown = session.read_until("runner:", LONG);
    assert!(!shown.contains("Model number"), "{shown:?}");
    assert_eq!(session.wait(), Some(0));
    let output = gico(home.path(), &["--endpoint", &endpoint, "setup"]);
    assert_eq!(output.status.code(), Some(0), "{}", text(&output.stderr));
    assert_eq!(saved_model(home.path()).as_deref(), Some("second:3b"));
}

#[test]
fn setup_without_any_model_says_how_to_get_one() {
    let home = tempfile::tempdir().unwrap();
    let endpoint = ollama(&[]);
    let mut session = in_terminal(home.path(), &["--endpoint", &endpoint, "setup"]);
    let shown = session.read_until("ollama pull", LONG);
    assert!(shown.contains("No model is installed"), "{shown:?}");
    assert_eq!(session.wait(), Some(2));
    assert_eq!(saved_model(home.path()), None);
}

/// The request GiCo understood, from the prompt that `--dry-run` prints.
fn request_of(home: &Path, arguments: &[&str]) -> String {
    let output = gico(home, arguments);
    let shown = text(&output.stderr);
    let line = shown.lines().find_map(|line| line.strip_prefix("User: "));
    let line = line.unwrap_or_else(|| panic!("{arguments:?}: {output:?}"));
    serde_json::from_str(line).unwrap()
}

#[test]
fn options_work_before_and_after_the_request() {
    let home = tempfile::tempdir().unwrap();
    for (arguments, request) in [
        (&["--dry-run", "list files"][..], "list files"),
        (&["list files", "--dry-run"], "list files"),
        (&["list", "files", "--dry-run"], "list files"),
        (&["list", "--dry-run", "files"], "list files"),
        (
            &["list files", "--budget", "500", "--dry-run"],
            "list files",
        ),
        (&["list files", "--budget=500", "--dry-run"], "list files"),
        // Options that are not GiCo's belong to the request.
        (&["explain", "ls", "-la", "--dry-run"], "explain ls -la"),
        (
            &["explain", "tar", "--help", "--dry-run"],
            "explain tar --help",
        ),
        // After `--` nothing is an option.
        (&["--dry-run", "--", "list", "--json"], "list --json"),
        (
            &["--dry-run", "--", "--version of node"],
            "--version of node",
        ),
        (
            &["--dry-run", "run this", "--", "--port", "3000", "--json"],
            "run this -- --port 3000 --json",
        ),
        (&["run this", "--dry-run", "--", "-v"], "run this -- -v"),
        // A subcommand word that starts a sentence.
        (
            &["status", "of", "my", "repo", "--dry-run"],
            "status of my repo",
        ),
        (
            &["--dry-run", "status", "of", "my", "repo"],
            "status of my repo",
        ),
        (&["--dry-run", "setup", "my", "printer"], "setup my printer"),
        (
            &["--dry-run", "context", "of", "main.rs"],
            "context of main.rs",
        ),
        (&["--dry-run", "alias", "ls", "to", "ll"], "alias ls to ll"),
        (
            &["--dry-run", "auth", "login", "is", "broken"],
            "auth login is broken",
        ),
        (
            &["--dry-run", "help", "me", "find", "big", "files"],
            "help me find big files",
        ),
        (&["--dry-run", "models", "for", "sale"], "models for sale"),
        (&["--dry-run", "--", "status"], "status"),
    ] {
        assert_eq!(request_of(home.path(), arguments), request, "{arguments:?}");
    }
}

#[test]
fn subcommands_still_work_with_options_in_any_place() {
    let home = tempfile::tempdir().unwrap();
    let endpoint = ollama(&["first:1b"]);
    for arguments in [
        &["--endpoint", &endpoint, "--model", "first:1b", "status"][..],
        &["status", "--endpoint", &endpoint, "--model", "first:1b"],
    ] {
        let output = gico(home.path(), arguments);
        assert!(text(&output.stdout).contains("model: first:1b"));
        assert_eq!(output.status.code(), Some(0), "{arguments:?}");
    }
    let output = gico(home.path(), &["context", "--json"]);
    assert!(text(&output.stdout).starts_with('{'));
    // `verify` takes everything after it literally.
    let output = gico(home.path(), &["verify", "ls", "--json", "of", "--debug"]);
    assert!(text(&output.stdout).contains("command: ls --json of --debug"));
    let output = gico(home.path(), &["help", "verify"]);
    assert!(text(&output.stdout).contains("Usage: gico verify"));
    // Mistakes are explained and not sent to a model.
    for (arguments, expected) in [
        (&["--dryrun", "list files"][..], "--dryrun"),
        (&["auth", "logni"], "logni"),
        (&["auth"], "Usage: gico auth"),
        (&["alias"], "<NAME>"),
        (&["setup", "--zhs"], "--zhs"),
        (&["list files", "--budget", "many"], "many"),
        (&["list files", "--model"], "--model"),
    ] {
        let output = gico(home.path(), arguments);
        assert!(text(&output.stderr).contains(expected), "{output:?}");
        assert_eq!(output.status.code(), Some(2), "{arguments:?}");
    }
}

#[cfg(unix)] // `tests/windows_setup.rs` does this with PowerShell.
#[test]
fn setup_adds_and_removes_the_bash_hook() {
    let home = tempfile::tempdir().unwrap();
    let endpoint = ollama(&["first:1b"]);
    let file = home.path().join(match SYSTEM {
        System::MacOs => ".bash_profile",
        _ => ".bashrc",
    });
    let before = "export THEME=custom\n";
    std::fs::write(&file, before).unwrap();
    for _ in 0..2 {
        let output = gico(
            home.path(),
            &[
                "--endpoint",
                &endpoint,
                "--model",
                "first:1b",
                "setup",
                "--bash",
            ],
        );
        assert_eq!(output.status.code(), Some(0), "{}", text(&output.stderr));
        let after = std::fs::read_to_string(&file).unwrap();
        assert!(after.starts_with(before), "{after}");
        assert_eq!(after.matches("gico init-bash").count(), 1, "{after}");
        assert!(!home.path().join(".zshrc").exists());
    }
    let output = gico(home.path(), &["setup", "--remove-bash"]);
    assert_eq!(output.status.code(), Some(0));
    assert_eq!(std::fs::read_to_string(&file).unwrap(), before);
}

/// Terminal on a Mac starts Bash as a login shell. That reads only the first
/// one of these files, so a new file could hide the one a person uses.
#[cfg(target_os = "macos")] // Elsewhere a terminal reads `.bashrc`.
#[test]
fn setup_does_not_hide_the_startup_file_that_bash_reads() {
    let endpoint = ollama(&["first:1b"]);
    let options = ["--endpoint", &endpoint, "--model", "first:1b", "setup"];
    for (existing, used) in [
        (&[][..], ".bash_profile"),
        (&[".profile"], ".profile"),
        (&[".bash_login", ".profile"], ".bash_login"),
        (&[".bash_profile", ".profile"], ".bash_profile"),
        (&[".bashrc"], ".bash_profile"),
    ] {
        let home = tempfile::tempdir().unwrap();
        for name in existing {
            std::fs::write(home.path().join(name), "export MINE=1\n").unwrap();
        }
        let output = gico(home.path(), &[&options[..], &["--bash"]].concat());
        assert_eq!(output.status.code(), Some(0), "{}", text(&output.stderr));
        let with_hook: Vec<_> = [".bash_profile", ".bash_login", ".profile", ".bashrc"]
            .into_iter()
            .filter(|name| {
                std::fs::read_to_string(home.path().join(name))
                    .is_ok_and(|text| text.contains("gico init-bash"))
            })
            .collect();
        assert_eq!(with_hook, [used], "{existing:?}");
        let output = gico(home.path(), &["setup", "--remove-bash"]);
        assert_eq!(output.status.code(), Some(0));
        for name in existing {
            let after = std::fs::read_to_string(home.path().join(name)).unwrap();
            assert_eq!(after, "export MINE=1\n", "{name}");
        }
    }
}

#[cfg(unix)] // `tests/windows_setup.rs` does this with PowerShell.
#[test]
fn the_bash_hook_changes_the_directory_of_the_calling_shell() {
    let home = tempfile::tempdir().unwrap();
    // On macOS the temporary folder is reached through a symlink.
    let root = support::real(home.path());
    let start = root.join("start");
    let target = root.join("Development/9-Rust 'work';$data");
    std::fs::create_dir(&start).unwrap();
    std::fs::create_dir_all(target.join("project")).unwrap();
    std::fs::write(target.join("project/Cargo.toml"), "[workspace]").unwrap();
    let mut cmd = CommandBuilder::new("bash");
    cmd.args([
        "--norc",
        "-c",
        r#"set -u
eval "$(command gico init-bash)"
gico --no-cache "change to my Rust development directory"
rc=$?
printf 'shell-status=%s cwd=%s\n' "$rc" "$PWD"
gico verify 'cat missing.txt' >/dev/null
printf 'verify-status=%s\n' "$?""#,
    ]);
    for (name, value) in environment(home.path()) {
        cmd.env(name, value);
    }
    let bin = Path::new(env!("CARGO_BIN_EXE_gico")).parent().unwrap();
    let path = std::env::var("PATH").unwrap();
    cmd.env("PATH", format!("{}:{path}", bin.display()));
    cmd.env("TMPDIR", &start);
    cmd.cwd(&start);
    let mut session = spawn_pty(cmd);
    let output = session.read_until("↵ run", LONG);
    assert!(output.contains("9-Rust"), "{output}");
    session.send("\r");
    let expected = format!("shell-status=0 cwd={}", target.display());
    let output = session.read_until("verify-status=1", LONG);
    assert!(output.contains(&expected), "{output}");
    assert!(output.contains("verify-status=1"), "{output}");
    assert_eq!(session.wait(), Some(0));
    assert_eq!(std::fs::read_dir(start).unwrap().count(), 0);
}

#[test]
fn completions_exist_for_every_shell() {
    let home = tempfile::tempdir().unwrap();
    for shell in ["bash", "zsh", "fish", "powershell"] {
        let output = gico(home.path(), &["completions", shell]);
        assert_eq!(output.status.code(), Some(0), "{}", text(&output.stderr));
        let script = text(&output.stdout);
        for word in ["setup", "remove-bash", "dry-run", "proposal-json"] {
            assert!(script.contains(word), "{shell}: {word}");
        }
        for word in ["navigation-complete", "cd-hook-dir"] {
            assert!(!script.contains(word), "{shell}: {word}");
        }
        // Let the shell itself check the script, if it is installed.
        let file = home.path().join(shell);
        std::fs::write(&file, &script).unwrap();
        if cfg!(windows) || shell == "powershell" {
            // PowerShell has no such check, and `bash` can be the one of WSL.
            continue;
        }
        if let Ok(checked) = Command::new(shell).arg("-n").arg(&file).output() {
            assert!(checked.status.success(), "{checked:?}");
        }
    }
    let output = gico(home.path(), &["completions", "tcsh"]);
    assert_eq!(output.status.code(), Some(2));
    assert!(text(&output.stderr).contains("bash, zsh, fish, powershell"));
}

/// The README starts with `gico --backend llamacpp models`, before any model
/// name is known.
#[test]
fn a_provider_without_a_model_can_be_listed_and_set_up() {
    let home = tempfile::tempdir().unwrap();
    let endpoint = ollama(&["local.gguf"]);
    let server = ["--backend", "llamacpp", "--endpoint", &endpoint];
    let output = gico(home.path(), &[&server[..], &["models"]].concat());
    assert_eq!(output.status.code(), Some(0), "{}", text(&output.stderr));
    assert_eq!(text(&output.stdout), "local.gguf\n");
    for request in ["setup", "publish the site"] {
        let output = gico(home.path(), &[&server[..], &[request]].concat());
        assert_eq!(output.status.code(), Some(2), "{request}");
        let error = text(&output.stderr);
        assert!(error.contains("No model is set"), "{request}: {error}");
        assert!(error.contains("--model"), "{request}: {error}");
    }
    let mut session = in_terminal(home.path(), &[&server[..], &["setup"]].concat());
    session.read_until("Model number", LONG);
    session.send("1\r");
    assert_eq!(session.wait(), Some(0));
    assert_eq!(saved_model(home.path()).as_deref(), Some("local.gguf"));
}

#[test]
fn the_terminal_shows_only_the_reason_when_there_is_no_answer() {
    let home = tempfile::tempdir().unwrap();
    let endpoint = closed();
    let mut session = in_terminal(home.path(), &["--endpoint", &endpoint, "publish the site"]);
    let shown = session.read_until("c cancel", LONG);
    assert!(shown.contains("Ollama is not running"), "{shown:?}");
    assert!(!shown.contains("no command to verify"), "{shown:?}");
    session.send("c");
    assert_eq!(session.wait(), Some(2));
}
