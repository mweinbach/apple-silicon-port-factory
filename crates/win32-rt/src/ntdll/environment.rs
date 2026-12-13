//! Private and process environment blocks. Adapted from Wine 12.0-rc2
//! dlls/ntdll/env.c and dlls/ntdll/tests/env.c.
//! Copyright 1996, 1998 Alexandre Julliard and 2003 Eric Pouech.
//! SPDX-License-Identifier: LGPL-2.1-or-later

use super::{
    upcase_unit, STATUS_BUFFER_TOO_SMALL, STATUS_INVALID_PARAMETER, STATUS_NO_MEMORY,
    STATUS_SUCCESS, UNICODE_STRING,
};
use crate::strings::{read_wide_slice, read_wide_units_z, DEFAULT_MAX_STR_LEN};
use crate::{heap, process, types::NTSTATUS};
use std::ptr;

const STATUS_VARIABLE_NOT_FOUND: NTSTATUS = 0xc000_0100u32 as i32;
const STATUS_INVALID_PARAMETER_1: NTSTATUS = 0xc000_00efu32 as i32;
const SEPARATOR: u16 = b'=' as u16;
const PERCENT: u16 = b'%' as u16;

fn process_block() -> Vec<u16> {
    let mut data = Vec::new();
    for (name, value) in process::env_vars() {
        data.extend(name.encode_utf16());
        data.push(SEPARATOR);
        data.extend(value.encode_utf16());
        data.push(0);
    }
    data.push(0);
    data
}

fn row_matches(row: &[u16], key: &[u16]) -> bool {
    !key.is_empty()
        && row.get(key.len()) == Some(&SEPARATOR)
        && !key[1..].contains(&SEPARATOR)
        && row[..key.len()]
            .iter()
            .copied()
            .map(upcase_unit)
            .eq(key.iter().copied().map(upcase_unit))
}

unsafe fn find_value(mut env: *const u16, key: &[u16]) -> Option<Vec<u16>> {
    if key.is_empty() {
        return None;
    }
    let snapshot;
    if env.is_null() {
        snapshot = process_block();
        env = snapshot.as_ptr();
    }
    while env.read_unaligned() != 0 {
        let row = read_wide_units_z(env, DEFAULT_MAX_STR_LEN);
        if row.len() == DEFAULT_MAX_STR_LEN {
            return None;
        }
        if row_matches(&row, key) {
            return Some(row[key.len() + 1..].to_vec());
        }
        env = env.add(row.len() + 1);
    }
    None
}

unsafe fn read_counted(desc: *const UNICODE_STRING) -> Result<Vec<u16>, NTSTATUS> {
    if desc.is_null() {
        return Err(STATUS_INVALID_PARAMETER);
    }
    let d = desc.read_unaligned();
    if d.len & 1 != 0 || (d.len != 0 && d.buf.is_null()) {
        return Err(STATUS_INVALID_PARAMETER);
    }
    Ok(read_wide_slice(d.buf, d.len as usize / 2))
}

/// The empty block is a single zero. Nonempty blocks have an additional
/// zero after the last entry's terminator. These blocks use the process heap.
pub unsafe extern "win64" fn RtlCreateEnvironment(inherit: u8, out: *mut *mut u16) -> NTSTATUS {
    if out.is_null() {
        return STATUS_INVALID_PARAMETER;
    }
    let data = if inherit != 0 {
        process_block()
    } else {
        vec![0u16]
    };
    let p = heap::alloc(data.len() * 2, false).cast::<u16>();
    out.write_unaligned(p);
    if p.is_null() {
        return STATUS_NO_MEMORY;
    }
    ptr::copy_nonoverlapping(data.as_ptr(), p, data.len());
    STATUS_SUCCESS
}

pub unsafe extern "win64" fn RtlDestroyEnvironment(env: *mut u16) -> NTSTATUS {
    if process::destroy_environment(env) {
        STATUS_SUCCESS
    } else {
        STATUS_INVALID_PARAMETER
    }
}

