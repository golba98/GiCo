//! Intent-understanding layer: maps natural-language requests to coarse
//! intent classes.
//!
//! Every pattern must match the whole request. One familiar word is never
//! enough: "run the tests" is a test run, "delete the test folder" is not.
//! Anything with a word left over goes to the model (`Intent::Ambiguous`).

use std::{path::Path, sync::LazyLock};

use regex_lite::Regex;

use crate::context::{registry, RawScan};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Intent {
    /// Existing build intents.
    Build,
    Run,
    BuildAndRun,
    Test,
    Clean,
    /// Inspect the current directory.
    ListDir,
    /// Find/search files (optionally by type).
    SearchFiles,
    /// Size-aware filesystem query.
    LargestFiles,
    /// Git status / diff / log / branches.
    GitStatus,
    GitDiff,
    GitLog,
    /// Process / port / socket inspection.
    InspectPort,
    InspectProcess,
    /// Package installation / update.
    InstallPackage,
    /// Disk / memory diagnostics.
    DiskUsage,
    MemoryInfo,
    /// Explain a command (informational; model answers).
    Explain,
    /// Change the shell's working directory to a resolved path.
    NavigateDir,
    /// Repair a failing command (request embeds command/error).
    RepairCommand,
    /// Ambiguous — let the model interpret.
    Ambiguous,
}

impl Intent {
    /// Short human-readable label for the structured prompt contract.
    pub fn label(&self) -> &'static str {
        match self {
            Intent::Build => "build the project",
            Intent::Run => "run the project/program",
            Intent::BuildAndRun => "build and then run the project",
            Intent::Test => "run the project's tests",
            Intent::Clean => "clean build artifacts",
            Intent::ListDir => "list/inspect the current directory",
            Intent::SearchFiles => "search for files",
            Intent::LargestFiles => "find the largest files",
            Intent::GitStatus => "inspect git status",
            Intent::GitDiff => "show recent git changes (diff)",
            Intent::GitLog => "show recent git history",
            Intent::InspectPort => "inspect a network port",
            Intent::InspectProcess => "inspect processes",
            Intent::InstallPackage => "install a package",
            Intent::DiskUsage => "check disk usage",
            Intent::MemoryInfo => "check memory usage",
            Intent::Explain => "explain a command",
            Intent::NavigateDir => "change to another directory",
            Intent::RepairCommand => "repair a failing command",
            Intent::Ambiguous => "general shell task",
        }
    }
}

/// Scan-free classification (used where no RawScan is available, e.g. the
/// prompt template). Git intents still work when the request says "git".
pub fn classify_str(request: &str) -> Intent {
    classify(request, &RawScan::default_for_intent())
}

fn strip_prefix<'a>(text: &'a str, prefix: &str) -> Option<&'a str> {
    text.get(..prefix.len())?
        .eq_ignore_ascii_case(prefix)
        .then(|| text[prefix.len()..].trim_start())
}

/// The request without the polite words in front of it.
fn without_courtesy(request: &str) -> &str {
    let mut text = request.trim();
    while let Some(rest) = [
        "please ",
        "can you ",
        "could you ",
        "would you ",
        "will you ",
        "i want to ",
        "i want you to ",
        "i would like to ",
        "i'd like to ",
        "i need to ",
        "let's ",
        "just ",
        "now ",
    ]
    .iter()
    .find_map(|prefix| strip_prefix(text, prefix))
    {
        text = rest;
    }
    text
}

/// The words of the request itself: no punctuation around them, no courtesy,
/// no program arguments after ` -- ` and no answer to an earlier question.
/// A comma after a word becomes a word of its own.
fn words(request: &str) -> Vec<&str> {
    let request = request.split("\nClarification: ").next().unwrap_or("");
    let request = request.split(" -- ").next().unwrap_or("");
    let mut words = Vec::new();
    for word in without_courtesy(request).split_whitespace() {
        let bare = word
            .trim_start_matches(['¿', '¡'])
            .trim_end_matches(['?', '!', '.', ',', ';']);
        words.push(if bare.is_empty() { word } else { bare });
        if !bare.is_empty() && word.ends_with(',') {
            words.push(",");
        }
    }
    let ends_with = |words: &[&str], end: &[&str]| {
        words.len() > end.len()
            && words[words.len() - end.len()..]
                .iter()
                .zip(end)
                .all(|(a, b)| a.eq_ignore_ascii_case(b))
    };
    while let Some(end) = [
        &["please"][..],
        &["thanks"],
        &["thank", "you"],
        &["for", "me"],
        &["right", "now"],
        &["now"],
        &["again"],
        &[","],
    ]
    .iter()
    .find(|end| ends_with(&words, end))
    {
        words.truncate(words.len() - end.len());
    }
    words
}

