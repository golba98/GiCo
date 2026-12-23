//! The commands GiCo writes by itself, run for real in the shell people use.
//!
//! Installing and updating packages is left out, because that would change the
//! computer. Everything else happens in a temporary folder.
#![cfg(unix)] // These are commands for Bash and Zsh.

use std::net::TcpListener;
use std::path::Path;
use std::process::{Command, Stdio};

use gico::context::{ContextEngine, EngineConfig};
use gico::platform::{System, SYSTEM};
use gico::verify::{verify, Verdict};

const FILES: &[(&str, &str)] = &[
    ("a.txt", "foo\nb,2\nb,1\n\naxb\n"),
    ("-dash.txt", "1\n2\n3\n"),
    ("big one.log", "0123456789012345678901234567890123456789\n"),
    ("cold room/it's π.csv", "1,2\n"),
    ("data.json", "[1]"),
    ("empty.txt", ""),
    ("name.json", "{\"name\": \"é\"}"),
    ("numbers", "3\n10\n1\n"),
    ("tabs.txt", "x\ty\n"),
    ("tool.sh", "#!/bin/sh\necho ran\n"),
    ("tool.py", "print('py')\n"),
];

/// A request and something its output must contain. `=` in front means that the
/// output must be exactly this.
const REQUESTS: &[(&str, &str)] = &[
    ("list files", "cold room"),
    ("find all python files", "=./tool.py\n"),
    ("find the largest files", "./cold room/it's π.csv"),
    ("find the 2 largest files", "41 ./big one.log\n"),
    ("find the 5 largest log files", "=41 ./big one.log\n"),
    ("show the running processes", "PID"),
    ("how many processes are running", ""),
    ("how much disk space is left", "/"),
    ("show memory usage", ""),
    ("go home", "="),
    ("show the last 10 errors", ""),
    ("show the cpu architecture", ""),
    ("print the basename of the current directory", "=my work\n"),
    ("show the available space here", "/"),
    ("how much space does this directory use", "."),
    ("show the 1 largest files", "=41 ./big one.log\n"),
    ("show the 1 smallest files", "=0 ./empty.txt\n"),
    (
        "show the 5 smallest files under \"cold room\"",
        "=4 cold room/it's π.csv\n",
    ),
    ("count the total lines in all py files", "1"),
    ("run the script tool.sh", "=ran\n"),
    ("run the python script tool.py", "=py\n"),
    (
        "create a file called \"new file.txt\" containing \"it's here\"",
        "=",
    ),
    ("create an empty file named new.txt", "="),
    ("copy a.txt to b.txt", "="),
    ("copy -dash.txt to \"cold room/copy.txt\"", "="),
    ("join a.txt and numbers into both.txt", "="),
    ("append hello to a.txt", "="),
    ("collapse adjacent duplicates in a.txt", "foo\n"),
    ("show the first element of the array in data.json", "=1\n"),
    ("show the contents of -dash.txt", "=1\n2\n3\n"),
    ("show the extension of a.txt", "=txt\n"),
    ("show the value of name in name.json", "=é\n"),
    ("count the lines in a.txt", "5"),
    ("count the words in \"cold room/it's π.csv\"", "1"),
    ("count the bytes in \"name.json\"", "14"),
    ("count the characters in \"name.json\"", "13"),
    ("show the first 3 lines of a.txt", "=foo\nb,2\nb,1\n"),
    ("show the last 3 lines of -dash.txt", "=1\n2\n3\n"),
    ("show the first 4 bytes of a.txt", "=foo\n"),
    ("show the first 4 characters of a.txt", "=foo\n"),
    ("show the last 4 characters of a.txt", "=axb\n"),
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
    ("sort numbers descending", "=3\n10\n1\n"),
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
    ("find files containing foo", "a.txt"),
    (
        "find files containing the regex '1.2' under \"cold room\"",
        "=cold room/it's π.csv\n",
    ),
    ("find empty files", "=./empty.txt\n"),
];

fn project(dir: &Path) {
    for (name, contents) in FILES {
        let path = dir.join(name);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, contents).unwrap();
        gico::platform::make_program(&path).unwrap();
    }
}

fn problem(request: &str, wanted: &str) -> Option<String> {
    let temp = tempfile::tempdir().unwrap();
    let dir = temp.path().canonicalize().unwrap().join("my work");
    project(&dir);
    let raw = ContextEngine::new(EngineConfig {
        cache_dir: None,
        ..Default::default()
    })
    .scan(&dir)
    .unwrap();
    let Some(plan) = gico::plan::plan(&raw, request).filter(|plan| !plan.command.is_empty()) else {
        return Some(format!("{request}: no command"));
    };
    // The same question, but about a minute, takes a second instead of ten.
    let command = plan.command.replace("--last 1h", "--last 1m");
    let verdict = verify(&command, &dir, &raw.entries).verdict();
    let shell = match SYSTEM {
        System::MacOs => "/bin/zsh",
        _ => "/bin/sh",
    };
    let output = Command::new(shell)
        .args(["-c", &command])
        .current_dir(&dir)
        .stdin(Stdio::null())
        .output()
        .unwrap();
    let (out, err) = (
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr),
    );
    let as_wanted = match wanted.strip_prefix('=') {
        Some(exact) => out == exact,
        None => out.contains(wanted),
    };
    let works = output.status.success() && err.is_empty() && as_wanted;
    (verdict == Verdict::Blocked || !works).then(|| {
        format!(
            "{request}\n  {command}\n  {verdict:?}, {}, wanted {wanted:?}, got {:.300?} {err:.300?}",
            output.status, out
        )
    })
}

#[test]
fn every_command_works_on_this_system() {
    let next = std::sync::atomic::AtomicUsize::new(0);
    let problems = std::sync::Mutex::new(Vec::new());
    std::thread::scope(|scope| {
        for _ in 0..6 {
            scope.spawn(|| loop {
                let i = next.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                let Some((request, wanted)) = REQUESTS.get(i) else {
                    break;
                };
                if let Some(problem) = problem(request, wanted) {
                    problems.lock().unwrap().push(problem);
                }
            });
        }
    });
    let problems = problems.into_inner().unwrap();
    assert!(
        problems.is_empty(),
        "{} of {}:\n{}",
        problems.len(),
        REQUESTS.len(),
        problems.join("\n")
    );
}

#[test]
fn the_program_that_uses_a_port_is_named() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let request = format!("what is using port {port}");
    assert_eq!(problem(&request, &port.to_string()), None);
}

#[test]
fn a_folder_for_videos_is_found() {
    let home = tempfile::tempdir().unwrap();
    let folder = gico::platform::user_folder(home.path(), "videos");
    let name = match SYSTEM {
        System::MacOs => "Movies",
        _ => "Videos",
    };
    assert_eq!(folder, home.path().join(name));
}
