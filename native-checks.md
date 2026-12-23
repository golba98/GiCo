# Checks by hand for macOS and Windows

GitHub's machines run every test on Linux, macOS (both processors) and Windows (both
processors, both PowerShell versions). This list has only what needs a person: real
windows, system dialogs, and models. Nothing here has been confirmed yet, unless it says
so.

**Run dangerous commands only through `gico verify`, which runs nothing.**

## Before you start

Get the program from the pull request: open **Checks**, then **Packages**, and download
the file for your computer under **Artifacts**. Or build it with
`cargo build --release --bin gico`.

Several checks say **run with GiCo: `X`**. That means:

1. `gico "list files"`
2. Press `e`, replace the command with `X`, press Enter.
3. Press Enter to run it. If GiCo says *confirm*, press `y` and type `yes`.

## macOS

In Terminal, and the first four also in one other terminal app (iTerm2, VS Code, …).

| # | Do this | Expected |
| --- | --- | --- |
| M1 | `gico setup --zsh`, open a new window, `gico "go to downloads"`, Enter | The shell is in `~/Downloads`. `gico setup --remove-zsh` leaves `~/.zshrc` as it was |
| M2 | Run with GiCo: `sudo -k; sudo ls` | The password prompt appears, the password stays invisible, the files are listed |
| M3 | Run with GiCo: `vim`. Make the window larger and smaller. Leave with `:q` | vim always fills the window. Afterwards the shell shows what you type |
| M4 | Run with GiCo: `top`. Press Ctrl+Z, then type `fg`, then press `q` | The shell comes back, `top` continues, and it ends normally |
| M5 | `gico auth login`, enter `test-key-only`. Then `gico --backend openai status` | No key is shown. The status says that OpenAI refuses the key |
| M6 | Replace `gico` with another build of it, then `gico --backend openai status` | macOS asks if `gico` may use the key. **Allow** works, **Deny** gives a clear message |
| M7 | `gico auth logout`, then search for `gico` in Keychain Access | There is no entry |
| M8 | Download the file with Safari, unpack it, start `gico` | macOS refuses. After the `xattr` command from `docs/guide.md` it starts |

Already done on an Apple Silicon Mac through a pseudo-terminal: `vim`, `less`, `git log`,
`top`, resizing, Ctrl+Z with `fg`, Ctrl+C, and the Zsh hook. M1, M3 and M4 repeat this
in a real window.

## Windows

Use Windows Terminal with PowerShell 7 and with Windows PowerShell 5.1. Repeat W3 to W9
in the old console window (start `conhost powershell`) and in the terminal of VS Code.

| # | Do this | Expected |
| --- | --- | --- |
| W1 | Install GiCo with the commands in `docs/guide.md` | `gico --version` answers. No warning |
| W2 | Download the zip with a browser, unpack it, double-click `gico.exe` | SmartScreen may warn. **More info**, **Run anyway** works |
| W3 | `gico setup --powershell`, open a new window, `gico "go to downloads"`, Enter | The prompt is in Downloads. If scripts are switched off, GiCo explains it and changes nothing |
| W4 | Run with GiCo: `git log`, then `vim` or `edit`, then `python` | Each can be used normally, also after the window is resized |
| W5 | In a web project, run with GiCo: `npm run dev`. Press Ctrl+C | The server stops, the prompt comes back, and the port is free |
| W6 | Run with GiCo: `python -c "import signal,time; signal.signal(signal.SIGINT, signal.SIG_IGN); time.sleep(60)"`. Press Ctrl+C once, then again | The first press does nothing visible. The second one ends it at once. PowerShell stays open |
| W7 | Run with GiCo: `cmd /c exit 3` | `exited with code 3`, and GiCo asks what went wrong |
| W8 | Run with GiCo: `cargo build` in a large project | The progress bar moves in one line and has its colours |
| W9 | Run with GiCo: `Write-Output 'é 日本 🦀'`, then type `é` at the prompt | The text is correct. `[Console]::OutputEncoding` is the same as before GiCo |
| W10 | Run with GiCo: `notepad`, and leave it open. Close the terminal | Notepad stays open |
| W11 | In 5.1 with the hook, run with GiCo: `$PSVersionTable.PSVersion`. The same in 7 | Each window uses its own version |
| W12 | If your Documents folder is in OneDrive: `gico setup --powershell` | The hook is in the profile that `$PROFILE.CurrentUserAllHosts` names |
| W13 | `gico auth login`, enter `test-key-only`, open Credential Manager, then `gico auth logout` | The entry for `gico` appears and is gone afterwards |
| W14 | `& "$env:ProgramFiles\Windows Defender\MpCmdRun.exe" -Scan -ScanType 3 -File (Get-Command gico).Source` | `found no threats` |
| W15 | `gico setup --remove-powershell` | Both profiles are as they were before W3 |

## Models

No model has been measured with GiCo on macOS or Windows. This needs Ollama and the
source code.

| # | Do this | Expected |
| --- | --- | --- |
| B1 | On Windows: `cargo run --release --features bench --bin gico-bench -- --suite powershell` | A table with the pass rate and speed of every installed model. Try `qwen2.5-coder` with 0.5b, 1.5b, 3b and 7b |
| B2 | On macOS: `cargo run --release --features bench --bin gico-bench -- --suite legacy`, on `main` and on `native` | The same pass rate or better. Some cases ask for Linux tools and fail on both |

On a Mac or Linux, B1 also works if `GICO_PWSH` is the path of PowerShell 7.

**The default model for Windows.** GiCo's default has half a billion parameters and saw far
more Bash than PowerShell, so it will probably do badly in B1. Until that is measured,
the suggestion is `qwen2.5-coder:3b` on Windows. The default has not been changed.
