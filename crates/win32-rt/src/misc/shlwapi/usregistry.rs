//! User-specific shell registry keys, adapted from Wine 12.0-rc2,
//! dlls/kernelbase/registry.c and dlls/shlwapi/reg.c.
//! Copyright 1996 Marcus Meissner, 1998 Matthew Becker, 1999 Sylvain St-Germain,
//! 1999 Alexandre Julliard, 2017 Dmitry Timoshkov, 2019 Nikolay Sivov for
//! CodeWeavers, 1998 Juergen Schmied, 2001 Guy Albertelli.
//! SPDX-License-Identifier: LGPL-2.1-or-later
//!
//! HUSKEYs pair live advapi32 keys. Use typed runtime handles so a stale
//! or foreign value can't be dereferenced as a host address. For create,
//! conditional writes and deletes, implement the SHREGSET and SHREGDEL
//! semantics in the Windows SDK where Wine leaves the operation unfinished.

use crate::advapi32 as reg;
use crate::handles;
use crate::kernel32::memory::{IsBadReadPtr, IsBadWritePtr};
use crate::misc::{shcore, shlwapi};
use crate::types::{
    err::*, BOOL, E_INVALIDARG, E_POINTER, FALSE, HANDLE, HRESULT, LPCSTR, LPCVOID, LPCWSTR, LPSTR,
    LPVOID, LPWSTR, S_OK, TRUE,
};
use std::ptr::{null, null_mut};
use std::sync::{Arc, OnceLock};

const HKCR: usize = 0x8000_0000;
const HKCU: usize = 0x8000_0001;
const HKLM: usize = 0x8000_0002;
const KEY_QUERY_VALUE: u32 = 1;
const KEY_SET_VALUE: u32 = 2;
const KEY_ENUMERATE_SUB_KEYS: u32 = 8;
const KEY_READ: u32 = 0x20019;
const KEY_ALL_ACCESS: u32 = 0xf003f;
const SET_USER: u32 = 1;
const FORCE_USER: u32 = 2;
const SET_MACHINE: u32 = 4;
const FORCE_MACHINE: u32 = 8;
const USER: u32 = 1;
const MACHINE: u32 = 0x10;
const BOTH: u32 = USER | MACHINE;
const REG_SZ: u32 = 1;
const REG_BINARY: u32 = 3;
const REG_DWORD: u32 = 4;
// Match the standard-format hive limit used for SHCore's registry streams.
const MAX_VALUE_BYTES: u32 = 1024 * 1024;

fn predefined(key: HANDLE) -> bool {
    let hi = (key as usize) >> 32;
    (hi == 0 || hi == u32::MAX as usize) && (0x8000_0000..=0x8000_0005).contains(&(key as u32))
}

unsafe fn bad_output<T>(p: *mut T) -> bool {
    !p.is_null() && IsBadWritePtr(p.cast(), std::mem::size_of::<T>()) != 0
}

// Probe as we cross each page, including a UTF-16 character split over
// two pages. Do not probe past the terminator of a valid short string.
unsafe fn name_len<T: Copy + Default + Eq>(p: *const T) -> Result<usize, u32> {
    if p.is_null() {
        return Ok(0);
    }
    let mut last_page = usize::MAX;
    for i in 0..=0x7fff {
        let at = p.wrapping_add(i);
        let last = (at as usize)
            .checked_add(std::mem::size_of::<T>() - 1)
            .ok_or(ERROR_NOACCESS)?;
        if last >> 12 != last_page {
            if IsBadReadPtr(at.cast(), std::mem::size_of::<T>()) != 0 {
                return Err(ERROR_NOACCESS);
            }
            last_page = last >> 12;
        }
        if at.read_unaligned() == T::default() {
            return Ok(i);
        }
    }
    Err(ERROR_INVALID_PARAMETER)
}

#[derive(Clone, Copy)]
enum Text {
    Ansi(LPCSTR),
    Wide(LPCWSTR),
}

impl Text {
    unsafe fn len(self) -> Result<usize, u32> {
        match self {
            Self::Ansi(p) => name_len(p),
            Self::Wide(p) => name_len(p),
        }
    }

    // The registry backend treats narrow names and string values as UTF-8.
    unsafe fn wide(self) -> Result<Vec<u16>, u32> {
        let n = self.len()?;
        if n == 0 {
            return Ok(Vec::new());
        }
        Ok(match self {
            Self::Ansi(p) => String::from_utf8_lossy(std::slice::from_raw_parts(p, n))
                .encode_utf16()
                .collect(),
            Self::Wide(p) => (0..n).map(|i| p.add(i).read_unaligned()).collect(),
        })
    }

    unsafe fn query(self, key: HANDLE, ty: *mut u32, data: LPVOID, bytes: *mut u32) -> u32 {
        match self {
            Self::Ansi(p) => reg::RegQueryValueExA(key, p, null_mut(), ty, data.cast(), bytes),
            Self::Wide(p) => reg::RegQueryValueExW(key, p, null_mut(), ty, data.cast(), bytes),
        }
    }

    unsafe fn write(self, key: HANDLE, ty: u32, data: LPCVOID, bytes: u32) -> u32 {
        match self {
            Self::Ansi(p) => reg::RegSetValueExA(key, p, 0, ty, data.cast(), bytes),
            Self::Wide(p) => reg::RegSetValueExW(key, p, 0, ty, data.cast(), bytes),
        }
    }
}

struct RegHandle(usize);

impl Drop for RegHandle {
    fn drop(&mut self) {
        if !predefined(self.0 as HANDLE) {
            unsafe { reg::RegCloseKey(self.0 as HANDLE) };
        }
    }
}

// A missing side can be created later by SHRegWriteUSValue. Keep a live
// parent and the unresolved suffix, so relative opens follow key renames
// and closing the caller's HUSKEY never invalidates a child.
struct Hive {
    base: Arc<RegHandle>,
    suffix: Vec<u16>,
    opened: OnceLock<Arc<RegHandle>>,
}

impl Hive {
    fn root(root: usize) -> Self {
        let base = Arc::new(RegHandle(root));
        Self {
            opened: OnceLock::from(base.clone()),
            base,
            suffix: vec![0],
        }
    }

    fn child(&self, path: &[u16]) -> Result<Self, u32> {
        let (base, mut suffix) = match self.opened.get() {
            Some(h) => (h.clone(), Vec::new()),
            None => (
                self.base.clone(),
                self.suffix[..self.suffix.len() - 1].to_vec(),
            ),
        };
        if !suffix.is_empty() && !path.is_empty() {
            suffix.push(b'\\' as u16);
        }
        suffix.extend_from_slice(path);
        if suffix.len() > 0x7fff {
            return Err(ERROR_INVALID_PARAMETER);
        }
        suffix.push(0);
        Ok(Self {
            base,
            suffix,
            opened: OnceLock::new(),
        })
    }

    fn get(&self) -> Option<HANDLE> {
        self.opened.get().map(|h| h.0 as HANDLE)
    }

    unsafe fn open(&self, access: u32, create: bool) -> Result<HANDLE, u32> {
        if let Some(key) = self.get() {
            return Ok(key);
        }
        let base = self.base.0 as HANDLE;
        let sub = self.suffix.as_ptr();
        let mut key = null_mut();
        let rc = if create {
            reg::RegCreateKeyExW(
                base,
                sub,
                0,
                null_mut(),
                0,
                access,
                null_mut(),
                &mut key,
                null_mut(),
            )
        } else {
            reg::RegOpenKeyExW(base, sub, 0, access, &mut key)
        };
        if rc != ERROR_SUCCESS {
            return Err(rc);
        }
        // Concurrent first writers may both open a key. The losing Arc
        // closes its duplicate after get_or_init returns.
        let owned = Arc::new(RegHandle(key as usize));
        Ok(self.opened.get_or_init(|| owned).0 as HANDLE)
    }
}

