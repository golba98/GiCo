//! What a running command does.

use std::path::Path;

use crate::platform::{Group, ProcessState, Window};

pub fn group_members(_: Group) -> Vec<(u32, ProcessState)> {
    Vec::new()
}

pub fn process_exists(pid: u32) -> bool {
    Path::new("/proc").join(pid.to_string()).is_dir()
}

pub fn can_see_windows() -> bool {
    false
}

pub fn window(_: Group, _: Option<&str>) -> Window {
    Window::Unknown
}

pub fn listening_port(_: Group, _: Option<u16>) -> Option<u16> {
    None
}
