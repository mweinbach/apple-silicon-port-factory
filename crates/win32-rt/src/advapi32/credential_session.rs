//! Process-local guest records, identifier marshaling and enumeration.
//! These entry points never open a vault, contact a domain or authenticate.
//! The generic payload belongs entirely to the calling guest. Non-generic
//! records can expose identity metadata but no protected data.
//!
//! Win64 layout and marshaling adapted from Wine 12.0-rc2 include/wincred.h,
//! dlls/advapi32/{cred.c,tests/cred.c}, Copyright 2007 Robert Shearman for
//! CodeWeavers and Wine contributors. SPDX-License-Identifier: LGPL-2.1-or-later.
//! See also Microsoft CREDENTIAL, CREDENTIAL_TARGET_INFORMATION and CredFree.

use super::{
    cred_allocs, guest_io as io, safer, session_cred_store, trustee, StoredCredAttr,
    StoredCredential, CRED_MAX_ATTRIBUTES, CRED_PERSIST_SESSION, CRED_PRESERVE_CREDENTIAL_BLOB,
};
use crate::types::{err::*, BOOL, FILETIME, LPCSTR, LPCWSTR};
use std::ffi::c_void;
use std::ptr::null_mut;

const GENERIC: u32 = 1;
const DOMAIN_PASSWORD: u32 = 2;
const DOMAIN_CERT: u32 = 3;
const MAX_TARGET: usize = 32768;
const MAX_BLOB: usize = 2560;
const MAX_RESULT: usize = 64 * 1024 * 1024;
const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789#-";

fn dword(data: &[u8], at: usize) -> u32 {
    u32::from_le_bytes(data[at..at + 4].try_into().unwrap())
}
fn pointer(data: &[u8], at: usize) -> *const u8 {
    usize::from_le_bytes(data[at..at + 8].try_into().unwrap()) as *const u8
}

// CREDENTIAL arrays must come from one CredFree-able allocation, including
// strings, values and nested arrays. Resolve links only once allocation succeeds.
#[derive(Default)]
struct Pack {
    data: Vec<u8>,
    links: Vec<(usize, usize)>,
}
impl Pack {
    fn space(&mut self, size: usize, align: usize) -> Result<usize, u32> {
        let offset = self.data.len().next_multiple_of(align);
        let end = offset
            .checked_add(size)
            .filter(|n| *n <= MAX_RESULT)
            .ok_or(ERROR_NOT_ENOUGH_MEMORY)?;
        self.data.resize(end, 0);
        Ok(offset)
    }
    fn store(&mut self, at: usize, value: u32) {
        self.data[at..at + 4].copy_from_slice(&value.to_le_bytes());
    }
    fn put(&mut self, at: usize, bytes: &[u8], align: usize) -> Result<(), u32> {
        if !bytes.is_empty() {
            let offset = self.space(bytes.len(), align)?;
            self.data[offset..offset + bytes.len()].copy_from_slice(bytes);
            self.links.push((at, offset));
        }
        Ok(())
    }
    fn string(&mut self, at: usize, value: Option<&str>, wide: bool) -> Result<(), u32> {
        if let Some(value) = value {
            self.put(at, &text(value, wide)?, if wide { 2 } else { 1 })?;
        }
        Ok(())
    }
    unsafe fn finish(self) -> Result<*mut c_void, u32> {
        let base = crate::heap::alloc(self.data.len(), false).cast::<u8>();
        if base.is_null() {
            return Err(ERROR_NOT_ENOUGH_MEMORY);
        }
        std::ptr::copy_nonoverlapping(self.data.as_ptr(), base, self.data.len());
        for (at, offset) in self.links {
            base.add(at)
                .cast::<*mut u8>()
                .write_unaligned(base.add(offset));
        }
        cred_allocs().lock().unwrap().insert(base as usize);
        Ok(base.cast())
    }
}
fn text(value: &str, wide: bool) -> Result<Vec<u8>, u32> {
    let units = crate::strings::to_wide_z(value);
    if wide {
        Ok(units.into_iter().flat_map(u16::to_le_bytes).collect())
    } else {
        let (bytes, lossy) = unsafe { crate::kernel32::string::wide_to_mb(0, 0, &units, None)? };
        if lossy {
            return Err(ERROR_NO_UNICODE_TRANSLATION);
        }
        Ok(bytes)
    }
}

