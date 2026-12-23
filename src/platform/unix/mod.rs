//! Shared by Linux and macOS.

mod files;
mod folders;
mod paths;
mod programs;
mod run;

use crate::verify::Dialect;

/// The language of the user's shell.
pub fn dialect() -> Dialect {
    Dialect::Bash
}

pub use files::{
    canonicalize, copy_permissions, create_private, create_private_dir, file_id, file_state,
    is_private_dir, link_state, open_private, open_to_read, path_bytes, replace, FileId, FileState,
};
pub use folders::{cache_dir, config_dir, data_dir, home, preload_dir};
pub use paths::{comparable, is_device, normalize, words};
pub use programs::{find_program, is_program, make_program, program};
pub use run::{
    keep_from_interrupts, powershells, run, shell, shell_path, was_interrupted, Group,
    InterruptGuard,
};