struct UserKey {
    user: Hive,
    machine: Hive,
    access: u32,
}

impl handles::KObject for UserKey {
    fn type_name(&self) -> &'static str {
        "HUSKEY"
    }
    fn as_any(&self) -> &dyn std::any::Any {
        self
    }
}

impl UserKey {
    fn roots(user: usize, machine: usize) -> Self {
        Self {
            user: Hive::root(user),
            machine: Hive::root(machine),
            access: KEY_ALL_ACCESS,
        }
    }

    fn lookup(key: HANDLE) -> Result<Arc<UserKey>, u32> {
        if key.is_null() {
            return Err(ERROR_INVALID_PARAMETER);
        }
        if predefined(key) {
            return Ok(Arc::new(Self::roots(key as usize, key as usize)));
        }
        handles::get_as(key).ok_or(ERROR_INVALID_HANDLE)
    }

    fn allows(&self, permission: u32) -> bool {
        let generic = if permission == KEY_SET_VALUE {
            0x4000_0000 // GENERIC_WRITE
        } else {
            0xa000_0000 // GENERIC_READ | GENERIC_EXECUTE
        };
        // GENERIC_ALL and MAXIMUM_ALLOWED grant all rights in advapi32.
        self.access & (permission | generic | 0x1200_0000) != 0
    }

    unsafe fn open(path: Text, access: u32, relative: HANDLE, mode: Mode) -> Result<Self, u32> {
        let parent = if relative.is_null() {
            Arc::new(Self::roots(HKCU, HKLM))
        } else {
            Self::lookup(relative)?
        };
        let path = path.wide()?;
        let key = Self {
            user: parent.user.child(&path)?,
            machine: parent.machine.child(&path)?,
            access,
        };
        match mode {
            Mode::Open { ignore_user } => {
                let found_user = !ignore_user && key.user.open(access, false).is_ok();
                if let Err(rc) = key.machine.open(access, false) {
                    if !found_user {
                        return Err(rc);
                    }
                }
            }
            Mode::Create(flags) => {
                if flags == 0 || flags & !0xf != 0 {
                    return Err(ERROR_INVALID_PARAMETER);
                }
                if flags & (SET_USER | FORCE_USER) != 0 {
                    key.user.open(access, true)?;
                }
                if flags & (SET_MACHINE | FORCE_MACHINE) != 0 {
                    key.machine.open(access, true)?;
                }
            }
        }
        Ok(key)
    }
}

enum Mode {
    Open { ignore_user: bool },
    Create(u32),
}

unsafe fn open_us(path: Text, access: u32, relative: HANDLE, out: *mut HANDLE, mode: Mode) -> u32 {
    if out.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    if bad_output(out) {
        return ERROR_NOACCESS;
    }
    out.write_unaligned(null_mut());
    match UserKey::open(path, access, relative, mode) {
        Ok(key) => {
            out.write_unaligned(handles::insert(Arc::new(key)));
            ERROR_SUCCESS
        }
        Err(err) => err,
    }
}

pub unsafe extern "win64" fn SHRegOpenUSKeyA(
    path: LPCSTR,
    access: u32,
    relative: HANDLE,
    out: *mut HANDLE,
    ignore_user: BOOL,
) -> u32 {
    open_us(
        Text::Ansi(path),
        access,
        relative,
        out,
        Mode::Open {
            ignore_user: ignore_user != 0,
        },
    )
}

pub unsafe extern "win64" fn SHRegOpenUSKeyW(
    path: LPCWSTR,
    access: u32,
    relative: HANDLE,
    out: *mut HANDLE,
    ignore_user: BOOL,
) -> u32 {
    open_us(
        Text::Wide(path),
        access,
        relative,
        out,
        Mode::Open {
            ignore_user: ignore_user != 0,
        },
    )
}

pub unsafe extern "win64" fn SHRegCreateUSKeyA(
    path: LPCSTR,
    access: u32,
    relative: HANDLE,
    out: *mut HANDLE,
    flags: u32,
) -> u32 {
    open_us(Text::Ansi(path), access, relative, out, Mode::Create(flags))
}

pub unsafe extern "win64" fn SHRegCreateUSKeyW(
    path: LPCWSTR,
    access: u32,
    relative: HANDLE,
    out: *mut HANDLE,
    flags: u32,
) -> u32 {
    open_us(Text::Wide(path), access, relative, out, Mode::Create(flags))
}

pub unsafe extern "win64" fn SHRegCloseUSKey(key: HANDLE) -> u32 {
    if key.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    if handles::get_as::<UserKey>(key).is_some() && handles::close(key) {
        ERROR_SUCCESS
    } else {
        ERROR_INVALID_HANDLE
    }
}

// Keep the original destination capacity separate from the size reported by
// RegQueryValueEx. In particular, a short buffer on a present user value is
// not an invitation to write a larger machine value into that same buffer.
unsafe fn query_us(
    key: &UserKey,
    name: Text,
    ty: *mut u32,
    data: LPVOID,
    bytes: *mut u32,
    ignore_user: BOOL,
    fallback: LPCVOID,
    fallback_size: u32,
) -> u32 {
    if !data.is_null() && bytes.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    if bad_output(ty) || bad_output(bytes) {
        return ERROR_NOACCESS;
    }
    let capacity = if data.is_null() {
        0
    } else {
        bytes.read_unaligned()
    };
    if capacity != 0 && IsBadWritePtr(data, capacity as usize) != 0 {
        return ERROR_NOACCESS;
    }
    if let Err(rc) = name.len() {
        return rc;
    }
    let mut rc = ERROR_FILE_NOT_FOUND;
    let mut found_ty = 0;
    let mut needed = capacity;
    if !key.allows(KEY_QUERY_VALUE) {
        rc = ERROR_ACCESS_DENIED;
    } else {
        let user = if ignore_user == 0 {
            key.user.get()
        } else {
            None
        };
        for h in [user, key.machine.get()].into_iter().flatten() {
            needed = capacity;
            rc = name.query(h, &mut found_ty, data, &mut needed);
            if rc != ERROR_FILE_NOT_FOUND {
                break;
            }
        }
    }
    if rc != ERROR_SUCCESS && !fallback.is_null() && fallback_size != 0 {
        return copy_default(data, bytes, capacity, fallback, fallback_size);
    }
    if matches!(rc, ERROR_SUCCESS | ERROR_MORE_DATA) {
        if !ty.is_null() {
            ty.write_unaligned(found_ty);
        }
        if !bytes.is_null() {
            bytes.write_unaligned(needed);
        }
    }
    rc
}

// A caller-supplied type describes the default data and must be retained.
// Wine uses memmove here, permitting the default to overlap the output.
unsafe fn copy_default(
    data: LPVOID,
    bytes: *mut u32,
    capacity: u32,
    fallback: LPCVOID,
    fallback_size: u32,
) -> u32 {
    let n = if data.is_null() {
        fallback_size
    } else {
        fallback_size.min(capacity)
    };
    if !data.is_null() && n != 0 {
        if IsBadReadPtr(fallback, n as usize) != 0 || IsBadWritePtr(data, n as usize) != 0 {
            return ERROR_NOACCESS;
        }
        std::ptr::copy(fallback.cast::<u8>(), data.cast::<u8>(), n as usize);
    }
    if !bytes.is_null() {
        bytes.write_unaligned(n);
    }
    ERROR_SUCCESS
}

