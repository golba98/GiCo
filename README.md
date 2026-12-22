# GiCo

GiCo turns plain English into a shell command. It looks at the directory you are
in, checks the command, and runs it only after you approve it.

```text
$ gico "run this project"
  gico › cargo run
         • CLI · hello/hello
         ↵ run · r refine · e edit · c cancel
    Finished `dev` profile [unoptimized + debuginfo] target(s) in 0.21s
     Running `target/debug/hello`
Hello from Rust

$ gico verify "rm -r src"
command: rm -r src
verdict: confirm
[CONFIRM] destructive: recursive deletion of 'src'
       suggestion: verify the target before running
```

Many requests are answered from your project's own files, without a model. For
the rest GiCo uses a small model on your computer, or OpenAI if you choose it.

**Supported systems:** Linux and macOS, on Intel (x86_64) and ARM. **Windows 10 and 11
are in beta**, on x64 and ARM. There GiCo writes, checks and runs PowerShell, and needs
no WSL or Git Bash.

## Install

Download the program for your computer, check it, and put it on your `PATH`.

**Linux**

```sh
name="gico-linux-$(uname -m)"
url=https://github.com/golba98/GiCo/releases/latest/download
curl -fLO "$url/$name.tar.gz"
curl -fLO "$url/SHA256SUMS"
sha256sum --check --ignore-missing SHA256SUMS
tar xzf "$name.tar.gz"
install -Dm755 "$name/gico" ~/.local/bin/gico
gico --version
```

If the shell does not find `gico`, add `~/.local/bin` to your `PATH`.

**macOS**

```sh
name="gico-macos-$(uname -m | sed s/arm64/aarch64/)"
url=https://github.com/golba98/GiCo/releases/latest/download
curl -fLO "$url/$name.tar.gz"
curl -fLO "$url/SHA256SUMS"
shasum -a 256 --check --ignore-missing SHA256SUMS
tar xzf "$name.tar.gz"
mkdir -p ~/.local/bin
cp "$name/gico" ~/.local/bin/gico
echo 'export PATH="$HOME/.local/bin:$PATH"' >> ~/.zshrc
~/.local/bin/gico --version
```

GiCo has no signature from Apple. If you downloaded it with a browser, macOS refuses to
open it. Check the file with `shasum` as above, then allow it:

```sh
xattr -d com.apple.quarantine ~/.local/bin/gico
```

**Windows**, in PowerShell:

```powershell
$cpu = if ($env:PROCESSOR_ARCHITECTURE -eq 'ARM64') { 'aarch64' } else { 'x86_64' }
$name = "gico-windows-$cpu"
$url = 'https://github.com/golba98/GiCo/releases/latest/download'
curl.exe -fLO "$url/$name.zip"
curl.exe -fLO "$url/SHA256SUMS"
$sum = (Get-FileHash "$name.zip").Hash
if (-not (Select-String "$sum  $name.zip" SHA256SUMS)) { throw 'Wrong checksum. Do not use this file.' }
Expand-Archive "$name.zip" .
Copy-Item "$name\gico.exe" "$env:LOCALAPPDATA\Microsoft\WindowsApps"
gico --version
```

The last folder is on the `PATH` of every Windows account. The program is not signed
yet. If you downloaded it with a browser, SmartScreen may say "Windows protected your
PC". Check the file with `Get-FileHash` as above, then choose **More info** and **Run
anyway**, or run `Unblock-File` on the program.

Or build it on any of these systems with Rust 1.91 or newer and a C compiler:

```sh
cargo install --locked --git https://github.com/golba98/GiCo.git --tag v0.5.0 --bin gico
```

## Set up

