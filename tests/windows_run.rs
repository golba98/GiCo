//! Running approved commands on Windows, with both versions of PowerShell.
//!
//! Every program in a console gets its Ctrl+C, and GiCo ends a command that way.
//! So each test runs a second time in a console of its own, where it cannot stop
//! the program that runs the tests.
#![cfg(windows)] // Consoles, job objects and PowerShell work like this only here.

mod support;

use std::path::Path;
use std::time::{Duration, Instant};

use gico::harness::{exec_shell, CancelToken, ExecOutcome};
use gico::platform::{process_exists, InterruptGuard};
use portable_pty::CommandBuilder;
use support::{spawn_pty, PtySession};
use windows_sys::Win32::System::Console::SetConsoleCtrlHandler;

const LONG: Duration = Duration::from_secs(30);

/// Runs `test` in a new console with each PowerShell.
fn in_console(name: &str, test: fn(&Path)) {
    if let Some(dir) = std::env::var_os("GICO_TEST_INSIDE") {
        test(Path::new(&dir));
        std::fs::write(Path::new(&dir).join("passed"), "").unwrap();
        return;
    }
    for shell in support::powershells() {
        let dir = tempfile::tempdir().unwrap();
        let mut cmd = CommandBuilder::new(std::env::current_exe().unwrap());
        cmd.args(["--exact", name, "--nocapture", "--test-threads", "1"]);
        cmd.env("GICO_TEST_INSIDE", dir.path());
        cmd.env("GICO_POWERSHELL", &shell);
        cmd.cwd(dir.path());
        let mut session = spawn_pty(cmd);
        let shown = session.read_until("test result:", Duration::from_secs(120));
        session.wait();
        assert!(
            dir.path().join("passed").exists(),
            "{}:\n{shown}",
            shell.display()
        );
    }
}

fn run(dir: &Path, command: &str, seconds: u64) -> ExecOutcome {
    let _guard = InterruptGuard::install().unwrap();
    exec_shell(
        command,
        dir,
        &CancelToken::new(),
        Duration::from_secs(seconds),
    )
    .unwrap()
}

#[test]
fn the_real_exit_code_comes_back() {
    in_console("the_real_exit_code_comes_back", |dir| {
        for (command, code) in [
            ("Write-Output hello", 0),
            ("exit 3", 3),
            ("cmd /c exit 7", 7),
            ("cmd /c exit 7; Write-Output 'fine'", 0),
            ("Get-Item missing.txt", 1),
            ("throw 'no'", 1),
            ("Write-Output 1; Get-Item missing.txt", 1),
            ("cmd /c 'echo problem 1>&2'", 0),
            ("cmd /c 'echo problem 1>&2 & exit 4'", 4),
            ("$x = 1 # a comment at the end", 0),
        ] {
            let outcome = run(dir, command, 0);
            assert_eq!(outcome.exit_code, Some(code), "{command}");
            assert_eq!(outcome.success, code == 0, "{command}");
            assert!(outcome.started && !outcome.interrupted(), "{command}");
        }
    });
}

#[test]
fn text_arrives_in_the_command_unchanged() {
    in_console("text_arrives_in_the_command_unchanged", |dir| {
        for text in [
            "two  words",
            "say \"hi\"",
            "it's",
            "$HOME `n $(1)",
            "é ü",
            "日本",
            "🦀 crab",
            "ends with \\",
            "a \\\" b",
            "%PATH% & | < > ^",
        ] {
            let quoted = gico::write::quote(text);
            let command =
                format!("[IO.File]::WriteAllText(\"$PWD\\out.txt\", {quoted}, [Text.UTF8Encoding]::new($false))");
            assert!(run(dir, &command, 0).success, "{command}");
            let written = std::fs::read_to_string(dir.join("out.txt")).unwrap();
            assert_eq!(written, text);
        }
    });
}

