//! Guest UIPI filter state. All senders in this runtime have the same
//! process integrity. They are not filtered. The ExtStatus table in the
//! Windows SDK CHANGEFILTERSTRUCT reference still applies to each change.

use super::*;
use std::collections::{HashMap, HashSet};
use std::sync::{Mutex, OnceLock};

const RESET: u32 = 0;
const ALLOW: u32 = 1;
const DISALLOW: u32 = 2;
const ALREADY_ALLOWED: u32 = 1;
const ALREADY_DISALLOWED: u32 = 2;
const ALLOWED_HIGHER: u32 = 3;

#[derive(Default)]
struct Filters {
    process: HashSet<u32>,
    windows: HashMap<usize, HashSet<u32>>,
}

impl Filters {
    fn change(&mut self, hwnd: usize, message: u32, action: u32) -> u32 {
        if action == ALLOW {
            let added = self.windows.entry(hwnd).or_default().insert(message);
            return if added { 0 } else { ALREADY_ALLOWED };
        }
        let mut allowed = false;
        if let Some(allowed_messages) = self.windows.get_mut(&hwnd) {
            allowed = allowed_messages.remove(&message);
            if allowed_messages.is_empty() {
                self.windows.remove(&hwnd);
            }
        }
        if action == RESET {
            0
        } else if self.process.contains(&message) {
            ALLOWED_HIGHER
        } else if allowed {
            0
        } else {
            ALREADY_DISALLOWED
        }
    }
}

static FILTER: OnceLock<Mutex<Filters>> = OnceLock::new();

pub(super) fn forget(hwnd: usize) {
    if let Some(table) = FILTER.get() {
        table.lock().unwrap().windows.remove(&hwnd);
    }
}

pub unsafe extern "win64" fn ChangeWindowMessageFilter(message: u32, flag: u32) -> BOOL {
    if message > 0xffff || !matches!(flag, ALLOW | DISALLOW) {
        set_error(e::INVALID_PARAMETER);
        return FALSE;
    }
    let mut filters = FILTER.get_or_init(Default::default).lock().unwrap();
    if flag == ALLOW {
        filters.process.insert(message);
    } else {
        filters.process.remove(&message);
    }
    TRUE
}

pub unsafe extern "win64" fn ChangeWindowMessageFilterEx(
    hwnd: HWND,
    message: u32,
    action: u32,
    change: *mut u32,
) -> BOOL {
    if !window::exists(hwnd as usize) {
        set_error(e::INVALID_WINDOW_HANDLE);
        return FALSE;
    }
    if message > 0xffff || !matches!(action, RESET | ALLOW | DISALLOW) {
        set_error(e::INVALID_PARAMETER);
        return FALSE;
    }
    if !change.is_null() {
        if !guest::valid(change as usize, 8, true) {
            set_error(e::NOACCESS);
            return FALSE;
        }
        if change.read_unaligned() != 8 {
            set_error(e::INVALID_PARAMETER);
            return FALSE;
        }
    }
    let status =
        FILTER
            .get_or_init(Default::default)
            .lock()
            .unwrap()
            .change(hwnd as usize, message, action);
    if !change.is_null() {
        change.add(1).write_unaligned(status);
    }
    TRUE
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn changefilterstruct_table_and_window_isolation() {
        let mut state = Filters::default();
        let message = 0x8005;
        for higher in [false, true] {
            if higher {
                state.process.insert(message);
            }
            assert_eq!(
                state.change(1, message, DISALLOW),
                if higher { 3 } else { 2 }
            );
            assert_eq!(state.change(1, message, ALLOW), 0);
            assert_eq!(state.change(1, message, ALLOW), 1);
            assert_eq!(
                state.change(2, message, DISALLOW),
                if higher { 3 } else { 2 }
            );
            assert_eq!(
                state.change(1, message, DISALLOW),
                if higher { 3 } else { 0 }
            );
            assert_eq!(state.change(1, message, RESET), 0);
            assert_eq!(state.change(1, message, ALLOW), 0);
            assert_eq!(state.change(1, message, RESET), 0);
            assert!(state.windows.is_empty());
        }
    }

    #[test]
    fn invalid_window_keeps_status_unchanged() {
        unsafe {
            let mut output = [8, 0xffff_ffff];
            assert_eq!(
                ChangeWindowMessageFilterEx(
                    std::ptr::null_mut(),
                    0x8005,
                    ALLOW,
                    output.as_mut_ptr()
                ),
                FALSE
            );
            assert_eq!(output, [8, 0xffff_ffff]);
            assert_eq!(ChangeWindowMessageFilter(0x8005, RESET), FALSE);
        }
    }
}
