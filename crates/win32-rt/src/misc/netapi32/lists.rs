//! NT LAN Manager list conventions: OpenNT public/internal/ds/inc/icanon.h
//! and ds/netapi/netlib/listfunc.c. The server wrapper takes nine arguments,
//! the local worker eight (MinGW-w64 netapi32.def and netutils.def).
use super::*;
use crate::kernel32::memory::read_terminated_bytes;
use crate::misc::mswsock::storage::writable;
use std::ptr::null;

const MULTI_SZ: u32 = 0x100;
const API: u32 = 0x200;
const SEARCH_PATH: u32 = 0x300;
const CANONICALIZE: u32 = 0x400;
const MULTIPLE: u32 = 0x800;
const PATH: u32 = 0xff;
const QUOTE: u16 = b'"' as u16;
const NERR_TOO_MANY_ENTRIES: DWORD = NERR_BASE + 262;

fn units(ptr: LPCWSTR, limit: usize) -> Result<Vec<u16>, DWORD> {
    let data =
        read_terminated_bytes::<2>(ptr as usize, limit).map_err(|_| ERROR_INVALID_PARAMETER)?;
    Ok(data
        .chunks_exact(2)
        .map(|b| u16::from_le_bytes([b[0], b[1]]))
        .collect())
}

// Separate input parsing from serialization so overlapping input and output
// are safe, including when quoting makes an element longer.
fn visit_list(
    source: LPCWSTR,
    separators: LPCWSTR,
    multiple: bool,
    mut visit: impl FnMut(&[u16]) -> Result<(), DWORD>,
) -> Result<(), DWORD> {
    let delimiters = if separators.is_null() {
        Vec::new()
    } else {
        units(separators, DEFAULT_MAX_STR_LEN)?
    };
    if delimiters.is_empty() {
        let mut offset = 0;
        loop {
            let entry = units(source.wrapping_add(offset), DEFAULT_MAX_STR_LEN - offset)?;
            if entry.is_empty() {
                return Ok(());
            }
            visit(&entry)?;
            offset += entry.len() + 1;
        }
    }
    let delimiters: std::collections::HashSet<_> = delimiters.into_iter().collect();
    let input = units(source, DEFAULT_MAX_STR_LEN)?;
    let mut pos = 0;
    while pos < input.len() {
        if delimiters.contains(&input[pos]) {
            if !multiple {
                return Err(ERROR_INVALID_PARAMETER);
            }
            pos += 1;
            continue;
        }
        let quoted = input[pos] == QUOTE;
        pos += usize::from(quoted);
        let start = pos;
        if quoted {
            while pos < input.len() && input[pos] != QUOTE {
                pos += 1;
            }
            if pos == input.len() || pos == start {
                return Err(ERROR_INVALID_PARAMETER);
            }
        } else {
            while pos < input.len() && !delimiters.contains(&input[pos]) {
                pos += 1;
            }
        }
        visit(&input[start..pos])?;
        pos += usize::from(quoted);
        if pos < input.len() {
            if !delimiters.contains(&input[pos]) {
                return Err(ERROR_INVALID_PARAMETER);
            }
            pos += 1;
            if pos == input.len() && !multiple {
                return Err(ERROR_INVALID_PARAMETER);
            }
        }
    }
    Ok(())
}

