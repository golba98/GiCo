//! A request: get a suggestion, let the user decide, run it.

use std::io::IsTerminal;
use std::process::ExitCode;

use gico::context::{ContextEngine, RawScan};
use gico::harness::pipeline::{self, Candidate, Dispatch, Preparation};
use gico::harness::{Harness, InterruptGuard, OpKind, OpOutcome};
use gico::llm::{Backend, LlmClient};
use gico::shell::Shell;
use gico::verify::{self, Verdict};
use gico::{interact, platform, ui};

use super::report::print_context;
use super::{io_error, Cli};

struct Generator<'a> {
    engine: &'a ContextEngine,
    cli: &'a Cli,
    client: LlmClient,
    loading_checked: std::cell::Cell<bool>,
}

impl Generator<'_> {
    /// Tell the user, next to the result, that the request left this machine.
    fn report_sent(&self, style: &ui::Style) {
        if self.client.sent_out.take() > 0 {
            let line = format!("  sent to OpenAI ({})", self.client.model);
            eprintln!("{}", style.dim(&line));
        }
    }

    /// Error output can hold private details. A local model may always see it,
    /// OpenAI only if the user agrees. Needs the terminal in raw mode.
    fn may_send_error(&self, style: &ui::Style) -> bool {
        if self.client.backend != Backend::OpenAiResponses {
            return true;
        }
        let question = format!(
            "Send the error output to OpenAI ({}) to correct the command? y/N ›",
            self.client.model
        );
        let answer = interact::read_line(&ui::render_prompt_line(&question, "", style), "");
        answer.is_ok_and(|text| {
            text.is_some_and(|text| {
                matches!(text.trim().to_ascii_lowercase().as_str(), "y" | "yes")
            })
        })
    }

    fn generate(
        &self,
        raw: &RawScan,
        request: &str,
        feedback: Option<(&str, &str)>,
        harness: &mut Harness,
    ) -> Result<gico::discovery::Reply, String> {
        // For tests. Release builds always ask the model.
        #[cfg(debug_assertions)]
        if let Ok(mock) = std::env::var("GICO_MOCK_COMMAND") {
            return Ok(gico::discovery::Reply::Command(mock));
        }
        let cold = std::io::stderr().is_terminal()
            && std::env::var_os("GICO_TERMINAL").is_some()
            && !self.loading_checked.replace(true)
            && self.client.backend == Backend::Ollama
            && self.client.resident().is_ok_and(|v| !v);
        let _loading = cold
            .then(|| {
                gico::lifecycle::loading_marker(
                    &self.client.endpoint,
                    &self.client.model,
                    self.client.context_size,
                )
            })
            .flatten();
        if cold && std::io::stderr().is_terminal() && std::env::var_os("GICO_TERMINAL").is_some() {
            eprintln!(
                "  gico › loading {}",
                ui::safe_multiline(&self.client.model)
            );
        }
        gico::discovery::interpret(
            &self.client,
            self.engine,
            raw,
            request,
            feedback,
            self.cli.no_context,
            harness,
        )
    }
}

pub(crate) fn run_request(
    engine: &ContextEngine,
    request: &str,
    cli: &Cli,
    client: LlmClient,
) -> ExitCode {
    gico::platform::prepare_input();
    let _interrupts = match InterruptGuard::install() {
        Ok(guard) => guard,
        Err(error) => return io_error("install cancellation handler", error),
    };
    let generator = Generator {
        engine,
        cli,
        client,
        loading_checked: Default::default(),
    };
    // PowerShell takes a moment to start.
    gico::verify::prepare();
    let mut harness = Harness::new(5);
    harness.enable_interrupts();
    let code = run_pipeline(&generator, request, &mut harness);
    if code == 0
        && generator.client.backend == Backend::Ollama
        && cli.handoff().is_some()
        && std::io::stdin().is_terminal()
        && std::env::var_os("GICO_TERMINAL").is_some()
        && !harness
            .ops()
            .iter()
            .any(|op| matches!(op.outcome, OpOutcome::Cancelled))
    {
        let mut options: Vec<std::ffi::OsString> = Vec::new();
        if let Some(path) = &cli.config {
            options.extend(["--config".into(), path.into()]);
        }
        options.extend(
            [
                "--model",
                &generator.client.model,
                "--backend",
                match generator.client.backend {
                    Backend::Ollama => "ollama",
                    Backend::OpenAiCompatible => "llamacpp",
                    Backend::OpenAiResponses => "openai",
                },
                "--endpoint",
                &generator.client.endpoint,
            ]
            .map(Into::into),
        );
        let _ = super::background_preload(&options);
    }
    if cli.verbose || cli.debug {
        for op in harness.ops() {
            eprintln!(
                "op {}: {} ({:?}, {} ms)",
                op.kind.as_str(),
                ui::safe_multiline(&op.detail),
                op.outcome,
                op.elapsed_ms,
            );
        }
    }
    ExitCode::from(code)
}

