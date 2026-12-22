//! The last check before a command runs, below the user interface.

mod support;

use gico::{
    context::ContextEngine,
    harness::{
        pipeline::{self, Candidate},
        Harness,
    },
    verify::Verdict,
};
use std::{fs, path::Path};
use support::pick;

fn authorize(root: &Path, candidate: &Candidate, answer: Option<&str>) -> Result<(), String> {
    let raw = ContextEngine::new(Default::default()).scan(root).unwrap();
    pipeline::authorize(&mut Harness::new(3), &raw, "do it", candidate, answer).map(|_| ())
}

fn preview(root: &Path, command: &str) -> Candidate {
    let raw = ContextEngine::new(Default::default()).scan(root).unwrap();
    pipeline::verify_candidate(&mut Harness::new(3), &raw, "do it", command.into(), None)
}

#[test]
fn a_command_that_needs_confirmation_only_accepts_the_word_yes() {
    let dir = tempfile::tempdir().unwrap();
    // GiCo reads neither heredocs nor code that is put together while it runs.
    let command = pick("cat <<EOF", "iex $text");
    let candidate = preview(dir.path(), command);
    assert_eq!(candidate.report.verdict(), Verdict::Confirm);
    for answer in [None, Some(""), Some("y"), Some("Yes"), Some(command)] {
        assert!(authorize(dir.path(), &candidate, answer).is_err());
    }
    assert!(authorize(dir.path(), &candidate, Some("yes")).is_ok());
}

#[test]
fn yes_does_not_approve_blocked_or_ordinary_commands() {
    let dir = tempfile::tempdir().unwrap();
    for command in [pick("rm -rf /", "rm -r C:\\"), "echo hi"] {
        let candidate = preview(dir.path(), command);
        assert!(authorize(dir.path(), &candidate, Some("yes")).is_err());
    }
}

#[test]
fn approval_is_refused_when_the_command_became_more_dangerous() {
    let dir = tempfile::tempdir().unwrap();
    let command = "echo x > notes.txt";
    let candidate = preview(dir.path(), command);
    assert_eq!(candidate.report.verdict(), Verdict::Valid);
    assert!(authorize(dir.path(), &candidate, Some(command)).is_ok());
    fs::write(dir.path().join("notes.txt"), "written after the preview").unwrap();
    assert!(authorize(dir.path(), &candidate, Some(command)).is_err());
}