fn encode(bytes: &[u8], output: &mut String) {
    let (mut pending, mut bits) = (0u16, 0);
    for byte in bytes {
        pending |= (*byte as u16) << bits;
        bits += 8;
        while bits >= 6 {
            output.push(TABLE[(pending & 63) as usize] as char);
            pending >>= 6;
            bits -= 6;
        }
    }
    if bits != 0 {
        output.push(TABLE[pending as usize] as char);
    }
}
fn decode(bytes: &[u8]) -> Result<Vec<u8>, u32> {
    if bytes.len() % 4 == 1 {
        return Err(ERROR_INVALID_PARAMETER);
    }
    let (mut pending, mut bits) = (0u16, 0);
    let mut raw = Vec::with_capacity(bytes.len() * 3 / 4);
    for byte in bytes {
        let digit = TABLE
            .iter()
            .position(|c| c == byte)
            .ok_or(ERROR_INVALID_PARAMETER)?;
        pending |= (digit as u16) << bits;
        bits += 6;
        if bits >= 8 {
            raw.push(pending as u8);
            bits -= 8;
            pending >>= 8;
        }
    }
    if pending != 0 {
        return Err(ERROR_INVALID_PARAMETER);
    }
    Ok(raw)
}
unsafe fn marshal(
    kind: u32,
    source: *const u8,
    out: *mut *mut c_void,
    wide: bool,
) -> Result<(), u32> {
    io::output(out)?;
    let mut name = String::from("@@");
    match kind {
        1 => {
            let data = io::read::<24>(source)?;
            if dword(&data, 0) < 24 {
                return Err(ERROR_INVALID_PARAMETER);
            }
            name.push('B');
            encode(&data[4..], &mut name);
        }
        2 => {
            // USERNAME_TARGET_CREDENTIAL_INFO always carries a Unicode string.
            let ptr = pointer(&io::read::<8>(source)?, 0);
            let user = io::name(ptr, true, 514)?;
            if user.is_empty() {
                return Err(ERROR_INVALID_PARAMETER);
            }
            let data: Vec<_> = user.encode_utf16().flat_map(u16::to_le_bytes).collect();
            name.push('C');
            encode(&(data.len() as u32).to_le_bytes(), &mut name);
            encode(&data, &mut name);
        }
        3 => return Err(ERROR_NOT_SUPPORTED),
        _ => return Err(ERROR_INVALID_PARAMETER),
    }
    let result = Pack {
        data: text(&name, wide)?,
        links: Vec::new(),
    }
    .finish()?;
    out.write_unaligned(result);
    Ok(())
}
fn outputs(kind: *mut u32, out: *mut *mut c_void) -> Result<(), u32> {
    if kind.is_null()
        || out.is_null()
        || !trustee::valid_outputs(&[(kind as usize, 4), (out as usize, 8)])
    {
        return Err(ERROR_INVALID_PARAMETER);
    }
    Ok(())
}
unsafe fn parse(name: *const u8, wide: bool) -> Result<(u32, Pack), u32> {
    let string = io::name(name, wide, 2048)?;
    let mut pack = Pack::default();
    match string.as_bytes() {
        [b'@', b'@', b'B', hash @ ..] if hash.len() == 27 => {
            pack.data.extend_from_slice(&24u32.to_le_bytes());
            pack.data.extend(decode(hash)?);
            Ok((1, pack))
        }
        [b'@', b'@', b'C', payload @ ..] if payload.len() >= 9 => {
            let size = dword(&decode(&payload[..6])?, 0) as usize;
            let mut value = decode(&payload[6..])?;
            if size != value.len() || size % 2 != 0 || size > 1026 {
                return Err(ERROR_INVALID_PARAMETER);
            }
            let words: Vec<_> = value
                .chunks_exact(2)
                .map(|b| u16::from_le_bytes([b[0], b[1]]))
                .collect();
            if words.contains(&0) || String::from_utf16(&words).is_err() {
                return Err(ERROR_INVALID_PARAMETER);
            }
            value.extend([0, 0]);
            pack.space(8, 8)?;
            pack.put(0, &value, 2)?;
            Ok((2, pack))
        }
        [b'@', b'@', b'D', ..] => Err(ERROR_NOT_SUPPORTED),
        _ => Err(ERROR_INVALID_PARAMETER),
    }
}
unsafe fn unmarshal(
    name: *const u8,
    wide: bool,
    kind: *mut u32,
    out: *mut *mut c_void,
) -> Result<(), u32> {
    outputs(kind, out)?;
    let (id, pack) = parse(name, wide)?;
    let value = pack.finish()?;
    kind.write_unaligned(id);
    out.write_unaligned(value);
    Ok(())
}

