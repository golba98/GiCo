//! What only a real Windows can answer about the PowerShell checker.
#![cfg(windows)] // Short names, junctions and Windows PowerShell exist only here.

mod support;

use std::path::Path;
use std::process::Command;

use gico::verify::powershell::names;
use gico::verify::{verify, Verdict};

fn ask(host: &Path, script: &str) -> String {
    let output = Command::new(host)
        .args([
            "-NoLogo",
            "-NoProfile",
            "-NonInteractive",
            "-Command",
            script,
        ])
        .output()
        .unwrap();
    assert!(output.status.success(), "{output:?}");
    String::from_utf8_lossy(&output.stdout).replace('\r', "")
}

fn is_old(host: &Path) -> bool {
    host.file_stem().is_some_and(|name| name == "powershell")
}

/// GiCo's list of aliases is the one PowerShell has.
#[test]
fn every_alias_is_known() {
    for host in support::powershells() {
        let script = "Get-Alias | ForEach-Object { $_.Name + ' ' + $_.Definition }";
        let listed = ask(&host, script);
        let wrong: Vec<_> = listed
            .lines()
            .filter_map(|line| line.split_once(' '))
            .map(|(name, command)| (name.to_lowercase(), command.to_lowercase()))
            // `help` shows what `Get-Help` says, page by page.
            .map(|(name, command)| match command.as_str() {
                "help" => (name, "get-help".into()),
                _ => (name, command),
            })
            .filter(|(name, command)| {
                let known = names::alias(name, is_old(&host));
                // Commands GiCo does not know need a yes under any name.
                known != Some(command) && (known.is_some() || names::is_known(command))
            })
            .collect();
        assert!(wrong.is_empty(), "{}: {wrong:?}", host.display());
    }
}

/// A shortened parameter means the same to GiCo as to PowerShell, or GiCo asks.
#[test]
fn every_parameter_is_known() {
    for host in support::powershells() {
        let commands = names::commands_with_parameters().join(",");
        let script = format!(
            "foreach ($n in '{}'.Split(',')) {{
                $c = Get-Command $n -ErrorAction SilentlyContinue
                foreach ($p in $c.Parameters.Values) {{
                    $n + ' ' + $p.Name + ' ' + [int] $p.SwitchParameter.ToBool() + ' ' + ($p.Aliases -join '/')
                }}
            }}",
            commands
        );
        let script = script.replace(".ToBool()", "");
        let mut wrong = Vec::new();
        for line in ask(&host, &script).lines() {
            let line = line.to_lowercase();
            let parts: Vec<&str> = line.split(' ').collect();
            let [command, name, is_switch, ..] = parts[..] else {
                continue;
            };
            let list = names::parameters(command).unwrap();
            // One that GiCo does not have makes it ask, unless its start can be
            // taken for another one.
            if let Some(known) = list.iter().find(|p| p.name == name) {
                if known.takes_value == (is_switch == "1") {
                    wrong.push(line.clone());
                }
            } else {
                let start = name.chars().take(1).collect::<String>();
                let only: Vec<_> = list.iter().filter(|p| p.name.starts_with(&start)).collect();
                if only.len() == 1 && matches!(only[0].name.as_str(), "force" | "recurse") {
                    wrong.push(format!("{line} looks like {}", only[0].name));
                }
            }
        }
        assert!(wrong.is_empty(), "{}: {wrong:#?}", host.display());
    }
}

fn verdict(command: &str, cwd: &Path) -> Verdict {
    let report = verify(command, cwd, &[]);
    println!("{command}: {:?}", report.issues);
    report.verdict()
}

#[test]
fn the_real_place_counts() {
    let dir = tempfile::tempdir().unwrap();
    let cwd = dir.path();
    std::fs::create_dir(cwd.join("sub")).unwrap();
    std::fs::write(cwd.join("a.txt"), "x").unwrap();
    // A junction needs no special rights.
    for (link, to) in [("j", r"C:\Windows"), ("k", "sub")] {
        let made = Command::new("cmd")
            .args(["/c", "mklink", "/J", link, to])
            .current_dir(cwd)
            .output()
            .unwrap();
        assert!(made.status.success(), "{made:?}");
    }
    for command in [
        r"rm -r j",
        r"rm -r j\*",
        r"rm -r j\System32",
        r"rm -r C:\PROGRA~1",
        r"rm -r C:/WINDOWS",
        r"rm -r $env:SystemRoot",
        r"rm -r ~",
        r"rm -r *",
        r"rm -r \\localhost\C$",
        r"gc missing.txt",
        r"notinstalled1234",
        r"kill 4294967295",
    ] {
        assert_eq!(verdict(command, cwd), Verdict::Blocked, "{command}");
    }
    for command in [r"rm -r sub", r"rm -r k", r"'x' > a.txt", r"copy *.txt sub"] {
        assert_eq!(verdict(command, cwd), Verdict::Confirm, "{command}");
    }
    for command in [
        r"ls",
        r"gc a.txt",
        r"cd sub",
        r"cmd /c dir",
        r"git status",
        r"ping /?",
    ] {
        assert!(verdict(command, cwd) <= Verdict::Warning, "{command}");
    }
    // What a link leads to stays where it is.
    assert!(Path::new(r"C:\Windows\System32").exists());
}

/// Only looking at a file on another computer would send a login there.
#[test]
fn other_computers_are_not_contacted() {
    let began = std::time::Instant::now();
    let dir = tempfile::tempdir().unwrap();
    verdict(r"gc \\192.0.2.1\share\a.txt", dir.path());
    assert_eq!(
        verdict(r"\\192.0.2.1\share\a.exe", dir.path()),
        Verdict::Confirm
    );
    assert!(began.elapsed().as_secs() < 8, "{:?}", began.elapsed());
}
