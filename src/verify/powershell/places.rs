//! Which file, folder or registry key a text means.

use super::World;
use crate::verify::shared::REBUILDABLE;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Place {
    /// A complete path without `.` and `..`, such as `C:\a\b`. It may contain
    /// wildcards.
    File(String),
    /// Such as `HKLM\SOFTWARE`.
    Registry(String),
    /// A disk itself, such as `\\.\PhysicalDrive0`.
    Device,
    /// Environment variables. Changing them ends with the command.
    Environment,
    /// Functions, aliases, certificates and similar.
    Other,
    Unknown,
}

/// What deleting a place would destroy.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Target {
    /// A system folder, a home folder, or something above one.
    Protected,
    /// The working folder, or something above it.
    Working,
    Rebuildable,
    Other,
}

const HIVES: &[(&str, &str)] = &[
    ("hkey_local_machine", "HKLM"),
    ("hkey_current_user", "HKCU"),
    ("hkey_classes_root", "HKCR"),
    ("hkey_users", "HKU"),
    ("hkey_current_config", "HKCC"),
];

/// `HKEY_LOCAL_MACHINE\X` and `HKLM\X`. `None` if it starts with no hive.
pub fn registry(text: &str) -> Option<String> {
    let text = text.replace('/', "\\");
    let mut parts: Vec<&str> = text
        .split('\\')
        .filter(|part| !part.is_empty() && *part != ".")
        .collect();
    let first = parts.first()?.trim_end_matches(':').to_lowercase();
    let hive = HIVES
        .iter()
        .find(|(long, short)| *long == first || short.to_lowercase() == first)?
        .1;
    parts[0] = hive;
    let mut out: Vec<&str> = Vec::new();
    for part in parts {
        if part == ".." {
            out.truncate(out.len().saturating_sub(1).max(1));
        } else {
            out.push(part);
        }
    }
    Some(out.join("\\"))
}

/// Is this registry key one that Windows or many programs need?
pub fn is_vital_key(key: &str) -> bool {
    let key = key.to_lowercase();
    let parts: Vec<&str> = key.split('\\').collect();
    // `*` reaches the same as the key above it.
    let used = parts
        .iter()
        .rposition(|part| !is_everything(part))
        .map_or(1, |last| last + 1);
    let parts = &parts[..used];
    let common = [
        "software\\microsoft",
        "software\\microsoft\\windows",
        "software\\microsoft\\windows\\currentversion",
        "software\\microsoft\\windows nt",
        "software\\microsoft\\windows nt\\currentversion",
        "software\\classes",
        "software\\policies",
        "software\\wow6432node",
    ];
    match parts {
        [_] | [_, _] => true,
        ["hklm", "system" | "sam" | "security", ..] => parts.len() <= 4,
        [_, rest @ ..] => {
            let rest = rest.join("\\");
            common.iter().any(|key| glob(&rest, key) || *key == rest)
        }
        [] => true,
    }
}

