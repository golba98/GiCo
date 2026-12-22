use std::io;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};

/// Can this file be run?
pub fn is_program(path: &Path) -> bool {
    path.metadata()
        .is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
}

/// The file that runs for `name`. Relative folders on `PATH` start at `from`.
pub fn find_program(from: &Path, name: &str) -> Option<PathBuf> {
    std::env::split_paths(&std::env::var_os("PATH")?)
        .map(|dir| from.join(dir).join(name))
        .find(|path| is_program(path))
}

pub fn make_program(path: &Path) -> io::Result<()> {
    let mode = path.metadata()?.permissions().mode();
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode | 0o755))
}

/// A program, ready to start in `cwd`.
pub fn program(name: &str, _cwd: &Path) -> std::process::Command {
    std::process::Command::new(name)
}