/// The words in lowercase, ready for the patterns below.
pub(crate) fn plain(request: &str) -> String {
    let mut text = words(request)
        .into_iter()
        .filter(|word| *word != ",")
        .collect::<Vec<_>>()
        .join(" ")
        .to_lowercase();
    // "lunch the app"
    if let Some((first, rest)) = text.split_once(' ') {
        if first.len().abs_diff("launch".len()) <= 1 && strsim::osa_distance(first, "launch") == 1 {
            text = format!("launch {rest}");
        }
    }
    // A port is only understood when the program is also told about it.
    if let (Some(port), Some((_, arguments))) = (port_number(&text), request.split_once(" -- ")) {
        if arguments.contains(&port.to_string()) {
            text = text.replace(&format!(" on port {port}"), "");
        }
    }
    text
}

/// Extract the user's destination while preserving literal path case.
pub fn navigation_destination(request: &str) -> Option<&str> {
    let request = without_courtesy(request);
    [
        "change the directory to ",
        "change directory to ",
        "change to ",
        "go back to ",
        "go to ",
        "return to ",
        "take me to ",
        "cd to ",
        "cd ",
        "navigate to ",
        "switch to ",
        "open the directory ",
        "browse to ",
        "go back ",
        "go ",
    ]
    .iter()
    .find_map(|prefix| {
        let destination = strip_prefix(request, prefix)?;
        // Bare "go" is also a tool name, as in "go test".
        if matches!(*prefix, "go " | "go back ") && !is_home_destination(destination) {
            return None;
        }
        Some(destination)
    })
}

pub(crate) fn is_home_destination(destination: &str) -> bool {
    let lower = destination
        .trim()
        .trim_end_matches(['.', '!', '?'])
        .to_ascii_lowercase();
    let mut words = lower.split_whitespace();
    let mut first = words.next();
    if matches!(first, Some("my" | "the")) {
        first = words.next();
    }
    match (first, words.next(), words.next()) {
        (Some("~" | "home"), None, None) => true,
        (Some("home"), Some(noun), None) => {
            matches!(noun, "folder" | "dir")
                || (noun.len().abs_diff("directory".len()) <= 1
                    && strsim::osa_distance(noun, "directory") <= 1)
        }
        _ => false,
    }
}

/// True when the whole request is about changing the directory.
pub(crate) fn navigates(request: &str, cwd: &Path) -> bool {
    if registry::previous_directory(request) {
        return true;
    }
    let Some(destination) = navigation_destination(request) else {
        return false;
    };
    let lower = destination.to_lowercase();
    let words: Vec<_> = lower
        .split_whitespace()
        .map(|word| word.trim_end_matches([',', ';', '.', '?', '!']))
        .collect();
    // "go to src and run the tests" asks for more than a directory.
    let more = words.windows(2).any(|pair| {
        matches!(pair[0], "and" | "then" | "&&")
            && matches!(
                pair[1],
                "run"
                    | "list"
                    | "show"
                    | "build"
                    | "test"
                    | "create"
                    | "open"
                    | "start"
                    | "then"
                    | "delete"
                    | "remove"
                    | "make"
                    | "compile"
                    | "find"
                    | "count"
                    | "execute"
                    | "launch"
                    | "install"
                    | "clean"
                    | "commit"
                    | "print"
                    | "check"
                    | "tell"
                    | "ls"
                    | "git"
                    | "cargo"
                    | "npm"
            )
    });
    if more || lower.contains("://") {
        return false;
    }
    let verb = without_courtesy(request);
    if strip_prefix(verb, "switch to ").is_none() && strip_prefix(verb, "change to ").is_none() {
        return true;
    }
    // Branches, users and versions can be switched too. Only a directory counts.
    if words.contains(&"branch") {
        return false;
    }
    is_home_destination(destination)
        || lower.contains(std::path::is_separator)
        || lower.starts_with(['~', '.'])
        || words.iter().any(|word| {
            matches!(
                *word,
                "directory" | "dir" | "folder" | "project" | "repo" | "repository" | "workspace"
            )
        })
        || match registry::resolve_directory(request, cwd) {
            Ok(_) => true,
            Err(question) => question.starts_with("Which "),
        }
}

