//! The PowerShell commands GiCo writes by itself, run for real: on Windows with
//! both versions, elsewhere with the one that `GICO_PWSH` names.
//!
//! Installing and updating packages is left out, because that would change the
//! computer. Everything else happens in a temporary folder.

mod support;

use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use gico::write::{powershell, Action};

const FILES: &[(&str, &str)] = &[
    ("a.txt", "foo\nb,2\nb,1\n\naxb\n"),
    ("-dash.txt", "1\n2\n3\n"),
    ("big one.log", "0123456789012345678901234567890123456789\n"),
    ("cold room/it's π.csv", "1,2\n"),
    ("data.json", "[1, 2]"),
    ("empty.txt", ""),
    ("name.json", "{\"name\": \"é\", \"first name\": \"日本\"}"),
    ("numbers", "3\n10\n1\n"),
    ("tabs.txt", "x\ty\n"),
    ("tool.py", "print('py')\n"),
    ("[odd] name.txt", "odd\n"),
    ("faces.txt", "a😀é\n"),
];

/// A request, and something its output must contain. `=` in front means that
/// the output must be exactly this. `/` in names stands for the system's own.
const REQUESTS: &[(&str, &str)] = &[
    ("print the basename of the current directory", "=my work\n"),
    ("show the cpu architecture", "="),
    ("show the available space here", "Name"),
    ("how much space does this directory use", "MB"),
    ("show the 1 largest files", "41"),
    ("show the 1 smallest files", "empty.txt"),
    (
        "show the 5 smallest files under \"cold room\"",
        "it's π.csv",
    ),
    ("count the total lines in all py files", "=1\n"),
    (
        "create a file called \"new file.txt\" containing \"it's here\"",
        "=",
    ),
    ("create an empty file named new.txt", "new.txt"),
    ("copy a.txt to b.txt", "="),
    ("copy -dash.txt to \"cold room/copy.txt\"", "="),
    ("join a.txt and numbers into both.txt", "="),
    ("append hello to a.txt", "="),
    ("collapse adjacent duplicates in a.txt", "foo\n"),
    ("show the first element of the array in data.json", "=1\n"),
    ("show the second element of the array in data.json", "=2\n"),
    ("show the contents of -dash.txt", "=1\n2\n3\n"),
    ("show the contents of \"[odd] name.txt\"", "=odd\n"),
    ("show the extension of a.txt", "=txt\n"),
    ("show the value of name in name.json", "=é\n"),
    ("count the lines in a.txt", "=5\n"),
    ("count the words in \"cold room/it's π.csv\"", "=1\n"),
    ("count the bytes in \"a.txt\"", "=17\n"),
    ("count the characters in \"faces.txt\"", "=4\n"),
    ("show the first 3 lines of a.txt", "=foo\nb,2\nb,1\n"),
    ("show the last 3 lines of -dash.txt", "=1\n2\n3\n"),
    ("show the first 3 bytes of a.txt", "=foo\n"),
    ("show the last 4 bytes of a.txt", "=axb\n\n"),
    ("show the first 3 characters of faces.txt", "=a😀é\n"),
    ("show the last 3 characters of faces.txt", "=😀é\n\n"),
    ("show the last 900 characters of a.txt", "foo\n"),
    ("show the second line of a.txt", "=b,2\n"),
    ("show the third line of -dash.txt", "=3\n"),
    (
        "show the second comma-separated field of \"cold room/it's π.csv\"",
        "=2\n",
    ),
    ("show the second tab-separated field of tabs.txt", "=y\n"),
    (
        "show the first pipe-separated field of numbers",
        "=3\n10\n1\n",
    ),
    ("show the highest number in numbers", "=10\n"),
    ("show the lowest number in numbers", "=1\n"),
    ("sort numbers numerically", "=1\n3\n10\n"),
    ("write sorted lines from a.txt to sorted.txt", "="),
    ("write unique sorted lines from a.txt to sorted.txt", "="),
    (
        "write sorted lines from a.txt to numbers and overwrite the destination",
        "=",
    ),
    (
        "sort a.txt numerically by the second comma-separated field descending",
        "b,2\nb,1\n",
    ),
    ("sort tabs.txt by the first tab-separated field", "=x\ty\n"),
    ("show the nonempty lines of a.txt", "=foo\nb,2\nb,1\naxb\n"),
    ("show lines containing foo in a.txt", "=foo\n"),
    ("show lines matching the regex 'a.b' in a.txt", "=axb\n"),
    ("show lines excluding foo in numbers", "=3\n10\n1\n"),
    ("count lines containing foo in a.txt", "=1\n"),
    ("show the line numbers containing foo in a.txt", "=1\n"),
    ("find files containing foo", "a.txt\n"),
    (
        "find files containing the regex '1.2' under \"cold room\"",
        "it's π.csv\n",
    ),
    ("find empty files", "empty.txt\n"),
];

