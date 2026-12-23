//! The console that GiCo shares with a command: Ctrl+C, its mode and encoding.

use std::io;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

use windows_sys::core::BOOL;
use windows_sys::Win32::Foundation::{INVALID_HANDLE_VALUE, STATUS_CONTROL_C_EXIT};
use windows_sys::Win32::System::Console::{
    GetConsoleCP, GetConsoleMode, GetConsoleOutputCP, GetStdHandle, SetConsoleCP,
    SetConsoleCtrlHandler, SetConsoleMode, SetConsoleOutputCP, CTRL_BREAK_EVENT, CTRL_C_EVENT,
    STD_ERROR_HANDLE, STD_HANDLE, STD_INPUT_HANDLE, STD_OUTPUT_HANDLE,
};

use crate::harness::ExecOutcome;

/// Ctrl+C while GiCo itself was working.
static INTERRUPTS: AtomicUsize = AtomicUsize::new(0);
/// Ctrl+C while a command had the console. It reaches the command as well.
static PRESSES: AtomicUsize = AtomicUsize::new(0);
static SHARED: AtomicBool = AtomicBool::new(false);

unsafe extern "system" fn handle_event(event: u32) -> BOOL {
    if event != CTRL_C_EVENT && event != CTRL_BREAK_EVENT {
        // The window closes or the user signs out.
        return 0;
    }
    let counter = if SHARED.load(Ordering::SeqCst) {
        &PRESSES
    } else {
        &INTERRUPTS
    };
    counter.fetch_add(1, Ordering::SeqCst);
    1
}

/// Scoped Ctrl+C handler for the CLI. This is a handler of GiCo's own, because
/// programs it starts would inherit a console that ignores Ctrl+C.
pub struct InterruptGuard(());

impl InterruptGuard {
    pub fn install() -> io::Result<Self> {
        INTERRUPTS.store(0, Ordering::SeqCst);
        // The program that called GiCo may have switched Ctrl+C off, which GiCo
        // and the command would inherit. Then nothing could stop the command.
        unsafe { SetConsoleCtrlHandler(None, 0) };
        if unsafe { SetConsoleCtrlHandler(Some(handle_event), 1) } == 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(Self(()))
    }

    pub(crate) fn received() -> bool {
        INTERRUPTS.load(Ordering::SeqCst) > 0
    }
}

impl Drop for InterruptGuard {
    fn drop(&mut self) {
        unsafe { SetConsoleCtrlHandler(Some(handle_event), 0) };
        INTERRUPTS.store(0, Ordering::SeqCst);
    }
}

/// Ctrl+C ended the command.
pub fn was_interrupted(outcome: &ExecOutcome) -> bool {
    outcome.exit_code == Some(STATUS_CONTROL_C_EXIT)
        || !outcome.success && PRESSES.load(Ordering::SeqCst) > 0
}

/// The console while a command uses it. Everything is put back at the end,
/// because a program that crashed could not do that.
pub(super) struct Shared {
    modes: Vec<(STD_HANDLE, u32)>,
    /// The code pages for input and output. 0 without a console.
    pages: (u32, u32),
}

impl Shared {
    pub(super) fn new() -> Self {
        let modes = [STD_INPUT_HANDLE, STD_OUTPUT_HANDLE, STD_ERROR_HANDLE]
            .into_iter()
            .filter_map(|name| {
                let mut mode = 0;
                unsafe {
                    let handle = GetStdHandle(name);
                    let known = !handle.is_null()
                        && handle != INVALID_HANDLE_VALUE
                        && GetConsoleMode(handle, &mut mode) != 0;
                    known.then_some((name, mode))
                }
            })
            .collect();
        let pages = unsafe { (GetConsoleCP(), GetConsoleOutputCP()) };
        PRESSES.store(0, Ordering::SeqCst);
        SHARED.store(true, Ordering::SeqCst);
        Self { modes, pages }
    }

    /// How often Ctrl+C was pressed since the command started.
    pub(super) fn presses(&self) -> usize {
        PRESSES.load(Ordering::SeqCst)
    }
}

impl Drop for Shared {
    fn drop(&mut self) {
        SHARED.store(false, Ordering::SeqCst);
        unsafe {
            for (name, mode) in &self.modes {
                SetConsoleMode(GetStdHandle(*name), *mode);
            }
            if self.pages.0 != 0 {
                SetConsoleCP(self.pages.0);
            }
            if self.pages.1 != 0 {
                SetConsoleOutputCP(self.pages.1);
            }
        }
    }
}
