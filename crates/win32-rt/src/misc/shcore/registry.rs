//! Shell registry helpers and registry-backed IStream objects.
//!
//! Adapted from Wine 12.0-rc2, dlls/shcore/main.c and dlls/shcore/shcore.spec.
//! Copyright 2002 Jon Griffiths
//! Copyright 2016 Sebastian Lackner
//! SPDX-License-Identifier: LGPL-2.1-or-later

use crate::advapi32 as reg;
use crate::com::{self, ComObj, Guid};
use crate::misc::{coml2::STATSTG, shlwapi};
use crate::strings;
use crate::types::{
    err::*, E_NOTIMPL, E_POINTER, HANDLE, HRESULT, LPCSTR, LPCVOID, LPCWSTR, LPSTR, LPVOID, LPWSTR,
    S_FALSE, S_OK,
};
use std::ptr::{null, null_mut};
use std::sync::{Mutex, OnceLock};

const ERROR_KEY_HAS_CHILDREN: u32 = 1020;
const REG_SZ: u32 = 1;
const REG_EXPAND_SZ: u32 = 2;
const REG_BINARY: u32 = 3;
const KEY_QUERY_VALUE: u32 = 1;
const KEY_READ: u32 = 0x20019;
const KEY_WRITE: u32 = 0x20006;
const MAXIMUM_ALLOWED: u32 = 0x0200_0000;
const MAX_PATH: u32 = 260;

struct OpenKey(HANDLE);

impl Drop for OpenKey {
    fn drop(&mut self) {
        unsafe {
            reg::RegCloseKey(self.0);
        }
    }
}

impl OpenKey {
    unsafe fn open(key: HANDLE, sub: LPCWSTR, access: u32) -> Result<Self, u32> {
        let mut handle = null_mut();
        match reg::RegOpenKeyExW(key, sub, 0, access, &mut handle) {
            ERROR_SUCCESS => Ok(Self(handle)),
            error => Err(error),
        }
    }
}

unsafe fn with_wide<T>(s: LPCSTR, f: impl FnOnce(LPCWSTR) -> T) -> T {
    match strings::from_ansi_opt(s) {
        Some(text) => f(strings::to_wide_z(&text).as_ptr()),
        None => f(null()),
    }
}

pub unsafe extern "win64" fn SHRegDuplicateHKey(key: HANDLE) -> HANDLE {
    let mut handle = null_mut();
    reg::RegOpenKeyExW(key, null(), 0, MAXIMUM_ALLOWED, &mut handle);
    handle
}

pub unsafe extern "win64" fn SHDeleteEmptyKeyW(key: HANDLE, sub: LPCWSTR) -> u32 {
    let child = match OpenKey::open(key, sub, KEY_READ) {
        Ok(child) => child,
        Err(error) => return error,
    };
    // "Empty" here means no child keys. Named and default values may exist.
    let mut count = 0;
    let status = SHQueryInfoKeyW(child.0, &mut count, null_mut(), null_mut(), null_mut());
    drop(child);
    if status != 0 {
        return status as u32;
    }
    if count != 0 {
        return ERROR_KEY_HAS_CHILDREN;
    }
    reg::RegDeleteKeyW(key, sub)
}

pub unsafe extern "win64" fn SHDeleteEmptyKeyA(key: HANDLE, sub: LPCSTR) -> u32 {
    with_wide(sub, |s| SHDeleteEmptyKeyW(key, s))
}

pub unsafe extern "win64" fn SHDeleteKeyW(key: HANDLE, sub: LPCWSTR) -> u32 {
    reg::RegDeleteTreeW(key, sub)
}

pub unsafe extern "win64" fn SHDeleteKeyA(key: HANDLE, sub: LPCSTR) -> u32 {
    reg::RegDeleteTreeA(key, sub)
}

pub unsafe extern "win64" fn SHDeleteValueW(key: HANDLE, sub: LPCWSTR, name: LPCWSTR) -> u32 {
    reg::RegDeleteKeyValueW(key, sub, name)
}

pub unsafe extern "win64" fn SHDeleteValueA(key: HANDLE, sub: LPCSTR, name: LPCSTR) -> u32 {
    reg::RegDeleteKeyValueA(key, sub, name)
}

pub unsafe extern "win64" fn SHCopyKeyW(
    src: HANDLE,
    sub: LPCWSTR,
    dst: HANDLE,
    _reserved: u32,
) -> u32 {
    if src.is_null() || dst.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    reg::RegCopyTreeW(src, sub, dst)
}

pub unsafe extern "win64" fn SHCopyKeyA(
    src: HANDLE,
    sub: LPCSTR,
    dst: HANDLE,
    _reserved: u32,
) -> u32 {
    if src.is_null() || dst.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    reg::RegCopyTreeA(src, sub, dst)
}

pub unsafe extern "win64" fn SHEnumKeyExW(
    key: HANDLE,
    index: u32,
    name: LPWSTR,
    chars: *mut u32,
) -> i32 {
    reg::RegEnumKeyExW(
        key,
        index,
        name,
        chars,
        null_mut(),
        null_mut(),
        null_mut(),
        null_mut(),
    ) as i32
}

pub unsafe extern "win64" fn SHEnumKeyExA(
    key: HANDLE,
    index: u32,
    name: LPSTR,
    chars: *mut u32,
) -> i32 {
    reg::RegEnumKeyExA(
        key,
        index,
        name,
        chars,
        null_mut(),
        null_mut(),
        null_mut(),
        null_mut(),
    ) as i32
}

pub unsafe extern "win64" fn SHEnumValueW(
    key: HANDLE,
    index: u32,
    name: LPWSTR,
    chars: *mut u32,
    ty: *mut u32,
    data: LPVOID,
    bytes: *mut u32,
) -> i32 {
    reg::RegEnumValueW(key, index, name, chars, null_mut(), ty, data.cast(), bytes) as i32
}

pub unsafe extern "win64" fn SHEnumValueA(
    key: HANDLE,
    index: u32,
    name: LPSTR,
    chars: *mut u32,
    ty: *mut u32,
    data: LPVOID,
    bytes: *mut u32,
) -> i32 {
    reg::RegEnumValueA(key, index, name, chars, null_mut(), ty, data.cast(), bytes) as i32
}

pub unsafe extern "win64" fn SHQueryInfoKeyW(
    key: HANDLE,
    subkeys: *mut u32,
    max_subkey: *mut u32,
    values: *mut u32,
    max_value_name: *mut u32,
) -> i32 {
    reg::RegQueryInfoKeyW(
        key,
        null_mut(),
        null_mut(),
        null_mut(),
        subkeys,
        max_subkey,
        null_mut(),
        values,
        max_value_name,
        null_mut(),
        null_mut(),
        null_mut(),
    ) as i32
}

pub unsafe extern "win64" fn SHQueryInfoKeyA(
    key: HANDLE,
    subkeys: *mut u32,
    max_subkey: *mut u32,
    values: *mut u32,
    max_value_name: *mut u32,
) -> i32 {
    reg::RegQueryInfoKeyA(
        key,
        null_mut(),
        null_mut(),
        null_mut(),
        subkeys,
        max_subkey,
        null_mut(),
        values,
        max_value_name,
        null_mut(),
        null_mut(),
        null_mut(),
    ) as i32
}

