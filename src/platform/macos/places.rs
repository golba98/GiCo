//! The name of the system and its folders.

use std::path::{Path, PathBuf};

/// A folder such as "downloads". Finder shows some under translated names, but
/// on disk they are always the English ones.
pub fn user_folder(home: &Path, label: &str) -> PathBuf {
    let mut name = label.to_owned();
    name[..1].make_ascii_uppercase();
    home.join(name)
}

pub fn os_name() -> String {
    "macos Linux".into()
}

/// The command that updates everything the system's package manager installed.
pub fn upgrade_packages() -> Option<&'static str> {
    None
}

const SYSTEM_DIRS: &[&str] = &[
    "/", "/bin", "/boot", "/dev", "/etc", "/home", "/lib", "/lib32", "/lib64", "/media", "/mnt",
    "/opt", "/proc", "/root", "/run", "/sbin", "/snap", "/srv", "/sys", "/usr", "/var", "/var/lib",
];

/// A folder the system needs, or one that holds every home folder.
pub fn is_system_dir(path: &Path) -> bool {
    SYSTEM_DIRS.iter().any(|dir| path == Path::new(dir))
        || path
            .parent()
            .is_some_and(|p| p == Path::new("/usr") || p == Path::new("/home"))
        || ["/boot", "/dev", "/proc", "/sys"]
            .iter()
            .any(|dir| path.starts_with(dir) && !path.starts_with("/dev/shm/"))
}

pub fn is_system_file(path: &Path) -> bool {
    [
        "/etc", "/usr", "/bin", "/sbin", "/lib", "/lib64", "/boot", "/var",
    ]
    .iter()
    .any(|dir| path.starts_with(dir))
}
