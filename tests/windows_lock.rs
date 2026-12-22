//! Until GiCo can check PowerShell commands, it runs nothing on Windows.
#![cfg(windows)] // The other systems have a checker for their shells.

use gico::harness::{exec_shell, CancelToken};
use gico::verify::{verify, Verdict};
use std::time::Duration;

#[test]
fn nothing_is_valid_and_nothing_runs() {
    let dir = tempfile::tempdir().unwrap();
    for command in ["ls", "dir", "Get-ChildItem", "echo hi", "cargo build"] {
        let report = verify(command, dir.path(), &[]);
        assert_eq!(report.verdict(), Verdict::Blocked, "{command}");
    }
    let run = exec_shell(
        "New-Item ran.txt",
        dir.path(),
        &CancelToken::new(),
        Duration::from_secs(20),
    );
    assert!(run.is_err(), "{run:?}");
    assert!(!dir.path().join("ran.txt").exists());
}