/// One of these stands for a name that this project really uses, so that one
/// pattern covers every name: a program it can start, or the project itself.
const TARGET: &str = "\u{1}";
const PROJECT: &str = "\u{2}";

const LANGUAGE: &str =
    r"(?:rust|c|c\+\+|cpp|c/c\+\+|python|go|golang|java|javascript|js|typescript|ts|node|nodejs)";
const DETERMINER: &str =
    "(?:(?:the|this|my|our|that|these|all|of|whole|entire|current|existing) )*";
const LOOK: &str = "(?:show|list|display|print|give|see|view|check|get)(?: me)?";
const FOLDER: &str = "(?:this|the|the current|my current) (?:directory|folder|dir)";

type Grammar = Vec<(Intent, Regex)>;

fn grammar(rules: Vec<(Intent, Vec<String>)>) -> Grammar {
    rules
        .into_iter()
        .map(|(intent, patterns)| {
            let whole = format!("^(?:{})$", patterns.join("|"));
            (intent, Regex::new(&whole).expect("constant grammar"))
        })
        .collect()
}

/// Requests about the project here: build, run, test and clean.
static PROJECT_WORK: LazyLock<Grammar> = LazyLock::new(|| {
    let name = "(?:project|app|application|program|package|crate|code|source code|sources|\
                source files|codebase|repo|repository|software|workspace)";
    let thing = format!(
        "(?:it|this|that|everything|all|{DETERMINER}(?:{LANGUAGE} )?(?:{PROJECT}|(?:{PROJECT} )?{name}))"
    );
    let program = format!(
        "(?:{TARGET}|{PROJECT}|project|app|application|program|package|crate|code|script|binary|\
         executable|server|service|daemon|gui|cli|interface|frontend|preview|example|window)"
    );
    let runnable = format!(
        "(?:it|this|that|{DETERMINER}(?:(?:{LANGUAGE}|{TARGET}|{PROJECT}|web|dev|development|local|\
         command line|command-line|graphical|desktop|windowed|main|background|release|debug) )*\
         {program}(?: {program})*)"
    );
    let place = format!(
        "(?: (?:here|in here|(?:in|from) {DETERMINER}(?:{LANGUAGE} )?\
         (?:directory|folder|dir|repo|repository|project|workspace|build)))?"
    );
    let mode = "(?: (?:in (?:release|debug|dev|development)(?: mode)?|\
                (?:with|using|in) (?:the )?(?:release|debug|dev) profile|\
                with profile [a-z0-9_-]+))?";
    let start = "(?:run|start|launch|execute|bring up|start up|fire up|boot up)";
    let build = "(?:build|rebuild|compile)";
    let tests = "(?:tests?|test suite|testsuite|test cases)";
    let js = "(?:npm|pnpm|yarn|bun)";
    grammar(vec![
        (
            Intent::BuildAndRun,
            vec![format!(
                "(?:{build}|make)(?: {thing}| {runnable})?{place} (?:and|then|and then|&&|&) \
                 {start}(?: {runnable})?{place}{mode}"
            )],
        ),
        (
            Intent::Test,
            vec![
                format!(
                    "(?:(?:run|execute|start|launch) (?:(?:the|my|our|all|of|whole|entire|existing) )*\
                     (?:(?:{LANGUAGE}|{PROJECT}|project|project's) )?)?{tests}\
                     (?: (?:for|of|in) {thing})?{place}"
                ),
                format!("test {thing}{place}"),
                format!("(?:cargo|go) test|{js} (?:run )?test"),
            ],
        ),
        (
            Intent::Clean,
            vec![
                format!(
                    "clean(?: up)? (?:{DETERMINER}(?:{LANGUAGE} )?(?:project|crate|package|workspace|\
                     artifacts|(?:project )?build (?:artifacts?|files|outputs?|products|directory|\
                     dir|folder|cache))|(?:the|this|my|our|old|previous) (?:{LANGUAGE} |project )?\
                     build){place}"
                ),
                format!("clean|(?:cargo|go) clean|{js} run clean"),
            ],
        ),
        (
            Intent::Build,
            vec![
                format!("{build}(?: {thing})?{place}"),
                format!("make (?:this|{DETERMINER}(?:{LANGUAGE} )?project)"),
                format!("link {DETERMINER}(?:{LANGUAGE} )?(?:project|program|app|application)"),
                format!("fix the build|(?:cargo|go) build|{js} run build"),
            ],
        ),
        (
            Intent::Run,
            vec![
                format!("{start}(?: {runnable})?{place}{mode}"),
                format!(
                    "open {DETERMINER}(?:(?:{LANGUAGE}|{TARGET}|{PROJECT}|web|graphical|desktop|main) )*\
                     (?:{TARGET}|app|application|gui|interface|window|program|frontend)(?: window)?\
                     (?: i (?:just )?built)?{place}"
                ),
                format!(
                    "(?:see|show|display|view)(?: me)? {DETERMINER}(?:{LANGUAGE} )?(?:gui|\
                     (?:graphical|windowed|desktop|gui) (?:app|application|interface|window|version|\
                     program)){place}"
                ),
                format!(
                    "(?:find|locate) {runnable}(?: (?:built by|made by|in|from|of|for) {DETERMINER}\
                     (?:{LANGUAGE} )?(?:project|repo|repository|directory|folder|build))? \
                     (?:and|then|and then) {start} it"
                ),
                format!("(?:cargo|go) run|{js} (?:run )?(?:start|dev)"),
            ],
        ),
    ])
});

