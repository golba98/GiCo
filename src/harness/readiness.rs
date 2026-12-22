use std::time::{Duration, Instant};

use crate::platform::{self, Window};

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

impl Observer {
    /// None if this desktop gives no way to check.
    pub(super) fn new(expectation: Readiness) -> Option<Self> {
        if matches!(expectation, Readiness::Window(_)) && !platform::can_see_windows() {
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

    pub(super) fn check(&mut self, group: platform::Group) {
        if self.result.is_some() || Instant::now() < self.next {
            return;
        }
        self.next = Instant::now() + Duration::from_millis(500);
        match &self.expectation {
            Readiness::Window(name) => {
                let window = platform::window(group, name.as_deref());
                self.seen_process |= window != Window::NoProcess;
                self.seen_windows |= matches!(window, Window::Closed | Window::Open);
                if window == Window::Open {
                    self.ready("GUI window opened".into());
                }
            }
            Readiness::Listener(expected) => {
                if let Some(port) = platform::listening_port(group, *expected) {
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
