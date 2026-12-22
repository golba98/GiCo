//! End-to-end PTY tests: run the real gico binary in a pseudo-terminal with a
//! mocked model output (GICO_MOCK_COMMAND) and drive it with real keystrokes.
#![cfg(unix)] // Pseudo-terminals, signals and suspending exist only here.

mod support;

use std::io::Read;
use std::path::Path;
use std::sync::mpsc;
use std::time::{Duration, Instant};

use portable_pty::{CommandBuilder, PtySize};
use support::{spawn_pty, spawn_pty_at_width, PtySession};

fn gico_bin() -> &'static str {
    env!("CARGO_BIN_EXE_gico")
}

fn spawn_gico(dir: &Path, mock_cmd: &str) -> PtySession {
    spawn_gico_with(dir, "do the thing", mock_cmd)
}

fn fixture_dir() -> tempfile::TempDir {
    let tmp = tempfile::tempdir().unwrap();
    std::fs::write(tmp.path().join("main.cpp"), "int main(){}\n").unwrap();
    tmp
}

#[test]
fn pty_enter_executes_valid_command_and_propagates_exit_code() {
    let dir = fixture_dir();
    let mut s = spawn_gico(dir.path(), "echo PTY_RAN_MARKER; exit 3");
    let out = s.read_until("↵ run", Duration::from_secs(15));
    assert!(out.contains("gico ›"), "output: {out:?}");
    assert!(
        out.contains("echo PTY_RAN_MARKER; exit 3"),
        "output: {out:?}"
    );
    s.send("\r"); // Enter
    let out2 = s.read_until("PTY_RAN_MARKER", Duration::from_secs(15));
    assert!(
        out2.contains("PTY_RAN_MARKER"),
        "command output missing: {out2:?}"
    );
    // Non-zero exit: gico returns to the prompt for a repair round; cancelling
    // then propagates the command's real exit code.
    let out3 = s.read_until("exited with code 3", Duration::from_secs(15));
    assert!(
        out3.contains("exited with code 3"),
        "repair note missing: {out3:?}"
    );
    let out4 = s.read_until("c cancel", Duration::from_secs(15));
    assert!(
        out4.contains("r refine"),
        "repair controls missing: {out4:?}"
    );
    s.send("c");
    let code = s.wait();
    assert_eq!(code, Some(3), "exit code must propagate");
}

#[test]
fn pty_c_cancels_without_executing() {
    let dir = fixture_dir();
    let mut s = spawn_gico(dir.path(), "echo SHOULD_NOT_RUN");
    let out = s.read_until("c cancel", Duration::from_secs(15));
    assert!(out.contains("gico ›"));
    s.send("c");
    let code = s.wait();
    assert_eq!(code, Some(0));
    // the mocked command must never have run
    let late = s.read_for(Duration::from_secs(1));
    assert!(
        !late.contains("SHOULD_NOT_RUN"),
        "command ran after cancel: {late:?}"
    );
}

#[test]
fn pty_escape_cancels() {
    let dir = fixture_dir();
    let mut s = spawn_gico(dir.path(), "echo NOPE_ESC");
    s.read_until("c cancel", Duration::from_secs(15));
    s.send("\x1b"); // Escape
    assert_eq!(s.wait(), Some(0));
}

#[test]
fn pty_enter_cannot_execute_blocked_command() {
    let dir = fixture_dir();
    // references a path that does not exist -> verifier blocks
    let mut s = spawn_gico(dir.path(), "cat /definitely/not/here.txt");
    let out = s.read_until("blocked:", Duration::from_secs(15));
    assert!(out.contains("blocked:"), "output: {out:?}");
    assert!(
        !out.contains("↵ run"),
        "blocked suggestion must not offer run: {out:?}"
    );
    // Press Enter multiple times: must never execute.
    s.send("\r");
    std::thread::sleep(Duration::from_millis(500));
    s.send("\r");
    let out2 = s.read_until("blocked", Duration::from_secs(5));
    assert!(
        !out2.contains("No such file") || out2.contains("blocked"),
        "cat must not have run: {out2:?}"
    );
    // Cancel cleanly.
    s.send("c");
    assert_eq!(s.wait(), Some(0));
}

#[test]
fn pty_confirm_runs_only_after_the_typed_word_yes() {
    let dir = fixture_dir();
    let ran = dir.path().join("ran.txt");
    // GiCo does not read heredocs, so it cannot check this command.
    let mut s = spawn_gico(dir.path(), "touch ran.txt; cat <<EOF");
    let wait = Duration::from_secs(15);
    let out = s.read_until("y type yes to run", wait);
    assert!(out.contains("confirm: "), "output: {out:?}");
    assert!(!out.contains("↵ run"), "Enter must not be offered: {out:?}");
    for attempt in ["\r", "y\r", "yes no\r", "yYES\r", "y\x1b"] {
        s.send(attempt);
        let out = s.read_until("type the full word yes", wait);
        assert!(out.contains("Not run."), "{attempt:?}: {out:?}");
        s.read_until("c cancel", wait);
        assert!(!ran.exists(), "{attempt:?} ran the command");
    }
    s.send("yes\r");
    assert_eq!(s.wait(), Some(0));
    assert!(ran.exists());
}

#[test]
fn pty_r_refine_and_e_edit_prompts_appear() {
    let dir = fixture_dir();
    let mut s = spawn_gico(dir.path(), "echo base");
    s.read_until("↵ run", Duration::from_secs(15));
    s.send("r");
    let out = s.read_until("Refine ›", Duration::from_secs(5));
    assert!(out.contains("Refine ›"), "out: {out:?}");
    s.send("make it louder\r");
    // mock returns the same command; suggestion reappears
    let out2 = s.read_until("↵ run", Duration::from_secs(15));
    assert!(out2.contains("gico ›"), "out2: {out2:?}");
    s.send("e");
    let out3 = s.read_until("Edit › echo base", Duration::from_secs(5));
    assert!(
        out3.contains("Edit › echo base"),
        "edit line must be prefilled: {out3:?}"
    );
    // abort edit with Escape, then cancel
    s.send("\x1b");
    std::thread::sleep(Duration::from_millis(300));
    s.send("c");
    assert_eq!(s.wait(), Some(0));
}

