//! The command line: its options, and one module for each larger command.

mod args;
pub(crate) mod hooks;
pub(crate) mod report;
pub(crate) mod request;
pub(crate) mod setup;

use std::path::PathBuf;

use clap::{CommandFactory, FromArgMatches, Parser, Subcommand, ValueEnum};
use gico::ui;

#[derive(Parser)]
#[command(
    name = "gico",
    version,
    about = "Context-aware local AI terminal assistant"
)]
pub(crate) struct Cli {
    #[command(subcommand)]
    pub(crate) command: Option<Cmd>,

    /// The natural-language request (when no subcommand is given).
    #[arg(trailing_var_arg = true, allow_hyphen_values = true)]
    pub(crate) request: Vec<String>,

    /// Model name (overrides GICO_MODEL and config file).
    #[arg(long)]
    pub(crate) model: Option<String>,

    /// Provider: ollama, llamacpp (compatible local server), or openai (Responses API).
    #[arg(long)]
    pub(crate) backend: Option<String>,

    /// Native OpenAI reasoning effort (cloud default: none).
    #[arg(long)]
    pub(crate) reasoning_effort: Option<String>,

    /// Endpoint URL (overrides GICO_ENDPOINT and config file).
    #[arg(long)]
    pub(crate) endpoint: Option<String>,

    /// Context token budget (approx tokens, chars/4).
    #[arg(long)]
    pub(crate) budget: Option<usize>,

    /// Disable context collection (baseline mode, useful for benchmarks).
    #[arg(long)]
    pub(crate) no_context: bool,

    /// Print the collected context and rendered prompt, do not call the model.
    #[arg(long)]
    pub(crate) dry_run: bool,

    /// Print the verified decision as JSON without executing it.
    #[arg(long)]
    pub(crate) proposal_json: bool,

    /// Print collected context as JSON and exit.
    #[arg(long)]
    pub(crate) json: bool,

    /// Disable the context cache.
    #[arg(long)]
    pub(crate) no_cache: bool,

    /// Cache directory override.
    #[arg(long)]
    pub(crate) cache_dir: Option<PathBuf>,

    /// Sampling temperature.
    #[arg(long)]
    pub(crate) temperature: Option<f32>,

    /// Max tokens to generate.
    #[arg(long)]
    pub(crate) max_tokens: Option<u32>,

    /// Show context summary and diagnostics on stderr.
    #[arg(long)]
    pub(crate) verbose: bool,

    /// Show full rendered prompt and raw model output on stderr.
    #[arg(long)]
    pub(crate) debug: bool,

    /// Config file path (default ~/.config/gico/config.toml).
    #[arg(long)]
    pub(crate) config: Option<PathBuf>,

    /// Stop an approved command after this many seconds. By default there is
    /// no limit.
    #[arg(long)]
    pub(crate) exec_timeout: Option<u64>,

    /// Internal: when set, an approved pure `cd <dir>` writes the resolved
    /// target into this private directory (used by the Zsh hook).
    #[arg(long, hide = true)]
    pub(crate) cd_hook_dir: Option<PathBuf>,
}

#[derive(Subcommand)]
pub(crate) enum Cmd {
    /// Show aggregate OpenAI Responses request, token and cost counters.
    Usage,
    /// Manage the OpenAI key in the key store of the system.
    Auth {
        #[command(subcommand)]
        action: AuthAction,
    },
    /// Show the collected context and exit.
    Context {
        /// Print collected context as JSON.
        #[arg(long)]
        json: bool,
    },
    /// Check a command against the current directory without running it.
    ///
    /// Exit codes: 0 valid or warning, 3 confirm (a typed yes is needed to run
    /// it), 1 blocked.
    Verify {
        #[arg(trailing_var_arg = true, allow_hyphen_values = true)]
        command: Vec<String>,
    },
    /// List models available on the inference backend.
    Models,
    /// Show the effective configuration, installed model and runtime state.
    Status,
    /// Associate a user-chosen name with the current project.
    Alias { name: String },
    /// Save these settings after verifying the model is installed.
    Setup {
        /// Enable approved directory changes and quiet interactive preload.
        #[arg(long, conflicts_with_all = ["remove_zsh", "remove_bash"])]
        zsh: bool,
        /// Remove GiCo's managed Zsh startup entry.
        #[arg(long)]
        remove_zsh: bool,
        /// The same as --zsh, for Bash.
        #[arg(long, conflicts_with_all = ["remove_zsh", "remove_bash"])]
        bash: bool,
        /// Remove GiCo's managed Bash startup entry.
        #[arg(long)]
        remove_bash: bool,
    },
    /// Warm the configured model using the provider's native idle timer.
    Preload,
    /// Print the opt-in zsh integration snippet (eval "$(gico init-zsh)").
    InitZsh,
    /// Print the opt-in bash integration snippet (eval "$(gico init-bash)").
    InitBash,
    /// Print tab completions for a shell.
    Completions { shell: Completion },
    #[command(hide = true)]
    NavigationComplete,
}

#[derive(Clone, Copy, ValueEnum)]
pub(crate) enum Completion {
    Bash,
    Zsh,
    Fish,
}

#[derive(Subcommand)]
pub(crate) enum AuthAction {
    Login,
    Logout,
}

pub(crate) fn parse_command_line() -> Result<Cli, clap::Error> {
    let command = Cli::command();
    let arguments = args::arrange(&command, std::env::args_os().collect())?;
    Cli::from_arg_matches(&command.try_get_matches_from(arguments)?)
}

pub(crate) fn io_error<T: From<u8>>(operation: &str, error: impl std::fmt::Display) -> T {
    eprintln!(
        "gico: {operation}: {}",
        ui::safe_multiline(&error.to_string())
    );
    2.into()
}
