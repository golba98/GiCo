//! Linux.

mod keys;
mod places;
mod watch;

pub use super::unix::*;

pub const SYSTEM: super::System = super::System::Linux;

pub use keys::{delete_key, read_key, save_key, KEY_STORE};
pub use places::{
    is_same_place, is_system_dir, is_system_file, os_name, place_key, program_name, reaches,
    real_path, upgrade_packages, user_folder,
};
pub use watch::{can_see_windows, group_members, listening_port, process_exists, window};

/// Every terminal can be waited for.
pub fn prepare_input() {}