#[test]
fn pty_empty_project_is_informational_no_controls() {
    let tmp = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(tmp.path().join("build/src")).unwrap();
    std::fs::create_dir_all(tmp.path().join("build/tests")).unwrap();
    // request mentions compile -> short-circuit before model call
    let pair = portable_pty::native_pty_system()
        .openpty(PtySize {
            rows: 24,
            cols: 100,
            pixel_width: 0,
            pixel_height: 0,
        })
        .unwrap();
    let mut cmd = CommandBuilder::new(gico_bin());
    cmd.arg("--no-cache");
    cmd.arg("Compile and run the C++ project in this directory");
    cmd.env("NO_COLOR", "1");
    cmd.env("GICO_MOCK_COMMAND", "cd ."); // must NOT be used
    cmd.cwd(tmp.path());
    let child = pair.slave.spawn_command(cmd).unwrap();
    drop(pair.slave);
    let mut reader = pair.master.try_clone_reader().unwrap();
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        let mut buf = [0u8; 4096];
        loop {
            match reader.read(&mut buf) {
                Ok(0) | Err(_) => break,
                Ok(n) => {
                    for b in &buf[..n] {
                        if tx.send(*b).is_err() {
                            return;
                        }
                    }
                }
            }
        }
    });
    let deadline = Instant::now() + Duration::from_secs(10);
    let mut bytes = Vec::new();
    while Instant::now() < deadline {
        if let Ok(b) = rx.recv_timeout(Duration::from_millis(100)) {
            bytes.push(b);
            if String::from_utf8_lossy(&bytes).contains("build/") {
                break;
            }
        }
    }
    let out = String::from_utf8_lossy(&bytes).into_owned();
    assert!(
        out.contains("No buildable C++ project found"),
        "out: {out:?}"
    );
    assert!(out.contains("build/"), "out: {out:?}");
    assert!(
        !out.contains("↵ run"),
        "informational response must not show controls: {out:?}"
    );
    // process should exit on its own
    let deadline = Instant::now() + Duration::from_secs(5);
    let mut code = None;
    let mut child = child;
    loop {
        if let Ok(Some(st)) = child.try_wait() {
            code = Some(st.exit_code() as i32);
            break;
        }
        if Instant::now() > deadline {
            let _ = child.kill();
            break;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    assert_eq!(code, Some(0));
}

#[test]
fn pty_intent_mismatch_warns_and_cancel_does_not_run_it() {
    // A shell source has no build detector, so the mock reaches intent
    // validation regardless of the compilers installed on the host.
    let tmp = tempfile::tempdir().unwrap();
    std::fs::write(tmp.path().join("main.sh"), "echo hello\n").unwrap();
    let dir = tmp.path().to_path_buf();
    // Mock model insists on an irrelevant command for a build request.
    let mut s = spawn_gico_with(&dir, "compile and run this project", "echo ran > proof.txt");
    let out = s.read_until("c cancel", Duration::from_secs(20));
    assert!(out.contains("warning:"), "out: {out:?}");
    assert!(out.contains("does not address the request"), "out: {out:?}");
    assert!(!out.contains("blocked:"), "out: {out:?}");
    s.send("c");
    assert_eq!(s.wait(), Some(0));
    assert!(!tmp.path().join("proof.txt").exists());
}

fn spawn_gico_with(dir: &Path, request: &str, mock_cmd: &str) -> PtySession {
    let mut cmd = CommandBuilder::new(gico_bin());
    cmd.arg("--no-cache");
    cmd.arg(request);
    cmd.env("GICO_MOCK_COMMAND", mock_cmd);
    cmd.env("NO_COLOR", "1");
    cmd.env_remove("GICO_MODEL");
    cmd.cwd(dir);
    cmd.env("SHELL", "/bin/sh");
    spawn_pty(cmd)
}

#[test]
fn pty_foreground_command_can_read_stdin() {
    let dir = fixture_dir();
    let mut session = spawn_gico(dir.path(), "echo READY; read value; echo received:$value");
    assert!(session
        .read_until("↵ run", Duration::from_secs(5))
        .contains("↵ run"));
    session.send("\r");
    assert!(session
        .read_until("READY", Duration::from_secs(5))
        .contains("READY"));
    session.send("hello\r");
    assert!(session
        .read_until("received:hello", Duration::from_secs(5))
        .contains("received:hello"));
    assert_eq!(session.wait(), Some(0));
}

#[test]
fn pty_interrupt_reaches_the_approved_foreground_group() {
    let dir = fixture_dir();
    // READY comes from the program itself: a shell that is just starting its
    // next program would only act on Ctrl+C after that program ends.
    std::fs::write(
        dir.path().join("wait.py"),
        "import time\nprint('READY', flush=True)\ntime.sleep(30)\n",
    )
    .unwrap();
    let mut session = spawn_gico(dir.path(), "python3 wait.py");
    assert!(session
        .read_until("↵ run", Duration::from_secs(5))
        .contains("↵ run"));
    session.send("\r");
    assert!(session
        .read_until("READY", Duration::from_secs(5))
        .contains("READY"));
    session.send("\x03");
    assert_eq!(session.wait(), Some(130));
}

#[test]
fn pty_approval_rechecks_a_removed_path() {
    let dir = fixture_dir();
    let path = dir.path().join("sample.txt");
    std::fs::write(&path, "FILE_BODY").unwrap();
    let mut session = spawn_gico(dir.path(), "cat sample.txt");
    assert!(session
        .read_until("↵ run", Duration::from_secs(5))
        .contains("↵ run"));
    std::fs::remove_file(path).unwrap();
    session.send("\r");
    let output = session.read_until("does not exist", Duration::from_secs(5));
    assert!(output.contains("does not exist"), "{output}");
    session.send("c");
    assert_eq!(session.wait(), Some(0));
}

#[test]
fn pty_zsh_hook_applies_a_literal_directory_in_the_calling_shell() {
    let Ok(zsh) = std::process::Command::new("zsh").arg("--version").output() else {
        return;
    };
    assert!(zsh.status.success());
    let home = tempfile::tempdir().unwrap();
    // On macOS the temporary folder is reached through a symlink.
    let root = home.path().canonicalize().unwrap();
    let start = root.join("start");
    let target = root.join("Development/9-Rust 'work';$data");
    std::fs::create_dir(&start).unwrap();
    std::fs::create_dir_all(target.join("project")).unwrap();
    std::fs::write(target.join("project/Cargo.toml"), "[workspace]").unwrap();
    let prefix = Path::new(gico_bin()).parent().unwrap();
    let path = std::env::var_os("PATH").unwrap_or_default();
    let path = std::env::join_paths(
        std::iter::once(prefix.to_owned()).chain(std::env::split_paths(&path)),
    )
    .unwrap();
    let mut cmd = CommandBuilder::new("zsh");
    cmd.args([
        "-f",
        "-c",
        r#"eval "$(command gico init-zsh)"
gico --no-cache "change to my Rust development directory"
rc=$?
printf 'shell-status=%s cwd=%s\n' "$rc" "$PWD"
exit "$rc""#,
    ]);
    cmd.env("HOME", home.path());
    cmd.env("TMPDIR", &start);
    cmd.env("PATH", path);
    cmd.env("NO_COLOR", "1");
    cmd.cwd(&start);
    let mut session = spawn_pty(cmd);
    let output = session.read_until("↵ run", Duration::from_secs(5));
    assert!(output.contains("9-Rust"), "{output}");
    session.send("\r");
    let expected = format!("shell-status=0 cwd={}", target.display());
    let output = session.read_until(&expected, Duration::from_secs(5));
    assert!(output.contains(&expected), "{output}");
    assert_eq!(session.wait(), Some(0));
    assert_eq!(std::fs::read_dir(start).unwrap().count(), 0);
}

#[test]
fn pty_timeout_exits_with_124() {
    let dir = fixture_dir();
    let mut cmd = CommandBuilder::new(gico_bin());
    cmd.args(["--no-cache", "--exec-timeout", "1", "do the thing"]);
    cmd.env("GICO_MOCK_COMMAND", "sleep 30");
    cmd.env("NO_COLOR", "1");
    cmd.env("SHELL", "/bin/sh");
    cmd.cwd(dir.path());
    let mut session = spawn_pty(cmd);
    assert!(session
        .read_until("↵ run", Duration::from_secs(5))
        .contains("↵ run"));
    session.send("\r");
    assert!(session
        .read_until("exit 124", Duration::from_secs(5))
        .contains("exit 124"));
    assert_eq!(session.wait(), Some(124));
}

#[test]
fn pty_ctrl_c_cancels_an_in_flight_model_request() {
    let listener = std::net::TcpListener::bind(("127.0.0.1", 0)).unwrap();
    let endpoint = format!("http://{}", listener.local_addr().unwrap());
    let (sent, received) = mpsc::channel();
    let backend = std::thread::spawn(move || {
        let (mut stream, _) = listener.accept().unwrap();
        stream
            .set_read_timeout(Some(Duration::from_secs(5)))
            .unwrap();
        let mut chunk = [0; 4096];
        let count = stream.read(&mut chunk).unwrap();
        assert!(String::from_utf8_lossy(&chunk[..count]).contains("POST /api/chat"));
        sent.send(()).unwrap();
        loop {
            match stream.read(&mut chunk) {
                Ok(0) => break,
                Ok(_) => {}
                Err(error) if error.kind() == std::io::ErrorKind::ConnectionReset => break,
                Err(error) => panic!("HTTP connection remained open: {error}"),
            }
        }
    });
    let dir = fixture_dir();
    let mut cmd = CommandBuilder::new(gico_bin());
    cmd.args([
        "--no-cache",
        "--endpoint",
        &endpoint,
        "--model",
        "fixture",
        "do the thing",
    ]);
    cmd.env_remove("GICO_MOCK_COMMAND");
    cmd.env("NO_COLOR", "1");
    cmd.cwd(dir.path());
    let mut session = spawn_pty(cmd);
    received.recv_timeout(Duration::from_secs(5)).unwrap();
    session.send("\x03");
    assert_eq!(session.wait(), Some(130));
    backend.join().unwrap();
}

#[test]
fn pty_large_utf8_output_survives_capture_truncation() {
    let dir = fixture_dir();
    std::fs::write(
        dir.path().join("emit.py"),
        "import sys\nsys.stderr.write('ø🙃' * 920 + '\\nOUTPUT_END\\n')",
    )
    .unwrap();
    let mut session = spawn_gico(dir.path(), "python3 emit.py");
    assert!(session
        .read_until("↵ run", Duration::from_secs(5))
        .contains("↵ run"));
    session.send("\r");
    let output = session.read_until("OUTPUT_END", Duration::from_secs(5));
    assert!(output.contains("ø🙃") && output.contains("OUTPUT_END"));
    assert_eq!(session.wait(), Some(0));
}

fn cmake_ui_fixture(dir: &Path) {
    fn write(dir: &Path, path: &str, content: &str) {
        let path = dir.join(path);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, content).unwrap();
    }
    write(
        dir,
        "CMakeLists.txt",
        "project(app)\nadd_subdirectory(src/gui)\n",
    );
    write(dir, "src/gui/CMakeLists.txt", "add_executable(it-pixel-gui main.cpp)\ntarget_link_libraries(it-pixel-gui PRIVATE Qt6::Widgets)\n");
    write(dir, "src/gui/main.cpp", "int main() {}");
    for name in ["build", "build-debug"] {
        write(
            dir,
            &format!("{name}/CMakeCache.txt"),
            "CMAKE_HOME_DIRECTORY:INTERNAL=/old/pixel/project\n",
        );
    }
    write(
        dir,
        "build-gico-test/CMakeCache.txt",
        &format!("CMAKE_HOME_DIRECTORY:INTERNAL={}\n", dir.display()),
    );
    let executable = "build-gico-test/src/gui/it-pixel-gui";
    write(dir, executable, "#!/bin/sh\nexit 0\n");
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(dir.join(executable), std::fs::Permissions::from_mode(0o755)).unwrap();
}

