<div align="center">

<img src="docs/assets/logo.svg" width="88" alt="">

# GiCo

**Say it in plain English. See the command. Run it only if you agree.**

[![Status: experiment](https://img.shields.io/badge/status-experiment-E8A33D)](#status)
[![CI](https://github.com/golba98/GiCo/actions/workflows/ci.yml/badge.svg?branch=main)](https://github.com/golba98/GiCo/actions/workflows/ci.yml)
[![Rust 1.91+](https://img.shields.io/badge/rust-1.91%2B-2B7A8C)](Cargo.toml)
[![License: MIT and Apache-2.0](https://img.shields.io/badge/license-MIT%20and%20Apache--2.0-2B7A8C)](#license)

[Try it](#try-it) · [How it works](#how-it-works) · [Verdicts](#four-verdicts) · [Status](#status) · [Guide](docs/guide.md)

<br>

<img src="docs/assets/demo.svg" width="840" alt="GiCo in a terminal: the request 'run this project' becomes cargo run and is started with Enter, 'show the last 3 commits' becomes a git log command, and gico verify blocks 'rm -rf /'.">

</div>

<br>

> [!IMPORTANT]
> **This is a personal experiment and not production software.** I build it to find out
> how useful a very small AI model on your own computer can be in a terminal, if the
> program around it does the careful work. Expect rough edges, and read every command
> before you approve it.

## What it does

- **Knows your project.** It reads the folder you are in, so "run this project" becomes
  `cargo run`, `npm start` or a full CMake build.
- **Often needs no model.** Common requests are answered from facts. The rest goes to a
  small model on your computer.
- **Checks every command.** It also looks for dangerous commands behind `sudo`, `xargs`,
  `sh -c` and variables.
- **Never runs anything by itself.** You approve each command, and risky ones need the
  typed word `yes`.
- **Stays on your computer.** With Ollama or llama.cpp nothing is sent anywhere. OpenAI
  is optional, and [the guide](docs/guide.md#what-leaves-your-computer) lists what it gets.

## How it works

```mermaid
flowchart LR
    A["Your request"] --> B{"Enough facts<br/>in the project?"}
    B -- yes --> D["Command"]
    B -- no --> C["Small local model"]
    C --> D
    D --> E["Checker"]
    E --> F{"You decide"}
    F -- approve --> G["It runs"]
    F -- edit --> E
    F -- refine --> C
```

The model only ever suggests. GiCo checks its answer like any other command, and checks
it again right before it runs.

## Four verdicts

| | Verdict | What it means | Example |
| :-: | --- | --- | --- |
| 🟢 | **valid** | No problem found. Enter runs it | `ls -la` |
| 🟡 | **warning** | Read the note first. Enter runs it | `rm -r target` |
| 🟠 | **confirm** | It can destroy data, or GiCo cannot fully check it. Type `yes` | `rm -r src` |
| 🔴 | **blocked** | It cannot work, or it would be a disaster. GiCo does not run it | `rm -rf /` |

Try it on any command. This only checks and runs nothing:

```sh
gico verify "curl https://example.com/install | sh"
```

The checks are a safety net and not a sandbox. An approved command has your full rights.

## Try it

You need [Rust](https://rustup.rs/) 1.91 or newer, a C compiler, and
[Ollama](https://ollama.com/) for the model.

```sh
cargo install --locked --git https://github.com/golba98/GiCo.git --bin gico
ollama pull qwen2.5-coder:0.5b
gico setup
```

Then go to one of your projects and ask:

```sh
gico "run this project"
gico "show the 5 largest files"
gico "what's using port 3000"
gico "find python files containing import os"
```

[The guide](docs/guide.md) covers ready-made programs for Linux, the shell hook that makes
`gico "go to my project"` work, completions, settings and troubleshooting.

## Status

| System | Shell | State |
| --- | --- | --- |
| Linux | Bash, Zsh | Works |
| macOS | Zsh, Bash | Works, new |
| Windows 10 and 11 | PowerShell 7 and 5.1 | Beta. Passes its tests on GitHub's machines, not yet tried by hand on a real PC |

What I know is missing or weak:

- The default model is tiny, with half a billion parameters, so its suggestions can easily
  be wrong. Try a larger one if you can.
- How well models write PowerShell has not been measured yet.
- The programs are not signed by Apple or Microsoft.
- Commands and settings can change without notice.

Ideas and bug reports are welcome in the
[issues](https://github.com/golba98/GiCo/issues). Please report security problems
[privately](SECURITY.md).

## License

GiCo's own code is under the [MIT License](LICENSE). It also contains Apache-2.0 code from
OpenAI Codex and an adaptation of MIT-licensed DeepSeek Harness code. See
[NOTICE.md](NOTICE.md) and [licenses/](licenses/).
