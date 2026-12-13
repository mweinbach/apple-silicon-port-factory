//! Inbound SMB queries, separate from outbound NetUse records. A guest may
//! publish share metadata but cannot currently accept SMB opens. Refuse to
//! report an empty list if any share can have a live session.
//! References: Wine 12.0-rc2 dlls/netapi32/netapi32.c NetFileEnum, lmshare.h,
//! MS-SRVS NetrConnectionEnum, NetrFileEnum, NetrSessionEnum.

use super::*;
use crate::misc::mswsock::storage::writable;
use std::ptr::null_mut;

const NERR_CLIENT_NAME_NOT_FOUND: DWORD = NERR_BASE + 212;

unsafe fn qualifier(value: LPCWSTR) -> Result<String, DWORD> {
    if value.is_null() {
        return Ok(String::new());
    }
    crate::kernel32::memory::read_terminated_text(value as usize, true, 1024)
        .map_err(|_| ERROR_INVALID_PARAMETER)
}

fn no_sessions() -> Result<(), DWORD> {
    let state = sam_state().lock().unwrap_or_else(|e| e.into_inner());
    if state.shares.iter().any(|s| s.current_uses != 0) {
        log::warn!("guest SMB provider has no connected-file inventory");
        return Err(ERROR_NOT_SUPPORTED);
    }
    Ok(())
}

unsafe fn page<T>(
    buf: *mut *mut u8,
    count: *mut DWORD,
    total: *mut DWORD,
    resume: *mut T,
) -> Result<(), DWORD> {
    if writable(buf, 1).is_err()
        || writable(count, 1).is_err()
        || writable(total, 1).is_err()
        || (!resume.is_null() && writable(resume, 1).is_err())
    {
        return Err(ERROR_INVALID_PARAMETER);
    }
    buf.write_unaligned(null_mut());
    count.write_unaligned(0);
    total.write_unaligned(0);
    Ok(())
}

pub unsafe extern "win64" fn NetFileEnum(
    server: LPCWSTR,
    base: LPCWSTR,
    user: LPCWSTR,
    level: DWORD,
    buf: *mut *mut u8,
    _maximum: DWORD,
    count: *mut DWORD,
    total: *mut DWORD,
    resume: *mut usize,
) -> DWORD {
    if let Err(code) = page(buf, count, total, resume) {
        return code;
    }
    if !matches!(level, 2 | 3) {
        return ERROR_INVALID_LEVEL;
    }
    if let Err(code) = local_request(server) {
        return code;
    }
    if qualifier(base).is_err() || qualifier(user).is_err() {
        return ERROR_INVALID_PARAMETER;
    }
    if let Err(code) = no_sessions() {
        return code;
    }
    if !resume.is_null() {
        resume.write_unaligned(0);
    }
    NERR_SUCCESS
}

pub unsafe extern "win64" fn NetFileGetInfo(
    server: LPCWSTR,
    _id: DWORD,
    level: DWORD,
    buf: *mut *mut u8,
) -> DWORD {
    if writable(buf, 1).is_err() {
        return ERROR_INVALID_PARAMETER;
    }
    buf.write_unaligned(null_mut());
    if !matches!(level, 2 | 3) {
        return ERROR_INVALID_LEVEL;
    }
    if let Err(code) = local_request(server) {
        return code;
    }
    no_sessions().err().unwrap_or(ERROR_FILE_NOT_FOUND)
}

pub unsafe extern "win64" fn NetFileClose(server: LPCWSTR, _id: DWORD) -> DWORD {
    if let Err(code) = local_request(server) {
        return code;
    }
    // SMB file IDs must never be interpreted as native file descriptors.
    no_sessions().err().unwrap_or(ERROR_FILE_NOT_FOUND)
}

pub unsafe extern "win64" fn NetConnectionEnum(
    server: LPCWSTR,
    name: LPCWSTR,
    level: DWORD,
    buf: *mut *mut u8,
    _maximum: DWORD,
    count: *mut DWORD,
    total: *mut DWORD,
    resume: *mut DWORD,
) -> DWORD {
    if let Err(code) = page(buf, count, total, resume) {
        return code;
    }
    if level > 1 {
        return ERROR_INVALID_LEVEL;
    }
    if let Err(code) = local_request(server) {
        return code;
    }
    let Ok(name) = qualifier(name) else {
        return ERROR_INVALID_PARAMETER;
    };
    if name.is_empty() || name == r"\\" {
        return ERROR_INVALID_PARAMETER;
    }
    if let Err(code) = no_sessions() {
        return code;
    }
    if !resume.is_null() {
        resume.write_unaligned(0);
    }
    NERR_SUCCESS
}

unsafe fn missing_session(
    server: LPCWSTR,
    client: LPCWSTR,
    user: LPCWSTR,
    can_omit: bool,
) -> DWORD {
    if let Err(code) = local_request(server) {
        return code;
    }
    let (Ok(client), Ok(user)) = (qualifier(client), qualifier(user)) else {
        return ERROR_INVALID_PARAMETER;
    };
    if !can_omit && (client.is_empty() || user.is_empty()) {
        return ERROR_INVALID_PARAMETER;
    }
    if !client.is_empty() && (!client.starts_with(r"\\") || client.len() == 2) {
        return NERR_INVALID_COMPUTER;
    }
    if let Err(code) = no_sessions() {
        return code;
    }
    if !client.is_empty() {
        NERR_CLIENT_NAME_NOT_FOUND
    } else if !user.is_empty() {
        NERR_USER_NOT_FOUND
    } else {
        ERROR_INVALID_PARAMETER
    }
}