// SHQueryValueEx reports the larger of the stored and expanded byte counts.
// Probe before writing so a caller whose buffer cannot hold the original
// string sees ERROR_MORE_DATA and an untouched buffer even when it shrinks.
unsafe fn query_value(
    ty: *mut u32,
    data: LPVOID,
    bytes: *mut u32,
    unit: u32,
    raw: impl Fn(*mut u32, *mut u8, *mut u32) -> u32,
    expand: impl FnOnce(LPVOID, *mut u32) -> u32,
) -> u32 {
    let mut kind = 0;
    let mut needed = 0;
    let mut status = raw(&mut kind, null_mut(), &mut needed);
    if status != ERROR_SUCCESS {
        return status;
    }
    let cap = if bytes.is_null() || data.is_null() {
        0
    } else {
        bytes.read_unaligned()
    };
    let short = !data.is_null() && cap < needed;
    if kind == REG_EXPAND_SZ {
        kind = REG_SZ;
        if !bytes.is_null() {
            // Advapi32 expands against the guest environment and handles
            // unterminated strings without reading past the stored value.
            let mut expanded = cap;
            status = expand(if short { null_mut() } else { data }, &mut expanded);
            if status != ERROR_SUCCESS && status != ERROR_MORE_DATA {
                return status;
            }
            if status == ERROR_MORE_DATA && !short && !data.is_null() && cap >= unit {
                std::ptr::write_bytes(data.cast::<u8>(), 0, unit as usize);
            }
            needed = needed.max(expanded);
        }
    } else if !data.is_null() && !short {
        needed = cap;
        status = raw(&mut kind, data.cast(), &mut needed);
        if status != ERROR_SUCCESS && status != ERROR_MORE_DATA {
            return status;
        }
    }
    if !ty.is_null() {
        ty.write_unaligned(kind);
    }
    if !bytes.is_null() {
        bytes.write_unaligned(needed);
    }
    if short {
        ERROR_MORE_DATA
    } else {
        status
    }
}

pub unsafe extern "win64" fn SHQueryValueExW(
    key: HANDLE,
    name: LPCWSTR,
    reserved: *mut u32,
    ty: *mut u32,
    data: LPVOID,
    bytes: *mut u32,
) -> u32 {
    query_value(
        ty,
        data,
        bytes,
        2,
        |t, p, n| reg::RegQueryValueExW(key, name, reserved, t, p, n),
        |p, n| reg::RegGetValueW(key, null(), name, 0, null_mut(), p, n),
    )
}

pub unsafe extern "win64" fn SHQueryValueExA(
    key: HANDLE,
    name: LPCSTR,
    reserved: *mut u32,
    ty: *mut u32,
    data: LPVOID,
    bytes: *mut u32,
) -> u32 {
    query_value(
        ty,
        data,
        bytes,
        1,
        |t, p, n| reg::RegQueryValueExA(key, name, reserved, t, p, n),
        |p, n| reg::RegGetValueA(key, null(), name, 0, null_mut(), p, n),
    )
}

unsafe fn with_query_key(key: HANDLE, sub: LPCWSTR, query: impl FnOnce(HANDLE) -> u32) -> u32 {
    if sub.is_null() || sub.read_unaligned() == 0 {
        return query(key);
    }
    match OpenKey::open(key, sub, KEY_QUERY_VALUE) {
        Ok(child) => query(child.0),
        Err(error) => error,
    }
}

pub unsafe extern "win64" fn SHGetValueW(
    key: HANDLE,
    sub: LPCWSTR,
    name: LPCWSTR,
    ty: *mut u32,
    data: LPVOID,
    bytes: *mut u32,
) -> u32 {
    with_query_key(key, sub, |h| {
        SHQueryValueExW(h, name, null_mut(), ty, data, bytes)
    })
}

pub unsafe extern "win64" fn SHGetValueA(
    key: HANDLE,
    sub: LPCSTR,
    name: LPCSTR,
    ty: *mut u32,
    data: LPVOID,
    bytes: *mut u32,
) -> u32 {
    with_wide(sub, |s| {
        with_query_key(key, s, |h| {
            SHQueryValueExA(h, name, null_mut(), ty, data, bytes)
        })
    })
}

pub unsafe extern "win64" fn SHSetValueW(
    key: HANDLE,
    sub: LPCWSTR,
    name: LPCWSTR,
    ty: u32,
    data: LPCVOID,
    bytes: u32,
) -> u32 {
    reg::RegSetKeyValueW(key, sub, name, ty, data, bytes)
}

pub unsafe extern "win64" fn SHSetValueA(
    key: HANDLE,
    sub: LPCSTR,
    name: LPCSTR,
    ty: u32,
    data: LPCVOID,
    bytes: u32,
) -> u32 {
    reg::RegSetKeyValueA(key, sub, name, ty, data, bytes)
}

// SHCore exports these as direct advapi32.RegGetValue forwarders.
pub unsafe extern "win64" fn SHRegGetValueW(
    key: HANDLE,
    sub: LPCWSTR,
    name: LPCWSTR,
    flags: i32,
    ty: *mut u32,
    data: LPVOID,
    bytes: *mut u32,
) -> i32 {
    reg::RegGetValueW(key, sub, name, flags as u32, ty, data, bytes) as i32
}

pub unsafe extern "win64" fn SHRegGetValueA(
    key: HANDLE,
    sub: LPCSTR,
    name: LPCSTR,
    flags: i32,
    ty: *mut u32,
    data: LPVOID,
    bytes: *mut u32,
) -> i32 {
    reg::RegGetValueA(key, sub, name, flags as u32, ty, data, bytes) as i32
}

pub unsafe extern "win64" fn SHRegGetIntW(key: HANDLE, name: LPCWSTR, default: i32) -> i32 {
    let mut text = [0u16; 32];
    let mut len = std::mem::size_of_val(&text) as u32;
    if SHQueryValueExW(
        key,
        name,
        null_mut(),
        null_mut(),
        text.as_mut_ptr().cast(),
        &mut len,
    ) != 0
        || !(0x30..=0x39).contains(&text[0])
    {
        return default;
    }
    // Wine checks the first character before wcstol, excluding signs and
    // whitespace. The Windows LONG result saturates at INT_MAX.
    text.iter()
        .copied()
        .take_while(|ch| (0x30..=0x39).contains(ch))
        .fold(0i32, |n, digit| {
            n.saturating_mul(10).saturating_add(i32::from(digit - 0x30))
        })
}

pub unsafe extern "win64" fn SHRegGetPathW(
    key: HANDLE,
    sub: LPCWSTR,
    name: LPCWSTR,
    path: LPWSTR,
    _flags: u32,
) -> u32 {
    let mut bytes = MAX_PATH * 2;
    SHGetValueW(key, sub, name, null_mut(), path.cast(), &mut bytes)
}

pub unsafe extern "win64" fn SHRegGetPathA(
    key: HANDLE,
    sub: LPCSTR,
    name: LPCSTR,
    path: LPSTR,
    _flags: u32,
) -> u32 {
    let mut bytes = MAX_PATH;
    SHGetValueA(key, sub, name, null_mut(), path.cast(), &mut bytes)
}