pub unsafe extern "win64" fn CredMarshalCredentialA(
    kind: u32,
    source: *const u8,
    out: *mut *mut u8,
) -> BOOL {
    io::boolean(marshal(kind, source, out.cast(), false))
}
pub unsafe extern "win64" fn CredUnmarshalCredentialA(
    name: *const u8,
    kind: *mut u32,
    out: *mut *mut c_void,
) -> BOOL {
    io::boolean(unmarshal(name.cast(), false, kind, out))
}
pub unsafe extern "win64" fn CredIsMarshaledCredentialA(name: *const u8) -> BOOL {
    io::boolean(parse(name.cast(), false).map(|_| ()))
}

pub unsafe extern "win64" fn CredMarshalCredentialW(
    kind: u32,
    source: *const u8,
    out: *mut *mut u16,
) -> BOOL {
    io::boolean(marshal(kind, source, out.cast(), true))
}
pub unsafe extern "win64" fn CredUnmarshalCredentialW(
    name: *const u16,
    kind: *mut u32,
    out: *mut *mut c_void,
) -> BOOL {
    io::boolean(unmarshal(name.cast(), true, kind, out))
}
pub unsafe extern "win64" fn CredIsMarshaledCredentialW(name: *const u16) -> BOOL {
    io::boolean(parse(name.cast(), true).map(|_| ()))
}

fn generic_key(target: &str, kind: u32) -> Result<(String, u32), u32> {
    if target.is_empty() || target.encode_utf16().count() >= MAX_TARGET || !matches!(kind, 1..=6) {
        Err(ERROR_INVALID_PARAMETER)
    } else if kind != GENERIC {
        Err(ERROR_NOT_SUPPORTED)
    } else {
        Ok((target.to_ascii_lowercase(), kind))
    }
}
unsafe fn optional(ptr: *const u8, limit: usize) -> Result<Option<String>, u32> {
    if ptr.is_null() {
        Ok(None)
    } else {
        io::name(ptr, false, limit).map(Some)
    }
}
unsafe fn bytes(ptr: *const u8, size: u32, limit: usize) -> Result<Vec<u8>, u32> {
    if size == 0 {
        return Ok(Vec::new());
    }
    if size as usize > limit {
        return Err(ERROR_INVALID_PARAMETER);
    }
    io::check(ptr as usize, size as usize, false)?;
    let mut result = vec![0; size as usize];
    crate::kernel32::memory::read_guest_io_bytes(ptr, &mut result).map_err(|_| ERROR_NOACCESS)?;
    Ok(result)
}

unsafe fn write_session(source: *const u8, flags: u32) -> Result<(), u32> {
    safer::data_access()?;
    if flags & !CRED_PRESERVE_CREDENTIAL_BLOB != 0 {
        return Err(ERROR_INVALID_FLAGS);
    }
    let data = io::read::<80>(source)?;
    let target = io::name(pointer(&data, 8), false, MAX_TARGET)?;
    let key = generic_key(&target, dword(&data, 4))?;
    let persist = dword(&data, 48);
    let count = dword(&data, 52);
    if !matches!(persist, 1..=3)
        || count > CRED_MAX_ATTRIBUTES
        || dword(&data, 0) & !0xf != 0
        || (flags != 0 && dword(&data, 32) != 0)
    {
        return Err(ERROR_INVALID_PARAMETER);
    }
    if persist != CRED_PERSIST_SESSION {
        return Err(ERROR_NOT_SUPPORTED);
    }
    let mut attributes = Vec::with_capacity(count as usize);
    let base = pointer(&data, 56);
    if count != 0 {
        io::check(base as usize, count as usize * 24, false)?
    }
    for i in 0..count as usize {
        let item = io::read::<24>(base.wrapping_add(i * 24))?;
        let keyword = io::name(pointer(&item, 0), false, 257)?;
        if keyword.is_empty() || dword(&item, 8) != 0 {
            return Err(ERROR_INVALID_PARAMETER);
        }
        attributes.push(StoredCredAttr {
            keyword,
            flags: 0,
            value: bytes(pointer(&item, 16), dword(&item, 12), 256)?,
        });
    }
    let mut entry = StoredCredential {
        flags: dword(&data, 0),
        cred_type: GENERIC,
        target_name: target,
        comment: optional(pointer(&data, 16), 257)?,
        last_written: FILETIME::from_u64(crate::types::now_filetime()),
        blob: bytes(pointer(&data, 40), dword(&data, 32), MAX_BLOB)?,
        persist,
        attributes,
        target_alias: optional(pointer(&data, 64), 257)?,
        user_name: optional(pointer(&data, 72), 514)?,
    };
    let mut store = session_cred_store().lock().unwrap();
    if flags != 0 {
        entry.blob = store.get(&key).ok_or(ERROR_NOT_FOUND)?.blob.clone();
    }
    store.insert(key, entry);
    Ok(())
}

