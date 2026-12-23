//! The checker on the real computer.

use std::cell::RefCell;
use std::path::{Path, PathBuf};
use std::sync::LazyLock;

use super::parser::Parser;
use super::{check, Disk, Kind, Report, World};
use crate::platform;

/// The PowerShell that would run the commands also reads them.
pub static PARSER: LazyLock<Parser> = LazyLock::new(|| Parser::new(platform::shell_path()));

/// Such as `7.6.11` or `5.1.26100.1`.
pub fn version() -> Option<String> {
    PARSER.version().ok()
}

/// Start PowerShell's parser, which takes a moment.
pub fn prepare() {
    let _ = PARSER.version();
}

struct RealDisk {
    cwd: PathBuf,
    /// Folders on other computers that are in use anyway.
    shares: Vec<String>,
    /// Everything that was looked at and exists.
    seen: RefCell<Vec<PathBuf>>,
}

/// `\\server\share`, in lower case.
fn share(path: &str) -> Option<String> {
    let mut parts = path.strip_prefix(r"\\")?.split('\\');
    let (server, share) = (parts.next()?, parts.next()?);
    Some(format!(r"\\{server}\{share}").to_lowercase())
}

impl RealDisk {
    /// Only looking at a file on another computer sends the user's name and a
    /// proof of the password there.
    fn may_look(&self, path: &str) -> bool {
        share(path).is_none_or(|share| self.shares.contains(&share))
    }
}

impl Disk for RealDisk {
    fn kind(&self, path: &str) -> Option<Kind> {
        if !self.may_look(path) {
            return None;
        }
        let metadata = std::fs::metadata(path).ok()?;
        let path = PathBuf::from(path);
        let mut seen = self.seen.borrow_mut();
        if !seen.contains(&path) {
            seen.push(path);
        }
        Some(if metadata.is_dir() {
            Kind::Folder
        } else {
            Kind::File {
                empty: metadata.len() == 0,
            }
        })
    }

    fn real(&self, path: &str) -> Option<String> {
        if !self.may_look(path) {
            return None;
        }
        let path = Path::new(path);
        path.ancestors().find_map(|dir| {
            let real = platform::canonicalize(dir).ok()?;
            let rest = path.strip_prefix(dir).ok()?;
            Some(real.join(rest).to_string_lossy().into_owned())
        })
    }

    fn program(&self, name: &str) -> bool {
        let found = platform::find_program(&self.cwd, name);
        if let Some(path) = &found {
            self.seen.borrow_mut().push(path.clone());
        }
        found.is_some()
    }

    fn process(&self, id: u32) -> bool {
        platform::process_exists(id)
    }
}

fn look(command: &str, cwd: &Path) -> (Report, Vec<PathBuf>) {
    let cwd = platform::normalize(cwd);
    let home = platform::home().unwrap_or_default();
    let (cwd_text, home) = (cwd.to_string_lossy(), home.to_string_lossy());
    let disk = RealDisk {
        shares: [&cwd_text, &home].iter().filter_map(|p| share(p)).collect(),
        cwd: cwd.clone(),
        seen: RefCell::default(),
    };
    let world = World {
        cwd: cwd_text.into_owned(),
        home: home.into_owned(),
        variable: &|name| std::env::var(name).ok(),
        disk: &disk,
    };
    let report = check(command, &world, &PARSER);
    (report, disk.seen.into_inner())
}

/// Check `command` against the real files.
pub fn verify(command: &str, cwd: &Path) -> Report {
    look(command, cwd).0
}

/// The existing files that a command names, with their real location.
pub fn existing_paths(command: &str, cwd: &Path) -> Vec<(PathBuf, PathBuf)> {
    look(command, cwd)
        .1
        .into_iter()
        .filter_map(|path| {
            let real = platform::canonicalize(&path).ok()?;
            Some((path, real))
        })
        .collect()
}
