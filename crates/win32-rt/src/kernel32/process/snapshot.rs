//! PSS metadata for the calling guest. Wine 12.0-rc2 exports three snapshot
//! functions (include/processsnapshot.h, dlls/kernelbase/kernelbase.spec),
//! but PssCaptureSnapshot in dlls/kernelbase/process.c is a stub. Record
//! formats and error codes follow the Windows processsnapshot.h contract.
//! https://learn.microsoft.com/windows/win32/api/processsnapshot/

use super::{base_priority_for_class, current_process_affinity_mask, is_self, ChildProcessObj};
use crate::kernel32::{memory, psapi, threads};
use crate::types::{err, HANDLE};
use crate::{handles, ntdll, teb};
use std::collections::BTreeMap;
use std::ffi::c_void;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

const CAPTURE_THREADS: u32 = 0x80;
const CAPTURE_VA_SPACE: u32 = 0x800;
const SUPPORTED: u32 = CAPTURE_THREADS | CAPTURE_VA_SPACE;
const PROCESS_INFO_SIZE: usize = 704;

struct Snapshot {
    process: [u8; PROCESS_INFO_SIZE],
    threads: Option<Vec<u32>>,
    regions: Option<Vec<memory::MemoryBasicInformation>>,
}

// HPSS belongs to the snapshot API, not CloseHandle. Keep the ID independent
// of the host buffer address and do not reuse a released token. The Arc pins
// an in-flight query if another thread releases its snapshot concurrently.
static SNAPSHOTS: Mutex<BTreeMap<usize, Arc<Snapshot>>> = Mutex::new(BTreeMap::new());
static NEXT: AtomicUsize = AtomicUsize::new(0x5053_5300_0000_0001);

fn local_process(handle: HANDLE) -> Result<(), u32> {
    if is_self(handle) {
        Ok(())
    } else if handles::get_as::<ChildProcessObj>(handle).is_some() {
        log::warn!("PssCaptureSnapshot/PssFreeSnapshot cannot access another guest");
        Err(err::ERROR_NOT_SUPPORTED)
    } else {
        Err(err::ERROR_INVALID_HANDLE)
    }
}

unsafe fn query_current(class: u32, output: &mut [u8]) -> Result<(), u32> {
    let mut returned = 0;
    let status = ntdll::NtQueryInformationProcess(
        handles::CURRENT_PROCESS,
        class,
        output.as_mut_ptr(),
        output.len() as u32,
        &mut returned,
    );
    if status != ntdll::STATUS_SUCCESS {
        return Err(ntdll::RtlNtStatusToDosError(status));
    }
    if returned as usize != output.len() {
        return Err(err::ERROR_BAD_LENGTH);
    }
    Ok(())
}

impl Snapshot {
    unsafe fn collect(flags: u32, image: &str) -> Result<Self, u32> {
        let mut process = [0u8; PROCESS_INFO_SIZE];
        // PSS_PROCESS_INFORMATION starts with the process status, PEB,
        // scheduling fields and IDs. There is no parent in the guest session
        // and no WOW64, protected or frozen process state. The host launcher
        // and its process ID are deliberately outside this snapshot.
        let priority = super::PRIORITY_CLASS.load(Ordering::Acquire);
        process[..4].copy_from_slice(&threads::STILL_ACTIVE.to_le_bytes());
        process[8..16].copy_from_slice(&(teb::peb() as usize).to_le_bytes());
        process[16..24].copy_from_slice(&current_process_affinity_mask().to_le_bytes());
        process[24..28].copy_from_slice(&base_priority_for_class(priority).to_le_bytes());
        process[28..32].copy_from_slice(&std::process::id().to_le_bytes());
        query_current(4, &mut process[40..72])?; // KERNEL_USER_TIMES
        process[72..76].copy_from_slice(&priority.to_le_bytes());
        query_current(3, &mut process[80..176])?; // VM_COUNTERS_EX
        query_current(0x22, &mut process[176..180])?; // ProcessExecuteFlags

        // Preserve room for a terminator without splitting a surrogate pair.
        let mut at = 180;
        for ch in image.chars() {
            if at + ch.len_utf16() * 2 > 180 + 259 * 2 {
                break;
            }
            for unit in ch.encode_utf16(&mut [0u16; 2]) {
                process[at..at + 2].copy_from_slice(&unit.to_le_bytes());
                at += 2;
            }
        }

        let threads = (flags & CAPTURE_THREADS != 0).then(|| {
            crate::thread::all_threads()
                .into_iter()
                .filter_map(|thread| {
                    let tid = thread.tid.load(Ordering::Acquire) as u32;
                    (tid != 0 && thread.exit_code().is_none()).then_some(tid)
                })
                .collect()
        });
        let regions = (flags & CAPTURE_VA_SPACE != 0).then(memory::snapshot_guest_regions);
        Ok(Self {
            process,
            threads,
            regions,
        })
    }

