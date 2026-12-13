//! NetUse requests use the process-local WNet mapping table. Win64 layouts
//! from lmuse.h. API signatures from Wine 12.0-rc2 dlls/wkscli/wkscli.c
//! (Copyright 2026 Alistair Leslie-Hughes, LGPL-2.1-or-later). Microsoft
//! Learn NetUseAdd and NetUseEnum specify levels 1/2 and 0/1/2 respectively.

use super::*;
use crate::misc::mpr::uses::{self as redirector, Mapping};
use crate::misc::mswsock::storage::{readable, string, writable};
use std::ptr::null_mut;

const HEADER: [usize; 3] = [16, 40, 56]; // USE_INFO_0/1/2

unsafe fn text(ptr: LPCWSTR) -> Result<String, DWORD> {
    string(ptr.cast(), true).map_err(|_| ERROR_INVALID_PARAMETER)
}

pub unsafe extern "win64" fn NetUseAdd(
    server: LPCWSTR,
    level: DWORD,
    buf: *const u8,
    field: *mut DWORD,
) -> DWORD {
    if !field.is_null() && writable(field, 1).is_err() {
        return ERROR_INVALID_PARAMETER;
    }
    if !matches!(level, 1 | 2) {
        return ERROR_INVALID_LEVEL;
    }
    if let Err(code) = local_request(server) {
        return code;
    }
    if readable(buf, HEADER[level as usize] as u32).is_err() {
        return ERROR_INVALID_PARAMETER;
    }
    let ptr = |offset: usize| buf.add(offset).cast::<LPCWSTR>().read_unaligned();
    let Ok(local) = text(ptr(0)) else {
        return parameter_error(field, 1);
    };
    let Ok(remote) = text(ptr(8)) else {
        return parameter_error(field, 2);
    };
    if remote.is_empty() {
        return parameter_error(field, 2);
    }
    // An explicit password requires a real authenticated provider. Never
    // retain it, return it through NetUseEnum, or silently ignore it.
    if !ptr(16).is_null() {
        return ERROR_NOT_SUPPORTED;
    }
    let assignment = buf.add(28).cast::<DWORD>().read_unaligned();
    if !matches!(assignment, 0 | 1 | 3 | DWORD::MAX) {
        if !field.is_null() {
            field.write_unaligned(4);
        }
        return redirector::NERR_BAD_ASG_TYPE;
    }
    let mut user = None;
    if level == 2 {
        let Ok(account) = text(ptr(40)) else {
            return parameter_error(field, 5);
        };
        let Ok(domain) = text(ptr(48)) else {
            return parameter_error(field, 6);
        };
        if !domain.is_empty()
            && (account.is_empty() || account.contains('\\') || domain.contains('\\'))
        {
            return parameter_error(field, 6);
        }
        if !account.is_empty() {
            user = Some(if domain.is_empty() {
                account
            } else {
                format!("{domain}\\{account}")
            });
        }
    }
    redirector::add(local, remote, assignment, user)
}

pub unsafe extern "win64" fn NetUseDel(server: LPCWSTR, name: LPCWSTR, force: DWORD) -> DWORD {
    if force > 2 {
        return ERROR_INVALID_PARAMETER;
    }
    if let Err(code) = local_request(server) {
        return code;
    }
    let Ok(name) = text(name) else {
        return ERROR_INVALID_PARAMETER;
    };
    if name.is_empty() {
        return ERROR_INVALID_PARAMETER;
    }
    redirector::remove(&name, force)
}

fn row_bytes(row: &Mapping, level: DWORD) -> usize {
    let mut len = HEADER[level as usize] + wstr_bytes(&row.local) + wstr_bytes(&row.remote);
    if level == 2 {
        len += wstr_bytes(&row.user) + wstr_bytes(&row.domain);
    }
    len
}

