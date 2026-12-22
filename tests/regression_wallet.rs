//! Regression test for the original failure: a small model invented
//! `wallet.cpp` instead of recognizing `Wallet.cpp` and the other real
//! C++ files. With verified context supplied, the exact names must appear
//! in the prompt, and the verifier must catch the invented name if the
//! model still produces it.
#![cfg(unix)] // These are commands for Bash, which GiCo does not use on Windows.

mod support;

use std::path::Path;

use gico::context::{ContextEngine, EngineConfig};
use gico::verify;
use support::prompt_for;

fn engine() -> ContextEngine {
    ContextEngine::new(EngineConfig {
        cache_dir: None,
        ..Default::default()
    })
}

fn setup_merkle_like_project(dir: &Path) {
    for f in [
        "main.cpp",
        "Wallet.cpp",
        "OrderBook.cpp",
        "OrderBookEntry.cpp",
        "MerkelMain.cpp",
        "CSVReader.cpp",
    ] {
        std::fs::write(dir.join(f), "// source\n").unwrap();
    }
}

#[test]
fn context_supplies_exact_capitalized_filenames() {
    let tmp = tempfile::tempdir().unwrap();
    setup_merkle_like_project(tmp.path());
    let prompt = prompt_for(tmp.path(), "compile and run this C++ project");
    for f in [
        "main.cpp",
        "Wallet.cpp",
        "OrderBook.cpp",
        "OrderBookEntry.cpp",
        "MerkelMain.cpp",
        "CSVReader.cpp",
    ] {
        assert!(prompt.contains(f), "prompt missing {f}");
    }
    assert!(
        !prompt.contains("wallet.cpp"),
        "prompt must not contain the invented name"
    );
    // The model must be told that there is no build system.
    assert!(prompt.contains("\"build_system\":null"), "{prompt}");
}

#[test]
fn verifier_catches_invented_wallet_cpp_from_model_output() {
    let tmp = tempfile::tempdir().unwrap();
    setup_merkle_like_project(tmp.path());
    // Simulated small-model output that repeats the original mistake.
    let bad = "g++ wallet.cpp -o output && ./output";
    let scan = engine().scan(tmp.path()).unwrap();
    let report = verify::verify(bad, tmp.path(), &scan.entries);
    // Where the disk ignores case, the other spelling is the same file and works.
    if support::ignores_case(tmp.path()) {
        assert!(!report.has_errors(), "{:?}", report.issues);
        return;
    }
    assert!(report.has_errors());
    let msg = format!("{:?}", report.issues);
    assert!(msg.contains("Wallet.cpp"), "issues: {msg}");
}

#[test]
fn verifier_accepts_correct_glob_command() {
    let tmp = tempfile::tempdir().unwrap();
    setup_merkle_like_project(tmp.path());
    let good = "g++ *.cpp -o output && ./output";
    let scan = engine().scan(tmp.path()).unwrap();
    let report = verify::verify(good, tmp.path(), &scan.entries);
    assert!(!report.has_errors(), "issues: {:?}", report.issues);
}