    fn publish(self) -> Result<HANDLE, u32> {
        let id = NEXT
            .fetch_update(Ordering::Relaxed, Ordering::Relaxed, |id| id.checked_add(1))
            .map_err(|_| err::ERROR_NOT_ENOUGH_MEMORY)?;
        let snapshot = Arc::new(self);
        crate::thread::defer_lock(&SNAPSHOTS).insert(id, snapshot);
        Ok(id as HANDLE)
    }
}

pub(super) unsafe fn capture(process: HANDLE, flags: u32, out: *mut HANDLE) -> u32 {
    if let Err(e) = local_process(process) {
        return e;
    }
    if out.is_null() {
        return err::ERROR_INVALID_PARAMETER;
    }
    if !memory::guest_io_accessible(out as usize, std::mem::size_of::<HANDLE>(), true) {
        return err::ERROR_NOACCESS;
    }
    // Reserved fields and unknown bits are invalid. Known capture modes
    // without a backend, especially VA clones and contexts, are unsupported.
    if flags & !0xfc00_3bfd != 0 {
        return err::ERROR_INVALID_PARAMETER;
    }
    if flags & !SUPPORTED != 0 {
        log::warn!("PssCaptureSnapshot unsupported capture flags {flags:#x}");
        return err::ERROR_NOT_SUPPORTED;
    }
    let path = match psapi::process_image(handles::CURRENT_PROCESS, 0) {
        Ok(path) => path,
        Err(e) => return e,
    };
    match Snapshot::collect(flags, &path).and_then(Snapshot::publish) {
        Ok(snapshot) => {
            let id = snapshot as usize;
            if memory::write_guest_io_bytes(out.cast(), &id.to_le_bytes()).is_err() {
                crate::thread::defer_lock(&SNAPSHOTS).remove(&id);
                return err::ERROR_NOACCESS;
            }
            0
        }
        Err(e) => e,
    }
}

pub(super) unsafe fn query(handle: HANDLE, class: u32, out: *mut c_void, len: u32) -> u32 {
    let snapshot = crate::thread::defer_lock(&SNAPSHOTS)
        .get(&(handle as usize))
        .cloned();
    let Some(snapshot) = snapshot else {
        return err::ERROR_INVALID_HANDLE;
    };
    let mut counts = [0u8; 8];
    let data = match class {
        0 => &snapshot.process[..],
        3 => {
            let Some(regions) = &snapshot.regions else {
                return err::ERROR_NOT_FOUND;
            };
            counts[..4].copy_from_slice(&(regions.len() as u32).to_le_bytes());
            &counts[..4]
        }
        5 => {
            let Some(threads) = &snapshot.threads else {
                return err::ERROR_NOT_FOUND;
            };
            // PSS_THREAD_INFORMATION.ContextLength is zero for IDs only.
            counts[..4].copy_from_slice(&(threads.len() as u32).to_le_bytes());
            &counts[..]
        }
        1 | 2 | 4 | 6 | 7 => return err::ERROR_NOT_FOUND,
        _ => return err::ERROR_INVALID_PARAMETER,
    };
    if (len as usize) < data.len() {
        return err::ERROR_BAD_LENGTH;
    }
    if out.is_null() {
        return err::ERROR_INVALID_PARAMETER;
    }
    if !memory::guest_io_accessible(out as usize, data.len(), true)
        || memory::write_guest_io_bytes(out.cast(), data).is_err()
    {
        return err::ERROR_NOACCESS;
    }
    0
}

pub(super) fn free(process: HANDLE, handle: HANDLE) -> u32 {
    if let Err(e) = local_process(process) {
        return e;
    }
    let snapshot = crate::thread::defer_lock(&SNAPSHOTS).remove(&(handle as usize));
    if snapshot.is_some() {
        0
    } else {
        err::ERROR_INVALID_HANDLE
    }
}

#[cfg(test)]
mod tests {
    use super::super::{PssCaptureSnapshot, PssFreeSnapshot, PssQuerySnapshot};
    use super::*;
    use crate::handles::CURRENT_PROCESS;
    use std::ptr::null_mut;