impl Pack {
    fn record(&mut self, entry: &StoredCredential, wide: bool) -> Result<usize, u32> {
        let base = self.space(80, 8)?;
        self.store(base, entry.flags);
        self.store(base + 4, entry.cred_type);
        self.string(base + 8, Some(&entry.target_name), wide)?;
        self.string(base + 16, entry.comment.as_deref(), wide)?;
        self.store(base + 24, entry.last_written.dwLowDateTime);
        self.store(base + 28, entry.last_written.dwHighDateTime);
        if entry.cred_type == GENERIC {
            self.store(base + 32, entry.blob.len() as u32);
            self.put(base + 40, &entry.blob, 1)?;
            if !entry.attributes.is_empty() {
                let items = self.space(entry.attributes.len() * 24, 8)?;
                self.store(base + 52, entry.attributes.len() as u32);
                self.links.push((base + 56, items));
                for (i, item) in entry.attributes.iter().enumerate() {
                    let at = items + 24 * i;
                    self.string(at, Some(&item.keyword), wide)?;
                    self.store(at + 8, item.flags);
                    self.store(at + 12, item.value.len() as u32);
                    self.put(at + 16, &item.value, 1)?;
                }
            }
        }
        self.store(base + 48, entry.persist);
        self.string(base + 64, entry.target_alias.as_deref(), wide)?;
        self.string(base + 72, entry.user_name.as_deref(), wide)?;
        Ok(base)
    }
}
unsafe fn read_session(
    target: LPCSTR,
    kind: u32,
    flags: u32,
    out: *mut *mut c_void,
) -> Result<(), u32> {
    safer::data_access()?;
    io::output(out)?;
    if flags != 0 {
        return Err(ERROR_INVALID_FLAGS);
    }
    let key = generic_key(&io::name(target, false, MAX_TARGET)?, kind)?;
    let mut pack = Pack::default();
    {
        let store = session_cred_store().lock().unwrap();
        pack.record(store.get(&key).ok_or(ERROR_NOT_FOUND)?, false)?;
    }
    out.write_unaligned(pack.finish()?);
    Ok(())
}
unsafe fn delete_session(target: LPCSTR, kind: u32, flags: u32) -> Result<(), u32> {
    safer::data_access()?;
    if flags != 0 {
        return Err(ERROR_INVALID_FLAGS);
    }
    let key = generic_key(&io::name(target, false, MAX_TARGET)?, kind)?;
    session_cred_store()
        .lock()
        .unwrap()
        .remove(&key)
        .map(|_| ())
        .ok_or(ERROR_NOT_FOUND)
}
pub unsafe extern "win64" fn CredReadA(
    target: LPCSTR,
    kind: u32,
    flags: u32,
    out: *mut *mut c_void,
) -> BOOL {
    io::boolean(read_session(target, kind, flags, out))
}
pub unsafe extern "win64" fn CredWriteA(source: *const u8, flags: u32) -> BOOL {
    io::boolean(write_session(source, flags))
}
pub unsafe extern "win64" fn CredDeleteA(target: LPCSTR, kind: u32, flags: u32) -> BOOL {
    io::boolean(delete_session(target, kind, flags))
}
pub unsafe extern "win64" fn CredGetSessionTypes(count: u32, persist: *mut u32) -> BOOL {
    io::boolean((|| {
        safer::data_access()?;
        if count > 1007 {
            return Err(ERROR_INVALID_PARAMETER);
        }
        if count == 0 {
            return Ok(());
        }
        let mut values = vec![0; count as usize * 4];
        if count > GENERIC {
            values[4..8].copy_from_slice(&CRED_PERSIST_SESSION.to_le_bytes());
        }
        io::write(persist.cast(), &values)
    })())
}