#[test]
fn pty_gui_diagnostics_start_at_the_left_in_default_and_verbose_modes() {
    let fixture = tempfile::tempdir().unwrap();
    cmake_ui_fixture(fixture.path());
    for (flag, color) in [
        (None, false),
        (Some("--verbose"), true),
        (Some("--debug"), false),
    ] {
        let mut cmd = CommandBuilder::new(gico_bin());
        cmd.arg("--no-cache");
        if let Some(flag) = flag {
            cmd.arg(flag);
        }
        cmd.arg("find the graphical application built by this project and launch it");
        if color {
            cmd.env_remove("NO_COLOR");
        } else {
            cmd.env("NO_COLOR", "");
        }
        cmd.cwd(fixture.path());
        let mut session = spawn_pty_at_width(cmd, 80);
        let output = session.read_until("c cancel", Duration::from_secs(5));
        assert!(!output.replace("\r\n", "").contains('\n'), "{output:?}");
        assert_eq!(output.contains("\x1b[36m"), color, "{output:?}");
        if !color {
            assert!(!output.contains('\x1b'), "{output:?}");
        }
        let output = gico::ui::strip_ansi(&output);
        assert!(output.contains("\r  gico › ./build-gico-test/src/gui/it-pixel-gui\r\n         • Skipped stale builds: build/, build-debug/\r\n         • GUI application · Display server required\r\n\r\n         ↵ run · r refine · e edit · c cancel"), "{output:?}");
        assert_eq!(
            output.contains("cache was configured for '/old/pixel/project'"),
            flag.is_some()
        );
        session.send("c");
        assert_eq!(session.wait(), Some(0));
    }
}

