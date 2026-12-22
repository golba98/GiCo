use std::io;
use std::path::PathBuf;

pub fn home() -> io::Result<PathBuf> {
    std::env::var_os("HOME")
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
        .ok_or_else(|| io::Error::other("HOME must be an absolute path"))
}

/// Settings.
pub fn config_dir() -> io::Result<PathBuf> {
    Ok(home()?.join(".config/gico"))
}

/// Things worth keeping, such as remembered projects.
pub fn data_dir() -> io::Result<PathBuf> {
    Ok(std::env::var_os("XDG_DATA_HOME")
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
        .unwrap_or(home()?.join(".local/share"))
        .join("gico"))
}

/// Things that can be made again.
pub fn cache_dir() -> PathBuf {
    if let Some(xdg) = std::env::var_os("XDG_CACHE_HOME") {
        return PathBuf::from(xdg).join("gico");
    }
    match std::env::var_os("HOME") {
        Some(home) => PathBuf::from(home).join(".cache").join("gico"),
        None => PathBuf::from(".gico-cache"),
    }
}

/// The locks that keep two terminals from loading the same model.
pub fn preload_dir() -> io::Result<PathBuf> {
    Ok(home()?.join(".cache/gico/lifecycle"))
}