/// Requests that do not depend on the kind of project.
static GENERAL: LazyLock<Grammar> = LazyLock::new(|| {
    let place = format!("(?: (?:here|in here|in {FOLDER}))?");
    let port = "port (?:number )?:?[0-9]{1,5}";
    let user = "(?:process|program|app|application|service|command)";
    let uses = "(?:using|listening on|running on|on|bound to|occupying|holding|blocking|uses)";
    grammar(vec![
        (
            Intent::GitStatus,
            vec![
                format!(
                    "(?:{LOOK} |what's |what is )?(?:the |my |current )*(?:git|repo|repository) status"
                ),
                format!(
                    "(?:{LOOK} |what's |what is )?(?:the )?(?:git )?status of (?:this|the|my) \
                     (?:git )?(?:repo|repository)"
                ),
            ],
        ),
        (
            Intent::GitDiff,
            vec![
                format!(
                    "(?:{LOOK} )?(?:the |my )?(?:(?:recent|uncommitted|unstaged|current|local|git) )*\
                     (?:changes|diff)"
                ),
                "what (?:has |have i |did i )?changed?".into(),
            ],
        ),
        (
            Intent::InspectPort,
            vec![
                format!(
                    "(?:(?:show|tell|find|check|see)(?: me)? )?(?:what's|whats|what is|who's|who is|\
                     (?:what|which) {user}(?: is)?|(?:the )?{user}) (?:currently )?{uses} {port}"
                ),
                format!("(?:(?:check|inspect|show)(?: me)? )?{port}"),
                format!("is (?:anything|something) (?:currently )?{uses} {port}"),
                format!("is {port} (?:in use|used|free|open|taken|busy|available)"),
            ],
        ),
        (
            Intent::InspectProcess,
            vec![
                format!("{LOOK} (?:the |current |currently |running |active |top )*processes"),
                "(?:what|which) processes are running".into(),
                "(?:what|which) processes (?:are using|use|are taking|take)(?: up)? (?:the )?most cpu"
                    .into(),
                "(?:how many|count(?: the)?(?: number of)?) (?:running )?processes(?: are running)?"
                    .into(),
            ],
        ),
        (
            Intent::DiskUsage,
            vec![
                format!(
                    "(?:{LOOK} )?(?:(?:the|my|current|available|remaining) )*(?:disk|storage) \
                     (?:space|usage|use)(?: usage| left)?"
                ),
                "how much (?:free |available )?(?:(?:disk|storage|hard drive) )?(?:space|storage)\
                 (?: is| do i have)?(?: still)?(?: left| free| available| remaining)?\
                 (?: on (?:this|the|my) (?:disk|drive|machine|computer|system|laptop))?"
                    .into(),
            ],
        ),
        (
            Intent::MemoryInfo,
            vec![
                format!(
                    "{LOOK} (?:(?:the|my|current|system|total|free|available) )*(?:memory|ram|mem)\
                     (?: usage| use| info| information| stats)?"
                ),
                "(?:memory|ram) (?:usage|info|stats)".into(),
                "how much (?:free |available )?(?:memory|ram) (?:is|do i have|am i using)(?: still)?\
                 (?: left| free| available| used| in use| remaining)?"
                    .into(),
            ],
        ),
        (
            Intent::LargestFiles,
            vec![
                format!(
                    "(?:(?:{LOOK}|find|what are|which are) )?(?:the )?(?:(?:top )?[0-9]+ )?\
                     (?:largest|biggest)(?: [0-9]+)? (?:log )?files(?: by size)?{place}"
                ),
                format!(
                    "(?:which|what) (?:log )?files (?:take|use|are taking|are using)(?: up)? \
                     (?:the )?most (?:disk )?space{place}"
                ),
            ],
        ),
        (
            Intent::ListDir,
            vec![
                "ls".into(),
                format!("{LOOK} (?:(?:all|of|the) )*files{place}"),
                format!("(?:what's|what is) (?:here|in here|in {FOLDER})"),
                format!("{LOOK} (?:the )?contents(?: of {FOLDER}| here)?"),
                format!("{LOOK} {FOLDER}(?: contents)?"),
                format!("{LOOK} (?:a )?detailed (?:file )?listing(?: of {FOLDER}| here)?"),
            ],
        ),
        (
            Intent::SearchFiles,
            vec![
                format!(
                    "(?:{LOOK}|find|search|search for|locate|look for)(?: me)? (?:(?:all|the|any|my) )*\
                     (?P<kind>[^ ]+) files?(?: (?:here|in here|in (?:this|the|the current|my) \
                     (?:directory|folder|dir|project|repo|repository)))?"
                ),
                "where (?:is|are) (?:the |my )?(?P<name>[^ ]+) files?".into(),
            ],
        ),
    ])
});