fn editor_frame(rendered: &str) -> (&str, usize) {
    let last = rendered.rsplit("\x1b[2K").next().unwrap();
    let (line, position) = last.rsplit_once("\x1b[").unwrap();
    let column = position.strip_suffix('G').unwrap().parse().unwrap();
    (line, column)
}

#[test]
fn pty_unicode_edit_uses_one_visible_row_and_moves_by_columns() {
    let dir = fixture_dir();
    let command = "echo 'a long path with spaces and 文e\u{301}🙂'";
    let mut cmd = CommandBuilder::new(gico_bin());
    cmd.args(["--no-cache", "do the thing"]);
    cmd.env("GICO_MOCK_COMMAND", command);
    cmd.env("NO_COLOR", "1");
    cmd.cwd(dir.path());
    let mut session = spawn_pty_at_width(cmd, 26);
    let preview = session.read_until("c cancel", Duration::from_secs(5));
    assert!(preview
        .lines()
        .all(|line| gico::ui::display_width(line.trim_matches('\r')) <= 26));
    session.send("e");
    let frame = session.read_for(Duration::from_millis(350));
    let frame = frame.trim_start_matches("\r\n");
    assert!(!frame.contains('\n'), "{frame:?}");
    let (line, end) = editor_frame(frame);
    assert!(line.starts_with("Edit › …"), "{frame:?}");
    assert!(line.ends_with("文e\u{301}🙂'"), "{frame:?}");
    let width = gico::ui::display_width(line);
    assert!(width < 26);
    assert_eq!(end, width + 1);

    session.send("\x1b[D\x1b[D");
    let frame = session.read_for(Duration::from_millis(350));
    let (_, before_emoji) = editor_frame(&frame);
    assert_eq!(before_emoji, end - 3, "{frame:?}");

    session.send("\x1b[D");
    let frame = session.read_for(Duration::from_millis(350));
    let (_, before_accent) = editor_frame(&frame);
    assert_eq!(before_accent, before_emoji - 1, "{frame:?}");

    session.send("\x1b[H");
    let frame = session.read_for(Duration::from_millis(350));
    let (line, home) = editor_frame(&frame);
    assert!(
        line.starts_with("Edit › echo ") && line.ends_with('…'),
        "{frame:?}"
    );
    assert_eq!(home, gico::ui::display_width("Edit › ") + 1);
    session.send("Z\r");
    let edited = session.read_until("c cancel", Duration::from_secs(5));
    assert!(edited.contains("Zecho"), "{edited:?}");
    session.send("c");
    assert_eq!(session.wait(), Some(0));
}

#[test]
fn pty_restores_terminal_modes_after_cancel_and_before_execution() {
    let dir = fixture_dir();
    for (answer, ran) in [("c", false), ("\x1b", false), ("\r", true)] {
        let mut cmd = CommandBuilder::new("/bin/sh");
        cmd.args([
            "-c",
            "before=$(stty -g) || exit 1; export BEFORE=\"$before\"; \"$@\"; rc=$?; test \"$before\" = \"$(stty -g)\" || exit 2; printf 'TTY_RESTORED\\n'; exit \"$rc\"",
            "fixture", gico_bin(), "--no-cache", "do the thing",
        ]);
        cmd.env("SHELL", "/bin/sh");
        cmd.env("NO_COLOR", "1");
        cmd.env(
            "GICO_MOCK_COMMAND",
            "test \"$BEFORE\" = $(stty -g) && echo TTY_COOKED",
        );
        cmd.cwd(dir.path());
        let mut session = spawn_pty(cmd);
        let preview = session.read_until("c cancel", Duration::from_secs(5));
        assert!(preview.contains("↵ run"), "{preview:?}");
        session.send(answer);
        let output = session.read_until("TTY_RESTORED", Duration::from_secs(5));
        assert!(output.contains("TTY_RESTORED"), "{output:?}");
        assert_eq!(output.contains("\r\nTTY_COOKED\r\n"), ran, "{output:?}");
        assert_eq!(session.wait(), Some(0));
    }
}

#[test]
fn pty_rejects_a_program_replaced_in_place_after_preview() {
    use std::os::unix::fs::PermissionsExt;
    let tmp = fixture_dir();
    let path = tmp.path().join("tool");
    std::fs::write(&path, "#!/bin/sh\necho original\n").unwrap();
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
    let mut s = spawn_gico(tmp.path(), "./tool");
    assert!(s
        .read_until("↵ run", Duration::from_secs(5))
        .contains("↵ run"));
    std::fs::write(&path, "#!/bin/sh\ntouch surprise\n").unwrap();
    s.send("\r");
    assert!(s
        .read_until("input path changed", Duration::from_secs(5))
        .contains("input path changed"));
    s.send("c");
    assert_eq!(s.wait(), Some(0));
    assert!(!tmp.path().join("surprise").exists());
}

