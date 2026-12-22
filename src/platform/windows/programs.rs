use std::collections::HashSet;
use std::ffi::OsStr;
use std::fs::OpenOptions;
use std::io;
use std::os::windows::fs::{MetadataExt, OpenOptionsExt};
use std::os::windows::io::AsRawHandle;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Mutex;
use std::time::{Duration, Instant};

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

/// The names in the folders of `PATH`, in lower case. Asking Windows about every
/// folder and every ending takes long, so the lists are kept for a moment.
struct Listed {
    path: std::ffi::OsString,
    from: PathBuf,
    at: Instant,
    folders: Vec<(PathBuf, HashSet<String>)>,
}

const KEPT: Duration = Duration::from_secs(3);

fn list_folders(path: &OsStr, from: &Path) -> Vec<(PathBuf, HashSet<String>)> {
    std::env::split_paths(path)
        .map(|dir| {
            let dir = from.join(dir);
            let names = std::fs::read_dir(&dir)
                .map(|entries| {
                    entries
                        .filter_map(|entry| Some(entry.ok()?.file_name().to_str()?.to_lowercase()))
                        .collect()
                })
                .unwrap_or_default();
            (dir, names)
        })
        .collect()
}

/// The file that runs for `name`. Relative folders on `PATH` start at `from`.
pub fn find_program(from: &Path, name: &str) -> Option<PathBuf> {
    static LISTED: Mutex<Option<Listed>> = Mutex::new(None);
    let path = std::env::var_os("PATH")?;
    let mut listed = LISTED.lock().unwrap_or_else(|e| e.into_inner());
    let fresh = listed
        .as_ref()
        .is_some_and(|l| l.at.elapsed() < KEPT && l.path == path && l.from == from);
    if !fresh {
        *listed = Some(Listed {
            folders: list_folders(&path, from),
            from: from.to_owned(),
            at: Instant::now(),
            path,
        });
    }
    let endings = endings();
    let name = name.to_lowercase();
    let complete = ending(Path::new(&name)).is_some_and(|ending| endings.contains(&ending));
    let candidates: Vec<String> = if complete {
        vec![name]
    } else {
        endings.iter().map(|end| format!("{name}{end}")).collect()
    };
    listed.as_ref()?.folders.iter().find_map(|(dir, names)| {
        candidates
            .iter()
            .filter(|name| names.contains(*name))
            .map(|name| dir.join(name))
            .find(|path| is_real_file(path))
    })
}

/// A program, ready to start in `cwd`. `Command` alone would find neither
/// `npm.cmd` nor a program in the folder where the command will run.
pub fn program(name: &str, cwd: &Path) -> Command {
    if name.contains(['/', '\\']) {
        return Command::new(super::normalize(&cwd.join(name)));
    }
    Command::new(find_program(cwd, name).unwrap_or_else(|| name.into()))
}

/// The ending decides what is a program, so there is nothing to set.
pub fn make_program(_: &Path) -> io::Result<()> {
    Ok(())
}