unsafe fn query_handle(
    key: HANDLE,
    name: Text,
    ty: *mut u32,
    data: LPVOID,
    bytes: *mut u32,
    ignore_user: BOOL,
    fallback: LPCVOID,
    fallback_size: u32,
) -> u32 {
    match UserKey::lookup(key) {
        Ok(key) => query_us(
            &key,
            name,
            ty,
            data,
            bytes,
            ignore_user,
            fallback,
            fallback_size,
        ),
        Err(rc) => rc,
    }
}

pub unsafe extern "win64" fn SHRegQueryUSValueA(
    key: HANDLE,
    name: LPCSTR,
    ty: *mut u32,
    data: LPVOID,
    bytes: *mut u32,
    ignore_user: BOOL,
    fallback: LPCVOID,
    fallback_size: u32,
) -> u32 {
    query_handle(
        key,
        Text::Ansi(name),
        ty,
        data,
        bytes,
        ignore_user,
        fallback,
        fallback_size,
    )
}

pub unsafe extern "win64" fn SHRegQueryUSValueW(
    key: HANDLE,
    name: LPCWSTR,
    ty: *mut u32,
    data: LPVOID,
    bytes: *mut u32,
    ignore_user: BOOL,
    fallback: LPCVOID,
    fallback_size: u32,
) -> u32 {
    query_handle(
        key,
        Text::Wide(name),
        ty,
        data,
        bytes,
        ignore_user,
        fallback,
        fallback_size,
    )
}

unsafe fn get_us(
    path: Text,
    name: Text,
    ty: *mut u32,
    data: LPVOID,
    bytes: *mut u32,
    ignore_user: BOOL,
    fallback: LPCVOID,
    fallback_size: u32,
) -> u32 {
    if !data.is_null() && bytes.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    let mode = Mode::Open {
        ignore_user: ignore_user != 0,
    };
    match UserKey::open(path, KEY_QUERY_VALUE, null_mut(), mode) {
        Ok(key) => query_us(
            &key,
            name,
            ty,
            data,
            bytes,
            ignore_user,
            fallback,
            fallback_size,
        ),
        Err(ERROR_FILE_NOT_FOUND | ERROR_PATH_NOT_FOUND)
            if !fallback.is_null() && fallback_size != 0 =>
        {
            if bad_output(bytes) {
                return ERROR_NOACCESS;
            }
            let capacity = if data.is_null() {
                0
            } else {
                bytes.read_unaligned()
            };
            copy_default(data, bytes, capacity, fallback, fallback_size)
        }
        Err(rc) => rc,
    }
}

pub unsafe extern "win64" fn SHRegGetUSValueA(
    path: LPCSTR,
    name: LPCSTR,
    ty: *mut u32,
    data: LPVOID,
    bytes: *mut u32,
    ignore_user: BOOL,
    fallback: LPCVOID,
    fallback_size: u32,
) -> u32 {
    get_us(
        Text::Ansi(path),
        Text::Ansi(name),
        ty,
        data,
        bytes,
        ignore_user,
        fallback,
        fallback_size,
    )
}

pub unsafe extern "win64" fn SHRegGetUSValueW(
    path: LPCWSTR,
    name: LPCWSTR,
    ty: *mut u32,
    data: LPVOID,
    bytes: *mut u32,
    ignore_user: BOOL,
    fallback: LPCVOID,
    fallback_size: u32,
) -> u32 {
    // A no-output call is explicitly a no-op in the wide API. See Wine's
    // dlls/shlwapi/tests/shreg.c, test_SHRegGetUSValueW.
    if ty.is_null() && data.is_null() && bytes.is_null() {
        return ERROR_SUCCESS;
    }
    get_us(
        Text::Wide(path),
        Text::Wide(name),
        ty,
        data,
        bytes,
        ignore_user,
        fallback,
        fallback_size,
    )
}

unsafe fn get_bool(path: Text, name: Text, ignore_user: BOOL, fallback: BOOL) -> BOOL {
    let mut buf = [0u8; 20];
    let mut ty = 0;
    let mut bytes = match name {
        Text::Ansi(_) => 9,
        Text::Wide(_) => 18,
    };
    if get_us(
        path,
        name,
        &mut ty,
        buf.as_mut_ptr().cast(),
        &mut bytes,
        ignore_user,
        null(),
        0,
    ) != ERROR_SUCCESS
    {
        return fallback;
    }
    match ty {
        REG_DWORD if bytes == 4 => (u32::from_le_bytes(buf[..4].try_into().unwrap()) != 0) as BOOL,
        REG_BINARY if bytes == 1 => (buf[0] != 0) as BOOL,
        REG_SZ => {
            let text = match name {
                Text::Ansi(_) => {
                    String::from_utf8_lossy(buf.split(|b| *b == 0).next().unwrap()).into_owned()
                }
                Text::Wide(_) => {
                    let units: Vec<u16> = buf
                        .chunks_exact(2)
                        .map(|p| u16::from_le_bytes([p[0], p[1]]))
                        .take_while(|u| *u != 0)
                        .collect();
                    String::from_utf16_lossy(&units)
                }
            };
            if text.eq_ignore_ascii_case("yes") || text.eq_ignore_ascii_case("true") {
                TRUE
            } else if text.eq_ignore_ascii_case("no") || text.eq_ignore_ascii_case("false") {
                FALSE
            } else {
                fallback
            }
        }
        _ => FALSE,
    }
}

pub unsafe extern "win64" fn SHRegGetBoolUSValueA(
    path: LPCSTR,
    name: LPCSTR,
    ignore_user: BOOL,
    fallback: BOOL,
) -> BOOL {
    get_bool(Text::Ansi(path), Text::Ansi(name), ignore_user, fallback)
}

pub unsafe extern "win64" fn SHRegGetBoolUSValueW(
    path: LPCWSTR,
    name: LPCWSTR,
    ignore_user: BOOL,
    fallback: BOOL,
) -> BOOL {
    get_bool(Text::Wide(path), Text::Wide(name), ignore_user, fallback)
}

unsafe fn write_us(
    key: &UserKey,
    name: Text,
    ty: u32,
    data: LPCVOID,
    bytes: u32,
    flags: u32,
) -> u32 {
    if flags == 0 || flags & !0xf != 0 || (bytes != 0 && data.is_null()) {
        return ERROR_INVALID_PARAMETER;
    }
    if !key.allows(KEY_SET_VALUE) {
        return ERROR_ACCESS_DENIED;
    }
    if bytes > MAX_VALUE_BYTES {
        return ERROR_NOT_ENOUGH_MEMORY;
    }
    if bytes != 0 && IsBadReadPtr(data, bytes as usize) != 0 {
        return ERROR_NOACCESS;
    }
    if let Err(rc) = name.len() {
        return rc;
    }
    for (hive, conditional, force) in [
        (&key.user, SET_USER, FORCE_USER),
        (&key.machine, SET_MACHINE, FORCE_MACHINE),
    ] {
        if flags & (conditional | force) == 0 {
            continue;
        }
        let handle = match hive.open(key.access, true) {
            Ok(h) => h,
            Err(rc) => return rc,
        };
        if flags & force == 0 {
            let mut size = 0;
            match name.query(handle, null_mut(), null_mut(), &mut size) {
                ERROR_SUCCESS => continue,
                ERROR_FILE_NOT_FOUND => {}
                rc => return rc,
            }
        }
        let rc = name.write(handle, ty, data, bytes);
        if rc != ERROR_SUCCESS {
            return rc;
        }
    }
    ERROR_SUCCESS
}