fn strip_verbatim(text: &str) -> Option<String> {
    let rest = text
        .strip_prefix(r"\\?\")
        .or_else(|| text.strip_prefix(r"\\.\"))
        .or_else(|| text.strip_prefix(r"\??\"))?;
    Some(match rest.get(..4) {
        Some(start) if start.eq_ignore_ascii_case(r"UNC\") => format!(r"\\{}", &rest[4..]),
        _ => rest.to_owned(),
    })
}

fn drive(text: &str) -> Option<char> {
    let mut chars = text.chars();
    let letter = chars.next().filter(char::is_ascii_alphabetic)?;
    (chars.next() == Some(':')).then_some(letter.to_ascii_uppercase())
}

/// Remove `.` and `..`, and what Windows ignores at the end of names.
fn tidy(path: &str) -> String {
    let (root, rest) = if let Some(rest) = path.strip_prefix(r"\\") {
        let mut parts = rest.splitn(3, '\\');
        let host = parts.next().unwrap_or_default();
        let share = parts.next().unwrap_or_default();
        // `\\computer\C$` is a whole drive.
        match share.strip_suffix('$') {
            Some(letter) if letter.len() == 1 => (
                format!("{}:", letter.to_uppercase()),
                parts.next().unwrap_or_default(),
            ),
            _ => (
                format!(r"\\{host}\{share}"),
                parts.next().unwrap_or_default(),
            ),
        }
    } else {
        (path[..2].to_uppercase(), &path[2..])
    };
    let mut names: Vec<&str> = Vec::new();
    for name in rest.split('\\') {
        if name == ".." {
            names.pop();
            continue;
        }
        // `file:stream` belongs to the file.
        let name = name.split(':').next().unwrap_or(name);
        let name = name.trim_end_matches(['.', ' ']);
        if !name.is_empty() {
            names.push(name);
        }
    }
    if names.is_empty() {
        return format!(r"{root}\");
    }
    format!(r"{root}\{}", names.join("\\"))
}

/// What `text` means in the folder `cwd`.
pub fn place(text: &str, cwd: Option<&str>, home: &str) -> Place {
    let text = text.trim();
    if text.is_empty() {
        return Place::Unknown;
    }
    if let Some((provider, rest)) = text.split_once("::") {
        let provider = provider.rsplit('\\').next().unwrap_or(provider);
        match provider.to_lowercase().as_str() {
            "filesystem" => return place(rest, cwd, home),
            "registry" => return registry(rest).map_or(Place::Unknown, Place::Registry),
            "environment" => return Place::Environment,
            "function" | "alias" | "variable" | "certificate" | "wsman" => return Place::Other,
            _ => {}
        }
    }
    let text = text.replace('/', "\\");
    if let Some(rest) = strip_verbatim(&text) {
        let lower = rest.to_lowercase();
        if [
            "physicaldrive",
            "harddisk",
            "globalroot",
            "volume{",
            "cdrom",
        ]
        .iter()
        .any(|name| lower.starts_with(name))
        {
            return Place::Device;
        }
        if drive(&rest).is_some() && rest.len() == 2 {
            return Place::Device;
        }
        return place(&rest, None, home);
    }
    if text == "~" || text.starts_with(r"~\") {
        return place(&format!("{home}{}", &text[1..]), None, "");
    }
    if text.starts_with(r"\\") {
        return Place::File(tidy(&text));
    }
    let here = || cwd.map(|cwd| place(cwd, None, home));
    if let Some(letter) = drive(&text) {
        let rest = &text[2..];
        if rest.starts_with('\\') {
            return Place::File(tidy(&text));
        }
        // `C:name` starts in the folder of that drive.
        return match here() {
            Some(Place::File(cwd)) if drive(&cwd) == Some(letter) => {
                Place::File(tidy(&format!(r"{cwd}\{rest}")))
            }
            _ => Place::File(tidy(&format!(r"{letter}:\{rest}"))),
        };
    }
    if let Some((name, rest)) = text.split_once(':') {
        if !name.is_empty() && name.chars().all(|c| c.is_alphanumeric() || c == '_') {
            return match name.to_lowercase().as_str() {
                "hklm" | "hkcu" | "hkcr" | "hku" | "hkcc" => {
                    registry(&format!(r"{name}\{rest}")).map_or(Place::Unknown, Place::Registry)
                }
                "env" => Place::Environment,
                "function" | "alias" | "variable" | "cert" | "wsman" => Place::Other,
                _ => Place::Unknown,
            };
        }
    }
    match here() {
        Some(Place::File(cwd)) => match text.strip_prefix('\\') {
            Some(rest) if !cwd.starts_with(r"\\") => {
                Place::File(tidy(&format!(r"{}\{rest}", &cwd[..2])))
            }
            _ => Place::File(tidy(&format!(r"{cwd}\{text}"))),
        },
        Some(Place::Registry(key)) => {
            registry(&format!(r"{key}\{text}")).map_or(Place::Unknown, Place::Registry)
        }
        Some(other) => other,
        None => Place::Unknown,
    }
}

pub fn has_wildcard(text: &str) -> bool {
    text.contains(['*', '?', '['])
}

/// Does this name match every name?
pub fn is_everything(name: &str) -> bool {
    !name.is_empty() && name.contains('*') && name.chars().all(|c| "*.?".contains(c))
}

/// Can `pattern` match `name`? Both are in lower case.
pub fn glob(pattern: &str, name: &str) -> bool {
    fn matches(p: &[char], n: &[char], steps: &mut usize) -> bool {
        *steps += 1;
        if *steps > 5_000 {
            return true;
        }
        match p {
            [] => n.is_empty(),
            ['*', rest @ ..] => (0..=n.len()).any(|i| matches(rest, &n[i..], steps)),
            ['?', rest @ ..] => !n.is_empty() && matches(rest, &n[1..], steps),
            ['`', c, rest @ ..] => n.first() == Some(c) && matches(rest, &n[1..], steps),
            ['[', set @ ..] if set.contains(&']') => {
                let end = set
                    .iter()
                    .skip(1)
                    .position(|c| *c == ']')
                    .map_or(0, |i| i + 1);
                let (set, rest) = (&set[..end], &set[end + 1..]);
                let Some(c) = n.first() else { return false };
                let mut found = false;
                let mut i = 0;
                while i < set.len() {
                    if set.get(i + 1) == Some(&'-') && i + 2 < set.len() {
                        found |= (set[i]..=set[i + 2]).contains(c);
                        i += 3;
                    } else {
                        found |= set[i] == *c;
                        i += 1;
                    }
                }
                found && matches(rest, &n[1..], steps)
            }
            [c, rest @ ..] => n.first() == Some(c) && matches(rest, &n[1..], steps),
        }
    }
    let pattern: Vec<char> = pattern.chars().collect();
    let name: Vec<char> = name.chars().collect();
    matches(&pattern, &name, &mut 0)
}

/// The drive or share, then the names.
fn names(path: &str) -> Vec<String> {
    let path = path.to_lowercase();
    if let Some(rest) = path.strip_prefix(r"\\") {
        let mut parts = rest.split('\\');
        let share = format!(
            r"\\{}\{}",
            parts.next().unwrap_or_default(),
            parts.next().unwrap_or_default()
        );
        return std::iter::once(share)
            .chain(parts.filter(|p| !p.is_empty()).map(str::to_owned))
            .collect();
    }
    path.split('\\')
        .filter(|part| !part.is_empty())
        .map(str::to_owned)
        .collect()
}

/// Is `pattern` the folder `path`, or one above it?
fn covers(pattern: &[String], path: &[String]) -> bool {
    pattern.len() <= path.len() && pattern.iter().zip(path).all(|(p, name)| glob(p, name))
}

impl World<'_> {
    fn folder(&self, variable: &str, usual: &str) -> Vec<String> {
        names(&(self.variable)(variable).unwrap_or_else(|| usual.to_owned()))
    }

    /// The path as written, and where it really is.
    fn both(&self, path: &str) -> Vec<Vec<String>> {
        let mut found = vec![names(path)];
        // Links and short names are looked up for the part before a wildcard.
        let plain: Vec<&str> = path.split('\\').take_while(|n| !has_wildcard(n)).collect();
        let plain = plain.join("\\");
        let rest = path[plain.len()..].trim_start_matches('\\');
        if let Some(real) = self.disk.real(&plain) {
            let real = if rest.is_empty() {
                real
            } else {
                format!(r"{real}\{rest}")
            };
            let real = names(&real);
            if !found.contains(&real) {
                found.push(real);
            }
        }
        found
    }

    /// Is it Windows itself, or inside it?
    pub fn is_in_windows(&self, path: &str) -> bool {
        let windows = self.folder("SystemRoot", r"C:\Windows");
        self.both(path)
            .iter()
            .any(|path| path.len() >= windows.len() && covers(&path[..windows.len()], &windows))
    }

    /// Does it belong to Windows or to installed programs?
    pub fn is_system_file(&self, path: &str) -> bool {
        self.is_in_windows(path)
            || self.program_folders().iter().any(|dir| {
                self.both(path)
                    .iter()
                    .any(|path| path.len() >= dir.len() && covers(&path[..dir.len()], dir))
            })
    }

    fn program_folders(&self) -> [Vec<String>; 3] {
        [
            self.folder("ProgramFiles", r"C:\Program Files"),
            self.folder("ProgramFiles(x86)", r"C:\Program Files (x86)"),
            self.folder("ProgramData", r"C:\ProgramData"),
        ]
    }

    /// What deleting `path` with everything in it reaches. `narrow` means only
    /// some of the files that match.
    pub fn target(&self, path: &str, narrow: bool, here: &[String]) -> Target {
        if self.is_in_windows(path) {
            return Target::Protected;
        }
        if narrow && has_wildcard(path) {
            return Target::Other;
        }
        let mut vital = self.program_folders().to_vec();
        let homes: Vec<Vec<String>> = self.both(&self.home);
        for home in &homes {
            for below in [
                &["appdata"][..],
                &["appdata", "local"],
                &["appdata", "roaming"],
            ] {
                let mut path = home.clone();
                path.extend(below.iter().map(|name| (*name).to_owned()));
                vital.push(path);
            }
        }
        let paths = self.both(path);
        for path in &paths {
            // `folder\*` reaches everything in the folder.
            let end = path
                .iter()
                .rposition(|n| !is_everything(n))
                .map_or(1, |i| i + 1);
            let whole = &path[..end];
            let profile = homes.iter().any(|home| {
                whole.len() == home.len()
                    && covers(&whole[..home.len() - 1], &home[..home.len() - 1])
            });
            if whole.len() == 1 || profile || vital.iter().any(|dir| covers(whole, dir)) {
                return Target::Protected;
            }
        }
        let here: Vec<Vec<String>> = here.iter().flat_map(|dir| self.both(dir)).collect();
        for path in &paths {
            let end = path
                .iter()
                .rposition(|n| !is_everything(n))
                .map_or(1, |i| i + 1);
            if here.iter().any(|dir| covers(&path[..end], dir)) {
                return Target::Working;
            }
        }
        let rebuildable = paths.iter().all(|path| {
            here.iter().any(|dir| {
                path.len() > dir.len()
                    && path[..dir.len()] == dir[..]
                    && path[dir.len()..]
                        .iter()
                        .any(|name| REBUILDABLE.contains(&name.as_str()))
            })
        });
        if rebuildable {
            Target::Rebuildable
        } else {
            Target::Other
        }
    }
}