    #[test]
    fn snapshot_query_copies_the_complete_guest_record_or_no_bytes() {
        use memory::{
            VirtualAlloc, VirtualFree, VirtualProtect, MEM_COMMIT, MEM_RELEASE, MEM_RESERVE,
            PAGE_NOACCESS, PAGE_READWRITE,
        };
        unsafe {
            let base = VirtualAlloc(null_mut(), 0x4000, MEM_RESERVE | MEM_COMMIT, PAGE_READWRITE)
                .cast::<u8>();
            assert!(!base.is_null());
            std::ptr::write_bytes(base, 0x7b, 0x4000);
            let snapshot = Snapshot::collect(0, "image.exe").unwrap();
            let expected = snapshot.process;
            let handle = snapshot.publish().unwrap();
            let guard = base.add(4096);
            let mut old = 0;
            let len = PROCESS_INFO_SIZE as u32;
            assert_eq!(
                VirtualProtect(guard.cast(), 4096, PAGE_NOACCESS, &mut old),
                1
            );
            assert_eq!(
                PssQuerySnapshot(handle, 0, guard.sub(64).cast(), len),
                err::ERROR_NOACCESS
            );
            assert_eq!(PssQuerySnapshot(handle, 0, base.add(1).cast(), len), 0);
            assert_eq!(PssFreeSnapshot(CURRENT_PROCESS, handle), 0);
            assert_eq!(
                VirtualProtect(guard.cast(), 4096, PAGE_READWRITE, &mut old),
                1
            );
            assert_eq!(old, PAGE_NOACCESS);
            let result = std::slice::from_raw_parts(base.add(1), PROCESS_INFO_SIZE);
            assert_eq!(result, expected);
            for offset in [0, PROCESS_INFO_SIZE + 1, 4032, 4095, 4096] {
                assert_eq!(base.add(offset).read(), 0x7b);
            }
            assert_eq!(VirtualFree(base.cast(), 0, MEM_RELEASE), 1);
        }
    }

    #[test]
    fn unsupported_capture_modes_leave_the_output_and_last_error_alone() {
        let _: unsafe extern "win64" fn(HANDLE, u32, u32, *mut HANDLE) -> u32 = PssCaptureSnapshot;
        let _: unsafe extern "win64" fn(HANDLE, u32, *mut c_void, u32) -> u32 = PssQuerySnapshot;
        let _: unsafe extern "win64" fn(HANDLE, HANDLE) -> u32 = PssFreeSnapshot;
        for name in ["PssCaptureSnapshot", "PssQuerySnapshot", "PssFreeSnapshot"] {
            assert!(crate::lookup("kernel32.dll", name).is_some(), "{}", name);
        }
        unsafe {
            let mut bytes = [0xabu8; 10];
            let out = bytes.as_mut_ptr().add(1).cast::<HANDLE>();
            let previous = teb::last_error();
            teb::set_last_error(0xdeadbeef);
            for flags in [1, 4, 0x180, 0x4000_0000] {
                assert_eq!(
                    PssCaptureSnapshot(CURRENT_PROCESS, flags, 0, out),
                    err::ERROR_NOT_SUPPORTED
                );
            }
            for flags in [2, 0x400, 0x4000, 0x8000] {
                assert_eq!(
                    PssCaptureSnapshot(CURRENT_PROCESS, flags, 0, out),
                    err::ERROR_INVALID_PARAMETER
                );
            }
            assert_eq!(
                PssCaptureSnapshot(CURRENT_PROCESS, 0, 0, null_mut()),
                err::ERROR_INVALID_PARAMETER
            );
            assert_eq!(
                PssCaptureSnapshot(handles::CURRENT_THREAD, 0, 0, out),
                err::ERROR_INVALID_HANDLE
            );
            assert_eq!(
                PssCaptureSnapshot(CURRENT_PROCESS, 0, 0, usize::MAX as *mut HANDLE),
                err::ERROR_NOACCESS
            );
            assert_eq!(bytes, [0xab; 10]);
            assert_eq!(teb::last_error(), 0xdeadbeef);
            teb::set_last_error(previous);
        }
    }