pub unsafe extern "win64" fn NetpwListCanonicalize(
    source: LPCWSTR,
    separators: LPCWSTR,
    out: LPWSTR,
    bytes: DWORD,
    count: *mut DWORD,
    types: *mut DWORD,
    type_capacity: DWORD,
    flags: DWORD,
) -> DWORD {
    if writable(count, 1).is_err() {
        return ERROR_INVALID_PARAMETER;
    }
    count.write_unaligned(0);
    if source.is_null() || flags & !(NAME_LM2 | 0xfff) != 0 {
        return ERROR_INVALID_PARAMETER;
    }
    let separator = match flags & 0x300 {
        MULTI_SZ => 0,
        API => b',' as u16,
        SEARCH_PATH => b';' as u16,
        _ => return ERROR_INVALID_PARAMETER,
    };
    let kind = flags & 0xff;
    let normalize = flags & CANONICALIZE != 0;
    let mut output = Vec::new();
    let mut kinds = Vec::new();
    let mut total = 0;
    let capacity = bytes as usize / 2;
    let status = visit_list(source, separators, flags & MULTIPLE != 0, |entry| {
        let mut value = entry.to_vec();
        if kind != 0 {
            value.push(0);
            if kind == PATH {
                if kinds.len() >= type_capacity as usize {
                    return Err(NERR_TOO_MANY_ENTRIES);
                }
                if normalize {
                    let (normalized, ty) = paths::canonicalize(value.as_ptr(), null(), 0)?;
                    kinds.push(ty);
                    value = normalized;
                } else {
                    kinds.push(paths::path_type(value.as_ptr(), 0)?);
                    value.pop();
                }
            } else if normalize {
                let mut normalized = [0u16; 261];
                let rc =
                    NetpwNameCanonicalize(value.as_ptr(), normalized.as_mut_ptr(), 522, kind, 0);
                if rc != 0 {
                    return Err(rc);
                }
                value = normalized.into_iter().take_while(|u| *u != 0).collect();
            } else {
                checked_name(value.as_ptr(), kind)?;
                value.pop();
            }
        }
        let quote = separator != 0 && value.contains(&separator);
        if output.len() + value.len() + 1 + 2 * usize::from(quote) > capacity {
            return Err(NERR_BUF_TOO_SMALL);
        }
        if quote {
            output.push(QUOTE);
        }
        output.extend(value);
        if quote {
            output.push(QUOTE);
        }
        output.push(separator);
        total += 1;
        Ok(())
    });
    if let Err(e) = status {
        return e;
    }
    if separator == 0 || output.is_empty() {
        output.push(0);
    } else {
        *output.last_mut().unwrap() = 0;
    }
    if output.len() > capacity {
        return NERR_BUF_TOO_SMALL;
    }
    if writable(out, output.len()).is_err()
        || (!kinds.is_empty() && writable(types, kinds.len()).is_err())
    {
        return ERROR_INVALID_PARAMETER;
    }
    for (i, unit) in output.into_iter().enumerate() {
        out.add(i).write_unaligned(unit);
    }
    for (i, ty) in kinds.into_iter().enumerate() {
        types.add(i).write_unaligned(ty);
    }
    count.write_unaligned(total);
    NERR_SUCCESS
}

pub unsafe extern "win64" fn I_NetListCanonicalize(
    server: LPCWSTR,
    source: LPCWSTR,
    separators: LPCWSTR,
    out: LPWSTR,
    bytes: DWORD,
    count: *mut DWORD,
    types: *mut DWORD,
    type_capacity: DWORD,
    flags: DWORD,
) -> DWORD {
    if let Err(code) = local_request(server) {
        return code;
    }
    NetpwListCanonicalize(
        source,
        separators,
        out,
        bytes,
        count,
        types,
        type_capacity,
        flags,
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::strings::to_wide_z;
    use std::ptr::null_mut;

    #[test]
    fn list_handles_quotes_in_place_and_rejects_empty_fields() {
        unsafe {
            let mut text = to_wide_z("a,\"b,c\"");
            let comma = to_wide_z(",");
            let mut count = 0;
            assert_eq!(
                NetpwListCanonicalize(
                    text.as_ptr(),
                    comma.as_ptr(),
                    text.as_mut_ptr(),
                    16,
                    &mut count,
                    null_mut(),
                    0,
                    MULTI_SZ
                ),
                0
            );
            assert_eq!(count, 2);
            assert_eq!(&text[..7], to_wide_z("a\0b,c\0"));
            for bad in [",a", "a,,b", "a,", "\"a\"b", "\"\"", "\"x"] {
                assert_eq!(
                    NetpwListCanonicalize(
                        to_wide_z(bad).as_ptr(),
                        comma.as_ptr(),
                        text.as_mut_ptr(),
                        16,
                        &mut count,
                        null_mut(),
                        0,
                        API
                    ),
                    ERROR_INVALID_PARAMETER
                );
                assert_eq!(count, 0);
            }
        }
    }
}