fn matching(grammar: &Grammar, text: &str) -> Option<Intent> {
    grammar
        .iter()
        .find(|(_, pattern)| pattern.is_match(text))
        .map(|(intent, _)| *intent)
}

pub fn classify(request: &str, scan: &RawScan) -> Intent {
    let lower = request.to_lowercase();
    let has = |phrases: &[&str]| phrases.iter().any(|p| lower.contains(p));

    // Repair: mentions a command to fix plus error language. The model answers.
    if has(&[
        "fix this command",
        "fix the command",
        "repair",
        "not working",
        "doesn't work",
        "does not work",
        "failed with",
        "error:",
    ]) && (lower.contains('`') || lower.contains("error") || lower.contains("fail"))
    {
        return Intent::RepairCommand;
    }
    let text = plain(request);
    // Questions. The model answers these too.
    if [
        "explain ",
        "what does ",
        "how do i use ",
        "how do i install ",
        "how do you install ",
        "how can i install ",
        "how should i install ",
        "how to install ",
        "what is the difference ",
        "what's the difference ",
        "where does ",
        "what is this project",
    ]
    .iter()
    .any(|question| text.starts_with(question))
    {
        return Intent::Explain;
    }
    if navigates(request, &scan.environment.cwd) {
        return Intent::NavigateDir;
    }
    // No phrase below is this long, and names are marked with control characters.
    if text.len() > 300 || text.contains(char::is_control) {
        return Intent::Ambiguous;
    }
    if let Some(intent) = project_work(&text, scan) {
        let understood = match request.split_once("\nClarification: ") {
            None => true,
            Some((_, answer)) => {
                answer.trim().parse::<usize>().is_ok()
                    || mark_names(&answer.trim().to_lowercase(), scan)
                        .is_some_and(|marked| marked == TARGET || marked == PROJECT)
            }
        };
        return if understood {
            intent
        } else {
            Intent::Ambiguous
        };
    }
    if request.contains("\nClarification: ") {
        return Intent::Ambiguous;
    }
    if history(request).is_some() {
        return Intent::GitLog;
    }
    if package_name(request).is_some() {
        return Intent::InstallPackage;
    }
    match matching(&GENERAL, &text) {
        // "changes" could be anything outside a repository.
        Some(Intent::GitDiff) if scan.git.branch.is_none() && !text.contains("git") => {
            Intent::Ambiguous
        }
        intent => intent.unwrap_or(Intent::Ambiguous),
    }
}

/// Build, run, test or clean, when the request fits the project that is here.
fn project_work(text: &str, scan: &RawScan) -> Option<Intent> {
    let intent = matching(&PROJECT_WORK, text).or_else(|| {
        starts_project_work(text)
            .then(|| matching(&PROJECT_WORK, &mark_names(text, scan)?))
            .flatten()
    })?;
    text.split(' ')
        .enumerate()
        .all(|(i, word)| fits_project(word, i, scan))
        .then_some(intent)
}

