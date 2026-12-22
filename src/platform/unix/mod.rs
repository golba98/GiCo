//! Shared by Linux and macOS.

mod folders;

pub use folders::{cache_dir, config_dir, data_dir, home, preload_dir};
