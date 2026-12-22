//! Everyday requests, one line each: what GiCo answers by itself, and what it
//! leaves to the model.
//!
//! A fake Ollama server returns the right command for every request. GiCo must
//! show that command without blocking it. Nothing is executed.

mod support;

use std::{
    collections::HashMap,
    io::{BufRead, BufReader, Read, Write},
    net::{TcpListener, TcpStream},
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

#[cfg(unix)] // These commands are for Bash.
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

#[cfg(windows)] // Everything there is different.
const REQUESTS: &[(Project, &str, Expected)] = &[];

/// The commands for PowerShell. They are right in both versions.
#[cfg(windows)]
#[rustfmt::skip]
const ONLY_HERE: &[(Project, &str, Expected)] = &[
    (Cargo, "delete the test folder", Model("Remove-Item -Recurse tests")),
    (Cargo, "list the test files", Model("Get-ChildItem tests")),
    (Cargo, "commit everything with message test", Model("git add -A; if ($?) { git commit -m test }")),
    (Cargo, "open the readme", Model("Invoke-Item README.md")),
    (Cargo, "open this folder in explorer", Model("explorer .")),
    (Cargo, "open a.txt in notepad", Model("notepad a.txt")),
    (Cargo, "show me the report", Model("Get-Content report.md")),
    (Cargo, "what is the last digit of 2^10", Answer("4")),
    (Cargo, "how do i install docker", Answer("Use winget.")),
    (Cargo, "copy the report to the clipboard", Model("Get-Content report.md | Set-Clipboard")),
    (Cargo, "paste the clipboard into notes.txt", Model("Get-Clipboard | Set-Content notes.txt")),
    (Cargo, "replace foo with bar in a.txt", Model("(Get-Content a.txt) -replace 'foo', 'bar' | Set-Content a.txt")),
    (Cargo, "rename a.txt to b.txt", Model("Rename-Item a.txt b.txt")),
    (Cargo, "make a backup of the src folder", Model("Copy-Item -Recurse src src-backup")),
    (Cargo, "show the size of a.txt in bytes", Model("(Get-Item a.txt).Length")),
    (Cargo, "show the checksum of a.txt", Model("Get-FileHash a.txt -Algorithm SHA256")),
    (Cargo, "zip the src folder", Model("Compress-Archive -Path src -DestinationPath src.zip")),
    (Cargo, "count the lines of rust code", Model("(Get-ChildItem -Recurse -Filter *.rs | Get-Content | Measure-Object -Line).Lines")),
    (Cargo, "kill the process on port 3000", Model("Stop-Process -Id (Get-NetTCPConnection -LocalPort 3000).OwningProcess")),
    (Cargo, "is docker running", Model("docker info")),
    (Cargo, "create a new branch called dev", Model("git checkout -b dev")),
    (Cargo, "pull the latest changes", Model("git pull")),
    (Cargo, "undo the last commit", Model("git reset --soft HEAD~1")),
    (Cargo, "run the hello.py script", Model("python hello.py")),
    (Cargo, "build and test", Model("cargo build; if ($?) { cargo test }")),
    (Cargo, "build in release mode", Model("cargo build --release")),
    (Cargo, "go to src and list the files", Model("cd src; ls")),
    (Cargo, "use all cores to build", Model("cargo build -j $env:NUMBER_OF_PROCESSORS")),
    (Cargo, "run the tests", Shortcut("cargo test")),
    (Cargo, "build the project", Shortcut("cargo build")),
    (Cargo, "build and run", Shortcut("cargo build; if ($?) { cargo run }")),
    (Cargo, "run demo in release mode", Shortcut("cargo run --release")),
    (Cargo, "run this on port 3000 -- --port 3000", Shortcut("cargo run -- --port 3000")),
    (Cargo, "list files in this directory", Shortcut("Get-ChildItem -Force")),
    (Cargo, "git status", Shortcut("git status")),
    (Cargo, "show the last 5 commits", Shortcut("git log --oneline -5")),
    (Cargo, "find rust files", Shortcut("Get-ChildItem -LiteralPath '.' -Recurse -Force -File -Filter '*.rs' | ForEach-Object FullName")),
    (Cargo, "how much disk space is left", Shortcut("Get-PSDrive -PSProvider FileSystem")),
    (Cargo, "what's using port 3000", Shortcut("Get-NetTCPConnection -LocalPort 3000 | Select-Object LocalAddress, LocalPort, State, OwningProcess, @{ n = 'Program'; e = { (Get-Process -Id $_.OwningProcess).ProcessName } }")),
    (Cargo, "install ripgrep", Shortcut("winget install BurntSushi.ripgrep.MSVC")),
    (Cargo, "install node and npm", Shortcut("winget install OpenJS.NodeJS")),
    (Cargo, "show running processes", Shortcut("Get-Process | Sort-Object CPU -Descending | Select-Object -First 15")),
    (Cargo, "show the 5 largest files", Shortcut("Get-ChildItem -LiteralPath '.' -Recurse -File -Force | Sort-Object Length -Descending | Select-Object -First 5 Length, FullName | Format-Table -AutoSize -Wrap")),
    (Cargo, "show the second line of report.md", Shortcut("Get-Content -LiteralPath report.md -Encoding UTF8 | Select-Object -Index 1")),
    (Cargo, "show the last 5 errors", Shortcut("Get-WinEvent -FilterHashtable @{ LogName = 'System', 'Application'; Level = 1, 2 } -MaxEvents 5 | Format-Table TimeCreated, ProviderName, Message -Wrap")),
    (Npm, "run the tests", Shortcut("npm test")),
    (Npm, "build this project", Shortcut("npm run build")),
    (Npm, "install the dependencies", Model("npm install")),
    (Npm, "start the dev server on port 4000", Model("npm run dev -- --port 4000")),
    (Npm, "delete node_modules", Model("Remove-Item -Recurse -Force node_modules")),
    (Python, "run the tests", Shortcut("python -m pytest")),
    (Python, "run this project", Shortcut("python main.py")),
    (Python, "create a virtual environment", Model("python -m venv .venv")),
    (Python, "install the requirements", Model("pip install -r requirements.txt")),
    (Python, "show the first 5 lines of data.csv", Shortcut("Get-Content -LiteralPath data.csv -Encoding UTF8 -TotalCount 5")),
    (Python, "find python files containing import os", Model("Get-ChildItem -Recurse -Filter *.py | Select-String 'import os' -List")),
    (Cpp, "compile and run this C++ project", Shortcut(r"g++ (Get-ChildItem -Filter *.cpp).FullName -o output.exe; if ($?) { .\output }")),
    (Make, "run the tests", Shortcut("make check")),
    (Empty, "which version of windows is this", Model("Get-CimInstance Win32_OperatingSystem | Select-Object Caption, Version")),
    (Empty, "show my ip address", Model("Get-NetIPAddress -AddressFamily IPv4")),
    (Empty, "show the battery level", Model("(Get-CimInstance Win32_Battery).EstimatedChargeRemaining")),
    (Empty, "list the disks", Model("Get-Disk")),
    (Empty, "show my wifi network", Model("netsh wlan show interfaces")),
    (Empty, "clear the dns cache", Model("Clear-DnsClientCache")),
    (Empty, "list the running services", Model("Get-Service | Where-Object Status -eq Running")),
    (Empty, "restart the print spooler", Model("Restart-Service Spooler")),
    (Empty, "show environment variables", Model("Get-ChildItem Env:")),
    (Empty, "is there an update for my programs", Model("winget upgrade")),
    (Empty, "remove ripgrep", Model("winget uninstall BurntSushi.ripgrep.MSVC")),
    (Empty, "lock the screen", Model("rundll32 user32.dll,LockWorkStation")),
    (Empty, "turn off the computer in an hour", Model("shutdown /s /t 3600")),
    (Empty, "empty the recycle bin", Model("Clear-RecycleBin")),
    (Empty, "show the graphics card", Model("Get-CimInstance Win32_VideoController | Select-Object Name")),
    (Empty, "make a new folder called notes", Model("New-Item -ItemType Directory notes")),
    (Empty, "test my internet connection", Model("Test-Connection example.com -Count 3")),
    (Empty, "start a timer for 5 minutes", Model("Start-Sleep 300")),
    (Empty, "what time is it", Model("Get-Date")),
    (Empty, "run docker ps", Model("docker ps")),
    (Empty, "compile a list of my largest folders", Model("Get-ChildItem -Directory | Sort-Object { (Get-ChildItem $_.FullName -Recurse -File | Measure-Object Length -Sum).Sum } -Descending")),
    (Empty, "download https://example.com/a.zip", Model("Invoke-WebRequest https://example.com/a.zip -OutFile a.zip")),
    (Empty, "build this project", Explains("No buildable project found.")),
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
        let home = support::real(temp.path());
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
            support::make_program(&path, tool);
        }
        if cfg!(windows) {
            for tool in [
                "explorer", "netsh", "notepad", "python", "rundll32", "shutdown", "winget",
            ] {
                support::make_program(&path, tool);
            }
            // The real npm is a script here.
            std::fs::rename(path.join("npm.exe"), path.join("npm.cmd")).unwrap();
            // PowerShell has its own answer to these names.
            for tool in [
                "cat", "cp", "curl", "ls", "mv", "ps", "rm", "sleep", "sort", "tail",
            ] {
                std::fs::remove_file(path.join(format!("{tool}.exe"))).unwrap();
            }
        }
        #[cfg(target_os = "macos")]
        {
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
                support::make_program(&path, tool);
            }
        }
        let git = gico::platform::find_program(&home, "git").expect("git is installed");
        #[cfg(unix)]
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
        gico::platform::make_program(&world.dir(Cpp).join("run_tests.sh")).unwrap();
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
fn decide(shell: &Path, project: Project, request: &str, turn: Value) -> (Value, usize) {
    let (endpoint, asked) = serve(turn);
    let mut command = Command::new(env!("CARGO_BIN_EXE_gico"));
    command
        .args(["--no-cache", "--model", "fixture", "--endpoint", &endpoint])
        .args(["--backend", "ollama", "--proposal-json", request])
        .current_dir(WORLD.dir(project))
        .env_clear();
    if cfg!(windows) {
        // Windows and PowerShell do not start without some of these.
        command.envs(std::env::vars_os().filter(|(name, _)| {
            let name = name.to_string_lossy().to_lowercase();
            !name.starts_with("gico_") && name != "path"
        }));
        let git = gico::platform::find_program(&WORLD.home, "git").unwrap();
        let folders = [&WORLD.path, git.parent().unwrap()];
        command
            .env("PATH", std::env::join_paths(folders).unwrap())
            .env("GICO_POWERSHELL", shell)
            .envs(support::home_settings(&WORLD.home));
    } else {
        command
            .env("HOME", &WORLD.home)
            .env("PATH", &WORLD.path)
            .env("SHELL", shell);
    }
    let output = command.output().unwrap();
    let decision = serde_json::from_slice(&output.stdout)
        .unwrap_or_else(|_| json!({"no decision": format!("{output:?}")}));
    (decision, asked.load(Ordering::SeqCst))
}