/// A language or tool named in the request must be the one this project uses.
fn fits_project(word: &str, position: usize, scan: &RawScan) -> bool {
    let project = scan.project.as_ref();
    if position == 0 {
        let system = match word {
            "cargo" => "Cargo",
            "go" => "Go modules",
            "npm" | "pnpm" | "yarn" | "bun" => word,
            _ => return true,
        };
        return project.is_none_or(|p| p.build_system.as_deref() == Some(system));
    }
    let languages: &[&str] = match word {
        "rust" => &["Rust"],
        "c" | "c++" | "cpp" | "c/c++" => &["C++", "C"],
        "python" => &["Python"],
        "go" | "golang" => &["Go"],
        "java" => &["Java"],
        "javascript" | "js" | "node" | "nodejs" => &["JavaScript", "TypeScript"],
        "typescript" | "ts" => &["TypeScript"],
        "script" => &["Python"],
        _ => return true,
    };
    match project {
        // A plain Makefile does not say which language it builds.
        Some(p) if p.kind == "Make" => true,
        Some(p) => p.languages.iter().any(|l| languages.contains(&l.as_str())),
        // Loose C++ sources are the only ones GiCo can build without a project.
        None => {
            languages.contains(&"C++")
                || !scan
                    .entries
                    .iter()
                    .any(|e| e.kind == crate::context::fs::FileKind::Source)
        }
    }
}

/// True when the request starts like a project task, whatever comes after.
pub(crate) fn starts_project_work(request: &str) -> bool {
    matches!(
        plain(request).split(' ').next(),
        Some(
            "run"
                | "start"
                | "launch"
                | "execute"
                | "open"
                | "bring"
                | "build"
                | "rebuild"
                | "compile"
                | "test"
                | "clean"
                | "find"
                | "fire"
                | "boot"
        )
    )
}

/// True when an unusual phrase may still ask to start this project's program.
pub(crate) fn may_launch(request: &str) -> bool {
    plain(request).split(' ').any(|word| {
        matches!(
            word,
            "run"
                | "start"
                | "launch"
                | "execute"
                | "open"
                | "play"
                | "try"
                | "use"
                | "boot"
                | "fire"
                | "spin"
                | "preview"
                | "app"
                | "application"
                | "gui"
                | "interface"
                | "window"
                | "game"
                | "server"
        )
    })
}

