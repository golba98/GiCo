//! The name of the system and its folders.

use std::path::{Path, PathBuf};

use crate::context::env::on_path;

fn release() -> String {
    std::fs::read_to_string("/etc/os-release").unwrap_or_default()
}

pub fn os_name() -> String {
    release()
        .lines()
        .find_map(|line| line.strip_prefix("PRETTY_NAME="))
        .map(|name| name.trim_matches('"').to_string())
        .unwrap_or_else(|| "linux Linux".into())
}

/// The command that updates everything the system's package manager installed.
pub fn upgrade_packages() -> Option<&'static str> {
    // The distribution decides if several package managers are installed.
    let family = release()
        .lines()
        .filter(|l| l.starts_with("ID=") || l.starts_with("ID_LIKE="))
        .collect::<Vec<_>>()
        .join(" ")
        .to_lowercase();
    let is = |names: &[&str]| names.iter().any(|name| family.contains(name));
    if is(&["fedora", "rhel", "centos"]) && on_path("dnf") {
        Some("sudo dnf upgrade")
    } else if is(&["debian", "ubuntu"]) && on_path("apt-get") {
        Some("sudo apt-get update && sudo apt-get upgrade")
    } else if is(&["arch"]) && on_path("pacman") {
        Some("sudo pacman -Syu")
    } else if is(&["suse"]) && on_path("zypper") {
        Some("sudo zypper update")
    } else {
        None
    }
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

/// The name a program is known by.
pub fn program_name(name: &str) -> String {
    name.to_owned()
}

/// Do two paths name the same place?
pub fn is_same_place(a: &Path, b: &Path) -> bool {
    a == b
}

/// Is `path` the place `below`, or a folder above it?
pub fn reaches(path: &Path, below: &Path) -> bool {
    below.starts_with(path)
}

/// Under which name to remember a file that a command creates.
pub fn place_key(path: &Path) -> PathBuf {
    crate::platform::normalize(path)
}

/// The path without symlinks.
pub fn real_path(path: &Path) -> Option<PathBuf> {
    path.canonicalize().ok()
}
