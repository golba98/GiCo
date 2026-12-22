//! Manage only GiCo's marked block in a shell's startup file.
use crate::platform::{self, System, SYSTEM};
use std::{
    fs,
    io::{self, Write},
    path::{Path, PathBuf},
};

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Shell {
    Zsh,
    Bash,
    PowerShell,
}

impl Shell {
    /// The user's login shell, or Zsh if it has no GiCo hook.
    pub fn current() -> Self {
        if SYSTEM == System::Windows {
            return Self::PowerShell;
        }
        match std::env::var_os("SHELL") {
            Some(path) if std::path::Path::new(&path).ends_with("bash") => Self::Bash,
            _ => Self::Zsh,
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            Self::Zsh => "zsh",
            Self::Bash => "bash",
            Self::PowerShell => "powershell",
        }
    }

    fn line(self) -> &'static str {
        match self {
            Self::Zsh => "(( $+commands[gico] )) && eval \"$(command gico init-zsh)\"",
            Self::Bash => "type -P gico >/dev/null && eval \"$(command gico init-bash)\"",
            Self::PowerShell => "if (Get-Command gico -CommandType Application -ErrorAction Ignore) { gico init-powershell | Out-String | Invoke-Expression }",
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
            // PowerShell says itself where its profile is.
            (Self::PowerShell, _) => &["profile.ps1"],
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

/// A startup file as text, and how to write it back unchanged. PowerShell takes
/// UTF-16, UTF-8 and the letters of the country.
struct Contents {
    text: String,
    form: Form,
}

#[derive(Clone, Copy)]
enum Form {
    Utf8,
    Utf16,
    /// Every byte is kept as one character.
    Bytes,
}

impl Contents {
    fn read(path: &Path, shell: Shell) -> io::Result<Self> {
        let bytes = match fs::read(path) {
            Ok(bytes) => bytes,
            Err(e) if e.kind() == io::ErrorKind::NotFound => Vec::new(),
            Err(e) => return Err(e),
        };
        let (text, form) = match bytes.strip_prefix(b"\xff\xfe") {
            Some(units) if shell == Shell::PowerShell => {
                let (units, _) = units.as_chunks();
                let units: Vec<u16> = units.iter().map(|&u| u16::from_le_bytes(u)).collect();
                (String::from_utf16(&units).ok(), Form::Utf16)
            }
            _ => (String::from_utf8(bytes.clone()).ok(), Form::Utf8),
        };
        match text {
            Some(text) => Ok(Self { text, form }),
            None if shell == Shell::PowerShell => Ok(Self {
                text: bytes.into_iter().map(char::from).collect(),
                form: Form::Bytes,
            }),
            None => Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "stream did not contain valid UTF-8",
            )),
        }
    }

    fn bytes(form: Form, text: &str) -> Vec<u8> {
        match form {
            Form::Utf8 => text.into(),
            Form::Utf16 => [0xfeff]
                .into_iter()
                .chain(text.encode_utf16())
                .flat_map(u16::to_le_bytes)
                .collect(),
            // The block that GiCo adds has only plain letters.
            Form::Bytes => text.chars().map(|c| c as u8).collect(),
        }
    }
}

pub fn configure(shell: Shell, enable: bool) -> io::Result<PathBuf> {
    configure_file(shell, shell.startup_file()?, enable)
}

/// Add or remove GiCo's block in this startup file.
pub fn configure_file(shell: Shell, file: PathBuf, enable: bool) -> io::Result<PathBuf> {
    let line = shell.line();
    let path = if file.exists() {
        crate::platform::canonicalize(&file)?
    } else {
        file
    };
    let parent = path
        .parent()
        .ok_or_else(|| io::Error::other("invalid shell config location"))?;
    if shell == Shell::PowerShell {
        if !enable && !path.exists() {
            return Ok(path);
        }
        // Windows makes this folder only when somebody needs it.
        fs::create_dir_all(parent)?;
    }
    let lock = platform::open_private(&parent.join(format!(".gico-{}.lock", shell.name())))?;
    lock.lock()?;
    let Contents { text: old, form } = Contents::read(&path, shell)?;
    // Some editors change all ends of lines to those of Windows.
    let end = if shell == Shell::PowerShell && old.contains("\r\n") {
        "\r\n"
    } else {
        "\n"
    };
    let block = format!("{BEGIN}{end}{line}{end}{END}{end}");
    if old.contains(BEGIN) && !old.contains(&block) {
        return Err(io::Error::other(
            "edited GiCo startup block; preserve it and check the marker lines",
        ));
    }
    let legacy = format!("{LEGACY}\n{line}\n");
    let mut next = old.replace(&block, "").replace(&legacy, "");
    if enable && !next.lines().any(|l| l.trim() == line) {
        if !next.is_empty() && !next.ends_with('\n') {
            next.push_str(end);
        }
        next.push_str(&block);
    }
    if old != next {
        let mut tmp = tempfile::NamedTempFile::new_in(parent)?;
        platform::copy_permissions(&path, tmp.as_file())?;
        tmp.write_all(&Contents::bytes(form, &next))?;
        tmp.as_file().sync_all()?;
        platform::replace(tmp, &path)?;
    }
    drop(lock);
    if shell == Shell::PowerShell {
        // The folder belongs to the user, who may look into it.
        let _ = fs::remove_file(parent.join(".gico-powershell.lock"));
    }
    Ok(path)
}

/// One installed PowerShell. Each version has a profile of its own.
pub struct PowerShell {
    pub name: String,
    pub profile: PathBuf,
    /// Such as `Restricted`, which does not let a profile run.
    pub policy: String,
}

impl PowerShell {
    pub fn runs_profiles(&self) -> bool {
        !["restricted", "allsigned"].contains(&self.policy.to_lowercase().as_str())
    }
}

/// Ask every PowerShell on this computer where its profile is. OneDrive may
/// have moved the folder.
pub fn powershells() -> io::Result<Vec<PowerShell>> {
    let hosts = platform::powershells();
    if hosts.is_empty() {
        return Err(io::Error::other(
            "GiCo works with PowerShell only on Windows",
        ));
    }
    let ask = |host: &PathBuf| {
        let output = std::process::Command::new(host)
            .args(["-NoLogo", "-NoProfile", "-NonInteractive", "-Command"])
            .arg(
                "[Console]::OutputEncoding = [Text.UTF8Encoding]::new(); \
                 $PROFILE.CurrentUserAllHosts; \"$(Get-ExecutionPolicy)\"; \
                 \"$($PSVersionTable.PSVersion)\"",
            )
            // PowerShell 7 leaves its own modules here, which 5.1 cannot load.
            .env_remove("PSModulePath")
            .stdin(std::process::Stdio::null())
            .output()?;
        let text = String::from_utf8_lossy(&output.stdout);
        // Version 5.1 may put a mark for UTF-8 in front.
        let mut lines = text.trim_start_matches('\u{feff}').lines().map(str::trim);
        let (profile, policy, version) = (lines.next(), lines.next(), lines.next());
        match (profile, policy, version) {
            (Some(profile), Some(policy), Some(version)) if Path::new(profile).is_absolute() => {
                Ok(PowerShell {
                    name: format!("PowerShell {version}"),
                    profile: profile.into(),
                    policy: policy.into(),
                })
            }
            _ => Err(io::Error::other(format!(
                "{} did not say where its profile is",
                host.display()
            ))),
        }
    };
    hosts.iter().map(ask).collect()
}
