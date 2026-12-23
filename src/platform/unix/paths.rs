use std::path::{Component, Path, PathBuf};

/// Resolve `.` and `..` without touching the filesystem.
pub fn normalize(path: &Path) -> PathBuf {
    let mut out = PathBuf::from("/");
    for part in path.components() {
        match part {
            Component::Normal(name) => out.push(name),
            Component::ParentDir => {
                out.pop();
            }
            _ => {}
        }
    }
    out
}

/// Writing here goes to hardware instead of a file.
pub fn is_device(path: &Path) -> bool {
    let device = |path: &Path| {
        path.starts_with("/dev")
            && path != Path::new("/dev")
            && !["null", "zero", "full", "tty", "stdin", "stdout", "stderr"]
                .iter()
                .any(|name| path == Path::new("/dev").join(name))
            && !["/dev/fd", "/dev/pts", "/dev/shm"]
                .iter()
                .any(|dir| path.starts_with(dir))
            // A terminal window. Linux has these in /dev/pts.
            && !(cfg!(target_os = "macos") && path.to_string_lossy().starts_with("/dev/ttys"))
    };
    let plain = normalize(path);
    if plain.starts_with("/dev") {
        return device(&plain);
    }
    path.canonicalize().is_ok_and(|real| device(&real))
}

/// The words of a request, with quotes as in a shell.
pub fn words(text: &str) -> Option<Vec<String>> {
    shlex::split(text)
}

/// A path in the form in which two texts for the same file are equal.
pub fn comparable(path: &str) -> std::borrow::Cow<'_, str> {
    path.into()
}
