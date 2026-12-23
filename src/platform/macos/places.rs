//! The name of the system and its folders.

use std::collections::BTreeMap;
use std::ffi::{CStr, OsStr};
use std::os::fd::AsRawFd;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use super::{home, normalize};
use crate::context::env::on_path;

/// A folder such as "downloads". Finder shows some under translated names, but
/// on disk they are always the English ones.
pub fn user_folder(home: &Path, label: &str) -> PathBuf {
    let mut name = if label == "videos" { "movies" } else { label }.to_owned();
    name[..1].make_ascii_uppercase();
    home.join(name)
}

pub fn os_name() -> String {
    let mut version = [0u8; 32];
    let mut length = version.len();
    let found = unsafe {
        libc::sysctlbyname(
            c"kern.osproductversion".as_ptr(),
            version.as_mut_ptr().cast(),
            &mut length,
            std::ptr::null_mut(),
            0,
        )
    };
    match CStr::from_bytes_until_nul(&version).map(CStr::to_str) {
        Ok(Ok(version)) if found == 0 => format!("macOS {version}"),
        _ => "macOS".into(),
    }
}

/// The command that updates everything the system's package manager installed.
pub fn upgrade_packages() -> Option<&'static str> {
    on_path("brew").then_some("brew update && brew upgrade")
}

/// Everything below this is also the start of the disk: `/System/Volumes/Data/Users`
/// is `/Users`.
const DATA: &str = "/System/Volumes/Data";

const SYSTEM_FILES: &[&str] = &[
    "/Library",
    "/System",
    "/bin",
    "/boot",
    "/etc",
    "/lib",
    "/private/etc",
    "/private/var",
    "/sbin",
    "/usr",
    "/var",
];

/// Also the ones of Linux that a Mac lacks: they cost nothing.
const SYSTEM_DIRS: &[&str] = &[
    "/",
    "/Applications",
    "/Library",
    "/System",
    "/Users",
    "/Volumes",
    "/bin",
    "/boot",
    "/cores",
    "/dev",
    "/etc",
    "/home",
    "/lib",
    "/lib64",
    "/media",
    "/mnt",
    "/opt",
    "/opt/homebrew",
    "/private",
    "/private/etc",
    "/private/var",
    "/root",
    "/run",
    "/sbin",
    "/srv",
    "/usr",
    "/var",
    DATA,
];

/// The way the disk compares names: `RM` is `rm`, and so is `\u{17f}` an `s`.
fn folded(text: &str) -> String {
    text.to_uppercase().to_lowercase()
}

/// GNU programs that Homebrew installs with a `g` in front. `gsed` stays apart,
/// because its options differ from those of the Mac's own `sed`.
const GNU: &[&str] = &[
    "awk", "cat", "chgrp", "chmod", "chown", "cp", "dd", "env", "find", "grep", "head", "install",
    "kill", "ln", "mkdir", "mv", "nice", "nohup", "rm", "rmdir", "shred", "sort", "stat", "stdbuf",
    "tail", "tar", "tee", "timeout", "touch", "truncate", "uniq", "unlink", "wc", "xargs",
];

/// The name a program is known by. The disk finds `rm` for `RM`.
pub fn program_name(name: &str) -> String {
    let name = folded(name);
    match name.strip_prefix('g') {
        Some(gnu) if GNU.contains(&gnu) => gnu.to_owned(),
        _ => name,
    }
}

/// The device and number of what is at a path, without following a symlink.
type Identity = Option<(u64, u64)>;

fn identity(path: &Path) -> Identity {
    let meta = path.symlink_metadata().ok()?;
    Some((meta.dev(), meta.ino()))
}

/// Do two paths name the same place? The disk usually ignores case, and some
/// folders can be reached under several names.
pub fn is_same_place(a: &Path, b: &Path) -> bool {
    a == b
        || folded(&a.to_string_lossy()) == folded(&b.to_string_lossy())
        || identity(a).is_some_and(|id| identity(b) == Some(id))
}

/// Is `path` the place `below`, or a folder above it?
pub fn reaches(path: &Path, below: &Path) -> bool {
    let name = folded(&path.to_string_lossy());
    if below
        .ancestors()
        .any(|dir| dir == path || folded(&dir.to_string_lossy()) == name)
    {
        return true;
    }
    identity(path).is_some_and(|id| below.ancestors().any(|dir| identity(dir) == Some(id)))
}