/// Replace the names this project uses by their marks. None if there are none.
fn mark_names(text: &str, scan: &RawScan) -> Option<String> {
    scan.project.as_ref()?;
    // For a name that means both, the project comes first.
    let mut names: Vec<_> = registry::project_names(&scan.environment.cwd)
        .into_iter()
        .map(|name| (name, PROJECT))
        .chain(
            crate::launch::target_names(scan)
                .into_iter()
                .map(|name| (name, TARGET)),
        )
        .map(|(name, mark)| (name.to_lowercase(), mark))
        .filter(|(name, _)| !name.trim().is_empty())
        .collect();
    names.sort_by_key(|(name, _)| std::cmp::Reverse(name.len()));
    let mut marked = format!(" {text} ");
    for (name, mark) in names {
        marked = marked.replace(&format!(" {} ", name.trim()), &format!(" {mark} "));
    }
    let marked = marked.trim_matches(' ');
    (marked != text).then(|| marked.to_owned())
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum ProjectQuestion {
    Purpose,
    Entrypoints,
}

/// A question about this very project that its files can answer.
pub(crate) fn project_question(request: &str, root: &Path) -> Option<ProjectQuestion> {
    static QUESTIONS: LazyLock<[Regex; 2]> = LazyLock::new(|| {
        let ask = "(?:what's|what is|what are|show(?: me)?|tell me|list|find|describe|explain)";
        let project = format!(
            "(?:(?:(?:the|this|my|current) )?(?:project|app|application|program|repo|repository)|\
             (?:(?:the|this|my) )?(?:project )?{PROJECT}(?: project)?)"
        );
        [
            format!("{ask} (?:the )?(?:main )?purpose of {project}|{ask} {project} for"),
            format!(
                "where does {project} start|(?:{ask}|where is|where are) (?:the )?entrypoints?\
                 (?: (?:of|in|for) {project})?"
            ),
        ]
        .map(|pattern| Regex::new(&format!("^(?:{pattern})$")).expect("constant grammar"))
    });
    let mut text = plain(request);
    if !text.contains("purpose")
        && !text.contains("start")
        && !text.contains("entrypoint")
        && !text.ends_with(" for")
    {
        return None;
    }
    for name in registry::project_names(root) {
        text = format!(" {text} ")
            .replace(
                &format!(" {} ", name.to_lowercase()),
                &format!(" {PROJECT} "),
            )
            .trim()
            .to_owned();
    }
    match QUESTIONS.each_ref().map(|q| q.is_match(&text)) {
        [true, _] => Some(ProjectQuestion::Purpose),
        [_, true] => Some(ProjectQuestion::Entrypoints),
        _ => None,
    }
}

/// A request for past commits.
#[derive(Debug, PartialEq)]
pub(crate) struct History {
    pub limit: usize,
    pub subjects: bool,
    pub file: Option<String>,
}

/// Parse a request for past commits. Every word must be understood.
pub(crate) fn history(request: &str) -> Option<History> {
    let original: Vec<_> = words(request).into_iter().filter(|w| *w != ",").collect();
    let lower: Vec<_> = original.iter().map(|w| w.to_lowercase()).collect();
    let word = |i: usize| lower.get(i).map_or("", String::as_str);
    let number = |word: &str| {
        word.parse::<usize>().ok().or_else(|| {
            [
                "one", "two", "three", "four", "five", "six", "seven", "eight", "nine", "ten",
            ]
            .iter()
            .position(|n| *n == word)
            .map(|n| n + 1)
        })
    };
    let (mut limit, mut file) = (None, None);
    let (mut commits, mut git, mut log, mut single, mut subjects) =
        (false, false, false, false, false);
    let mut i = 0;
    while i < lower.len() {
        let previous = if i > 0 { word(i - 1) } else { "" };
        if let Some(n) = number(word(i)) {
            if n == 0 || limit.replace(n).is_some() {
                return None;
            }
            i += 1;
            continue;
        }
        match word(i) {
            "commits" => commits = true,
            // "commit" can also be the thing to do, as in "git commit".
            "commit"
                if matches!(
                    previous,
                    "last" | "latest" | "newest" | "recent" | "the" | "most" | "only" | "show"
                ) || number(previous).is_some()
                    || matches!(word(i + 1), "history" | "log" | "subject" | "subjects") =>
            {
                commits = true;
                single = !matches!(word(i + 1), "history" | "log");
            }
            "subject" | "subjects" => subjects = true,
            "git" => git = true,
            "log" | "history" => log = true,
            // "newest first" is the usual order. "The first commit" is not.
            "first" if matches!(previous, "newest" | "latest" | "recent") => (),
            "in" if matches!(word(i + 1), "this" | "the" | "my")
                && matches!(word(i + 2), "repo" | "repository" | "project") =>
            {
                i += 2;
            }
            "recent" | "last" | "latest" | "newest" | "most" | "the" | "briefly" | "show"
            | "me" | "list" | "oneline" | "only" | "that" | "give" | "display" => (),
            "touching" | "affecting" | "changed" | "for" if file.is_none() => {
                i += 1;
                file = Some((*original.get(i)?).to_owned());
            }
            _ => return None,
        }
        i += 1;
    }
    (commits || git && log).then(|| History {
        limit: limit.unwrap_or(if single && !subjects { 1 } else { 10 }),
        subjects,
        file,
    })
}

/// The file name patterns for a search request ("cpp files" -> "*.cpp"),
/// separated by spaces.
pub fn search_pattern(request: &str) -> Option<String> {
    let text = plain(request);
    let kind = GENERAL
        .iter()
        .filter(|(intent, _)| *intent == Intent::SearchFiles)
        .find_map(|(_, pattern)| Some(pattern.captures(&text)?.name("kind")?.as_str()))?;
    let patterns = match kind {
        "cpp" | "c++" => "*.cpp",
        "c" => "*.c",
        "header" | "headers" => "*.h *.hh *.hpp *.hxx",
        "rust" => "*.rs",
        "python" | "py" => "*.py",
        "typescript" | "ts" => "*.ts",
        "javascript" | "js" => "*.js",
        "go" | "golang" => "*.go",
        "java" => "*.java",
        "markdown" | "md" => "*.md",
        "text" | "txt" => "*.txt",
        "json" => "*.json",
        "yaml" => "*.yaml",
        "toml" => "*.toml",
        "png" => "*.png",
        "jpg" => "*.jpg",
        "jpeg" => "*.jpeg",
        "gif" => "*.gif",
        "pdf" => "*.pdf",
        "log" => "*.log",
        "sh" | "shell" => "*.sh",
        glob => {
            let extension = glob.strip_prefix("*.")?;
            return (!extension.is_empty() && extension.chars().all(|c| c.is_ascii_alphanumeric()))
                .then(|| glob.to_owned());
        }
    };
    Some(patterns.to_owned())
}

/// The port a request names ("port 3000" -> 3000).
pub fn port_number(request: &str) -> Option<u16> {
    let lower = request.to_lowercase();
    let words: Vec<_> = lower
        .split(|c: char| !c.is_alphanumeric())
        .filter(|word| !word.is_empty())
        .collect();
    words.iter().enumerate().find_map(|(i, word)| {
        let number = match word.strip_prefix("port")? {
            "" => words.get(i + 1)?,
            attached => attached,
        };
        number.parse().ok()
    })
}

/// The packages an install request names, separated by spaces. None when it
/// asks for anything else, such as "install the requirements".
pub fn package_name(request: &str) -> Option<String> {
    let words = words(request);
    let lower: Vec<_> = words.iter().map(|word| word.to_lowercase()).collect();
    if lower.first()? != "install" {
        return None;
    }
    let mut end = words.len();
    if end > 3
        && lower[end - 3] == "on"
        && matches!(lower[end - 2].as_str(), "this" | "my")
        && matches!(
            lower[end - 1].as_str(),
            "machine" | "computer" | "system" | "laptop"
        )
    {
        end -= 3;
    }
    let plural = lower[end - 1] == "packages";
    if plural || lower[end - 1] == "package" {
        end -= 1;
    }
    let mut names = Vec::new();
    for part in words[1..end.max(1)].split(|w| matches!(*w, "," | "and" | "&" | "plus")) {
        let part = part
            .iter()
            .copied()
            .skip_while(|w| matches!(*w, "the" | "package" | "packages"))
            .collect::<Vec<_>>();
        match part[..] {
            [] => {}
            [name] if is_package(name) => names.push(name),
            // Two words in a row could be one name: "google chrome".
            _ => return None,
        }
    }
    // "install the python packages" does not mean Python itself.
    (!names.is_empty() && !(plural && names.len() < 2)).then(|| names.join(" "))
}

/// Could this be the name of a package, rather than a word that describes some?
fn is_package(name: &str) -> bool {
    let version = |rest: &str| rest.starts_with(|c: char| c.is_ascii_digit());
    name.starts_with(|c: char| c.is_ascii_alphanumeric())
        && name.contains(|c: char| c.is_ascii_alphabetic())
        && name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.' | '+' | ':'))
        // "python3.12" is a package. "node.js" and "tool.deb" are not.
        && name.split('.').skip(1).all(version)
        && !matches!(
            name.to_lowercase().as_str(),
            "a" | "an" | "the" | "it" | "this" | "that" | "these" | "them" | "those" | "everything"
                | "all" | "any" | "some" | "my" | "latest" | "newest" | "version" | "package"
                | "packages" | "dependency" | "dependencies" | "deps" | "requirement"
                | "requirements" | "update" | "updates" | "upgrade" | "upgrades" | "module"
                | "modules" | "library" | "libraries" | "libs" | "software" | "app" | "apps"
                | "application" | "applications" | "program" | "programs" | "project" | "tool"
                | "tools" | "driver" | "drivers" | "font" | "fonts" | "plugin" | "plugins"
                | "extension" | "extensions" | "hook" | "hooks" | "missing"
        )
}

/// True when the request explicitly asks for a graphical/desktop application.
pub fn wants_gui(request: &str) -> bool {
    let r = request.to_lowercase();
    r.split(|c: char| !c.is_alphanumeric())
        .any(|word| matches!(word, "graphical" | "gui" | "windowed"))
        || r.contains("desktop app")
        || r.contains("the app window")
        || r.contains("open the app i built")
}

/// True when the request asks for a background service/daemon.
pub fn wants_service(request: &str) -> bool {
    let r = request.to_lowercase();
    r.split(|c: char| !c.is_alphanumeric())
        .any(|word| matches!(word, "service" | "daemon" | "server"))
}
