//! What GiCo can find out about the processes of a command.
#![cfg(unix)] // Process groups and signals. Windows has job objects instead.

use std::net::TcpListener;
use std::os::unix::process::CommandExt;
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use gico::platform::{self, Group, ProcessState};

fn start(script: &str) -> Child {
    Command::new("/bin/sh")
        .args(["-c", script])
        .stdin(Stdio::null())
        .process_group(0)
        .spawn()
        .unwrap()
}

/// Wait until the group is what it should be, or show what it is instead.
fn expect(group: u32, wanted: impl Fn(&[ProcessState]) -> bool) {
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        let states: Vec<_> = platform::group_members(group as Group)
            .into_iter()
            .map(|(_, state)| state)
            .collect();
        if wanted(&states) {
            return;
        }
        assert!(Instant::now() < deadline, "{states:?}");
        std::thread::sleep(Duration::from_millis(10));
    }
}

fn signal(name: &str, group: u32) {
    let sent = Command::new("/bin/kill")
        .args([name, "--", &format!("-{group}")])
        .status()
        .unwrap();
    assert!(sent.success());
}

#[test]
fn a_group_is_seen_running_suspended_and_ended() {
    let mut child = start("sleep 30 & sleep 30; wait");
    let group = child.id();
    expect(group, |s| {
        s.len() == 3 && s.iter().all(|s| *s == ProcessState::Running)
    });
    signal("-STOP", group);
    expect(group, |s| {
        s.len() == 3 && s.iter().all(|s| *s == ProcessState::Suspended)
    });
    signal("-KILL", group);
    // Nobody has asked yet how the shell ended.
    expect(group, |s| s == [ProcessState::Ended]);
    child.wait().unwrap();
    expect(group, |s| s.is_empty());
}

/// With `sudo`, all processes of a command belong to root. macOS does not tell
/// everything about those.
#[cfg(target_os = "macos")] // Process 1 leads a group of its own only there.
#[test]
fn processes_of_root_are_seen_too() {
    assert_eq!(platform::group_members(1), [(1, ProcessState::Running)]);
}

#[test]
fn processes_are_known_to_exist() {
    let mut child = start("sleep 30");
    let pid = child.id();
    assert!(platform::process_exists(std::process::id()));
    assert!(platform::process_exists(pid));
    // Belongs to root: no permission, but it exists.
    assert!(platform::process_exists(1));
    child.kill().unwrap();
    child.wait().unwrap();
    assert!(!platform::process_exists(pid));
    assert!(!platform::process_exists(u32::MAX));
}

#[test]
fn killing_a_process_that_exists_is_allowed() {
    let mut child = start("sleep 30");
    let dir = tempfile::tempdir().unwrap();
    let verdict =
        |pid: u32| gico::verify::verify(&format!("kill {pid}"), dir.path(), &[]).verdict();
    assert_ne!(verdict(child.id()), gico::verify::Verdict::Blocked);
    child.kill().unwrap();
    let pid = child.id();
    child.wait().unwrap();
    assert_eq!(verdict(pid), gico::verify::Verdict::Blocked);
}

#[test]
fn only_ports_of_the_group_are_reported() {
    // This one belongs to the test, not to the command.
    let other = TcpListener::bind("127.0.0.1:0").unwrap();
    let mut child = Command::new("python3")
        .args([
            "-c",
            "import socket, time\ns = socket.socket()\ns.bind(('127.0.0.1', 0))\ns.listen()\nprint(s.getsockname()[1], flush=True)\ntime.sleep(30)",
        ])
        .stdout(Stdio::piped())
        .process_group(0)
        .spawn()
        .unwrap();
    let mut line = String::new();
    std::io::BufRead::read_line(
        &mut std::io::BufReader::new(child.stdout.take().unwrap()),
        &mut line,
    )
    .unwrap();
    let port: u16 = line.trim().parse().unwrap();
    let group = child.id() as Group;
    assert_eq!(platform::listening_port(group, None), Some(port));
    assert_eq!(platform::listening_port(group, Some(port)), Some(port));
    let other = other.local_addr().unwrap().port();
    assert_eq!(platform::listening_port(group, Some(other)), None);
    child.kill().unwrap();
    child.wait().unwrap();
}
