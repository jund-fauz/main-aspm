//! Warn before opening a second copy of the app, and offer to bring up the open one.

use std::ptr::null;
use windows_sys::Win32::Foundation::{ERROR_ALREADY_EXISTS, GetLastError, HWND, LPARAM};
use windows_sys::Win32::System::Threading::{CreateMutexW, GetCurrentProcessId};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    EnumWindows, GetWindowTextW, GetWindowThreadProcessId, IDYES, IsIconic, IsWindowVisible, MB_ICONINFORMATION,
    MB_SETFOREGROUND, MB_YESNO, MessageBoxW, SW_RESTORE, SW_SHOW, SetForegroundWindow, ShowWindow,
};
use windows_sys::core::BOOL;

pub const WINDOW_TITLE: &str = "Apex Clasp Automator Pro";

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(Some(0)).collect()
}

/// Returns true when this process should continue starting up.
pub fn check() -> bool {
    // The mutex lives until the process exits, marking this copy as running.
    let name = wide("Local\\JundFauz.ASPM.SingleInstance");
    let already_running = unsafe {
        let handle = CreateMutexW(null(), 0, name.as_ptr());
        !handle.is_null() && GetLastError() == ERROR_ALREADY_EXISTS
    };
    // Also catches the older Python version, which uses the same window title.
    let window = find_other_window();
    if !already_running && window.is_none() {
        return true;
    }

    let text = wide(
        "Apps Script Project Manager is already open.\n\n\
         Only one copy can talk to the Chrome extension at a time.\n\n\
         Yes: show the open window\nNo: cancel",
    );
    let caption = wide("ASPM is already running");
    let answer = unsafe {
        MessageBoxW(null::<std::ffi::c_void>() as HWND, text.as_ptr(), caption.as_ptr(), MB_YESNO | MB_ICONINFORMATION | MB_SETFOREGROUND)
    };
    if answer == IDYES {
        if let Some(hwnd) = window {
            unsafe {
                ShowWindow(hwnd, if IsIconic(hwnd) != 0 { SW_RESTORE } else { SW_SHOW });
                SetForegroundWindow(hwnd);
            }
        }
    }
    false
}

/// A top-level window with our title that belongs to another process.
fn find_other_window() -> Option<HWND> {
    struct Search {
        own_pid: u32,
        title: Vec<u16>,
        found: HWND,
    }

    unsafe extern "system" fn visit(hwnd: HWND, lparam: LPARAM) -> BOOL {
        let search = unsafe { &mut *(lparam as *mut Search) };
        let mut buf = [0u16; 128];
        let len = unsafe { GetWindowTextW(hwnd, buf.as_mut_ptr(), buf.len() as i32) } as usize;
        if buf[..len] != search.title[..] || unsafe { IsWindowVisible(hwnd) } == 0 {
            return 1;
        }
        let mut pid = 0u32;
        unsafe { GetWindowThreadProcessId(hwnd, &mut pid) };
        if pid == search.own_pid {
            return 1;
        }
        search.found = hwnd;
        0 // stop
    }

    let mut search = Search {
        own_pid: unsafe { GetCurrentProcessId() },
        title: WINDOW_TITLE.encode_utf16().collect(),
        found: std::ptr::null_mut(),
    };
    unsafe { EnumWindows(Some(visit), &mut search as *mut Search as LPARAM) };
    (!search.found.is_null()).then_some(search.found)
}