unsafe fn write_handle(
    key: HANDLE,
    name: Text,
    ty: u32,
    data: LPCVOID,
    bytes: u32,
    flags: u32,
) -> u32 {
    match UserKey::lookup(key) {
        Ok(key) => write_us(&key, name, ty, data, bytes, flags),
        Err(rc) => rc,
    }
}

pub unsafe extern "win64" fn SHRegWriteUSValueA(
    key: HANDLE,
    name: LPCSTR,
    ty: u32,
    data: LPCVOID,
    bytes: u32,
    flags: u32,
) -> u32 {
    write_handle(key, Text::Ansi(name), ty, data, bytes, flags)
}

pub unsafe extern "win64" fn SHRegWriteUSValueW(
    key: HANDLE,
    name: LPCWSTR,
    ty: u32,
    data: LPCVOID,
    bytes: u32,
    flags: u32,
) -> u32 {
    write_handle(key, Text::Wide(name), ty, data, bytes, flags)
}

unsafe fn set_us(path: Text, name: Text, ty: u32, data: LPCVOID, bytes: u32, flags: u32) -> u32 {
    if data.is_null() {
        return ERROR_INVALID_FUNCTION;
    }
    let mode = Mode::Open {
        ignore_user: flags & (SET_USER | FORCE_USER) == 0,
    };
    match UserKey::open(path, KEY_ALL_ACCESS, null_mut(), mode) {
        Ok(key) => write_us(&key, name, ty, data, bytes, flags),
        Err(rc) => rc,
    }
}

pub unsafe extern "win64" fn SHRegSetUSValueA(
    path: LPCSTR,
    name: LPCSTR,
    ty: u32,
    data: LPCVOID,
    bytes: u32,
    flags: u32,
) -> u32 {
    set_us(Text::Ansi(path), Text::Ansi(name), ty, data, bytes, flags)
}

pub unsafe extern "win64" fn SHRegSetUSValueW(
    path: LPCWSTR,
    name: LPCWSTR,
    ty: u32,
    data: LPCVOID,
    bytes: u32,
    flags: u32,
) -> u32 {
    set_us(Text::Wide(path), Text::Wide(name), ty, data, bytes, flags)
}

// SHREGENUM_DEFAULT enumerates one hive, preferring the open user key.
// The SDK reserves SHREGENUM_BOTH, and Wine returns ERROR_INVALID_FUNCTION.
fn enumerate(key: HANDLE, flags: u32, access: u32, f: impl FnOnce(HANDLE) -> i32) -> u32 {
    let key = match UserKey::lookup(key) {
        Ok(key) => key,
        Err(rc) => return rc,
    };
    if !key.allows(access) {
        return ERROR_ACCESS_DENIED;
    }
    let branch = match flags {
        0 => key.user.get().or_else(|| key.machine.get()),
        USER => key.user.get(),
        MACHINE => key.machine.get(),
        _ => None,
    };
    match branch {
        Some(h) => f(h) as u32,
        None => ERROR_INVALID_FUNCTION,
    }
}

unsafe fn bad_buffer<T>(buffer: *mut T, count: *mut u32) -> bool {
    if bad_output(count) {
        return true;
    }
    !buffer.is_null()
        && !count.is_null()
        && IsBadWritePtr(
            buffer.cast(),
            count.read_unaligned() as usize * std::mem::size_of::<T>(),
        ) != 0
}

pub unsafe extern "win64" fn SHRegEnumUSKeyA(
    key: HANDLE,
    index: u32,
    name: LPSTR,
    chars: *mut u32,
    flags: u32,
) -> u32 {
    if bad_buffer(name, chars) {
        return ERROR_NOACCESS;
    }
    enumerate(key, flags, KEY_ENUMERATE_SUB_KEYS, |h| {
        shcore::SHEnumKeyExA(h, index, name, chars)
    })
}

pub unsafe extern "win64" fn SHRegEnumUSKeyW(
    key: HANDLE,
    index: u32,
    name: LPWSTR,
    chars: *mut u32,
    flags: u32,
) -> u32 {
    if bad_buffer(name, chars) {
        return ERROR_NOACCESS;
    }
    enumerate(key, flags, KEY_ENUMERATE_SUB_KEYS, |h| {
        shcore::SHEnumKeyExW(h, index, name, chars)
    })
}

pub unsafe extern "win64" fn SHRegEnumUSValueA(
    key: HANDLE,
    index: u32,
    name: LPSTR,
    chars: *mut u32,
    ty: *mut u32,
    data: LPVOID,
    bytes: *mut u32,
    flags: u32,
) -> u32 {
    if bad_buffer(name, chars) || bad_output(ty) || bad_buffer(data.cast::<u8>(), bytes) {
        return ERROR_NOACCESS;
    }
    enumerate(key, flags, KEY_QUERY_VALUE, |h| {
        shcore::SHEnumValueA(h, index, name, chars, ty, data, bytes)
    })
}

pub unsafe extern "win64" fn SHRegEnumUSValueW(
    key: HANDLE,
    index: u32,
    name: LPWSTR,
    chars: *mut u32,
    ty: *mut u32,
    data: LPVOID,
    bytes: *mut u32,
    flags: u32,
) -> u32 {
    if bad_buffer(name, chars) || bad_output(ty) || bad_buffer(data.cast::<u8>(), bytes) {
        return ERROR_NOACCESS;
    }
    enumerate(key, flags, KEY_QUERY_VALUE, |h| {
        shcore::SHEnumValueW(h, index, name, chars, ty, data, bytes)
    })
}

pub unsafe extern "win64" fn SHRegQueryInfoUSKeyA(
    key: HANDLE,
    subkeys: *mut u32,
    max_subkey: *mut u32,
    values: *mut u32,
    max_name: *mut u32,
    flags: u32,
) -> u32 {
    if [subkeys, max_subkey, values, max_name]
        .into_iter()
        .any(|p| bad_output(p))
    {
        return ERROR_NOACCESS;
    }
    enumerate(key, flags, KEY_QUERY_VALUE, |h| {
        shcore::SHQueryInfoKeyA(h, subkeys, max_subkey, values, max_name)
    })
}

pub unsafe extern "win64" fn SHRegQueryInfoUSKeyW(
    key: HANDLE,
    subkeys: *mut u32,
    max_subkey: *mut u32,
    values: *mut u32,
    max_name: *mut u32,
    flags: u32,
) -> u32 {
    if [subkeys, max_subkey, values, max_name]
        .into_iter()
        .any(|p| bad_output(p))
    {
        return ERROR_NOACCESS;
    }
    enumerate(key, flags, KEY_QUERY_VALUE, |h| {
        shcore::SHQueryInfoKeyW(h, subkeys, max_subkey, values, max_name)
    })
}

