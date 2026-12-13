//! AMD64 process identity and low-level critical-section signal paths.
//! Contracts from Wine 12.0-rc2 dlls/ntdll/{rtl,sync}.c, include/winnt.h,
//! include/ddk/ntifs.h. Copyright 1996-1998 Marcus Meissner, 1997 and
//! 1999 Alexandre Julliard, 1999-2000 Juergen Schmied and Wine contributors.
//! SPDX-License-Identifier: LGPL-2.1-or-later

use super::{
    registry::{read, writable, write},
    NtReleaseSemaphore, NtWaitForSingleObject, RtlDllShutdownInProgress, STATUS_ACCESS_VIOLATION,
    STATUS_INVALID_HANDLE, STATUS_INVALID_PARAMETER, STATUS_OBJECT_TYPE_MISMATCH, STATUS_SUCCESS,
    STATUS_TIMEOUT,
};
use crate::{
    handles,
    kernel32::process,
    teb, thread,
    types::{HANDLE, NTSTATUS},
};
use std::{
    ffi::c_void,
    ptr::null_mut,
    sync::{Condvar, Mutex},
    time::Duration,
};

pub unsafe extern "win64" fn RtlGetDeviceFamilyInfoEnum(
    version: *mut u64,
    family: *mut u32,
    form: *mut u32,
) {
    // Same Windows.Desktop / Unknown pair as the string query. There
    // is no guest servicing revision beyond the configured build.
    let packed = (u64::from(teb::OS_MAJOR) << 48)
        | (u64::from(teb::OS_MINOR) << 32)
        | (u64::from(teb::OS_BUILD) << 16);
    if !version.is_null() {
        let _ = write(version.cast(), &packed.to_le_bytes());
    }
    if !family.is_null() {
        let _ = write(family.cast(), &3u32.to_le_bytes());
    }
    if !form.is_null() {
        let _ = write(form.cast(), &0u32.to_le_bytes());
    }
}

pub unsafe extern "win64" fn RtlQueryProcessPlaceholderCompatibilityMode() -> i8 {
    // No cloud placeholder provider or per-process override is installed.
    0 // PHCM_APPLICATION_DEFAULT
}

pub unsafe extern "win64" fn RtlQueryPackageIdentity(
    token: HANDLE,
    _full_name: *mut u16,
    _full_name_length: *mut usize,
    _app_id: *mut u16,
    _app_id_length: *mut usize,
    _packaged: *mut u8,
) -> NTSTATUS {
    match token as isize {
        0 | -6..=-4 => {}
        -1 | -2 => return STATUS_OBJECT_TYPE_MISMATCH,
        _ => match handles::get(token) {
            None => return STATUS_INVALID_HANDLE,
            Some(obj) if obj.type_name() == "Token" => {}
            Some(_) => return STATUS_OBJECT_TYPE_MISMATCH,
        },
    }
    // This runtime has no packaged activation. Keep all caller buffers
    // unchanged on the same no-package path as the Win32 API.
    let mut len = 0;
    match process::GetCurrentPackageFullName(&mut len, null_mut()) {
        15700 => 0xc000_0225u32 as NTSTATUS, // STATUS_NOT_FOUND
        _ => super::STATUS_NOT_SUPPORTED,
    }
}

// The low word of LockSemaphore doubles as a single-consumer signal.
// Serialize its unaligned read/modify/write with the wait predicate. A
// shared bucket may wake unrelated sections, which recheck their word.
struct WaitBucket {
    guard: Mutex<()>,
    changed: Condvar,
}

static BUCKETS: [WaitBucket; 64] = [const {
    WaitBucket {
        guard: Mutex::new(()),
        changed: Condvar::new(),
    }
}; 64];

fn bucket(addr: usize) -> &'static WaitBucket {
    &BUCKETS[(addr >> 3) % BUCKETS.len()]
}

unsafe fn semaphore(section: *mut u8) -> Result<usize, NTSTATUS> {
    if section.is_null() {
        return Err(STATUS_INVALID_PARAMETER);
    }
    read(section.wrapping_add(24)).map(usize::from_le_bytes)
}

unsafe fn waited(section: *mut u8) {
    let Ok(debug) = read(section).map(usize::from_le_bytes) else {
        return;
    };
    if debug == 0 || debug == usize::MAX {
        return;
    }
    let _guard = thread::defer_lock(&bucket(section as usize).guard);
    // Only update a real debug structure pointing back to this section.
    let info = debug as *mut u8;
    if read(info.wrapping_add(8)).map(usize::from_le_bytes) != Ok(section as usize) {
        return;
    }
    let place = info.wrapping_add(36);
    if let Ok(value) = read(place).map(u32::from_le_bytes) {
        let _ = write(place, &value.wrapping_add(1).to_le_bytes());
    }
}

