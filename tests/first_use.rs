//! The first minutes with GiCo: clear errors, setup, and a command line that
//! accepts options in any place.

mod support;

use std::{
    io::{BufRead, BufReader, Read, Write},
    net::TcpListener,
    path::Path,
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

fn environment(home: &Path) -> Vec<(&'static str, String)> {
    vec![
        ("HOME", home.display().to_string()),
        ("ZDOTDIR", home.display().to_string()),
        ("XDG_DATA_HOME", home.join(".data").display().to_string()),
        ("NO_COLOR", "1".into()),
    ]
}

const UNSET: &[&str] = &[
    "GICO_MOCK_COMMAND",
    "GICO_MODEL",
    "GICO_ENDPOINT",
    "GICO_BACKEND",
    "XDG_CONFIG_HOME",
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
    let expected = format!("Ollama is not running at {endpoint}. Start it with: ollama serve");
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

fn setup_in_terminal(home: &Path, arguments: &[&str]) -> PtySession {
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
    let mut session = setup_in_terminal(home.path(), &["--endpoint", &endpoint, "setup"]);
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
        let mut session = setup_in_terminal(home.path(), &["--endpoint", &endpoint, "setup"]);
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
    let mut session = setup_in_terminal(home.path(), given);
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
    let mut session = setup_in_terminal(home.path(), &["--endpoint", &endpoint, "setup"]);
    let shown = session.read_until("ollama pull", LONG);
    assert!(shown.contains("No model is installed"), "{shown:?}");
    assert_eq!(session.wait(), Some(2));
    assert_eq!(saved_model(home.path()), None);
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
    let mut session = setup_in_terminal(home.path(), &[&server[..], &["setup"]].concat());
    session.read_until("Model number", LONG);
    session.send("1\r");
    assert_eq!(session.wait(), Some(0));
    assert_eq!(saved_model(home.path()).as_deref(), Some("local.gguf"));
}
