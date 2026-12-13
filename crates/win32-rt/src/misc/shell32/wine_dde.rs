//! Shell DDE service names, accepted topic pairs, CF_TEXT group payloads
//! and Progman compatibility response adapted from Wine 12.0-rc2
//! dlls/shell32/dde.c, Copyright 2004 Robert Shearman.
//! SPDX-License-Identifier: LGPL-2.1-or-later
//!
//! DDEML is confined to the guest process. The service is read-only. There
//! is no DDE command parser or process launcher on this path.

use super::wine_legacy::current_folder;
use super::wine_paths::{checked_host, local_component};
use crate::kernel32::file;
use crate::strings::{from_wide, to_wide_z};
use crate::teb::{last_error, set_last_error};
use crate::types::*;
use crate::user32::dde;
use std::cell::Cell;

const XTYP_CONNECT: u32 = 0x1062;
const XTYP_REQUEST: u32 = 0x20b0;
const CF_TEXT: u32 = 1;
const CP_WINUNICODE: i32 = 1200;
const DNS_REGISTER: u32 = 1;
// CBF_FAIL_ADVISES, CBF_FAIL_EXECUTES and CBF_FAIL_POKES
const READ_ONLY: u32 = 0x0001_c000;

thread_local! {
    static SERVICE: Cell<Option<u32>> = const { Cell::new(None) };
    static CHANGING: Cell<bool> = const { Cell::new(false) };
}

unsafe fn groups(dir: &str) -> Option<Vec<u8>> {
    // Missing Programs means an empty list. Refuse a non-directory or an
    // alias instead of enumerating through it.
    let host = match checked_host(dir, false) {
        Ok(p) => p,
        Err(err::ERROR_PATH_NOT_FOUND) => return Some(vec![0]),
        Err(_) => return None,
    };
    match host.symlink_metadata() {
        Ok(meta) if meta.is_dir() => {}
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Some(vec![0]),
        _ => return None,
    }
    let pattern = to_wide_z(&format!(r"{}\*", dir.trim_end_matches('\\')));
    let mut found = [0u8; 592];
    let h = file::FindFirstFileW(pattern.as_ptr(), found.as_mut_ptr());
    if h == INVALID_HANDLE_VALUE {
        return matches!(last_error(), 2 | 18).then(|| vec![0]);
    }
    let mut bytes = Vec::new();
    let complete = loop {
        let attrs = u32::from_le_bytes(found[..4].try_into().unwrap());
        if attrs & (file::FILE_ATTRIBUTE_DIRECTORY | file::FILE_ATTRIBUTE_REPARSE_POINT)
            == file::FILE_ATTRIBUTE_DIRECTORY
        {
            let name = from_wide(found.as_ptr().add(44).cast());
            if local_component(&name) {
                if bytes.len() + name.len() + 3 > 1024 * 1024 {
                    break false;
                }
                bytes.extend_from_slice(name.as_bytes());
                bytes.extend_from_slice(b"\r\n");
            }
        }
        if file::FindNextFileW(h, found.as_mut_ptr()) == FALSE {
            break last_error() == 18; // ERROR_NO_MORE_FILES
        }
    };
    file::FindClose(h);
    bytes.push(0);
    complete.then_some(bytes)
}

fn atom(id: u32, handle: usize) -> Option<String> {
    if handle == 0 {
        return None;
    }
    let mut out = [0u16; 256];
    let used = unsafe { dde::DdeQueryStringW(id, handle, out.as_mut_ptr(), 256, CP_WINUNICODE) };
    if used == 0 || used as usize >= out.len() {
        return None;
    }
    Some(
        String::from_utf16(&out[..used as usize])
            .ok()?
            .to_ascii_lowercase(),
    )
}

fn service(id: u32, kind: u32, format: u32, first: usize, second: usize) -> usize {
    if !matches!(kind, XTYP_CONNECT | XTYP_REQUEST) {
        return 0;
    }
    let (Some(topic), Some(item)) = (atom(id, first), atom(id, second)) else {
        return 0;
    };
    if kind == XTYP_CONNECT {
        return matches!(
            (topic.as_str(), item.as_str()),
            ("progman", "progman" | "appproperties") | ("shell", "folders" | "appproperties")
        ) as usize;
    }
    if format != CF_TEXT || topic != "progman" {
        return 0;
    }
    let data = match item.as_str() {
        "groups" => {
            let Some(list) = current_folder(2).and_then(|dir| unsafe { groups(&dir) }) else {
                return 0;
            };
            list
        }
        "progman" => b"\r\n\0".to_vec(),
        _ => return 0,
    };
    unsafe { dde::DdeCreateDataHandle(id, data.as_ptr(), data.len() as u32, 0, second, format, 0) }
}