1. Install [Ollama](https://ollama.com/) and get a model. This small one is GiCo's
   default:

   ```sh
   ollama pull qwen2.5-coder:0.5b
   ```

2. Choose the model and add the hook for your shell. GiCo lists the installed
   models and you pick one:

   ```sh
   gico setup --bash    # or: gico setup --zsh, or on Windows: gico setup --powershell
   ```

3. Open a new terminal and try it:

   ```sh
   gico "list files in this directory"
   ```

The hook adds a few lines to the startup file of your shell: `~/.zshrc`, `~/.bashrc`
(on macOS the file that Bash reads there, `~/.bash_profile`), or the profile of each
installed PowerShell. With it, `gico "go to my Rust project"` changes the directory of
your shell, and GiCo loads the model in the background when you open a terminal. Remove
it with `gico setup --remove-bash`, `--remove-zsh` or `--remove-powershell`.

On Windows, PowerShell may refuse to load any profile. `gico setup --powershell` tells
you if that is so and shows the command that changes it. GiCo never changes it itself.

For tab completion, add one of these to your shell's startup file:

```sh
source <(gico completions bash)              # ~/.bashrc
source <(gico completions zsh)               # ~/.zshrc, after compinit
gico completions fish | source               # ~/.config/fish/config.fish
```

```powershell
gico completions powershell | Out-String | Invoke-Expression   # in $PROFILE
```

For a llama.cpp server with structured output support, start here instead:

```sh
gico --backend llamacpp --endpoint http://127.0.0.1:8080 setup
```

## Use GiCo

| Key | Action |
| --- | --- |
| Enter | Run the command. This works for **valid** and **warning** |
| y | For **confirm**: type the full word `yes` to run the command |
| r | Refine: tell GiCo what to change |
| e | Edit the command. GiCo checks it again |
| c, Escape, Ctrl+C | Cancel |

GiCo checks every command and gives it one of four verdicts:

| Verdict | Meaning | Bash | PowerShell |
| --- | --- | --- | --- |
| **valid** | GiCo found no problem | `cargo test` | `Get-ChildItem -Recurse` |
| **warning** | Read the note first. The command deletes something small, or may not be what you asked for | `rm -r build` | `Remove-Item -Recurse target` |
| **confirm** | The command can destroy data, or GiCo cannot fully check it | `rm -r src` | `Remove-Item -Recurse src` |
| **blocked** | The command cannot work or would be a disaster. GiCo does not run it | `cat missing.txt`, `curl … \| sh` | `Get-Content missing.txt`, `irm … \| iex` |

On Windows, PowerShell's own parser reads each command, and GiCo decides. What GiCo does
not know in PowerShell is **confirm**.

These checks are a safety net and not a sandbox. An approved command runs with your
full rights, so read it before you approve it.

While a command runs, Ctrl+C stops it. On Linux and macOS, Ctrl+Z suspends it (`fg`
continues). If a command fails, GiCo can suggest a correction, which needs a new
approval. On Windows GiCo sees only the exit code of a command, so it asks you what went
wrong. If the output of GiCo is redirected, it prints the suggestion and runs nothing.

```sh
gico "compile and run this C++ project"
gico "what is the default profile described in README.md?"
gico "run this" -- --port 3000       # after --: options for the program
gico "build the project" --dry-run   # show what a model would get, and stop
gico verify "cargo test"             # check a command without running it
gico alias "pixel tools"             # name this project, for use from anywhere
gico help                            # everything else
```

`gico verify` exits with 0 for valid and warning, 3 for confirm and 1 for blocked.

## What leaves your computer

**With Ollama or llama.cpp: nothing.** GiCo talks only to the server address you
set, which is your own computer unless you change it.

**With OpenAI**, if you select it, GiCo sends the following for requests that it
cannot answer by itself. Each time it prints `sent to OpenAI (MODEL)`.

- Your request, and what you type to refine it.
- Facts about the directory: its path, file names, the kind of project, and its build
  and run commands.
- **Parts of files.** If you ask about a file, or if the model asks for one of your
  project's source files, documents or manifests, GiCo sends its first 16 lines.
  The model can also ask for more file names and whether a program is installed.
- After a command fails, the last part of its error output. **GiCo asks first, every
  time.** On Windows it sends the exit code and never the output.

GiCo removes what looks like a password, key or token from all of this, and leaves
out files such as `.env` and private keys. It cannot recognise every secret. Use
`--debug` to see the exact text.

To use OpenAI, save an API key. GiCo keeps it in the Keychain on macOS, in the Credential
Manager on Windows, and in your desktop's keyring on Linux, which needs `secret-tool`.
Or set `OPENAI_API_KEY`.

```sh
gico auth login               # gico auth logout removes the key
gico --backend openai setup
gico usage                    # tokens used, and an estimate of the cost
```

The model is `gpt-6-luna` unless you choose another one with `--model`. Set how long
it thinks with `--reasoning-effort low`. Go back to a local model with
`gico --backend ollama setup`. GiCo never changes the provider by itself.

## Settings

`gico setup` writes `~/.config/gico/config.toml`, or `%APPDATA%\gico\config.toml` on
Windows. The environment variables
`GICO_MODEL`, `GICO_BACKEND`, `GICO_ENDPOINT` and `GICO_BUDGET` take precedence over
the file, and options on the command line over both.

```toml
model = "qwen2.5-coder:0.5b"
backend = "ollama"
endpoint = "http://127.0.0.1:11434"
budget_tokens = 700      # how much of the project a model is told
context_size = 4096
max_tokens = 256
temperature = 0.1
preload = true           # load the model when a terminal opens
idle_seconds = 300       # then unload it after five idle minutes
workspace_roots = []     # more directories with projects, as absolute paths
```

GiCo keeps what it learned about your projects, and the names you gave them, in
`~/.local/share/gico`, or `%LOCALAPPDATA%\gico` on Windows.

To uninstall GiCo, remove the hook (see above), run `gico auth logout`, and delete the
program and these two folders.

## Troubleshooting

Start with `gico status`. It shows the settings in use and tests the connection.

| Problem | What to do |
| --- | --- |
| `Ollama is not running at …` | Start it with `ollama serve`, or on Windows and macOS open the Ollama app. If it runs on another address, use `--endpoint` |
| `The model … is not installed` | Install it with the command in the message, or pick another one with `gico setup` |
| `… did not answer in time` | The model may still be loading. Try again, or use a smaller model |
| `No model is set` | Run `gico setup` |
| The suggestion is wrong | Press `r` and say what to change, or use a larger model. The default model is very small |
| `gico "go to …"` does not change the directory | Install the hook with `gico setup --bash`, `--zsh` or `--powershell` and open a new terminal |
| A request that starts with a dash is an error | Put `--` before it: `gico -- "-v means what?"` |
| GiCo says nothing about the window of a program | On Linux it can check windows only under X11 with `wmctrl` installed, and on macOS not at all |
| `Secret Service unavailable` (Linux) | Install `secret-tool` and unlock the keyring, or set `OPENAI_API_KEY` |

Report other problems in the [issues](https://github.com/golba98/GiCo/issues). For
security problems see [SECURITY.md](SECURITY.md).

## Development

```sh
git clone https://github.com/golba98/GiCo.git
cd GiCo
cargo fmt --check
cargo clippy --locked --all-targets --features bench -- -D warnings
cargo test --locked
```

The tests need no model. They run GiCo in real pseudo-terminals. On Linux and macOS the
tests of the PowerShell checker need PowerShell 7: set `GICO_PWSH` to its path.

`gico-bench` measures how well a model does. It is not part of a normal install:

```sh
cargo run --locked --release --features bench --bin gico-bench -- \
  --model qwen2.5-coder:0.5b --suite legacy
```

The legacy suite has 107 cases and the holdout suite 12. Use
`--suite all --modes full --exec` for both. To run your own cases in isolated
fixtures, use `--manifest cases.json --output results.jsonl`. This needs Linux user
namespaces, Bubblewrap, Python 3 and pexpect.

`--suite powershell` asks every installed model for 68 PowerShell commands and shows how
many are right and how long they took. It runs none of them.

## License

GiCo's original code is available under the [MIT License](LICENSE). It also contains
Apache-2.0 code from OpenAI Codex and an adaptation of MIT-licensed DeepSeek Harness
code. See [NOTICE.md](NOTICE.md) and [licenses/](licenses/).
