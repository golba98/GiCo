//! Evidence-based command planning.
//!
//! Deterministic planning handles recognized intents and project types;
//! the model only interprets genuinely ambiguous requests. All evidence is
//! gathered read-only and bounded; candidate commands are validated by the
//! verifier before presentation.

use std::env::consts::EXE_SUFFIX;
use std::path::Path;

use crate::context::cmake;
use crate::context::env;
use crate::context::fs::FileKind;
use crate::context::RawScan;
use crate::intent::{self, Intent};
use crate::platform::{System, SYSTEM};
use crate::runtime;
use crate::write::{self, Action};

#[derive(Debug, Clone)]
pub struct Plan {
    pub command: String,
    /// Informational note shown with the command (e.g. missing prerequisites).
    pub note: Option<String>,
}

/// Build a deterministic plan for the request in the scanned directory.
pub fn plan(raw: &RawScan, request: &str) -> Option<Plan> {
    if let Some(query) = crate::query::Query::parse(request) {
        return Some(match query.render(&raw.environment.cwd) {
            Ok(command) => Plan {
                command,
                note: None,
            },
            Err(reason) => Plan {
                command: String::new(),
                note: Some(reason),
            },
        });
    }
    let intent = intent::classify(request, raw);
    use crate::launch::{Request, Resolution};
    match crate::launch::resolve(raw, &Request::parse(request, raw)) {
        Resolution::Resolved(launch)
            if crate::constraints::shortcut_fits(raw, intent, request, &launch.command()) =>
        {
            return Some(Plan {
                command: launch.command(),
                note: launch.note,
            });
        }
        Resolution::NeedUserChoice(choices) => {
            return Some(Plan {
                command: String::new(),
                note: Some(crate::launch::choice_prompt(&choices)),
            })
        }
        Resolution::Unavailable(note) => {
            return Some(Plan {
                command: String::new(),
                note: Some(note),
            })
        }
        Resolution::Resolved(_) | Resolution::NeedEvidence => {}
    }
    if matches!(intent, Intent::Run | Intent::BuildAndRun)
        && requested_target_kind(request).is_some()
        && raw.project.as_ref().and_then(|p| p.build_system.as_deref()) != Some("CMake")
    {
        return None;
    }
    let plan = match intent {
        Intent::Build | Intent::Run | Intent::BuildAndRun | Intent::Test | Intent::Clean => {
            project_plan(raw, request, intent)
        }
        other => general_plan(raw, request, other),
    }?;
    if !plan.command.is_empty()
        && intent != Intent::NavigateDir
        && !crate::constraints::shortcut_fits(raw, intent, request, &plan.command)
    {
        return None;
    }
    Some(plan)
}

// ---------------------------------------------------------------------------
// General (non-project) intents
// ---------------------------------------------------------------------------

fn general_plan(raw: &RawScan, request: &str, intent: Intent) -> Option<Plan> {
    let lower = request.to_lowercase();
    let words: Vec<_> = lower
        .split_whitespace()
        .map(|w| w.trim_end_matches(['?', '!', '.', ',']))
        .collect();
    let in_repository = raw.git.branch.is_some() && env::on_path("git");
    let command = match intent {
        Intent::GitStatus if in_repository => "git status".into(),
        Intent::GitDiff if in_repository => "git diff".into(),
        Intent::GitLog if in_repository => {
            history_command(&intent::history(request)?, &raw.environment.cwd)?
        }
        Intent::NavigateDir => return navigate_plan(raw, request),
        other => return write_action(request, &words, other),
    };
    Some(Plan {
        command,
        note: None,
    })
}

fn write_action(request: &str, words: &[&str], intent: Intent) -> Option<Plan> {
    let patterns;
    let packages;
    let action = match intent {
        Intent::ListDir => Action::ListFolder,
        Intent::SearchFiles => {
            patterns = intent::search_pattern(request)?;
            Action::FindFiles(patterns.split(' ').collect())
        }
        Intent::LargestFiles => Action::LargestFiles {
            limit: words
                .iter()
                .find_map(|w| w.parse::<u32>().ok())
                .unwrap_or(20),
            logs: words.contains(&"log"),
        },
        Intent::InspectPort => Action::Port(intent::port_number(request)?),
        Intent::InspectProcess if words.iter().any(|w| matches!(*w, "count" | "many")) => {
            Action::CountProcesses
        }
        Intent::InspectProcess => Action::TopProcesses,
        Intent::InstallPackage => {
            packages = intent::package_name(request)?;
            Action::Install(&packages)
        }
        Intent::DiskUsage => Action::DiskUsage,
        Intent::MemoryInfo => Action::Memory,
        _ => return None,
    };
    Some(match write::action(&action)? {
        Ok(command) => Plan {
            command,
            note: None,
        },
        Err(reason) => Plan {
            command: String::new(),
            note: Some(reason),
        },
    })
}

