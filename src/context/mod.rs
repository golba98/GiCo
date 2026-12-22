//! Context engine: collects verified, read-only facts about the environment.
//! `discovery` turns them into the prompt.

pub mod cache;
pub mod cmake;
pub mod env;
pub mod fs;
pub mod git;
pub mod project;
pub mod prompt;
pub mod relevance;

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

pub use cache::Cache;
pub use env::Environment;
pub use fs::FileEntry;
pub use git::GitInfo;
pub use project::ProjectInfo;

/// A fully collected, request-scoped context ready to be rendered into a prompt.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Context {
    pub environment: Environment,
    /// Files selected by relevance within the token budget.
    pub files: Vec<FileEntry>,
    /// Total entries discovered before selection (may exceed `files.len()`).
    pub total_discovered: usize,
    /// Number of files omitted from the listing because of the budget.
    pub omitted: usize,
    pub project: Option<ProjectInfo>,
    pub git: GitInfo,
    pub request: String,
    pub excluded_sensitive: usize,
    pub excluded_injection: usize,
    pub budget_tokens: usize,
    pub estimated_tokens: usize,
    /// Classified intent label (structured model-input contract).
    pub intent: String,
    /// Verified constraints/prerequisites (stale build trees, missing tools).
    pub constraints: Vec<String>,
}

/// Raw, request-independent scan of a directory. This is what gets cached.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RawScan {
    pub environment: Environment,
    pub entries: Vec<FileEntry>,
    pub total_discovered: usize,
    pub project: Option<ProjectInfo>,
    pub git: GitInfo,
    pub excluded_sensitive: usize,
    pub excluded_injection: usize,
    /// Top-level directories that were skipped (heavy/excluded, e.g. build/).
    pub skipped_dirs: Vec<String>,
    /// Configured CMake build trees (contain CMakeCache.txt), e.g. ["build"].
    #[serde(default)]
    pub cmake_build_dirs: Vec<String>,
}

/// Configuration for the context engine.
#[derive(Debug, Clone)]
pub struct EngineConfig {
    /// Maximum directory entries scanned (hard cap, read-only).
    pub max_entries: usize,
    /// Maximum directory depth below the working directory.
    pub max_depth: usize,
    /// Token budget for the rendered context (approx. chars/4).
    pub budget_tokens: usize,
    /// Cache directory; None disables caching.
    pub cache_dir: Option<PathBuf>,
}

impl Default for EngineConfig {
    fn default() -> Self {
        Self {
            max_entries: 400,
            max_depth: 3,
            budget_tokens: 700,
            cache_dir: Some(default_cache_dir()),
        }
    }
}

pub fn default_cache_dir() -> PathBuf {
    if let Some(xdg) = std::env::var_os("XDG_CACHE_HOME") {
        return PathBuf::from(xdg).join("gico");
    }
    match std::env::var_os("HOME") {
        Some(home) => PathBuf::from(home).join(".cache").join("gico"),
        None => PathBuf::from(".gico-cache"),
    }
}

/// The reusable context engine.
pub struct ContextEngine {
    pub config: EngineConfig,
}

impl ContextEngine {
    pub fn new(config: EngineConfig) -> Self {
        Self { config }
    }

    /// Collect context for `request` in the current working directory.
    pub fn collect(&self, request: &str) -> std::io::Result<Context> {
        let cwd = std::env::current_dir()?;
        self.collect_at(&cwd, request)
    }

    /// Collect context for `request` rooted at `dir`.
    pub fn collect_at(&self, dir: &Path, request: &str) -> std::io::Result<Context> {
        let raw = match &self.config.cache_dir {
            Some(cache_dir) => {
                let cache = Cache::new(cache_dir.clone());
                cache.get_or_scan(dir, || self.scan(dir))
            }
            None => self.scan(dir),
        }?;

        Ok(self.context_from_scan(&raw, request))
    }

    pub fn context_from_scan(&self, raw: &RawScan, request: &str) -> Context {
        self.context_with_evidence(raw, request).0
    }

    /// The context, and what is remembered about the project. The file list gets
    /// what is left of the budget after the rest of the prompt.
    pub(crate) fn context_with_evidence(
        &self,
        raw: &RawScan,
        request: &str,
    ) -> (Context, serde_json::Value) {
        let budget = self.config.budget_tokens;
        let mut ctx = Context {
            environment: raw.environment.clone(),
            files: Vec::new(),
            total_discovered: raw.total_discovered,
            omitted: 0,
            project: raw.project.clone(),
            git: raw.git.clone(),
            request: request.to_string(),
            excluded_sensitive: raw.excluded_sensitive,
            excluded_injection: raw.excluded_injection,
            budget_tokens: budget,
            estimated_tokens: 0,
            intent: crate::intent::classify(request, raw).label().to_string(),
            constraints: build_constraints(&raw.environment.cwd, raw),
        };
        let evidence = registry::evidence(raw);
        let prompt_tokens = |ctx: &Context| {
            let mut facts =
                crate::discovery::verified_facts(ctx, &evidence, budget.saturating_mul(4));
            facts["files"] = ctx.files.iter().map(|file| file.path.as_str()).collect();
            estimate_tokens(&crate::discovery::render(request, &facts, false, None))
        };
        ctx.files = relevance::select(raw, request, budget.saturating_sub(prompt_tokens(&ctx)));
        ctx.omitted = raw.entries.len().saturating_sub(ctx.files.len());
        ctx.estimated_tokens = prompt_tokens(&ctx);
        (ctx, evidence)
    }