// Wine's RtlSetCurrentEnvironment takes ownership of a process-heap
// allocation, not a copy of the pointer's current contents. Bound every
// row by that allocation, including the extra terminator after the last row.
unsafe fn decode_block(block: *mut u16, bytes: usize) -> Option<Vec<(String, String)>> {
    if bytes < 2 || !crate::kernel32::memory::guest_io_accessible(block as usize, bytes, false) {
        return None;
    }
    let mut vars = Vec::new();
    let mut pos = 0;
    while pos < bytes / 2 {
        let start = pos;
        while pos < bytes / 2 && block.add(pos).read_unaligned() != 0 {
            pos += 1;
        }
        if pos == bytes / 2 {
            return None;
        }
        if pos == start {
            return Some(vars);
        }
        let row = read_wide_slice(block.add(start), pos - start);
        // Skip the first unit so "=C:=..." retains its hidden drive key.
        let sep = row[1..].iter().position(|&c| c == SEPARATOR)? + 1;
        let name = String::from_utf16(&row[..sep]).ok()?;
        let value = String::from_utf16(&row[sep + 1..]).ok()?;
        vars.push((name, value));
        pos += 1;
    }
    None
}

pub unsafe extern "win64" fn RtlSetCurrentEnvironment(new: *mut u16, old: *mut *mut u16) {
    use crate::kernel32::memory::guest_io_accessible;
    let Some(bytes) = heap::size_in(heap::process_heap(), 0, new.cast()) else {
        log::warn!("RtlSetCurrentEnvironment requires a guest process heap block");
        return;
    };
    let slot = old as usize;
    if !old.is_null()
        && (!guest_io_accessible(slot, size_of::<usize>(), true)
            || (slot < (new as usize).saturating_add(bytes)
                && slot.saturating_add(size_of::<usize>()) > new as usize))
    {
        log::warn!("RtlSetCurrentEnvironment rejected an invalid or overlapping output slot");
        return;
    }
    let Some(vars) = decode_block(new, bytes) else {
        log::warn!("RtlSetCurrentEnvironment rejected a malformed guest environment");
        return;
    };
    if !process::swap_environment(new, bytes, vars, old) {
        log::error!("RtlSetCurrentEnvironment could not preserve the previous block");
    }
}

pub unsafe extern "win64" fn RtlSetEnvironmentVariable(
    env: *mut *mut u16,
    name: *const UNICODE_STRING,
    value: *const UNICODE_STRING,
) -> NTSTATUS {
    if name.is_null() {
        return STATUS_INVALID_PARAMETER_1;
    }
    let Ok(key) = read_counted(name) else {
        return STATUS_INVALID_PARAMETER_1;
    };
    if key.is_empty() {
        return STATUS_INVALID_PARAMETER_1;
    }
    if key[1..].contains(&SEPARATOR) || key.contains(&0) {
        return STATUS_INVALID_PARAMETER;
    }
    let value = if value.is_null() {
        None
    } else {
        let Ok(value) = read_counted(value) else {
            return STATUS_INVALID_PARAMETER;
        };
        if value.contains(&0) {
            return STATUS_INVALID_PARAMETER;
        }
        Some(value)
    };
    if env.is_null() {
        // The shared process store is Unicode scalar text. Reject malformed
        // input there. Explicit guest-owned blocks preserve raw WCHARs.
        let Ok(name) = String::from_utf16(&key) else {
            return STATUS_INVALID_PARAMETER;
        };
        let Ok(value) = value.as_deref().map(String::from_utf16).transpose() else {
            return STATUS_INVALID_PARAMETER;
        };
        return if process::try_set_env(&name, value.as_deref()) {
            STATUS_SUCCESS
        } else {
            STATUS_NO_MEMORY
        };
    }

    // Only mutable process-heap blocks may grow. Read and validate the old
    // allocation before writing anything, including when name/value alias it.
    let block = env.read_unaligned();
    let Some(bytes) = heap::size(block.cast()) else {
        return STATUS_INVALID_PARAMETER;
    };
    let units = bytes / 2;
    let mut start = 0;
    let mut replaced = None;
    let mut rows = Vec::new();
    loop {
        let first = start;
        while start < units && block.add(start).read_unaligned() != 0 {
            start += 1;
        }
        if start == units {
            return STATUS_INVALID_PARAMETER;
        }
        if start == first {
            break;
        }
        let row = read_wide_slice(block.add(first), start - first);
        if replaced.is_none() && row_matches(&row, &key) {
            replaced = Some(rows.len());
        } else {
            rows.extend_from_slice(&row);
            rows.push(0);
        }
        start += 1;
    }
    if let Some(value) = value {
        let index = replaced.unwrap_or(rows.len());
        let entry = key.into_iter().chain([SEPARATOR]).chain(value).chain([0]);
        rows.splice(index..index, entry);
    } else if replaced.is_none() {
        return STATUS_SUCCESS;
    }
    rows.push(0);
    let dest = if rows.len() > units {
        let p = heap::realloc(block.cast(), rows.len() * 2, false, false).cast::<u16>();
        if p.is_null() {
            return STATUS_NO_MEMORY;
        }
        env.write_unaligned(p);
        p
    } else {
        block
    };
    ptr::copy_nonoverlapping(rows.as_ptr(), dest, rows.len());
    STATUS_SUCCESS
}