fn project() -> (tempfile::TempDir, PathBuf) {
    let temp = tempfile::tempdir().unwrap();
    // A long path must not be cut off in a table.
    let dir = temp
        .path()
        .join("a folder with quite a long name, as they often are")
        .join("my work");
    for (name, contents) in FILES {
        let path = dir.join(name);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, contents).unwrap();
    }
    (temp, dir)
}

/// What the command writes, or what went wrong.
fn run(shell: &Path, command: &str, dir: &Path) -> Result<String, String> {
    // Only to read it here: a console shows every letter without this.
    let whole = format!("[Console]::OutputEncoding = [Text.UTF8Encoding]::new()\n{command}");
    let output = Command::new(shell)
        .env("NO_COLOR", "1")
        .args(["-NoLogo", "-NoProfile", "-Command", &whole])
        .current_dir(dir)
        .stdin(Stdio::null())
        .output()
        .unwrap();
    let text = |bytes: &[u8]| String::from_utf8_lossy(bytes).replace("\r\n", "\n");
    if output.status.success() && output.stderr.is_empty() {
        Ok(text(&output.stdout))
    } else {
        Err(format!("{} {}", output.status, text(&output.stderr)))
    }
}

/// Runs every case with every PowerShell and collects what is wrong.
fn check(cases: &[(&str, String, &str)]) {
    let shells = support::powershells();
    let all: Vec<_> = shells
        .iter()
        .flat_map(|shell| cases.iter().map(move |case| (shell, case)))
        .collect();
    let next = std::sync::atomic::AtomicUsize::new(0);
    let problems = std::sync::Mutex::new(Vec::new());
    std::thread::scope(|scope| {
        for _ in 0..4 {
            scope.spawn(|| loop {
                let i = next.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                let Some((shell, (request, command, wanted))) = all.get(i) else {
                    break;
                };
                let (_temp, dir) = project();
                let result = run(shell, command, &dir);
                let good = match (&result, wanted.strip_prefix('=')) {
                    (Err(_), _) => false,
                    // Empty: whatever it is, it must be something or nothing.
                    (Ok(_), Some("")) => true,
                    (Ok(out), Some(exact)) => out == exact,
                    // A long line continues on the next one.
                    (Ok(out), None) => {
                        let joined = |text: &str| text.split_whitespace().collect::<String>();
                        joined(out).contains(&joined(wanted))
                    }
                };
                if !good {
                    problems.lock().unwrap().push(format!(
                        "{}: {request}\n  {command}\n  wanted {wanted:?}, got {result:.400?}",
                        shell.file_stem().unwrap().to_string_lossy()
                    ));
                }
            });
        }
    });
    let problems = problems.into_inner().unwrap();
    assert!(
        problems.is_empty(),
        "{} of {}:\n{}",
        problems.len(),
        all.len(),
        problems.join("\n")
    );
}

#[test]
fn commands_about_files_work() {
    let (_temp, dir) = project();
    let cases: Vec<_> = REQUESTS
        .iter()
        .map(|(request, wanted)| {
            let command = gico::write::powershell_for(request, &dir)
                .unwrap_or_else(|| panic!("not understood: {request}"))
                .unwrap_or_else(|e| panic!("{request}: {e}"));
            (*request, command, *wanted)
        })
        .collect();
    check(&cases);
}

