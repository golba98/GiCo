//! Text for `gico context` and `gico verify`.

use gico::verify::{self, Report, Verdict};

pub(crate) fn print_context(ctx: &gico::context::Context) {
    let e = &ctx.environment;
    println!("OS: {} ({})", e.os, e.arch);
    println!("Shell: {}", e.shell);
    println!("CWD: {}", e.cwd.display());
    println!("Tools: {}", e.utilities.join(", "));
    println!("Compilers: {}", e.compilers.join(", "));
    println!("Package managers: {}", e.package_managers.join(", "));
    if let Some(g) = &ctx.git.branch {
        println!("Git branch: {g}");
    }
    match &ctx.project {
        Some(p) => {
            println!("Project: {}", p.kind);
            if let Some(b) = &p.build_system {
                println!("Build system: {b}");
            }
            if let Some(b) = &p.build_command {
                println!("Build command: {b}");
            }
            if let Some(r) = &p.run_command {
                println!("Run command: {r}");
            }
        }
        None => println!("Project: none detected"),
    }
    println!(
        "Files ({} of {} discovered):",
        ctx.files.len(),
        ctx.total_discovered
    );
    for f in &ctx.files {
        println!("  {}", f.path);
    }
    if ctx.excluded_sensitive > 0 {
        println!("  ({} sensitive entries withheld)", ctx.excluded_sensitive);
    }
    if ctx.excluded_injection > 0 {
        println!("  ({} suspicious entries withheld)", ctx.excluded_injection);
    }
}

pub(crate) fn print_report(report: &Report) {
    println!("command: {}", report.command);
    match report.verdict() {
        Verdict::Valid => println!("verdict: valid"),
        Verdict::Warning => println!("verdict: warning"),
        Verdict::Confirm => println!("verdict: confirm"),
        Verdict::Blocked => println!("verdict: blocked"),
    }
    for i in &report.issues {
        let tag = match i.severity {
            verify::Severity::Error => "ERROR",
            verify::Severity::Confirm => "CONFIRM",
            verify::Severity::Warning => "WARN",
            verify::Severity::Info => "INFO",
        };
        println!("[{tag}] {}", i.message);
        if let Some(s) = &i.suggestion {
            println!("       suggestion: {s}");
        }
    }
}
