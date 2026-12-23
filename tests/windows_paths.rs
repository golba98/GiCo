//! Paths as people type them on Windows: `src\data.csv`, `SRC/data.csv`, `C:\x`.
#![cfg(windows)] // Elsewhere `\` is a normal letter, and `requests.rs` covers `/`.

mod support;

use std::path::Path;
use std::process::Command;

use gico::context::registry::{project_for, resolve_directory};
use serde_json::Value;

fn project() -> (tempfile::TempDir, std::path::PathBuf) {
    let temp = tempfile::tempdir().unwrap();
    let dir = support::real(temp.path()).join("My Project");
    std::fs::create_dir_all(dir.join("src")).unwrap();
    std::fs::write(dir.join("Cargo.toml"), "[package]\nname = \"demo\"\n").unwrap();
    std::fs::write(dir.join("src").join("data.csv"), "a,b\n1,2\n").unwrap();
    std::fs::write(dir.join("src").join("main.rs"), "fn main() {}\n").unwrap();
    (temp, dir)
}

/// GiCo's decision. The address has no model, so it must know the answer.
fn decide(request: &str, dir: &Path) -> Value {
    let output = Command::new(env!("CARGO_BIN_EXE_gico"))
        .args(["--no-cache", "--model", "none", "--backend", "ollama"])
        .args([
            "--endpoint",
            "http://127.0.0.1:9",
            "--proposal-json",
            request,
        ])
        .current_dir(dir)
        .envs(support::home_settings(dir.parent().unwrap()))
        .output()
        .unwrap();
    serde_json::from_slice(&output.stdout).unwrap_or_else(|_| panic!("{request}: {output:?}"))
}

#[test]
fn files_in_a_request_keep_their_backslashes() {
    let (_temp, dir) = project();
    for (request, wanted) in [
        (r"show the first 2 lines of src\data.csv", r"src\data.csv"),
        (r"show the first 2 lines of .\src\data.csv", r"src\data.csv"),
        (
            r#"show the first 2 lines of "src\data.csv""#,
            r"src\data.csv",
        ),
        (r"show the first 2 lines of src/data.csv", "src/data.csv"),
        (r"how many lines are in src\data.csv?", r"src\data.csv"),
        // A backslash in a pattern is part of it.
        (
            r"show lines matching the regex 'a\.b' in src\data.csv",
            r"'a\.b'",
        ),
    ] {
        let decision = decide(request, &dir);
        let command = decision["command"].as_str().unwrap_or_default();
        assert!(command.contains(wanted), "{request}: {decision}");
        assert_ne!(decision["verdict"], "Blocked", "{request}: {decision}");
    }
}

#[test]
fn folders_can_be_named_with_backslashes() {
    let (_temp, dir) = project();
    let src = dir.join("src");
    for request in [
        r"go to .\src".to_owned(),
        r"go to src".to_owned(),
        format!("go to {}", src.display()),
        format!("go to \"{}\"", src.display()),
        format!("cd {}", src.display()),
    ] {
        let found = resolve_directory(&request, &dir);
        assert_eq!(found.as_deref(), Ok(src.as_path()), "{request}");
    }
    let elsewhere = support::real(&std::env::temp_dir());
    for request in [
        format!("run the project in {}", dir.display()),
        format!("run this in {}", dir.display()),
    ] {
        let found = project_for(&elsewhere, &request);
        assert_eq!(found, Ok(Some(dir.clone())), "{request}");
    }
}
