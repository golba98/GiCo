//! What a running command does. There is no `/proc`; `libproc` is part of macOS.

use std::ffi::c_void;
use std::io::Read;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use crate::platform::{Group, ProcessState, Window};

/// What one process is doing, or None if it does not exist.
fn state(pid: libc::pid_t) -> Option<ProcessState> {
    // Also report processes that ended, but whose parent has not asked how.
    const INCLUDE_ENDED: u64 = 1;
    let size = std::mem::size_of::<libc::proc_bsdshortinfo>() as libc::c_int;
    // The full record is refused for processes of other users, such as `sudo`.
    let info = unsafe {
        let mut info: libc::proc_bsdshortinfo = std::mem::zeroed();
        let written = libc::proc_pidinfo(
            pid,
            libc::PROC_PIDT_SHORTBSDINFO,
            INCLUDE_ENDED,
            (&raw mut info).cast::<c_void>(),
            size,
        );
        (written == size).then_some(info)
    }?;
    Some(match info.pbsi_status {
        libc::SSTOP => ProcessState::Suspended,
        libc::SZOMB => ProcessState::Ended,
        _ => ProcessState::Running,
    })
}

/// The processes of a group and what each is doing.
pub fn group_members(group: Group) -> Vec<(u32, ProcessState)> {
    let mut pids = vec![0 as libc::pid_t; 4096];
    let size = std::mem::size_of_val(&pids[..]) as libc::c_int;
    let count = unsafe { libc::proc_listpgrppids(group, pids.as_mut_ptr().cast(), size) };
    pids.truncate(usize::try_from(count).unwrap_or(0));
    pids.into_iter()
        .filter_map(|pid| Some((pid as u32, state(pid)?)))
        .collect()
}

pub fn process_exists(pid: u32) -> bool {
    let Ok(pid) = libc::pid_t::try_from(pid) else {
        return false;
    };
    // Signal 0 only asks. "Not permitted" means that it exists.
    let answered = unsafe { libc::kill(pid, 0) } == 0;
    answered || std::io::Error::last_os_error().raw_os_error() == Some(libc::EPERM)
}

/// GiCo cannot tell on macOS which program a window belongs to.
pub fn can_see_windows() -> bool {
    false
}

pub fn window(_: Group, _: Option<&str>) -> Window {
    Window::Unknown
}

/// A port on which this group accepts connections, or only this one if given.
pub fn listening_port(group: Group, expected: Option<u16>) -> Option<u16> {
    let mut child = Command::new("/usr/sbin/lsof")
        .args(["-a", "-nP", "-w", "-g", &group.to_string()])
        .args(["-iTCP", "-sTCP:LISTEN", "-Fn"])
        .env_remove("OPENAI_API_KEY")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .ok()?;
    // It can hang, for example on a network drive that does not answer.
    let deadline = Instant::now() + Duration::from_millis(400);
    while matches!(child.try_wait(), Ok(None)) && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(5));
    }
    let _ = child.kill();
    let _ = child.wait();
    let mut listed = String::new();
    child.stdout.take()?.read_to_string(&mut listed).ok()?;
    // Lines such as `n127.0.0.1:3000`, `n*:3000` and `n[::1]:3000`.
    listed
        .lines()
        .filter_map(|line| line.strip_prefix('n')?.rsplit_once(':'))
        .filter(|(host, _)| matches!(*host, "*" | "127.0.0.1" | "[::1]"))
        .filter_map(|(_, port)| port.parse().ok())
        .find(|port| expected.is_none_or(|e| e == *port))
}
