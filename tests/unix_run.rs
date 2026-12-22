//! Running commands written in Bash. `tests/windows_run.rs` does the same with
//! PowerShell, in a console of its own, because Ctrl+C there reaches every
//! program. GiCo cannot read error output on Windows, so that part has no twin.
#![cfg(unix)] // These commands are for a POSIX shell.

use gico::harness::{exec_shell, CancelToken};
use std::time::Duration;

#[test]
fn exec_shell_captures_outcome_and_propagates_exit_code() {
    let tmp = tempfile::tempdir().unwrap();
    let tok = CancelToken::new();
    let r = exec_shell(
        "printf '\\033[31merr\\033[0m\\n' >&2; exit 3",
        tmp.path(),
        &tok,
        Duration::from_secs(10),
    )
    .unwrap();
    assert_eq!(r.exit_code, Some(3));
    assert!(!r.success);
    assert_eq!(r.stderr_tail, "err\n");
}

#[test]
fn long_error_output_is_cut_between_lines() {
    let tmp = tempfile::tempdir().unwrap();
    let r = exec_shell(
        "i=0; while [ $i -lt 600 ]; do echo \"line $i token=abcdefgh\" >&2; i=$((i+1)); done",
        tmp.path(),
        &CancelToken::new(),
        Duration::from_secs(10),
    )
    .unwrap();
    assert!(r.stderr_tail.starts_with("line 0 token=abcdefgh\n"));
    assert!(r.stderr_tail.ends_with("\nline 599 token=abcdefgh\n"));
    assert!(r.stderr_tail.len() < 4200 && r.stderr_omitted_bytes > 10_000);
    for line in r.stderr_tail.lines() {
        let whole = line.starts_with("line ") && line.ends_with(" token=abcdefgh");
        assert!(whole || line.starts_with("[... about "), "{line:?}");
    }
}

#[test]
fn exec_shell_kills_on_timeout() {
    let tmp = tempfile::tempdir().unwrap();
    let tok = CancelToken::new();
    let r = exec_shell("sleep 30", tmp.path(), &tok, Duration::from_millis(300)).unwrap();
    assert!(r.timed_out && r.killed);
}
