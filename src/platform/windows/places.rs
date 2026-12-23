//! The name of the system, and which paths mean the same place.

use std::path::{Component, Path, PathBuf, Prefix};

use windows_sys::Wdk::System::SystemServices::RtlGetVersion;
use windows_sys::Win32::System::SystemInformation::OSVERSIONINFOW;

use super::files::{file_id, plain};
use crate::context::env::on_path;

/// Such as `Windows 11 (build 26100)`.
pub fn os_name() -> String {
    let mut info: OSVERSIONINFOW = unsafe { std::mem::zeroed() };
    info.dwOSVersionInfoSize = std::mem::size_of::<OSVERSIONINFOW>() as u32;
    // `GetVersionEx` tells programs without a manifest an old version.
    if unsafe { RtlGetVersion(&mut info) } != 0 {
        return "Windows".into();
    }
    // Windows 11 still says that it is version 10.
    let name = if info.dwBuildNumber >= 22000 { 11 } else { 10 };
    format!("Windows {name} (build {})", info.dwBuildNumber)
}

/// The command that updates everything the package manager installed.
pub fn upgrade_packages() -> Option<&'static str> {
    [
        ("winget", "winget upgrade --all"),
        ("scoop", "scoop update *"),
        ("choco", "choco upgrade all"),
    ]
    .iter()
    .find_map(|(manager, command)| on_path(manager).then_some(*command))
}

/// Resolve `.` and `..` without touching the disk.
pub fn normalize(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    let path = plain(path.to_owned());
    for part in path.components() {
        match part {
            Component::Prefix(_) | Component::RootDir | Component::Normal(_) => out.push(part),
            Component::ParentDir => {
                if matches!(out.components().next_back(), Some(Component::Normal(_))) {
                    out.pop();
                }
            }
            Component::CurDir => {}
        }
    }
    out
}

/// Names are compared without case.
fn folded(path: &Path) -> String {
    normalize(path).to_string_lossy().to_lowercase()
}

/// Do two paths name the same place? Folders can have several names: other
/// case, short names such as `PROGRA~1`, and links.
pub fn is_same_place(a: &Path, b: &Path) -> bool {
    folded(a) == folded(b) || file_id(a).is_ok_and(|a| file_id(b).is_ok_and(|b| a == b))
}

/// Is `path` the place `below`, or a folder above it?
pub fn reaches(path: &Path, below: &Path) -> bool {
    let name = folded(path);
    if below.ancestors().any(|dir| folded(dir) == name) {
        return true;
    }
    file_id(path).is_ok_and(|id| {
        below
            .ancestors()
            .any(|dir| file_id(dir).is_ok_and(|d| d == id))
    })
}

/// The path without links and short names.
pub fn real_path(path: &Path) -> Option<PathBuf> {
    super::canonicalize(path).ok()
}

/// Under which name to remember a file that a command creates.
pub fn place_key(path: &Path) -> PathBuf {
    folded(path).into()
}

/// The name a program is known by: `GIT.EXE` is `git`.
pub fn program_name(name: &str) -> String {
    let name = name.to_lowercase();
    [".exe", ".cmd", ".bat", ".com", ".ps1"]
        .iter()
        .find_map(|ending| name.strip_suffix(ending))
        .unwrap_or(&name)
        .to_owned()
}

/// `\\.\PhysicalDrive0` and similar.
pub fn is_device(path: &Path) -> bool {
    matches!(
        path.components().next(),
        Some(Component::Prefix(prefix)) if matches!(prefix.kind(), Prefix::DeviceNS(_))
    )
}

fn folder(name: &str, usual: &str) -> PathBuf {
    std::env::var_os(name).map_or_else(|| usual.into(), PathBuf::from)
}

/// Folders of Windows and of installed programs.
fn system_folders() -> Vec<PathBuf> {
    let mut folders = vec![folder("SystemRoot", r"C:\Windows")];
    for (name, usual) in [
        ("ProgramFiles", r"C:\Program Files"),
        ("ProgramFiles(x86)", r"C:\Program Files (x86)"),
        ("ProgramData", r"C:\ProgramData"),
    ] {
        folders.push(folder(name, usual));
    }
    folders
}

/// A folder the system needs, a whole drive, or one that holds a home folder.
pub fn is_system_dir(path: &Path) -> bool {
    let place = normalize(path);
    let whole_drive = place.parent().is_none();
    let users = super::home()
        .ok()
        .and_then(|home| home.parent().map(Path::to_owned))
        .unwrap_or_else(|| r"C:\Users".into());
    let profile = place.parent().is_some_and(|dir| is_same_place(dir, &users));
    let folders = system_folders();
    whole_drive
        || profile
        || is_same_place(&place, &users)
        || reaches(&folders[0], &place)
        || folders.iter().any(|dir| is_same_place(&place, dir))
}

pub fn is_system_file(path: &Path) -> bool {
    system_folders().iter().any(|dir| reaches(dir, path))
}

/// The words of a request, with quotes as in a shell. Here `\\` separates
/// folders and does not protect the next letter.
pub fn words(text: &str) -> Option<Vec<String>> {
    let mut whole = String::with_capacity(text.len());
    let mut quote = None;
    for letter in text.chars() {
        match (quote, letter) {
            (None, '\'' | '"') => quote = Some(letter),
            (Some(open), _) if open == letter => quote = None,
            // Inside single quotes nothing is special already.
            (None | Some('"'), '\\') => whole.push('\\'),
            _ => {}
        }
        whole.push(letter);
    }
    shlex::split(&whole)
}

/// A path in the form in which two texts for the same file are equal.
pub fn comparable(path: &str) -> std::borrow::Cow<'_, str> {
    path.replace('/', "\\").to_lowercase().into()
}