/// The command that installs `packages` with this package manager.
pub fn install_command(manager: &str, packages: &str) -> String {
    write::bash::install(manager, packages)
}

fn history_command(history: &intent::History, cwd: &Path) -> Option<String> {
    let format = if history.subjects {
        "--format=%s"
    } else {
        "--oneline"
    };
    let mut command = format!("git log {format} -{}", history.limit);
    if let Some(file) = &history.file {
        if !cwd.join(file).is_file() {
            return None;
        }
        command.push_str(" -- ");
        command.push_str(&write::quote(file));
    }
    Some(command)
}

// ---------------------------------------------------------------------------
// Directory navigation: resolve the destination from filesystem evidence.
// A child process cannot change the parent shell's cwd, so the plan is a
// plain `cd <verified path>`; with the opt-in zsh hook (`gico init-zsh`) the
// approved cd is applied in the user's own shell.
// ---------------------------------------------------------------------------

fn navigate_plan(raw: &RawScan, request: &str) -> Option<Plan> {
    let (command, note) =
        match crate::context::registry::resolve_directory(request, &raw.environment.cwd) {
            Ok(path) => match path
                .to_str()
                .filter(|path| !path.chars().any(char::is_control))
            {
                Some(path) => (write::go_to(path), None),
                None => (
                    String::new(),
                    Some("the directory cannot be safely represented".to_owned()),
                ),
            },
            Err(message) => (String::new(), Some(message.to_owned())),
        };
    Some(Plan { command, note })
}

pub(crate) fn requested_target_kind(request: &str) -> Option<cmake::TargetKind> {
    if intent::wants_gui(request) {
        Some(cmake::TargetKind::Gui)
    } else if intent::wants_service(request) {
        Some(cmake::TargetKind::Service)
    } else {
        None
    }
}

// ---------------------------------------------------------------------------
// Project intents
// ---------------------------------------------------------------------------

fn project_plan(raw: &RawScan, request: &str, intent: Intent) -> Option<Plan> {
    let Some(project) = &raw.project else {
        return dotnet_plan(raw, intent).or_else(|| fallback_cpp(raw, intent));
    };
    match project.build_system.as_deref() {
        Some("CMake") => cmake_plan(raw, request, intent),
        Some("Make") => make_plan(raw, intent),
        Some("Cargo") => cargo_plan(raw, intent, request),
        Some(pm @ ("npm" | "pnpm" | "yarn" | "bun")) => npm_plan(raw, intent, pm),
        Some("pip") | None if project.kind == "Python" => python_plan(project, intent),
        Some("Go modules") if env::on_path("go") => go_plan(intent),
        _ => fallback_cpp(raw, intent),
    }
}

