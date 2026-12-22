//! The terminal GiCo reads from.

use std::ffi::CStr;
use std::os::fd::AsRawFd;

extern "C" {
    // The `libc` crate does not declare it.
    fn devname_r(
        dev: libc::dev_t,
        kind: libc::mode_t,
        name: *mut libc::c_char,
        len: libc::c_int,
    ) -> *mut libc::c_char;
}

/// macOS cannot wait for keys on `/dev/tty`. If GiCo was started with that as
/// its input, open the same terminal under its real name instead.
pub fn prepare_input() {
    let mut poll = libc::pollfd {
        fd: libc::STDIN_FILENO,
        events: libc::POLLIN,
        revents: 0,
    };
    let refused = unsafe { libc::poll(&mut poll, 1, 0) } > 0 && poll.revents & libc::POLLNVAL != 0;
    if !refused || unsafe { libc::isatty(libc::STDIN_FILENO) } == 0 {
        return;
    }
    if let Some(terminal) = real_terminal() {
        unsafe { libc::dup2(terminal.as_raw_fd(), libc::STDIN_FILENO) };
    }
}

fn real_terminal() -> Option<std::fs::File> {
    let size = std::mem::size_of::<libc::proc_bsdinfo>() as libc::c_int;
    let device = unsafe {
        let mut info: libc::proc_bsdinfo = std::mem::zeroed();
        let written = libc::proc_pidinfo(
            libc::getpid(),
            libc::PROC_PIDTBSDINFO,
            0,
            (&raw mut info).cast(),
            size,
        );
        (written == size).then_some(info.e_tdev)?
    };
    let mut name = [0; 128];
    let name = unsafe {
        let length = name.len() as libc::c_int;
        let found = devname_r(
            device as libc::dev_t,
            libc::S_IFCHR,
            name.as_mut_ptr(),
            length,
        );
        if found.is_null() {
            return None;
        }
        CStr::from_ptr(found).to_str().ok()?.to_owned()
    };
    std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .open(format!("/dev/{name}"))
        .ok()
}