/// The system's own folders, looked up once.
fn known(dir: &'static str) -> Identity {
    static KNOWN: Mutex<BTreeMap<&str, Identity>> = Mutex::new(BTreeMap::new());
    let mut known = KNOWN.lock().unwrap_or_else(|e| e.into_inner());
    *known.entry(dir).or_insert_with(|| identity(Path::new(dir)))
}

/// Is this one of the system's own folders?
fn is_any(path: &Path, dirs: &[&'static str]) -> bool {
    let name = folded(&path.to_string_lossy());
    // The names in the lists are plain ASCII.
    dirs.iter().any(|dir| name.eq_ignore_ascii_case(dir))
        || identity(path).is_some_and(|id| dirs.iter().any(|dir| known(dir) == Some(id)))
}

fn is_inside(path: &Path, dirs: &[&'static str]) -> bool {
    path.ancestors().any(|path| is_any(path, dirs))
}

/// The path without the other name for the start of the disk.
fn from_start(path: &Path) -> PathBuf {
    match path.ancestors().find(|p| is_any(p, &[DATA])) {
        Some(data) => Path::new("/").join(path.strip_prefix(data).unwrap_or(path)),
        None => path.to_owned(),
    }
}

/// Under which name to remember a file that a command creates. Two spellings
/// get the same one if the disk would find the same file.
pub fn place_key(path: &Path) -> PathBuf {
    let path = normalize(path);
    let Some((existing, real)) = path
        .ancestors()
        .skip(1)
        .find_map(|dir| Some((dir, dir.canonicalize().ok()?)))
    else {
        return path;
    };
    let rest = path.strip_prefix(existing).unwrap_or(&path);
    if ignores_case(&real) {
        folded(&real.join(rest).to_string_lossy()).into()
    } else {
        real.join(rest)
    }
}

fn ignores_case(dir: &Path) -> bool {
    std::ffi::CString::new(dir.as_os_str().as_bytes())
        .is_ok_and(|dir| unsafe { libc::pathconf(dir.as_ptr(), libc::_PC_CASE_SENSITIVE) } == 0)
}

/// A folder the system needs, or one that holds a home folder.
pub fn is_system_dir(path: &Path) -> bool {
    if is_any(path, SYSTEM_DIRS) {
        return true;
    }
    let path = &from_start(path);
    let child_of = |dirs: &[&'static str]| path.parent().is_some_and(|dir| is_any(dir, dirs));
    if child_of(&["/usr", "/Users", "/home"]) {
        return true;
    }
    if child_of(&["/private/var", "/var"]) {
        // Everybody may use this one.
        return !is_any(path, &["/private/var/tmp"]);
    }
    // The settings of all programs of a user.
    let library = |home: &Path| is_same_place(path, &home.join("Library"));
    let in_a_home = path.parent().is_some_and(|home| {
        library(home) && home.parent().is_some_and(|dir| is_any(dir, &["/Users"]))
    });
    in_a_home
        || home().is_ok_and(|home| library(&home))
        || is_inside(path, &["/System", "/boot", "/dev", "/proc", "/sys"])
}

pub fn is_system_file(path: &Path) -> bool {
    // Every user has a folder for temporary files in here.
    let temporary = ["/var/folders", "/private/var/folders"];
    if temporary.iter().any(|dir| path.starts_with(dir)) {
        return false;
    }
    let path = &from_start(path);
    is_inside(path, SYSTEM_FILES) && !is_inside(path, &["/private/var/folders", "/private/var/tmp"])
}

/// The path without symlinks and other names, such as `/.vol/16777229/2`.
pub fn real_path(path: &Path) -> Option<PathBuf> {
    if let Ok(real) = path.canonicalize() {
        return Some(real);
    }
    let file = std::fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NONBLOCK | libc::O_EVTONLY)
        .open(path)
        .ok()?;
    let mut name = [0u8; libc::PATH_MAX as usize];
    let found = unsafe { libc::fcntl(file.as_raw_fd(), libc::F_GETPATH, name.as_mut_ptr()) };
    let name = CStr::from_bytes_until_nul(&name).ok()?;
    (found == 0).then(|| PathBuf::from(OsStr::from_bytes(name.to_bytes())))
}