unsafe fn delete_us(key: HANDLE, name: Text, flags: u32, subkey: bool) -> u32 {
    let key = match UserKey::lookup(key) {
        Ok(key) => key,
        Err(rc) => return rc,
    };
    if !key.allows(KEY_SET_VALUE) {
        return ERROR_ACCESS_DENIED;
    }
    let mut name = match name.wide() {
        Ok(name) => name,
        Err(rc) => return rc,
    };
    // Never let an empty relative path delete the base of a HUSKEY.
    // A null value name, however, refers to its unnamed value.
    if subkey && name.is_empty() {
        return ERROR_INVALID_PARAMETER;
    }
    name.push(0);
    let delete = |hive: &Hive| {
        let Some(h) = hive.get() else {
            return ERROR_FILE_NOT_FOUND;
        };
        if subkey {
            shcore::SHDeleteEmptyKeyW(h, name.as_ptr())
        } else {
            reg::RegDeleteValueW(h, name.as_ptr())
        }
    };
    match flags {
        USER => delete(&key.user),
        MACHINE => delete(&key.machine),
        0 => match delete(&key.user) {
            ERROR_FILE_NOT_FOUND => delete(&key.machine),
            rc => rc,
        },
        BOTH => {
            let user = delete(&key.user);
            let machine = delete(&key.machine);
            // A missing copy does not invalidate deletion of the other.
            match (user, machine) {
                (ERROR_FILE_NOT_FOUND, rc) | (ERROR_SUCCESS, rc) if rc != ERROR_FILE_NOT_FOUND => {
                    rc
                }
                (rc, _) => rc,
            }
        }
        _ => ERROR_INVALID_PARAMETER,
    }
}

pub unsafe extern "win64" fn SHRegDeleteUSValueA(key: HANDLE, name: LPCSTR, flags: u32) -> u32 {
    delete_us(key, Text::Ansi(name), flags, false)
}

pub unsafe extern "win64" fn SHRegDeleteUSValueW(key: HANDLE, name: LPCWSTR, flags: u32) -> u32 {
    delete_us(key, Text::Wide(name), flags, false)
}

pub unsafe extern "win64" fn SHRegDeleteEmptyUSKeyA(
    key: HANDLE,
    subkey: LPCSTR,
    flags: u32,
) -> u32 {
    delete_us(key, Text::Ansi(subkey), flags, true)
}

pub unsafe extern "win64" fn SHRegDeleteEmptyUSKeyW(
    key: HANDLE,
    subkey: LPCWSTR,
    flags: u32,
) -> u32 {
    delete_us(key, Text::Wide(subkey), flags, true)
}

fn hresult(rc: u32) -> HRESULT {
    if rc == ERROR_SUCCESS {
        S_OK
    } else {
        (0x8007_0000 | (rc & 0xffff)) as HRESULT
    }
}

unsafe fn clsid_key(
    guid: *const u8,
    suffix: Text,
    user: BOOL,
    create: BOOL,
    out: *mut HANDLE,
) -> HRESULT {
    if out.is_null() || bad_output(out) {
        return E_POINTER;
    }
    out.write_unaligned(null_mut());
    if guid.is_null() || IsBadReadPtr(guid.cast(), 16) != 0 {
        return E_POINTER;
    }
    let mut id = [0u16; 39];
    if shlwapi::SHStringFromGUIDW(guid, id.as_mut_ptr(), 39) != 39 {
        return E_INVALIDARG;
    }
    let mut path: Vec<u16> = r"Software\Microsoft\Windows\CurrentVersion\Explorer\CLSID\"
        .encode_utf16()
        .collect();
    path.extend_from_slice(&id[..38]);
    match suffix.wide() {
        Ok(s) if !s.is_empty() => {
            path.push(b'\\' as u16);
            path.extend_from_slice(&s);
        }
        Ok(_) => {}
        Err(rc) => return hresult(rc),
    }
    if path.len() > 0x7fff {
        return E_INVALIDARG;
    }
    path.push(0);
    let root = if user != 0 { HKCU } else { HKCR } as HANDLE;
    let rc = if create != 0 {
        reg::RegCreateKeyW(root, path.as_ptr(), out)
    } else {
        reg::RegOpenKeyExW(root, path.as_ptr(), 0, KEY_READ, out)
    };
    hresult(rc)
}

pub unsafe extern "win64" fn SHRegGetCLSIDKeyA(
    guid: *const u8,
    suffix: LPCSTR,
    user: BOOL,
    create: BOOL,
    out: *mut HANDLE,
) -> HRESULT {
    clsid_key(guid, Text::Ansi(suffix), user, create, out)
}

