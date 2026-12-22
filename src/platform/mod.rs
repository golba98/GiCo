//! Everything that differs between operating systems.
//!
//! Each system has one file with the same functions. The rest of GiCo calls
//! them through this module and never asks which system it runs on, so all of
//! that knowledge is in this folder (`tests/platform_boundary.rs` checks it).

use std::path::Path;
use std::time::Duration;

#[cfg(unix)]
mod unix;

#[cfg(not(target_os = "linux"))]
mod key_store;

#[cfg(windows)]
#[path = "windows/mod.rs"]
mod system;

#[cfg(target_os = "linux")]
#[path = "linux/mod.rs"]
mod system;

#[cfg(target_os = "macos")]
#[path = "macos/mod.rs"]
mod system;

// Folders
pub use system::{cache_dir, config_dir, data_dir, home, preload_dir, user_folder};
// GiCo's own files
pub use system::{
    canonicalize, copy_permissions, create_private, create_private_dir, is_private_dir,
    open_private, open_to_read, path_bytes, replace,
};
// What tells files apart
pub use system::{file_id, file_state, link_state, FileId, FileState};
// Paths as people type them
pub use system::{comparable, words};
// Programs
pub use system::{find_program, is_program, make_program, program};
// Running a command
pub use system::{
    dialect, keep_from_interrupts, powershells, prepare_input, run, shell, shell_path,
    was_interrupted, Group, InterruptGuard,
};
// What a running command does
pub use system::{can_see_windows, group_members, listening_port, process_exists, window};
// The API key
pub use system::{delete_key, read_key, save_key, KEY_STORE};
// The system itself
pub use system::{
    is_device, is_same_place, is_system_dir, is_system_file, normalize, os_name, place_key,
    program_name, reaches, real_path, upgrade_packages, SYSTEM,
};

/// How to run a command.
pub struct Run<'a> {
    pub cwd: &'a Path,
    /// Zero for no limit.
    pub timeout: Duration,
    /// Give the command our own stderr, even if GiCo cannot read it then.
    pub share_stderr: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ProcessState {
    Running,
    Suspended,
    /// Ended, but its parent has not asked how.
    Ended,
}

/// The kind of system GiCo runs on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum System {
    Linux,
    MacOs,
    Windows,
}

/// What is known about the window of a command.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Window {
    /// No such program runs in the group.
    NoProcess,
    /// The windows could not be listed.
    Unknown,
    Closed,
    Open,
}
