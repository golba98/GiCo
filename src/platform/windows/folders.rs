use std::io;
use std::path::{Path, PathBuf};

use windows_sys::core::GUID;
use windows_sys::Win32::System::Com::CoTaskMemFree;
use windows_sys::Win32::UI::Shell::{
    FOLDERID_Desktop, FOLDERID_Documents, FOLDERID_Downloads, FOLDERID_Music, FOLDERID_Pictures,
    FOLDERID_Profile, FOLDERID_Videos, SHGetKnownFolderPath,
};

fn from_env(name: &str) -> Option<PathBuf> {
    std::env::var_os(name)
        .map(PathBuf::from)
        .filter(|path| path.is_absolute())
}

/// The user's profile, such as `C:\Users\Ann`. `HOME` is not set on Windows.
pub fn home() -> io::Result<PathBuf> {
    std::env::home_dir()
        .filter(|path| path.is_absolute())
        .ok_or_else(|| io::Error::other("the folder of your user profile is unknown"))
}

/// Settings.
pub fn config_dir() -> io::Result<PathBuf> {
    let folder = match from_env("APPDATA") {
        Some(folder) => folder,
        None => home()?.join(r"AppData\Roaming"),
    };
    Ok(folder.join("gico"))
}

fn local() -> io::Result<PathBuf> {
    let folder = match from_env("LOCALAPPDATA") {
        Some(folder) => folder,
        None => home()?.join(r"AppData\Local"),
    };
    Ok(folder.join("gico"))
}

/// Things worth keeping, such as remembered projects.
pub fn data_dir() -> io::Result<PathBuf> {
    local()
}

/// Things that can be made again.
pub fn cache_dir() -> PathBuf {
    local().map_or_else(|_| PathBuf::from(".gico-cache"), |dir| dir.join("cache"))
}

/// The locks that keep two terminals from loading the same model.
pub fn preload_dir() -> io::Result<PathBuf> {
    Ok(local()?.join("lifecycle"))
}

fn known(folder: &GUID) -> Option<PathBuf> {
    use std::os::windows::ffi::OsStringExt;
    let mut text = std::ptr::null_mut();
    unsafe {
        let found = SHGetKnownFolderPath(folder, 0, std::ptr::null_mut(), &mut text);
        let path = (found >= 0 && !text.is_null()).then(|| {
            let length = (0..).take_while(|&i| *text.add(i) != 0).count();
            let units = std::slice::from_raw_parts(text, length);
            PathBuf::from(std::ffi::OsString::from_wide(units))
        });
        CoTaskMemFree(text.cast());
        path
    }
}

/// A folder such as "downloads". OneDrive or the user may have moved it.
pub fn user_folder(home: &Path, label: &str) -> PathBuf {
    let id = match label {
        "desktop" => Some(FOLDERID_Desktop),
        "documents" => Some(FOLDERID_Documents),
        "downloads" => Some(FOLDERID_Downloads),
        "music" => Some(FOLDERID_Music),
        "pictures" => Some(FOLDERID_Pictures),
        "videos" => Some(FOLDERID_Videos),
        _ => None,
    };
    // Windows only knows the folders of the user who is signed in.
    if known(&FOLDERID_Profile).is_some_and(|profile| super::is_same_place(&profile, home)) {
        if let Some(folder) = id.and_then(|id| known(&id)) {
            return folder;
        }
    }
    let mut name = label.to_owned();
    name[..1].make_ascii_uppercase();
    home.join(name)
}
