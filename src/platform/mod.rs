//! Everything that differs between operating systems.
//!
//! Each system has one file with the same functions. The rest of GiCo calls
//! them through this module and never asks which system it runs on, so all of
//! that knowledge is in this folder (`tests/platform_boundary.rs` checks it).

#[cfg(unix)]
mod unix;

#[cfg(target_os = "linux")]
#[path = "linux.rs"]
mod system;

#[cfg(target_os = "macos")]
#[path = "macos.rs"]
mod system;

// Folders
pub use system::{cache_dir, config_dir, data_dir, home, preload_dir, user_folder};
// GiCo's own files
pub use system::{
    copy_permissions, create_private, create_private_dir, is_private_dir, open_private,
    open_to_read, path_bytes, replace,
};
// What tells files apart
pub use system::{file_id, file_state, link_state, FileId, FileState};
// Programs
pub use system::{find_program, is_program, make_program};