pub(crate) fn cmake_plan(raw: &RawScan, request: &str, intent: Intent) -> Option<Plan> {
    let root = raw.environment.cwd.clone();
    let trees = cmake::discover_build_trees(&root, &raw.cmake_build_dirs);
    let (default_dir, configured) = cmake::select_build_dir(&root, &trees);
    let preset = if configured {
        None
    } else {
        cmake::presets(&root).into_iter().find_map(|preset| {
            let dir = cmake::preset_build_dir(&root, &preset)?;
            std::fs::symlink_metadata(root.join(&dir))
                .is_err()
                .then_some((preset, dir))
        })
    };
    let bd = preset.as_ref().map_or(default_dir, |(_, dir)| dir.clone());
    let bdq = write::quote(&bd);
    let mut build_steps = Vec::new();
    if !configured {
        build_steps.push(match &preset {
            Some((preset, _)) => format!("cmake --preset {}", write::quote(preset)),
            None => format!("cmake -S . -B {bdq}"),
        });
    }
    let build_preset = preset
        .as_ref()
        .and_then(|(name, _)| cmake::matching_build_preset(&root, name));
    build_steps.push(match build_preset {
        Some(name) => format!("cmake --build --preset {}", write::quote(&name)),
        None => format!("cmake --build {bdq}"),
    });

    let kind_of_build = cmake::kind_of_build(&root, &bd);
    let requested = requested_target_kind(request);
    let kinds = if matches!(intent, Intent::Run | Intent::BuildAndRun) {
        cmake::target_kinds(&root)
    } else {
        Vec::new()
    };
    let eligible: Vec<_> = kinds
        .iter()
        .filter(|target| {
            requested.map_or(
                matches!(
                    target.kind,
                    cmake::TargetKind::Cli | cmake::TargetKind::Gui | cmake::TargetKind::Service
                ),
                |kind| target.kind == kind,
            )
        })
        .collect();
    let names = request
        .split(|c: char| !c.is_alphanumeric() && !matches!(c, '-' | '_'))
        .collect::<Vec<_>>();
    let explicit: Vec<_> = eligible
        .iter()
        .copied()
        .filter(|t| names.iter().any(|n| t.name.eq_ignore_ascii_case(n)))
        .collect();
    let eligible = if explicit.is_empty() {
        eligible
    } else {
        explicit
    };
    if requested.is_some() && eligible.len() > 1 {
        return Some(Plan {
            command: String::new(),
            note: Some(format!(
                "Which {} target? {}",
                requested?.as_str(),
                eligible
                    .iter()
                    .map(|t| t.name.as_str())
                    .collect::<Vec<_>>()
                    .join(", ")
            )),
        });
    }
    let mut eligible = eligible;
    eligible.sort_by_key(|target| target.kind != cmake::TargetKind::Cli);
    let build_tree_names: Vec<&str> = if requested.is_some() && intent == Intent::Run {
        trees
            .iter()
            .filter(|tree| tree.valid)
            .map(|tree| tree.dir.as_str())
            .collect()
    } else if configured {
        vec![bd.as_str()]
    } else {
        Vec::new()
    };
    let selected = eligible
        .iter()
        .find_map(|target| {
            build_tree_names.iter().find_map(|dir| {
                cmake::find_built_executable(&root, dir, &target.artifact_name)
                    .map(|path| (*target, path, true))
            })
        })
        .or_else(|| {
            if requested.is_some() && intent == Intent::Run {
                return None;
            }
            eligible
                .iter()
                .find(|target| target.default_output)
                .map(|target| {
                    let path = Path::new(&bd)
                        .join(&target.declared_in)
                        .join(kind_of_build.unwrap_or_default())
                        .join(format!("{}{EXE_SUFFIX}", target.artifact_name));
                    (*target, path.to_string_lossy().into_owned(), false)
                })
        });
    let stale_builds = trees
        .iter()
        .filter(|tree| !tree.valid)
        .map(|tree| format!("{}/", tree.dir.trim_end_matches('/')))
        .collect::<Vec<_>>()
        .join(", ");
    let stale_note =
        (!stale_builds.is_empty()).then(|| format!("Skipped stale builds: {stale_builds}"));

    match intent {
        Intent::Build => Some(Plan {
            command: write::steps(&build_steps),
            note: stale_note,
        }),
        Intent::BuildAndRun | Intent::Run => {
            let Some((target, exe, built)) = selected else {
                if let Some(kind) = requested {
                    return Some(Plan {
                        command: String::new(),
                        note: Some(format!(
                            "No verified {} executable was found for this request.",
                            kind.as_str().to_uppercase()
                        )),
                    });
                }
                return Some(Plan {
                    command: write::steps(&build_steps),
                    note: Some(
                        "no executable target with a verified output location; only building"
                            .into(),
                    ),
                });
            };
            let exeq = write::own_program(&exe);
            let usage = runtime::gather_usage(&root, &target.artifact_name, None);
            let mut run = exeq.clone();
            let note = stale_note;
            if usage.requires_positional {
                match usage.sample_inputs.first() {
                    Some(sample) => {
                        run = format!("{exeq} {}", write::quote(sample));
                        if let Some(flag) = &usage.output_flag {
                            let path = std::env::temp_dir().join("gico-out");
                            if let Some(path) = path
                                .to_str()
                                .filter(|path| !path.chars().any(char::is_control))
                            {
                                run = format!("{run} {flag} {}", write::quote(path));
                            }
                        }
                    }
                    None => {
                        return Some(Plan {
                            command: write::steps(&build_steps),
                            note: Some(format!(
                                "'{exe}' requires an input argument ({}); no verified sample input found, so only building",
                                usage.usage.as_deref().unwrap_or("usage unknown")
                            )),
                        });
                    }
                }
            }
            let cmd = if intent == Intent::BuildAndRun || !built {
                write::steps(&[build_steps, vec![run]].concat())
            } else {
                run
            };
            let note = match (note, target.kind) {
                (n, cmake::TargetKind::Gui) => Some(match n {
                    Some(x) => format!("{x}\nGUI application · Display server required"),
                    None => "GUI application · Display server required".to_string(),
                }),
                (n, _) => n,
            };
            Some(Plan { command: cmd, note })
        }
        Intent::Test => {
            let mut steps = build_steps.clone();
            let kind = kind_of_build.map_or(String::new(), |kind| format!(" -C {kind}"));
            steps.push(format!("ctest --test-dir {bdq}{kind} --output-on-failure"));
            Some(Plan {
                command: write::steps(&steps),
                note: None,
            })
        }
        Intent::Clean => Some(Plan {
            command: format!("cmake --build {bdq} --target clean"),
            note: None,
        }),
        _ => None,
    }
}

