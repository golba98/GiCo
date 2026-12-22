//! GiCo's own files, which only the user may read, and what identifies a file.

use std::fs::{File, Metadata, OpenOptions, Permissions};
use std::io;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};

/// The path without symlinks.
pub fn canonicalize(path: &Path) -> io::Result<PathBuf> {
    path.canonicalize()
}

pub fn create_private_dir(dir: &Path) -> io::Result<()> {
    std::fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(dir)
}

/// Open a file of our own, for example to lock it. Creates it if needed and
/// refuses a symlink, which could lead to somebody else's file.
pub fn open_private(path: &Path) -> io::Result<File> {
    OpenOptions::new()
        .create(true)
        .truncate(false)
        .read(true)
        .write(true)
        .mode(0o600)
        .custom_flags(libc::O_NOFOLLOW)
        .open(path)
}

/// Create a file that must not exist yet.
pub fn create_private(path: &Path) -> io::Result<File> {
    OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .custom_flags(libc::O_NOFOLLOW)
        .open(path)
}

/// Open somebody else's file for reading, but no symlink, and without waiting
/// if it is a pipe.
pub fn open_to_read(path: &Path) -> io::Result<File> {
    OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(path)
}

/// Put a finished file in the place of `path` in one step.
pub fn replace(file: tempfile::NamedTempFile, path: &Path) -> io::Result<()> {
    file.persist(path)?;
    Ok(())
}

/// A real folder that belongs to the user and that nobody else can open.
pub fn is_private_dir(dir: &Path) -> io::Result<bool> {
    let metadata = std::fs::symlink_metadata(dir)?;
    Ok(metadata.is_dir()
        && metadata.uid() == unsafe { libc::geteuid() }
        && metadata.mode() & 0o077 == 0)
}

/// Give a new file the permissions of the one it will replace, or private ones.
pub fn copy_permissions(from: &Path, to: &File) -> io::Result<()> {
    let mode = std::fs::metadata(from).map_or(0o600, |m| m.permissions().mode());
    to.set_permissions(Permissions::from_mode(mode))
}

/// A path exactly as the shell hook has to receive it.
pub fn path_bytes(path: &Path) -> io::Result<Vec<u8>> {
    Ok(path.as_os_str().as_bytes().to_vec())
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
    /// Seconds and nanoseconds.
    pub changed: (i64, i64),
}

impl FileState {
    fn new(metadata: &Metadata) -> Self {
        Self {
            id: FileId {
                volume: metadata.dev(),
                index: metadata.ino(),
            },
            is_file: metadata.is_file(),
            len: metadata.len(),
            changed: (metadata.ctime(), metadata.ctime_nsec()),
        }
    }
}

pub fn file_state(path: &Path) -> io::Result<FileState> {
    Ok(FileState::new(&path.metadata()?))
}

/// The same for a symlink itself instead of the file it leads to.
pub fn link_state(path: &Path) -> io::Result<FileState> {
    Ok(FileState::new(&path.symlink_metadata()?))
}
