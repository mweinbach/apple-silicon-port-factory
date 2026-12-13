// EncodingType and DEFAULT registry layout adapted from Wine 12.0-rc2
// dlls/crypt32/oid.c and include/wincrypt.h. Copyright 2002 Mike McCormack
// for CodeWeavers, 2005-2006 Juan Lang and 2018 Dmitry Timoshkov.
// SPDX-License-Identifier: LGPL-2.1-or-later
//! Default OID queries. The registry contains a MULTI_SZ of provider names.
//! Independently, CryptInstallOIDFunctionAddress can install CRYPT_DEFAULT_OID
//! addresses in a function set. Microsoft documents enumeration of the latter
//! when CryptGetDefaultOIDFunctionAddress receives a null DLL name.

use super::{
    crypt_error, guest_readable, guest_writable, wide_matches, Key, ADDRESSES, REGISTRATIONS, SETS,
};
use crate::types::{err, BOOL, LPCWSTR, LPWSTR, TRUE};
use std::ffi::c_void;
use std::ptr::null_mut;

// Do not create keys when a set has no defaults. The registry helper
// checks KEY_QUERY_VALUE on remapped roots and snapshots the whole value.
pub(super) fn registered(name: &[u8], encoding: u32) -> Result<Vec<u16>, u32> {
    let name = std::str::from_utf8(name).map_err(|_| err::ERROR_INVALID_PARAMETER)?;
    if name.is_empty() || name.contains(['/', '\\']) {
        return Err(err::ERROR_INVALID_PARAMETER);
    }
    let subkey = format!(
        r"Software\Microsoft\Cryptography\OID\EncodingType {}\{}\DEFAULT",
        encoding as u16, name
    );
    match crate::advapi32::registry_multi_string(true, &subkey, "Dll")? {
        Some(data) => checked_list(data),
        None => Ok(vec![0]),
    }
}

fn checked_list(data: Vec<u16>) -> Result<Vec<u16>, u32> {
    if data.iter().all(|&u| u == 0) {
        return Ok(vec![0]);
    }
    // Reject missing terminators and hidden data after the last string.
    if data.first() == Some(&0)
        || !data.ends_with(&[0, 0])
        || data[..data.len() - 1].windows(2).any(|w| w == [0, 0])
    {
        return Err(err::ERROR_INVALID_DATA);
    }
    Ok(data)
}

pub(in crate::misc::crypt32) unsafe fn list(
    handle: *mut c_void,
    encoding: u32,
    output: LPWSTR,
    size: *mut u32,
) -> BOOL {
    if !guest_writable(size, 1) || (!output.is_null() && !guest_readable(size, 1)) {
        return crypt_error(err::ERROR_INVALID_PARAMETER);
    }
    let Some(name) = SETS.with(handle as usize, |set| set.name.clone()) else {
        return crypt_error(err::ERROR_INVALID_HANDLE);
    };
    let units = match registered(&name, encoding) {
        Ok(list) => list,
        Err(code) => return crypt_error(code),
    };
    let required = units.len() as u32;
    if !output.is_null() {
        if size.read_unaligned() < required {
            size.write_unaligned(required);
            return crypt_error(err::ERROR_MORE_DATA);
        }
        let bytes = units.len() * size_of::<u16>();
        if !guest_writable(output, units.len())
            || ((output as usize) < (size as usize).saturating_add(4)
                && (size as usize) < (output as usize).saturating_add(bytes))
        {
            return crypt_error(err::ERROR_INVALID_PARAMETER);
        }
        std::ptr::copy_nonoverlapping(units.as_ptr().cast::<u8>(), output.cast(), bytes);
    }
    size.write_unaligned(required);
    TRUE
}

// Preserve one enumeration's order even if a guest prepends another entry
// between calls. Each returned reference is consumed on the next iteration.
pub(super) struct Cursor {
    handle: usize,
    encoding: u16,
    entries: std::vec::IntoIter<usize>,
}

fn start(handle: usize, encoding: u16) -> Option<Cursor> {
    SETS.with(handle, |set| {
        let entries: Vec<usize> = set
            .installed
            .iter()
            .filter(|entry| {
                entry.encoding == encoding
                    && matches!(&entry.key, Key::Text(s) if s.as_slice() == b"default")
            })
            .map(|entry| entry.address)
            .collect();
        Cursor {
            handle,
            encoding,
            entries: entries.into_iter(),
        }
    })
}

fn codec(name: &[u8], encoding: u32) -> Option<usize> {
    REGISTRATIONS.iter().find_map(|&(id, _)| {
        let provider = Key::Number(id).provider(encoding)?;
        if provider.encode_name.as_bytes().eq_ignore_ascii_case(name) {
            Some(provider.encoder as *const () as usize)
        } else if provider.decode_name.as_bytes().eq_ignore_ascii_case(name) {
            Some(provider.decoder as *const () as usize)
        } else {
            None
        }
    })
}

pub(in crate::misc::crypt32) unsafe fn address(
    handle: *mut c_void,
    encoding: u32,
    dll: LPCWSTR,
    flags: u32,
    output: *mut *mut c_void,
    reference: *mut *mut c_void,
) -> BOOL {
    if !guest_writable(reference, 1) || (dll.is_null() && !guest_readable(reference, 1)) {
        return crypt_error(err::ERROR_INVALID_PARAMETER);
    }
    // Explicit DLL lookup has an output-only handle and never consumes an
    // earlier reference. A null DLL consumes it even if this lookup fails.
    let previous = if dll.is_null() {
        reference.read_unaligned() as usize
    } else {
        0
    };
    reference.write_unaligned(null_mut());
    let cursor = if previous == 0 {
        None
    } else {
        ADDRESSES.remove(previous).flatten()
    };
    if !guest_writable(output, 1)
        || (reference as usize).abs_diff(output as usize) < size_of::<usize>()
    {
        return crypt_error(err::ERROR_INVALID_PARAMETER);
    }
    output.write_unaligned(null_mut());
    if flags != 0 {
        return crypt_error(err::ERROR_INVALID_PARAMETER);
    }
    let handle = handle as usize;
    let (function, remaining) = if dll.is_null() {
        let encoding = encoding as u16;
        let cursor = if previous == 0 {
            start(handle, encoding)
        } else {
            cursor
        };
        let Some(mut current) = cursor.filter(|c| c.handle == handle && c.encoding == encoding)
        else {
            return crypt_error(err::ERROR_INVALID_HANDLE);
        };
        let Some(guest) = current.entries.next() else {
            return crypt_error(err::ERROR_FILE_NOT_FOUND);
        };
        // A caller-installed VA is already a guest address. It must never
        // be registered as a native entry point.
        (guest, Some(current))
    } else {
        // Resolve only existing built-in codec exports. No loading a DLL
        // from a guest-supplied path, provider activation or host search.
        let Some(name) = SETS.with(handle, |set| set.name.clone()) else {
            return crypt_error(err::ERROR_INVALID_HANDLE);
        };
        let Some(function) = codec(&name, encoding).filter(|_| wide_matches(dll, b"wintrust.dll"))
        else {
            return crypt_error(err::ERROR_FILE_NOT_FOUND);
        };
        crate::register_native_va(function as u64, function);
        (function, None)
    };
    let token = ADDRESSES.insert(remaining);
    reference.write_unaligned(token as *mut c_void);
    output.write_unaligned(function as *mut c_void);
    TRUE
}

#[cfg(test)]
mod tests;
