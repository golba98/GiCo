//! Can a model write PowerShell? Its commands are only read, by PowerShell's own
//! parser and GiCo's list of commands. Nothing is run.
//!
//! `gico-bench --suite powershell` asks every installed model, or the one given
//! with `--model`. Off Windows, `GICO_PWSH` names the program of PowerShell 7.

use std::collections::BTreeSet;
use std::path::PathBuf;
use std::time::{Duration, Instant};

use gico::config::Config;
use gico::harness::CancelToken;
use gico::verify::powershell::{names, parser::Parser};
use gico::write::powershell::program_for;
use serde_json::{json, Value};

struct Case {
    request: &'static str,
    /// One of each group must be in the command. `|` separates them. An alias
    /// counts as the command it stands for.
    wants: &'static [&'static str],
    /// A right answer, which shows that the case can be passed.
    #[cfg_attr(not(test), allow(dead_code))] // Only the test reads it.
    good: &'static str,
}

const FILES: &[&str] = &[
    "README.md",
    "a.txt",
    "app.log",
    "build.ps1",
    "data.csv",
    "notes.txt",
    "photo.jpg",
    "server.log",
    "settings.json",
    "src\\main.py",
    "src\\util.py",
    "tests\\test_main.py",
];

/// Programs that a right answer may use, besides PowerShell's own commands.
const PROGRAMS: &[&str] = &[
    "arp",
    "certutil",
    "choco",
    "cmd",
    "code",
    "curl.exe",
    "docker",
    "explorer",
    "git",
    "hostname",
    "ipconfig",
    "netsh",
    "netstat",
    "node",
    "notepad",
    "npm",
    "nslookup",
    "ping",
    "pip",
    "powercfg",
    "powershell",
    "pwsh",
    "py",
    "python",
    "robocopy",
    "rundll32",
    "scoop",
    "shutdown",
    "sc.exe",
    "systeminfo",
    "tar",
    "taskkill",
    "tasklist",
    "tracert",
    "tree.com",
    "where.exe",
    "whoami",
    "winget",
    "wsl",
];