unsafe fn select_records(
    wide: bool,
    count: *mut u32,
    out: *mut *mut c_void,
    matches: impl Fn(&str, u32) -> bool,
) -> Result<(), u32> {
    let mut pack = Pack::default();
    let length = {
        let store = session_cred_store().lock().unwrap();
        let mut keys: Vec<_> = store
            .keys()
            .filter(|(name, ty)| matches(name, *ty))
            .collect();
        if keys.is_empty() {
            return Err(ERROR_NOT_FOUND);
        }
        keys.sort_unstable();
        pack.space(keys.len() * 8, 8)?;
        for (i, key) in keys.iter().enumerate() {
            let offset = pack.record(&store[*key], wide)?;
            pack.links.push((i * 8, offset));
        }
        keys.len()
    };
    let result = pack.finish()?;
    count.write_unaligned(length as u32);
    out.write_unaligned(result);
    Ok(())
}
unsafe fn enumerate(
    filter: *const u8,
    wide: bool,
    flags: u32,
    count: *mut u32,
    out: *mut *mut c_void,
) -> Result<(), u32> {
    safer::data_access()?;
    outputs(count, out)?;
    if flags != 0 {
        return Err(ERROR_INVALID_FLAGS);
    }
    let pattern = if filter.is_null() {
        "*".into()
    } else {
        io::name(filter, wide, MAX_TARGET)?.to_ascii_lowercase()
    };
    if pattern.trim_end_matches('*').contains('*') || pattern.ends_with("**") {
        return Err(ERROR_INVALID_PARAMETER);
    }
    select_records(wide, count, out, |target, ty| {
        ty == GENERIC
            && match pattern.strip_suffix('*') {
                Some(prefix) => target.starts_with(prefix),
                None => target == pattern,
            }
    })
}

unsafe fn domain(
    info: *const u8,
    wide: bool,
    flags: u32,
    count: *mut u32,
    out: *mut *mut c_void,
) -> Result<(), u32> {
    safer::data_access()?;
    outputs(count, out)?;
    // Native domain queries clear both outputs even on a miss.
    count.write_unaligned(0);
    out.write_unaligned(null_mut());
    if flags != 0 {
        return Err(ERROR_INVALID_FLAGS);
    }
    let target = io::read::<72>(info)?;
    if dword(&target, 56) & !7 != 0 {
        return Err(ERROR_INVALID_FLAGS);
    }
    let mut names = Vec::new();
    for offset in [0, 8, 16] {
        let ptr = pointer(&target, offset);
        if !ptr.is_null() {
            let value = io::name(ptr, wide, MAX_TARGET)?;
            if !value.is_empty() {
                names.push(value.to_ascii_lowercase())
            }
        }
    }
    if names.is_empty() {
        return Err(ERROR_NOT_FOUND);
    }
    let n = dword(&target, 60) as usize;
    if n > 1007 {
        return Err(ERROR_INVALID_PARAMETER);
    }
    let filter = pointer(&target, 64);
    let mut types = Vec::new();
    for i in 0..n {
        types.push(u32::from_le_bytes(io::read::<4>(
            filter.wrapping_add(4 * i),
        )?));
    }
    // Local metadata for exact guest targets only. No domain, package,
    // wildcard, or network fallback is attempted.
    select_records(wide, count, out, |name, ty| {
        matches!(ty, DOMAIN_PASSWORD | DOMAIN_CERT)
            && (types.is_empty() || types.contains(&ty))
            && names.iter().any(|s| s == name)
    })
}

pub unsafe extern "win64" fn CredEnumerateA(
    filter: LPCSTR,
    flags: u32,
    count: *mut u32,
    out: *mut *mut c_void,
) -> BOOL {
    io::boolean(enumerate(filter.cast(), false, flags, count, out))
}
pub unsafe extern "win64" fn CredReadDomainCredentialsA(
    info: *const u8,
    flags: u32,
    count: *mut u32,
    out: *mut *mut c_void,
) -> BOOL {
    io::boolean(domain(info, false, flags, count, out))
}

