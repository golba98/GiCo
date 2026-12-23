//! Only `src/platform/` may know which operating system GiCo runs on.

use std::path::{Path, PathBuf};

/// Signs of code that works on one system only.
const FORBIDDEN: &[&str] = &[
    "cfg(target_os",
    "cfg(unix",
    "cfg(windows",
    "cfg(not(unix",
    "cfg(not(windows",
    "cfg(not(target_os",
    "cfg!(",
    "consts::OS",
    "std::os::unix",
    "std::os::windows",
    "std::os::fd",
    "os::unix",
    "os::windows",
    "libc::",
    "windows_sys",
    "/proc",
    // `platform::canonicalize` gives a path without `\\?\` on Windows.
    ".canonicalize()",
];

fn sources(dir: &Path, found: &mut Vec<PathBuf>) {
    for entry in std::fs::read_dir(dir).unwrap().flatten() {
        let path = entry.path();
        if path.is_dir() {
            sources(&path, found);
        } else if path.extension().is_some_and(|e| e == "rs") {
            found.push(path);
        }
    }
}

#[test]
fn only_the_platform_module_knows_the_system() {
    let src = Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
    let mut files = Vec::new();
    sources(&src, &mut files);
    assert!(files.len() > 40, "only {} files found", files.len());
    let mut wrong = Vec::new();
    for file in files {
        let name = file.strip_prefix(&src).unwrap();
        // The vendored process group code is used by `platform/unix` only. The
        // benchmark runs commands in a Linux sandbox, which it has to describe.
        if name.starts_with("platform")
            || name.starts_with("vendor")
            || name.ends_with("gico-bench.rs")
        {
            continue;
        }
        let text = std::fs::read_to_string(&file).unwrap();
        for (number, line) in text.lines().enumerate() {
            if let Some(sign) = FORBIDDEN.iter().find(|sign| line.contains(*sign)) {
                wrong.push(format!("{}:{}: {sign}", name.display(), number + 1));
            }
        }
    }
    assert!(
        wrong.is_empty(),
        "move to src/platform:\n{}",
        wrong.join("\n")
    );
}