unsafe fn write_value(value: &[u16], out: *mut u16, capacity: usize) {
    if !value.is_empty() {
        ptr::copy_nonoverlapping(
            value.as_ptr().cast::<u8>(),
            out.cast::<u8>(),
            value.len() * 2,
        );
    }
    if capacity > value.len() {
        out.add(value.len()).write_unaligned(0);
    }
}

pub unsafe extern "win64" fn RtlQueryEnvironmentVariable(
    env: *const u16,
    name: *const u16,
    name_len: usize,
    value: *mut u16,
    capacity: usize,
    len: *mut usize,
) -> NTSTATUS {
    if len.is_null()
        || (name.is_null() && name_len != 0)
        || (capacity != 0 && value.is_null())
        || name_len > isize::MAX as usize / 2
    {
        return STATUS_INVALID_PARAMETER;
    }
    if name_len == 0 {
        return STATUS_VARIABLE_NOT_FOUND;
    }
    let Some(found) = find_value(env, &read_wide_slice(name, name_len)) else {
        len.write_unaligned(0);
        return STATUS_VARIABLE_NOT_FOUND;
    };
    // A size probe counts the terminator. An exact fit succeeds without it.
    if capacity < found.len() {
        len.write_unaligned(found.len() + 1);
        return STATUS_BUFFER_TOO_SMALL;
    }
    write_value(&found, value, capacity);
    len.write_unaligned(found.len());
    STATUS_SUCCESS
}

pub unsafe extern "win64" fn RtlQueryEnvironmentVariable_U(
    env: *const u16,
    name: *const UNICODE_STRING,
    value: *mut UNICODE_STRING,
) -> NTSTATUS {
    if value.is_null() {
        return STATUS_INVALID_PARAMETER;
    }
    let Ok(key) = read_counted(name) else {
        return STATUS_INVALID_PARAMETER;
    };
    let out = super::output_unicode(value);
    value.cast::<u16>().write_unaligned(0);
    let Some(found) = find_value(env, &key) else {
        return STATUS_VARIABLE_NOT_FOUND;
    };
    let Ok(required) = u16::try_from(found.len() * 2) else {
        return STATUS_BUFFER_TOO_SMALL;
    };
    value.cast::<u16>().write_unaligned(required);
    if required > out.max {
        return STATUS_BUFFER_TOO_SMALL;
    }
    if out.max != 0 && out.buf.is_null() {
        return STATUS_INVALID_PARAMETER;
    }
    write_value(&found, out.buf, out.max as usize / 2);
    STATUS_SUCCESS
}

pub unsafe extern "win64" fn RtlExpandEnvironmentStrings(
    env: *const u16,
    src: *const u16,
    src_len: usize,
    dst: *mut u16,
    capacity: usize,
    required: *mut usize,
) -> NTSTATUS {
    if (src.is_null() && src_len != 0) || src_len > isize::MAX as usize / 2 {
        return STATUS_INVALID_PARAMETER;
    }
    let input = read_wide_slice(src, src_len);
    let snapshot;
    let env = if env.is_null() {
        snapshot = process_block();
        snapshot.as_ptr()
    } else {
        env
    };
    let mut rest = input.as_slice();
    let mut total = 1usize;
    let mut written = 0;
    let mut available = capacity;
    while !rest.is_empty() {
        let mut replacement = None;
        let consume = if rest[0] == PERCENT {
            if let Some(end) = rest[1..].iter().position(|&c| c == PERCENT) {
                replacement = find_value(env, &rest[1..1 + end]);
                end + 2
            } else {
                rest.len()
            }
        } else {
            rest.iter()
                .position(|&c| c == PERCENT)
                .unwrap_or(rest.len())
        };
        let part = replacement.as_deref().unwrap_or(&rest[..consume]);
        rest = &rest[consume..];
        let Some(next) = total.checked_add(part.len()) else {
            return STATUS_BUFFER_TOO_SMALL;
        };
        total = next;
        if available == 0 || dst.is_null() {
            continue;
        }
        // Expanded variables are indivisible. Literal chunks may be partially
        // copied, leaving one spare WCHAR on truncation, as in ntdll/env.c.
        let n = if replacement.is_some() && part.len() >= available {
            0
        } else {
            part.len().min(available - 1)
        };
        if n != 0 {
            ptr::copy_nonoverlapping(
                part.as_ptr().cast::<u8>(),
                dst.add(written).cast::<u8>(),
                n * 2,
            );
            written += n;
        }
        if replacement.is_some() {
            dst.add(written).write_unaligned(0);
        }
        available = available.saturating_sub(part.len());
    }
    if !required.is_null() {
        required.write_unaligned(total);
    }
    if capacity < total || dst.is_null() {
        return STATUS_BUFFER_TOO_SMALL;
    }
    dst.add(written).write_unaligned(0);
    STATUS_SUCCESS
}