    /// Read-only scan of `dir` (no request scoping, no caching).
    pub fn scan(&self, dir: &Path) -> std::io::Result<RawScan> {
        let environment = env::collect(dir);
        let scan = fs::scan(dir, self.config.max_entries, self.config.max_depth);
        let git = git::collect(dir);
        let mut raw = RawScan {
            environment,
            entries: scan.entries,
            total_discovered: scan.total_discovered,
            project: None,
            git,
            excluded_sensitive: scan.excluded_sensitive,
            excluded_injection: scan.excluded_injection,
            skipped_dirs: scan.skipped_dirs,
            cmake_build_dirs: scan.cmake_build_dirs,
        };
        raw.project = project::detect(&raw);
        Ok(raw)
    }
}

impl ContextEngine {
    /// Render the compact prompt for a collected context.
    pub fn render_prompt(&self, ctx: &Context) -> String {
        prompt::render(ctx)
    }
}

/// Rough size in tokens (characters / 4), the usual estimate for local models.
fn estimate_tokens(text: &str) -> usize {
    text.chars().count() / 4 + 1
}

/// Verified constraints for the model-input contract: CMake build trees that
/// are demonstrably stale (never usable), valid configured trees, and declared
/// executable targets. Read-only, bounded to the discovered build dirs.
fn build_constraints(dir: &Path, raw: &RawScan) -> Vec<String> {
    let mut out = Vec::new();
    if !raw.cmake_build_dirs.is_empty() {
        let trees = cmake::discover_build_trees(dir, &raw.cmake_build_dirs);
        for t in &trees {
            if t.valid {
                out.push(format!("valid configured CMake build dir: {}", t.dir));
            } else if let Some(r) = &t.stale_reason {
                out.push(format!("stale CMake build dir {} is unusable: {r}", t.dir));
            }
        }
    }
    if let Some(p) = &raw.project {
        if !p.executable_targets.is_empty() {
            out.push(format!(
                "declared executable targets: {}",
                p.executable_targets.join(", ")
            ));
        }
    }
    out
}

impl RawScan {
    /// Empty scan for intent classification without filesystem context.
    pub fn default_for_intent() -> RawScan {
        RawScan {
            environment: env::collect(Path::new(".")),
            entries: Vec::new(),
            total_discovered: 0,
            project: None,
            git: git::GitInfo::default(),
            excluded_sensitive: 0,
            excluded_injection: 0,
            skipped_dirs: Vec::new(),
            cmake_build_dirs: Vec::new(),
        }
    }
}

/// Decide whether a request should short-circuit with an informational
/// (non-executable) response because there is nothing buildable here.
/// Returns (title, detail) when applicable.
pub fn informational_response(request: &str, scan: &RawScan) -> Option<(String, String)> {
    if scan.project.is_some() {
        let asked = super::intent::project_question(request, &scan.environment.cwd)?;
        let evidence = registry::evidence(scan);
        let facts = &evidence["observations"];
        if asked == super::intent::ProjectQuestion::Purpose {
            let purpose = evidence["preferences"]["purpose"]
                .as_str()
                .or(facts["purpose"].as_str())?;
            return Some((purpose.to_owned(), String::new()));
        }
        let paths = facts["entrypoints"]
            .as_array()?
            .iter()
            .take(8)
            .filter_map(|e| e["path"].as_str())
            .collect::<Vec<_>>();
        return (!paths.is_empty()).then(|| (paths.join(", "), "Project entrypoints".into()));
    }
    if crate::query::Query::parse(request).is_some()
        || !matches!(
            crate::intent::classify(request, scan),
            crate::intent::Intent::Build
                | crate::intent::Intent::BuildAndRun
                | crate::intent::Intent::Test
                | crate::intent::Intent::Run
                | crate::intent::Intent::Clean
        )
    {
        return None;
    }
    let words = relevance::words(request);
    // "start the server" and "run the script" may mean something outside any project.
    if words
        .iter()
        .any(|w| matches!(w.as_str(), "server" | "service" | "daemon" | "script"))
    {
        return None;
    }
    let source_count = scan
        .entries
        .iter()
        .filter(|e| matches!(e.kind, fs::FileKind::Source | fs::FileKind::Header))
        .count();
    if source_count > 0 {
        return None;
    }
    let lang = language_from_request(request, &words).unwrap_or("");
    let what = if lang.is_empty() {
        "project".to_string()
    } else {
        format!("{lang} project")
    };
    let title = format!("No buildable {what} found.");
    let detail = if scan.total_discovered == 0 {
        "This directory is empty — no files detected.".to_string()
    } else if !scan.skipped_dirs.is_empty() && scan.entries.is_empty() {
        format!(
            "Only excluded directories ({}) were found; no source files or build configuration detected.",
            scan.skipped_dirs.iter().map(|d| format!("{d}/")).collect::<Vec<_>>().join(", ")
        )
    } else {
        "No source files or build configuration detected.".to_string()
    };
    Some((title, detail))
}

fn language_from_request(request: &str, words: &[String]) -> Option<&'static str> {
    let lower = request.to_lowercase();
    // Substring checks first: "c++" does not survive word tokenization.
    if lower.contains("c++") || lower.contains("cpp") || lower.contains("c/c++") {
        return Some("C++");
    }
    for w in words {
        match w.as_str() {
            "rust" | "cargo" => return Some("Rust"),
            "python" | "py" => return Some("Python"),
            "javascript" | "typescript" | "node" | "js" | "ts" => {
                return Some("JavaScript/TypeScript")
            }
            "golang" => return Some("Go"),
            "java" => return Some("Java"),
            _ => {}
        }
    }
    if lower.contains("golang") {
        return Some("Go");
    }
    None
}
pub mod cargo;
pub mod registry;