#[test]
fn unchanged_failure_cannot_be_executed_with_another_enter() {
    let dir = fixture_dir();
    let mut session = spawn_gico(dir.path(), "echo repeated >> attempts; exit 7");
    assert!(session
        .read_until("↵ run", Duration::from_secs(5))
        .contains("↵ run"));
    session.send("\r");
    assert!(session
        .read_until("previous run failed", Duration::from_secs(5))
        .contains("previous run failed"));
    session.send("\r");
    assert!(session
        .read_until("Enter cannot run", Duration::from_secs(5))
        .contains("Enter cannot run"));
    session.send("c");
    assert_eq!(session.wait(), Some(7));
    assert_eq!(
        std::fs::read_to_string(dir.path().join("attempts")).unwrap(),
        "repeated\n"
    );
}

#[test]
fn server_reports_a_listener_while_the_approved_child_is_alive() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(
        dir.path().join("package.json"),
        r#"{"name":"relay","scripts":{"start":"node server.js"}}"#,
    )
    .unwrap();
    std::fs::write(
        dir.path().join("server.js"),
        "require('http').createServer((req,res)=>res.end('ok')).listen(0,'127.0.0.1');",
    )
    .unwrap();
    if std::process::Command::new("node")
        .arg("--version")
        .output()
        .is_err()
        || std::process::Command::new("npm")
            .arg("--version")
            .output()
            .is_err()
    {
        return;
    }
    let mut command = CommandBuilder::new(gico_bin());
    command.args(["--no-cache", "start the server here"]);
    command.env("NO_COLOR", "1");
    command.env_remove("GICO_MOCK_COMMAND");
    command.cwd(dir.path());
    let mut session = spawn_pty(command);
    assert!(session
        .read_until("↵ run", Duration::from_secs(6))
        .contains("↵ run"));
    session.send("\r");
    assert!(session
        .read_until("Listening on local port", Duration::from_secs(8))
        .contains("Listening on local port"));
    session.send("\x03");
    assert_eq!(session.wait(), Some(130));
}

// --- running commands: a real terminal, job control and stopping -------------

fn approve(dir: &Path, options: &[&str], command: &str) -> PtySession {
    let path = std::env::var("PATH").unwrap();
    approve_with_path(dir, options, command, &path)
}

fn approve_with_path(dir: &Path, options: &[&str], command: &str, path: &str) -> PtySession {
    let mut cmd = CommandBuilder::new(gico_bin());
    cmd.env("PATH", path);
    cmd.arg("--no-cache");
    cmd.args(options);
    cmd.arg("do the thing");
    cmd.env("GICO_MOCK_COMMAND", command);
    cmd.env("NO_COLOR", "1");
    cmd.env("SHELL", "/bin/sh");
    cmd.cwd(dir);
    let mut session = spawn_pty(cmd);
    let preview = session.read_until("c cancel", Duration::from_secs(5));
    if preview.contains("y type yes to run") {
        session.send("y");
        session.read_until("type yes to run ›", Duration::from_secs(5));
        session.send("yes\r");
    } else {
        assert!(preview.contains("↵ run"), "{preview:?}");
        session.send("\r");
    }
    session
}

#[test]
fn pty_approved_commands_get_a_real_terminal() {
    let dir = fixture_dir();
    let mut session = approve(
        dir.path(),
        &[],
        "test -t 0 && test -t 1 && test -t 2 && stty size <&1 && stty size <&2 && echo ALL_TERMINALS",
    );
    let output = session.read_until("ALL_TERMINALS", Duration::from_secs(5));
    assert_eq!(output.matches("24 100").count(), 2, "{output:?}");
    assert_eq!(session.wait(), Some(0));
}

#[test]
fn pty_error_output_is_shown_unchanged_and_kept_for_the_next_step() {
    let dir = fixture_dir();
    let mut session = approve(
        dir.path(),
        &[],
        "printf 'one\\ntwo\\n' >&2; printf '\\033[31mred\\033[0m\\n' >&2; exit 7",
    );
    let output = session.read_until("previous run failed", Duration::from_secs(5));
    assert!(
        output.contains("one\r\ntwo\r\n\x1b[31mred\x1b[0m\r\n"),
        "{output:?}"
    );
    session.send("c");
    assert_eq!(session.wait(), Some(7));
}

#[test]
fn pty_resizing_the_window_reaches_the_command() {
    let dir = fixture_dir();
    std::fs::write(
        dir.path().join("size.py"),
        r#"import os, signal, time
signals = 0
def resized(*_):
    global signals
    signals += 1
signal.signal(signal.SIGWINCH, resized)
size = lambda: "size %dx%d %dx%d" % (*os.get_terminal_size(1), *os.get_terminal_size(2))
print(size(), flush=True)
end = time.time() + 10
while (size() != "size 72x31 72x31" or not signals) and time.time() < end:
    time.sleep(0.02)
print(size(), "signalled" if signals else "not signalled", flush=True)
"#,
    )
    .unwrap();
    let mut session = approve(dir.path(), &[], "python3 size.py");
    let first = session.read_until("size 100x24 100x24", Duration::from_secs(5));
    assert!(first.contains("size 100x24 100x24"), "{first:?}");
    session
        .master
        .resize(PtySize {
            rows: 31,
            cols: 72,
            pixel_width: 0,
            pixel_height: 0,
        })
        .unwrap();
    let resized = session.read_until(" signalled", Duration::from_secs(5));
    assert!(
        resized.contains("size 72x31 72x31 signalled"),
        "{resized:?}"
    );
    assert_eq!(session.wait(), Some(0));
}

