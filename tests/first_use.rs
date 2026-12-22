//! The first minutes with GiCo: clear errors, setup, and a command line that
//! accepts options in any place.

use std::{
    io::{BufRead, BufReader, Read, Write},
    net::TcpListener,
    path::Path,
    process::{Command, Output},
    time::Duration,
};

use gico::llm::{Backend, LlmClient};
use serde_json::json;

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
