//! Shell file-open notifications within one guest process. The ABI and SHWFF
//! flags come from Wine 12.0-rc2 dlls/shell32/shellord.c, Copyright 1997
//! Marcus Meissner, 1998 Jürgen Schmied. LGPL-2.1-or-later.
//!
//! SignalFileOpen (ShlObj_core.h) announces an explicit open, independent of
//! changes to filesystem content. Do not treat a CreateFile probe or a shell
//! change notification as an open by the destination application.

use super::{decode_pidl_bytes_to_path, read_pidl_bytes};
use crate::teb::set_last_error;
use crate::types::*;
use std::collections::BTreeMap;
use std::sync::{Arc, Condvar, Mutex};
use std::time::Duration;

const ADD: DWORD = 1;
const REMOVE: DWORD = 2;
const WAIT: DWORD = 4;
const MAX_PENDING: usize = 4096;

#[derive(Default)]
struct Pending {
    // Removing a pending entry wakes waiters without signaling success.
    state: Mutex<Option<bool>>,
    ready: Condvar,
}

static OPEN_FILES: Mutex<BTreeMap<String, Arc<Pending>>> = Mutex::new(BTreeMap::new());

unsafe fn file_key(pidl: *const u8) -> Option<String> {
    let data = read_pidl_bytes(pidl)?;
    let name = decode_pidl_bytes_to_path(&data)?;
    if name.len() <= 3 || name.encode_utf16().count() >= super::MAX_PATH_CHARS {
        return None;
    }
    Some(crate::path::normalize(&name).to_lowercase())
}

fn fail(error: DWORD) -> BOOL {
    set_last_error(error);
    FALSE
}

pub unsafe extern "win64" fn SignalFileOpen(pidl: *const u8) -> BOOL {
    let Some(key) = file_key(pidl) else {
        return fail(err::ERROR_INVALID_PARAMETER);
    };
    let files = OPEN_FILES.lock().unwrap();
    let Some(entry) = files.get(&key) else {
        return fail(err::ERROR_NOT_FOUND);
    };
    *entry.state.lock().unwrap() = Some(true);
    entry.ready.notify_all();
    TRUE
}

pub(super) unsafe extern "win64" fn SHWaitForFileToOpen(
    pidl: *const u8,
    flags: DWORD,
    timeout: DWORD,
) -> BOOL {
    if flags == 0 || flags & !(ADD | REMOVE | WAIT) != 0 {
        return fail(err::ERROR_INVALID_FLAGS);
    }
    let Some(key) = file_key(pidl) else {
        return fail(err::ERROR_INVALID_PARAMETER);
    };
    let entry = {
        let mut files = OPEN_FILES.lock().unwrap();
        if flags & ADD != 0 {
            if files.len() >= MAX_PENDING && !files.contains_key(&key) {
                return fail(err::ERROR_NOT_ENOUGH_QUOTA);
            }
            Arc::clone(files.entry(key.clone()).or_default())
        } else if let Some(pending) = files.get(&key) {
            Arc::clone(pending)
        } else {
            return fail(err::ERROR_NOT_FOUND);
        }
    };

    let outcome = if flags & WAIT == 0 {
        Some(true)
    } else {
        let state = entry.state.lock().unwrap();
        if timeout == INFINITE {
            *entry.ready.wait_while(state, |s| s.is_none()).unwrap()
        } else {
            let (state, _) = entry
                .ready
                .wait_timeout_while(state, Duration::from_millis(timeout.into()), |s| {
                    s.is_none()
                })
                .unwrap();
            *state
        }
    };

    if flags & REMOVE != 0 {
        let mut files = OPEN_FILES.lock().unwrap();
        // An older waiter must never remove a replacement for the same path.
        if files.get(&key).is_some_and(|v| Arc::ptr_eq(v, &entry)) {
            files.remove(&key);
            entry.state.lock().unwrap().get_or_insert(false);
            entry.ready.notify_all();
        }
    }
    match outcome {
        Some(true) => TRUE,
        Some(false) => fail(err::ERROR_NOT_FOUND),
        None => fail(err::ERROR_TIMEOUT),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn waits_are_scoped_to_logical_files_and_expire() {
        unsafe {
            let mut raw = vec![0xaa];
            raw.extend(
                super::super::build_pidl_bytes_for_path(r"Q:\Watch\β.bin", false, 2, 32).unwrap(),
            );
            let item = raw.as_ptr().add(1);
            let other =
                super::super::build_pidl_bytes_for_path(r"Q:\Watch\other", false, 7, 0).unwrap();
            let updated =
                super::super::build_pidl_bytes_for_path(r"q:\watch\Β.BIN", false, 9, 0).unwrap();
            assert_eq!(SignalFileOpen(std::ptr::null()), FALSE);
            assert_eq!(SHWaitForFileToOpen(item, 0x80, 0), FALSE);
            assert_eq!(SignalFileOpen(item), FALSE);
            assert_eq!(SHWaitForFileToOpen(item, ADD, 0), TRUE);
            assert_eq!(SHWaitForFileToOpen(item, WAIT, 1), FALSE);
            assert_eq!(crate::teb::last_error(), err::ERROR_TIMEOUT);
            assert_eq!(SignalFileOpen(other.as_ptr()), FALSE);
            assert_eq!(SHWaitForFileToOpen(item, WAIT, 0), FALSE);
            let worker = std::thread::spawn(move || SignalFileOpen(updated.as_ptr()));
            assert_eq!(SHWaitForFileToOpen(item, WAIT | REMOVE, 5000), TRUE);
            assert_eq!(worker.join().unwrap(), TRUE);
            assert_eq!(SignalFileOpen(item), FALSE);
            assert_eq!(SHWaitForFileToOpen(item, ADD | WAIT | REMOVE, 0), FALSE);
            assert_eq!(SHWaitForFileToOpen(item, REMOVE, 0), FALSE);
        }
    }
}