// Complete the PathUnExpandEnvStrings step left as a FIXME in Wine. Store
// whole NUL-terminated strings, with all registry lengths measured in bytes.
pub unsafe extern "win64" fn SHRegSetPathW(
    key: HANDLE,
    sub: LPCWSTR,
    name: LPCWSTR,
    path: LPCWSTR,
    _flags: u32,
) -> u32 {
    if path.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    let mut compact = [0u16; MAX_PATH as usize];
    let (ty, text) = if shlwapi::PathUnExpandEnvStringsW(path, compact.as_mut_ptr(), MAX_PATH) != 0
    {
        (REG_EXPAND_SZ, compact.as_ptr())
    } else {
        (REG_SZ, path)
    };
    let Some(bytes) = strings::wcslen(text)
        .checked_add(1)
        .and_then(|n| n.checked_mul(2))
        .and_then(|n| u32::try_from(n).ok())
    else {
        return ERROR_INVALID_PARAMETER;
    };
    SHSetValueW(key, sub, name, ty, text.cast(), bytes)
}

pub unsafe extern "win64" fn SHRegSetPathA(
    key: HANDLE,
    sub: LPCSTR,
    name: LPCSTR,
    path: LPCSTR,
    flags: u32,
) -> u32 {
    with_wide(sub, |s| {
        with_wide(name, |v| {
            with_wide(path, |p| SHRegSetPathW(key, s, v, p, flags))
        })
    })
}

// SHOpenRegStream2 holds a separate key reference. Writes become visible
// when the final COM reference is released, not on IStream::Commit.
const STGM_READ: u32 = 0;
const STGM_WRITE: u32 = 1;
const STGM_READWRITE: u32 = 2;
const STG_E_INVALIDFUNCTION: HRESULT = 0x8003_0001u32 as i32;
const STG_E_ACCESSDENIED: HRESULT = 0x8003_0005u32 as i32;
const STG_E_INSUFFICIENTMEMORY: HRESULT = 0x8003_0008u32 as i32;
const STG_E_INVALIDPOINTER: HRESULT = 0x8003_0009u32 as i32;
const STG_E_INVALIDPARAMETER: HRESULT = 0x8003_0057u32 as i32;

// This in-memory registry stream supports values up to 1 MiB, the
// standard-hive value limit. A sparse seek must not force a multi-GiB
// zero-fill followed by a second full copy into the guest registry.
// This is a stream limit, not a restriction on direct registry calls.
const MAX_REGISTRY_STREAM_BYTES: u32 = 1024 * 1024;

#[derive(Default)]
struct Cursor {
    bytes: Vec<u8>,
    position: u32,
    dirty: bool,
}

impl Cursor {
    fn resize(&mut self, size: u32) -> Result<(), HRESULT> {
        if size > MAX_REGISTRY_STREAM_BYTES {
            return Err(STG_E_INSUFFICIENTMEMORY);
        }
        let size = size as usize;
        if size > self.bytes.len() {
            self.bytes
                .try_reserve_exact(size - self.bytes.len())
                .map_err(|_| STG_E_INSUFFICIENTMEMORY)?;
        }
        self.bytes.resize(size, 0);
        Ok(())
    }
}

struct RegistryStream {
    key: Option<OpenKey>,
    value: Vec<u16>,
    mode: u32,
    cursor: Mutex<Cursor>,
}

type Stream = *mut ComObj<RegistryStream>;

impl Drop for RegistryStream {
    fn drop(&mut self) {
        let Some(key) = &self.key else { return };
        let cursor = self.cursor.get_mut().unwrap_or_else(|e| e.into_inner());
        // Our process-local registry does not enforce KEY_READ on writes.
        // Never rewrite a read-only value, or a clean read/write snapshot.
        if self.mode == STGM_READ || !cursor.dirty {
            return;
        }
        let result = unsafe {
            if cursor.bytes.is_empty() {
                reg::RegDeleteValueW(key.0, self.value.as_ptr())
            } else {
                reg::RegSetValueExW(
                    key.0,
                    self.value.as_ptr(),
                    0,
                    REG_BINARY,
                    cursor.bytes.as_ptr(),
                    cursor.bytes.len() as u32,
                )
            }
        };
        if result != ERROR_SUCCESS && !(cursor.bytes.is_empty() && result == ERROR_FILE_NOT_FOUND) {
            log::warn!("SHOpenRegStream final write failed with {result}");
        }
    }
}

unsafe extern "win64" fn stream_query(this: Stream, iid: *const Guid, out: *mut LPVOID) -> HRESULT {
    let hr = com::qi_helper(
        this,
        iid,
        out,
        &[com::IID_IStream, com::IID_ISequentialStream],
    );
    if hr == S_OK && ComObj::inner(this).key.is_none() {
        // qi_helper acquired a real reference. The legacy failure object is
        // immortal and uses fixed AddRef/Release results, so balance it here.
        ComObj::release(this);
    }
    hr
}

unsafe extern "win64" fn stream_add_ref(this: Stream) -> u32 {
    if ComObj::inner(this).key.is_none() {
        2
    } else {
        ComObj::add_ref(this)
    }
}

unsafe extern "win64" fn stream_release(this: Stream) -> u32 {
    if ComObj::inner(this).key.is_none() {
        1
    } else {
        ComObj::release(this)
    }
}

unsafe extern "win64" fn stream_read(
    this: Stream,
    out: LPVOID,
    count: u32,
    read: *mut u32,
) -> HRESULT {
    if !read.is_null() {
        read.write_unaligned(0);
    }
    let stream = ComObj::inner(this);
    if stream.key.is_none() {
        return E_NOTIMPL;
    }
    let mut cursor = stream.cursor.lock().unwrap_or_else(|e| e.into_inner());
    let start = cursor.position as usize;
    if start >= cursor.bytes.len() {
        return S_FALSE;
    }
    let n = (count as usize).min(cursor.bytes.len() - start);
    if n > 0 {
        if out.is_null() {
            return STG_E_INVALIDPOINTER;
        }
        std::ptr::copy_nonoverlapping(cursor.bytes.as_ptr().add(start), out.cast(), n);
        cursor.position += n as u32;
    }
    if !read.is_null() {
        read.write_unaligned(n as u32);
    }
    // Shell memory streams return S_OK on a short, nonempty read.
    S_OK
}

unsafe extern "win64" fn stream_write(
    this: Stream,
    data: LPCVOID,
    count: u32,
    written: *mut u32,
) -> HRESULT {
    if !written.is_null() {
        written.write_unaligned(0);
    }
    let stream = ComObj::inner(this);
    if stream.key.is_none() {
        return E_NOTIMPL;
    }
    if stream.mode == STGM_READ {
        return STG_E_ACCESSDENIED;
    }
    if data.is_null() && count != 0 {
        return STG_E_INVALIDPOINTER;
    }
    let mut cursor = stream.cursor.lock().unwrap_or_else(|e| e.into_inner());
    let start = cursor.position;
    let Some(end) = start.checked_add(count) else {
        return STG_E_INSUFFICIENTMEMORY;
    };
    if end as usize > cursor.bytes.len() {
        if let Err(hr) = cursor.resize(end) {
            return hr;
        }
        cursor.dirty = true;
    }
    if count != 0 {
        std::ptr::copy_nonoverlapping(
            data.cast(),
            cursor.bytes.as_mut_ptr().add(start as usize),
            count as usize,
        );
        cursor.position = end;
        cursor.dirty = true;
    }
    if !written.is_null() {
        written.write_unaligned(count);
    }
    S_OK
}

