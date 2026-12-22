//! Linux.

mod keys;
mod places;
mod watch;

pub use super::unix::*;
pub use keys::{delete_key, read_key, save_key};
pub use places::{is_system_dir, is_system_file, os_name, upgrade_packages, user_folder};
pub use watch::{can_see_windows, group_members, listening_port, process_exists, window};

/// Every terminal can be waited for.
pub fn prepare_input() {}
