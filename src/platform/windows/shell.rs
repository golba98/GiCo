//! Which PowerShell runs a command, and how.

use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::LazyLock;

use super::find_program;
use crate::verify::Dialect;

/// The language of the user's shell.
pub fn dialect() -> Dialect {
    Dialect::PowerShell
}

/// The hook names the PowerShell that GiCo was called from. Without it, the
/// new one comes first. Windows always has the old one.
static HOST: LazyLock<PathBuf> = LazyLock::new(|| {
    let called_from = std::env::var_os("GICO_POWERSHELL")
        .map(PathBuf::from)
        .filter(|path| path.is_absolute() && path.is_file() && is_powershell(path));
    called_from.unwrap_or_else(|| powershells().swap_remove(0))
});

/// Every PowerShell on this computer, the new one first.
pub fn powershells() -> Vec<PathBuf> {
    let windows =
        std::env::var_os("SystemRoot").map_or_else(|| PathBuf::from(r"C:\Windows"), PathBuf::from);
    let old = windows.join(r"System32\WindowsPowerShell\v1.0\powershell.exe");
    let new = find_program(Path::new(r"C:\"), "pwsh");
    new.into_iter().chain([old]).collect()
}

fn is_powershell(path: &Path) -> bool {
    path.file_stem().is_some_and(|name| {
        name.eq_ignore_ascii_case("pwsh") || name.eq_ignore_ascii_case("powershell")
    })
}

/// PowerShell ends with 0 or 1 unless it is told the code of the last program.
/// In version 5.1, a program that writes to a redirected error output counts as
/// failed even if it says that it succeeded.
const EXIT_CODE: &str = "\n\nif ($?) { exit 0 }
if ($LASTEXITCODE) { exit $LASTEXITCODE }
if ($LASTEXITCODE -eq 0 -and $Error.Count -and \
$Error[0].FullyQualifiedErrorId -like 'NativeCommandError*') { exit 0 }
exit 1";

/// The program of the PowerShell that checks and runs commands.
pub fn shell_path() -> PathBuf {
    HOST.clone()
}

/// PowerShell, ready to run one command.
pub fn shell(command: &str) -> Command {
    let mut builder = Command::new(&*HOST);
    builder
        .args(["-NoLogo", "-NoProfile", "-Command"])
        .arg(format!("{command}{EXIT_CODE}"));
    builder
}