unsafe extern "win64" fn stream_seek(
    this: Stream,
    offset: i64,
    origin: u32,
    out: *mut u64,
) -> HRESULT {
    let mut cursor = ComObj::inner(this)
        .cursor
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let base = match origin {
        0 => 0,
        1 => cursor.position,
        2 => cursor.bytes.len() as u32,
        _ => return STG_E_INVALIDPARAMETER,
    };
    let next = i128::from(base) + i128::from(offset);
    if next < 0 {
        return STG_E_INVALIDFUNCTION;
    }
    // Wine's shell memory stream keeps the low DWORD of a nonnegative seek.
    cursor.position = next as u32;
    if !out.is_null() {
        out.write_unaligned(u64::from(cursor.position));
    }
    S_OK
}

unsafe extern "win64" fn stream_set_size(this: Stream, size: u64) -> HRESULT {
    let stream = ComObj::inner(this);
    if stream.key.is_none() {
        return E_NOTIMPL;
    }
    if stream.mode == STGM_READ {
        return STG_E_ACCESSDENIED;
    }
    let Ok(size) = u32::try_from(size) else {
        return STG_E_INSUFFICIENTMEMORY;
    };
    let mut cursor = stream.cursor.lock().unwrap_or_else(|e| e.into_inner());
    if let Err(hr) = cursor.resize(size) {
        return hr;
    }
    cursor.dirty = true;
    S_OK
}

unsafe extern "win64" fn stream_copy_to(
    this: Stream,
    dest: LPVOID,
    mut count: u64,
    read: *mut u64,
    written: *mut u64,
) -> HRESULT {
    if dest.is_null() {
        return E_POINTER;
    }
    let (mut total_read, mut total_written) = (0u64, 0u64);
    let mut buf = [0u8; 1024];
    let mut hr = S_OK;
    while count > 0 {
        let wanted = count.min(buf.len() as u64) as u32;
        let mut got = 0;
        hr = stream_read(this, buf.as_mut_ptr().cast(), wanted, &mut got);
        if hr < 0 || got == 0 {
            break;
        }
        total_read += u64::from(got);
        // stream_read releases the cursor lock before guest IStream::Write.
        let mut sent = 0u32;
        hr = com::com_call_slot(
            dest,
            4,
            buf.as_ptr() as u64,
            u64::from(got),
            &mut sent as *mut u32 as u64,
        );
        if hr < 0 {
            break;
        }
        total_written += u64::from(sent);
        if got != wanted || sent != got {
            break;
        }
        count -= u64::from(got);
    }
    if !read.is_null() {
        read.write_unaligned(total_read);
    }
    if !written.is_null() {
        written.write_unaligned(total_written);
    }
    hr
}

// Wine's shell memory stream has no transaction, region lock or clone.
unsafe extern "win64" fn stream_commit(_this: Stream, _flags: u32) -> HRESULT {
    E_NOTIMPL
}

unsafe extern "win64" fn stream_revert(_this: Stream) -> HRESULT {
    E_NOTIMPL
}

unsafe extern "win64" fn stream_region(
    _this: Stream,
    _offset: u64,
    _size: u64,
    _kind: u32,
) -> HRESULT {
    E_NOTIMPL
}

unsafe extern "win64" fn stream_clone(_this: Stream, out: *mut LPVOID) -> HRESULT {
    com::write_null_out(out);
    E_NOTIMPL
}

unsafe extern "win64" fn stream_stat(this: Stream, out: *mut STATSTG, _flags: u32) -> HRESULT {
    if out.is_null() {
        return STG_E_INVALIDPOINTER;
    }
    let stream = ComObj::inner(this);
    let cursor = stream.cursor.lock().unwrap_or_else(|e| e.into_inner());
    out.write_unaligned(STATSTG {
        ty: 2, // STGTY_STREAM
        cb_size: cursor.bytes.len() as u64,
        grf_mode: stream.mode,
        ..STATSTG::default()
    });
    S_OK
}

fn new_stream(key: Option<OpenKey>, value: Vec<u16>, mode: u32, cursor: Cursor) -> LPVOID {
    static TABLE: OnceLock<[usize; 14]> = OnceLock::new();
    let vtable = TABLE.get_or_init(|| {
        [
            stream_query as *const () as usize,
            stream_add_ref as *const () as usize,
            stream_release as *const () as usize,
            stream_read as *const () as usize,
            stream_write as *const () as usize,
            stream_seek as *const () as usize,
            stream_set_size as *const () as usize,
            stream_copy_to as *const () as usize,
            stream_commit as *const () as usize,
            stream_revert as *const () as usize,
            stream_region as *const () as usize,
            stream_region as *const () as usize,
            stream_stat as *const () as usize,
            stream_clone as *const () as usize,
        ]
    });
    // The translator can be installed after an earlier native-only call.
    unsafe { com::register_host_vtable(com::IID_IStream, vtable.as_ptr(), vtable.len()) };
    ComObj::new(
        vtable.as_ptr(),
        RegistryStream {
            key,
            value,
            mode,
            cursor: Mutex::new(cursor),
        },
    )
    .cast()
}

pub unsafe extern "win64" fn SHOpenRegStream2W(
    key: HANDLE,
    sub: LPCWSTR,
    name: LPCWSTR,
    mode: u32,
) -> LPVOID {
    let owned = match mode {
        STGM_READ => match OpenKey::open(key, sub, KEY_READ) {
            Ok(child) => child,
            Err(_) => return null_mut(),
        },
        STGM_WRITE | STGM_READWRITE => {
            let mut handle = null_mut();
            if reg::RegCreateKeyExW(
                key,
                sub,
                0,
                null_mut(),
                0,
                KEY_READ | KEY_WRITE,
                null_mut(),
                &mut handle,
                null_mut(),
            ) != ERROR_SUCCESS
            {
                return null_mut();
            }
            OpenKey(handle)
        }
        _ => return null_mut(),
    };
    // Write-only streams start empty. Defer truncating the backing value
    // until a write or explicit SetSize succeeds. A rejected first resize
    // must not erase an existing registry value on the final Release.
    let mut cursor = Cursor::default();
    if mode != STGM_WRITE {
        let mut size = 0;
        match reg::RegQueryValueExW(owned.0, name, null_mut(), null_mut(), null_mut(), &mut size) {
            ERROR_SUCCESS if size != 0 => {
                if cursor.resize(size).is_err()
                    || reg::RegQueryValueExW(
                        owned.0,
                        name,
                        null_mut(),
                        null_mut(),
                        cursor.bytes.as_mut_ptr(),
                        &mut size,
                    ) != ERROR_SUCCESS
                {
                    return null_mut();
                }
                cursor.bytes.truncate(size as usize);
            }
            ERROR_SUCCESS | ERROR_FILE_NOT_FOUND => {}
            _ => return null_mut(),
        }
    }
    let mut value = strings::wide_vec_unaligned(name);
    value.push(0);
    new_stream(Some(owned), value, mode, cursor)
}

pub unsafe extern "win64" fn SHOpenRegStream2A(
    key: HANDLE,
    sub: LPCSTR,
    name: LPCSTR,
    mode: u32,
) -> LPVOID {
    with_wide(sub, |s| {
        with_wide(name, |n| SHOpenRegStream2W(key, s, n, mode))
    })
}