unsafe fn pack(rows: &[Mapping], level: DWORD, maximum: DWORD) -> Result<(*mut u8, usize), DWORD> {
    let mut size = 0usize;
    let mut count = 0;
    for row in rows {
        let Some(next) = size.checked_add(row_bytes(row, level)) else {
            return Err(ERROR_NOT_ENOUGH_MEMORY);
        };
        if next > maximum as usize {
            break;
        }
        size = next;
        count += 1;
    }
    if count == 0 {
        return Ok((null_mut(), 0));
    }
    let stride = HEADER[level as usize];
    let mut block = NetBufPacker::alloc(size, count * stride)?;
    for (index, row) in rows.iter().take(count).enumerate() {
        let dst = block.base().add(index * stride);
        dst.cast::<LPWSTR>()
            .write_unaligned(block.push_wstr(&row.local));
        dst.add(8)
            .cast::<LPWSTR>()
            .write_unaligned(block.push_wstr(&row.remote));
        if level > 0 {
            // The private mapping has no password, open SMB files or
            // outstanding connection attempt. USE_OK is zero.
            dst.add(28).cast::<DWORD>().write_unaligned(row.assignment);
            dst.add(36).cast::<DWORD>().write_unaligned(row.count);
        }
        if level == 2 {
            dst.add(40)
                .cast::<LPWSTR>()
                .write_unaligned(block.push_wstr(&row.user));
            dst.add(48)
                .cast::<LPWSTR>()
                .write_unaligned(block.push_wstr(&row.domain));
        }
    }
    Ok((block.finish()?, count))
}

pub unsafe extern "win64" fn NetUseGetInfo(
    server: LPCWSTR,
    name: LPCWSTR,
    level: DWORD,
    output: *mut *mut u8,
) -> DWORD {
    if writable(output, 1).is_err() {
        return ERROR_INVALID_PARAMETER;
    }
    output.write_unaligned(null_mut());
    if level > 2 {
        return ERROR_INVALID_LEVEL;
    }
    if let Err(code) = local_request(server) {
        return code;
    }
    let Ok(name) = text(name) else {
        return ERROR_INVALID_PARAMETER;
    };
    if name.is_empty() {
        return ERROR_INVALID_PARAMETER;
    }
    let rows = redirector::mappings(Some(&name));
    if rows.is_empty() {
        return redirector::NERR_USE_NOT_FOUND;
    }
    match pack(&rows, level, MAX_PREFERRED_LENGTH) {
        Ok((buf, 1)) => {
            output.write_unaligned(buf);
            NERR_SUCCESS
        }
        Ok(_) => ERROR_NOT_ENOUGH_MEMORY,
        Err(code) => code,
    }
}

