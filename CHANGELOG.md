# Changelog

## 0.5.0 - 2026-12-22

GiCo now runs on macOS and, as a **beta**, on Windows. Nothing changes on Linux apart
from the two fixes below.

### Added: macOS

- Ready-made programs for Apple Silicon and Intel.
- The commands GiCo writes work with the tools of macOS, for example for the largest
  files, ports, memory and recent errors, and Homebrew installs packages.
- The checker knows the system folders of macOS under all of their names, that the disk
  ignores case, and programs such as `caffeinate`, `osascript`, `diskutil` and
  `defaults`.
- The OpenAI key is kept in the Keychain.
- `gico setup --bash` uses the startup file that Bash reads on macOS.

### Added: Windows (beta)

- Ready-made programs for x64 and ARM. They need PowerShell 7 or Windows PowerShell 5.1,
  and no WSL, Git Bash or Cygwin.
- GiCo writes, checks and runs PowerShell. Each command is read by PowerShell's own
  parser, and everything GiCo does not know needs a typed `yes`.
- `gico setup --powershell`, `gico init-powershell` and completions for PowerShell.
- The OpenAI key is kept in the Credential Manager.
- Projects with Visual Studio builds of CMake, .NET, `gradlew.bat` and `mvnw.cmd`.
- GiCo cannot read the errors of a command there. After a failure it shows the exit code
  and asks what went wrong.

### Fixed on every system

- `mv -t FOLDER ~` moves your home folder and was called valid. It is blocked now.
- `jq --arg NAME VALUE`, which GiCo writes itself, was blocked.

## 0.4.0 - 2026-12-22

This release covers everything since 0.1.2. Versions 0.2.0 and 0.3.0 were never
released.

### Changed: read this before you upgrade

- There is a new verdict, **confirm**, for commands that can destroy data or that
  GiCo cannot fully check. Press `y` and type the full word `yes` to run them.
  Enter does nothing. `gico verify` exits with code 3 for this verdict.
- Approved commands have no time limit any more. The limit was one hour. Set one
  with `--exec-timeout SECONDS`.
- A command that does not seem to match the request gets a warning. It used to be
  blocked.
- `gico-bench` is no longer installed with GiCo. Build it with
  `--features bench`.
- GiCo needs Rust 1.91 or newer to build.

### Added

- Ready-made programs for Linux on x86_64 and aarch64, with checksums.
- `gico setup` lists the installed models and lets you pick one.
- A shell hook for Bash: `gico setup --bash` and `gico init-bash`. Both shells
  have an option to remove it again.
- Tab completions: `gico completions bash`, `zsh` or `fish`.
- Options also work after the request: `gico "list files" --dry-run`. Use `--` to
  end them.
- Requests may start with the name of a subcommand: `gico status of my repo`.
- Support for the OpenAI Responses API, with the key in the desktop's keyring
  (`gico auth login`) and usage counters (`gico usage`).
- `gico status` and `gico preload`, and a setting for how long Ollama keeps the
  model in memory.
- Project names: `gico alias NAME`, then use the name in requests from any
  directory.
- Answers to questions about the project, based on its own files.
- After a command fails, GiCo can suggest a correction. It needs a new approval.
- Launching the programs of a project, also from vague requests such as "show me
  the GUI in this Rust build".

### Privacy

- Passwords, keys and tokens are removed from everything a model is sent: your
  request, project facts, file excerpts and error output.
- GiCo shows `sent to OpenAI (MODEL)` when it used the cloud, and asks before it
  sends the error output of a command there. `--debug` shows the exact text.
- Files are hidden from the model by whole words, so `tokenizer.rs` is visible and
  `api-token.txt` is not. `config.json` is hidden only in `.docker`.

### Fixed: running commands

- Commands get a real terminal: colours, progress bars, `less`, `vim`, `htop` and
  password prompts work, and they notice when the window is resized.
- Ctrl+Z suspends an approved command and `fg` continues it.
- Ctrl+C and the time limit let a command clean up for five seconds before it is
  killed. A second Ctrl+C kills it at once.
- A command that cannot be started no longer leaves the shell without a terminal.
- GiCo no longer reports "window unverified" where it cannot list windows, such as
  under Wayland or without `wmctrl`.

### Fixed: checking commands

- Common commands are no longer blocked: numbered redirects, `$(...)` in quotes,
  `<(...)`, loops, `if` and `case`, output files that do not exist yet, and
  options that take a value.
- Destructive commands are found behind `sudo`, `env`, `xargs`, `sh -c`, `eval`
  and variable assignments, and in paths such as `/usr/../`.
- A file name that does not exist is compared with similar names only where the
  command needs an existing file.
- Deeply nested commands no longer crash GiCo.

### Fixed: understanding requests

- GiCo answers without the model only if it understands every word of a request.
  "Build me a website" no longer runs the project's build.
- Requests with accents, emoji or other non-ASCII characters no longer crash.
- "How do I install X" is a question and no longer installs X.
- Install requests accept several packages. The commands for `pacman` and `apk`
  are correct.
- Test, clean and install use the targets that the project really has.

### Fixed: first use

- Separate messages with a next step for "Ollama is not running", "the model is
  not installed" and "no answer in time".
- `gico --backend llamacpp models` works before a model is chosen.

### Security

- Updated `serde_json` (RUSTSEC-2026-0649, RUSTSEC-2026-0650, RUSTSEC-2026-0659)
  and `url` (RUSTSEC-2026-0592), and replaced withdrawn versions of `serde_core`,
  `serde_derive` and `pin-project-lite`.
- The switch that replaces the model's answer in tests is left out of release
  builds.

## 0.1.2 - 2026-11-17

First public version.
