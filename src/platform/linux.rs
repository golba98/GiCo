//! Linux.

use std::ffi::OsStr;
use std::path::{Path, PathBuf};

pub use super::unix::*;
use super::{ProcessState, Window};

/// A folder such as "downloads", which may have another name or place.
pub fn user_folder(home: &Path, label: &str) -> PathBuf {
    let key = if label == "downloads" {
        "DOWNLOAD".into()
    } else {
        label.to_uppercase()
    };
    let config = std::env::var_os("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|| home.join(".config"));
    let listed = crate::context::fs::read_text(&config.join("user-dirs.dirs"), 16384);
    let configured = listed.ok().and_then(|contents| {
        let value = contents
            .lines()
            .find_map(|l| l.strip_prefix(&format!("XDG_{key}_DIR=")))?;
        let value = shlex::split(value).and_then(|mut v| (v.len() == 1).then(|| v.remove(0)))?;
        Some(
            value
                .strip_prefix("$HOME/")
                .map(|p| home.join(p))
                .unwrap_or_else(|| PathBuf::from(value)),
        )
    });
    configured.filter(|p| p.is_absolute()).unwrap_or_else(|| {
        let mut name = label.to_owned();
        name[..1].make_ascii_uppercase();
        home.join(name)
    })
}

/// The processes of a group and what each is doing.
pub fn group_members(group: Group) -> Vec<(u32, ProcessState)> {
    std::fs::read_dir("/proc")
        .into_iter()
        .flatten()
        .take(4096)
        .flatten()
        .filter_map(|entry| {
            let pid = entry.file_name().to_str()?.parse().ok()?;
            let stat = std::fs::read_to_string(entry.path().join("stat")).ok()?;
            let mut fields = stat.rsplit_once(')')?.1.split_whitespace();
            let state = match fields.next()? {
                "T" | "t" => ProcessState::Suspended,
                "Z" | "X" => ProcessState::Ended,
                _ => ProcessState::Running,
            };
            let pgid = fields.nth(1)?.parse::<Group>().ok()?;
            (pgid == group).then_some((pid, state))
        })
        .collect()
}

pub fn process_exists(pid: u32) -> bool {
    Path::new("/proc").join(pid.to_string()).is_dir()
}

const WMCTRL: &str = "/usr/bin/wmctrl";

/// Windows can only be listed with `wmctrl` and X11. Under Wayland it sees some
/// programs and not others, so its answer means nothing there.
pub fn can_see_windows() -> bool {
    let set = |name| std::env::var_os(name).is_some_and(|value| !value.is_empty());
    set("DISPLAY")
        && !set("WAYLAND_DISPLAY")
        && std::env::var_os("XDG_SESSION_TYPE").is_none_or(|kind| kind != "wayland")
        && Path::new(WMCTRL).exists()
}

/// Does a program of this group, with this name if given, have a window?
pub fn window(group: Group, name: Option<&str>) -> Window {
    let candidates = group_members(group)
        .into_iter()
        .map(|(pid, _)| pid)
        .filter(|pid| {
            name.is_none_or(|name| {
                std::fs::read_link(format!("/proc/{pid}/exe"))
                    .is_ok_and(|p| p.file_name().is_some_and(|p| p == OsStr::new(name)))
            })
        })
        .collect::<Vec<_>>();
    if candidates.is_empty() {
        return Window::NoProcess;
    }
    let listed = std::process::Command::new("/usr/bin/timeout")
        .args(["0.4", WMCTRL, "-lp"])
        .env_remove("OPENAI_API_KEY")
        .output()
        .ok()
        .filter(|out| out.status.success());
    let Some(listed) = listed else {
        return Window::Unknown;
    };
    let open = String::from_utf8_lossy(&listed.stdout).lines().any(|l| {
        l.split_whitespace()
            .nth(2)
            .and_then(|s| s.parse::<u32>().ok())
            .is_some_and(|pid| candidates.contains(&pid))
    });
    if open {
        Window::Open
    } else {
        Window::Closed
    }
}

/// A port on which this group accepts connections, or only this one if given.
pub fn listening_port(group: Group, expected: Option<u16>) -> Option<u16> {
    let members = group_members(group);
    let mut sockets = std::collections::HashMap::new();
    for file in ["/proc/net/tcp", "/proc/net/tcp6"] {
        let Ok(table) = std::fs::read_to_string(file) else {
            continue;
        };
        for line in table.lines().skip(1).take(4096) {
            let row: Vec<_> = line.split_whitespace().collect();
            if row.len() < 10 || row[3] != "0A" {
                continue;
            }
            let Some((host, port)) = row[1].split_once(':') else {
                continue;
            };
            if !matches!(
                host,
                "00000000"
                    | "0100007F"
                    | "00000000000000000000000000000000"
                    | "00000000000000000000000001000000"
            ) {
                continue;
            }
            let Ok(port) = u16::from_str_radix(port, 16) else {
                continue;
            };
            if expected.is_none_or(|e| e == port) {
                sockets.insert(format!("socket:[{}]", row[9]), port);
            }
        }
    }
    members.iter().find_map(|(pid, _)| {
        Path::new(&format!("/proc/{pid}/fd"))
            .read_dir()
            .ok()?
            .take(128)
            .flatten()
            .find_map(|entry| {
                let link = entry.path().read_link().ok()?;
                sockets.get(link.to_str()?).copied()
            })
    })
}