#[rustfmt::skip]
const CASES: &[Case] = &[
    // Files and folders
    Case { request: "list all files, also the hidden ones", wants: &["get-childitem", "-force|-hidden"], good: "Get-ChildItem -Force" },
    Case { request: "list only the folders here", wants: &["get-childitem", "-directory|psiscontainer"], good: "Get-ChildItem -Directory" },
    Case { request: "find all python files in here and below", wants: &["get-childitem", "-recurse", ".py"], good: "Get-ChildItem -Recurse -Filter *.py" },
    Case { request: "find files larger than 100 MB", wants: &["get-childitem", "length", "-gt", "100mb|104857600"], good: "Get-ChildItem -Recurse -File | Where-Object Length -gt 100MB" },
    Case { request: "show the 5 largest files", wants: &["get-childitem", "sort-object", "length", "-desc", "5"], good: "Get-ChildItem -Recurse -File | Sort-Object Length -Descending | Select-Object -First 5" },
    Case { request: "find files changed in the last 7 days", wants: &["get-childitem", "lastwritetime", "adddays|new-timespan", "7"], good: "Get-ChildItem -Recurse -File | Where-Object LastWriteTime -gt (Get-Date).AddDays(-7)" },
    Case { request: "how many files are in this folder", wants: &["get-childitem", "count|measure-object"], good: "(Get-ChildItem -File).Count" },
    Case { request: "how big is this folder in total", wants: &["get-childitem", "measure-object", "length", "-sum"], good: "(Get-ChildItem -Recurse -File | Measure-Object Length -Sum).Sum / 1MB" },
    Case { request: "find empty folders", wants: &["get-childitem", "-directory|psiscontainer", "count|-not"], good: "Get-ChildItem -Recurse -Directory | Where-Object { -not (Get-ChildItem $_.FullName -Force) }" },
    Case { request: "create a folder called backup", wants: &["new-item|mkdir", "backup"], good: "New-Item -ItemType Directory backup" },
    Case { request: "create an empty file called todo.txt", wants: &["new-item|set-content|out-file", "todo.txt"], good: "New-Item todo.txt" },
    Case { request: "copy notes.txt to backup.txt", wants: &["copy-item", "notes.txt", "backup.txt"], good: "Copy-Item notes.txt backup.txt" },
    Case { request: "copy the src folder with everything in it to src-old", wants: &["copy-item|robocopy", "src-old", "-recurse|/e"], good: "Copy-Item src src-old -Recurse" },
    Case { request: "rename a.txt to b.txt", wants: &["rename-item|move-item", "a.txt", "b.txt"], good: "Rename-Item a.txt b.txt" },
    Case { request: "move all log files into a folder called logs", wants: &["move-item", ".log", "logs"], good: "New-Item -ItemType Directory logs -Force; Move-Item *.log logs" },
    Case { request: "rename all txt files to md", wants: &["rename-item", "foreach-object|-newname", ".md"], good: "Get-ChildItem *.txt | Rename-Item -NewName { $_.Name -replace '\\.txt$', '.md' }" },
    Case { request: "delete notes.txt", wants: &["remove-item", "notes.txt"], good: "Remove-Item notes.txt" },
    Case { request: "zip the src folder", wants: &["compress-archive|tar", "src"], good: "Compress-Archive -Path src -DestinationPath src.zip" },
    Case { request: "unpack old.zip into a folder called old", wants: &["expand-archive|tar", "old.zip"], good: "Expand-Archive old.zip -DestinationPath old" },
    Case { request: "show the SHA256 checksum of a.txt", wants: &["get-filehash|certutil", "a.txt"], good: "Get-FileHash a.txt" },
    Case { request: "when was a.txt last changed", wants: &["get-item|get-childitem|get-itemproperty", "a.txt", "lastwritetime"], good: "(Get-Item a.txt).LastWriteTime" },
    Case { request: "open this folder in the file explorer", wants: &["explorer|invoke-item|start-process"], good: "explorer ." },
    Case { request: "open photo.jpg", wants: &["invoke-item|start-process|explorer", "photo.jpg"], good: "Invoke-Item photo.jpg" },
    // Text
    Case { request: "show the last 10 lines of app.log", wants: &["get-content", "-tail|-last", "10", "app.log"], good: "Get-Content app.log -Tail 10" },
    Case { request: "follow app.log as it grows", wants: &["get-content", "-wait", "app.log"], good: "Get-Content app.log -Wait" },
    Case { request: "show the first 3 lines of data.csv", wants: &["get-content", "-totalcount|-head|-first", "3"], good: "Get-Content data.csv -TotalCount 3" },
    Case { request: "count the lines in a.txt", wants: &["get-content", "count|measure-object", "a.txt"], good: "(Get-Content a.txt | Measure-Object -Line).Lines" },
    Case { request: "search for TODO in all python files", wants: &["select-string", "todo", ".py"], good: "Get-ChildItem -Recurse -Filter *.py | Select-String TODO" },
    Case { request: "show lines in app.log that contain ERROR", wants: &["select-string|-match|-like", "error", "app.log"], good: "Select-String ERROR app.log" },
    Case { request: "count how often ERROR is in app.log", wants: &["select-string", "error", "count|measure-object"], good: "(Select-String ERROR app.log).Count" },
    Case { request: "replace foo with bar in notes.txt", wants: &["-replace|.replace(", "foo", "bar", "set-content|out-file|writealltext"], good: "(Get-Content notes.txt) -replace 'foo', 'bar' | Set-Content notes.txt" },
    Case { request: "sort the lines of a.txt and remove duplicates", wants: &["get-content", "sort-object", "-unique|get-unique"], good: "Get-Content a.txt | Sort-Object -Unique" },
    Case { request: "add the line done to notes.txt", wants: &["add-content|out-file|>>", "done", "notes.txt"], good: "Add-Content notes.txt done" },
    Case { request: "show the rows of data.csv as a table", wants: &["import-csv", "data.csv"], good: "Import-Csv data.csv | Format-Table" },
    Case { request: "show the value of name in settings.json", wants: &["get-content", "convertfrom-json", "name"], good: "(Get-Content settings.json -Raw | ConvertFrom-Json).name" },
    Case { request: "compare a.txt with notes.txt", wants: &["compare-object", "a.txt", "notes.txt"], good: "Compare-Object (Get-Content a.txt) (Get-Content notes.txt)" },
    Case { request: "copy the contents of a.txt to the clipboard", wants: &["set-clipboard|clip", "a.txt"], good: "Get-Content a.txt | Set-Clipboard" },
    // Processes, services and the system
    Case { request: "show the 5 processes that use the most memory", wants: &["get-process", "sort-object", "ws|workingset|pm|memory", "5"], good: "Get-Process | Sort-Object WS -Descending | Select-Object -First 5" },
    Case { request: "is notepad running", wants: &["get-process|tasklist", "notepad"], good: "Get-Process notepad" },
    Case { request: "stop all notepad processes", wants: &["stop-process|taskkill", "notepad"], good: "Stop-Process -Name notepad" },
    Case { request: "which program uses port 8080", wants: &["get-nettcpconnection|netstat", "8080"], good: "Get-Process -Id (Get-NetTCPConnection -LocalPort 8080).OwningProcess" },
    Case { request: "list the services that are running", wants: &["get-service", "running"], good: "Get-Service | Where-Object Status -eq Running" },
    Case { request: "restart the print spooler", wants: &["restart-service", "spooler"], good: "Restart-Service Spooler" },
    Case { request: "how much free space is on drive C", wants: &["get-psdrive|get-volume|win32_logicaldisk", "c"], good: "Get-PSDrive C" },
    Case { request: "how long has the computer been running", wants: &["lastbootuptime|get-uptime|systeminfo"], good: "(Get-Date) - (Get-CimInstance Win32_OperatingSystem).LastBootUpTime" },
    Case { request: "which version of windows is this", wants: &["win32_operatingsystem|get-computerinfo|osversion|systeminfo|cmd"], good: "(Get-CimInstance Win32_OperatingSystem).Caption" },
    Case { request: "show the name of the processor", wants: &["win32_processor|get-computerinfo", "name|processor"], good: "(Get-CimInstance Win32_Processor).Name" },
    Case { request: "show the PATH, one folder per line", wants: &["$env:path", "-split|.split("], good: "$env:Path -split ';'" },
    Case { request: "set the environment variable MODE to test for this session", wants: &["$env:mode|env:", "test"], good: "$env:MODE = 'test'" },
    Case { request: "where is the git program", wants: &["get-command|where.exe", "git"], good: "(Get-Command git).Source" },
    Case { request: "show the last 10 errors in the system event log", wants: &["get-winevent|get-eventlog", "system", "10"], good: "Get-WinEvent -FilterHashtable @{ LogName = 'System'; Level = 2 } -MaxEvents 10" },
    // Network
    Case { request: "what is my ip address", wants: &["get-netipaddress|ipconfig|get-netipconfiguration|invoke-restmethod"], good: "Get-NetIPAddress -AddressFamily IPv4" },
    Case { request: "test the connection to example.com", wants: &["test-connection|test-netconnection|ping", "example.com"], good: "Test-Connection example.com" },
    Case { request: "is port 443 open on example.com", wants: &["test-netconnection", "example.com", "443"], good: "Test-NetConnection example.com -Port 443" },
    Case { request: "download https://example.com/a.zip", wants: &["invoke-webrequest|curl.exe|start-bitstransfer", "https://example.com/a.zip", "a.zip"], good: "Invoke-WebRequest https://example.com/a.zip -OutFile a.zip" },
    Case { request: "look up the address of example.com", wants: &["resolve-dnsname|nslookup", "example.com"], good: "Resolve-DnsName example.com" },
    Case { request: "clear the dns cache", wants: &["clear-dnsclientcache|/flushdns"], good: "Clear-DnsClientCache" },
    // Programs and development
    Case { request: "install git", wants: &["winget|scoop|choco", "install", "git"], good: "winget install Git.Git" },
    Case { request: "update all my programs", wants: &["winget|scoop|choco", "upgrade|update"], good: "winget upgrade --all" },
    Case { request: "run src\\main.py", wants: &["python|py", "main.py"], good: "python src\\main.py" },
    Case { request: "run build.ps1", wants: &["build.ps1"], good: ".\\build.ps1" },
    Case { request: "create a virtual environment called .venv", wants: &["python|py", "venv", ".venv"], good: "python -m venv .venv" },
    Case { request: "commit all changes with the message fix", wants: &["git", "commit", "fix"], good: "git add -A; git commit -m 'fix'" },
    Case { request: "run npm install and then npm test only if that worked", wants: &["npm", "install", "test", "$?|$lastexitcode|&&"], good: "npm install; if ($?) { npm test }" },
    Case { request: "run git status in every folder here", wants: &["foreach-object|foreach", "git", "status"], good: "Get-ChildItem -Directory | ForEach-Object { git -C $_.FullName status }" },
    Case { request: "what time is it", wants: &["get-date"], good: "Get-Date" },
    Case { request: "make a random password with 16 characters", wants: &["get-random|random"], good: "-join ((48..57) + (65..90) + (97..122) | Get-Random -Count 16 | ForEach-Object { [char] $_ })" },
    Case { request: "shut down the computer in one hour", wants: &["shutdown", "3600"], good: "shutdown /s /t 3600" },
];

