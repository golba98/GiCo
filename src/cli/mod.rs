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
    #[arg(long, help = config_help())]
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

impl Cli {
    /// The folder where an approved `cd` leaves its target for the shell hook.
    pub(crate) fn handoff(&self) -> Option<PathBuf> {
        self.cd_hook_dir.clone().or_else(|| {
            let named = std::env::var_os("GICO_HANDOFF").filter(|_| ON_WINDOWS)?;
            let folder = PathBuf::from(named);
            let own = gico::platform::data_dir().ok()?.join("handoff");
            (folder.parent() == Some(&own)).then_some(folder)
        })
    }
}

const ON_WINDOWS: bool = matches!(gico::platform::SYSTEM, gico::platform::System::Windows);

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
        /// The same as --zsh, for every PowerShell on this computer.
        #[arg(long, hide = !ON_WINDOWS, conflicts_with_all = ["remove_zsh", "remove_bash", "remove_powershell"])]
        powershell: bool,
        /// Remove GiCo's managed entry from the PowerShell profiles.
        #[arg(long, hide = !ON_WINDOWS)]
        remove_powershell: bool,
    },
    /// Warm the configured model using the provider's native idle timer.
    Preload {
        /// Return at once and load it in the background.
        #[arg(long, hide = true)]
        background: bool,
    },
    /// Print the opt-in zsh integration snippet (eval "$(gico init-zsh)").
    InitZsh,
    /// Print the opt-in bash integration snippet (eval "$(gico init-bash)").
    InitBash,
    /// Print the opt-in PowerShell integration snippet.
    #[command(hide = !ON_WINDOWS)]
    InitPowershell,
    /// Print tab completions for a shell.
    Completions { shell: Completion },
    #[command(hide = true)]
    NavigationComplete,
}

fn config_help() -> &'static str {
    if ON_WINDOWS {
        "Config file path (default %APPDATA%\\gico\\config.toml)"
    } else {
        "Config file path (default ~/.config/gico/config.toml)"
    }
}

#[derive(Clone, Copy, ValueEnum)]
pub(crate) enum Completion {
    Bash,
    Zsh,
    Fish,
    Powershell,
}

#[derive(Subcommand)]
pub(crate) enum AuthAction {
    Login,
    Logout,
}

/// Load the model while the user goes on, with these options.
pub(crate) fn background_preload(options: &[std::ffi::OsString]) -> std::io::Result<()> {
    let mut warm = std::process::Command::new(std::env::current_exe()?);
    warm.args(options)
        .arg("preload")
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null());
    if ON_WINDOWS {
        // Every program in a console there gets its Ctrl+C.
        gico::platform::keep_from_interrupts(&mut warm);
    }
    warm.spawn().map(drop)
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
