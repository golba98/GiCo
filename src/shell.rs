//! Manage only GiCo's marked block in a shell's startup file.
use crate::platform::{self, System, SYSTEM};
use std::{
    fs,
    io::{self, Write},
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
        let folder = zdotdir.map(PathBuf::from).unwrap_or(platform::home()?);
        let files = self.startup_files();
        let with_hook = files.iter().find(|name| {
            fs::read_to_string(folder.join(name)).is_ok_and(|text| text.contains(BEGIN))
        });
        let existing = || files.iter().find(|name| folder.join(name).exists());
        let name = with_hook.or_else(existing).unwrap_or(&files[0]);
        Ok(folder.join(name))
    }

    /// The files this shell may read in a new terminal, in its own order. It
    /// reads only the first one that exists.
    fn startup_files(self) -> &'static [&'static str] {
        match (self, SYSTEM) {
            (Self::Zsh, _) => &[".zshrc"],
            // Terminal on a Mac starts a login shell.
            (Self::Bash, System::MacOs) => &[".bash_profile", ".bash_login", ".profile"],
            (Self::Bash, _) => &[".bashrc"],
        }
    }

    /// The file that instructions name.
    pub fn startup_name(self) -> &'static str {
        self.startup_files()[0]
    }
}

const BEGIN: &str = "# >>> GiCo interactive shell >>>";
const END: &str = "# <<< GiCo interactive shell <<<";
const LEGACY: &str = "# Apply approved GiCo directory changes in this shell.";

pub fn configure(shell: Shell, enable: bool) -> io::Result<PathBuf> {
    let line = shell.line();
    let file = shell.startup_file()?;
    let path = if file.exists() {
        crate::platform::canonicalize(&file)?
    } else {
        file
    };
    let parent = path
        .parent()
        .ok_or_else(|| io::Error::other("invalid shell config location"))?;
    let lock = platform::open_private(&parent.join(format!(".gico-{}.lock", shell.name())))?;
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
        platform::copy_permissions(&path, tmp.as_file())?;
        tmp.write_all(next.as_bytes())?;
        tmp.as_file().sync_all()?;
        platform::replace(tmp, &path)?;
    }
    Ok(path)
}