unsafe fn register() -> Result<u32, DWORD> {
    let id = dde::initialize_service(service, READ_ONLY).map_err(|_| err::ERROR_DLL_INIT_FAILED)?;
    for name in ["Folders", "Progman", "Shell"] {
        let h = dde::DdeCreateStringHandleW(id, to_wide_z(name).as_ptr(), CP_WINUNICODE);
        if h == 0 || dde::DdeNameService(id, h, 0, DNS_REGISTER) == 0 {
            // DdeUninitialize revokes already published services and
            // releases all remaining atoms owned by this service.
            dde::DdeUninitialize(id);
            return Err(err::ERROR_DLL_INIT_FAILED);
        }
        dde::DdeFreeStringHandle(id, h);
    }
    Ok(id)
}

pub(super) unsafe extern "win64" fn ShellDDEInit(start: BOOL) {
    if CHANGING.with(|c| c.replace(true)) {
        set_last_error(170); // ERROR_BUSY
        return;
    }
    match (start != FALSE, SERVICE.with(Cell::get)) {
        (true, None) => match register() {
            Ok(id) => SERVICE.with(|v| v.set(Some(id))),
            Err(e) => set_last_error(e),
        },
        (false, Some(id)) => {
            if dde::DdeUninitialize(id) != FALSE {
                SERVICE.with(|v| v.set(None));
            } else {
                set_last_error(170);
            }
        }
        _ => {}
    }
    CHANGING.with(|c| c.set(false));
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::ptr::{null, null_mut};

    #[test]
    fn progman_groups_are_directories_from_the_guest_mount() {
        use std::fs;
        let m = super::super::wine_dialog::testing::Mount::new();
        fs::create_dir(m.root.join("Group")).unwrap();
        fs::write(m.root.join("Document"), b"file").unwrap();
        unsafe {
            assert_eq!(groups(r"Q:\TestShell").unwrap(), b"Group\r\n\0");
            assert_eq!(groups(r"Q:\TestShell\missing").unwrap(), b"\0");
            assert!(groups(r"Q:\TestShell\Document").is_none());
        }
    }

    #[test]
    fn ddeml_request_uses_real_paired_handles_and_stops_after_uninit() {
        let _lock = crate::user32::TEST_SERIAL
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        unsafe {
            ShellDDEInit(TRUE);
            let mut server = SERVICE.with(Cell::get).unwrap();
            ShellDDEInit(TRUE);
            assert_eq!(SERVICE.with(Cell::get), Some(server));
            // A guest cannot reinitialize a typed service, even with a
            // numeric callback value that happens to equal a host address.
            assert_ne!(
                dde::DdeInitializeW(&mut server, service as *const () as usize, READ_ONLY, 0),
                0
            );
            let client = dde::initialize_service(|_, _, _, _, _| 0, 0x10).unwrap();
            let name =
                |s: &str| dde::DdeCreateStringHandleW(client, to_wide_z(s).as_ptr(), CP_WINUNICODE);
            let prog = name("PROGMAN");
            let other = name("Wrong topic");
            assert_eq!(dde::DdeConnect(client, prog, other, null()), 0);
            let conv = dde::DdeConnect(client, prog, prog, null());
            assert_ne!(conv, 0);
            let request = |item, fmt| {
                dde::DdeClientTransaction(
                    null(),
                    0,
                    conv,
                    item,
                    fmt,
                    XTYP_REQUEST,
                    5000,
                    null_mut(),
                )
            };
            assert_eq!(request(prog, 13), 0);
            assert_eq!(request(other, CF_TEXT), 0);
            let result = request(prog, CF_TEXT);
            assert_ne!(result, 0);
            let mut payload = [0xabu8; 4];
            assert_eq!(dde::DdeGetData(result, payload.as_mut_ptr(), 4, 0), 3);
            assert_eq!(&payload, b"\r\n\0\xab");
            assert_eq!(dde::DdeFreeDataHandle(result), TRUE);
            assert_eq!(dde::DdeDisconnect(conv), TRUE);
            ShellDDEInit(FALSE);
            assert_eq!(dde::DdeConnect(client, prog, prog, null()), 0);
            assert_eq!(dde::DdeUninitialize(client), TRUE);
        }
    }
}
