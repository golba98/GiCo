//! `gico setup` and `gico status`.

use std::io::IsTerminal;
use std::path::Path;
use std::process::ExitCode;

use gico::config::Config;
use gico::llm::{Backend, LlmClient};
use gico::shell::Shell;
use gico::ui;

use super::{io_error, Cli, Cmd};

pub(crate) fn run(cli: &Cli, mut cfg: Config, path: &Path, mut client: LlmClient) -> ExitCode {
    let setup = matches!(cli.command, Some(Cmd::Setup { .. }));
    println!(
        "config: {} ({})",
        path.display(),
        if path.exists() {
            "present"
        } else {
            "using defaults"
        }
    );
    println!(
        "backend: {} at {}\nmodel: {}",
        cfg.backend, client.endpoint, cfg.model
    );
    if client.backend == Backend::OpenAiResponses {
        println!(
            "Responses API · reasoning {} · output limit {} · local preload disabled",
            cfg.reasoning_effort, cfg.max_tokens
        );
    } else {
        println!(
            "context: {} tokens; output: {}; temperature: {}\npreload: {}; idle: {}s",
            cfg.context_size, cfg.max_tokens, cfg.temperature, cfg.preload, cfg.idle_seconds
        );
    }
    let models = match client.list_models() {
        Ok(models) => models,
        Err(e) => return io_error("provider status", e),
    };
    let model_given = cli.model.is_some() || std::env::var_os("GICO_MODEL").is_some();
    let interactive = std::io::stdin().is_terminal() && std::io::stdout().is_terminal();
    if setup && !model_given && interactive && client.backend != Backend::OpenAiResponses {
        let Some(model) = choose_model(&models, &cfg.model) else {
            return ExitCode::from(2);
        };
        client.model.clone_from(&model);
        cfg.model = model;
    }
    if let Err(error) = cfg.client() {
        return io_error("configuration", error);
    }
    if !models.contains(&cfg.model) {
        if client.backend == Backend::OpenAiResponses {
            return io_error("model access", format!("the OpenAI project does not list {}. Check the API project's model access or use gico --backend openai models.", cfg.model));
        }
        return io_error("model missing", client.not_installed(&cfg.model));
    }
    if client.backend == Backend::Ollama {
        let details = match client.details() {
            Ok(data) => data,
            Err(e) => return io_error("model metadata", e),
        };
        println!(
            "Ollama {} · {} · digest {}",
            details["version"].as_str().unwrap_or("unknown"),
            details["quantization"].as_str().unwrap_or("unknown"),
            details["digest"].as_str().unwrap_or("unknown")
        );
        if details["capabilities"]
            .as_array()
            .is_some_and(|a| !a.iter().any(|v| v == "completion"))
        {
            return io_error(
                "unsupported model",
                "select a local model with completion capability",
            );
        }
    }
    if setup {
        let hooks = match cli.command {
            Some(Cmd::Setup {
                zsh,
                bash,
                powershell: with_powershell,
                ..
            }) => {
                if with_powershell && powershell(true) != ExitCode::SUCCESS {
                    return ExitCode::from(2);
                }
                [(Shell::Zsh, zsh), (Shell::Bash, bash)]
            }
            _ => unreachable!("only setup gets here"),
        };
        for (shell, _) in hooks.into_iter().filter(|(_, wanted)| *wanted) {
            if let Err(e) = gico::shell::configure(shell, true) {
                return io_error("shell configuration", e);
            }
        }
        if let Err(e) = cfg.save(path) {
            return io_error("save settings", e);
        }
        println!("saved: model {} in {}", cfg.model, path.display());
    }
    match client.backend {
        Backend::Ollama => match client.resident_context() {
            Ok(Some(n)) if n == cfg.context_size as u64 => println!("runner: resident"),
            Ok(_) if gico::lifecycle::loading(&cfg) => println!("runner: loading"),
            Ok(Some(n)) => println!(
                "runner: resident with {n} context tokens (configured {})",
                cfg.context_size
            ),
            Ok(None) => println!("runner: installed, unloaded"),
            Err(e) => return io_error("runner status", e),
        },
        Backend::OpenAiResponses => println!("model access: available"),
        Backend::OpenAiCompatible => {
            println!("runner: provider-managed; native preload unavailable")
        }
    }
    ExitCode::SUCCESS
}

/// Add or remove the hook in the profile of every PowerShell.
pub(crate) fn powershell(enable: bool) -> ExitCode {
    let found = match gico::shell::powershells() {
        Ok(found) => found,
        Err(error) => return io_error("shell configuration", error),
    };
    for shell in found {
        match gico::shell::configure_file(Shell::PowerShell, shell.profile.clone(), enable) {
            Ok(path) => println!("Updated {} for {}", path.display(), shell.name),
            Err(error) => return io_error("shell configuration", error),
        }
        if enable && !shell.runs_profiles() {
            println!(
                "{} does not run profiles yet, because its execution policy is {}. GiCo does not \
                 change that. To allow your own scripts, run this in {0}:\n  \
                 Set-ExecutionPolicy -Scope CurrentUser RemoteSigned",
                shell.name, shell.policy
            );
        }
    }
    if enable {
        println!("Open a new terminal to use it.");
    }
    ExitCode::SUCCESS
}

/// Let the user pick an installed model by number or name.
fn choose_model(models: &[String], current: &str) -> Option<String> {
    if models.is_empty() {
        eprintln!("gico: No model is installed. Install one with: ollama pull qwen2.5-coder:0.5b");
        return None;
    }
    println!("installed models:");
    for (at, model) in models.iter().enumerate() {
        let mark = if model == current { "  (current)" } else { "" };
        println!("  {}  {}{mark}", at + 1, ui::safe_inline(model));
    }
    let keep = models.iter().any(|model| model == current);
    loop {
        if keep {
            print!("Model number (Enter keeps {}): ", ui::safe_inline(current));
        } else {
            print!("Model number: ");
        }
        std::io::Write::flush(&mut std::io::stdout()).ok()?;
        let mut answer = String::new();
        if std::io::stdin().read_line(&mut answer).ok()? == 0 {
            return None;
        }
        let answer = answer.trim();
        if answer.is_empty() && keep {
            return Some(current.to_owned());
        }
        let by_number = answer
            .parse::<usize>()
            .ok()
            .and_then(|number| models.get(number.checked_sub(1)?));
        if let Some(model) = by_number.or_else(|| models.iter().find(|model| *model == answer)) {
            return Some(model.clone());
        }
        println!("Type a number from 1 to {}.", models.len());
    }
}
