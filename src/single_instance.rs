//! Warn before opening a second copy of the app, and offer to bring up the open one.

use std::ptr::null;
use windows_sys::Win32::Foundation::{ERROR_ALREADY_EXISTS, GetLastError, HWND, LPARAM};
use windows_sys::Win32::System::Threading::{CreateMutexW, GetCurrentProcessId};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    EnumWindows, FLASHW_ALL, FLASHW_TIMERNOFG, FLASHWINFO, FlashWindowEx, GetWindowTextW,
    GetWindowThreadProcessId, IDYES, IsIconic, IsWindowVisible, MB_ICONERROR, MB_ICONINFORMATION,
    MB_OK, MB_SETFOREGROUND, MB_YESNO, MessageBoxW, SW_RESTORE, SW_SHOW, SetForegroundWindow,
    ShowWindow,
};
use windows_sys::core::BOOL;

pub const WINDOW_TITLE: &str = "ASPM";
/// Title used by the Python version and by releases up to 2.2.0.
const LEGACY_WINDOW_TITLE: &str = "Apex Clasp Automator Pro";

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
    // The Python version has no mutex, so look for its title too. Don't match "ASPM" on its own:
    // an unrelated window (e.g. a folder named ASPM) would stop the app from starting.
    let legacy = find_other_window(LEGACY_WINDOW_TITLE);
    let window = if already_running { find_other_window(WINDOW_TITLE).or(legacy) } else { legacy };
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

/// A visible top-level window with this exact title that belongs to another process.
fn find_other_window(title: &str) -> Option<HWND> {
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
        title: title.encode_utf16().collect(),
        found: std::ptr::null_mut(),
    };
    unsafe { EnumWindows(Some(visit), &mut search as *mut Search as LPARAM) };
    (!search.found.is_null()).then_some(search.found)
}

/// Flashes our own top-level window in the taskbar until focused (used when Chrome needs attention).
pub fn request_user_attention() {
    struct Search {
        own_pid: u32,
        title: Vec<u16>,
        found: HWND,
    }

    unsafe extern "system" fn visit(hwnd: HWND, lparam: LPARAM) -> BOOL {
        let search = unsafe { &mut *(lparam as *mut Search) };
        let mut pid = 0u32;
        unsafe { GetWindowThreadProcessId(hwnd, &mut pid) };
        if pid != search.own_pid || unsafe { IsWindowVisible(hwnd) } == 0 {
            return 1;
        }
        let mut buf = [0u16; 128];
        let len = unsafe { GetWindowTextW(hwnd, buf.as_mut_ptr(), buf.len() as i32) } as usize;
        if buf[..len] != search.title[..] {
            return 1;
        }
        search.found = hwnd;
        0
    }

    let mut search = Search {
        own_pid: unsafe { GetCurrentProcessId() },
        title: WINDOW_TITLE.encode_utf16().collect(),
        found: std::ptr::null_mut(),
    };
    unsafe { EnumWindows(Some(visit), &mut search as *mut Search as LPARAM) };
    if !search.found.is_null() {
        let info = FLASHWINFO {
            cbSize: std::mem::size_of::<FLASHWINFO>() as u32,
            hwnd: search.found,
            dwFlags: FLASHW_ALL | FLASHW_TIMERNOFG,
            uCount: 0,
            dwTimeout: 0,
        };
        unsafe { FlashWindowEx(&info) };
    }
}

/// Shows a native Win32 error box if the UI runtime itself fails to initialize.
pub fn show_startup_error(title: &str, message: &str) {
    let caption = wide(title);
    let text = wide(message);
    unsafe {
        MessageBoxW(
            null::<std::ffi::c_void>() as HWND,
            text.as_ptr(),
            caption.as_ptr(),
            MB_OK | MB_ICONERROR | MB_SETFOREGROUND,
        );
    }
}
