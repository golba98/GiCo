use std::path::Path;
use std::time::{Duration, Instant};

#[derive(Clone)]
pub(super) enum Readiness {
    Window(Option<String>),
    Listener(Option<u16>),
}

pub(super) struct Observer {
    expectation: Readiness,
    next: Instant,
    seen_process: bool,
    /// The window manager answered at least once.
    seen_windows: bool,
    result: Option<String>,
}

const WMCTRL: &str = "/usr/bin/wmctrl";

/// Windows can only be listed with `wmctrl` and X11. Under Wayland it sees some
/// programs and not others, so its answer means nothing there.
fn can_see_windows() -> bool {
    let set = |name| std::env::var_os(name).is_some_and(|value| !value.is_empty());
    set("DISPLAY")
        && !set("WAYLAND_DISPLAY")
        && std::env::var_os("XDG_SESSION_TYPE").is_none_or(|kind| kind != "wayland")
        && Path::new(WMCTRL).exists()
}

impl Observer {
    /// None if this desktop gives no way to check.
    pub(super) fn new(expectation: Readiness) -> Option<Self> {
        if matches!(expectation, Readiness::Window(_)) && !can_see_windows() {
            return None;
        }
        Some(Self {
            expectation,
            next: Instant::now(),
            seen_process: false,
            seen_windows: false,
            result: None,
        })
    }

    pub(super) fn check(&mut self, group: libc::pid_t) {
        if self.result.is_some() || Instant::now() < self.next {
            return;
        }
        self.next = Instant::now() + Duration::from_millis(500);
        let members: Vec<u32> = group_members(group).into_iter().map(|(p, _)| p).collect();
        match &self.expectation {
            Readiness::Window(name) => {
                let candidates = members
                    .into_iter()
                    .filter(|pid| {
                        name.as_ref().is_none_or(|name| {
                            std::fs::read_link(format!("/proc/{pid}/exe")).is_ok_and(|p| {
                                p.file_name()
                                    .is_some_and(|p| p == std::ffi::OsStr::new(name))
                            })
                        })
                    })
                    .collect::<Vec<_>>();
                self.seen_process |= !candidates.is_empty();
                if candidates.is_empty() {
                    return;
                }
                let windows = std::process::Command::new("/usr/bin/timeout")
                    .args(["0.4", WMCTRL, "-lp"])
                    .env_remove("OPENAI_API_KEY")
                    .output()
                    .ok()
                    .filter(|out| out.status.success());
                self.seen_windows |= windows.is_some();
                if windows.is_some_and(|out| {
                    String::from_utf8_lossy(&out.stdout).lines().any(|l| {
                        l.split_whitespace()
                            .nth(2)
                            .and_then(|s| s.parse::<u32>().ok())
                            .is_some_and(|pid| candidates.contains(&pid))
                    })
                }) {
                    self.ready("GUI window opened".into());
                }
            }
            Readiness::Listener(expected) => {
                if let Some(port) = listener_in_group(&members, *expected) {
                    self.ready(format!("Listening on local port {port}"));
                }
            }
        }
    }

    fn ready(&mut self, result: String) {
        eprintln!("gico: {result}");
        self.result = Some(result);
    }

    pub(super) fn finish(self) -> Option<(bool, String)> {
        let window = matches!(self.expectation, Readiness::Window(_));
        match self.result {
            Some(result) => Some((true, result)),
            None if window && self.seen_process => self
                .seen_windows
                .then(|| (false, "process started, window unverified".into())),
            None => Some((false, "requested application readiness unverified".into())),
        }
    }
}

/// Processes in a group, each with its state letter from `/proc`.
pub(super) fn group_members(group: libc::pid_t) -> Vec<(u32, char)> {
    std::fs::read_dir("/proc")
        .into_iter()
        .flatten()
        .take(4096)
        .flatten()
        .filter_map(|entry| {
            let pid = entry.file_name().to_str()?.parse().ok()?;
            let stat = std::fs::read_to_string(entry.path().join("stat")).ok()?;
            let mut fields = stat.rsplit_once(')')?.1.split_whitespace();
            let state = fields.next()?.chars().next()?;
            let pgid = fields.nth(1)?.parse::<libc::pid_t>().ok()?;
            (pgid == group).then_some((pid, state))
        })
        .collect()
}

fn listener_in_group(members: &[u32], expected: Option<u16>) -> Option<u16> {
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
    members.iter().find_map(|pid| {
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