/// The target names a Makefile defines, including several on one line.
fn makefile_targets(path: &Path) -> Vec<String> {
    let Ok(contents) = crate::context::fs::read_text(path, 500_000) else {
        return Vec::new();
    };
    contents
        .lines()
        .filter(|line| !line.starts_with(['\t', ' ', '#']))
        .filter_map(|line| line.split_once(':'))
        // `name := value` and `name = a:b` are assignments.
        .filter(|(names, rest)| {
            !names.contains('=') && !rest.trim_start_matches(':').starts_with('=')
        })
        .flat_map(|(names, _)| names.split_whitespace())
        .map(str::to_owned)
        .collect()
}

fn make_plan(raw: &RawScan, intent: Intent) -> Option<Plan> {
    let mk = raw
        .entries
        .iter()
        .find(|e| e.depth == 0 && (e.name == "Makefile" || e.name == "GnuMakefile"))
        .map(|e| raw.environment.cwd.join(&e.path))?;
    let targets = makefile_targets(&mk);
    match intent {
        Intent::Build => Some(Plan {
            command: "make".to_string(),
            note: None,
        }),
        Intent::BuildAndRun | Intent::Run => {
            if targets.iter().any(|t| t == "run") {
                let cmd = if intent == Intent::BuildAndRun {
                    write::steps(&["make".into(), "make run".into()])
                } else {
                    "make run".into()
                };
                Some(Plan {
                    command: cmd,
                    note: None,
                })
            } else {
                Some(Plan {
                    command: "make".to_string(),
                    note: Some("Makefile has no 'run' target; built only".to_string()),
                })
            }
        }
        Intent::Test => make_target(&targets, &["test", "check"]),
        Intent::Clean => make_target(&targets, &["clean", "mostlyclean"]),
        _ => None,
    }
}

/// Run the first of `names` that the Makefile defines.
fn make_target(targets: &[String], names: &[&str]) -> Option<Plan> {
    let name = names.iter().find(|n| targets.iter().any(|t| t == *n))?;
    Some(Plan {
        command: format!("make {name}"),
        note: None,
    })
}

fn cargo_plan(_: &RawScan, intent: Intent, _: &str) -> Option<Plan> {
    match intent {
        Intent::Build => Some(Plan {
            command: "cargo build".into(),
            note: None,
        }),
        Intent::Test => Some(Plan {
            command: "cargo test".to_string(),
            note: None,
        }),
        Intent::Clean => Some(Plan {
            command: "cargo clean".to_string(),
            note: None,
        }),
        _ => None,
    }
}