pub unsafe extern "win64" fn CredEnumerateW(
    filter: LPCWSTR,
    flags: u32,
    count: *mut u32,
    out: *mut *mut c_void,
) -> BOOL {
    io::boolean(enumerate(filter.cast(), true, flags, count, out))
}
pub unsafe extern "win64" fn CredReadDomainCredentialsW(
    info: *const u8,
    flags: u32,
    count: *mut u32,
    out: *mut *mut c_void,
) -> BOOL {
    io::boolean(domain(info, true, flags, count, out))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::advapi32::CredFree;
    use crate::types::{FALSE, TRUE};
    #[test]
    fn identifier_wire_format_and_malformed_inputs() {
        unsafe {
            let mut cert = [0u8; 25];
            cert[1] = 24;
            cert[5..8].fill(1);
            let mut name = null_mut();
            assert_eq!(
                CredMarshalCredentialA(1, cert.as_ptr().add(1), &mut name),
                TRUE
            );
            assert_eq!(
                io::name(name, false, 64).unwrap(),
                "@@BBEQAAAAAAAAAAAAAAAAAAAAAAAA"
            );
            assert_eq!(CredIsMarshaledCredentialA(name), TRUE);
            let mut kind = 94;
            let mut info = null_mut();
            assert_eq!(CredUnmarshalCredentialA(name, &mut kind, &mut info), TRUE);
            assert_eq!(kind, 1);
            assert_eq!(&io::read::<24>(info.cast()).unwrap(), &cert[1..]);
            CredFree(info);
            CredFree(name.cast());
            let user = crate::strings::to_wide_z("test");
            let ptr = user.as_ptr();
            let mut label = null_mut();
            assert_eq!(
                CredMarshalCredentialW(2, (&ptr as *const *const u16).cast(), &mut label),
                TRUE
            );
            assert_eq!(
                io::name(label.cast(), true, 64).unwrap(),
                "@@CIAAAAA0BQZAMHA0BA"
            );
            assert_eq!(CredUnmarshalCredentialW(label, &mut kind, &mut info), TRUE);
            assert_eq!(kind, 2);
            assert_eq!(
                io::name(info.cast::<*const u8>().read_unaligned(), true, 10).unwrap(),
                "test"
            );
            CredFree(info);
            CredFree(label.cast());
            info = 7usize as *mut c_void;
            assert_eq!(
                CredUnmarshalCredentialA(c"@@CBAAAAA0BA".as_ptr().cast(), &mut kind, &mut info),
                FALSE
            );
            assert_eq!((kind, info as usize), (2, 7));
            assert_eq!(CredIsMarshaledCredentialA(c"@@B?".as_ptr().cast()), FALSE);
        }
    }

    #[test]
    fn session_record_lifetime_and_unaligned_arrays() {
        unsafe {
            let target = c"Local-Record-Unit-Test".as_ptr().cast::<u8>();
            let mut raw = [0u8; 81];
            let data = &mut raw[1..];
            data[4] = 1;
            data[8..16].copy_from_slice(&(target as usize).to_le_bytes());
            data[48] = 1;
            assert_eq!(CredWriteA(data.as_ptr(), 0), TRUE);
            let mut out = null_mut();
            assert_eq!(CredReadA(target, 1, 0, &mut out), TRUE);
            let record = io::read::<80>(out.cast()).unwrap();
            assert_eq!(
                io::name(pointer(&record, 8), false, 64).unwrap(),
                "Local-Record-Unit-Test"
            );
            CredFree(out);
            let mut count = 0;
            let prefix = crate::strings::to_wide_z("local-record-unit-*");
            assert_eq!(
                CredEnumerateW(prefix.as_ptr(), 0, &mut count, &mut out),
                TRUE
            );
            assert_eq!(count, 1);
            let record = io::read::<80>(out.cast::<*mut u8>().read_unaligned()).unwrap();
            assert_eq!(
                io::name(pointer(&record, 8), true, 64).unwrap(),
                "Local-Record-Unit-Test"
            );
            CredFree(out);
            assert_eq!(CredDeleteA(target, 1, 0), TRUE);
            out = 7usize as *mut c_void;
            assert_eq!(CredReadA(target, 1, 0, &mut out), FALSE);
            assert_eq!(out as usize, 7);
        }
    }
}