pub unsafe extern "win64" fn NetUseEnum(
    server: LPCWSTR,
    level: DWORD,
    output: *mut *mut u8,
    maximum: DWORD,
    count: *mut DWORD,
    total: *mut DWORD,
    resume: *mut DWORD,
) -> DWORD {
    if writable(output, 1).is_err()
        || writable(count, 1).is_err()
        || writable(total, 1).is_err()
        || (!resume.is_null() && writable(resume, 1).is_err())
    {
        return ERROR_INVALID_PARAMETER;
    }
    let start = if resume.is_null() {
        0
    } else {
        resume.read_unaligned() as usize
    };
    output.write_unaligned(null_mut());
    count.write_unaligned(0);
    total.write_unaligned(0);
    if level > 2 {
        return ERROR_INVALID_LEVEL;
    }
    if let Err(code) = local_request(server) {
        return code;
    }
    let rows = redirector::mappings(None);
    let remaining = rows.get(start..).unwrap_or_default();
    let Ok(available) = DWORD::try_from(remaining.len()) else {
        return ERROR_NOT_ENOUGH_MEMORY;
    };
    let (buf, entries) = match pack(remaining, level, maximum) {
        Ok(result) => result,
        Err(code) => return code,
    };
    let more = entries < remaining.len();
    output.write_unaligned(buf);
    count.write_unaligned(entries as DWORD);
    total.write_unaligned(available);
    if !resume.is_null() {
        resume.write_unaligned(if more { (start + entries) as DWORD } else { 0 });
    }
    if more {
        ERROR_MORE_DATA
    } else {
        NERR_SUCCESS
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::ptr::null;

    fn wide(value: &str) -> Vec<u16> {
        value.encode_utf16().chain([0]).collect()
    }

    #[test]
    fn netuse_mappings_round_trip_through_wnet_and_netapi_buffers() {
        unsafe {
            let local = wide("Q:");
            let remote = wide(r"\\guest\use-test");
            let user = wide("Fixture");
            let domain = wide("WORKGROUP");
            let mut storage = [0u8; 58];
            let row = storage.as_mut_ptr().add(1);
            for (offset, name) in [(0, &local), (8, &remote), (40, &user), (48, &domain)] {
                row.add(offset)
                    .cast::<LPCWSTR>()
                    .write_unaligned(name.as_ptr());
            }
            let mut field = 0xdeadbeef;
            assert_eq!(NetUseAdd(null(), 0, row, &mut field), ERROR_INVALID_LEVEL);
            assert_eq!(NetUseAdd(null(), 2, row, &mut field), NERR_SUCCESS);
            assert_eq!(field, 0xdeadbeef);
            let mut out = [0u16; 64];
            let mut size = out.len() as DWORD;
            assert_eq!(
                crate::misc::mpr::WNetGetConnectionW(local.as_ptr(), out.as_mut_ptr(), &mut size),
                0
            );
            assert_eq!(&out[..remote.len()], remote.as_slice());
            let mut result = null_mut();
            assert_eq!(
                NetUseGetInfo(null(), remote.as_ptr(), 2, &mut result),
                NERR_SUCCESS
            );
            for (offset, expected) in [
                (0, "Q:"),
                (8, r"\\guest\use-test"),
                (40, "Fixture"),
                (48, "WORKGROUP"),
            ] {
                assert_eq!(
                    read_wide_z(result.add(offset).cast::<LPCWSTR>().read_unaligned(), 64),
                    expected
                );
            }
            assert!(result.add(16).cast::<LPWSTR>().read_unaligned().is_null());
            assert_eq!(result.add(36).cast::<DWORD>().read_unaligned(), 1);
            assert_eq!(NetApiBufferFree(result.cast()), 0);
            let (mut count, mut total, mut resume) = (7, 0, 0);
            assert_eq!(
                NetUseEnum(
                    null(),
                    2,
                    &mut result,
                    1,
                    &mut count,
                    &mut total,
                    &mut resume
                ),
                ERROR_MORE_DATA
            );
            assert!(result.is_null() && count == 0 && total > 0 && resume == 0);
            assert_eq!(
                NetUseDel(null(), local.as_ptr(), 3),
                ERROR_INVALID_PARAMETER
            );
            assert_eq!(NetUseDel(null(), local.as_ptr(), 0), 0);
            assert_eq!(
                NetUseGetInfo(null(), local.as_ptr(), 0, &mut result),
                redirector::NERR_USE_NOT_FOUND
            );
            assert!(result.is_null());
        }
    }

    #[test]
    fn deviceless_count_and_rejected_rows_are_independent() {
        unsafe {
            let remote = wide(r"\\guest\private-test");
            let mut row = [0usize; 5];
            let mut field = 0;
            assert_eq!(
                NetUseAdd(null(), 1, row.as_ptr().cast(), &mut field),
                ERROR_INVALID_PARAMETER
            );
            assert_eq!(field, 2);
            row[1] = remote.as_ptr() as usize;
            row[2] = usize::MAX;
            assert_eq!(
                NetUseAdd(null(), 1, row.as_ptr().cast(), &mut field),
                ERROR_NOT_SUPPORTED
            );
            row[2] = 0;
            for _ in 0..2 {
                assert_eq!(
                    NetUseAdd(null(), 1, row.as_ptr().cast(), null_mut()),
                    NERR_SUCCESS
                );
            }
            for count in [2, 1] {
                let mut ptr = null_mut();
                assert_eq!(
                    NetUseGetInfo(null(), remote.as_ptr(), 1, &mut ptr),
                    NERR_SUCCESS
                );
                assert_eq!(ptr.add(36).cast::<DWORD>().read_unaligned(), count);
                assert_eq!(NetApiBufferFree(ptr.cast()), 0);
                assert_eq!(NetUseDel(null(), remote.as_ptr(), 0), NERR_SUCCESS);
            }
            assert_eq!(
                NetUseDel(null(), remote.as_ptr(), 2),
                redirector::NERR_USE_NOT_FOUND
            );
        }
    }
}
