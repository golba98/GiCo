//! Every command GiCo writes by itself, compared with a recorded list.
//!
//! `tests/written/linux.txt` was recorded with GiCo 0.4.0, before macOS and
//! Windows were supported. The commands for Linux must stay exactly the same.
//! To record a list again: `GICO_RECORD=1 cargo test --test written_commands`.
#![cfg(unix)] // These are the commands for Bash.

use std::path::{Path, PathBuf};

use gico::context::{ContextEngine, EngineConfig};

/// Programs that are "installed" here, so that the machine makes no difference.
const TOOLS: &[&str] = &[
    #[cfg(target_os = "macos")]
    "brew",
    "apt",
    "awk",
    "cargo",
    "cmake",
    "dotnet",
    "free",
    "g++",
    "git",
    "go",
    "gradle",
    "java",
    "jq",
    "just",
    "lsof",
    "make",
    "node",
    "npm",
    "ps",
    "python3",
    "ss",
    "df",
    "find",
];

/// A folder name, the files in it, and the requests made there.
type Project = (
    &'static str,
    &'static [(&'static str, &'static str)],
    &'static [&'static str],
);

const PROJECTS: &[Project] = &[
    (
        "files",
        &[
            ("a.txt", "b\na\n"),
            ("-dash.txt", "1\n"),
            ("cold room/it's π.csv", "1,2\n"),
            ("data.json", "[1]"),
            ("numbers", "3\n1\n"),
            ("tool.sh", "#!/bin/sh\n"),
            ("tool.py", "print(1)\n"),
        ],
        &[
            "list files",
            "find all python files",
            "find the largest files",
            "find the 5 largest log files",
            "what is using port 3000",
            "show the running processes",
            "how many processes are running",
            "install ripgrep",
            "install ripgrep and jq",
            "how much disk space is left",
            "show memory usage",
            "go home",
            "go to my downloads",
            "go to my videos",
            "go to cold room",
            "show the last 10 errors",
            "show the latest warnings from nginx.service",
            "show the cpu architecture",
            "print the basename of the current directory",
            "show the available space here",
            "how much space does this directory use",
            "show the 5 largest files",
            "show the 5 smallest files under \"cold room\"",
            "count the total lines in all py files",
            "run the script tool.sh",
            "run the python script tool.py",
            "create a file called new.txt containing hello",
            "create a file called \"new file.txt\" containing \"it's here\"",
            "create an empty file named empty.txt",
            "copy a.txt to b.txt",
            "copy -dash.txt to \"cold room/copy.txt\"",
            "join a.txt and numbers into both.txt",
            "append hello to a.txt",
            "collapse adjacent duplicates in a.txt",
            "show the first element of the array in data.json",
            "show the contents of a.txt",
            "show the contents of -dash.txt",
            "show the extension of a.txt",
            "show the value of name in data.json",
            "count the lines in a.txt",
            "count the words in \"cold room/it's π.csv\"",
            "count the bytes in a.txt",
            "count the characters in a.txt",
            "how many lines does a.txt have",
            "count the unique lines in a.txt",
            "show the first 3 lines of a.txt",
            "show the last 3 lines of a.txt",
            "show the first 4 bytes of a.txt",
            "show the first 4 characters of a.txt",
            "show the last 4 characters of a.txt",
            "show the second line of a.txt",
            "show the third line of -dash.txt",
            "show the second comma-separated field of \"cold room/it's π.csv\"",
            "show the second tab-separated field of a.txt",
            "show the first pipe-separated field of a.txt",
            "show the highest number in numbers",
            "show the lowest number in numbers",
            "sort a.txt",
            "sort numbers numerically",
            "sort numbers descending",
            "sort a.txt in reverse alphabetical order",
            "write sorted lines from a.txt to sorted.txt",
            "write unique sorted lines from a.txt to sorted.txt",
            "write sorted lines from a.txt to numbers and overwrite the destination",
            "sort a.txt numerically by the second comma-separated field descending",
            "sort a.txt by the first tab-separated field",
            "show the nonempty lines of a.txt",
            "show lines containing foo in a.txt",
            "show lines matching the regex 'a.b' in a.txt",
            "show lines excluding foo in a.txt",
            "count lines containing foo in a.txt",
            "show the line numbers containing foo in a.txt",
            "find files containing foo",
            "find files containing the regex 'a.b' under \"cold room\"",
            "find empty files",
            "find symbolic links",
            "find files larger than 1000 bytes",
            "find files named a.txt",
            "find markdown files in the current directory",
            "find .txt files except a.txt",
            "find files named missing.txt under nowhere",
            "show the contents of missing.txt",
            "copy a.txt to numbers",
        ],
    ),
    (
        "cargo",
        &[
            ("Cargo.toml", "[package]\nname = \"moss\"\nversion = \"0.1.0\"\n"),
            ("src/main.rs", "fn main() {}\n"),
            (".git/HEAD", "ref: refs/heads/main\n"),
        ],
        &[
            "build this project",
            "run this project",
            "build and run this project",
            "run the tests",
            "clean the build",
            "run this project in release mode",
            "run this project -- --name \"two words\"",
            "git status",
            "show my changes",
            "show the last 3 commits",
            "show the last commit for src/main.rs",
        ],
    ),
    (
        "npm",
        &[
            (
                "package.json",
                r#"{"name":"web","scripts":{"build":"tsc","test":"jest","dev":"vite","clean":"x"}}"#,
            ),
            ("package-lock.json", "{}"),
        ],
        &[
            "build this project",
            "run this project",
            "build and run this project",
            "run the tests",
            "clean the build",
            "start the dev server",
        ],
    ),
    (
        "python",
        &[
            ("requirements.txt", "requests\n"),
            ("main.py", "print('hi')\n"),
            (".venv/bin/python", "#!/bin/sh\n"),
        ],
        &[
            "build this project",
            "run this project",
            "run the tests",
            "clean the build",
        ],
    ),
    (
        "pyproject",
        &[
            (
                "pyproject.toml",
                "[project]\nname = \"radar\"\nversion = \"1\"\n[project.scripts]\nradar = \"radar:main\"\n",
            ),
            (".venv/bin/radar", "#!/bin/sh\n"),
        ],
        &["run this project"],
    ),
    (
        "cmake",
        &[
            (
                "CMakeLists.txt",
                "cmake_minimum_required(VERSION 3.25)\nproject(x)\nadd_executable(myapp main.cpp)\n",
            ),
            ("main.cpp", "int main(){}\n"),
        ],
        &[
            "build this project",
            "run this project",
            "build and run this project",
            "run the tests",
            "clean the build",
        ],
    ),
    (
        "cmake built",
        &[
            (
                "CMakeLists.txt",
                "project(x)\nadd_executable(myapp main.cpp)\n",
            ),
            ("main.cpp", "int main(){}\n"),
            ("build/CMakeCache.txt", "# cache\n"),
            ("build/myapp", "#!/bin/sh\n"),
        ],
        &[
            "build this project",
            "run this project",
            "build and run this project",
            "run the tests",
            "clean the build",
        ],
    ),
    (
        "make",
        &[("Makefile", "all:\n\tcc x\nrun: all\n\t./x\ntest:\n\t./t\nclean:\n\trm x\n")],
        &[
            "build this project",
            "run this project",
            "build and run this project",
            "run the tests",
            "clean the build",
        ],
    ),
    (
        "go",
        &[
            ("go.mod", "module example.com/x\n"),
            ("main.go", "package main\nfunc main() {}\n"),
        ],
        &[
            "build this project",
            "run this project",
            "build and run this project",
            "run the tests",
            "clean the build",
        ],
    ),
    (
        "cpp",
        &[("main.cpp", "int main() {}\n")],
        &["build this project", "run this project"],
    ),
    (
        "cpp nested",
        &[("code/main.cpp", "int main() {}\n")],
        &["build this project", "run this project"],
    ),
    (
        "dotnet",
        &[
            (
                "App.csproj",
                "<Project Sdk=\"Microsoft.NET.Sdk\"><PropertyGroup><OutputType>Exe</OutputType></PropertyGroup></Project>",
            ),
            ("Program.cs", "class P { static void Main() {} }\n"),
        ],
        &["build this project", "run this project"],
    ),
    (
        "gradle",
        &[
            (
                "build.gradle",
                "plugins { id 'application' }\napplication { mainClass = 'App' }\n",
            ),
            ("gradlew", "#!/bin/sh\n"),
        ],
        &["build this project", "run this project"],
    ),
    (
        "just",
        &[("justfile", "run:\n    echo hi\n")],
        &["run this project"],
    ),
];