#[test]
fn the_time_limit_ends_everything() {
    in_console("the_time_limit_ends_everything", |dir| {
        // Ctrl+C is enough for most commands.
        let began = Instant::now();
        let outcome = run(dir, "Start-Sleep 60", 2);
        assert!(outcome.timed_out && outcome.killed, "{outcome:?}");
        assert_eq!(outcome.shell_code(), 124);
        assert!(began.elapsed() < Duration::from_secs(8));
    });
}

/// Neither this command nor the program it started takes any notice of Ctrl+C.
#[test]
fn a_command_that_does_not_stop_is_ended_with_everything_it_started() {
    in_console(
        "a_command_that_does_not_stop_is_ended_with_everything_it_started",
        |dir| {
            let command = "[Console]::TreatControlCAsInput = $true
$other = Start-Process ping -ArgumentList '-n', '99', '127.0.0.1' -PassThru -NoNewWindow
Set-Content id.new $other.Id
Rename-Item id.new id.txt
Start-Sleep 99";
            let cancel = CancelToken::new();
            let _guard = InterruptGuard::install().unwrap();
            let (outcome, stopped) = std::thread::scope(|scope| {
                // Stop it as soon as both are running, however long that takes.
                let stopper = scope.spawn(|| {
                    let began = Instant::now();
                    while !dir.join("id.txt").exists() && began.elapsed() < Duration::from_secs(90)
                    {
                        std::thread::sleep(Duration::from_millis(50));
                    }
                    cancel.cancel();
                    Instant::now()
                });
                let outcome = exec_shell(command, dir, &cancel, Duration::ZERO).unwrap();
                (outcome, stopper.join().unwrap())
            });
            assert!(outcome.cancelled && outcome.killed, "{outcome:?}");
            assert!(stopped.elapsed() < Duration::from_secs(10));
            assert!(!process_exists(started(dir)));
        },
    );
}

/// The process that a command wrote down.
fn started(dir: &Path) -> u32 {
    let text = std::fs::read_to_string(dir.join("id.txt")).unwrap();
    text.trim_matches(|c: char| !c.is_ascii_digit())
        .parse()
        .unwrap()
}

#[test]
fn a_program_left_open_keeps_running() {
    in_console("a_program_left_open_keeps_running", |dir| {
        let command = "$other = Start-Process ping -ArgumentList '-n', '30', '127.0.0.1' -PassThru -NoNewWindow
Set-Content id.txt $other.Id";
        assert!(run(dir, command, 0).success);
        let id = started(dir);
        let runs = process_exists(id);
        let ended = std::process::Command::new("taskkill")
            .args(["/F", "/PID", &id.to_string()])
            .output()
            .unwrap();
        assert!(runs && ended.status.success(), "{ended:?}");
    });
}

fn gico(dir: &Path, command: &str) -> CommandBuilder {
    let mut cmd = CommandBuilder::new(env!("CARGO_BIN_EXE_gico"));
    cmd.args(["--no-cache", "do the thing"]);
    settings(&mut cmd, dir, command);
    cmd
}

fn settings(cmd: &mut CommandBuilder, dir: &Path, command: &str) {
    for (name, value) in support::home_settings(dir) {
        cmd.env(name, value);
    }
    cmd.env("GICO_MOCK_COMMAND", command);
    cmd.env("NO_COLOR", "1");
    cmd.cwd(dir);
}

fn expect(session: &PtySession, text: &str) -> String {
    let output = session.read_until(text, LONG);
    assert!(output.contains(text), "wanted {text:?}, got {output:?}");
    output
}

#[test]
fn enter_runs_a_command_and_its_code_comes_back() {
    for shell in support::powershells() {
        let dir = tempfile::tempdir().unwrap();
        let mut cmd = gico(dir.path(), "Write-Output 'ran é 日本'; exit 3");
        cmd.env("GICO_POWERSHELL", &shell);
        let mut session = spawn_pty(cmd);
        expect(&session, "c cancel");
        session.send("\r");
        expect(&session, "ran é 日本");
        // GiCo cannot read the errors, so it asks what went wrong.
        expect(&session, "exited with code 3");
        expect(&session, "say what went wrong");
        expect(&session, "c cancel");
        session.send("c");
        assert_eq!(session.wait(), Some(3));
    }
}