/// GiCo as a job of an interactive shell, the way people use it.
fn spawn_job(dir: &Path, options: &str, command: &str) -> PtySession {
    let mut cmd = CommandBuilder::new("bash");
    cmd.args(["--norc", "--noprofile", "-i"]);
    cmd.env("PS1", "PROMPT> ");
    cmd.env("GICO_MOCK_COMMAND", command);
    cmd.env("NO_COLOR", "1");
    cmd.env("SHELL", "/bin/sh");
    cmd.env("HISTFILE", "/dev/null");
    cmd.cwd(dir);
    let mut session = spawn_pty(cmd);
    session.read_until("PROMPT> ", Duration::from_secs(5));
    session.send(&format!(
        "{} --no-cache {options} do the thing\r",
        gico_bin()
    ));
    let preview = session.read_until("c cancel", Duration::from_secs(5));
    assert!(preview.contains("↵ run"), "{preview:?}");
    session.send("\r");
    session
}

#[test]
fn pty_ctrl_z_suspends_the_job_and_fg_resumes_it() {
    let dir = fixture_dir();
    let long = Duration::from_secs(5);
    let mut session = spawn_job(
        dir.path(),
        "",
        "stty -echo; echo READY; read line; stty echo; echo received:$line; exit 3",
    );
    let expect = |session: &PtySession, text: &str| {
        let output = session.read_until(text, long);
        assert!(output.contains(text), "wanted {text:?}, got {output:?}");
    };
    expect(&session, "READY");
    for _ in 0..2 {
        session.send("\x1a");
        expect(&session, "Stopped");
        expect(&session, "PROMPT> ");
        // The shell has its own terminal back: it echoes and answers.
        session.send("echo shell-$((40 + 2)); stty -a | grep -o ' echo '\r");
        expect(&session, "shell-42");
        expect(&session, " echo ");
        expect(&session, "PROMPT> ");
        session.send("fg\r");
        expect(&session, "do the thing");
        std::thread::sleep(Duration::from_millis(300));
    }
    // The command gets its own modes back: this is not echoed.
    session.send("hello\r");
    let output = session.read_until("received:hello", long);
    assert!(output.contains("received:hello"), "{output:?}");
    assert_eq!(output.matches("hello").count(), 1, "{output:?}");
    session.read_until("c cancel", long);
    session.send("c");
    expect(&session, "PROMPT> ");
    session.send("echo status-$?\r");
    expect(&session, "status-3");
    session.send("exit 0\r");
    assert_eq!(session.wait(), Some(0));
}

#[test]
fn pty_a_job_in_the_background_stops_when_it_needs_the_terminal() {
    let dir = fixture_dir();
    let long = Duration::from_secs(5);
    let mut session = spawn_job(dir.path(), "", "echo READY; read line; echo received:$line");
    let expect = |session: &PtySession, text: &str| {
        let output = session.read_until(text, long);
        assert!(output.contains(text), "wanted {text:?}, got {output:?}");
    };
    expect(&session, "READY");
    session.send("\x1a");
    expect(&session, "Stopped");
    session.send("bg\r");
    std::thread::sleep(Duration::from_millis(500));
    session.send("jobs\r");
    expect(&session, "Stopped");
    session.send("fg\r");
    std::thread::sleep(Duration::from_millis(300));
    session.send("again\r");
    expect(&session, "received:again");
    session.send("exit 0\r");
    assert_eq!(session.wait(), Some(0));
}

#[test]
fn pty_ctrl_z_without_a_shell_to_return_to_does_not_freeze() {
    let dir = fixture_dir();
    let mut session = approve(
        dir.path(),
        &[],
        "echo READY; read line; echo received:$line",
    );
    session.read_until("READY", Duration::from_secs(5));
    session.send("\x1a");
    std::thread::sleep(Duration::from_millis(500));
    session.send("hello\r");
    let output = session.read_until("received:hello", Duration::from_secs(5));
    assert!(output.contains("received:hello"), "{output:?}");
    assert_eq!(session.wait(), Some(0));
}

#[test]
fn pty_a_timeout_lets_the_command_clean_up_first() {
    let dir = fixture_dir();
    let mut session = approve(
        dir.path(),
        &["--exec-timeout", "1"],
        "trap 'echo CLEANED_UP; exit 0' TERM; while :; do sleep 0.1; done",
    );
    let output = session.read_until("exit 124", Duration::from_secs(5));
    assert!(output.contains("CLEANED_UP"), "{output:?}");
    assert_eq!(session.wait(), Some(124));
}

#[test]
fn pty_a_command_that_ignores_the_timeout_is_killed_with_all_its_children() {
    let dir = fixture_dir();
    let started = Instant::now();
    let mut session = approve(
        dir.path(),
        &["--exec-timeout", "1"],
        "trap '' TERM; stty -echo; (while :; do echo x >> alive; sleep 0.1; done) & wait; sleep 30",
    );
    let output = session.read_until("exit 124", Duration::from_secs(12));
    assert!(output.contains("exit 124"), "{output:?}");
    // One second of running, then five seconds to finish by itself.
    let elapsed = started.elapsed();
    assert!(
        elapsed >= Duration::from_secs(6) && elapsed < Duration::from_secs(10),
        "{elapsed:?}"
    );
    assert_eq!(session.wait(), Some(124));
    let size = || std::fs::metadata(dir.path().join("alive")).unwrap().len();
    let before = size();
    std::thread::sleep(Duration::from_millis(400));
    assert_eq!(size(), before, "a child process is still running");
}

#[test]
fn pty_a_killed_command_leaves_the_terminal_usable() {
    let dir = fixture_dir();
    let mut cmd = CommandBuilder::new("/bin/sh");
    cmd.args([
        "-c",
        "before=$(stty -g); \"$@\"; test \"$before\" = \"$(stty -g)\" && echo TTY_RESTORED",
        "fixture",
        gico_bin(),
        "--no-cache",
        "--exec-timeout",
        "1",
        "do the thing",
    ]);
    cmd.env("GICO_MOCK_COMMAND", "stty raw -echo; echo READY; sleep 30");
    cmd.env("NO_COLOR", "1");
    cmd.env("SHELL", "/bin/sh");
    cmd.cwd(dir.path());
    let mut session = spawn_pty(cmd);
    session.read_until("c cancel", Duration::from_secs(5));
    session.send("\r");
    let output = session.read_until("TTY_RESTORED", Duration::from_secs(5));
    assert!(output.contains("TTY_RESTORED"), "{output:?}");
    assert_eq!(session.wait(), Some(0));
}

