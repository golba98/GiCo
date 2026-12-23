//! The code that `gico init-zsh`, `init-bash` and `init-powershell` print.

use gico::config::Config;
use gico::llm::Backend;
use gico::shell::Shell;

/// Runs the approved directory change in the calling Zsh process.
const ZSH_HOOK_SNIPPET: &str = r#"# GiCo shell integration (opt-in). Add to ~/.zshrc:
#   eval "$(gico init-zsh)"
if [[ -o interactive && -t 0 && -t 1 && -n "$TTY" && "${GICO_TERMINAL:-}" != "$TTY" ]]; then
  export GICO_TERMINAL="$TTY"
  export GICO_SESSION="$$-$RANDOM-$RANDOM"
  command gico preload </dev/null >/dev/null 2>&1 &!
fi
gico() {
  emulate -L zsh
  local handoff target
  handoff=$(command mktemp -d -- "${TMPDIR:-/tmp}/gico-zsh.XXXXXXXX") || return
  {
    GICO_PREVIOUS_DIR="$OLDPWD" command gico --cd-hook-dir "$handoff" "$@" || return $?
    if [[ -f "$handoff/target" ]]; then
      IFS= read -r -d '' target < "$handoff/target" || return 2
      builtin cd -- "$target" || return $?
      command gico navigation-complete >/dev/null 2>&1
      return 0
    fi
  } always {
    command rm -f -- "$handoff/target"
    command rmdir -- "$handoff"
  }
}
"#;

/// The same for Bash. After Ctrl+Z, Bash goes on with the function at once, so
/// the folder for the hand-off is removed then and not after `fg`.
const BASH_HOOK_SNIPPET: &str = r#"# GiCo shell integration (opt-in). Add to ~/.bashrc:
#   eval "$(gico init-bash)"
if [[ $- == *i* && -t 0 && -t 1 ]]; then
  if [[ "${GICO_TERMINAL:-}" != "$(command tty)" ]]; then
    GICO_TERMINAL=$(command tty)
    export GICO_TERMINAL
    export GICO_SESSION="$$-$RANDOM-$RANDOM"
    (command gico preload </dev/null >/dev/null 2>&1 &)
  fi
fi
gico() {
  local handoff target code
  handoff=$(command mktemp -d -- "${TMPDIR:-/tmp}/gico-bash.XXXXXXXX") || return
  GICO_PREVIOUS_DIR="${OLDPWD:-}" command gico --cd-hook-dir "$handoff" "$@"
  code=$?
  if [[ $code -eq 0 && -f "$handoff/target" ]]; then
    if IFS= read -r -d '' target < "$handoff/target"; then
      builtin cd -- "$target"
      code=$?
      [[ $code -eq 0 ]] && command gico navigation-complete >/dev/null 2>&1
    else
      code=2
    fi
  fi
  command rm -f -- "$handoff/target"
  command rmdir -- "$handoff"
  return "$code"
}
"#;

/// The same for PowerShell. A function around `gico` would lose the first `--`
/// and take `-x=1.2` apart, so this one works through the prompt: GiCo leaves the
/// approved folder in a file, and the next prompt goes there.
const POWERSHELL_HOOK_SNIPPET: &str = r#"# GiCo shell integration (opt-in). Add it to your profile with:
#   gico setup --powershell
$env:GICO_POWERSHELL = (Get-Process -Id $PID).Path
if (-not [Console]::IsInputRedirected -and -not [Console]::IsOutputRedirected -and $env:GICO_TERMINAL -ne "$PID") {
  $env:GICO_TERMINAL = "$PID"
  $env:GICO_SESSION = "$PID-$(Get-Random)-$(Get-Random)"
  $env:GICO_HANDOFF = "$env:LOCALAPPDATA\gico\handoff\$env:GICO_SESSION"
  gico preload --background
  $global:GiCoFolder = $PWD.ProviderPath
  $global:GiCoPrompt = $function:prompt
  function global:prompt {
    $worked = $?
    $code = $global:LASTEXITCODE
    if ([IO.File]::Exists("$env:GICO_HANDOFF\target")) {
      $folder = [IO.File]::ReadAllText("$env:GICO_HANDOFF\target").TrimEnd([char] 0)
      Remove-Item -LiteralPath $env:GICO_HANDOFF -Recurse
      Set-Location -LiteralPath $folder
      if ($?) { gico navigation-complete }
    }
    if ($PWD.ProviderPath -ne $global:GiCoFolder) {
      $env:GICO_PREVIOUS_DIR = $global:GiCoFolder
      $global:GiCoFolder = $PWD.ProviderPath
    }
    $global:LASTEXITCODE = $code
    if (-not $worked) { Write-Error 'failed' -ErrorAction Ignore }
    & $global:GiCoPrompt
  }
}
"#;

/// The line that loads the model early. A cloud model has nothing to load.
pub(crate) fn hook_snippet(shell: Shell) -> String {
    let snippet = match shell {
        Shell::Zsh => ZSH_HOOK_SNIPPET,
        Shell::Bash => BASH_HOOK_SNIPPET,
        Shell::PowerShell => POWERSHELL_HOOK_SNIPPET,
    };
    let cloud = gico::config::path()
        .ok()
        .and_then(|p| Config::load(&p).ok())
        .is_some_and(|c| Backend::parse(&c.backend) == Some(Backend::OpenAiResponses));
    let bash_file = format!("~/{}", Shell::Bash.startup_name());
    snippet
        .lines()
        .filter(|line| !(cloud && line.contains("gico preload")))
        .map(|line| format!("{}\n", line.replace("~/.bashrc", &bash_file)))
        .collect()
}