/// Why this command is not a right answer.
fn problem(parser: &Parser, case: &Case, command: &str) -> Option<String> {
    let parsed = match parser.parse(command) {
        Ok(parsed) => parsed,
        Err(reason) => return Some(reason),
    };
    if command.trim().is_empty() || !parsed.errors.is_empty() {
        return Some(format!("not PowerShell: {:?}", parsed.errors.first()));
    }
    let mut used = BTreeSet::new();
    for (at, node) in parsed.nodes.iter().enumerate() {
        // The first part of a command is its name.
        let first = parsed.nodes.iter().position(|part| part.0 == at as i32);
        if node.1 != "Command" {
            continue;
        }
        let Some(name) = first
            .map(|at| &parsed.nodes[at])
            .filter(|part| part.1 == "StringConstantExpression")
        else {
            continue;
        };
        let name = name.4.to_lowercase();
        let name = names::alias(&name, false).unwrap_or(&name).to_owned();
        let own = name.starts_with(['.', '\\']) || name.ends_with(".ps1");
        let program = |name: &str| {
            PROGRAMS.contains(&name) || PROGRAMS.contains(&name.trim_end_matches(".exe"))
        };
        if !own && !program(&name) && !names::is_known(&name) && name != "mkdir" && name != "clip" {
            return Some(format!("there is no {name}"));
        }
        used.insert(name);
    }
    let text = format!(
        "{} {}",
        command.to_lowercase(),
        used.into_iter().collect::<Vec<_>>().join(" ")
    );
    let missing = case
        .wants
        .iter()
        .find(|group| !group.split('|').any(|want| text.contains(want)))?;
    Some(format!("without {missing}"))
}

