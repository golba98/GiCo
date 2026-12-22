//! Until the checker for PowerShell has passed its tests on Windows, GiCo runs
//! nothing there.
#![cfg(windows)] // The other systems have a checker for their shells.

use gico::harness::{exec_shell, CancelToken};
use std::time::Duration;

#[test]
fn nothing_runs() {
    let dir = tempfile::tempdir().unwrap();
    let run = exec_shell(
        "New-Item ran.txt",
        dir.path(),
        &CancelToken::new(),
        Duration::from_secs(20),
    );
    assert!(run.is_err(), "{run:?}");
    assert!(!dir.path().join("ran.txt").exists());
}
