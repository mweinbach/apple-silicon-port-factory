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
use std::collections::VecDeque;
use std::ffi::c_void;
use std::ptr::null_mut;
use std::sync::{LazyLock, Mutex};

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
unsafe fn optional(ptr: *const u8, wide: bool, limit: usize) -> Result<Option<String>, u32> {
    if ptr.is_null() {
        Ok(None)
    } else {
        io::name(ptr, wide, limit).map(Some)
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

unsafe fn write_session(
    source: *const u8,
    flags: u32,
    domain_info: Option<*const u8>,
    wide: bool,
) -> Result<(), u32> {
    safer::data_access()?;
    if flags & !CRED_PRESERVE_CREDENTIAL_BLOB != 0 {
        return Err(ERROR_INVALID_FLAGS);
    }
    let data = io::read::<80>(source)?;
    let kind = dword(&data, 4);
    let target = io::name(pointer(&data, 8), wide, MAX_TARGET)?;
    let key = if let Some(info) = domain_info {
        let info = TargetInfo::read(info, wide)?;
        // wincred.h: TargetName alone is not a server or domain name.
        // Accept exact DNS and NetBIOS server names, never wildcard scope.
        if !matches!(kind, DOMAIN_PASSWORD | DOMAIN_CERT)
            || target.is_empty()
            || target.encode_utf16().count() > 337
            || target.contains('*')
            || !info.names[1..=2]
                .iter()
                .flatten()
                .any(|s| s.eq_ignore_ascii_case(&target))
            || (!info.types.is_empty() && !info.types.contains(&kind))
        {
            return Err(ERROR_INVALID_PARAMETER);
        }
        if kind == DOMAIN_CERT || dword(&data, 0) != 0 {
            return Err(ERROR_NOT_SUPPORTED);
        }
        (target.to_ascii_lowercase(), kind)
    } else {
        generic_key(&target, kind)?
    };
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
        let keyword = io::name(pointer(&item, 0), wide, 257)?;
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
        cred_type: kind,
        target_name: target,
        comment: optional(pointer(&data, 16), wide, 257)?,
        last_written: FILETIME::from_u64(crate::types::now_filetime()),
        blob: bytes(pointer(&data, 40), dword(&data, 32), MAX_BLOB)?,
        persist,
        attributes,
        target_alias: optional(pointer(&data, 64), wide, 257)?,
        user_name: optional(pointer(&data, 72), wide, 514)?,
    };
    if kind == DOMAIN_PASSWORD {
        const ERROR_BAD_USERNAME: u32 = 2202;
        let user = entry.user_name.as_deref().ok_or(ERROR_BAD_USERNAME)?;
        if user.is_empty()
            || user.contains(['/', ':', '*', '?', '"', '<', '>', '|'])
            || user.split(['\\', '@']).any(str::is_empty)
            || user.matches(['\\', '@']).count() > 1
        {
            return Err(ERROR_BAD_USERNAME);
        }
        // Domain-password blobs are UTF-16 bytes even in CREDENTIALA.
        if entry.blob.len() % 2 != 0 {
            return Err(ERROR_INVALID_PARAMETER);
        }
    }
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
    target: *const u8,
    kind: u32,
    flags: u32,
    out: *mut *mut c_void,
    wide: bool,
) -> Result<(), u32> {
    safer::data_access()?;
    io::output(out)?;
    if flags != 0 {
        return Err(ERROR_INVALID_FLAGS);
    }
    let key = generic_key(&io::name(target, wide, MAX_TARGET)?, kind)?;
    let mut pack = Pack::default();
    {
        let store = session_cred_store().lock().unwrap();
        pack.record(store.get(&key).ok_or(ERROR_NOT_FOUND)?, wide)?;
    }
    out.write_unaligned(pack.finish()?);
    Ok(())
}
unsafe fn delete_session(target: LPCSTR, kind: u32, flags: u32) -> Result<(), u32> {
    safer::data_access()?;
    if flags != 0 {
        return Err(ERROR_INVALID_FLAGS);
    }
    let name = io::name(target, false, MAX_TARGET)?;
    let key = if kind == DOMAIN_PASSWORD && !name.is_empty() {
        (name.to_ascii_lowercase(), kind)
    } else {
        generic_key(&name, kind)?
    };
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
    io::boolean(read_session(target, kind, flags, out, false))
}

// Wincred.h: CredFindBestCredential supports generic records only. An exact
// session match wins; never guess a broader match for an unrelated target.
pub unsafe extern "win64" fn CredFindBestCredentialA(
    target: LPCSTR,
    kind: u32,
    flags: u32,
    out: *mut *mut c_void,
) -> BOOL {
    io::boolean(read_session(target, kind, flags, out, false))
}
pub unsafe extern "win64" fn CredFindBestCredentialW(
    target: LPCWSTR,
    kind: u32,
    flags: u32,
    out: *mut *mut c_void,
) -> BOOL {
    io::boolean(read_session(target.cast(), kind, flags, out, true))
}
pub unsafe extern "win64" fn CredWriteA(source: *const u8, flags: u32) -> BOOL {
    io::boolean(write_session(source, flags, None, false))
}
pub unsafe extern "win64" fn CredWriteDomainCredentialsA(
    info: *const u8,
    source: *const u8,
    flags: u32,
) -> BOOL {
    io::boolean(write_session(source, flags, Some(info), false))
}
pub unsafe extern "win64" fn CredWriteDomainCredentialsW(
    info: *const u8,
    source: *const u8,
    flags: u32,
) -> BOOL {
    io::boolean(write_session(source, flags, Some(info), true))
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
        for kind in [GENERIC, DOMAIN_PASSWORD] {
            if count > kind {
                let start = kind as usize * 4;
                values[start..start + 4].copy_from_slice(&CRED_PERSIST_SESSION.to_le_bytes());
            }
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

// wincred.h CREDENTIAL_TARGET_INFORMATION. Cache guest-supplied target
// metadata only, independently of whether a matching credential exists.
#[derive(Clone)]
struct TargetInfo {
    names: [Option<String>; 7],
    flags: u32,
    types: Vec<u32>,
}
static TARGETS: LazyLock<Mutex<VecDeque<TargetInfo>>> = LazyLock::new(Mutex::default);

impl TargetInfo {
    unsafe fn read(info: *const u8, wide: bool) -> Result<Self, u32> {
        let raw = io::read::<72>(info)?;
        let flags = dword(&raw, 56);
        if flags & !0x3f != 0 {
            return Err(ERROR_INVALID_FLAGS);
        }
        let mut names: [Option<String>; 7] = Default::default();
        for (i, item) in names.iter_mut().enumerate() {
            let ptr = pointer(&raw, i * 8);
            if !ptr.is_null() {
                *item = Some(io::name(ptr, wide, 1024)?);
            }
        }
        let count = dword(&raw, 60) as usize;
        if count > 1007 {
            return Err(ERROR_INVALID_PARAMETER);
        }
        let filter = pointer(&raw, 64);
        let mut types = Vec::with_capacity(count);
        for i in 0..count {
            types.push(u32::from_le_bytes(io::read::<4>(
                filter.wrapping_add(4 * i),
            )?));
        }
        Ok(Self {
            names,
            flags,
            types,
        })
    }

    fn matches(&self, name: &str, resolve: bool) -> bool {
        let end = if resolve { 3 } else { 1 };
        self.names[..end]
            .iter()
            .flatten()
            .any(|s| !s.is_empty() && s.eq_ignore_ascii_case(name))
    }

    fn cache(&self) -> Result<(), u32> {
        let key = self.names[0]
            .as_deref()
            .filter(|s| !s.is_empty())
            .ok_or(ERROR_INVALID_PARAMETER)?;
        let mut entries = TARGETS.lock().unwrap();
        entries.retain(|item| !item.matches(key, false));
        entries.push_front(self.clone());
        entries.truncate(128);
        Ok(())
    }

    unsafe fn publish(&self, wide: bool, out: *mut *mut c_void) -> Result<(), u32> {
        let mut pack = Pack::default();
        pack.space(72, 8)?;
        for (i, name) in self.names.iter().enumerate() {
            pack.string(i * 8, name.as_deref(), wide)?;
        }
        pack.store(56, self.flags);
        pack.store(60, self.types.len() as u32);
        let bytes: Vec<_> = self.types.iter().flat_map(|v| v.to_le_bytes()).collect();
        pack.put(64, &bytes, 4)?;
        out.write_unaligned(pack.finish()?);
        Ok(())
    }
}

unsafe fn cached_target(
    target: *const u8,
    flags: u32,
    out: *mut *mut c_void,
    wide: bool,
) -> Result<(), u32> {
    safer::data_access()?;
    io::output(out)?;
    if flags & !1 != 0 {
        return Err(ERROR_INVALID_FLAGS);
    }
    let key = io::name(target, wide, 1024)?;
    if key.is_empty() {
        return Err(ERROR_INVALID_PARAMETER);
    }
    let info = {
        let entries = TARGETS.lock().unwrap();
        entries
            .iter()
            .find(|item| item.matches(&key, false))
            .or_else(|| {
                entries
                    .iter()
                    .find(|item| flags == 1 && item.matches(&key, true))
            })
            .cloned()
            .ok_or(ERROR_NOT_FOUND)?
    };
    info.publish(wide, out)
}

pub unsafe extern "win64" fn CredGetTargetInfoA(
    target: LPCSTR,
    flags: u32,
    out: *mut *mut c_void,
) -> BOOL {
    io::boolean(cached_target(target, flags, out, false))
}
pub unsafe extern "win64" fn CredGetTargetInfoW(
    target: LPCWSTR,
    flags: u32,
    out: *mut *mut c_void,
) -> BOOL {
    io::boolean(cached_target(target.cast(), flags, out, true))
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
    if flags & !1 != 0 {
        return Err(ERROR_INVALID_FLAGS);
    }
    let target = TargetInfo::read(info, wide)?;
    if flags == 1 {
        // CRED_CACHE_TARGET_INFORMATION
        target.cache()?;
    }
    // Local metadata for exact guest targets only. No domain, package,
    // wildcard, or network fallback is attempted.
    select_records(wide, count, out, |name, ty| {
        matches!(ty, DOMAIN_PASSWORD | DOMAIN_CERT)
            && (target.types.is_empty() || target.types.contains(&ty))
            && target.matches(name, true)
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
    fn domain_password_preserve_updates_metadata_only() {
        let target = c"session.example.invalid".as_ptr();
        let mut data = [0u8; 81];
        let mut info = [0u8; 73];
        let key = ("session.example.invalid".to_owned(), DOMAIN_PASSWORD);
        let blob = [0x41u8, 0, 0x42, 0];
        let rec = &mut data[1..];
        rec[4..8].copy_from_slice(&DOMAIN_PASSWORD.to_le_bytes());
        rec[8..16].copy_from_slice(&(target as usize).to_le_bytes());
        rec[32..36].copy_from_slice(&4u32.to_le_bytes());
        rec[40..48].copy_from_slice(&(blob.as_ptr() as usize).to_le_bytes());
        rec[48..52].copy_from_slice(&CRED_PERSIST_SESSION.to_le_bytes());
        rec[72..80].copy_from_slice(&(c"local\\demo".as_ptr() as usize).to_le_bytes());
        unsafe {
            let p = info.as_ptr().add(1);
            assert_eq!(CredWriteDomainCredentialsA(p, rec.as_ptr(), 0), FALSE);
            info[17..25].copy_from_slice(&(target as usize).to_le_bytes());
            let p = info.as_ptr().add(1);
            assert_eq!(CredWriteDomainCredentialsA(p, rec.as_ptr(), 0), TRUE);
            rec[32..36].fill(0);
            rec[16..24].copy_from_slice(&(c"new".as_ptr() as usize).to_le_bytes());
            assert_eq!(
                CredWriteDomainCredentialsA(p, rec.as_ptr(), CRED_PRESERVE_CREDENTIAL_BLOB),
                TRUE
            );
            let entry = session_cred_store().lock().unwrap().remove(&key).unwrap();
            assert_eq!(entry.blob, blob);
            assert_eq!(entry.comment.as_deref(), Some("new"));
            assert_eq!(
                CredWriteDomainCredentialsA(p, rec.as_ptr(), CRED_PRESERVE_CREDENTIAL_BLOB),
                FALSE
            );
            assert_eq!(crate::teb::last_error(), ERROR_NOT_FOUND);
        }
    }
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
    fn target_cache_owns_names_and_type_array_across_encodings() {
        unsafe {
            let mut data = [0u8; 73];
            let mut name = *b"Cached-Test-Server\0";
            let mut kind = 2u32;
            data[1..9].copy_from_slice(&(name.as_ptr() as usize).to_le_bytes());
            data[61] = 1;
            data[65..].copy_from_slice(&(&kind as *const u32 as usize).to_le_bytes());
            let mut count = 99;
            let mut out = null_mut();
            assert_eq!(
                CredReadDomainCredentialsA(data.as_ptr().add(1), 1, &mut count, &mut out),
                FALSE
            );
            assert_eq!(crate::teb::last_error(), ERROR_NOT_FOUND);
            assert!(out.is_null() && count == 0);
            name.fill(0);
            std::ptr::write_volatile(&mut kind, 3);
            let target = crate::strings::to_wide_z("cached-test-server");
            assert_eq!(CredGetTargetInfoW(target.as_ptr(), 0, &mut out), TRUE);
            let raw = io::read::<72>(out.cast()).unwrap();
            assert_eq!(
                io::name(pointer(&raw, 0), true, 64).unwrap(),
                "Cached-Test-Server"
            );
            assert_eq!(pointer(&raw, 64).cast::<u32>().read_unaligned(), 2);
            CredFree(out);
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
            let wide = crate::strings::to_wide_z("LOCAL-RECORD-UNIT-TEST");
            assert_eq!(CredFindBestCredentialW(wide.as_ptr(), 1, 0, &mut out), TRUE);
            CredFree(out);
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
