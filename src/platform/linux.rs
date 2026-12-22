//! Linux.

use std::path::{Path, PathBuf};

pub use super::unix::*;

/// A folder such as "downloads", which may have another name or place.
pub fn user_folder(home: &Path, label: &str) -> PathBuf {
    let key = if label == "downloads" {
        "DOWNLOAD".into()
    } else {
        label.to_uppercase()
    };
    let config = std::env::var_os("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|| home.join(".config"));
    let listed = crate::context::fs::read_text(&config.join("user-dirs.dirs"), 16384);
    let configured = listed.ok().and_then(|contents| {
        let value = contents
            .lines()
            .find_map(|l| l.strip_prefix(&format!("XDG_{key}_DIR=")))?;
        let value = shlex::split(value).and_then(|mut v| (v.len() == 1).then(|| v.remove(0)))?;
        Some(
            value
                .strip_prefix("$HOME/")
                .map(|p| home.join(p))
                .unwrap_or_else(|| PathBuf::from(value)),
        )
    });
    configured.filter(|p| p.is_absolute()).unwrap_or_else(|| {
        let mut name = label.to_owned();
        name[..1].make_ascii_uppercase();
        home.join(name)
    })
}