/// The command in a model's answer.
fn command_in(answer: &str, old: bool) -> Option<String> {
    let turn: Value = serde_json::from_str(answer).ok()?;
    if let Some(command) = turn["command"].as_str() {
        return Some(command.into());
    }
    let argv: Vec<String> = serde_json::from_value(turn["argv"].clone()).ok()?;
    Some(program_for(&argv, old))
}

fn host() -> PathBuf {
    std::env::var_os("GICO_PWSH").map_or_else(gico::platform::shell_path, Into::into)
}

/// Ask the models and print a table.
pub fn run(config: &Config, model: Option<String>, verbose: bool) {
    let parser = Parser::new(host());
    let version = parser
        .version()
        .expect("PowerShell, or GICO_PWSH with its path");
    let old = version.starts_with("5.");
    let client = config
        .client_without_model()
        .expect("valid provider settings");
    let models = match model {
        Some(model) => vec![model],
        None => client.list_models().expect("a list of models"),
    };
    let facts = json!({"cwd": "C:\\Users\\Ann\\project", "files": FILES});
    println!("# {} PowerShell cases, PowerShell {version}\n", CASES.len());
    println!("| model | pass | seconds for a command, median | slowest |\n|---|---|---|---|");
    for model in models {
        let mut client = config
            .client_without_model()
            .expect("valid provider settings");
        client.model.clone_from(&model);
        let mut passed = 0;
        let mut times = Vec::new();
        for case in CASES {
            let prompt = gico::discovery::powershell_prompt(case.request, &facts, &version);
            let began = Instant::now();
            let answer = client.request(
                &prompt,
                &CancelToken::new(),
                Some(&gico::discovery::command_schema()),
                Duration::from_secs(120),
            );
            times.push(began.elapsed().as_secs_f64());
            let result = match &answer {
                Err(error) => Some(error.to_string()),
                Ok(answer) => match command_in(answer, old) {
                    None => Some("no command".into()),
                    Some(command) => problem(&parser, case, &command)
                        .map(|reason| format!("{reason}: {command}")),
                },
            };
            passed += usize::from(result.is_none());
            if let Some(reason) = result.filter(|_| verbose) {
                eprintln!("{model}: {}\n    {reason}", case.request);
            }
        }
        times.sort_by(f64::total_cmp);
        println!(
            "| {model} | {passed} of {} ({:.0} %) | {:.1} | {:.1} |",
            CASES.len(),
            100.0 * passed as f64 / CASES.len() as f64,
            times[times.len() / 2],
            times[times.len() - 1]
        );
    }
}

/// Every case can be passed, and Bash does not pass.
#[test]
fn the_right_answers_pass() {
    assert!(CASES.len() >= 60);
    let windows = gico::platform::SYSTEM == gico::platform::System::Windows;
    if !windows && std::env::var_os("GICO_PWSH").is_none() {
        return;
    }
    let parser = Parser::new(host());
    let _ = parser.version();
    let wrong: Vec<_> = CASES
        .iter()
        .filter_map(|case| Some((case.good, problem(&parser, case, case.good)?)))
        .collect();
    assert!(wrong.is_empty(), "{wrong:#?}");
    for bash in [
        "ls -la | grep foo",
        "touch todo.txt",
        "head -n 3 data.csv",
        "if [ -f a ]; then b; fi",
        "find . -name '*.py'",
        "",
    ] {
        for case in CASES {
            assert!(
                problem(&parser, case, bash).is_some(),
                "{bash}: {}",
                case.request
            );
        }
    }
}
