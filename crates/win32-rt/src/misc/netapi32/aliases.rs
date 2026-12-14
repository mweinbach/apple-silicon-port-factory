//! Synthetic guest-local server alias catalog for [MS-SRVS] 2.2.4.122 and
//! 3.1.4.49-51 (`NetServerAliasAdd`, `NetServerAliasDel`, `NetServerAliasEnum`).
//! Aliases are process-local metadata only; no SMB server, DNS alias, or
//! network transport binding is created.

use super::*;
use crate::misc::mswsock::storage::{read, string, writable};
use std::mem::{offset_of, size_of};
use std::ptr::null_mut;

#[repr(C)]
#[derive(Clone, Copy)]
pub struct ServerAliasInfo0 {
    pub srvai0_alias: LPWSTR,
    pub srvai0_target: LPWSTR,
    pub srvai0_default: u8,
    pub srvai0_reserved: DWORD,
}

const _: () = {
    assert!(size_of::<ServerAliasInfo0>() == 24);
    assert!(offset_of!(ServerAliasInfo0, srvai0_target) == 8);
    assert!(offset_of!(ServerAliasInfo0, srvai0_default) == 16);
    assert!(offset_of!(ServerAliasInfo0, srvai0_reserved) == 20);
};

#[derive(Clone)]
struct AliasRecord {
    alias: String,
    target: String,
    is_default: bool,
}

static SERVER_ALIASES: Mutex<Vec<AliasRecord>> = Mutex::new(Vec::new());

unsafe fn read_alias_input(bufptr: *const u8) -> Result<(String, Option<String>, bool), DWORD> {
    let row = read(bufptr.cast::<ServerAliasInfo0>()).map_err(|_| ERROR_INVALID_PARAMETER)?;
    if row.srvai0_reserved != 0 || row.srvai0_alias.is_null() {
        return Err(ERROR_INVALID_PARAMETER);
    }
    let alias = string(row.srvai0_alias.cast(), true).map_err(|_| ERROR_INVALID_PARAMETER)?;
    let alias_wide = crate::strings::to_wide_z(&alias);
    checked_name(alias_wide.as_ptr(), NAMETYPE_COMPUTER).map_err(|_| ERROR_INVALID_NAME)?;
    let target = if row.srvai0_target.is_null() {
        None
    } else {
        let t = string(row.srvai0_target.cast(), true).map_err(|_| ERROR_INVALID_PARAMETER)?;
        if t.is_empty() {
            None
        } else {
            let t_wide = crate::strings::to_wide_z(&t);
            checked_name(t_wide.as_ptr(), NAMETYPE_COMPUTER).map_err(|_| ERROR_INVALID_NAME)?;
            Some(t)
        }
    };
    Ok((alias, target, row.srvai0_default != 0))
}

pub unsafe extern "win64" fn NetServerAliasAdd(
    servername: LPCWSTR,
    level: DWORD,
    bufptr: *const u8,
) -> DWORD {
    if level != 0 {
        return ERROR_INVALID_LEVEL;
    }
    if bufptr.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    if let Err(code) = local_request(servername) {
        return code;
    }
    let (alias, target, is_default) = match read_alias_input(bufptr) {
        Ok(v) => v,
        Err(code) => return code,
    };
    let target = target.unwrap_or_else(host_computer_name);
    let mut rows = SERVER_ALIASES.lock().unwrap_or_else(|e| e.into_inner());
    if rows
        .iter()
        .any(|r| accounts::compare(&r.alias, &alias).is_eq())
    {
        return ERROR_ALREADY_EXISTS;
    }
    if rows.try_reserve(1).is_err() {
        return ERROR_NOT_ENOUGH_MEMORY;
    }
    if is_default {
        for r in rows.iter_mut() {
            r.is_default = false;
        }
    }
    rows.push(AliasRecord {
        alias,
        target,
        is_default,
    });
    NERR_SUCCESS
}

pub unsafe extern "win64" fn NetServerAliasDel(
    servername: LPCWSTR,
    level: DWORD,
    bufptr: *const u8,
) -> DWORD {
    if level != 0 {
        return ERROR_INVALID_LEVEL;
    }
    if bufptr.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    if let Err(code) = local_request(servername) {
        return code;
    }
    let (alias, target, _) = match read_alias_input(bufptr) {
        Ok(v) => v,
        Err(code) => return code,
    };
    let mut rows = SERVER_ALIASES.lock().unwrap_or_else(|e| e.into_inner());
    let Some(pos) = rows.iter().position(|r| {
        accounts::compare(&r.alias, &alias).is_eq()
            && target
                .as_ref()
                .is_none_or(|t| accounts::compare(&r.target, t).is_eq())
    }) else {
        return ERROR_NOT_FOUND;
    };
    rows.remove(pos);
    NERR_SUCCESS
}