fn scan(
    engine: &ContextEngine,
    cwd: &std::path::Path,
    harness: &mut Harness,
) -> std::io::Result<RawScan> {
    let start = std::time::Instant::now();
    let result = engine.scan(cwd);
    let outcome = match &result {
        Ok(_) => OpOutcome::Ok,
        Err(error) => OpOutcome::Failed(error.to_string()),
    };
    harness.record_ms(
        OpKind::Inspect,
        "filesystem evidence",
        outcome,
        start.elapsed().as_millis(),
    );
    result
}

fn run_pipeline(generator: &Generator<'_>, request: &str, harness: &mut Harness) -> u8 {
    let cli = generator.cli;
    let interactive = std::io::stdin().is_terminal() && std::io::stdout().is_terminal();
    let (style, width) = if interactive {
        (ui::Style::detect(), interact::term_width())
    } else {
        (ui::Style::plain(), ui::DEFAULT_WIDTH)
    };
    let cwd = match std::env::current_dir() {
        Ok(cwd) => cwd,
        Err(error) => return io_error("resolve working directory", error),
    };
    let selected = match gico::context::registry::project_for(&cwd, request) {
        Ok(p) => p,
        Err(question) => {
            if cli.proposal_json {
                println!("{}", serde_json::json!({"kind":"clarify","text":question}));
                return 0;
            }
            if !interactive {
                println!("{}", ui::render_info_at_width(&question, "", width, &style));
                return 0;
            }
            let guard = match interact::enable_raw_mode() {
                Ok(g) => g,
                Err(e) => return io_error("clarification", e),
            };
            let prompt =
                ui::render_prompt_line(&format!("{} ›", ui::safe_multiline(&question)), "", &style);
            let answer = interact::read_line(&prompt, "");
            drop(guard);
            let Ok(Some(answer)) = answer else { return 130 };
            let answer = answer.trim();
            if let Some(chosen) = gico::context::registry::choose_project(&question, answer) {
                Some(chosen)
            } else {
                match gico::context::registry::project_for(&cwd, &format!("go to {answer}")) {
                    Ok(Some(path)) => Some(path),
                    _ => {
                        return io_error(
                            "project location",
                            "could not resolve that choice; specify an existing project path",
                        )
                    }
                }
            }
        }
    };
    let nav = gico::intent::classify_str(request) == gico::intent::Intent::NavigateDir;
    let workdir = if nav {
        &cwd
    } else {
        selected.as_ref().unwrap_or(&cwd)
    };
    let raw = match scan(generator.engine, workdir, harness) {
        Ok(raw) => raw,
        Err(error) => return io_error("inspect working directory", error),
    };
    if !cli.no_cache {
        if let Err(e) = gico::context::registry::observe(&raw) {
            eprintln!("gico: project context unavailable: {e}");
        }
    }
    if cli.json || cli.dry_run || cli.verbose || cli.debug {
        let ctx = generator.engine.context_from_scan(&raw, request);
        if cli.json {
            println!("{}", serde_json::to_string_pretty(&ctx).unwrap());
            return 0;
        }
        if cli.dry_run {
            print_context(&ctx);
            let prompt = gico::discovery::prompt(
                &generator.client,
                generator.engine,
                &raw,
                request,
                None,
                cli.no_context,
            )
            .0;
            eprintln!("--- prompt ---\n{}", ui::safe_multiline(&prompt));
            return 0;
        }
        eprintln!(
            "context: {} files, project: {}, est. {} tokens",
            ctx.files.len(),
            ctx.project.as_ref().map_or("none", |p| p.kind.as_str()),
            ctx.estimated_tokens
        );
        for constraint in &ctx.constraints {
            if constraint.starts_with("stale CMake build dir ") {
                eprintln!("{}", ui::safe_multiline(constraint));
            }
        }
    }
    if workdir != &cwd && !cli.proposal_json {
        println!(
            "{}",
            ui::render_info_at_width(
                "Working directory",
                &workdir.display().to_string(),
                width,
                &style
            )
        );
    }
    let mut prepared = if let Some(target) = selected.as_ref().filter(|_| nav) {
        harness.record(OpKind::Plan, "deterministic navigation", OpOutcome::Ok);
        Preparation::Candidate(pipeline::verify_candidate(
            harness,
            &raw,
            request,
            gico::write::go_to(&target.to_string_lossy()),
            None,
        ))
    } else {
        pipeline::prepare(harness, &raw, request, |feedback, cancel| {
            generator.generate(&raw, request, feedback, cancel)
        })
    };
    generator.report_sent(&style);
    if cli.proposal_json {
        let obj = match &prepared {
            Preparation::Candidate(c) => {
                serde_json::json!({"kind":"proposal","cwd":workdir,"command":c.command,"argv":c.argv(),"verdict":c.report.verdict(),"issues":c.report.issues,"note":c.note})
            }
            Preparation::Information { title, detail } => {
                serde_json::json!({"kind":"answer","text":format!("{title} {detail}").trim_end()})
            }
            Preparation::Clarify(q) => serde_json::json!({"kind":"clarify","text":q}),
            Preparation::Failed(e) => serde_json::json!({"kind":"failed","text":e}),
            Preparation::Cancelled => return 130,
        };
        println!("{obj}");
        return if matches!(prepared, Preparation::Failed(_)) {
            2
        } else {
            0
        };
    }
    let mut clarified = request.to_owned();
    if let Preparation::Clarify(question) = &prepared {
        if !interactive {
            println!("{}", ui::render_info_at_width(question, "", width, &style));
            return 0;
        }
        let guard = match interact::enable_raw_mode() {
            Ok(v) => v,
            Err(e) => return io_error("clarification", e),
        };
        let question =
            ui::render_prompt_line(&format!("{} ›", ui::safe_multiline(question)), "", &style);
        let answer = interact::read_line(&question, "");
        drop(guard);
        let Ok(Some(answer)) = answer else {
            return 130;
        };
        clarified.push_str("\nClarification: ");
        clarified.push_str(&answer);
        prepared = pipeline::prepare(harness, &raw, &clarified, |feedback, h| {
            generator.generate(&raw, &clarified, feedback, h)
        });
        generator.report_sent(&style);
    }
    let request = clarified.as_str();
    let (candidate, last_exit) = match prepared {
        Preparation::Candidate(candidate) => (candidate, None),
        Preparation::Information { title, detail } => {
            println!(
                "{}",
                ui::render_info_at_width(&title, &detail, width, &style)
            );
            return 0;
        }
        Preparation::Clarify(question) => {
            println!("{}", ui::render_info_at_width(&question, "", width, &style));
            return 0;
        }
        Preparation::Cancelled => return 130,
        Preparation::Failed(error) => {
            if !interactive {
                return io_error("inference failed", error);
            }
            (
                pipeline::verify_candidate(
                    harness,
                    &raw,
                    request,
                    String::new(),
                    Some(format!("inference failed: {error}")),
                ),
                Some(2),
            )
        }
    };
    if cli.handoff().is_none()
        && gico::intent::classify_str(request) == gico::intent::Intent::NavigateDir
        && gico::verify::navigation_target(&candidate.command, workdir).is_some()
        && candidate.report.verdict() != Verdict::Blocked
    {
        println!(
            "{}",
            ui::render_info_at_width(
                &candidate.command,
                &format!(
                    "Copy this command into your shell, or let GiCo do it with gico setup --{}.",
                    Shell::current().name()
                ),
                width,
                &style,
            )
        );
        return 0;
    }
    if !interactive {
        println!(
            "{}",
            ui::render_preview(
                &candidate.command,
                &candidate.report,
                candidate.note.as_deref()
            )
        );
        println!("(non-interactive: suggestion only)");
        return 0;
    }
    let selected = selected.unwrap_or_else(|| raw.environment.cwd.clone());
    let code = interact_request(generator, request, harness, raw, candidate, last_exit);
    if code == 0
        && harness
            .ops()
            .iter()
            .any(|op| matches!(op.kind, OpKind::Execute) && matches!(op.outcome, OpOutcome::Ok))
    {
        gico::context::registry::remember(&selected);
    }
    code
}