pub unsafe extern "win64" fn NetSessionGetInfo(
    server: LPCWSTR,
    client: LPCWSTR,
    user: LPCWSTR,
    level: DWORD,
    buf: *mut *mut u8,
) -> DWORD {
    if writable(buf, 1).is_err() {
        return ERROR_INVALID_PARAMETER;
    }
    buf.write_unaligned(null_mut());
    if !matches!(level, 0 | 1 | 2 | 10 | 502) {
        return ERROR_INVALID_LEVEL;
    }
    missing_session(server, client, user, false)
}

pub unsafe extern "win64" fn NetSessionDel(
    server: LPCWSTR,
    client: LPCWSTR,
    user: LPCWSTR,
) -> DWORD {
    missing_session(server, client, user, true)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::ptr::null;

    #[test]
    fn file_ids_and_session_names_do_not_alias_outbound_connections() {
        unsafe {
            let mut out = std::ptr::dangling_mut::<u8>();
            let mut count = 1;
            let mut total = 1;
            let mut storage = [0x5au8; 10];
            let resume = storage.as_mut_ptr().add(1).cast::<usize>();
            resume.write_unaligned(0x1_0000_0000);
            assert_eq!(
                NetFileEnum(
                    null(),
                    null(),
                    null(),
                    1,
                    &mut out,
                    0,
                    &mut count,
                    &mut total,
                    resume
                ),
                ERROR_INVALID_LEVEL
            );
            assert_eq!(resume.read_unaligned(), 0x1_0000_0000);
            assert_eq!(
                NetFileEnum(
                    null(),
                    null(),
                    null(),
                    3,
                    &mut out,
                    0,
                    &mut count,
                    &mut total,
                    resume
                ),
                0
            );
            assert!(out.is_null() && count == 0 && total == 0);
            assert_eq!(resume.read_unaligned(), 0);
            assert_eq!((storage[0], storage[9]), (0x5a, 0x5a));
            assert_eq!(NetFileClose(null(), 1), ERROR_FILE_NOT_FOUND);
            assert_eq!(NetFileGetInfo(null(), 1, 2, &mut out), ERROR_FILE_NOT_FOUND);
            assert_eq!(
                NetConnectionEnum(
                    null(),
                    null(),
                    1,
                    &mut out,
                    0,
                    &mut count,
                    &mut total,
                    null_mut()
                ),
                ERROR_INVALID_PARAMETER
            );
            let client: Vec<_> = "\\\\guest\0".encode_utf16().collect();
            let user: Vec<_> = "user\0".encode_utf16().collect();
            assert_eq!(
                NetSessionGetInfo(null(), client.as_ptr(), user.as_ptr(), 1, &mut out),
                NERR_CLIENT_NAME_NOT_FOUND
            );
            assert_eq!(
                NetSessionDel(null(), null(), user.as_ptr()),
                NERR_USER_NOT_FOUND
            );
        }
    }

    #[test]
    fn sticky_deletion_does_not_disconnect_the_current_share() {
        unsafe {
            let mut name: Vec<_> = "guest-sticky\0".encode_utf16().collect();
            let mut path: Vec<_> = "C:\\local\0".encode_utf16().collect();
            let mut row: ShareInfo2 = std::mem::zeroed();
            row.shi2_netname = name.as_mut_ptr();
            row.shi2_path = path.as_mut_ptr();
            assert_eq!(
                NetShareAdd(null(), 2, (&raw const row).cast(), null_mut()),
                0
            );
            let mut out = null_mut();
            let mut count = 0;
            let mut total = 0;
            for expected in [true, false] {
                assert_eq!(
                    NetShareEnumSticky(
                        null(),
                        0,
                        &mut out,
                        MAX_PREFERRED_LENGTH,
                        &mut count,
                        &mut total,
                        null_mut()
                    ),
                    0
                );
                assert_eq!(
                    (0..count).any(|i| {
                        let ptr = out.cast::<LPWSTR>().add(i as usize).read_unaligned();
                        read_wide_z(ptr, 80) == "guest-sticky"
                    }),
                    expected
                );
                assert_eq!(NetApiBufferFree(out.cast()), 0);
                assert_eq!(
                    NetShareDelSticky(null(), name.as_ptr(), 0),
                    if expected {
                        NERR_SUCCESS
                    } else {
                        NERR_NET_NAME_NOT_FOUND
                    }
                );
            }
            assert_eq!(NetShareGetInfo(null(), name.as_ptr(), 0, &mut out), 0);
            assert_eq!(NetApiBufferFree(out.cast()), 0);
            assert_eq!(NetShareDel(null(), name.as_ptr(), 0), 0);
        }
    }
}