#[test]
fn actions_work() {
    let action = |action: Action| powershell::action(&action).unwrap().unwrap();
    let mut cases = vec![
        ("list files", action(Action::ListFolder), "cold room"),
        (
            "find python files",
            action(Action::FindFiles(vec!["*.py", "*.pyw"])),
            "tool.py\n",
        ),
        (
            "largest files",
            action(Action::LargestFiles {
                limit: 20,
                logs: false,
            }),
            "big one.log",
        ),
        (
            "largest log files",
            action(Action::LargestFiles {
                limit: 5,
                logs: true,
            }),
            "big one.log",
        ),
        ("count processes", action(Action::CountProcesses), "\n"),
        ("top processes", action(Action::TopProcesses), "ProcessName"),
        ("disk usage", action(Action::DiskUsage), "Name"),
        ("go there", action(Action::GoTo("cold room")), "="),
        ("nothing to clean", action(Action::CleanPython), "="),
    ];
    if cfg!(windows) {
        // These ask Windows itself. PowerShell has them only there.
        cases.push(("memory", action(Action::Memory), "Free GB"));
    }
    check(&cases);
}

#[test]
#[cfg(windows)] // The commands for ports and events exist only there.
fn windows_answers() {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let command = powershell::action(&Action::Port(port)).unwrap().unwrap();
    let temp = tempfile::tempdir().unwrap();
    let errors = gico::write::powershell_for("show the last 3 errors", temp.path())
        .unwrap()
        .unwrap();
    check(&[
        ("a port", command, "powershell_commands_work"),
        ("errors", errors, "TimeCreated"),
    ]);
}

/// Text survives as an argument of PowerShell's own commands and of programs.
#[test]
fn arguments_arrive_as_they_are() {
    let texts = [
        "plain",
        "two words",
        "it's",
        "curved \u{2018}quotes\u{2019} \u{201c}too\u{201d}",
        "$HOME $(1+1) `n",
        "say \"hi\"",
        "ends with \\",
        "\"",
        "a\\\"b",
        "",
        "é 日本 😀",
        "%PATH%",
        "a;b|c&d",
        "@list",
        "#no comment",
        "{x}",
        "a,b",
        "-n",
        "--%",
        "~",
        "*",
    ];
    let program = env!("CARGO_BIN_EXE_gico");
    for shell in support::powershells() {
        let old = shell.file_stem().unwrap() == "powershell";
        for text in texts {
            let temp = tempfile::tempdir().unwrap();
            let echo = format!("Write-Output -InputObject {}", powershell::quote(text));
            let own = run(&shell, &echo, temp.path());
            assert_eq!(own, Ok(format!("{text}\n")), "{echo}");
            if text.is_empty() || text.starts_with('-') {
                continue;
            }
            // `gico verify` repeats the command that it is given.
            let argv = [program, "verify", text].map(str::to_owned);
            let command = powershell::program_for(&argv, old);
            let command =
                format!("$PSNativeCommandUseErrorActionPreference = $false; {command}; exit 0");
            let report = run(&shell, &command, temp.path()).unwrap();
            assert_eq!(
                report.lines().next(),
                Some(&*format!("command: {text}")),
                "{command}"
            );
        }
    }
}

#[test]
fn a_step_runs_only_after_success() {
    let steps =
        |list: &[&str]| powershell::steps(&list.iter().map(|s| (*s).into()).collect::<Vec<_>>());
    assert_eq!(steps(&["a", "b", "c"]), "a; if ($?) { b; if ($?) { c } }");
    for shell in support::powershells() {
        let temp = tempfile::tempdir().unwrap();
        let good = steps(&["Write-Output 1", "Write-Output 2", "Write-Output 3"]);
        assert_eq!(run(&shell, &good, temp.path()), Ok("1\n2\n3\n".into()));
        let missing = "Get-Item missing -ErrorAction Ignore";
        let bad = format!(
            "{}; exit 0",
            steps(&["Write-Output 1", missing, "Write-Output 3"])
        );
        assert_eq!(run(&shell, &bad, temp.path()), Ok("1\n".into()));
    }
}