fn npm_plan(raw: &RawScan, intent: Intent, pm: &str) -> Option<Plan> {
    let pkg: serde_json::Value = serde_json::from_str(
        &crate::context::fs::read_text(&raw.environment.cwd.join("package.json"), 65536).ok()?,
    )
    .ok()?;
    let scripts = pkg.get("scripts").and_then(|s| s.as_object());
    let has = |k: &str| scripts.is_some_and(|s| s.get(k).is_some_and(|v| v.is_string()));
    let call = |words: &[&str]| {
        let argv: Vec<String> = [&[pm], words]
            .concat()
            .iter()
            .map(|w| (*w).into())
            .collect();
        write::program(&argv)
    };
    let launcher = if has("start") {
        Some(call(&["start"]))
    } else if has("dev") {
        Some(call(&["run", "dev"]))
    } else {
        None
    };
    let command = match intent {
        Intent::Build if has("build") => call(&["run", "build"]),
        Intent::Test if has("test") => call(&["test"]),
        Intent::Clean if has("clean") => call(&["run", "clean"]),
        Intent::Run => launcher?,
        Intent::BuildAndRun if has("build") => write::steps(&[call(&["run", "build"]), launcher?]),
        _ => return None,
    };
    Some(Plan {
        command,
        note: None,
    })
}

fn python_plan(project: &crate::context::ProjectInfo, intent: Intent) -> Option<Plan> {
    match intent {
        Intent::Build => Some(Plan {
            command: write::action(&Action::CompilePython)?.ok()?,
            note: None,
        }),
        Intent::Run | Intent::BuildAndRun => project.run_command.clone().map(|c| Plan {
            command: c,
            note: None,
        }),
        Intent::Test => Some(Plan {
            command: write::action(&Action::TestPython)?.ok()?,
            note: None,
        }),
        Intent::Clean => Some(Plan {
            command: write::action(&Action::CleanPython)?.ok()?,
            note: None,
        }),
        _ => None,
    }
}

fn go_plan(intent: Intent) -> Option<Plan> {
    match intent {
        Intent::Build => Some(Plan {
            command: "go build ./...".to_string(),
            note: None,
        }),
        Intent::BuildAndRun => Some(Plan {
            command: write::steps(&["go build ./...".into(), "go run .".into()]),
            note: None,
        }),
        Intent::Run => Some(Plan {
            command: "go run .".to_string(),
            note: None,
        }),
        Intent::Test => Some(Plan {
            command: "go test ./...".to_string(),
            note: None,
        }),
        Intent::Clean => Some(Plan {
            command: "go clean".to_string(),
            note: None,
        }),
        _ => None,
    }
}

/// A project or solution of .NET in this folder, on the system most of them are
/// written for.
fn dotnet_plan(raw: &RawScan, intent: Intent) -> Option<Plan> {
    let is_project = |name: &str| {
        [".sln", ".slnx", ".csproj", ".fsproj", ".vbproj"]
            .iter()
            .any(|end| name.ends_with(end))
    };
    let mut files = raw.entries.iter().filter(|e| e.depth == 0);
    if SYSTEM != System::Windows || !files.any(|e| is_project(&e.name)) || !env::on_path("dotnet") {
        return None;
    }
    let step = match intent {
        Intent::Build => "build",
        Intent::Test => "test",
        Intent::Clean => "clean",
        _ => return None,
    };
    Some(Plan {
        command: format!("dotnet {step}"),
        note: None,
    })
}

/// No build system, but plain C++ sources exist: compile them directly.
fn fallback_cpp(raw: &RawScan, intent: Intent) -> Option<Plan> {
    let top_cpp = raw
        .entries
        .iter()
        .filter(|e| {
            e.depth == 0 && e.kind == FileKind::Source && e.name.to_lowercase().ends_with(".cpp")
        })
        .count();
    let any_cpp = raw
        .entries
        .iter()
        .any(|e| e.kind == FileKind::Source && e.name.to_lowercase().ends_with(".cpp"));
    if top_cpp == 0 && !any_cpp {
        return None;
    }
    let compiler = ["g++", "clang++", "c++"]
        .iter()
        .find(|c| env::on_path(c))
        .map(|s| s.to_string())?;
    let build = write::action(&Action::CompileCpp {
        compiler: &compiler,
        nested: top_cpp == 0,
    })?
    .ok()?;
    match intent {
        Intent::Build => Some(Plan {
            command: build,
            note: None,
        }),
        Intent::BuildAndRun | Intent::Run => Some(Plan {
            command: write::steps(&[build, write::own_program("output")]),
            note: None,
        }),
        _ => None,
    }
}