pub unsafe extern "win64" fn RtlExpandEnvironmentStrings_U(
    env: *const u16,
    src: *const UNICODE_STRING,
    dst: *mut UNICODE_STRING,
    required: *mut u32,
) -> NTSTATUS {
    if src.is_null() || dst.is_null() {
        return STATUS_INVALID_PARAMETER;
    }
    let input = src.read_unaligned();
    let output = super::output_unicode(dst);
    let mut count = 0;
    let status = RtlExpandEnvironmentStrings(
        env,
        input.buf,
        input.len as usize / 2,
        output.buf,
        output.max as usize / 2,
        &mut count,
    );
    if !required.is_null() {
        required.write_unaligned(u32::try_from(count.saturating_mul(2)).unwrap_or(u32::MAX));
    }
    if status == STATUS_SUCCESS {
        dst.cast::<u16>().write_unaligned(((count - 1) * 2) as u16);
    }
    status
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::ptr::{null, null_mut};
    fn desc(data: &[u16]) -> UNICODE_STRING {
        let len = (data.len() * 2) as u16;
        UNICODE_STRING {
            len,
            max: len,
            buf: data.as_ptr().cast_mut(),
        }
    }

    #[test]
    fn current_environment_transfers_ownership_and_rejects_malformed_blocks() {
        unsafe {
            let startup = process::initial_env_vars();
            let before = process::env_vars();
            let input = "=Q:=Q:\\tmp\0Only=antediluvian\0\0"
                .encode_utf16()
                .collect::<Vec<_>>();
            let fresh = heap::alloc(input.len() * 2, false).cast::<u16>();
            assert!(!fresh.is_null());
            ptr::copy_nonoverlapping(input.as_ptr(), fresh, input.len());
            let mut slot = [0x5au8; 10];
            let out = slot.as_mut_ptr().add(1).cast::<*mut u16>();
            RtlSetCurrentEnvironment(fresh, out);
            let original = out.read_unaligned();
            assert!(!original.is_null());
            assert_eq!((slot[0], slot[9]), (0x5a, 0x5a));
            assert_eq!(process::get_env("only").as_deref(), Some("antediluvian"));
            assert_eq!(process::get_env("=q:").as_deref(), Some(r"Q:\tmp"));
            assert_eq!(RtlDestroyEnvironment(fresh), STATUS_INVALID_PARAMETER);
            let bad = heap::alloc(4, false).cast::<u16>();
            bad.cast::<[u16; 2]>().write_unaligned([65, 0]);
            RtlSetCurrentEnvironment(bad, out);
            assert_eq!(out.read_unaligned(), original);
            assert_eq!(RtlDestroyEnvironment(bad), STATUS_SUCCESS);
            RtlSetCurrentEnvironment(original, out);
            assert_eq!(out.read_unaligned(), fresh);
            assert_eq!(RtlDestroyEnvironment(fresh), STATUS_SUCCESS);
            assert_eq!(process::env_vars(), before);
            assert_eq!(process::initial_env_vars(), startup);
        }
    }

    #[test]
    fn query_exact_capacity_and_drive_current_directory() {
        unsafe {
            let env: Vec<_> = "K=raw\0=C:=dir\0empty=\0\0".encode_utf16().collect();
            let mut out = [0xaaaau16; 5];
            let mut len = 0;
            let key = [b'k' as u16];
            assert_eq!(
                RtlQueryEnvironmentVariable(
                    env.as_ptr(),
                    key.as_ptr(),
                    1,
                    out.as_mut_ptr(),
                    3,
                    &mut len
                ),
                STATUS_SUCCESS
            );
            assert_eq!((len, out), (3, [114, 97, 119, 0xaaaa, 0xaaaa]));
            let drive: Vec<_> = "=c:".encode_utf16().collect();
            let mut d = UNICODE_STRING {
                buf: out.as_mut_ptr(),
                max: 4,
                len: 0,
            };
            assert_eq!(
                RtlQueryEnvironmentVariable_U(env.as_ptr(), &desc(&drive), &mut d),
                STATUS_BUFFER_TOO_SMALL
            );
            assert_eq!((d.len, out[0]), (6, 114));
            d.max = 8;
            assert_eq!(
                RtlQueryEnvironmentVariable_U(env.as_ptr(), &desc(&drive), &mut d),
                STATUS_SUCCESS
            );
            assert_eq!((d.len, out), (6, [100, 105, 114, 0, 0xaaaa]));
            let empty: Vec<_> = "empty".encode_utf16().collect();
            assert_eq!(
                RtlQueryEnvironmentVariable(
                    env.as_ptr(),
                    empty.as_ptr(),
                    5,
                    null_mut(),
                    0,
                    &mut len
                ),
                STATUS_SUCCESS
            );
            assert_eq!(len, 0);
        }
    }

    #[test]
    fn private_block_grows_replaces_removes_and_preserves_raw_units() {
        unsafe {
            let mut raw = [0u8; 9];
            let block = raw.as_mut_ptr().add(1).cast::<*mut u16>();
            assert_eq!(RtlCreateEnvironment(0, block), STATUS_SUCCESS);
            let key = desc(&[65]);
            let other = desc(&[66]);
            assert_eq!(
                RtlSetEnvironmentVariable(block, &key, &desc(&[0xd800, 67])),
                STATUS_SUCCESS
            );
            assert_eq!(
                RtlSetEnvironmentVariable(block, &other, &desc(&[68])),
                STATUS_SUCCESS
            );
            let mut out = [0xeeeeu16; 4];
            let mut d = UNICODE_STRING {
                buf: out.as_mut_ptr(),
                max: 6,
                len: 0,
            };
            assert_eq!(
                RtlQueryEnvironmentVariable_U(block.read_unaligned(), &key, &mut d),
                STATUS_SUCCESS
            );
            assert_eq!(out, [0xd800, 67, 0, 0xeeee]);
            assert_eq!(
                RtlSetEnvironmentVariable(block, &desc(&[97]), &desc(&[70])),
                STATUS_SUCCESS
            );
            assert_eq!(
                RtlSetEnvironmentVariable(block, &other, null()),
                STATUS_SUCCESS
            );
            assert_eq!(
                RtlSetEnvironmentVariable(block, &desc(&[65, 61, 66]), null()),
                STATUS_INVALID_PARAMETER
            );
            assert_eq!(
                RtlQueryEnvironmentVariable_U(block.read_unaligned(), &other, &mut d),
                STATUS_VARIABLE_NOT_FOUND
            );
            assert_eq!(
                RtlQueryEnvironmentVariable_U(block.read_unaligned(), &key, &mut d),
                STATUS_SUCCESS
            );
            assert_eq!((out[0], out[1]), (70, 0));
            assert_eq!(
                RtlDestroyEnvironment(block.read_unaligned()),
                STATUS_SUCCESS
            );
        }
    }

    #[test]
    fn expansion_preserves_unresolved_sequences_and_counts_bytes_for_counted_form() {
        unsafe {
            let env: Vec<_> = "K=abc\0\0".encode_utf16().collect();
            let input: Vec<_> = "x%k%%missing%!".encode_utf16().collect();
            let expected: Vec<_> = "xabc%missing%!\0".encode_utf16().collect();
            let mut probe = 0;
            assert_eq!(
                RtlExpandEnvironmentStrings(
                    env.as_ptr(),
                    input.as_ptr(),
                    input.len(),
                    null_mut(),
                    0,
                    &mut probe
                ),
                STATUS_BUFFER_TOO_SMALL
            );
            assert_eq!(probe, expected.len());
            let mut odd = [0xcdu8; 50];
            let mut d = UNICODE_STRING {
                len: 0,
                max: 8,
                buf: odd.as_mut_ptr().add(1).cast(),
            };
            let mut size = 0;
            assert_eq!(
                RtlExpandEnvironmentStrings_U(env.as_ptr(), &desc(&input), &mut d, &mut size),
                STATUS_BUFFER_TOO_SMALL
            );
            assert_eq!((size as usize, d.len), (expected.len() * 2, 0));
            assert_eq!(read_wide_slice(d.buf, 2), [120, 0]);
            d.max = size as u16;
            assert_eq!(
                RtlExpandEnvironmentStrings_U(env.as_ptr(), &desc(&input), &mut d, &mut size),
                STATUS_SUCCESS
            );
            assert_eq!(read_wide_slice(d.buf, probe), expected);
            assert_eq!(d.len as usize, expected.len() * 2 - 2);
            assert_eq!(odd[1 + expected.len() * 2], 0xcd);
        }
    }
}
