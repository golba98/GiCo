//! What a running command does.

use std::io;
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};

use windows_sys::core::BOOL;
use windows_sys::Win32::Foundation::{ERROR_ACCESS_DENIED, HANDLE, HWND, LPARAM, STILL_ACTIVE};
use windows_sys::Win32::NetworkManagement::IpHelper::{
    GetExtendedTcpTable, MIB_TCP6ROW_OWNER_PID, MIB_TCPROW_OWNER_PID, TCP_TABLE_OWNER_PID_LISTENER,
};
use windows_sys::Win32::Networking::WinSock::{AF_INET, AF_INET6};
use windows_sys::Win32::System::JobObjects::{
    JobObjectBasicProcessIdList, QueryInformationJobObject,
};
use windows_sys::Win32::System::Threading::{
    GetExitCodeProcess, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    EnumWindows, GetWindowThreadProcessId, IsWindowVisible,
};

use super::run::Group;
use crate::platform::{ProcessState, Window};

/// The programs of a job. Windows has no suspended or ended ones in it.
pub fn group_members(job: Group) -> Vec<(u32, ProcessState)> {
    // Two numbers of 32 bits, then the list.
    let mut list = vec![0usize; 1 + 4096];
    let known = unsafe {
        QueryInformationJobObject(
            job as HANDLE,
            JobObjectBasicProcessIdList,
            list.as_mut_ptr().cast(),
            std::mem::size_of_val(&list[..]) as u32,
            std::ptr::null_mut(),
        )
    };
    if known == 0 {
        return Vec::new();
    }
    // SAFETY: the vector is larger than two `u32`.
    let count = unsafe { *list.as_ptr().cast::<u32>().add(1) } as usize;
    let first = 8 / std::mem::size_of::<usize>();
    list.iter()
        .skip(first)
        .take(count)
        .map(|pid| (*pid as u32, ProcessState::Running))
        .collect()
}

pub fn process_exists(pid: u32) -> bool {
    let process = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid) };
    if process.is_null() {
        // One that belongs to somebody else exists too.
        return io::Error::last_os_error().raw_os_error() == Some(ERROR_ACCESS_DENIED as i32);
    }
    let process = unsafe { OwnedHandle::from_raw_handle(process) };
    let mut code = 0;
    let answered = unsafe { GetExitCodeProcess(process.as_raw_handle(), &mut code) } != 0;
    answered && code == STILL_ACTIVE as u32
}

/// The rows of a table that Windows returns: a count, then the rows.
fn listeners<Row: Copy>(family: u16, read: impl Fn(&Row) -> (u32, u32)) -> Vec<(u32, u16)> {
    let mut size = 0u32;
    let table = |buffer: *mut u32, size: &mut u32| unsafe {
        GetExtendedTcpTable(
            buffer.cast(),
            size,
            0,
            family.into(),
            TCP_TABLE_OWNER_PID_LISTENER,
            0,
        )
    };
    table(std::ptr::null_mut(), &mut size);
    // Room for some that appear in between.
    size += 4096;
    let mut buffer = vec![0u32; size as usize / 4];
    if table(buffer.as_mut_ptr(), &mut size) != 0 {
        return Vec::new();
    }
    let count = buffer[0] as usize;
    // SAFETY: Windows wrote this many rows, made of `u32`, after the count.
    let rows = unsafe { std::slice::from_raw_parts(buffer.as_ptr().add(1).cast::<Row>(), count) };
    rows.iter()
        .map(|row| {
            let (pid, port) = read(row);
            (pid, u16::from_be(port as u16))
        })
        .collect()
}

/// A port on which this job accepts connections, or only this one if given.
pub fn listening_port(job: Group, expected: Option<u16>) -> Option<u16> {
    let members = group_members(job);
    let old = listeners::<MIB_TCPROW_OWNER_PID>(AF_INET, |r| (r.dwOwningPid, r.dwLocalPort));
    let new = listeners::<MIB_TCP6ROW_OWNER_PID>(AF_INET6, |r| (r.dwOwningPid, r.dwLocalPort));
    old.into_iter()
        .chain(new)
        .filter(|(pid, _)| members.iter().any(|(member, _)| member == pid))
        .map(|(_, port)| port)
        .find(|port| expected.is_none_or(|e| e == *port))
}

pub fn can_see_windows() -> bool {
    true
}

unsafe extern "system" fn note_window(window: HWND, owners: LPARAM) -> BOOL {
    let owners = &mut *(owners as *mut Vec<u32>);
    let mut pid = 0;
    GetWindowThreadProcessId(window, &mut pid);
    if IsWindowVisible(window) != 0 {
        owners.push(pid);
    }
    1
}

/// Has the command opened a window? The programs that belong to it are known,
/// so the name makes no difference.
pub fn window(job: Group, _: Option<&str>) -> Window {
    let members = group_members(job);
    if members.is_empty() {
        return Window::NoProcess;
    }
    let mut owners: Vec<u32> = Vec::new();
    if unsafe { EnumWindows(Some(note_window), &raw mut owners as LPARAM) } == 0 {
        return Window::Unknown;
    }
    if members.iter().any(|(pid, _)| owners.contains(pid)) {
        Window::Open
    } else {
        Window::Closed
    }
}