pub unsafe extern "win64" fn SHOpenRegStreamW(
    key: HANDLE,
    sub: LPCWSTR,
    name: LPCWSTR,
    mode: u32,
) -> LPVOID {
    let stream = SHOpenRegStream2W(key, sub, name, mode);
    if !stream.is_null() {
        return stream;
    }
    // The legacy API returns a permanent failure stream when open fails.
    // Its Read returns E_NOTIMPL. Never acknowledge a discarded write.
    static FAILURE: OnceLock<usize> = OnceLock::new();
    *FAILURE.get_or_init(|| new_stream(None, Vec::new(), STGM_READ, Cursor::default()) as usize)
        as LPVOID
}

pub unsafe extern "win64" fn SHOpenRegStreamA(
    key: HANDLE,
    sub: LPCSTR,
    name: LPCSTR,
    mode: u32,
) -> LPVOID {
    with_wide(sub, |s| {
        with_wide(name, |n| SHOpenRegStreamW(key, s, n, mode))
    })
}

// Query and expansion cases follow Wine 12.0-rc2 dlls/shcore/tests/shcore.c,
// Copyright 2018 Nikolay Sivov for CodeWeavers, LGPL-2.1-or-later.
#[cfg(test)]
mod tests {
    use super::*;
    use crate::strings::to_wide_z;
    use crate::types::E_NOINTERFACE;

    const HKCU: HANDLE = 0x8000_0001usize as HANDLE;
    const NOEXPAND: i32 = 0x1000_0000;

    struct TestKey {
        raw: HANDLE,
        path: Vec<u16>,
    }

    impl TestKey {
        fn new(suffix: &str) -> Self {
            let path = to_wide_z(&format!("PortTestSHCoreRegistry{suffix}"));
            let mut raw = null_mut();
            unsafe {
                assert_eq!(reg::RegCreateKeyW(HKCU, path.as_ptr(), &mut raw), 0);
            }
            Self { raw, path }
        }
    }

    impl Drop for TestKey {
        fn drop(&mut self) {
            unsafe {
                reg::RegCloseKey(self.raw);
                reg::RegDeleteTreeW(HKCU, self.path.as_ptr());
            }
        }
    }

