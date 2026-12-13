//! PE32+ delay imports. Adapted from Wine 12.0-rc2 dlls/ntdll/loader.c,
//! include/delayloadhandler.h and dlls/kernel32/tests/loader.c.
//! Copyright 1995, 2003 Alexandre Julliard, 2002 Dmitry Timoshkov for
//! CodeWeavers, 2013 André Hentschel.
//! SPDX-License-Identifier: LGPL-2.1-or-later

use super::loader_info::{nul_terminated, GuestImage};
use super::{
    LdrGetProcedureAddress, LdrLoadDll, LdrUnloadDll, RtlCreateUnicodeStringFromAsciiz,
    RtlFreeUnicodeString, ANSI_STRING, STATUS_ACCESS_VIOLATION, STATUS_NO_MEMORY, STATUS_SUCCESS,
    UNICODE_STRING,
};
use crate::kernel32::memory::inaccessible;
use crate::types::{HMODULE, NTSTATUS};
use std::ffi::c_void;
use std::mem::{offset_of, size_of};
use std::ptr::{null, null_mut};
use std::sync::Mutex;

#[repr(C)]
struct DelayInfo {
    size: u32,
    pad: u32,
    descriptor: *const u32,
    thunk: *mut usize,
    dll: *const u8,
    by_name: u32,
    pad2: u32,
    api: usize, // union { LPCSTR Name; DWORD Ordinal; }
    module: HMODULE,
    unused: usize,
    error: NTSTATUS,
    pad3: u32,
}
const _: () = {
    assert!(size_of::<DelayInfo>() == 72);
    assert!(offset_of!(DelayInfo, api) == 40);
    assert!(offset_of!(DelayInfo, error) == 64);
};

struct Import {
    slot: *mut HMODULE,
    dll: *const u8,
    api: usize,
    by_name: bool,
    name_len: u16,
}

fn read_name(image: &GuestImage, rva: usize) -> Option<(*const u8, u16)> {
    let p = image.range(rva, 1)?;
    let bytes = nul_terminated::<1>(p, (image.size - rva).min(u16::MAX as usize))?;
    (!bytes.is_empty()).then_some((p as *const u8, bytes.len() as u16))
}

unsafe fn decode(image: &GuestImage, desc: *const u32, thunk: *mut usize) -> Option<Import> {
    if image.base == 0
        || desc.is_null()
        || thunk.is_null()
        || inaccessible(desc as usize, 32, false).is_some()
    {
        return None;
    }
    let [attrs, name, handle, iat, int] = desc.cast::<[u32; 5]>().read_unaligned();
    if attrs != 1 || [name, handle, iat, int].contains(&0) {
        return None;
    }
    let start = image.range(iat as usize, 8)?;
    let ofs = (thunk as usize).checked_sub(start)?;
    if ofs % 8 != 0
        || image.range((iat as usize).checked_add(ofs)?, 8)? != thunk as usize
        || inaccessible(thunk as usize, 8, true).is_some()
    {
        return None;
    }
    let entry = image.range((int as usize).checked_add(ofs)?, 8)?;
    let slot = image.range(handle as usize, 8)?;
    if inaccessible(entry, 8, false).is_some()
        || inaccessible(slot, 8, false).is_some()
        || slot.abs_diff(thunk as usize) < 8
    {
        return None;
    }
    let id = (entry as *const u64).read_unaligned();
    let (dll, _) = read_name(image, name as usize)?;
    let (api, by_name, name_len) = if id >> 63 != 0 {
        ((id as u16) as usize, false, 0)
    } else {
        if id == 0 || id > u32::MAX as u64 {
            return None;
        }
        let (p, len) = read_name(image, id as usize + 2)?;
        (p as usize, true, len)
    };
    Some(Import {
        slot: slot as *mut HMODULE,
        dll,
        api,
        by_name,
        name_len,
    })
}

// PE delay handle slots need not be aligned. Serialize only the slot
// accesses, never the module load, callback or release of a racing load.
static DELAY_SLOTS: Mutex<()> = Mutex::new(());

unsafe fn load(import: &Import) -> Result<HMODULE, NTSTATUS> {
    {
        let _guard = DELAY_SLOTS.lock().unwrap_or_else(|e| e.into_inner());
        let cached = import.slot.read_unaligned();
        if !cached.is_null() {
            return Ok(cached);
        }
    }
    if inaccessible(import.slot as usize, 8, true).is_some() {
        return Err(STATUS_ACCESS_VIOLATION);
    }
    let mut name = UNICODE_STRING {
        len: 0,
        max: 0,
        buf: null_mut(),
    };
    if RtlCreateUnicodeStringFromAsciiz(&mut name, import.dll) == 0 {
        return Err(STATUS_NO_MEMORY);
    }
    let mut module = null_mut();
    let result = LdrLoadDll(null(), null(), &name, &mut module);
    RtlFreeUnicodeString(&mut name);
    if result != STATUS_SUCCESS {
        return Err(result);
    }
    let existing = {
        let _guard = DELAY_SLOTS.lock().unwrap_or_else(|e| e.into_inner());
        if inaccessible(import.slot as usize, 8, true).is_some() {
            Err(STATUS_ACCESS_VIOLATION)
        } else {
            let cached = import.slot.read_unaligned();
            if cached.is_null() {
                import.slot.write_unaligned(module);
                return Ok(module);
            }
            Ok(cached)
        }
    };
    LdrUnloadDll(module);
    existing
}