#[test]
fn nothing_blocked_runs_and_a_risky_command_needs_the_word_yes() {
    let dir = tempfile::tempdir().unwrap();
    // Blocked for the missing file, and harmless if it ever did run.
    let command = "New-Item ran.txt; Get-Content missing.txt";
    let mut session = spawn_pty(gico(dir.path(), command));
    let shown = expect(&session, "c cancel");
    assert!(shown.contains("blocked:"), "{shown:?}");
    session.send("\ryes\r");
    std::thread::sleep(Duration::from_millis(500));
    session.send("c");
    session.wait();
    assert!(!dir.path().join("ran.txt").exists());
    let mut session = spawn_pty(gico(dir.path(), "iex 'New-Item ran.txt'; $x.Do()"));
    expect(&session, "y type yes to run");
    session.send("\r");
    expect(&session, "type the full word yes");
    assert!(!dir.path().join("ran.txt").exists());
    session.send("c");
    session.wait();
}

/// What the user types instead of the suggestion is checked like it.
#[test]
fn an_edited_command_is_checked_again() {
    let dir = tempfile::tempdir().unwrap();
    let mut session = spawn_pty(gico(dir.path(), "Write-Output"));
    expect(&session, "c cancel");
    session.send("e");
    expect(&session, "Edit ›");
    session.send(" 'edited é'; $x.Do()\r");
    expect(&session, "y type yes to run");
    session.send("e");
    expect(&session, "Edit ›");
    session.send(&"\x7f".repeat("; $x.Do()".len()));
    session.send("\r");
    expect(&session, "run");
    expect(&session, "c cancel");
    session.send("\r");
    expect(&session, "edited é\r\n");
    assert_eq!(session.wait(), Some(0));
}

/// Ctrl+C stops the command, but neither GiCo nor the PowerShell it was called
/// from. Afterwards that PowerShell has its console back as it was.
#[test]
fn ctrl_c_ends_only_the_command() {
    let shells = support::powershells();
    let ways = shells
        .iter()
        .flat_map(|shell| [(shell, false), (shell, true)]);
    for (shell, ignored) in ways {
        // Programs such as Git Bash switch Ctrl+C off for all they start.
        unsafe { SetConsoleCtrlHandler(None, i32::from(ignored)) };
        let dir = tempfile::tempdir().unwrap();
        let mut cmd = CommandBuilder::new(shell);
        cmd.args(["-NoLogo", "-NoProfile", "-NoExit", "-Command"]);
        cmd.arg("function prompt { 'ready> ' }; $env:PATH = $env:GICO_BIN + ';' + $env:PATH");
        cmd.env(
            "GICO_BIN",
            Path::new(env!("CARGO_BIN_EXE_gico")).parent().unwrap(),
        );
        settings(
            &mut cmd,
            dir.path(),
            "cmd /c 'chcp 65001'; Write-Output waiting; Start-Sleep 60",
        );
        let mut session = spawn_pty(cmd);
        unsafe { SetConsoleCtrlHandler(None, 0) };
        expect(&session, "ready> ");
        session.send("\"before $([Console]::OutputEncoding.CodePage).\"\r");
        let before = expect(&session, ".\r\n");
        session.send("gico --no-cache 'do the thing'\r");
        expect(&session, "c cancel");
        session.send("\r");
        expect(&session, "waiting\r\n");
        std::thread::sleep(Duration::from_millis(500));
        let began = Instant::now();
        session.send("\x03");
        expect(&session, "ready> ");
        assert!(began.elapsed() < Duration::from_secs(10));
        session.send("\"code $LASTEXITCODE\"\r");
        expect(&session, "code 130");
        session.send("cmd /c chcp\r");
        // PowerShell colours what is typed, so the answer comes last.
        let page = before.split("before ").last().unwrap();
        let page = page.split('.').next().unwrap();
        expect(&session, &format!(": {page}"));
        session.send("exit\r");
        session.wait();
    }
}