#[test]
fn approved_commands_have_no_time_limit_by_default() {
    let help = std::process::Command::new(gico_bin())
        .arg("--help")
        .output()
        .unwrap();
    let help = String::from_utf8(help.stdout).unwrap();
    let option = help.split("--exec-timeout").nth(1).unwrap();
    let option = option.split("\n  -").next().unwrap();
    assert!(option.contains("no limit"), "{option}");
    assert!(!option.contains("3600"), "{option}");
}

#[test]
fn pty_time_spent_suspended_does_not_count_towards_the_limit() {
    let dir = fixture_dir();
    let long = Duration::from_secs(5);
    let mut session = spawn_job(
        dir.path(),
        "--exec-timeout 2",
        "echo READY; read line; echo received:$line",
    );
    session.read_until("READY", long);
    session.send("\x1a");
    let output = session.read_until("Stopped", long);
    assert!(output.contains("Stopped"), "{output:?}");
    std::thread::sleep(Duration::from_millis(2500));
    session.send("fg\r");
    session.read_until("do the thing", long);
    std::thread::sleep(Duration::from_millis(300));
    session.send("hello\r");
    let output = session.read_until("received:hello", long);
    assert!(output.contains("received:hello"), "{output:?}");
    session.send("exit 0\r");
    assert_eq!(session.wait(), Some(0));
}

#[test]
fn pty_a_second_interrupt_kills_a_command_that_does_not_stop() {
    let dir = fixture_dir();
    let mut session = approve(
        dir.path(),
        &[],
        "trap '' TERM INT; echo READY; while :; do sleep 0.1; done",
    );
    session.read_until("READY", Duration::from_secs(5));
    let gico = session.child.process_id().unwrap() as libc::pid_t;
    let interrupt = || assert_eq!(unsafe { libc::kill(gico, libc::SIGINT) }, 0);
    interrupt();
    std::thread::sleep(Duration::from_millis(700));
    assert!(session.child.try_wait().unwrap().is_none());
    let started = Instant::now();
    interrupt();
    assert_eq!(session.wait(), Some(130));
    assert!(started.elapsed() < Duration::from_secs(2));
}

/// Like `less`, and like vim when it reads a pipe: single keys come from the
/// terminal behind stderr and not from stdin.
fn write_pager(dir: &Path) {
    std::fs::write(
        dir.join("pager.py"),
        r#"import os, signal, sys, termios
tty = os.open(os.ttyname(2), os.O_RDWR)
cooked = termios.tcgetattr(tty)
stdin = termios.tcgetattr(0) if os.isatty(0) else None
def raw():
    modes = termios.tcgetattr(tty)
    modes[3] &= ~(termios.ICANON | termios.ECHO)
    termios.tcsetattr(tty, termios.TCSADRAIN, modes)
def suspend(*_):
    termios.tcsetattr(tty, termios.TCSADRAIN, cooked)
    signal.signal(signal.SIGTSTP, signal.SIG_DFL)
    os.kill(os.getpid(), signal.SIGTSTP)
    signal.signal(signal.SIGTSTP, suspend)
    raw()
    print("PAGER_AGAIN", flush=True)
signal.signal(signal.SIGTSTP, suspend)
signal.signal(signal.SIGINT, lambda *_: print("PAGER_SIGINT", flush=True))
raw()
print("PAGER_READY", flush=True)
count = 0
while True:
    key = os.read(tty, 1)
    if key == b"x":
        count += 1
        continue
    print("key=%s." % key.hex(), flush=True)
    if key == b"Z":
        print("pasted=%d." % count, flush=True)
    if key == b"q":
        break
termios.tcsetattr(tty, termios.TCSADRAIN, cooked)
if stdin:  # like man, which puts the terminal back itself
    termios.tcsetattr(0, termios.TCSANOW, stdin)
    print("PAGER_DONE", flush=True)
"#,
    )
    .unwrap();
}

#[test]
fn pty_a_pager_gets_its_keys_and_leaves_a_normal_terminal() {
    let dir = fixture_dir();
    write_pager(dir.path());
    let long = Duration::from_secs(5);
    let mut session = approve(
        dir.path(),
        &[],
        "seq 3 | python3 pager.py; echo NEXT; read line; echo received:$line",
    );
    let expect = |session: &PtySession, text: &str| {
        let output = session.read_until(text, long);
        assert!(output.contains(text), "wanted {text:?}, got {output:?}");
        output
    };
    expect(&session, "PAGER_READY");
    std::thread::sleep(Duration::from_millis(200));
    session.send("G");
    let output = expect(&session, "key=47.");
    assert!(!output.contains('G'), "the key was echoed: {output:?}");
    session.send("\r\x1b[A");
    expect(&session, "key=0a.");
    expect(&session, "key=41.");
    // A long paste arrives complete and in order.
    session.send(&format!("{}Z", "x".repeat(6000)));
    expect(&session, "pasted=6000.");
    session.send("q");
    expect(&session, "NEXT");
    std::thread::sleep(Duration::from_millis(200));
    session.send("typed\r");
    let output = expect(&session, "received:typed");
    assert_eq!(output.matches("typed").count(), 2, "{output:?}");
    session.wait();
}

/// The same, with GiCo's input opened as `/dev/tty`. macOS cannot wait for that
/// file in the usual way.
#[test]
fn pty_a_pager_gets_its_keys_when_the_input_is_dev_tty() {
    let dir = fixture_dir();
    write_pager(dir.path());
    let long = Duration::from_secs(5);
    let mut cmd = CommandBuilder::new("/bin/sh");
    cmd.args(["-c", "exec \"$0\" --no-cache do the thing </dev/tty"]);
    cmd.arg(gico_bin());
    cmd.env("GICO_MOCK_COMMAND", "python3 pager.py");
    cmd.env("NO_COLOR", "1");
    cmd.env("SHELL", "/bin/sh");
    cmd.cwd(dir.path());
    let mut session = spawn_pty(cmd);
    let preview = session.read_until("c cancel", long);
    assert!(preview.contains("↵ run"), "{preview:?}");
    session.send("\r");
    for (keys, answer) in [("", "PAGER_READY"), ("G", "key=47."), ("q", "key=71.")] {
        std::thread::sleep(Duration::from_millis(200));
        session.send(keys);
        let output = session.read_until(answer, long);
        assert!(output.contains(answer), "wanted {answer:?}, got {output:?}");
    }
    assert_eq!(session.wait(), Some(0));
}