pub unsafe extern "win64" fn SHRegGetCLSIDKeyW(
    guid: *const u8,
    suffix: LPCWSTR,
    user: BOOL,
    create: BOOL,
    out: *mut HANDLE,
) -> HRESULT {
    clsid_key(guid, Text::Wide(suffix), user, create, out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::strings::{from_wide, to_wide_z};
    use std::sync::atomic::{AtomicUsize, Ordering};

    struct TestKey {
        wide: Vec<u16>,
        narrow: Vec<u8>,
    }

    impl TestKey {
        fn new() -> Self {
            static NEXT: AtomicUsize = AtomicUsize::new(0);
            let path = format!(
                r"Software\SHLWAPI.USKey.{}.{}",
                std::process::id(),
                NEXT.fetch_add(1, Ordering::Relaxed)
            );
            Self {
                wide: to_wide_z(&path),
                narrow: format!("{path}\0").into_bytes(),
            }
        }

        unsafe fn create(&self, flags: u32) -> HANDLE {
            let mut h = null_mut();
            assert_eq!(
                SHRegCreateUSKeyW(
                    self.wide.as_ptr(),
                    KEY_ALL_ACCESS,
                    null_mut(),
                    &mut h,
                    flags
                ),
                ERROR_SUCCESS
            );
            assert!(!h.is_null());
            h
        }

        unsafe fn read(&self, ignore_user: BOOL) -> u32 {
            let (mut ty, mut value, mut len) = (0, 0u32, 4);
            assert_eq!(
                SHRegGetUSValueA(
                    self.narrow.as_ptr(),
                    b"test\0".as_ptr(),
                    &mut ty,
                    (&mut value as *mut u32).cast(),
                    &mut len,
                    ignore_user,
                    null(),
                    0
                ),
                ERROR_SUCCESS
            );
            assert_eq!((ty, len), (REG_DWORD, 4));
            value
        }
    }

    impl Drop for TestKey {
        fn drop(&mut self) {
            unsafe {
                reg::RegDeleteTreeW(HKCU as HANDLE, self.wide.as_ptr());
                reg::RegDeleteTreeW(HKLM as HANDLE, self.wide.as_ptr());
            }
        }
    }

    unsafe fn write_dword(h: HANDLE, value: u32, flags: u32) -> u32 {
        SHRegWriteUSValueW(
            h,
            to_wide_z("Test").as_ptr(),
            REG_DWORD,
            (&value as *const u32).cast(),
            4,
            flags,
        )
    }

    #[test]
    fn open_create_close_validate_outputs_and_handle_kind() {
        unsafe {
            let path = TestKey::new();
            let mut out = [0xcc_u8; 10];
            let result = out.as_mut_ptr().add(1).cast::<HANDLE>();
            assert_eq!(
                SHRegCreateUSKeyW(
                    path.wide.as_ptr(),
                    KEY_ALL_ACCESS,
                    null_mut(),
                    null_mut(),
                    FORCE_USER
                ),
                ERROR_INVALID_PARAMETER
            );
            assert_eq!(SHRegCloseUSKey(null_mut()), ERROR_INVALID_PARAMETER);
            assert_eq!(
                SHRegOpenUSKeyA(
                    path.narrow.as_ptr(),
                    KEY_QUERY_VALUE,
                    null_mut(),
                    result,
                    FALSE
                ),
                ERROR_FILE_NOT_FOUND
            );
            assert!(result.read_unaligned().is_null());
            assert_eq!(
                SHRegCreateUSKeyA(
                    path.narrow.as_ptr(),
                    KEY_ALL_ACCESS,
                    null_mut(),
                    result,
                    0x40
                ),
                ERROR_INVALID_PARAMETER
            );
            assert!(result.read_unaligned().is_null());
            assert_eq!(
                SHRegCreateUSKeyA(
                    path.narrow.as_ptr(),
                    KEY_ALL_ACCESS,
                    null_mut(),
                    result,
                    FORCE_USER
                ),
                ERROR_SUCCESS
            );
            let h = result.read_unaligned();
            assert_eq!((out[0], out[9]), (0xcc, 0xcc));
            assert_eq!(
                SHRegOpenUSKeyW(path.wide.as_ptr(), KEY_READ, null_mut(), result, TRUE),
                ERROR_FILE_NOT_FOUND
            );
            assert!(result.read_unaligned().is_null());
            assert_eq!(SHRegCloseUSKey(h), ERROR_SUCCESS);
            assert_eq!(SHRegCloseUSKey(h), ERROR_INVALID_HANDLE);
            let mut ordinary = null_mut();
            assert_eq!(
                reg::RegOpenKeyExW(
                    HKCU as HANDLE,
                    path.wide.as_ptr(),
                    0,
                    KEY_READ,
                    &mut ordinary
                ),
                ERROR_SUCCESS
            );
            assert_eq!(SHRegCloseUSKey(ordinary), ERROR_INVALID_HANDLE);
            assert_eq!(reg::RegCloseKey(ordinary), ERROR_SUCCESS);
            assert_eq!(
                SHRegGetUSValueW(
                    path.wide.as_ptr(),
                    null(),
                    null_mut(),
                    null_mut(),
                    null_mut(),
                    TRUE,
                    null(),
                    0
                ),
                ERROR_SUCCESS
            );
        }
    }

    #[test]
    fn conditional_writes_preserve_machine_data_and_allow_user_overrides() {
        unsafe {
            let path = TestKey::new();
            let h = path.create(FORCE_MACHINE);
            assert_eq!(write_dword(h, 9, SET_MACHINE), ERROR_SUCCESS);
            assert_eq!(path.read(FALSE), 9);
            assert_eq!(write_dword(h, 7, FORCE_USER | SET_MACHINE), ERROR_SUCCESS);
            assert_eq!((path.read(FALSE), path.read(TRUE)), (7, 9));
            assert_eq!(write_dword(h, 11, SET_USER), ERROR_SUCCESS);
            assert_eq!(path.read(FALSE), 7);
            let value = 42u32;
            assert_eq!(
                SHRegSetUSValueA(
                    path.narrow.as_ptr(),
                    b"Test\0".as_ptr(),
                    REG_DWORD,
                    (&value as *const u32).cast(),
                    4,
                    FORCE_MACHINE
                ),
                ERROR_SUCCESS
            );
            assert_eq!((path.read(FALSE), path.read(TRUE)), (7, 42));
            assert_eq!(SHRegDeleteUSValueA(h, b"test\0".as_ptr(), 0), ERROR_SUCCESS);
            assert_eq!(path.read(FALSE), 42);
            assert_eq!(
                SHRegDeleteUSValueW(h, to_wide_z("test").as_ptr(), 0),
                ERROR_SUCCESS
            );
            assert_eq!(
                SHRegDeleteUSValueA(h, b"test\0".as_ptr(), BOTH),
                ERROR_FILE_NOT_FOUND
            );
            assert_eq!(write_dword(h, 1, FORCE_USER | FORCE_MACHINE), ERROR_SUCCESS);
            assert_eq!(
                SHRegDeleteUSValueA(h, b"test\0".as_ptr(), BOTH),
                ERROR_SUCCESS
            );
            assert_eq!(SHRegCloseUSKey(h), ERROR_SUCCESS);
        }
    }

    #[test]
    fn relative_keys_keep_their_base_after_close_and_preserve_restricted_access() {
        unsafe {
            let path = TestKey::new();
            let parent = path.create(FORCE_USER);
            let mut child = null_mut();
            assert_eq!(
                SHRegCreateUSKeyW(
                    to_wide_z("Child").as_ptr(),
                    KEY_ALL_ACCESS,
                    parent,
                    &mut child,
                    FORCE_USER
                ),
                ERROR_SUCCESS
            );
            assert_eq!(SHRegCloseUSKey(parent), ERROR_SUCCESS);
            assert_eq!(write_dword(child, 13, FORCE_MACHINE), ERROR_SUCCESS);
            assert_eq!(SHRegCloseUSKey(child), ERROR_SUCCESS);
            let mut reopened = null_mut();
            assert_eq!(
                SHRegOpenUSKeyW(
                    path.wide.as_ptr(),
                    KEY_READ,
                    null_mut(),
                    &mut reopened,
                    FALSE
                ),
                ERROR_SUCCESS
            );
            let mut query_only = null_mut();
            assert_eq!(
                SHRegOpenUSKeyA(
                    b"child\0".as_ptr(),
                    KEY_QUERY_VALUE,
                    reopened,
                    &mut query_only,
                    TRUE
                ),
                ERROR_SUCCESS
            );
            assert_eq!(SHRegCloseUSKey(reopened), ERROR_SUCCESS);
            assert_eq!(write_dword(query_only, 88, FORCE_USER), ERROR_ACCESS_DENIED);
            assert_eq!(
                SHRegDeleteUSValueA(query_only, b"Test\0".as_ptr(), MACHINE),
                ERROR_ACCESS_DENIED
            );
            let (mut value, mut bytes) = (0_u32, 4);
            assert_eq!(
                SHRegQueryUSValueW(
                    query_only,
                    to_wide_z("test").as_ptr(),
                    null_mut(),
                    (&mut value as *mut u32).cast(),
                    &mut bytes,
                    TRUE,
                    null(),
                    0
                ),
                ERROR_SUCCESS
            );
            assert_eq!(value, 13);
            assert_eq!(SHRegCloseUSKey(query_only), ERROR_SUCCESS);
        }
    }

    #[test]
    fn packed_size_probes_and_short_reads_keep_the_preferred_value() {
        unsafe {
            let path = TestKey::new();
            let h = path.create(FORCE_USER | SET_MACHINE);
            let name = b"Mode\0".as_ptr();
            let wide_name = to_wide_z("mode");
            assert_eq!(
                SHRegWriteUSValueA(h, name, REG_SZ, b"first\0".as_ptr().cast(), 6, FORCE_USER),
                ERROR_SUCCESS
            );
            assert_eq!(
                SHRegWriteUSValueA(h, name, REG_SZ, b"x\0".as_ptr().cast(), 2, FORCE_MACHINE),
                ERROR_SUCCESS
            );
            let mut packed = [0xcc_u8; 11];
            let ty = packed.as_mut_ptr().add(1).cast::<u32>();
            let bytes = packed.as_mut_ptr().add(6).cast::<u32>();
            assert_eq!(
                SHRegGetUSValueW(
                    path.wide.as_ptr(),
                    wide_name.as_ptr(),
                    ty,
                    null_mut(),
                    bytes,
                    FALSE,
                    null(),
                    0
                ),
                ERROR_SUCCESS
            );
            assert_eq!((ty.read_unaligned(), bytes.read_unaligned()), (REG_SZ, 12));
            let mut buf = [0xdd_u8; 14];
            let data = buf.as_mut_ptr().add(1).cast();
            bytes.write_unaligned(4);
            assert_eq!(
                SHRegQueryUSValueW(h, wide_name.as_ptr(), ty, data, bytes, FALSE, null(), 0),
                ERROR_MORE_DATA
            );
            assert_eq!(bytes.read_unaligned(), 12);
            assert_eq!(buf, [0xdd; 14]);
            assert_eq!(
                SHRegQueryUSValueW(h, wide_name.as_ptr(), ty, data, bytes, FALSE, null(), 0),
                ERROR_SUCCESS
            );
            assert_eq!(from_wide(data.cast()), "first");
            assert_eq!((buf[0], buf[13]), (0xdd, 0xdd));
            assert_eq!((packed[0], packed[5], packed[10]), (0xcc, 0xcc, 0xcc));
            assert_eq!(
                SHRegQueryUSValueA(h, name, ty, null_mut(), bytes, TRUE, null(), 0),
                ERROR_SUCCESS
            );
            assert_eq!(bytes.read_unaligned(), 2);
            assert_eq!(SHRegCloseUSKey(h), ERROR_SUCCESS);
        }
    }

    #[test]
    fn missing_values_use_overlapping_defaults_and_report_probe_sizes() {
        unsafe {
            let path = TestKey::new();
            let (mut ty, mut bytes) = (REG_BINARY, 0);
            let mut buf = *b"abcd----";
            let fallback = buf.as_ptr().cast();
            assert_eq!(
                SHRegGetUSValueA(
                    path.narrow.as_ptr(),
                    null(),
                    &mut ty,
                    null_mut(),
                    &mut bytes,
                    FALSE,
                    fallback,
                    4
                ),
                ERROR_SUCCESS
            );
            assert_eq!((ty, bytes), (REG_BINARY, 4));
            let h = path.create(SET_USER);
            bytes = 3;
            assert_eq!(
                SHRegQueryUSValueA(
                    h,
                    null(),
                    &mut ty,
                    buf.as_mut_ptr().add(1).cast(),
                    &mut bytes,
                    FALSE,
                    fallback,
                    4
                ),
                ERROR_SUCCESS
            );
            assert_eq!((buf, ty, bytes), (*b"aabc----", REG_BINARY, 3));
            assert_eq!(
                SHRegQueryUSValueA(h, null(), &mut ty, null_mut(), &mut bytes, FALSE, null(), 0),
                ERROR_FILE_NOT_FOUND
            );
            assert_eq!(SHRegCloseUSKey(h), ERROR_SUCCESS);
        }
    }

    #[test]
    fn bool_conversion_handles_both_encodings_and_typed_values() {
        unsafe {
            let path = TestKey::new();
            let h = path.create(FORCE_USER | FORCE_MACHINE);
            let name = b"test\0".as_ptr();
            let wide = to_wide_z("TEST");
            assert_eq!(
                SHRegWriteUSValueA(h, name, REG_SZ, b"YeS\0".as_ptr().cast(), 4, FORCE_USER),
                0
            );
            let no = to_wide_z("fALse");
            assert_eq!(
                SHRegSetUSValueW(
                    path.wide.as_ptr(),
                    wide.as_ptr(),
                    REG_SZ,
                    no.as_ptr().cast(),
                    12,
                    FORCE_MACHINE
                ),
                0
            );
            assert_eq!(
                SHRegGetBoolUSValueW(path.wide.as_ptr(), wide.as_ptr(), FALSE, FALSE),
                TRUE
            );
            assert_eq!(
                SHRegGetBoolUSValueA(path.narrow.as_ptr(), name, TRUE, TRUE),
                FALSE
            );
            assert_eq!(
                SHRegWriteUSValueA(h, name, REG_SZ, b"maybe\0".as_ptr().cast(), 6, FORCE_USER),
                0
            );
            assert_eq!(
                SHRegGetBoolUSValueA(path.narrow.as_ptr(), name, FALSE, TRUE),
                TRUE
            );
            assert_eq!(
                SHRegGetBoolUSValueA(path.narrow.as_ptr(), name, FALSE, FALSE),
                FALSE
            );
            assert_eq!(write_dword(h, 0, FORCE_USER), 0);
            assert_eq!(
                SHRegGetBoolUSValueW(path.wide.as_ptr(), wide.as_ptr(), FALSE, TRUE),
                FALSE
            );
            assert_eq!(
                SHRegWriteUSValueA(
                    h,
                    name,
                    REG_BINARY,
                    [0x80_u8].as_ptr().cast(),
                    1,
                    FORCE_USER
                ),
                0
            );
            assert_eq!(
                SHRegGetBoolUSValueA(path.narrow.as_ptr(), name, FALSE, FALSE),
                TRUE
            );
            assert_eq!(
                SHRegWriteUSValueA(h, name, REG_BINARY, [1u8, 1].as_ptr().cast(), 2, FORCE_USER),
                0
            );
            assert_eq!(
                SHRegGetBoolUSValueA(path.narrow.as_ptr(), name, FALSE, TRUE),
                FALSE
            );
            assert_eq!(
                SHRegGetBoolUSValueA(path.narrow.as_ptr(), null(), FALSE, TRUE),
                TRUE
            );
            assert_eq!(SHRegCloseUSKey(h), 0);
        }
    }

    #[test]
    fn enum_and_query_info_select_one_branch_and_respect_short_buffers() {
        unsafe {
            let path = TestKey::new();
            let h = path.create(SET_USER | SET_MACHINE);
            let mut child = null_mut();
            assert_eq!(
                SHRegCreateUSKeyA(b"Local\0".as_ptr(), KEY_READ, h, &mut child, FORCE_USER),
                0
            );
            assert_eq!(SHRegCloseUSKey(child), 0);
            assert_eq!(
                SHRegCreateUSKeyA(b"Shared\0".as_ptr(), KEY_READ, h, &mut child, FORCE_MACHINE),
                0
            );
            assert_eq!(SHRegCloseUSKey(child), 0);
            assert_eq!(write_dword(h, 0x1122_3344, FORCE_USER), 0);
            assert_eq!(
                SHRegWriteUSValueA(
                    h,
                    b"Wide\0".as_ptr(),
                    REG_SZ,
                    b"text\0".as_ptr().cast(),
                    5,
                    FORCE_MACHINE
                ),
                0
            );
            let (mut count, mut width, mut num, mut max) = (0, 0, 0, 0);
            assert_eq!(
                SHRegQueryInfoUSKeyA(h, &mut count, &mut width, &mut num, &mut max, 0),
                0
            );
            assert_eq!((count, width, num, max), (1, 5, 1, 4));
            assert_eq!(
                SHRegQueryInfoUSKeyW(h, &mut count, &mut width, &mut num, &mut max, MACHINE),
                0
            );
            assert_eq!((count, width, num, max), (1, 6, 1, 4));
            assert_eq!(
                SHRegQueryInfoUSKeyW(h, &mut count, &mut width, &mut num, &mut max, BOTH),
                ERROR_INVALID_FUNCTION
            );
            let mut name = [0xcc_u8; 21];
            let wide = name.as_mut_ptr().add(1).cast::<u16>();
            let mut chars = 5;
            assert_eq!(
                SHRegEnumUSKeyA(h, 0, name.as_mut_ptr(), &mut chars, 0),
                ERROR_MORE_DATA
            );
            assert_eq!(name, [0xcc; 21]);
            chars = 10;
            assert_eq!(SHRegEnumUSKeyW(h, 0, wide, &mut chars, MACHINE), 0);
            assert_eq!((from_wide(wide), chars), ("Shared".to_string(), 6));
            chars = 10;
            assert_eq!(
                SHRegEnumUSKeyA(h, 0, name.as_mut_ptr(), &mut chars, USER),
                0
            );
            assert_eq!((&name[..6], chars), (&b"Local\0"[..], 5));
            assert_eq!(
                SHRegEnumUSKeyA(h, 1, name.as_mut_ptr(), &mut chars, 0),
                ERROR_NO_MORE_ITEMS
            );
            let mut data = [0xdd_u8; 14];
            let ptr = data.as_mut_ptr().add(1).cast();
            chars = 10;
            let (mut ty, mut bytes) = (0, 12);
            assert_eq!(
                SHRegEnumUSValueW(h, 0, wide, &mut chars, &mut ty, ptr, &mut bytes, MACHINE),
                0
            );
            assert_eq!((chars, ty, bytes), (4, REG_SZ, 10));
            assert_eq!(
                (from_wide(wide), from_wide(ptr.cast())),
                ("Wide".to_string(), "text".to_string())
            );
            chars = 10;
            bytes = 12;
            assert_eq!(
                SHRegEnumUSValueA(
                    h,
                    0,
                    name.as_mut_ptr(),
                    &mut chars,
                    &mut ty,
                    ptr,
                    &mut bytes,
                    0
                ),
                0
            );
            assert_eq!(
                (&name[..5], chars, ty, bytes),
                (&b"Test\0"[..], 4, REG_DWORD, 4)
            );
            assert_eq!(&data[..5], &[0xdd, 0x44, 0x33, 0x22, 0x11]);
            assert_eq!(SHRegCloseUSKey(h), 0);
        }
    }

    #[test]
    fn deleting_empty_children_does_not_remove_an_open_parent_or_descendants() {
        unsafe {
            let path = TestKey::new();
            let h = path.create(SET_USER | SET_MACHINE);
            let mut child = null_mut();
            assert_eq!(
                SHRegCreateUSKeyA(
                    b"Child\\Grandchild\0".as_ptr(),
                    KEY_READ,
                    h,
                    &mut child,
                    FORCE_USER
                ),
                0
            );
            assert_eq!(SHRegCloseUSKey(child), 0);
            let sub = to_wide_z("Child");
            assert_eq!(SHRegDeleteEmptyUSKeyW(h, sub.as_ptr(), USER), 1020); // ERROR_KEY_HAS_CHILDREN
            assert_eq!(
                SHRegDeleteEmptyUSKeyW(h, null(), 0),
                ERROR_INVALID_PARAMETER
            );
            assert_eq!(
                SHRegDeleteEmptyUSKeyA(h, b"\0".as_ptr(), MACHINE),
                ERROR_INVALID_PARAMETER
            );
            assert_eq!(
                SHRegDeleteEmptyUSKeyA(h, b"Child\\Grandchild\0".as_ptr(), 0),
                0
            );
            assert_eq!(SHRegDeleteEmptyUSKeyW(h, sub.as_ptr(), BOTH), 0);
            assert_eq!(
                SHRegDeleteEmptyUSKeyW(h, sub.as_ptr(), BOTH),
                ERROR_FILE_NOT_FOUND
            );
            assert_eq!(write_dword(h, 88, FORCE_MACHINE), 0);
            assert_eq!(path.read(TRUE), 88);
            assert_eq!(SHRegCloseUSKey(h), 0);
        }
    }

    #[test]
    fn invalid_views_and_oversized_input_fail_before_mutating_the_value() {
        unsafe {
            let path = TestKey::new();
            let h = path.create(SET_USER);
            assert_eq!(write_dword(h, 17, FORCE_USER), 0);
            let bad = std::ptr::dangling::<u8>();
            assert_eq!(
                SHRegWriteUSValueA(
                    h,
                    b"test\0".as_ptr(),
                    REG_BINARY,
                    bad.cast(),
                    u32::MAX,
                    FORCE_USER
                ),
                ERROR_NOT_ENOUGH_MEMORY
            );
            assert_eq!(
                SHRegWriteUSValueA(h, b"test\0".as_ptr(), REG_DWORD, bad.cast(), 4, FORCE_USER),
                ERROR_NOACCESS
            );
            assert_eq!(SHRegDeleteUSValueA(h, bad, 0), ERROR_NOACCESS);
            assert_eq!(
                SHRegQueryUSValueA(
                    h,
                    null(),
                    null_mut(),
                    bad.cast_mut().cast(),
                    null_mut(),
                    FALSE,
                    null(),
                    0
                ),
                ERROR_INVALID_PARAMETER
            );
            assert_eq!(write_dword(h, 55, 0), ERROR_INVALID_PARAMETER);
            assert_eq!(path.read(FALSE), 17);
            assert_eq!(SHRegCloseUSKey(h), 0);
        }
    }

    #[test]
    fn retired_registry_handles_do_not_follow_recreated_paths() {
        unsafe {
            let path = TestKey::new();
            let old = path.create(SET_USER);
            assert_eq!(write_dword(old, 17, FORCE_USER), 0);
            assert_eq!(reg::RegDeleteTreeW(HKCU as HANDLE, path.wide.as_ptr()), 0);
            let new = path.create(SET_USER);
            assert_eq!(write_dword(new, 6, FORCE_USER), 0);
            assert_eq!(write_dword(old, 19, FORCE_USER), 1018); // ERROR_KEY_DELETED
            assert_eq!(path.read(FALSE), 6);
            assert_eq!(SHRegCloseUSKey(old), 0);
            assert_eq!(SHRegCloseUSKey(new), 0);
        }
    }

    #[test]
    fn clsid_keys_use_the_selected_root_and_complete_suffix() {
        unsafe {
            let id = [
                0u8, 0x12, 0x34, 0x56, 0x78, 0xcd, 0xab, 0x10, 0xfe, 1, 2, 3, 4, 5, 6, 7, 8,
            ];
            let guid = id.as_ptr().add(1);
            let base = r"Software\Microsoft\Windows\CurrentVersion\Explorer\CLSID\{78563412-ABCD-FE10-0102-030405060708}";
            let suffix = to_wide_z("State");
            let mut key = null_mut();
            assert_eq!(
                SHRegGetCLSIDKeyA(guid, b"State\0".as_ptr(), TRUE, TRUE, &mut key),
                S_OK
            );
            assert!(!key.is_null());
            let value = 27u32;
            assert_eq!(
                reg::RegSetValueExW(key, null(), 0, REG_DWORD, (&value as *const u32).cast(), 4),
                0
            );
            assert_eq!(reg::RegCloseKey(key), 0);
            assert_eq!(
                SHRegGetCLSIDKeyW(guid, suffix.as_ptr(), FALSE, FALSE, &mut key),
                hresult(ERROR_FILE_NOT_FOUND)
            );
            assert!(key.is_null());
            assert_eq!(
                SHRegGetCLSIDKeyW(guid, suffix.as_ptr(), TRUE, FALSE, &mut key),
                S_OK
            );
            let (mut got, mut bytes) = (0u32, 4);
            assert_eq!(
                reg::RegQueryValueExW(
                    key,
                    null(),
                    null_mut(),
                    null_mut(),
                    (&mut got as *mut u32).cast(),
                    &mut bytes
                ),
                0
            );
            assert_eq!(got, value);
            assert_eq!(reg::RegCloseKey(key), 0);
            let full = to_wide_z(&format!(r"{base}\State"));
            assert_eq!(
                reg::RegOpenKeyExW(HKCU as HANDLE, full.as_ptr(), 0, KEY_READ, &mut key),
                0
            );
            assert_eq!(reg::RegCloseKey(key), 0);
            assert_eq!(
                reg::RegDeleteTreeW(HKCU as HANDLE, to_wide_z(base).as_ptr()),
                0
            );
            assert_eq!(
                SHRegGetCLSIDKeyW(null(), null(), TRUE, FALSE, &mut key),
                E_POINTER
            );
            assert!(key.is_null());
        }
    }
}