    #[test]
    fn process_metadata_and_region_counts_are_frozen_across_queries() {
        use memory::{
            VirtualAlloc, VirtualFree, MEM_COMMIT, MEM_RELEASE, MEM_RESERVE, PAGE_READWRITE,
        };
        unsafe {
            let memory = VirtualAlloc(null_mut(), 0x4000, MEM_COMMIT | MEM_RESERVE, PAGE_READWRITE);
            assert!(!memory.is_null());
            let image = format!("{}\u{1f600}", "a".repeat(258));
            let snapshot = Snapshot::collect(SUPPORTED, &image).unwrap();
            let regions = snapshot.regions.as_ref().unwrap();
            let count = regions.len() as u32;
            assert!(regions.iter().any(|r| r.allocation_base == memory as usize));
            let thread_count = snapshot.threads.as_ref().unwrap().len() as u32;
            let handle = snapshot.publish().unwrap();
            assert_eq!(VirtualFree(memory, 0, MEM_RELEASE), 1);

            let mut output = [0x55u8; PROCESS_INFO_SIZE + 2];
            let out = output.as_mut_ptr().add(1);
            let len = PROCESS_INFO_SIZE as u32;
            for (class, size, expected) in [
                (0, len - 1, err::ERROR_BAD_LENGTH),
                (1, 8, err::ERROR_NOT_FOUND),
                (3, 3, err::ERROR_BAD_LENGTH),
                (4, 4, err::ERROR_NOT_FOUND),
                (5, 7, err::ERROR_BAD_LENGTH),
                (8, 0, err::ERROR_INVALID_PARAMETER),
            ] {
                assert_eq!(PssQuerySnapshot(handle, class, out.cast(), size), expected);
            }
            assert_eq!(output, [0x55; PROCESS_INFO_SIZE + 2]);
            assert_eq!(PssQuerySnapshot(handle, 3, out.cast(), 4), 0);
            assert_eq!(out.cast::<u32>().read_unaligned(), count);
            assert_eq!(output[5], 0x55);
            assert_eq!(PssQuerySnapshot(handle, 5, out.cast(), 8), 0);
            assert_eq!(out.cast::<u32>().read_unaligned(), thread_count);
            assert_eq!(out.add(4).cast::<u32>().read_unaligned(), 0);
            assert_eq!(output[9], 0x55);

            assert_eq!(PssQuerySnapshot(handle, 0, out.cast(), len), 0);
            assert_eq!(out.cast::<u32>().read_unaligned(), threads::STILL_ACTIVE);
            assert_eq!(
                out.add(8).cast::<usize>().read_unaligned(),
                teb::peb() as usize
            );
            assert_eq!(
                out.add(28).cast::<u32>().read_unaligned(),
                std::process::id()
            );
            assert_eq!(out.add(32).cast::<u32>().read_unaligned(), 0);
            assert_eq!(
                out.add(40).cast::<u64>().read_unaligned(),
                crate::kernel32::time::process_start_filetime()
            );
            assert_eq!(out.add(48).cast::<u64>().read_unaligned(), 0);
            assert_eq!(out.add(176).cast::<u32>().read_unaligned(), 0x0d);
            assert_eq!(out.add(180).cast::<u16>().read_unaligned(), b'a' as u16);
            assert_eq!(out.add(180 + 258 * 2).cast::<u16>().read_unaligned(), 0);
            assert_eq!((output[0], output[PROCESS_INFO_SIZE + 1]), (0x55, 0x55));
            let saved = output;
            out.write(0);
            assert_eq!(PssQuerySnapshot(handle, 0, out.cast(), len), 0);
            assert_eq!(output, saved);

            assert_eq!(
                PssFreeSnapshot(null_mut(), handle),
                err::ERROR_INVALID_HANDLE
            );
            assert_eq!(PssFreeSnapshot(CURRENT_PROCESS, handle), 0);
            assert_eq!(
                PssQuerySnapshot(handle, 0, out.cast(), len),
                err::ERROR_INVALID_HANDLE
            );
            assert_eq!(
                PssFreeSnapshot(CURRENT_PROCESS, handle),
                err::ERROR_INVALID_HANDLE
            );
            assert_eq!(output, saved);
        }
    }

    #[test]
    fn unrequested_sections_stay_absent_and_released_tokens_are_not_reused() {
        unsafe {
            let old = Snapshot::collect(0, "test.exe").unwrap().publish().unwrap();
            assert_eq!(PssFreeSnapshot(CURRENT_PROCESS, old), 0);
            let handle = Snapshot::collect(0, "test.exe").unwrap().publish().unwrap();
            assert_ne!(handle, old);
            for class in 1..=7 {
                assert_eq!(
                    PssQuerySnapshot(handle, class, null_mut(), 0),
                    err::ERROR_NOT_FOUND
                );
            }
            assert_eq!(PssFreeSnapshot(CURRENT_PROCESS, handle), 0);
        }
    }
}
