//! Shared by Linux and macOS.

mod files;
mod folders;

pub use files::{
    copy_permissions, create_private, create_private_dir, is_private_dir, open_private,
    open_to_read, path_bytes, replace,
};
pub use folders::{cache_dir, config_dir, data_dir, home, preload_dir};