pub unsafe extern "win64" fn RtlpWaitForCriticalSection(section: *mut c_void) -> NTSTATUS {
    let section = section.cast::<u8>();
    let b = bucket(section as usize);
    loop {
        if RtlDllShutdownInProgress() != 0 {
            // Like the guest loader, never wait on an exiting owner.
            return STATUS_SUCCESS;
        }
        let handle = {
            let _defer = thread::TerminateDeferGuard::enter();
            let guard = b.guard.lock().unwrap_or_else(|e| e.into_inner());
            let handle = match semaphore(section) {
                Ok(v) => v,
                Err(e) => return e,
            };
            if handle <= 1 {
                let slot = section.wrapping_add(24);
                if writable(slot, 4).is_err() {
                    return STATUS_ACCESS_VIOLATION;
                }
                if handle == 0 {
                    drop(
                        b.changed
                            .wait_timeout(guard, Duration::from_secs(1))
                            .unwrap_or_else(|e| e.into_inner()),
                    );
                    continue;
                }
                if let Err(e) = write(slot, &0u32.to_le_bytes()) {
                    return e;
                }
            }
            handle
        };

        if handle > 1 {
            let h = handle as HANDLE;
            let Some(obj) = handles::get(h) else {
                return STATUS_INVALID_HANDLE;
            };
            if !obj.as_any().is::<handles::Semaphore>() {
                return STATUS_OBJECT_TYPE_MISMATCH;
            }
            match NtWaitForSingleObject(h, 0, &-10_000_000) {
                STATUS_SUCCESS => {}
                STATUS_TIMEOUT => continue,
                e => return e,
            }
        }
        waited(section);
        return STATUS_SUCCESS;
    }
}

pub unsafe extern "win64" fn RtlpUnWaitCriticalSection(section: *mut c_void) -> NTSTATUS {
    let section = section.cast::<u8>();
    let b = bucket(section as usize);
    let handle = {
        let _guard = thread::defer_lock(&b.guard);
        match semaphore(section) {
            Ok(v) if v <= 1 => {
                if let Err(e) = write(section.wrapping_add(24), &1u32.to_le_bytes()) {
                    return e;
                }
                b.changed.notify_all();
                None
            }
            Ok(v) => Some(v as HANDLE),
            Err(e) => return e,
        }
    };
    if let Some(h) = handle {
        NtReleaseSemaphore(h, 1, null_mut())
    } else {
        crate::sync::WakeByAddressSingle(section.wrapping_add(24).cast());
        STATUS_SUCCESS
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ntdll::{NtClose, NtCreateSemaphore, STATUS_SEMAPHORE_LIMIT_EXCEEDED};
    use std::ptr::null;

    #[test]
    fn section_signals_coalesce_and_explicit_semaphores_consume_one() {
        unsafe {
            let mut storage = [0u8; 42];
            let mut debug = [0u8; 49];
            let section = storage.as_mut_ptr().add(1);
            let info = debug.as_mut_ptr().add(1);
            section.cast::<*mut u8>().write_unaligned(info);
            info.add(8).cast::<*mut u8>().write_unaligned(section);
            let cs = section.cast();
            let slot = section.add(24).cast::<usize>();
            assert_eq!(RtlpUnWaitCriticalSection(cs), 0);
            assert_eq!(RtlpUnWaitCriticalSection(cs), 0);
            assert_eq!(slot.read_unaligned(), 1);
            assert_eq!(RtlpWaitForCriticalSection(cs), 0);
            assert_eq!(slot.read_unaligned(), 0);
            assert_eq!(info.add(36).cast::<u32>().read_unaligned(), 1);
            let mut sem = null_mut();
            // Waiting and releasing require a real grant. The guest handle
            // table rejects limited access instead of silently promoting it.
            assert_eq!(
                NtCreateSemaphore(&mut sem, 0, null(), 0, 1),
                super::super::STATUS_NOT_SUPPORTED
            );
            assert!(sem.is_null());
            const SEMAPHORE_ALL_ACCESS: u32 = 0x001f_0003;
            assert_eq!(
                NtCreateSemaphore(&mut sem, SEMAPHORE_ALL_ACCESS, null(), 0, 1),
                0
            );
            slot.write_unaligned(sem as usize);
            assert_eq!(RtlpUnWaitCriticalSection(cs), 0);
            assert_eq!(
                RtlpUnWaitCriticalSection(cs),
                STATUS_SEMAPHORE_LIMIT_EXCEEDED
            );
            assert_eq!(RtlpWaitForCriticalSection(cs), 0);
            assert_eq!(NtWaitForSingleObject(sem, 0, &0), STATUS_TIMEOUT);
            assert_eq!(info.add(36).cast::<u32>().read_unaligned(), 2);
            assert_eq!(NtClose(sem), 0);
            assert_eq!(RtlpUnWaitCriticalSection(cs), STATUS_INVALID_HANDLE);
            assert_eq!(
                RtlpWaitForCriticalSection(null_mut()),
                STATUS_INVALID_PARAMETER
            );
        }
    }

    #[test]
    fn device_family_and_no_package_result_do_not_touch_unused_outputs() {
        unsafe {
            let mut bytes = [0xccu8; 18];
            let p = bytes.as_mut_ptr().add(1);
            RtlGetDeviceFamilyInfoEnum(p.cast(), p.add(8).cast(), p.add(12).cast());
            assert_eq!(
                p.cast::<u64>().read_unaligned() >> 48,
                u64::from(teb::OS_MAJOR)
            );
            assert_eq!(p.add(8).cast::<u32>().read_unaligned(), 3);
            assert_eq!(p.add(12).cast::<u32>().read_unaligned(), 0);
            assert_eq!([bytes[0], bytes[17]], [0xcc; 2]);
            assert_eq!(RtlQueryProcessPlaceholderCompatibilityMode(), 0);
            let mut length = 17;
            let mut packaged = 0xff;
            assert_eq!(
                RtlQueryPackageIdentity(
                    null_mut(),
                    null_mut(),
                    &mut length,
                    null_mut(),
                    null_mut(),
                    &mut packaged
                ),
                0xc000_0225u32 as NTSTATUS
            );
            assert_eq!((length, packaged), (17, 0xff));
        }
    }
}
