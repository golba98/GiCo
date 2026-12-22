//! Windows, with PowerShell.

mod console;
mod files;
mod folders;
mod keys;
mod places;
mod programs;
mod run;
mod shell;
mod watch;

pub const SYSTEM: super::System = super::System::Windows;

pub use console::{was_interrupted, InterruptGuard};
pub use files::{
    canonicalize, copy_permissions, create_private, create_private_dir, file_id, file_state,
    is_private_dir, link_state, open_private, open_to_read, path_bytes, replace, FileId, FileState,
};
pub use folders::{cache_dir, config_dir, data_dir, home, preload_dir, user_folder};
pub use keys::{delete_key, read_key, save_key, KEY_STORE};
pub use places::{
    comparable, is_device, is_same_place, is_system_dir, is_system_file, normalize, os_name,
    place_key, program_name, reaches, real_path, upgrade_packages, words,
};
pub use programs::{find_program, is_program, make_program, program};
pub use run::{keep_from_interrupts, run, Group};
pub use shell::{dialect, powershells, shell, shell_path};
pub use watch::{can_see_windows, group_members, listening_port, process_exists, window};

/// Every console can be waited for.
pub fn prepare_input() {}
