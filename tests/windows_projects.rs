//! GiCo builds and starts small projects with their real tools on Windows.
//!
//! A project whose tool is not installed is named and left out.
#![cfg(windows)] // `written_commands_work.rs` and the launch tests cover Bash.

mod support;

use std::path::Path;
use std::process::{Command, Stdio};

use serde_json::Value;

struct Project {
    tool: &'static str,
    files: &'static [(&'static str, &'static str)],
    request: &'static str,
    /// What the command must print.
    prints: &'static str,
}

const PROJECTS: &[Project] = &[
    Project {
        tool: "cargo",
        files: &[
            (
                "Cargo.toml",
                "[package]\nname = \"demo\"\nversion = \"0.1.0\"\nedition = \"2021\"\n",
            ),
            (
                "src/main.rs",
                "fn main() { println!(\"cargo says hello\"); }\n",
            ),
        ],
        request: "build and run this project",
        prints: "cargo says hello",
    },
    Project {
        tool: "cmake",
        files: &[
            (
                "CMakeLists.txt",
                "cmake_minimum_required(VERSION 3.20)\nproject(demo CXX)\nadd_executable(demo main.cpp)\n",
            ),
            (
                "main.cpp",
                "#include <cstdio>\nint main() { std::puts(\"cmake says hello\"); }\n",
            ),
        ],
        request: "compile and run this project",
        prints: "cmake says hello",
    },
    Project {
        tool: "g++",
        files: &[(
            "main.cpp",
            "#include <cstdio>\nint main() { std::puts(\"g++ says hello\"); }\n",
        )],
        request: "compile and run this C++ project",
        prints: "g++ says hello",
    },
    Project {
        tool: "npm",
        files: &[
            (
                "package.json",
                r#"{"name":"demo","version":"1.0.0","scripts":{"test":"node test.js"}}"#,
            ),
            ("package-lock.json", "{}"),
            ("test.js", "console.log('npm says hello')\n"),
        ],
        request: "run the tests",
        prints: "npm says hello",
    },
    Project {
        tool: "python",
        files: &[
            ("requirements.txt", ""),
            ("main.py", "print('python says hello')\n"),
        ],
        request: "run this project",
        prints: "python says hello",
    },
    Project {
        tool: "dotnet",
        files: &[
            (
                "demo.csproj",
                "<Project Sdk=\"Microsoft.NET.Sdk\"><PropertyGroup><OutputType>Exe</OutputType>\
                 <TargetFramework>netVERSION</TargetFramework></PropertyGroup></Project>\n",
            ),
            (
                "Program.cs",
                "System.Console.WriteLine(\"dotnet says hello\");\n",
            ),
        ],
        request: "run this project",
        prints: "dotnet says hello",
    },
];

fn has(tool: &str) -> bool {
    gico::platform::find_program(Path::new("."), tool).is_some()
}

/// The version of .NET to build for, such as `9.0`.
fn dotnet_version() -> String {
    let output = Command::new("dotnet").arg("--version").output().unwrap();
    let text = String::from_utf8(output.stdout).unwrap();
    text.split('.').take(2).collect::<Vec<_>>().join(".")
}

fn problem(shell: &Path, project: &Project) -> Option<String> {
    let temp = tempfile::tempdir().unwrap();
    let dir = support::real(temp.path()).join("my project");
    for (name, text) in project.files {
        let path = dir.join(name);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        let text = match text.contains("netVERSION") {
            true => text.replace("VERSION", &dotnet_version()),
            false => (*text).to_owned(),
        };
        std::fs::write(path, text).unwrap();
    }
    // The address has no model, so GiCo must know the command itself.
    let output = Command::new(env!("CARGO_BIN_EXE_gico"))
        .args(["--no-cache", "--model", "none", "--backend", "ollama"])
        .args(["--endpoint", "http://127.0.0.1:9", "--proposal-json"])
        .arg(project.request)
        .current_dir(&dir)
        .envs(support::home_settings(temp.path()))
        .env("GICO_POWERSHELL", shell)
        .output()
        .unwrap();
    let Ok(decision) = serde_json::from_slice::<Value>(&output.stdout) else {
        return Some(format!("{}: {output:?}", project.tool));
    };
    let Some(command) = decision["command"].as_str() else {
        return Some(format!("{}: {decision}", project.tool));
    };
    if decision["verdict"] != "Valid" {
        return Some(format!("{}: {decision}", project.tool));
    }
    let output = Command::new(shell)
        .args(["-NoLogo", "-NoProfile", "-Command", command])
        .current_dir(&dir)
        .stdin(Stdio::null())
        .output()
        .unwrap();
    let shown = String::from_utf8_lossy(&output.stdout);
    let good = output.status.success() && shown.contains(project.prints);
    (!good).then(|| {
        let errors = String::from_utf8_lossy(&output.stderr);
        format!("{}: {command}\n{shown}\n{errors}", project.tool)
    })
}

#[test]
fn projects_are_built_and_started() {
    let mut problems = Vec::new();
    for shell in support::powershells() {
        for project in PROJECTS {
            if !has(project.tool) {
                eprintln!("left out, not installed: {}", project.tool);
                continue;
            }
            problems.extend(problem(&shell, project));
        }
    }
    assert!(problems.is_empty(), "{}", problems.join("\n\n"));
}
