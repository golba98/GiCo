//! Everyday requests, one line each: what GiCo answers by itself, and what it
//! leaves to the model.
//!
//! A fake Ollama server returns the right command for every request. GiCo must
//! show that command without blocking it. Nothing is executed.
#![cfg(unix)] // The commands are for Bash.

use std::{
    collections::HashMap,
    io::{BufRead, BufReader, Read, Write},
    net::{TcpListener, TcpStream},
    os::unix::fs::PermissionsExt,
    path::{Path, PathBuf},
    process::Command,
    sync::{
        atomic::{AtomicUsize, Ordering},
        Arc, LazyLock, Mutex,
    },
};

use serde_json::{json, Value};
use Expected::*;
use Project::*;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum Project {
    /// A Cargo project that uses git.
    Cargo,
    Npm,
    Python,
    /// C++ sources without a build system.
    Cpp,
    /// A Makefile with `check` and `distclean`, but no `test` or `clean`.
    Make,
    Empty,
}

#[derive(Clone, Copy, Debug)]
enum Expected {
    /// GiCo answers without the model.
    Shortcut(&'static str),
    /// The model is asked, and its command is shown.
    Model(&'static str),
    /// The model is asked, and its explanation is shown.
    Answer(&'static str),
    /// GiCo explains without the model why there is no command.
    Explains(&'static str),
}

const REQUESTS: &[(Project, &str, Expected)] = &[
    // One familiar word must not decide what the request means.
    (Cargo, "delete the test folder", Model("rm -r tests")),
    (Cargo, "list the test files", Model("ls tests")),
    (Cargo, "commit everything with message test", Model("git add -A && git commit -m test")),
    (Cargo, "start nginx", Model("sudo systemctl start nginx")),
    (Cargo, "open the readme", Model("xdg-open README.md")),
    (Cargo, "clean up my downloads folder", Model("ls -la ~/Downloads")),
    (Cargo, "show me the report", Model("cat report.md")),
    (Cargo, "what is the last digit of 2^10", Answer("4")),
    (Cargo, "create a new branch called dev", Model("git checkout -b dev")),
    (Cargo, "kill the process on port 3000", Model("fuser -k 3000/tcp")),
    (Cargo, "process the csv file", Model("cat data.csv")),
    (Cargo, "is docker running", Model("systemctl is-active docker")),
    (Cargo, "show memory usage of firefox", Model("ps -C firefox -o rss,cmd")),
    (Cargo, "install the requirements", Model("pip install -r requirements.txt")),
    (Cargo, "install dependencies", Model("cargo fetch")),
    (Cargo, "how do i install docker", Answer("Use your package manager.")),
    (Cargo, "find all public files", Model("find . -perm -o=r")),
    (Cargo, "find context files", Model("find . -name '*context*'")),
    (Cargo, "run the hello.py script", Model("python3 hello.py")),
    (Cargo, "open a.txt", Model("xdg-open a.txt")),
    (Cargo, "switch to the dev branch", Model("git switch dev")),
    (Cargo, "build and test", Model("cargo build && cargo test")),
    (Cargo, "run the tests with output", Model("cargo test -- --nocapture")),
    (Cargo, "build in release mode", Model("cargo build --release")),
    (Cargo, "do not run the tests", Model("true")),
    (Cargo, "test my internet connection", Model("ping -c 3 example.com")),
    (Cargo, "run this python project", Model("python3 hello.py")),
    (Cargo, "write a general purpose script", Model("touch script.sh")),
    (Cargo, "show my git username", Model("git config user.name")),
    (Cargo, "list the git branches", Model("git branch")),
    (Cargo, "pull the latest changes", Model("git pull")),
    (Cargo, "push my changes", Model("git push")),
    (Cargo, "undo the last commit", Model("git reset --soft HEAD~1")),
    (Cargo, "count the lines of rust code", Model("find . -name '*.rs' | xargs wc -l")),
    (Cargo, "replace foo with bar in a.txt", Model("sed -i 's/foo/bar/g' a.txt")),
    (Cargo, "rename a.txt to b.txt", Model("mv a.txt b.txt")),
    (Cargo, "make a backup of the src folder", Model("cp -r src src-backup")),
    // These work without the model.
    (Cargo, "run the tests", Shortcut("cargo test")),
    (Cargo, "please run all the tests", Shortcut("cargo test")),
    (Cargo, "build the project", Shortcut("cargo build")),
    (Cargo, "build and run", Shortcut("cargo build && cargo run")),
    (Cargo, "run this project", Shortcut("cargo run")),
    (Cargo, "clean the build", Shortcut("cargo clean")),
    (Cargo, "test demo", Shortcut("cargo test")),
    (Cargo, "run demo in release mode", Shortcut("cargo run --release")),
    (Cargo, "run this on port 3000 -- --port 3000", Shortcut("cargo run -- --port 3000")),
    (Cargo, "run this on port 3000", Model("cargo run -- --port 3000")),
    (Cargo, "run the tests in tests/basic.rs", Model("cargo test --test basic")),
    (Cargo, "run the server tests", Model("cargo test server")),
    (Cargo, "show the first commit", Model("git log --reverse")),
    (Cargo, "git commit", Model("git commit")),
    (Cargo, "go to src and list the files", Model("cd src && ls")),
    (Cargo, "install google chrome", Model("sudo apt install google-chrome-stable")),
    (Cargo, "list files in this directory", Shortcut("ls -la")),
    (Cargo, "git status", Shortcut("git status")),
    (Cargo, "show the last 5 commits", Shortcut("git log --oneline -5")),
    (Cargo, "find rust files", Shortcut("find . -type f -name '*.rs'")),
    (Cargo, "find header files", Shortcut("find . -type f \\( -name '*.h' -o -name '*.hh' -o -name '*.hpp' -o -name '*.hxx' \\) -not -path '*/node_modules/*' -not -path '*/.git/*'")),
    (Cargo, "how much disk space is left", Shortcut("df -h")),
    // npm project.
    (Npm, "run the tests", Shortcut("npm test")),
    (Npm, "build this project", Shortcut("npm run build")),
    (Npm, "install the dependencies", Model("npm install")),
    (Npm, "add express to this project", Model("npm install express")),
    (Npm, "start the dev server on port 4000", Model("npm run dev -- --port 4000")),
    (Npm, "test the login page", Model("npm test -- login")),
    (Npm, "show the scripts in package.json", Model("jq .scripts package.json")),
    (Npm, "delete node_modules", Model("rm -rf node_modules")),
    // Python project.
    (Python, "run the tests", Shortcut("python3 -m pytest")),
    (Python, "run this project", Shortcut("python3 main.py")),
    (Python, "install the requirements", Model("pip install -r requirements.txt")),
    (Python, "create a virtual environment", Model("python3 -m venv .venv")),
    (Python, "show the first 5 lines of data.csv", Shortcut("head -n 5 -- data.csv")),
    (Python, "find python files containing import os", Model("grep -rl 'import os' --include='*.py' .")),
    // Plain C++: a build is not a test or a clean-up.
    (Cpp, "compile and run this C++ project", Shortcut("g++ *.cpp -o output && ./output")),
    (Cpp, "run the tests", Model("./run_tests.sh")),
    (Cpp, "clean the build", Model("rm -f output")),
    // Make: use the target that exists.
    (Make, "run the tests", Shortcut("make check")),
    (Make, "clean the build", Model("make distclean")),
    // No project here.
    (Empty, "start nginx", Model("sudo systemctl start nginx")),
    (Empty, "run docker ps", Model("docker ps")),
    (Empty, "build a docker image", Model("docker build -t app .")),
    (Empty, "test my internet connection", Model("ping -c 3 example.com")),
    (Empty, "make a new folder called notes", Model("mkdir notes")),
    (Empty, "start a timer for 5 minutes", Model("sleep 300")),
    (Empty, "launch firefox", Model("firefox")),
    (Empty, "compile a list of my largest folders", Model("du -sh * | sort -rh")),
    (Empty, "what time is it", Model("date")),
    (Empty, "download https://example.com/a.zip", Model("curl -LO https://example.com/a.zip")),
    (Empty, "build this project", Explains("No buildable project found.")),
    (Empty, "run the tests", Explains("No buildable project found.")),
];

/// Only right on Linux.
#[cfg(target_os = "linux")]
const ONLY_HERE: &[(Project, &str, Expected)] = &[
    (
        Cargo,
        "what's using port 3000",
        Shortcut("ss -lntup 'sport = :3000'"),
    ),
    (
        Cargo,
        "install ripgrep",
        Shortcut("sudo apt install ripgrep"),
    ),
    (
        Cargo,
        "install node and npm",
        Shortcut("sudo apt install node npm"),
    ),
    (Cargo, "check memory usage", Shortcut("free -h")),
    (
        Cargo,
        "show running processes",
        Shortcut("ps aux --sort=-%cpu | head -15"),
    ),
];

/// Only right on a Mac.
#[cfg(target_os = "macos")]
const ONLY_HERE: &[(Project, &str, Expected)] = &[
    (Cargo, "what's using port 3000", Shortcut("lsof -nP -iTCP:3000 -sTCP:LISTEN")),
    (Cargo, "install ripgrep", Shortcut("brew install ripgrep")),
    (Cargo, "install node and npm", Shortcut("brew install node npm")),
    (Cargo, "check memory usage", Shortcut("memory_pressure -Q")),
    (Cargo, "show running processes", Shortcut("ps aux -r | head -15")),
    (Cargo, "show the 5 largest files", Shortcut("find . -type f -exec /usr/bin/stat -f '%z %N' {} + | sort -nr | head -n 5")),
    (Cargo, "show the second line of report.md", Shortcut("sed -n '2p' report.md")),
    (Cargo, "show the last 5 errors", Shortcut("/usr/bin/log show --last 1h --style compact --predicate '(messageType == error OR messageType == fault)' | tail -n 5")),
    (Cargo, "open the readme", Model("open README.md")),
    (Cargo, "open this folder in finder", Model("open .")),
    (Cargo, "open a.txt in textedit", Model("open -a TextEdit a.txt")),
    (Cargo, "copy the report to the clipboard", Model("pbcopy < report.md")),
    (Cargo, "paste the clipboard into notes.txt", Model("pbpaste > notes.txt")),
    (Cargo, "replace foo with bar in a.txt", Model("sed -i '' 's/foo/bar/g' a.txt")),
    (Cargo, "show the size of a.txt in bytes", Model("stat -f %z a.txt")),
    (Cargo, "show the checksum of a.txt", Model("shasum -a 256 a.txt")),
    (Cargo, "zip the src folder", Model("ditto -c -k src src.zip")),
    (Cargo, "convert the readme to html", Model("textutil -convert html README.md")),
    (Cargo, "use all cores to build", Model("cargo build -j $(sysctl -n hw.ncpu)")),
    (Cargo, "kill the process on port 3000", Model("lsof -ti tcp:3000 | xargs kill")),
    (Empty, "which version of macos is this", Model("sw_vers")),
    (Empty, "is this an intel or an apple mac", Model("uname -m")),
    (Empty, "say hello", Model("say hello")),
    (Empty, "keep the mac awake for an hour", Model("caffeinate -t 3600")),
    (Empty, "find files about taxes with spotlight", Model("mdfind taxes")),
    (Empty, "list the disks", Model("diskutil list")),
    (Empty, "show the battery level", Model("pmset -g batt")),
    (Empty, "show my wifi network", Model("networksetup -getairportnetwork en0")),
    (Empty, "show my ip address", Model("ipconfig getifaddr en0")),
    (Empty, "show my homebrew packages", Model("brew list")),
    (Empty, "update homebrew", Model("brew update")),
    (Empty, "remove ripgrep", Model("brew uninstall ripgrep")),
    (Empty, "start postgres in the background", Model("brew services start postgresql")),
    (Empty, "show hidden files in finder", Model("defaults write com.apple.finder AppleShowAllFiles -bool true && killall Finder")),
    (Empty, "make the dock hide itself", Model("defaults write com.apple.dock autohide -bool true && killall Dock")),
    (Empty, "reset the dock", Model("defaults delete com.apple.dock && killall Dock")),
    (Empty, "take a screenshot", Model("screencapture screen.png")),
    (Empty, "list the running services", Model("launchctl list")),
    (Empty, "clear the dns cache", Model("sudo dscacheutil -flushcache && sudo killall -HUP mDNSResponder")),
    (Empty, "is there a software update", Model("softwareupdate --list")),
    (Empty, "empty the trash", Model("osascript -e 'tell application \"Finder\" to empty trash'")),
    (Empty, "quit safari", Model("osascript -e 'quit app \"Safari\"'")),
    (Empty, "show the graphics card", Model("system_profiler SPDisplaysDataType")),
    (Empty, "eject the usb stick", Model("diskutil eject disk4")),
    (Empty, "install the developer tools", Model("xcode-select --install")),
    (Empty, "show my local backups", Model("tmutil listlocalsnapshots /")),
];

/// Every request for the system the tests run on. One that is also in the
/// shared list has another answer here.
fn requests() -> Vec<(Project, &'static str, Expected)> {
    let differs = |project: Project, request: &str| {
        ONLY_HERE
            .iter()
            .any(|(p, r, _)| *p == project && *r == request)
    };
    let shared = REQUESTS.iter().filter(|(p, r, _)| !differs(*p, r));
    shared.chain(ONLY_HERE).copied().collect()
}

struct World {
    _home: tempfile::TempDir,
    home: PathBuf,
    path: PathBuf,
}

static WORLD: LazyLock<World> = LazyLock::new(World::new);

fn write(root: &Path, files: &[(&str, &str)]) {
    for (name, text) in files {
        let path = root.join(name);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
    }
}

impl World {
    fn dir(&self, project: Project) -> PathBuf {
        self.home.join(format!("{project:?}"))
    }

    fn new() -> Self {
        let temp = tempfile::tempdir().unwrap();
        let home = temp.path().canonicalize().unwrap();
        let path = home.join("bin");
        std::fs::create_dir(&path).unwrap();
        // Only these programs exist, so the results do not depend on the machine.
        for tool in [
            #[cfg(target_os = "macos")]
            "brew",
            "apt",
            "awk",
            "cargo",
            "cat",
            "cp",
            "curl",
            "date",
            "df",
            "docker",
            "du",
            "find",
            "firefox",
            "free",
            "fuser",
            "g++",
            "grep",
            "head",
            "jq",
            "ls",
            "lsof",
            "make",
            "mkdir",
            "mv",
            "node",
            "npm",
            "ping",
            "pkill",
            "pip",
            "ps",
            "python3",
            "rm",
            "sed",
            "sleep",
            "sort",
            "ss",
            "sudo",
            "systemctl",
            "tail",
            "touch",
            "wc",
            "xargs",
            "xdg-open",
        ] {
            let file = path.join(tool);
            std::fs::write(&file, "#!/bin/sh\nexit 0\n").unwrap();
            std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
        if cfg!(target_os = "macos") {
            // GiCo looks which `sed` it is, because the one of GNU differs.
            std::fs::remove_file(path.join("sed")).unwrap();
            std::os::unix::fs::symlink("/usr/bin/sed", path.join("sed")).unwrap();
            for tool in [
                "caffeinate",
                "defaults",
                "diskutil",
                "ditto",
                "dscacheutil",
                "ipconfig",
                "kill",
                "killall",
                "launchctl",
                "mdfind",
                "memory_pressure",
                "networksetup",
                "open",
                "osascript",
                "pbcopy",
                "pbpaste",
                "pmset",
                "say",
                "screencapture",
                "shasum",
                "softwareupdate",
                "stat",
                "sw_vers",
                "sysctl",
                "system_profiler",
                "textutil",
                "tmutil",
                "uname",
                "xcode-select",
            ] {
                let file = path.join(tool);
                std::fs::write(&file, "#!/bin/sh\nexit 0\n").unwrap();
                std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o755)).unwrap();
            }
        }
        let git = std::env::split_paths(&std::env::var_os("PATH").unwrap())
            .map(|dir| dir.join("git"))
            .find(|git| git.is_file())
            .expect("git is installed");
        std::os::unix::fs::symlink(&git, path.join("git")).unwrap();
        let world = Self {
            _home: temp,
            home,
            path,
        };

        let cargo = world.dir(Cargo);
        write(
            &cargo,
            &[
                (
                    "Cargo.toml",
                    "[package]\nname = \"demo\"\nversion = \"0.1.0\"\n",
                ),
                ("src/main.rs", "fn main() {}\n"),
                ("tests/basic.rs", "#[test]\nfn works() {}\n"),
                ("README.md", "# Demo\n\nA small demo.\n"),
                ("report.md", "All good.\n"),
                ("requirements.txt", "requests\n"),
                ("hello.py", "print('hello')\n"),
                ("data.csv", "a,b\n1,2\n"),
                ("a.txt", "foo\n"),
            ],
        );
        let init = Command::new(&git)
            .args(["init", "-q"])
            .current_dir(&cargo)
            .status()
            .unwrap();
        assert!(init.success());
        std::fs::create_dir_all(world.home.join("Downloads")).unwrap();
        write(
            &world.dir(Npm),
            &[
                (
                    "package.json",
                    r#"{"name":"web","scripts":{"build":"tsc","test":"jest","dev":"vite"}}"#,
                ),
                ("package-lock.json", "{}"),
                ("index.js", "console.log('hi')\n"),
                ("node_modules/x/index.js", ""),
            ],
        );
        write(
            &world.dir(Python),
            &[
                ("requirements.txt", "requests\n"),
                ("main.py", "print('hi')\n"),
                ("data.csv", "a,b\n1,2\n"),
            ],
        );
        write(
            &world.dir(Cpp),
            &[
                ("main.cpp", "int main() {}\n"),
                ("run_tests.sh", "#!/bin/sh\n"),
            ],
        );
        std::fs::set_permissions(
            world.dir(Cpp).join("run_tests.sh"),
            std::fs::Permissions::from_mode(0o755),
        )
        .unwrap();
        write(
            &world.dir(Make),
            &[
                (
                    "Makefile",
                    "VERSION := 1\nall:\n\tcc main.c\ncheck lint:\n\t./check\ndistclean:\n\trm app\n",
                ),
                ("main.c", "int main(void) {}\n"),
            ],
        );
        std::fs::create_dir(world.dir(Empty)).unwrap();
        world
    }
}

/// Answer every chat request with one fixed turn, and count them.
fn serve(turn: Value) -> (String, Arc<AtomicUsize>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let endpoint = format!("http://{}", listener.local_addr().unwrap());
    let asked = Arc::new(AtomicUsize::new(0));
    let count = asked.clone();
    std::thread::spawn(move || {
        for stream in listener.incoming().flatten() {
            count.fetch_add(1, Ordering::SeqCst);
            reply(stream, &turn);
        }
    });
    (endpoint, asked)
}

fn reply(mut stream: TcpStream, turn: &Value) {
    let mut reader = BufReader::new(stream.try_clone().unwrap());
    let mut length = 0;
    loop {
        let mut line = String::new();
        if reader.read_line(&mut line).unwrap_or(0) == 0 || line == "\r\n" {
            break;
        }
        if let Some(value) = line.to_lowercase().strip_prefix("content-length:") {
            length = value.trim().parse().unwrap();
        }
    }
    let _ = reader.read_exact(&mut vec![0; length]);
    let body = json!({"message": {"content": turn.to_string()}, "done": true}).to_string();
    let _ = write!(
        stream,
        "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    );
}

/// GiCo's decision for one request, and how often it asked the model.
fn decide(project: Project, request: &str, turn: Value) -> (Value, usize) {
    let (endpoint, asked) = serve(turn);
    let output = Command::new(env!("CARGO_BIN_EXE_gico"))
        .args(["--no-cache", "--model", "fixture", "--endpoint", &endpoint])
        .args(["--backend", "ollama", "--proposal-json", request])
        .current_dir(WORLD.dir(project))
        .env_clear()
        .env("HOME", &WORLD.home)
        .env("PATH", &WORLD.path)
        .env("SHELL", "/bin/sh")
        .output()
        .unwrap();
    let decision = serde_json::from_slice(&output.stdout)
        .unwrap_or_else(|_| json!({"no decision": format!("{output:?}")}));
    (decision, asked.load(Ordering::SeqCst))
}

fn problem(project: Project, request: &str, expected: Expected) -> Option<String> {
    let turn = match expected {
        Model(command) => json!({"kind": "shell", "command": command}),
        Answer(text) => json!({"kind": "answer", "text": text}),
        // Never needed. If GiCo asks anyway, the command is clearly wrong.
        Shortcut(_) | Explains(_) => {
            json!({"kind": "shell", "command": "echo the model was asked"})
        }
    };
    let (decision, asked) = decide(project, request, turn);
    let shown = |command: &str| {
        decision["kind"] == "proposal"
            && decision["command"] == command
            && decision["verdict"] != "Blocked"
    };
    let correct = match expected {
        Shortcut(command) => shown(command) && asked == 0,
        Model(command) => shown(command) && asked > 0,
        Answer(text) => decision["kind"] == "answer" && decision["text"] == text && asked > 0,
        Explains(text) => {
            decision["kind"] == "answer"
                && decision["text"].as_str().is_some_and(|t| t.contains(text))
                && asked == 0
        }
    };
    (!correct).then(|| {
        format!("  {project:?}: {request}\n      wanted {expected:?}\n      asked {asked}x, got {decision}")
    })
}

#[test]
fn everyday_requests_get_the_right_command() {
    LazyLock::force(&WORLD);
    let requests = requests();
    let next = AtomicUsize::new(0);
    let problems = Mutex::new(Vec::new());
    std::thread::scope(|scope| {
        for _ in 0..6 {
            scope.spawn(|| {
                while let Some((project, request, expected)) =
                    requests.get(next.fetch_add(1, Ordering::SeqCst))
                {
                    if let Some(problem) = problem(*project, request, *expected) {
                        problems.lock().unwrap().push(problem);
                    }
                }
            });
        }
    });
    let mut problems = problems.into_inner().unwrap();
    problems.sort();
    assert!(
        problems.is_empty(),
        "{} of {} requests are wrong:\n{}",
        problems.len(),
        requests.len(),
        problems.join("\n")
    );
    // The brief for this table: at least 40 requests in four kinds of folder.
    let mut kinds = HashMap::new();
    for (project, ..) in &requests {
        *kinds.entry(project).or_insert(0) += 1;
    }
    assert!(requests.len() >= 40 && kinds.len() >= 4);
}

#[test]
fn a_read_only_request_needs_a_typed_yes_before_it_changes_anything() {
    for (request, command) in [
        ("list the test files", "rm -r tests"),
        ("list the test files", "find tests -name '*.rs' -delete"),
        ("list the docker containers", "docker stop web"),
        ("count the rows of the csv file", "echo 1 > rows.txt"),
        ("show the report file", "sudo rm report.md"),
        ("show my open pull requests", "git push"),
        ("what uses the most memory", "pkill firefox"),
    ] {
        let turn = json!({"kind": "shell", "command": command});
        let (decision, _) = decide(Cargo, request, turn);
        assert_eq!(decision["command"], command, "{request}: {decision}");
        assert_eq!(decision["verdict"], "Confirm", "{request}: {decision}");
    }
    for (request, command) in [
        // Reading as root is still reading.
        ("show who listens on every port", "sudo ss -ltnp"),
        ("list the docker containers", "docker ps -a"),
        ("show the remote branches", "git branch -r"),
        (
            "show errors in the report",
            "grep -i error report.md 2>/dev/null",
        ),
        // The second half of these asks for a change.
        (
            "find the docker containers and stop them",
            "docker stop web",
        ),
        (
            "list all files and save them in files.txt",
            "ls -la > files.txt",
        ),
    ] {
        let turn = json!({"kind": "shell", "command": command});
        let (decision, _) = decide(Cargo, request, turn);
        assert_eq!(decision["command"], command, "{request}: {decision}");
        assert_eq!(decision["verdict"], "Valid", "{request}: {decision}");
    }
}

#[test]
fn a_question_never_becomes_an_install() {
    for request in ["how do i install docker", "how to install docker?"] {
        let turn = json!({"kind": "shell", "command": "sudo apt install docker"});
        let (decision, asked) = decide(Cargo, request, turn);
        assert!(asked > 0, "{decision}");
        assert_ne!(decision["kind"], "proposal", "{request}: {decision}");
    }
}