fn executable(path: &Path) {
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755)).unwrap();
}

/// One line per request: the folder, the request and the command or answer.
fn written(home: &Path) -> String {
    let mut out = String::new();
    for (name, files, requests) in PROJECTS {
        let dir = home.join(name);
        for (file, contents) in *files {
            let path = dir.join(file);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(&path, contents).unwrap();
            if contents.starts_with("#!") {
                executable(&path);
            }
        }
        let raw = ContextEngine::new(EngineConfig {
            cache_dir: None,
            ..Default::default()
        })
        .scan(&dir)
        .unwrap();
        for request in *requests {
            let answer = match gico::plan::plan(&raw, request) {
                None => "(asks the model)".into(),
                Some(plan) if plan.command.is_empty() => {
                    format!("(says) {}", plan.note.unwrap_or_default())
                }
                Some(plan) => plan.command,
            };
            let answer = answer
                .replace(home.to_str().unwrap(), "{home}")
                .replace(std::env::temp_dir().to_str().unwrap(), "{temp}")
                .replace('\n', "\\n");
            out.push_str(&format!("{name} | {request}\n    {answer}\n"));
        }
    }
    out
}

#[test]
fn commands_are_the_ones_that_were_recorded() {
    let temp = tempfile::tempdir().unwrap();
    let home = temp.path().canonicalize().unwrap();
    let bin = home.join("bin");
    std::fs::create_dir(&bin).unwrap();
    for tool in TOOLS {
        std::fs::write(bin.join(tool), "#!/bin/sh\nexit 1\n").unwrap();
        executable(&bin.join(tool));
    }
    for dir in ["Downloads", "Videos", "Movies"] {
        std::fs::create_dir(home.join(dir)).unwrap();
    }
    std::env::set_var("PATH", &bin);
    std::env::set_var("HOME", &home);
    for name in ["XDG_CONFIG_HOME", "XDG_DATA_HOME", "XDG_CACHE_HOME"] {
        std::env::remove_var(name);
    }

    let actual = written(&home);
    let file = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("tests/written")
        .join(format!("{}.txt", std::env::consts::OS));
    if std::env::var_os("GICO_RECORD").is_some() {
        std::fs::write(&file, &actual).unwrap();
        return;
    }
    let expected = std::fs::read_to_string(&file).unwrap();
    let wrong: Vec<_> = expected
        .split("\n")
        .zip(actual.split("\n"))
        .filter(|(a, b)| a != b)
        .map(|(a, b)| format!("  expected {a}\n  got      {b}"))
        .collect();
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
    assert_eq!(expected.lines().count(), actual.lines().count());
}