unsafe fn resolve(import: &Import, module: HMODULE, thunk: *mut usize) -> Result<usize, NTSTATUS> {
    let mut target = null();
    let status = if import.by_name {
        let name = ANSI_STRING {
            len: import.name_len,
            max: import.name_len + 1,
            buf: import.api as *mut u8,
        };
        LdrGetProcedureAddress(module, (&name as *const ANSI_STRING).cast(), 0, &mut target)
    } else {
        LdrGetProcedureAddress(module, null(), import.api as u32, &mut target)
    };
    if status != STATUS_SUCCESS {
        return Err(status);
    }
    let _guard = DELAY_SLOTS.lock().unwrap_or_else(|e| e.into_inner());
    if inaccessible(thunk as usize, 8, true).is_some() {
        return Err(STATUS_ACCESS_VIOLATION);
    }
    thunk.write_unaligned(target as usize);
    Ok(target as usize)
}

unsafe fn failure(info: &mut DelayInfo, dll_hook: usize, system_hook: usize) -> *mut c_void {
    let (callback, arg1, arg2) = if dll_hook != 0 {
        (dll_hook, 4, info as *mut DelayInfo as u64)
    } else {
        (system_hook, info.dll as u64, info.api as u64)
    };
    if callback == 0
        || crate::is_unregistered_host_text(callback)
        || inaccessible(callback, 1, false).is_some()
    {
        return null_mut();
    }
    crate::call_guest8(callback, arg1, arg2, 0, 0, 0, 0, 0, 0) as *mut c_void
}

pub unsafe extern "win64" fn LdrResolveDelayLoadedAPI(
    base: *mut c_void,
    descriptor: *const u32,
    dll_hook: usize,
    system_hook: usize,
    thunk: *mut usize,
    flags: u32,
) -> *mut c_void {
    // Microsoft ResolveDelayLoadedAPI requires flags == 0. Synthetic
    // in-memory images may have no loader registration. Still check the
    // 32-bit RVA bounds and each mapped range in that case.
    if flags != 0 {
        return null_mut();
    }
    let Some(loader) = crate::try_loader() else {
        return null_mut();
    };
    let size = loader
        .module_image_info(base as usize)
        .map_or(u32::MAX, |x| x.0) as usize;
    let image = GuestImage {
        base: base as usize,
        size,
    };
    let Some(import) = decode(&image, descriptor, thunk) else {
        return null_mut();
    };
    let saved = crate::teb::last_error();
    let module = load(&import);
    let result = module.and_then(|handle| resolve(&import, handle, thunk));
    crate::teb::set_last_error(saved);
    let error = match result {
        Ok(ptr) => return ptr as *mut c_void,
        Err(status) => status,
    };
    let mut info = DelayInfo {
        size: size_of::<DelayInfo>() as u32,
        pad: 0,
        descriptor,
        thunk,
        dll: import.dll,
        by_name: u32::from(import.by_name),
        pad2: 0,
        api: import.api,
        module: module.unwrap_or(null_mut()),
        unused: 0,
        error,
        pad3: 0,
    };
    // A hook result is returned directly and does not patch a failed thunk.
    failure(&mut info, dll_hook, system_hook)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unaligned_delay_imports_select_by_slot_and_check_image_bounds() {
        let mut bytes = [0u8; 160];
        bytes[7..19].copy_from_slice(b"example.dll\0");
        bytes[73..81].copy_from_slice(&101u64.to_le_bytes());
        bytes[81..89].copy_from_slice(&((1u64 << 63) | 999).to_le_bytes());
        bytes[103..107].copy_from_slice(b"fun\0");
        let desc = [1, 7, 23, 41, 73, 0, 0, 0u32];
        let base = bytes.as_mut_ptr() as usize;
        let mut image = GuestImage {
            base,
            size: bytes.len(),
        };
        unsafe {
            let t = (base + 41) as *mut usize;
            let imp = decode(&image, desc.as_ptr(), t).unwrap();
            assert!(imp.by_name);
            assert_eq!(
                (imp.api, imp.name_len, imp.slot as usize),
                (base + 103, 3, base + 23)
            );
            let second = decode(&image, desc.as_ptr(), t.add(1)).unwrap();
            assert!(!second.by_name);
            assert_eq!(second.api, 999);
            assert!(decode(&image, desc.as_ptr(), t.byte_add(1)).is_none());
            assert!(decode(&image, desc.as_ptr(), t.byte_sub(8)).is_none());
            assert!(decode(&image, desc.as_ptr(), t.add(2)).is_none());
            image.size = 106;
            assert!(decode(&image, desc.as_ptr(), t).is_none());
            assert_eq!(&bytes[41..57], &[0; 16]);
            assert!(LdrResolveDelayLoadedAPI(base as *mut _, desc.as_ptr(), 0, 0, t, 1).is_null());
            assert_eq!(&bytes[41..57], &[0; 16]);
        }
    }
}