/// Why the last run failed.
struct Failure {
    summary: String,
    /// The last part of stderr.
    output: String,
    /// Whether the model may see `output`, once the user was asked.
    may_send: Option<bool>,
}

impl Failure {
    fn new(summary: &str, output: String) -> Self {
        // Without error output there is nothing to ask about.
        let may_send = output.trim().is_empty().then_some(true);
        Self {
            summary: summary.to_owned(),
            output,
            may_send,
        }
    }

    /// At most once for each failure.
    fn ask(&mut self, generator: &Generator<'_>, style: &ui::Style) {
        self.may_send
            .get_or_insert_with(|| generator.may_send_error(style));
    }

    fn feedback(&self) -> String {
        if self.may_send == Some(true) && !self.output.trim().is_empty() {
            format!("{}. stderr: {}", self.summary, self.output)
        } else {
            self.summary.clone()
        }
    }
}

fn interact_request(
    generator: &Generator<'_>,
    request: &str,
    harness: &mut Harness,
    mut raw: RawScan,
    mut candidate: Candidate,
    mut last_exit: Option<u8>,
) -> u8 {
    let style = ui::Style::detect();
    let mut raw_guard = match interact::enable_raw_mode() {
        Ok(guard) => guard,
        Err(error) => return io_error("read terminal approval", error),
    };
    let cancel = harness.cancel_token();
    let mut runtime_failures = 0;
    let mut last_failure: Option<Failure> = None;
    let mut rejected_runs: Vec<pipeline::Candidate> = Vec::new();
    loop {
        if cancel.is_cancelled() {
            harness.record(OpKind::Approve, &candidate.command, OpOutcome::Cancelled);
            return 130;
        }
        let suggestion = ui::render_suggestion(
            &candidate.command,
            &candidate.report,
            interact::term_width(),
            &style,
            candidate.note.as_deref(),
        );
        if interact::write_raw_block(&suggestion).is_err() {
            return 2;
        }
        let needs_yes = candidate.report.verdict() == Verdict::Confirm;
        let action = match interact::read_action(needs_yes) {
            Ok(Some(action)) => action,
            Ok(None) => continue,
            Err(_) if cancel.is_cancelled() => return 130,
            Err(error) => return io_error("read terminal approval", error),
        };
        match action {
            interact::Action::Run | interact::Action::Confirm => {
                if candidate.report.verdict() == Verdict::Blocked
                    || rejected_runs.iter().any(|rejected| {
                        rejected.command == candidate.command && rejected.same_evidence(&candidate)
                    })
                {
                    harness.record(
                        OpKind::Approve,
                        &candidate.command,
                        OpOutcome::Blocked("blocked candidate".into()),
                    );
                    candidate.note =
                        Some("Enter cannot run a blocked command. Use e edit or r refine.".into());
                    continue;
                }
                let mut answer = candidate.command.clone();
                if needs_yes {
                    answer.clear();
                    if action == interact::Action::Confirm {
                        match interact::read_line(&style.marker("  type yes to run › "), "y") {
                            Ok(Some(text)) => answer = text.trim().to_owned(),
                            Ok(None) => {}
                            Err(error) => return io_error("read terminal approval", error),
                        }
                    }
                    if answer != "yes" {
                        candidate.note =
                            Some("Not run. Press y, then type the full word yes.".into());
                        continue;
                    }
                }
                raw = match scan(generator.engine, &raw.environment.cwd, harness) {
                    Ok(raw) => raw,
                    Err(error) => return io_error("refresh verification evidence", error),
                };
                let approved =
                    match pipeline::authorize(harness, &raw, request, &candidate, Some(&answer)) {
                        Ok(approved) => approved,
                        Err(error) => {
                            candidate.report.issues.push(verify::Issue {
                                severity: verify::Severity::Error,
                                message: error,
                                suggestion: Some(
                                    "edit or refine the command to verify it again".into(),
                                ),
                            });
                            continue;
                        }
                    };
                drop(raw_guard);
                if approved.is_navigation() && generator.cli.handoff().is_none() {
                    println!(
                        "Copy {} into your shell, or let GiCo do it with gico setup --{}.",
                        candidate.command,
                        Shell::current().name()
                    );
                    return 0;
                }
                // Zero means no limit.
                let timeout =
                    std::time::Duration::from_secs(generator.cli.exec_timeout.unwrap_or(0));
                let started = std::time::Instant::now();
                let outcome =
                    approved.dispatch(generator.cli.handoff().as_deref(), &cancel, timeout);
                let elapsed = started.elapsed().as_millis();
                match outcome {
                    Ok(Dispatch::Navigation) => {
                        harness.record_ms(
                            OpKind::Navigate,
                            "handed off to the parent shell",
                            OpOutcome::Ok,
                            elapsed,
                        );
                        return 0;
                    }
                    Ok(Dispatch::Shell(outcome)) => {
                        let code = outcome.shell_code() as u8;
                        let (operation_outcome, message) = if outcome.timed_out {
                            (
                                OpOutcome::Interrupted("timed out".into()),
                                "timed out (exit 124)".to_string(),
                            )
                        } else if outcome.interrupted() {
                            let recorded = if outcome.started {
                                OpOutcome::Interrupted("cancelled".into())
                            } else {
                                OpOutcome::Cancelled
                            };
                            harness.record_ms(
                                OpKind::Execute,
                                &candidate.command,
                                recorded,
                                elapsed,
                            );
                            return 130;
                        } else if outcome.success {
                            let assessed = match outcome.readiness {
                                Some((false, reason)) => {
                                    eprintln!("gico: {reason}");
                                    OpOutcome::Interrupted(reason)
                                }
                                _ => OpOutcome::Ok,
                            };
                            harness.record_ms(
                                OpKind::Execute,
                                &candidate.command,
                                assessed,
                                elapsed,
                            );
                            return 0;
                        } else {
                            let message = format!("exited with code {code}");
                            (OpOutcome::Failed(message.clone()), message)
                        };
                        harness.record_ms(
                            OpKind::Execute,
                            &candidate.command,
                            operation_outcome,
                            elapsed,
                        );
                        if outcome.timed_out {
                            eprintln!("gico: command {message}");
                            return code;
                        }
                        last_exit = Some(code);
                        last_failure = Some(Failure::new(&message, outcome.stderr_tail));
                        candidate.note = Some(format!(
                            "previous run {message} — r refine with the error, e edit, c cancel"
                        ));
                    }
                    Err(error) => {
                        let kind = if matches!(
                            gico::intent::classify_str(request),
                            gico::intent::Intent::NavigateDir
                        ) {
                            OpKind::Navigate
                        } else {
                            OpKind::Execute
                        };
                        harness.record_ms(
                            kind,
                            &candidate.command,
                            OpOutcome::Failed(error.to_string()),
                            elapsed,
                        );
                        if cancel.is_cancelled() {
                            return 130;
                        }
                        last_exit = Some(2);
                        last_failure = Some(Failure::new(&error.to_string(), String::new()));
                        candidate.note = Some(format!("execution failed: {error}"));
                    }
                }
                runtime_failures += 1;
                let failure =
                    last_failure.get_or_insert_with(|| Failure::new("failed", String::new()));
                let text = format!("{} {}", failure.summary, failure.output).to_lowercase();
                let transient = [
                    "resource temporarily unavailable",
                    "temporarily busy",
                    "try again",
                ]
                .iter()
                .any(|word| text.contains(word));
                if transient && runtime_failures < 3 {
                    candidate.note =
                        Some("Temporary failure · Enter retries the same command.".into());
                } else {
                    let previous = candidate.command.clone();
                    rejected_runs.push(candidate);
                    raw = match scan(generator.engine, &raw.environment.cwd, harness) {
                        Ok(raw) => raw,
                        Err(error) => return io_error("refresh evidence after failure", error),
                    };
                    let mut corrected = None;
                    // On Windows a command writes to the console itself. Without
                    // its errors a correction would be a guess, so the user says
                    // what went wrong.
                    let unseen = platform::SYSTEM == platform::System::Windows;
                    let ask = runtime_failures <= 2 && !unseen;
                    if ask {
                        let _raw_mode = match interact::enable_raw_mode() {
                            Ok(guard) => guard,
                            Err(_) => return last_exit.unwrap_or(2),
                        };
                        failure.ask(generator, &style);
                    }
                    if ask && failure.may_send == Some(true) {
                        let feedback = failure.feedback();
                        let prepared = pipeline::prepare(harness, &raw, request, |_, h| {
                            generator.generate(&raw, request, Some((&previous, &feedback)), h)
                        });
                        generator.report_sent(&style);
                        match prepared {
                            Preparation::Candidate(new)
                                if new.report.verdict() != Verdict::Blocked
                                    && !rejected_runs
                                        .iter()
                                        .any(|old| old.command == new.command) =>
                            {
                                corrected = Some(new)
                            }
                            Preparation::Cancelled => return 130,
                            _ => {}
                        }
                    }
                    candidate = if let Some(mut corrected) = corrected {
                        corrected.note =
                            Some("Corrected after failure · review before running.".into());
                        corrected
                    } else {
                        let mut blocked = pipeline::verify_candidate(
                            harness,
                            &raw,
                            request,
                            previous,
                            Some(if unseen {
                                format!("Previous run {} · Press r and say what went wrong, e to edit, or c to cancel.", failure.summary)
                            } else {
                                format!("Previous run {} · No verified correction. Use r refine, e edit, or c cancel.", failure.summary)
                            }),
                        );
                        blocked.report.issues.push(verify::Issue {
                            severity: verify::Severity::Error,
                            message: "previous run failed with these prerequisites".into(),
                            suggestion: None,
                        });
                        blocked
                    };
                }
                raw_guard = match interact::enable_raw_mode() {
                    Ok(guard) => guard,
                    Err(_) => return last_exit.unwrap_or(2),
                };
            }
            interact::Action::Refine => {
                let prompt = ui::render_prompt_line("Refine ›", "", &style);
                let Ok(Some(line)) = interact::read_line(&prompt, "") else {
                    continue;
                };
                let line = line.trim();
                if line.is_empty() {
                    continue;
                }
                harness.begin_refinement();
                let feedback = match last_failure.as_mut() {
                    Some(failure) => {
                        failure.ask(generator, &style);
                        format!("{line}. Previous attempt: {}", failure.feedback())
                    }
                    None => line.to_owned(),
                };
                drop(raw_guard);
                let prepared =
                    pipeline::generate_candidate(harness, &raw, request, Some(line), |cancel| {
                        generator.generate(
                            &raw,
                            request,
                            Some((&candidate.command, &feedback)),
                            cancel,
                        )
                    });
                generator.report_sent(&style);
                match prepared {
                    Preparation::Candidate(new) => {
                        if last_failure.is_none() {
                            last_exit = None;
                        }
                        candidate = new;
                    }
                    Preparation::Information { title, .. }
                    | Preparation::Clarify(title)
                    | Preparation::Failed(title) => candidate.note = Some(title),
                    Preparation::Cancelled => return 130,
                }
                raw_guard = match interact::enable_raw_mode() {
                    Ok(guard) => guard,
                    Err(error) => return io_error("read terminal approval", error),
                };
            }
            interact::Action::Edit => {
                let prompt = ui::render_prompt_line("Edit ›", "", &style);
                if let Ok(Some(line)) = interact::read_line(&prompt, &candidate.command) {
                    let line = line.trim();
                    if !line.is_empty() && line != candidate.command {
                        candidate = pipeline::verify_candidate(
                            harness,
                            &raw,
                            request,
                            line.to_owned(),
                            None,
                        );
                    }
                }
            }
            interact::Action::Cancel => {
                harness.record(OpKind::Approve, &candidate.command, OpOutcome::Cancelled);
                drop(raw_guard);
                return last_exit.unwrap_or(0);
            }
        }
    }
}
