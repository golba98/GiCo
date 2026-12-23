//! gico - context-aware local AI terminal assistant.
//!
//! Minimal interface:
//!   gico "find all cpp files"
//!     gico › find . -type f -name '*.cpp'
//!            ↵ run · r refine · e edit · c cancel

mod cli;

use std::process::ExitCode;

use clap::CommandFactory;
use cli::hooks::hook_snippet;
use cli::report::{print_context, print_report};
use cli::request::run_request;
use cli::{io_error, parse_command_line, AuthAction, Cli, Cmd, Completion};
use gico::config::Config;
use gico::context::{ContextEngine, EngineConfig};
use gico::llm::Backend;
use gico::shell::Shell;
use gico::verify::{self, Verdict};

fn main() -> ExitCode {
    let cli = parse_command_line().unwrap_or_else(|error| error.exit());
    if matches!(cli.command, Some(Cmd::NavigationComplete)) {
        if let Ok(cwd) = std::env::current_dir() {
            gico::context::registry::remember(&cwd);
        }
        return ExitCode::SUCCESS;
    }
    // Allow shell startup and version discovery even if the config needs repair.
    match cli.command {
        Some(Cmd::InitZsh) => {
            print!("{}", hook_snippet(Shell::Zsh));
            return ExitCode::SUCCESS;
        }
        Some(Cmd::InitBash) => {
            print!("{}", hook_snippet(Shell::Bash));
            return ExitCode::SUCCESS;
        }
        Some(Cmd::InitPowershell) => {
            print!("{}", hook_snippet(Shell::PowerShell));
            return ExitCode::SUCCESS;
        }
        Some(Cmd::Completions { shell }) => {
            use clap_complete::{generate, shells};
            // The Bash generator offers hidden commands and options too. In Zsh
            // the free text of a request would hide the options of a subcommand.
            let all = Cli::command();
            let options = all
                .get_arguments()
                .filter(|a| !a.is_hide_set() && !a.is_positional());
            let commands = all.get_subcommands().filter(|c| !c.is_hide_set());
            let mut command = clap::Command::new("gico")
                .version(env!("CARGO_PKG_VERSION"))
                .args(options.cloned())
                .subcommands(commands.cloned());
            let out = &mut std::io::stdout();
            match shell {
                Completion::Bash => generate(shells::Bash, &mut command, "gico", out),
                Completion::Zsh => generate(shells::Zsh, &mut command, "gico", out),
                Completion::Fish => generate(shells::Fish, &mut command, "gico", out),
                Completion::Powershell => generate(shells::PowerShell, &mut command, "gico", out),
            }
            return ExitCode::SUCCESS;
        }
        Some(Cmd::Setup {
            remove_powershell: true,
            ..
        }) => return cli::setup::powershell(false),
        Some(Cmd::Setup {
            remove_zsh,
            remove_bash,
            ..
        }) if remove_zsh || remove_bash => {
            for (shell, wanted) in [(Shell::Zsh, remove_zsh), (Shell::Bash, remove_bash)] {
                if wanted {
                    match gico::shell::configure(shell, false) {
                        Ok(path) => println!("Updated {}", path.display()),
                        Err(error) => return io_error("shell configuration", error),
                    }
                }
            }
            return ExitCode::SUCCESS;
        }
        _ => {}
    }
    if let Some(Cmd::Auth { ref action }) = cli.command {
        return match match action {
            AuthAction::Login => gico::auth::login(),
            AuthAction::Logout => gico::auth::logout(),
        } {
            Ok(()) => {
                println!("GiCo OpenAI {} entry updated.", gico::platform::KEY_STORE);
                ExitCode::SUCCESS
            }
            Err(e) => io_error("authentication", e),
        };
    }
    let path = match cli
        .config
        .clone()
        .map(Ok)
        .unwrap_or_else(gico::config::path)
    {
        Ok(path) => path,
        Err(e) => return io_error("config location", e),
    };
    let mut cfg = match Config::load(&path) {
        Ok(cfg) => cfg,
        Err(e) => return io_error("configuration", e),
    };
    if let Some(value) = &cli.backend {
        cfg.select_backend(value);
    }
    if let Some(value) = &cli.reasoning_effort {
        cfg.reasoning_effort.clone_from(value);
    }
    if let Some(value) = &cli.model {
        cfg.model.clone_from(value);
    }
    if let Some(value) = &cli.endpoint {
        cfg.endpoint.clone_from(value);
    }
    if let Some(value) = cli.budget {
        cfg.budget_tokens = value;
    }
    if let Some(value) = cli.temperature {
        cfg.temperature = value;
    }
    if let Some(value) = cli.max_tokens {
        cfg.max_tokens = value;
    }
    let client = match cli.command {
        Some(Cmd::Models | Cmd::Setup { .. }) => cfg.client_without_model(),
        _ => cfg.client(),
    };
    let mut client = match client {
        Ok(c) => c,
        Err(e) => return io_error("configuration", e),
    };
    client.debug = cli.debug;
    let budget = cfg.budget_tokens;
    let engine_cfg = EngineConfig {
        budget_tokens: budget,
        cache_dir: if cli.no_cache {
            None
        } else {
            cli.cache_dir.clone().or(Some(gico::platform::cache_dir()))
        },
        ..Default::default()
    };
    let engine = ContextEngine::new(engine_cfg);

    match cli.command {
        Some(Cmd::NavigationComplete) => unreachable!("handled before config"),
        Some(Cmd::Usage) => match gico::usage::read() {
            Ok(t) => {
                println!(
                    "{}",
                    serde_json::to_string_pretty(&t).expect("usage counters")
                );
                ExitCode::SUCCESS
            }
            Err(e) => io_error("usage totals", e),
        },
        Some(Cmd::Auth { .. }) => unreachable!("handled before loading configuration"),
        Some(Cmd::Context { json }) => {
            let ctx = engine.collect("").unwrap_or_else(|e| {
                eprintln!("gico: error collecting context: {e}");
                std::process::exit(2);
            });
            if json || cli.json {
                println!("{}", serde_json::to_string_pretty(&ctx).unwrap());
            } else {
                print_context(&ctx);
            }
            ExitCode::SUCCESS
        }
        Some(Cmd::InitZsh | Cmd::InitBash | Cmd::InitPowershell | Cmd::Completions { .. }) => {
            unreachable!("handled before config")
        }
        Some(Cmd::Alias { name }) => {
            let result = std::env::current_dir()
                .and_then(|p| engine.scan(&p))
                .and_then(|raw| {
                    gico::context::registry::observe(&raw)?;
                    gico::context::registry::alias(&raw.environment.cwd, &name)
                });
            match result {
                Ok(()) => ExitCode::SUCCESS,
                Err(e) => io_error("save alias", e),
            }
        }
        Some(Cmd::Preload { background: true }) => {
            let _ = cli::background_preload(&[]);
            ExitCode::SUCCESS
        }
        Some(Cmd::Preload { .. }) => match gico::lifecycle::warm(&cfg) {
            Ok(()) => ExitCode::SUCCESS,
            Err(e) => io_error("preload", e),
        },
        Some(Cmd::Setup { .. } | Cmd::Status) => cli::setup::run(&cli, cfg, &path, client),
        Some(Cmd::Models) => {
            let backend_s = &cfg.backend;
            let Some(_backend) = Backend::parse(backend_s) else {
                eprintln!("gico: unknown backend '{backend_s}' (use ollama or llamacpp)");
                return ExitCode::from(2);
            };

            match client.list_models() {
                Ok(models) => {
                    for m in models {
                        println!("{m}");
                    }
                    ExitCode::SUCCESS
                }
                Err(e) => io_error("list models", e),
            }
        }
        Some(Cmd::Verify { command }) => {
            let cmd = command.join(" ");
            let cwd = std::env::current_dir().unwrap();
            let scan = engine.scan(&cwd).unwrap();
            let report = verify::verify(&cmd, &cwd, &scan.entries);
            print_report(&report);
            match report.verdict() {
                Verdict::Valid | Verdict::Warning => ExitCode::SUCCESS,
                Verdict::Confirm => ExitCode::from(3),
                Verdict::Blocked => ExitCode::from(1),
            }
        }
        None => {
            let request = cli.request.join(" ");
            if request.trim().is_empty() {
                eprintln!("usage: gico \"<request>\"  (or: gico context | gico verify <cmd> | gico models)");
                return ExitCode::from(2);
            }
            run_request(&engine, &request, &cli, client)
        }
    }
}
