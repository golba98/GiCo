//! `gico setup --powershell` and the hook, with both versions of PowerShell.
#![cfg(windows)] // Other systems have hooks for their own shells.

mod support;

use std::path::Path;
use std::time::Duration;

use gico::shell::{configure_file, powershells, Shell};
use portable_pty::CommandBuilder;
use support::spawn_pty;

const BEFORE: &str = "$theme = 'é'\r\nSet-Alias ll ls\r\n";

/// Whatever a profile is written in, only GiCo's block changes.
#[test]
fn a_profile_keeps_its_text_and_encoding() {
    let utf16: Vec<u8> = [0xfeffu16]
        .into_iter()
        .chain(BEFORE.encode_utf16())
        .flat_map(u16::to_le_bytes)
        .collect();
    let with_mark = [b"\xef\xbb\xbf", BEFORE.as_bytes()].concat();
    let country = BEFORE.chars().map(|c| c as u8).collect();
    for before in [BEFORE.as_bytes().to_vec(), utf16, with_mark, country] {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("profile.ps1");
        std::fs::write(&file, &before).unwrap();
        for _ in 0..2 {
            configure_file(Shell::PowerShell, file.clone(), true).unwrap();
        }
        let after = std::fs::read(&file).unwrap();
        assert!(after.starts_with(&before));
        assert!(after.len() > before.len());
        configure_file(Shell::PowerShell, file.clone(), false).unwrap();
        assert_eq!(std::fs::read(&file).unwrap(), before);
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 1);
    }
}

#[test]
fn each_version_says_where_its_profile_is() {
    let found = powershells().unwrap();
    assert_eq!(found.len(), support::powershells().len());
    for shell in &found {
        assert!(
            shell.profile.ends_with("profile.ps1"),
            "{:?}",
            shell.profile
        );
        assert!(!shell.policy.is_empty() && !shell.name.is_empty());
    }
    if let [new, old] = &found[..] {
        assert_ne!(new.profile, old.profile);
    }
}

/// The hook goes to an approved folder, remembers the one before, and leaves
/// arguments and exit codes alone.
#[test]
fn the_hook_changes_the_folder_of_the_calling_shell() {
    for shell in support::powershells() {
        let temp = tempfile::tempdir().unwrap();
        let home = support::real(temp.path());
        let target = home.join("Development").join("9-Rust 'work';$data [1]");
        std::fs::create_dir_all(target.join("project")).unwrap();
        std::fs::write(target.join("project/Cargo.toml"), "[workspace]").unwrap();
        let mut cmd = CommandBuilder::new(&shell);
        cmd.args(["-NoLogo", "-NoProfile", "-NoExit", "-Command"]);
        cmd.arg(
            "$env:PATH = $env:GICO_BIN + ';' + $env:PATH
function prompt { \"code=$LASTEXITCODE ready> \" }
gico init-powershell | Out-String | Invoke-Expression",
        );
        for (name, value) in support::home_settings(&home) {
            cmd.env(name, value);
        }
        cmd.env(
            "GICO_BIN",
            Path::new(env!("CARGO_BIN_EXE_gico")).parent().unwrap(),
        );
        cmd.env("GICO_ENDPOINT", "http://127.0.0.1:1");
        cmd.env("NO_COLOR", "1");
        cmd.cwd(&home);
        let mut session = spawn_pty(cmd);
        let expect = |session: &support::PtySession, text: &str| {
            let shown = session.read_until(text, Duration::from_secs(30));
            assert!(shown.contains(text), "wanted {text:?}, got {shown:?}");
            shown
        };
        expect(&session, "ready> ");
        session.send("gico --no-cache 'change to my Rust development directory'\r");
        let shown = expect(&session, "c cancel");
        assert!(shown.contains("9-Rust"), "{shown}");
        session.send("\r");
        expect(&session, "code=0 ready> ");
        session.send("Set-Content -LiteralPath $env:USERPROFILE\\where.txt $PWD.ProviderPath\r");
        expect(&session, "ready> ");
        session
            .send("Set-Content $env:USERPROFILE\\last.txt \"$env:GICO_PREVIOUS_DIR|$env:GICO_POWERSHELL\"\r");
        expect(&session, "ready> ");
        session.send("gico verify notinstalled1234 -- -x=1.2\r");
        expect(&session, "code=1 ready> ");
        session.send("exit\r");
        session.wait();
        let read = |name: &str| std::fs::read_to_string(home.join(name)).unwrap();
        assert_eq!(read("where.txt").trim(), target.to_str().unwrap());
        let last = read("last.txt");
        let (previous, host) = last.trim().split_once('|').unwrap();
        assert_eq!(Path::new(previous), home);
        assert!(Path::new(host).file_stem() == shell.file_stem(), "{host}");
        // Nothing of the hand-off is left.
        let handoff = home.join(".data/gico/handoff");
        assert!(std::fs::read_dir(handoff).map_or(0, Iterator::count) == 0);
    }
}