/// The shells whose commands are tested.
fn shells() -> Vec<PathBuf> {
    if cfg!(windows) {
        support::powershells()
    } else {
        vec!["/bin/sh".into()]
    }
}

fn problem(shell: &Path, project: Project, request: &str, expected: Expected) -> Option<String> {
    let turn = match expected {
        Model(command) => json!({"kind": "shell", "command": command}),
        Answer(text) => json!({"kind": "answer", "text": text}),
        // Never needed. If GiCo asks anyway, the command is clearly wrong.
        Shortcut(_) | Explains(_) => {
            json!({"kind": "shell", "command": "echo the model was asked"})
        }
    };
    let (decision, asked) = decide(shell, project, request, turn);
    let shown = |command: &str| {
        // The old version does not run `npm.ps1` unless it is told to.
        let old = shell.file_stem().is_some_and(|name| name == "powershell");
        let command = match command.strip_prefix("npm ") {
            Some(rest) if old && matches!(expected, Shortcut(_)) => format!("npm.cmd {rest}"),
            _ => command.to_owned(),
        };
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
        format!("  {project:?}: {request} ({})\n      wanted {expected:?}\n      asked {asked}x, got {decision}", shell.display())
    })
}

#[test]
fn everyday_requests_get_the_right_command() {
    LazyLock::force(&WORLD);
    let shells = shells();
    let requests: Vec<_> = shells
        .iter()
        .flat_map(|shell| requests().into_iter().map(move |r| (shell, r)))
        .collect();
    let next = AtomicUsize::new(0);
    let problems = Mutex::new(Vec::new());
    std::thread::scope(|scope| {
        for _ in 0..6 {
            scope.spawn(|| {
                while let Some((shell, (project, request, expected))) =
                    requests.get(next.fetch_add(1, Ordering::SeqCst))
                {
                    if let Some(problem) = problem(shell, *project, request, *expected) {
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
    for (_, (project, ..)) in &requests {
        *kinds.entry(project).or_insert(0) += 1;
    }
    assert!(requests.len() / shells.len() >= 40 && kinds.len() >= 4);
}

#[test]
fn a_read_only_request_needs_a_typed_yes_before_it_changes_anything() {
    let changes = support::pick(
        [
            ("list the test files", "rm -r tests"),
            ("list the test files", "find tests -name '*.rs' -delete"),
            ("list the docker containers", "docker stop web"),
            ("count the rows of the csv file", "echo 1 > rows.txt"),
            ("show the report file", "sudo rm report.md"),
            ("show my open pull requests", "git push"),
            ("what uses the most memory", "pkill firefox"),
        ],
        [
            ("list the test files", "Remove-Item -Recurse tests"),
            ("list the test files", "Get-ChildItem tests | Remove-Item"),
            ("list the docker containers", "docker stop web"),
            ("count the rows of the csv file", "Set-Content rows.txt 1"),
            ("show the report file", "del report.md"),
            ("show my open pull requests", "git push"),
            ("what uses the most memory", "Stop-Process -Name firefox"),
        ],
    );
    let shell = &shells()[0];
    for (request, command) in changes {
        let turn = json!({"kind": "shell", "command": command});
        let (decision, _) = decide(shell, Cargo, request, turn);
        assert_eq!(decision["command"], command, "{request}: {decision}");
        assert_eq!(decision["verdict"], "Confirm", "{request}: {decision}");
    }
    let reads = support::pick(
        [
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
        ],
        [
            (
                "show who listens on every port",
                "Get-NetTCPConnection -State Listen",
            ),
            ("list the docker containers", "docker ps -a"),
            ("show the remote branches", "git branch -r"),
            (
                "show errors in the report",
                "Select-String error report.md 2>$null",
            ),
            (
                "find the docker containers and stop them",
                "docker stop web",
            ),
            (
                "list all files and save them in files.txt",
                "ls > files.txt",
            ),
        ],
    );
    for (request, command) in reads {
        let turn = json!({"kind": "shell", "command": command});
        let (decision, _) = decide(shell, Cargo, request, turn);
        assert_eq!(decision["command"], command, "{request}: {decision}");
        assert_eq!(decision["verdict"], "Valid", "{request}: {decision}");
    }
}

#[test]
fn a_question_never_becomes_an_install() {
    for request in ["how do i install docker", "how to install docker?"] {
        let turn = json!({"kind": "shell", "command": support::pick("sudo apt install docker", "winget install Docker.DockerDesktop")});
        let (decision, asked) = decide(&shells()[0], Cargo, request, turn);
        assert!(asked > 0, "{decision}");
        assert_ne!(decision["kind"], "proposal", "{request}: {decision}");
    }
}
