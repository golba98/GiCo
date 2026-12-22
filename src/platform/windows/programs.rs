use std::ffi::OsStr;
use std::fs::OpenOptions;
use std::io;
use std::os::windows::fs::{MetadataExt, OpenOptionsExt};
use std::os::windows::io::AsRawHandle;
use std::path::{Path, PathBuf};

use windows_sys::Win32::Storage::FileSystem::{
    FILE_FLAG_OPEN_REPARSE_POINT, MAXIMUM_REPARSE_DATA_BUFFER_SIZE,
};
use windows_sys::Win32::System::Ioctl::FSCTL_GET_REPARSE_POINT;
use windows_sys::Win32::System::IO::DeviceIoControl;

/// Endings that make a file a program, with the dot, in the order Windows tries.
fn endings() -> Vec<String> {
    let listed = std::env::var("PATHEXT").unwrap_or_default();
    let listed = if listed.trim().is_empty() {
        ".COM;.EXE;.BAT;.CMD".to_owned()
    } else {
        listed
    };
    listed
        .split(';')
        .map(|ending| ending.trim().to_lowercase())
        .filter(|ending| ending.starts_with('.'))
        .collect()
}

fn ending(path: &Path) -> Option<String> {
    let ending = path.extension().and_then(OsStr::to_str)?;
    Some(format!(".{}", ending.to_lowercase()))
}

/// Can this file be run? PowerShell also runs its own scripts.
pub fn is_program(path: &Path) -> bool {
    ending(path).is_some_and(|ending| ending == ".ps1" || endings().contains(&ending))
        && is_real_file(path)
}

fn is_real_file(path: &Path) -> bool {
    match path.metadata() {
        Ok(metadata) => metadata.is_file() && !(metadata.len() == 0 && opens_the_store(path)),
        // Programs from the Store are links that cannot be opened as a file.
        Err(_) => {
            path.symlink_metadata().is_ok_and(|m| m.file_size() == 0) && !opens_the_store(path)
        }
    }
}

/// Windows has a `python.exe` and a `python3.exe` that only offer to install
/// Python from the Store. A real Python from the Store looks the same from
/// outside, but its link leads elsewhere.
fn opens_the_store(path: &Path) -> bool {
    let python = path
        .file_stem()
        .and_then(OsStr::to_str)
        .is_some_and(|name| name.to_lowercase().starts_with("python"));
    python && link_text(path).is_none_or(|text| text.contains("PythonRedirector"))
}

/// What a link contains, as text.
fn link_text(path: &Path) -> Option<String> {
    let file = OpenOptions::new()
        .access_mode(0)
        .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
        .open(path)
        .ok()?;
    let mut data = vec![0u8; MAXIMUM_REPARSE_DATA_BUFFER_SIZE as usize];
    let mut length = 0;
    let read = unsafe {
        DeviceIoControl(
            file.as_raw_handle(),
            FSCTL_GET_REPARSE_POINT,
            std::ptr::null(),
            0,
            data.as_mut_ptr().cast(),
            data.len() as u32,
            &mut length,
            std::ptr::null_mut(),
        )
    };
    let units: Vec<u16> = data[..length as usize]
        .as_chunks()
        .0
        .iter()
        .map(|pair| u16::from_le_bytes(*pair))
        .collect();
    (read != 0).then(|| String::from_utf16_lossy(&units))
}

/// The file that runs for `name`. Relative folders on `PATH` start at `from`.
pub fn find_program(from: &Path, name: &str) -> Option<PathBuf> {
    let endings = endings();
    let complete = ending(Path::new(name)).is_some_and(|ending| endings.contains(&ending));
    let folders = std::env::var_os("PATH")?;
    std::env::split_paths(&folders).find_map(|dir| {
        let dir = from.join(dir);
        if complete {
            return Some(dir.join(name)).filter(|path| is_real_file(path));
        }
        endings
            .iter()
            .map(|ending| dir.join(format!("{name}{ending}")))
            .find(|path| is_real_file(path))
    })
}

/// The ending decides what is a program, so there is nothing to set.
pub fn make_program(_: &Path) -> io::Result<()> {
    Ok(())
}