    struct Env(&'static str, Option<String>);
    impl Env {
        fn set(name: &'static str, value: &str) -> Self {
            let old = crate::process::get_env(name);
            crate::process::set_env(name, Some(value));
            Self(name, old)
        }
    }
    impl Drop for Env {
        fn drop(&mut self) {
            crate::process::set_env(self.0, self.1.as_deref());
        }
    }

    #[test]
    fn shell_dlls_share_the_registry_bodies_and_only_shlwapi_uses_ordinal_280() {
        macro_rules! check {
            ($($name:ident),+ $(,)?) => {
                for dll in ["shcore.dll", "shlwapi.dll"] {
                    $(assert_eq!(crate::lookup(dll, stringify!($name)), Some($name as *const ()),
                        "{}!{}", dll, stringify!($name));)+
                }
            }
        }
        check!(
            SHCopyKeyA,
            SHCopyKeyW,
            SHDeleteEmptyKeyA,
            SHDeleteEmptyKeyW,
            SHDeleteKeyA,
            SHDeleteKeyW,
            SHDeleteValueA,
            SHDeleteValueW,
            SHEnumKeyExA,
            SHEnumKeyExW,
            SHEnumValueA,
            SHEnumValueW,
            SHGetValueA,
            SHGetValueW,
            SHOpenRegStream2A,
            SHOpenRegStream2W,
            SHOpenRegStreamA,
            SHOpenRegStreamW,
            SHQueryInfoKeyA,
            SHQueryInfoKeyW,
            SHQueryValueExA,
            SHQueryValueExW,
            SHRegDuplicateHKey,
            SHRegGetIntW,
            SHRegGetPathA,
            SHRegGetPathW,
            SHRegGetValueA,
            SHRegGetValueW,
            SHRegSetPathA,
            SHRegSetPathW,
            SHSetValueA,
            SHSetValueW,
        );
        let int = Some(SHRegGetIntW as *const ());
        assert_eq!(crate::lookup_ordinal("shlwapi.dll", 280), int);
        assert_ne!(crate::lookup_ordinal("shcore.dll", 280), int);
    }

    #[test]
    fn default_name_empty_subkey_and_duplicate_handle() {
        unsafe {
            let key = TestKey::new("Default");
            let dup = SHRegDuplicateHKey(key.raw);
            assert!(!dup.is_null() && dup != key.raw);
            assert!(SHRegDuplicateHKey(null_mut()).is_null());
            let value = "café\0".as_bytes();
            assert_eq!(
                SHSetValueA(
                    key.raw,
                    b"\0".as_ptr(),
                    null(),
                    REG_SZ,
                    value.as_ptr().cast(),
                    value.len() as u32
                ),
                0
            );
            let mut outputs = [0xcdcd_cdcd_u32; 8];
            let ty = outputs.as_mut_ptr().cast::<u8>().add(1).cast::<u32>();
            let len = ty.add(1);
            let data = len.add(1).cast::<u8>();
            len.write_unaligned(9);
            assert_eq!(
                SHGetValueW(dup, null(), null(), ty, data.cast(), len),
                ERROR_MORE_DATA
            );
            assert_eq!(
                (ty.read_unaligned(), len.read_unaligned(), data.read()),
                (REG_SZ, 10, 0xcd)
            );
            assert_eq!(SHGetValueW(dup, null(), null(), ty, data.cast(), len), 0);
            assert_eq!(strings::from_wide(data.cast()), "café");
            assert_eq!(data.add(10).read(), 0xcd);
            assert_eq!(
                SHQueryValueExA(dup, null(), ty, null_mut(), null_mut(), null_mut()),
                ERROR_INVALID_PARAMETER
            );
            // SRRF_RT_REG_DWORD | SRRF_ZEROONFAILURE
            len.write_unaligned(10);
            assert_eq!(
                SHRegGetValueA(dup, null(), null(), 0x2000_0010, ty, data.cast(), len),
                1630
            );
            assert_eq!(std::slice::from_raw_parts(data, 10), &[0; 10]);
            assert_eq!(data.add(10).read(), 0xcd);
            assert_eq!(SHDeleteValueW(dup, null(), null()), 0);
            assert_eq!(reg::RegCloseKey(dup), 0);
            ty.write_unaligned(0xdeadbeef);
            assert_eq!(
                SHGetValueA(key.raw, null(), null(), ty, null_mut(), null_mut()),
                ERROR_FILE_NOT_FOUND
            );
            assert_eq!(ty.read_unaligned(), 0xdeadbeef);
            assert_eq!(
                SHSetValueW(key.raw, null(), null(), REG_BINARY, null(), 1),
                ERROR_NOACCESS
            );
        }
    }

    #[test]
    fn expansion_reports_larger_size_and_distinguishes_short_buffers() {
        unsafe {
            let key = TestKey::new("Expansion");
            let _env = Env::set("SHCORE_TEST_GUEST_DIR", "X");
            let raw = b"%SHCORE_TEST_GUEST_DIR%\\bin\0";
            let name = b"Path\0".as_ptr();
            let wide_name = to_wide_z("Path");
            let (mut ty, mut len) = (0, 6);
            assert_eq!(
                SHSetValueA(
                    key.raw,
                    null(),
                    name,
                    REG_EXPAND_SZ,
                    raw.as_ptr().cast(),
                    raw.len() as u32
                ),
                0
            );
            assert_eq!(
                SHQueryValueExA(
                    key.raw,
                    name,
                    null_mut(),
                    null_mut(),
                    null_mut(),
                    null_mut()
                ),
                0
            );
            assert_eq!(
                SHQueryValueExW(
                    key.raw,
                    wide_name.as_ptr(),
                    null_mut(),
                    &mut ty,
                    null_mut(),
                    null_mut()
                ),
                0
            );
            assert_eq!(ty, REG_SZ);
            let mut out = [0xcdu8; 260];
            assert_eq!(
                SHGetValueA(
                    key.raw,
                    null(),
                    name,
                    &mut ty,
                    out.as_mut_ptr().cast(),
                    &mut len
                ),
                ERROR_MORE_DATA
            );
            assert_eq!((len, ty, out[0]), (raw.len() as u32, REG_SZ, 0xcd));
            assert_eq!(
                SHGetValueA(
                    key.raw,
                    null(),
                    name,
                    &mut ty,
                    out.as_mut_ptr().cast(),
                    &mut len
                ),
                0
            );
            assert_eq!(&out[..6], b"X\\bin\0");
            assert_eq!(len, raw.len() as u32);
            let long = "a much longer directory in the guest environment";
            crate::process::set_env("SHCORE_TEST_GUEST_DIR", Some(long));
            let expected = to_wide_z(&format!("{long}\\bin"));
            let required = expected.len() as u32 * 2;
            assert_eq!(
                SHGetValueW(
                    key.raw,
                    null(),
                    wide_name.as_ptr(),
                    &mut ty,
                    null_mut(),
                    &mut len
                ),
                0
            );
            assert_eq!((ty, len), (REG_SZ, required));
            len = raw.len() as u32 * 2;
            out.fill(0xcd);
            let p = out.as_mut_ptr().add(1);
            assert_eq!(
                SHGetValueW(
                    key.raw,
                    null(),
                    wide_name.as_ptr(),
                    &mut ty,
                    p.cast(),
                    &mut len
                ),
                ERROR_MORE_DATA
            );
            assert_eq!((len, &out[..4]), (required, &[0xcd, 0, 0, 0xcd][..]));
            assert_eq!(
                SHGetValueW(
                    key.raw,
                    null(),
                    wide_name.as_ptr(),
                    &mut ty,
                    p.cast(),
                    &mut len
                ),
                0
            );
            assert_eq!(strings::from_wide(p.cast()), format!("{long}\\bin"));
            assert_eq!(p.add(required as usize).read(), 0xcd);
            len = out.len() as u32;
            assert_eq!(
                SHRegGetValueA(
                    key.raw,
                    null(),
                    name,
                    NOEXPAND | 4,
                    &mut ty,
                    out.as_mut_ptr().cast(),
                    &mut len
                ),
                0
            );
            assert_eq!((ty, len), (REG_EXPAND_SZ, raw.len() as u32));
            assert_eq!(&out[..raw.len()], raw);
        }
    }

    #[test]
    fn integer_prefix_and_full_width_path_roundtrip() {
        unsafe {
            let key = TestKey::new("Paths");
            assert_eq!(SHRegGetIntW(key.raw, null(), -1), -1);
            for (s, expected) in [
                ("123abc", 123),
                ("+7", -1),
                (" 9", -1),
                ("", -1),
                ("9223372036854775807", i32::MAX),
                ("12345678901234567890123456789012", -1),
            ] {
                let text = to_wide_z(s);
                assert_eq!(
                    SHSetValueW(
                        key.raw,
                        null(),
                        null(),
                        REG_SZ,
                        text.as_ptr().cast(),
                        text.len() as u32 * 2
                    ),
                    0
                );
                assert_eq!(SHRegGetIntW(key.raw, null(), -1), expected);
            }
            let _env = Env::set("USERPROFILE", r"Z:\GuestProfile");
            let src = b"Z:\\GuestProfile\\notes.txt\0";
            assert_eq!(SHRegSetPathA(key.raw, null(), null(), src.as_ptr(), 0), 0);
            let (mut ty, mut bytes) = (0, MAX_PATH * 2);
            let mut wide = [0u16; MAX_PATH as usize];
            assert_eq!(
                SHRegGetValueW(
                    key.raw,
                    null(),
                    null(),
                    NOEXPAND,
                    &mut ty,
                    wide.as_mut_ptr().cast(),
                    &mut bytes
                ),
                0
            );
            assert_eq!(ty, REG_EXPAND_SZ);
            assert_eq!(
                strings::from_wide(wide.as_ptr()),
                r"%USERPROFILE%\notes.txt"
            );
            let mut ansi = [0u8; MAX_PATH as usize];
            assert_eq!(
                SHRegGetPathA(key.raw, null(), null(), ansi.as_mut_ptr(), 0),
                0
            );
            assert_eq!(&ansi[..src.len()], src);
            let path = to_wide_z(&"ø".repeat(170));
            assert_eq!(SHRegSetPathW(key.raw, null(), null(), path.as_ptr(), 0), 0);
            wide.fill(0xaaaa);
            assert_eq!(
                SHRegGetPathW(key.raw, null(), null(), wide.as_mut_ptr(), 0),
                0
            );
            assert_eq!(&wide[..path.len()], &path);
            assert_eq!(wide[path.len()], 0xaaaa);
            assert_eq!(
                SHRegSetPathW(key.raw, null(), null(), null(), 0),
                ERROR_INVALID_PARAMETER
            );
        }
    }

    #[test]
    fn copy_enumerate_and_delete_subtrees() {
        unsafe {
            let src = TestKey::new("CopyFrom");
            let dst = TestKey::new("CopyTo");
            let nested = b"Source\\Nested\0".as_ptr();
            let branch = b"Source\0".as_ptr();
            let name = "Café\0".as_ptr();
            let bytes = [1u8, 2, 3];
            assert_eq!(
                SHSetValueA(src.raw, nested, name, REG_BINARY, bytes.as_ptr().cast(), 3),
                0
            );
            let (mut keys, mut max, mut vals) = (0, 0, 0);
            assert_eq!(
                SHQueryInfoKeyA(src.raw, &mut keys, &mut max, &mut vals, null_mut()),
                0
            );
            assert_eq!((keys, max, vals), (1, 6, 0));
            let mut buf = [0xcdcd_cdcd_u32; 10];
            let chars = buf.as_mut_ptr().cast::<u8>().add(1).cast::<u32>();
            let text = chars.add(1).cast::<u16>();
            chars.write_unaligned(6);
            assert_eq!(
                SHEnumKeyExW(src.raw, 0, text, chars),
                ERROR_MORE_DATA as i32
            );
            chars.write_unaligned(7);
            assert_eq!(SHEnumKeyExW(src.raw, 0, text, chars), 0);
            assert_eq!(
                (strings::from_wide(text), chars.read_unaligned()),
                ("Source".into(), 6)
            );
            assert_eq!(
                SHEnumKeyExA(src.raw, 1, text.cast(), chars),
                ERROR_NO_MORE_ITEMS as i32
            );
            assert_eq!(
                SHCopyKeyW(null_mut(), null(), dst.raw, 0),
                ERROR_INVALID_PARAMETER
            );
            assert_eq!(SHCopyKeyA(src.raw, branch, dst.raw, 0), 0);
            assert_eq!(SHDeleteEmptyKeyA(src.raw, branch), ERROR_KEY_HAS_CHILDREN);
            assert_eq!(
                SHDeleteEmptyKeyW(src.raw, to_wide_z(r"Source\Nested").as_ptr()),
                0
            );
            assert_eq!(SHDeleteEmptyKeyA(src.raw, branch), 0);
            let nested = to_wide_z("Nested");
            let child = OpenKey::open(dst.raw, nested.as_ptr(), KEY_READ).unwrap();
            assert_eq!(
                SHQueryInfoKeyW(child.0, null_mut(), null_mut(), &mut vals, chars),
                0
            );
            assert_eq!((vals, chars.read_unaligned()), (1, 4));
            let (mut ty, mut n) = (0, 2);
            let mut data = [0xcdu8; 4];
            chars.write_unaligned(8);
            assert_eq!(
                SHEnumValueW(
                    child.0,
                    0,
                    text,
                    chars,
                    &mut ty,
                    data.as_mut_ptr().cast(),
                    &mut n
                ),
                ERROR_MORE_DATA as i32
            );
            assert_eq!((n, ty, data[0]), (3, REG_BINARY, 0xcd));
            assert_eq!(strings::from_wide(text), "Café");
            chars.write_unaligned(8);
            assert_eq!(
                SHEnumValueA(
                    child.0,
                    0,
                    text.cast(),
                    chars,
                    &mut ty,
                    data.as_mut_ptr().cast(),
                    &mut n
                ),
                0
            );
            assert_eq!((chars.read_unaligned(), data), (5, [1, 2, 3, 0xcd]));
            assert_eq!(SHDeleteValueA(dst.raw, b"Nested\0".as_ptr(), name), 0);
            drop(child);
            assert_eq!(SHDeleteKeyW(dst.raw, null()), 0);
            assert_eq!(
                SHDeleteKeyA(dst.raw, b"Nested\0".as_ptr()),
                ERROR_FILE_NOT_FOUND
            );
            assert_eq!(
                SHQueryInfoKeyW(dst.raw, &mut keys, null_mut(), null_mut(), null_mut()),
                0
            );
            assert_eq!(keys, 0);
        }
    }

    unsafe fn slot(stream: LPVOID, index: usize, args: &[u64]) -> HRESULT {
        com::com_call_slot_raw(stream, index, args).unwrap() as HRESULT
    }

    #[test]
    fn registry_stream_writes_back_on_final_release() {
        unsafe {
            let key = TestKey::new("Stream");
            let initial = [1u8, 2, 3];
            assert_eq!(
                SHSetValueW(
                    key.raw,
                    null(),
                    null(),
                    REG_BINARY,
                    initial.as_ptr().cast(),
                    3
                ),
                0
            );
            let dup = SHRegDuplicateHKey(key.raw);
            let stream = SHOpenRegStream2A(dup, null(), null(), STGM_READWRITE);
            assert!(!stream.is_null());
            assert_eq!(reg::RegCloseKey(dup), 0);
            let mut alias = null_mut();
            assert_eq!(
                com::com_call_qi(stream, &Guid::ZERO, &mut alias),
                E_NOINTERFACE
            );
            assert!(alias.is_null());
            assert_eq!(
                com::com_call_qi(stream, &com::IID_ISequentialStream, &mut alias),
                S_OK
            );
            assert_eq!(alias, stream);
            let mut counts = [0u64; 3];
            let count = counts.as_mut_ptr().cast::<u8>().add(1).cast::<u32>();
            let mut data = [0xcdu8; 8];
            let p = data.as_mut_ptr();
            assert_eq!(slot(stream, 3, &[p as u64, 8, count as u64]), S_OK);
            assert_eq!(
                (count.read_unaligned(), &data[..4]),
                (3, &[1, 2, 3, 0xcd][..])
            );
            assert_eq!(slot(stream, 3, &[p as u64, 8, count as u64]), S_FALSE);
            assert_eq!(count.read_unaligned(), 0);
            assert_eq!(
                slot(stream, 5, &[(-4i64) as u64, 1, 0]),
                STG_E_INVALIDFUNCTION
            );
            assert_eq!(slot(stream, 5, &[5, 0, count as u64]), S_OK);
            assert_eq!(count.cast::<u64>().read_unaligned(), 5);
            assert_eq!(
                slot(stream, 4, &[b"AB".as_ptr() as u64, 2, count as u64]),
                S_OK
            );
            assert_eq!(count.read_unaligned(), 2);
            assert_eq!(slot(stream, 6, &[6]), S_OK);
            assert_eq!(slot(stream, 8, &[0]), E_NOTIMPL);
            let mut stat_bytes = [0u64; 11];
            let stat = stat_bytes
                .as_mut_ptr()
                .cast::<u8>()
                .add(1)
                .cast::<STATSTG>();
            assert_eq!(slot(stream, 12, &[stat as u64, 1]), S_OK);
            let info = stat.read_unaligned();
            assert_eq!(
                (info.ty, info.cb_size, info.grf_mode),
                (2, 6, STGM_READWRITE)
            );
            assert_eq!(com::com_call_release(stream), 1);
            let mut len = 8;
            assert_eq!(
                SHGetValueA(key.raw, null(), null(), null_mut(), p.cast(), &mut len),
                0
            );
            assert_eq!((len, &data[..3]), (3, &initial[..]));
            assert_eq!(com::com_call_release(alias), 0);
            len = 8;
            assert_eq!(
                SHGetValueA(key.raw, null(), null(), null_mut(), p.cast(), &mut len),
                0
            );
            assert_eq!((len, &data[..6]), (6, &[1, 2, 3, 0, 0, b'A'][..]));
        }
    }

    #[test]
    fn registry_stream_rejects_oversized_writes_without_truncating_on_release() {
        unsafe {
            let key = TestKey::new("StreamLimit");
            let limit = u64::from(MAX_REGISTRY_STREAM_BYTES);
            // A mistaken write-back of an unchanged snapshot would still
            // change this original REG_SZ into REG_BINARY.
            let initial = [b'A', 0, 0, 0];
            assert_eq!(
                reg::RegSetValueExW(key.raw, null(), 0, REG_SZ, initial.as_ptr(), 4),
                ERROR_SUCCESS
            );
            for mode in [STGM_WRITE, STGM_READWRITE] {
                let stream = SHOpenRegStream2W(key.raw, null(), null(), mode);
                assert!(!stream.is_null());
                for position in [limit, u64::from(u32::MAX) - 1] {
                    assert_eq!(slot(stream, 5, &[position, 0, 0]), S_OK);
                    let mut written = 99u32;
                    assert_eq!(
                        slot(
                            stream,
                            4,
                            &[initial.as_ptr() as u64, 1, &mut written as *mut u32 as u64]
                        ),
                        STG_E_INSUFFICIENTMEMORY
                    );
                    assert_eq!(written, 0);
                    assert_eq!(slot(stream, 6, &[position + 1]), STG_E_INSUFFICIENTMEMORY);
                    let mut current = 0u64;
                    assert_eq!(
                        slot(stream, 5, &[0, 1, &mut current as *mut u64 as u64]),
                        S_OK
                    );
                    assert_eq!(current, position);
                    let mut stat = STATSTG::default();
                    assert_eq!(
                        slot(stream, 12, &[&mut stat as *mut STATSTG as u64, 1]),
                        S_OK
                    );
                    assert_eq!(stat.cb_size, if mode == STGM_WRITE { 0 } else { 4 });
                }
                assert_eq!(com::com_call_release(stream), 0);
                let mut data = [0; 4];
                let mut ty = 0;
                let mut size = data.len() as u32;
                assert_eq!(
                    reg::RegQueryValueExW(
                        key.raw,
                        null(),
                        null_mut(),
                        &mut ty,
                        data.as_mut_ptr(),
                        &mut size
                    ),
                    ERROR_SUCCESS
                );
                assert_eq!((data, size, ty), (initial, 4, REG_SZ));
            }

            // A one-byte write ending exactly at the limit remains valid.
            let stream = SHOpenRegStream2W(key.raw, null(), null(), STGM_READWRITE);
            assert!(!stream.is_null());
            assert_eq!(slot(stream, 5, &[limit - 1, 0, 0]), S_OK);
            assert_eq!(slot(stream, 4, &[initial.as_ptr() as u64, 1, 0]), S_OK);
            assert_eq!(slot(stream, 6, &[limit]), S_OK);
            assert_eq!(slot(stream, 6, &[limit + 1]), STG_E_INSUFFICIENTMEMORY);
            assert_eq!(com::com_call_release(stream), 0);
            let mut size = 0;
            assert_eq!(
                reg::RegQueryValueExW(
                    key.raw,
                    null(),
                    null_mut(),
                    null_mut(),
                    null_mut(),
                    &mut size
                ),
                ERROR_SUCCESS
            );
            assert_eq!(size, MAX_REGISTRY_STREAM_BYTES);

            // The limit applies to loading a snapshot too. Direct registry
            // clients can still own larger values without losing them.
            let larger = vec![0x3c; MAX_REGISTRY_STREAM_BYTES as usize + 1];
            assert_eq!(
                reg::RegSetValueExW(
                    key.raw,
                    null(),
                    0,
                    REG_BINARY,
                    larger.as_ptr(),
                    larger.len() as u32
                ),
                ERROR_SUCCESS
            );
            for mode in [STGM_READ, STGM_READWRITE] {
                assert!(SHOpenRegStream2W(key.raw, null(), null(), mode).is_null());
            }
            assert_eq!(
                reg::RegQueryValueExW(
                    key.raw,
                    null(),
                    null_mut(),
                    null_mut(),
                    null_mut(),
                    &mut size
                ),
                ERROR_SUCCESS
            );
            assert_eq!(size as usize, larger.len());
        }
    }

    #[test]
    fn final_release_cannot_overwrite_a_recreated_key() {
        unsafe {
            let key = TestKey::new("Recreate");
            let mut words = [0u64; 8];
            let sub = words.as_mut_ptr().cast::<u8>().add(1).cast::<u16>();
            let name = sub.add(12);
            for (ptr, text) in [(sub, "Retired"), (name, "Record")] {
                for (i, ch) in to_wide_z(text).into_iter().enumerate() {
                    ptr.add(i).write_unaligned(ch);
                }
            }
            let stream = SHOpenRegStream2W(key.raw, sub, name, STGM_WRITE);
            assert!(!stream.is_null());
            assert_eq!(slot(stream, 4, &[b"old".as_ptr() as u64, 3, 0]), S_OK);
            assert_eq!(SHDeleteKeyW(key.raw, sub), 0);
            assert_eq!(
                SHSetValueW(key.raw, sub, name, REG_BINARY, b"new".as_ptr().cast(), 3),
                0
            );
            assert_eq!(com::com_call_release(stream), 0);
            let mut data = [0u8; 3];
            let mut len = 3;
            assert_eq!(
                SHGetValueW(
                    key.raw,
                    sub,
                    name,
                    null_mut(),
                    data.as_mut_ptr().cast(),
                    &mut len
                ),
                0
            );
            assert_eq!(&data, b"new");
        }
    }

    #[test]
    fn registry_stream_copy_bounds_and_legacy_failure_object() {
        unsafe {
            let key = TestKey::new("StreamCopy");
            let sub = b"Child\0".as_ptr();
            assert!(SHOpenRegStream2A(key.raw, sub, null(), STGM_READ).is_null());
            assert!(SHOpenRegStream2A(key.raw, sub, null(), 3).is_null());
            let bad = SHOpenRegStreamA(key.raw, sub, null(), STGM_READ);
            assert!(!bad.is_null());
            assert_eq!(com::com_call_add_ref(bad), 2);
            let mut got = 42u32;
            assert_eq!(
                slot(bad, 3, &[0, 1, &mut got as *mut u32 as u64]),
                E_NOTIMPL
            );
            assert_eq!(got, 0);
            assert_eq!(com::com_call_release(bad), 1);

            let payload = [0x3bu8; 1031];
            assert_eq!(
                SHSetValueA(
                    key.raw,
                    null(),
                    null(),
                    REG_BINARY,
                    payload.as_ptr().cast(),
                    payload.len() as u32
                ),
                0
            );
            let src = SHOpenRegStreamW(key.raw, null(), null(), STGM_READ);
            let dst = SHOpenRegStream2A(key.raw, sub, null(), STGM_WRITE);
            assert!(!src.is_null() && !dst.is_null());
            assert_eq!(
                slot(src, 4, &[payload.as_ptr() as u64, 1, 0]),
                STG_E_ACCESSDENIED
            );
            assert_eq!(slot(src, 7, &[0, 1, 0, 0]), E_POINTER);
            let mut totals = [0u64; 2];
            assert_eq!(
                slot(
                    src,
                    7,
                    &[
                        dst as u64,
                        2048,
                        totals.as_mut_ptr() as u64,
                        totals.as_mut_ptr().add(1) as u64
                    ]
                ),
                S_OK
            );
            assert_eq!(totals, [1031, 1031]);
            assert_eq!(slot(dst, 5, &[u32::MAX as u64, 0, 0]), S_OK);
            assert_eq!(
                slot(dst, 4, &[payload.as_ptr() as u64, 1, 0]),
                STG_E_INSUFFICIENTMEMORY
            );
            assert_eq!(slot(dst, 6, &[u64::MAX]), STG_E_INSUFFICIENTMEMORY);
            assert_eq!(com::com_call_release(src), 0);
            assert_eq!(com::com_call_release(dst), 0);
            let mut data = [0u8; 1031];
            let (mut len, mut ty) = (data.len() as u32, 0);
            assert_eq!(
                SHGetValueA(
                    key.raw,
                    sub,
                    null(),
                    &mut ty,
                    data.as_mut_ptr().cast(),
                    &mut len
                ),
                0
            );
            assert_eq!(ty, REG_BINARY);
            assert_eq!(data, payload);
            let clear =
                SHOpenRegStream2W(key.raw, to_wide_z("Child").as_ptr(), null(), STGM_READWRITE);
            assert!(!clear.is_null());
            assert_eq!(slot(clear, 6, &[0]), S_OK);
            assert_eq!(com::com_call_release(clear), 0);
            assert_eq!(
                SHGetValueA(key.raw, sub, null(), null_mut(), null_mut(), null_mut()),
                ERROR_FILE_NOT_FOUND
            );
        }
    }
}
