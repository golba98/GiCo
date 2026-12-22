//! macOS.

use std::path::{Path, PathBuf};

pub use super::unix::*;

/// A folder such as "downloads". Finder shows some under translated names, but
/// on disk they are always the English ones.
pub fn user_folder(home: &Path, label: &str) -> PathBuf {
    let mut name = label.to_owned();
    name[..1].make_ascii_uppercase();
    home.join(name)
}
