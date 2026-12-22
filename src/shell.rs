//! Manage only GiCo's marked block in a shell's startup file.
use std::{
    fs,
    io::{self, Write},
    os::unix::fs::{OpenOptionsExt, PermissionsExt},
    path::PathBuf,
};

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Shell {
    Zsh,
    Bash,
}

impl Shell {
    /// The user's login shell, or Zsh if it has no GiCo hook.
    pub fn current() -> Self {
        match std::env::var_os("SHELL") {
            Some(path) if std::path::Path::new(&path).ends_with("bash") => Self::Bash,
            _ => Self::Zsh,
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            Self::Zsh => "zsh",
            Self::Bash => "bash",
        }
    }

    fn line(self) -> &'static str {
        match self {
            Self::Zsh => "(( $+commands[gico] )) && eval \"$(command gico init-zsh)\"",
            Self::Bash => "type -P gico >/dev/null && eval \"$(command gico init-bash)\"",
        }
    }

    fn startup_file(self) -> io::Result<PathBuf> {
        let zdotdir = std::env::var_os("ZDOTDIR").filter(|_| self == Self::Zsh);
        let folder = zdotdir
            .map(PathBuf::from)
            .unwrap_or(crate::platform::home()?);
        Ok(folder.join(format!(".{}rc", self.name())))
    }
}

const BEGIN: &str = "# >>> GiCo interactive shell >>>";
const END: &str = "# <<< GiCo interactive shell <<<";
const LEGACY: &str = "# Apply approved GiCo directory changes in this shell.";

pub fn configure(shell: Shell, enable: bool) -> io::Result<PathBuf> {
    let line = shell.line();
    let file = shell.startup_file()?;
    let path = if file.exists() {
        file.canonicalize()?
    } else {
        file
    };
    let parent = path
        .parent()
        .ok_or_else(|| io::Error::other("invalid shell config location"))?;
    let lock = fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .mode(0o600)
        .custom_flags(libc::O_NOFOLLOW)
        .open(parent.join(format!(".gico-{}.lock", shell.name())))?;
    lock.lock()?;
    let old = match fs::read_to_string(&path) {
        Ok(v) => v,
        Err(e) if e.kind() == io::ErrorKind::NotFound => String::new(),
        Err(e) => return Err(e),
    };
    let block = format!("{BEGIN}\n{line}\n{END}\n");
    if old.contains(BEGIN) && !old.contains(&block) {
        return Err(io::Error::other(
            "edited GiCo startup block; preserve it and check the marker lines",
        ));
    }
    let legacy = format!("{LEGACY}\n{line}\n");
    let mut next = old.replace(&block, "").replace(&legacy, "");
    if enable && !next.lines().any(|l| l.trim() == line) {
        if !next.is_empty() && !next.ends_with('\n') {
            next.push('\n');
        }
        next.push_str(&block);
    }
    if old != next {
        let mut tmp = tempfile::NamedTempFile::new_in(parent)?;
        let mode = fs::metadata(&path).map_or(0o600, |m| m.permissions().mode());
        tmp.as_file()
            .set_permissions(fs::Permissions::from_mode(mode))?;
        tmp.write_all(next.as_bytes())?;
        tmp.as_file().sync_all()?;
        tmp.persist(&path)?;
    }
    Ok(path)
}