pub unsafe extern "win64" fn NetServerAliasEnum(
    servername: LPCWSTR,
    level: DWORD,
    bufptr: *mut *mut u8,
    prefmaxlen: DWORD,
    entriesread: *mut DWORD,
    totalentries: *mut DWORD,
    resumehandle: *mut DWORD,
) -> DWORD {
    if writable(bufptr, 1).is_err()
        || writable(entriesread, 1).is_err()
        || writable(totalentries, 1).is_err()
        || (!resumehandle.is_null() && writable(resumehandle, 1).is_err())
    {
        return ERROR_INVALID_PARAMETER;
    }
    bufptr.write_unaligned(null_mut());
    entriesread.write_unaligned(0);
    totalentries.write_unaligned(0);
    if level != 0 {
        return ERROR_INVALID_LEVEL;
    }
    if let Err(code) = local_request(servername) {
        return code;
    }
    let start = if resumehandle.is_null() {
        0usize
    } else {
        resumehandle.read_unaligned() as usize
    };
    let rows = SERVER_ALIASES
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .clone();
    if start >= rows.len() {
        if !resumehandle.is_null() {
            resumehandle.write_unaligned(0);
        }
        return NERR_SUCCESS;
    }
    let slice = &rows[start..];
    let remaining = slice.len() as DWORD;
    let width = size_of::<ServerAliasInfo0>();
    let mut bytes = 0usize;
    let mut count = 0usize;
    for row in slice {
        let Some(next) = bytes
            .checked_add(width)
            .and_then(|v| v.checked_add(wstr_bytes(&row.alias)))
            .and_then(|v| v.checked_add(wstr_bytes(&row.target)))
        else {
            return ERROR_NOT_ENOUGH_MEMORY;
        };
        if prefmaxlen != MAX_PREFERRED_LENGTH && next > prefmaxlen as usize {
            break;
        }
        bytes = next;
        count += 1;
    }
    if count == 0 {
        totalentries.write_unaligned(remaining);
        return ERROR_MORE_DATA;
    }
    let mut p = match NetBufPacker::alloc(bytes, count * width) {
        Ok(p) => p,
        Err(code) => return code,
    };
    for (i, row) in slice[..count].iter().enumerate() {
        p.base()
            .add(i * width)
            .cast::<ServerAliasInfo0>()
            .write_unaligned(ServerAliasInfo0 {
                srvai0_alias: p.push_wstr(&row.alias),
                srvai0_target: p.push_wstr(&row.target),
                srvai0_default: u8::from(row.is_default),
                srvai0_reserved: 0,
            });
    }
    let status = p.publish(bufptr);
    if status != NERR_SUCCESS {
        return status;
    }
    entriesread.write_unaligned(count as DWORD);
    totalentries.write_unaligned(remaining);
    if start + count < rows.len() {
        if !resumehandle.is_null() {
            resumehandle.write_unaligned((start + count) as DWORD);
        }
        ERROR_MORE_DATA
    } else {
        if !resumehandle.is_null() {
            resumehandle.write_unaligned(0);
        }
        NERR_SUCCESS
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::strings::to_wide_z;
    use std::ptr::null;

    #[test]
    fn server_aliases_round_trip_with_paging_and_local_scope_checks() {
        unsafe {
            let mut alias1 = to_wide_z("alias-one.local");
            let mut alias2 = to_wide_z("alias-two.local");
            let mut target = to_wide_z("guest-node");
            let remote = to_wide_z(r"\\remote.invalid");

            let row1 = ServerAliasInfo0 {
                srvai0_alias: alias1.as_mut_ptr(),
                srvai0_target: target.as_mut_ptr(),
                srvai0_default: 1,
                srvai0_reserved: 0,
            };
            let mut odd_buf = [0x44u8; 26];
            let odd_row = odd_buf.as_mut_ptr().add(1);
            odd_row.cast::<ServerAliasInfo0>().write_unaligned(row1);

            assert_eq!(NetServerAliasAdd(remote.as_ptr(), 0, odd_row), NERR_INVALID_COMPUTER);
            assert_eq!(NetServerAliasAdd(null(), 1, odd_row), ERROR_INVALID_LEVEL);
            assert_eq!(NetServerAliasAdd(null(), 0, odd_row), NERR_SUCCESS);
            assert_eq!(NetServerAliasAdd(null(), 0, odd_row), ERROR_ALREADY_EXISTS);

            let row2 = ServerAliasInfo0 {
                srvai0_alias: alias2.as_mut_ptr(),
                srvai0_target: null_mut(),
                srvai0_default: 0,
                srvai0_reserved: 0,
            };
            assert_eq!(NetServerAliasAdd(null(), 0, (&raw const row2).cast()), NERR_SUCCESS);

            let mut out = null_mut();
            let mut read_count = 0;
            let mut total = 0;
            let mut resume = 0;
            assert_eq!(
                NetServerAliasEnum(null(), 0, &mut out, 8, &mut read_count, &mut total, &mut resume),
                ERROR_MORE_DATA
            );
            assert!(out.is_null() && read_count == 0 && total >= 2);

            assert_eq!(
                NetServerAliasEnum(
                    null(),
                    0,
                    &mut out,
                    MAX_PREFERRED_LENGTH,
                    &mut read_count,
                    &mut total,
                    &mut resume
                ),
                NERR_SUCCESS
            );
            assert_eq!(read_count, total);
            assert!(read_count >= 2 && resume == 0);
            let found1 = (0..read_count as usize).any(|i| {
                let item = out.cast::<ServerAliasInfo0>().add(i).read_unaligned();
                read_wide_z(item.srvai0_alias, 64) == "alias-one.local"
                    && read_wide_z(item.srvai0_target, 64) == "guest-node"
                    && item.srvai0_default == 1
            });
            assert!(found1);
            assert_eq!(NetApiBufferFree(out.cast()), NERR_SUCCESS);

            assert_eq!(NetServerAliasDel(null(), 0, odd_row), NERR_SUCCESS);
            assert_eq!(NetServerAliasDel(null(), 0, odd_row), ERROR_NOT_FOUND);
            assert_eq!(NetServerAliasDel(null(), 0, (&raw const row2).cast()), NERR_SUCCESS);
            assert_eq!((odd_buf[0], odd_buf[25]), (0x44, 0x44));
        }
    }
}