/// The rest of a command gets time to clean up after its shell has ended.
#[test]
fn pty_programs_left_after_a_timeout_can_clean_up() {
    let dir = fixture_dir();
    let command = "sh -c 'trap \"sleep 1; echo tidy > done.txt; exit\" TERM; \
         while :; do sleep 0.1; done' & sleep 30";
    let mut session = approve(dir.path(), &["--exec-timeout", "1"], command);
    assert_eq!(session.wait(), Some(124));
    let done = std::fs::read_to_string(dir.path().join("done.txt"));
    assert_eq!(done.unwrap_or_default(), "tidy\n");
}

#[test]
fn pty_a_pager_can_be_suspended_and_resumed() {
    let dir = fixture_dir();
    write_pager(dir.path());
    let long = Duration::from_secs(5);
    let mut session = spawn_job(dir.path(), "", "python3 pager.py");
    let expect = |session: &PtySession, text: &str| {
        let output = session.read_until(text, long);
        assert!(output.contains(text), "wanted {text:?}, got {output:?}");
    };
    expect(&session, "PAGER_READY");
    std::thread::sleep(Duration::from_millis(200));
    session.send("\x1a");
    expect(&session, "Stopped");
    expect(&session, "PROMPT> ");
    session.send("echo shell-$((40 + 2)); stty -a | grep -o ' echo '\r");
    expect(&session, "shell-42");
    expect(&session, " echo ");
    session.send("fg\r");
    expect(&session, "PAGER_AGAIN");
    std::thread::sleep(Duration::from_millis(200));
    session.send("j");
    expect(&session, "key=6a.");
    session.send("\x03");
    expect(&session, "PAGER_SIGINT");
    session.send("q");
    expect(&session, "PAGER_DONE");
    expect(&session, "PROMPT> ");
    session.send("stty -a | grep -o ' echo '; exit 0\r");
    expect(&session, " echo ");
    assert_eq!(session.wait(), Some(0));
}

/// `sudo` gives a program a terminal of its own, except for a stderr that is
/// not the user's terminal. A pager would wait for keys that never come.
#[test]
fn pty_a_pager_through_sudo_shares_the_real_terminal() {
    use std::os::unix::fs::PermissionsExt;
    let dir = fixture_dir();
    std::fs::write(dir.path().join("big.txt"), "text").unwrap();
    let bin = tempfile::tempdir().unwrap();
    let same = "#!/bin/sh\ntest \"$(tty)\" = \"$(tty <&2)\" && echo SAME || echo SEPARATE\n";
    for (name, script) in [
        ("sudo", "#!/bin/sh\nexec \"$@\"\n"),
        ("less", same),
        ("systemctl", same),
    ] {
        let path = bin.path().join(name);
        std::fs::write(&path, script).unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
    }
    let path = format!(
        "{}:{}",
        bin.path().display(),
        std::env::var("PATH").unwrap()
    );
    for (command, expected) in [
        ("sudo less big.txt", "SAME"),
        ("sudo systemctl status cron", "SAME"),
        // The error text of these is still kept for refine.
        ("sudo systemctl restart cron", "SEPARATE"),
        ("less big.txt", "SEPARATE"),
    ] {
        let mut session = approve_with_path(dir.path(), &[], command, &path);
        let output = session.read_until("\n", Duration::from_secs(1))
            + &session.read_until(expected, Duration::from_secs(5));
        assert!(output.contains(expected), "{command}: {output:?}");
        assert_eq!(session.wait(), Some(0), "{command}");
    }
}

#[test]
fn pty_a_command_that_cannot_start_leaves_gico_in_charge() {
    let dir = fixture_dir();
    let mut cmd = CommandBuilder::new(gico_bin());
    cmd.args(["--no-cache", "do the thing"]);
    cmd.env("GICO_MOCK_COMMAND", "echo hello");
    cmd.env("NO_COLOR", "1");
    cmd.env("SHELL", "/nonexistent/shell");
    cmd.cwd(dir.path());
    let mut session = spawn_pty(cmd);
    session.read_until("c cancel", Duration::from_secs(5));
    session.send("\r");
    let output = session.read_until("c cancel", Duration::from_secs(5));
    assert!(output.contains("c cancel"), "{output:?}");
    session.send("c");
    assert_eq!(session.wait(), Some(2));
}

#[test]
fn pty_a_window_that_cannot_be_checked_is_not_reported() {
    let x11 = [("DISPLAY", ":99"), ("XDG_SESSION_TYPE", "x11")];
    let wayland = [("DISPLAY", ":99"), ("WAYLAND_DISPLAY", "wayland-0")];
    for desktop in [&[][..], &wayland, &x11] {
        if desktop == x11 && Path::new("/usr/bin/wmctrl").exists() {
            continue;
        }
        let fixture = tempfile::tempdir().unwrap();
        cmake_ui_fixture(fixture.path());
        std::fs::write(
            fixture.path().join("build-gico-test/src/gui/it-pixel-gui"),
            "#!/bin/sh\necho STARTED\nsleep 0.8\necho FINISHED\n",
        )
        .unwrap();
        let mut cmd = CommandBuilder::new(gico_bin());
        cmd.args([
            "--no-cache",
            "find the graphical application built by this project and launch it",
        ]);
        for name in ["DISPLAY", "WAYLAND_DISPLAY", "XDG_SESSION_TYPE"] {
            cmd.env_remove(name);
        }
        for (name, value) in desktop {
            cmd.env(name, value);
        }
        cmd.env("NO_COLOR", "1");
        cmd.cwd(fixture.path());
        let mut session = spawn_pty(cmd);
        session.read_until("c cancel", Duration::from_secs(5));
        session.send("\r");
        let output = session.read_until("FINISHED", Duration::from_secs(5));
        assert!(output.contains("FINISHED"), "{output:?}");
        let output = session.read_for(Duration::from_millis(400));
        assert!(!output.contains("unverified"), "{desktop:?}: {output:?}");
        assert_eq!(session.wait(), Some(0));
    }
}
