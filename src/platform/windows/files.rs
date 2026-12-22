//! GiCo's own files, and what identifies a file.

use std::fs::{File, OpenOptions};
use std::io;
use std::os::windows::fs::{MetadataExt, OpenOptionsExt};
use std::os::windows::io::AsRawHandle;
use std::path::{Path, PathBuf};
use std::time::Duration;

use windows_sys::Win32::Foundation::{ERROR_ACCESS_DENIED, ERROR_SHARING_VIOLATION};
use windows_sys::Win32::Storage::FileSystem::{
    GetFileInformationByHandle, BY_HANDLE_FILE_INFORMATION, FILE_ATTRIBUTE_REPARSE_POINT,
    FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT,
};

/// The path without links, and never in the form `\\?\C:\`, which people and
/// many programs do not understand.
pub fn canonicalize(path: &Path) -> io::Result<PathBuf> {
    Ok(plain(path.canonicalize()?))
}

pub(super) fn plain(path: PathBuf) -> PathBuf {
    let Some(text) = path.to_str() else {
        return path;
    };
    if let Some(share) = text.strip_prefix(r"\\?\UNC\") {
        return format!(r"\\{share}").into();
    }
    match text.strip_prefix(r"\\?\") {
        Some(rest) if rest.as_bytes().get(1) == Some(&b':') => rest.into(),
        _ => path,
    }
}

/// The user's profile is private already, and new folders inherit that.
pub fn create_private_dir(dir: &Path) -> io::Result<()> {
    std::fs::create_dir_all(dir)
}

/// A symlink or a junction, but not a file that OneDrive keeps online.
fn is_link(path: &Path) -> bool {
    path.symlink_metadata().is_ok_and(|m| m.is_symlink())
}

fn refuse_links(path: &Path) -> io::Result<()> {
    if is_link(path) || path.parent().is_some_and(is_link) {
        return Err(io::Error::other(format!(
            "'{}' is a link, which GiCo does not follow for its own files",
            path.display()
        )));
    }
    Ok(())
}

/// Open a file of our own, for example to lock it. Creates it if needed and
/// refuses a link, which could lead to somebody else's file.
pub fn open_private(path: &Path) -> io::Result<File> {
    refuse_links(path)?;
    let file = OpenOptions::new()
        .create(true)
        .truncate(false)
        .read(true)
        .write(true)
        .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
        .open(path)?;
    if file.metadata()?.is_symlink() {
        return Err(io::Error::other("a link took the place of the file"));
    }
    Ok(file)
}

/// Create a file that must not exist yet.
pub fn create_private(path: &Path) -> io::Result<File> {
    refuse_links(path)?;
    OpenOptions::new().write(true).create_new(true).open(path)
}

/// Open somebody else's file for reading, but no link.
pub fn open_to_read(path: &Path) -> io::Result<File> {
    let file = OpenOptions::new()
        .read(true)
        .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
        .open(path)?;
    let metadata = file.metadata()?;
    if metadata.is_symlink() {
        return Err(io::Error::other("a link is not followed"));
    }
    if metadata.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
        // OneDrive has it. Opened the normal way, Windows fetches the contents.
        return File::open(path);
    }
    Ok(file)
}

/// Put a finished file in the place of `path` in one step. That fails while
/// another program has the old file open, which usually ends soon.
pub fn replace(mut file: tempfile::NamedTempFile, path: &Path) -> io::Result<()> {
    for _ in 0..40 {
        match file.persist(path) {
            Ok(_) => return Ok(()),
            Err(failed) => {
                let busy = [ERROR_ACCESS_DENIED, ERROR_SHARING_VIOLATION]
                    .contains(&(failed.error.raw_os_error().unwrap_or(0) as u32));
                if !busy {
                    return Err(failed.error);
                }
                file = failed.file;
                std::thread::sleep(Duration::from_millis(50));
            }
        }
    }
    Err(io::Error::other(format!(
        "another program is using '{}'. Close it and try again",
        path.display()
    )))
}

/// A real folder. The hook makes it in the user's own temporary folder.
pub fn is_private_dir(dir: &Path) -> io::Result<bool> {
    Ok(std::fs::symlink_metadata(dir)?.is_dir())
}

/// A new file gets the permissions of its folder.
pub fn copy_permissions(_: &Path, _: &File) -> io::Result<()> {
    Ok(())
}

/// A path exactly as the shell hook has to receive it.
pub fn path_bytes(path: &Path) -> io::Result<Vec<u8>> {
    path.to_str()
        .map(|path| path.as_bytes().to_vec())
        .ok_or_else(|| io::Error::other("the name of the folder is not valid text"))
}

/// Tells files apart. A file keeps its identity when it is renamed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FileId {
    pub volume: u64,
    pub index: u64,
}

pub fn file_id(path: &Path) -> io::Result<FileId> {
    Ok(file_state(path)?.id)
}

/// Shows whether a file is still the same one with the same contents.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FileState {
    pub id: FileId,
    pub is_file: bool,
    pub len: u64,
    /// When it was written last, in the two halves Windows uses.
    pub changed: (i64, i64),
}

fn state(path: &Path, flags: u32) -> io::Result<FileState> {
    // Asks for no access at all, so it works while another program has the file.
    let file = OpenOptions::new()
        .access_mode(0)
        .custom_flags(FILE_FLAG_BACKUP_SEMANTICS | flags)
        .open(path)?;
    let mut info: BY_HANDLE_FILE_INFORMATION = unsafe { std::mem::zeroed() };
    if unsafe { GetFileInformationByHandle(file.as_raw_handle(), &mut info) } == 0 {
        return Err(io::Error::last_os_error());
    }
    let join = |high: u32, low: u32| (u64::from(high) << 32) | u64::from(low);
    Ok(FileState {
        id: FileId {
            volume: info.dwVolumeSerialNumber.into(),
            index: join(info.nFileIndexHigh, info.nFileIndexLow),
        },
        is_file: file.metadata()?.is_file(),
        len: join(info.nFileSizeHigh, info.nFileSizeLow),
        changed: (
            info.ftLastWriteTime.dwHighDateTime.into(),
            info.ftLastWriteTime.dwLowDateTime.into(),
        ),
    })
}

pub fn file_state(path: &Path) -> io::Result<FileState> {
    state(path, 0)
}

/// The same for a link itself instead of the file it leads to.
pub fn link_state(path: &Path) -> io::Result<FileState> {
    state(path, FILE_FLAG_OPEN_REPARSE_POINT)
}
