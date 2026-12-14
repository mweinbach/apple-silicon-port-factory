//! Guest-local WDDM hybrid query cache, named NT bundle open, and FlipManager
//! shared-resource adapter-LUID syscalls for `win32u.dll`.
//!
//! # Exports (4)
//! - `NtGdiDdDDICacheHybridQueryValue` (`D3DKMT_HYBRID_LIST`, 20 B)
//! - `NtGdiDdDDIGetCachedHybridQueryValue` (`D3DKMT_HYBRID_LIST`, 20 B)
//! - `NtGdiDdDDIOpenBundleObjectNtHandleFromName`
//!   (`D3DKMT_OPENBUNDLEOBJECTNTHANDLEFROMNAME`, 24 B)
//! - `NtGdiDdDDIGetSharedResourceAdapterLuidFlipManager`
//!   (`D3DKMT_GETSHAREDRESOURCEADAPTERLUID`, 24 B)
//!
//! # Primary references
//! - Windows 11 26100.863 `dxgkrnl.sys` read-only static ABI & contract evidence:
//!   - `NtGdiDdDDICacheHybridQueryValue` (RVA `0x3cd8d0..0x3cde82`): reads 0x14 B
//!     packet (`State: u32` at `+0x00`, `AdapterLuid: LUID` at `+0x04`,
//!     `bUserPreferenceQuery: u32` at `+0x0c`, `QueryType: u32` at `+0x10`) and
//!     writes 4 B back at `+0x00`. Write-once cache: `QueryType == 0` validates
//!     a render adapter by `AdapterLuid` and caches per-process-per-adapter;
//!     `QueryType == 1` and `2` cache per-process without validating `AdapterLuid`;
//!     once non-zero, subsequent calls return the cached value without overwriting.
//!     `QueryType >= 3` logs and returns `STATUS_SUCCESS` with input `State`.
//!   - `NtGdiDdDDIGetCachedHybridQueryValue` (RVA `0x3b43c0..0x3b48e2`): reads
//!     the same 0x14 B packet and writes the cached 4 B `State` at `+0x00`
//!     (`0` if unset or `QueryType >= 3`; `STATUS_INVALID_PARAMETER` for unknown
//!     `AdapterLuid` when `QueryType == 0`).
//!   - `NtGdiDdDDIOpenBundleObjectNtHandleFromName` (RVA `0x1cf950..0x1cfb3e`):
//!     reads 0x18 B packet (`dwDesiredAccess: u32` at `+0x00`,
//!     `pObjAttrib: *const OBJECT_ATTRIBUTES` at `+0x08`, `hNtHandle: HANDLE` at
//!     `+0x10`), opens a named `DxgkSharedBundleObject` via `ObOpenObjectByName`,
//!     and writes 8 B `hNtHandle` at `+0x10` (identical layout/flow to
//!     `NtGdiDdDDIOpenNtHandleFromName` at RVA `0x1cfed0..0x1d00be`).
//!   - `NtGdiDdDDIGetSharedResourceAdapterLuidFlipManager` (RVA `0x1a3f60..0x1a43f5`):
//!     exact export alias (same entry RVA) of `NtGdiDdDDIGetSharedResourceAdapterLuid`,
//!     reading 0x18 B (`hGlobalShare: u32` at `+0x00`, `hNtHandle: HANDLE` at
//!     `+0x08`, `AdapterLuid: LUID` out at `+0x10`) against live guest shared
//!     resources.
//! - Wine 12 `dlls/win32u/win32u.spec` (LGPL-2.1-or-later) for syscall export names.
//!
//! # Documented limits
//! - Hybrid query values live in process-local guest memory keyed by guest
//!   `AdapterLuid` (`QueryType == 0`) or process slot (`QueryType == 1 | 2`).
//!   No host registry or GPU driver mutations are performed.
//! - `NtGdiDdDDIOpenBundleObjectNtHandleFromName` opens process-local named
//!   `DxgkSharedBundleObject` handles registered by `NtGdiDdDDICreateBundleObject`
//!   in `crate::handles::named_objects()`; custom ACL/QoS descriptors are
//!   rejected by `crate::ntdll::kmt_attributes`.
//! - Intentionally omitted from this module:
//!   - `NtGdiDdDDI{Get,Set}ProcessSchedulingPriorityBand`,
//!     `NtGdiDdDDI{Get,Set}MemoryBudgetTarget`,
//!     `NtGdiDdDDI{Get,Set}YieldPercentage`: restricted in `dxgkrnl.sys` (helper
//!     RVA `0x3e08c8`) via `RtlCheckTokenMembership` to service SID
//!     `S-1-5-80-1988685059-1921232356-378231328-2704142597-890457928`.
//!   - `NtGdiDdDDISetProcessDeviceRemovalSupport` (RVA `0x3f37a0`): requires
//!     3-state (`Unset`/`Enabled`/`Disabled`) + `created_device` coordination with
//!     private fields in `kmt.rs`.
//!   - `NtGdiDdDDIGetPresentQueueEvent`: absent in Windows 11 26100.863 `dxgkrnl.sys`.
//!   - `NtGdiDdDDIGetScanLine`, `NtGdiDdDDISetStablePowerState`,
//!     `NtGdiDdDDIGetPresentHistory`, `NtGdiDdDDIGetDWMVerticalBlankEvent`,
//!     `NtGdiDdDDISetSyncRefreshCountWaitTarget`,
//!     `NtGdiDdDDIGetSwapChainSurfacePhysicalAddress`,
//!     `NtGdiDdDDISetMonitorColorSpaceTransform` (unconditional `STATUS_NOT_SUPPORTED`):
//!     hardware scanline/clock/DMA/DWM-only paths without real guest backing.

use super::kmt::{
    self, read, status, write, Result, ACCESS_DENIED, INVALID, NO_MEMORY,
};
use super::ObjectAttributes;
use crate::dxgi::adapter as dxgi;
use crate::handles;
use crate::types::NTSTATUS;
use crate::user32::guest;
use std::collections::HashMap;
use std::sync::{Mutex, MutexGuard, OnceLock};

const TYPE_MISMATCH: NTSTATUS = 0xc000_0024u32 as i32;
const NAME_NOT_FOUND: NTSTATUS = 0xc000_0034u32 as i32;

const HYBRID_QUERY_SIZE: usize = 20;
const OPEN_BUNDLE_NAME_SIZE: usize = 24;
const OBJ_INHERIT: u32 = 0x0000_0002;
// Reject ACCESS_SYSTEM_SECURITY (0x0100_0000) and reserved access mask bits
// (0x0ce0_0000); allow specific, standard, generic, and MAXIMUM_ALLOWED bits.
const DISALLOWED_BUNDLE_ACCESS: u32 = 0x0de0_0000;

#[derive(Default)]
struct HybridCache {
    per_adapter: HashMap<u64, u32>,
    process_slot_1: u32,
    process_slot_2: u32,
}

fn hybrid_cache() -> MutexGuard<'static, HybridCache> {
    static CACHE: OnceLock<Mutex<HybridCache>> = OnceLock::new();
    CACHE
        .get_or_init(Default::default)
        .lock()
        .unwrap_or_else(|e| e.into_inner())
}

unsafe fn validate_hybrid_packet(p: *mut u8) -> Result {
    let addr = p as usize;
    if !guest::valid(addr, HYBRID_QUERY_SIZE, false) || !guest::valid(addr, 4, true) {
        return Err(INVALID);
    }
    Ok(())
}

fn validate_live_render_luid(luid: u64) -> Result {
    let current = dxgi::adapter_luid();
    if luid == 0 || current == 0 || luid != current {
        return Err(INVALID);
    }
    Ok(())
}

unsafe fn cache_hybrid_query_value(p: *mut u8) -> Result {
    validate_hybrid_packet(p)?;
    let input = read::<u32>(p, 0);
    let luid = read::<u64>(p, 4);
    let query_type = read::<u32>(p, 16);

    let out = match query_type {
        0 => {
            validate_live_render_luid(luid)?;
            let mut cache = hybrid_cache();
            let existing = cache.per_adapter.get(&luid).copied().unwrap_or(0);
            if existing != 0 {
                existing
            } else {
                if input != 0 {
                    cache.per_adapter.try_reserve(1).map_err(|_| NO_MEMORY)?;
                    cache.per_adapter.insert(luid, input);
                }
                input
            }
        }
        1 => {
            let mut cache = hybrid_cache();
            if cache.process_slot_1 != 0 {
                cache.process_slot_1
            } else {
                cache.process_slot_1 = input;
                input
            }
        }
        2 => {
            let mut cache = hybrid_cache();
            if cache.process_slot_2 != 0 {
                cache.process_slot_2
            } else {
                cache.process_slot_2 = input;
                input
            }
        }
        _ => {
            log::warn!(
                "win32u: NtGdiDdDDICacheHybridQueryValue: invalid QueryType {query_type}"
            );
            input
        }
    };
    write(p, 0, out);
    Ok(())
}

pub unsafe extern "win64" fn NtGdiDdDDICacheHybridQueryValue(p: *mut u8) -> NTSTATUS {
    status(cache_hybrid_query_value(p))
}

unsafe fn get_cached_hybrid_query_value(p: *mut u8) -> Result {
    validate_hybrid_packet(p)?;
    let luid = read::<u64>(p, 4);
    let query_type = read::<u32>(p, 16);

    let out = match query_type {
        0 => {
            validate_live_render_luid(luid)?;
            hybrid_cache().per_adapter.get(&luid).copied().unwrap_or(0)
        }
        1 => hybrid_cache().process_slot_1,
        2 => hybrid_cache().process_slot_2,
        _ => {
            log::warn!(
                "win32u: NtGdiDdDDIGetCachedHybridQueryValue: invalid QueryType {query_type}"
            );
            0
        }
    };
    write(p, 0, out);
    Ok(())
}

pub unsafe extern "win64" fn NtGdiDdDDIGetCachedHybridQueryValue(p: *mut u8) -> NTSTATUS {
    status(get_cached_hybrid_query_value(p))
}

unsafe fn open_bundle_from_name(p: *mut u8) -> Result {
    let addr = p as usize;
    let out_addr = addr.checked_add(16).ok_or(INVALID)?;
    if !guest::valid(addr, OPEN_BUNDLE_NAME_SIZE, false) || !guest::valid(out_addr, 8, true) {
        return Err(INVALID);
    }
    let access = read::<u32>(p, 0);
    let attrs = read::<*const ObjectAttributes>(p, 8);
    if attrs.is_null() {
        return Err(INVALID);
    }
    let (flags, name) = crate::ntdll::kmt_attributes(attrs.cast())?;
    let name = name.ok_or(INVALID)?;

    let map = crate::thread::defer_lock(handles::named_objects());
    let (_, existing) = map
        .iter()
        .find(|(n, o)| n.eq_ignore_ascii_case(&name) && o.has_open_handles())
        .ok_or(NAME_NOT_FOUND)?;
    if existing.type_name() != "DxgkSharedBundleObject" {
        return Err(TYPE_MISMATCH);
    }
    if access == 0 || (access & DISALLOWED_BUNDLE_ACCESS) != 0 {
        return Err(ACCESS_DENIED);
    }
    let handle_flags = if flags & OBJ_INHERIT != 0 {
        handles::HANDLE_FLAG_INHERIT
    } else {
        0
    };
    let handle = handles::insert_with_flags(existing.clone(), handle_flags);
    drop(map);
    write(p, 16, handle);
    Ok(())
}

pub unsafe extern "win64" fn NtGdiDdDDIOpenBundleObjectNtHandleFromName(p: *mut u8) -> NTSTATUS {
    status(open_bundle_from_name(p))
}

pub unsafe extern "win64" fn NtGdiDdDDIGetSharedResourceAdapterLuidFlipManager(
    p: *mut u8,
) -> NTSTATUS {
    kmt::NtGdiDdDDIGetSharedResourceAdapterLuid(p)
}

#[cfg(test)]
mod tests {
    use super::super::{adapter, UnicodeString, STATUS_SUCCESS};
    use super::*;
    use crate::kernel32::memory;
    use crate::misc::win32u::kmt::{
        NtGdiDdDDIConfigureSharedResource, NtGdiDdDDICreateAllocation2,
        NtGdiDdDDICreateBundleObject, NtGdiDdDDICreateDevice,
        NtGdiDdDDICreateSynchronizationObject2, NtGdiDdDDIDestroyDevice,
        NtGdiDdDDIExtractBundleObject, NtGdiDdDDIGetSharedResourceAdapterLuid,
        NtGdiDdDDIOpenSyncObjectFromNtHandle2, NtGdiDdDDIShareObjects, INVALID_HANDLE,
    };
    use crate::teb;
    use crate::types::HANDLE;
    use std::ptr::{null, null_mut};

    const MEM_COMMIT: u32 = 0x1000;
    const MEM_RESERVE: u32 = 0x2000;
    const MEM_RELEASE: u32 = 0x8000;
    const PAGE_READONLY: u32 = 0x02;
    const PAGE_READWRITE: u32 = 0x04;
    // Protection changes must land on separate host pages on Apple Silicon.
    const BOUNDARY: usize = 16 * 1024;

    #[repr(C, align(4096))]
    struct Page([u8; 4096]);

    unsafe fn open_adapter() -> Option<(u32, u64)> {
        let luid = dxgi::adapter_luid();
        if luid == 0 {
            return None;
        }
        let mut pkt = [luid as u32, (luid >> 32) as u32, u32::MAX];
        assert_eq!(
            adapter::open_from_luid(pkt.as_mut_ptr().cast()),
            STATUS_SUCCESS
        );
        Some((pkt[2], luid))
    }

    unsafe fn close_adapter(h_adapter: u32) {
        assert_eq!(
            adapter::NtGdiDdDDICloseAdapter(std::ptr::addr_of!(h_adapter).cast()),
            STATUS_SUCCESS
        );
    }

    unsafe fn make_device(h_adapter: u32) -> u32 {
        let mut buf = [0u8; 64];
        write(buf.as_mut_ptr(), 0, h_adapter);
        assert_eq!(NtGdiDdDDICreateDevice(buf.as_mut_ptr()), STATUS_SUCCESS);
        read::<u32>(buf.as_ptr(), 12)
    }

    unsafe fn destroy_device(device: u32) {
        assert_eq!(
            NtGdiDdDDIDestroyDevice(std::ptr::addr_of!(device).cast()),
            STATUS_SUCCESS
        );
    }

    unsafe fn make_resource(device: u32, page: *mut u8, nt: bool) -> (u32, u32) {
        let standard: [u64; 3] = [1, 4096, 0];
        let mut info = [0u8; 96];
        write(info.as_mut_ptr(), 8, page);
        let mut desc = [0u8; 72];
        let p = desc.as_mut_ptr();
        let flags: u32 = if nt {
            0x10000 | 0x20 | 1 | 2 | 0x40
        } else {
            0x10000 | 0x20 | 1 | 2
        };
        write(p, 0, device);
        write(p, 32, standard.as_ptr());
        write(p, 44, 1u32);
        write(p, 48, info.as_mut_ptr());
        write(p, 56, flags);
        assert_eq!(NtGdiDdDDICreateAllocation2(p), STATUS_SUCCESS);
        (read::<u32>(p, 4), read::<u32>(p, 8))
    }

    unsafe fn make_nt_fence(device: u32, initial: u64) -> (u32, *const u64) {
        let mut desc = [0u8; 96];
        let p = desc.as_mut_ptr();
        write(p, 0, device);
        write(p, 8, 5u32); // D3DDDI_MONITORED_FENCE
        write(p, 12, 3u32); // Shared | NtSecuritySharing
        write(p, 16, initial);
        assert_eq!(NtGdiDdDDICreateSynchronizationObject2(p), STATUS_SUCCESS);
        (read::<u32>(p, 88), read::<*const u64>(p, 24))
    }

    fn make_oa(utf16: &mut Vec<u16>, attributes: u32) -> (UnicodeString, ObjectAttributes) {
        let byte_len = (utf16.len() * 2) as u16;
        let us = UnicodeString {
            length: byte_len,
            maximum_length: byte_len,
            _pad: 0,
            buffer: utf16.as_mut_ptr(),
        };
        let oa = ObjectAttributes {
            length: 48,
            _pad: 0,
            root: 0,
            name: null(),
            attributes,
            _pad2: 0,
            security: null(),
            qos: null(),
        };
        (us, oa)
    }

    #[test]
    fn hybrid_query_cache_write_once_and_validation() {
        let _serial = crate::user32::TEST_SERIAL
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        *hybrid_cache() = HybridCache::default();

        unsafe {
            teb::set_last_error(0x7401);
            assert_eq!(NtGdiDdDDICacheHybridQueryValue(null_mut()), INVALID);
            assert_eq!(NtGdiDdDDIGetCachedHybridQueryValue(null_mut()), INVALID);
            assert_eq!(
                NtGdiDdDDICacheHybridQueryValue(0x1000usize as *mut u8),
                INVALID
            );
            assert_eq!(
                NtGdiDdDDIGetCachedHybridQueryValue(0x1000usize as *mut u8),
                INVALID
            );

            // Odd-aligned 20-byte packet with guard sentinels.
            let mut raw = [0xa5u8; HYBRID_QUERY_SIZE + 2];
            let p = raw.as_mut_ptr().add(1);

            // QueryType == 0 rejects zero and unknown LUIDs without modifying State.
            write(p, 0, 0x5555_1111u32);
            write(p, 4, 0u64);
            write(p, 12, 1u32);
            write(p, 16, 0u32);
            assert_eq!(NtGdiDdDDICacheHybridQueryValue(p), INVALID);
            assert_eq!(NtGdiDdDDIGetCachedHybridQueryValue(p), INVALID);
            assert_eq!(read::<u32>(p, 0), 0x5555_1111);

            let live_luid = dxgi::adapter_luid();
            write(p, 4, live_luid ^ 0x1234_5678u64);
            assert_eq!(NtGdiDdDDICacheHybridQueryValue(p), INVALID);
            assert_eq!(NtGdiDdDDIGetCachedHybridQueryValue(p), INVALID);
            assert_eq!(read::<u32>(p, 0), 0x5555_1111);

            // QueryType == 1 and 2 are per-process write-once slots independent of AdapterLuid.
            write(p, 0, 0xaaaa_0001u32);
            write(p, 4, 0u64);
            write(p, 12, 0x1357_2468u32);
            write(p, 16, 1u32);
            assert_eq!(NtGdiDdDDIGetCachedHybridQueryValue(p), STATUS_SUCCESS);
            assert_eq!(read::<u32>(p, 0), 0);
            assert_eq!(read::<u32>(p, 12), 0x1357_2468);

            // Caching 0 keeps slot 1 open for the first non-zero value.
            write(p, 0, 0u32);
            assert_eq!(NtGdiDdDDICacheHybridQueryValue(p), STATUS_SUCCESS);
            assert_eq!(read::<u32>(p, 0), 0);

            write(p, 0, 2u32);
            assert_eq!(NtGdiDdDDICacheHybridQueryValue(p), STATUS_SUCCESS);
            assert_eq!(read::<u32>(p, 0), 2);

            // Subsequent cache attempts with a different value or 0 return the first cached value.
            write(p, 0, 7u32);
            assert_eq!(NtGdiDdDDICacheHybridQueryValue(p), STATUS_SUCCESS);
            assert_eq!(read::<u32>(p, 0), 2);
            write(p, 0, 0u32);
            assert_eq!(NtGdiDdDDICacheHybridQueryValue(p), STATUS_SUCCESS);
            assert_eq!(read::<u32>(p, 0), 2);

            write(p, 0, 0xffff_ffffu32);
            assert_eq!(NtGdiDdDDIGetCachedHybridQueryValue(p), STATUS_SUCCESS);
            assert_eq!(read::<u32>(p, 0), 2);

            // Slot 2 is independent of slot 1.
            write(p, 0, 0xbbbb_0002u32);
            write(p, 16, 2u32);
            assert_eq!(NtGdiDdDDIGetCachedHybridQueryValue(p), STATUS_SUCCESS);
            assert_eq!(read::<u32>(p, 0), 0);

            write(p, 0, 3u32);
            assert_eq!(NtGdiDdDDICacheHybridQueryValue(p), STATUS_SUCCESS);
            assert_eq!(read::<u32>(p, 0), 3);
            write(p, 0, 9u32);
            assert_eq!(NtGdiDdDDICacheHybridQueryValue(p), STATUS_SUCCESS);
            assert_eq!(read::<u32>(p, 0), 3);

            // Slot 1 still holds 2.
            write(p, 0, 0u32);
            write(p, 16, 1u32);
            assert_eq!(NtGdiDdDDIGetCachedHybridQueryValue(p), STATUS_SUCCESS);
            assert_eq!(read::<u32>(p, 0), 2);

            // Invalid QueryType (>= 3): Cache returns input State, GetCached returns 0, STATUS_SUCCESS.
            write(p, 0, 0x42u32);
            write(p, 16, 3u32);
            assert_eq!(NtGdiDdDDICacheHybridQueryValue(p), STATUS_SUCCESS);
            assert_eq!(read::<u32>(p, 0), 0x42);
            assert_eq!(NtGdiDdDDIGetCachedHybridQueryValue(p), STATUS_SUCCESS);
            assert_eq!(read::<u32>(p, 0), 0);

            // QueryType == 0 on live adapter LUID.
            if live_luid != 0 {
                write(p, 0, 0xcccc_0000u32);
                write(p, 4, live_luid);
                write(p, 12, 0xdead_c0deu32);
                write(p, 16, 0u32);
                assert_eq!(NtGdiDdDDIGetCachedHybridQueryValue(p), STATUS_SUCCESS);
                assert_eq!(read::<u32>(p, 0), 0);
                assert_eq!(read::<u64>(p, 4), live_luid);
                assert_eq!(read::<u32>(p, 12), 0xdead_c0de);

                write(p, 0, 4u32);
                assert_eq!(NtGdiDdDDICacheHybridQueryValue(p), STATUS_SUCCESS);
                assert_eq!(read::<u32>(p, 0), 4);

                write(p, 0, 11u32);
                assert_eq!(NtGdiDdDDICacheHybridQueryValue(p), STATUS_SUCCESS);
                assert_eq!(read::<u32>(p, 0), 4);

                write(p, 0, 0u32);
                assert_eq!(NtGdiDdDDIGetCachedHybridQueryValue(p), STATUS_SUCCESS);
                assert_eq!(read::<u32>(p, 0), 4);
            }

            // Read-only writeback slot and page-straddling read-only tail checks.
            let base = memory::VirtualAlloc(
                null_mut(),
                2 * BOUNDARY,
                MEM_COMMIT | MEM_RESERVE,
                PAGE_READWRITE,
            );
            assert!(!base.is_null());
            let page0 = base.cast::<u8>();
            let page1 = page0.add(BOUNDARY);
            // Packet completely in page1 (becomes RO -> rejected because State at +0 is RO).
            write(page1, 0, 5u32);
            write(page1, 4, live_luid);
            write(page1, 16, 1u32);
            // Packet straddling page0 -> page1 where State at +0..4 is RW in page0 and +4..20 are RO in page1.
            let straddle = page1.sub(4);
            write(straddle, 0, 0u32);
            write(straddle, 4, live_luid);
            write(straddle, 16, 1u32);

            let mut old_prot = 0u32;
            assert_ne!(
                memory::VirtualProtect(page1.cast(), 4096, PAGE_READONLY, &mut old_prot),
                0
            );
            assert_eq!(NtGdiDdDDICacheHybridQueryValue(page1), INVALID);
            assert_eq!(NtGdiDdDDIGetCachedHybridQueryValue(page1), INVALID);
            // Only bytes 0..4 are written; readable tail in RO page1 succeeds cleanly.
            assert_eq!(
                NtGdiDdDDIGetCachedHybridQueryValue(straddle),
                STATUS_SUCCESS
            );
            assert_eq!(read::<u32>(straddle, 0), 2);

            // Packet straddling page0 -> page1 where State at +0..4 itself crosses into RO page1.
            assert_ne!(
                memory::VirtualProtect(page1.cast(), 4096, PAGE_READWRITE, &mut old_prot),
                0
            );
            let straddle_ro_state = page1.sub(2);
            write(straddle_ro_state, 0, 0u32);
            write(straddle_ro_state, 4, live_luid);
            write(straddle_ro_state, 16, 1u32);
            assert_ne!(
                memory::VirtualProtect(page1.cast(), 4096, PAGE_READONLY, &mut old_prot),
                0
            );
            assert_eq!(NtGdiDdDDICacheHybridQueryValue(straddle_ro_state), INVALID);
            assert_eq!(
                NtGdiDdDDIGetCachedHybridQueryValue(straddle_ro_state),
                INVALID
            );

            assert_ne!(
                memory::VirtualProtect(page1.cast(), 4096, PAGE_READWRITE, &mut old_prot),
                0
            );
            assert_ne!(memory::VirtualFree(base, 0, MEM_RELEASE), 0);

            assert_eq!((raw[0], raw[HYBRID_QUERY_SIZE + 1]), (0xa5, 0xa5));
            assert_eq!(teb::last_error(), 0x7401);
        }

        *hybrid_cache() = HybridCache::default();
    }

    #[test]
    fn open_bundle_from_name_and_flip_manager_luid() {
        let _serial = crate::user32::TEST_SERIAL
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        unsafe {
            teb::set_last_error(0x7402);
            assert_eq!(
                NtGdiDdDDIOpenBundleObjectNtHandleFromName(null_mut()),
                INVALID
            );
            assert_eq!(
                NtGdiDdDDIOpenBundleObjectNtHandleFromName(0x1000usize as *mut u8),
                INVALID
            );
            assert_eq!(
                NtGdiDdDDIGetSharedResourceAdapterLuidFlipManager(null_mut()),
                INVALID
            );
            assert_eq!(
                NtGdiDdDDIGetSharedResourceAdapterLuidFlipManager(0x1000usize as *mut u8),
                INVALID
            );

            let Some((h_adapter, luid)) = open_adapter() else {
                return;
            };
            let dev = make_device(h_adapter);
            let mut page = Page([0x66u8; 4096]);
            let (res_nt, _) = make_resource(dev, page.0.as_mut_ptr(), true);
            let (res_global, h_global) = make_resource(dev, page.0.as_mut_ptr(), false);
            assert_ne!(res_global, 0);
            assert_ne!(h_global, 0);
            let (sync_nt, cpu_va) = make_nt_fence(dev, 41);

            // Create a named bundle containing the NT resource (named) and NT fence (unnamed).
            let mut bundle_u16: Vec<u16> = r"\BaseNamedObjects\Win32uKstats74Bundle"
                .encode_utf16()
                .collect();
            let (bundle_us, mut bundle_oa) = make_oa(&mut bundle_u16, 0x40);
            bundle_oa.name = &bundle_us;

            let mut item_u16: Vec<u16> = r"\BaseNamedObjects\Win32uKstats74ItemRes"
                .encode_utf16()
                .collect();
            let (item_us, mut item_oa) = make_oa(&mut item_u16, 0x40);
            item_oa.name = &item_us;
            let item_oas: [*const ObjectAttributes; 2] = [&item_oa, null()];

            let objs = [res_nt, sync_nt];
            let mut create_pkt = [0u8; 48];
            write(create_pkt.as_mut_ptr(), 0, 2u32);
            write(create_pkt.as_mut_ptr(), 8, objs.as_ptr());
            write(create_pkt.as_mut_ptr(), 16, item_oas.as_ptr());
            write(
                create_pkt.as_mut_ptr(),
                24,
                &bundle_oa as *const ObjectAttributes,
            );
            write(create_pkt.as_mut_ptr(), 32, 1u32);
            assert_eq!(
                NtGdiDdDDICreateBundleObject(create_pkt.as_mut_ptr()),
                STATUS_SUCCESS
            );
            let h_bundle_orig = read::<HANDLE>(create_pkt.as_ptr(), 40);
            assert!(!h_bundle_orig.is_null());

            // Odd-aligned open-by-name packet with guard sentinels.
            let mut open_raw = [0x5au8; OPEN_BUNDLE_NAME_SIZE + 2];
            let op = open_raw.as_mut_ptr().add(1);
            let sentinel_handle = 0x1234_5678usize as HANDLE;

            // Negative: NULL pObjAttrib, unnamed OA, missing name, wrong object type, bad access.
            write(op, 0, 1u32);
            write(op, 8, null::<ObjectAttributes>());
            write(op, 16, sentinel_handle);
            assert_eq!(NtGdiDdDDIOpenBundleObjectNtHandleFromName(op), INVALID);
            assert_eq!(read::<HANDLE>(op, 16), sentinel_handle);

            let unnamed_oa = ObjectAttributes {
                length: 48,
                _pad: 0,
                root: 0,
                name: null(),
                attributes: 0x40,
                _pad2: 0,
                security: null(),
                qos: null(),
            };
            write(op, 8, &unnamed_oa as *const ObjectAttributes);
            assert_eq!(NtGdiDdDDIOpenBundleObjectNtHandleFromName(op), INVALID);

            let mut missing_u16: Vec<u16> = r"\BaseNamedObjects\Win32uKstats74Missing"
                .encode_utf16()
                .collect();
            let (missing_us, mut missing_oa) = make_oa(&mut missing_u16, 0x40);
            missing_oa.name = &missing_us;
            write(op, 8, &missing_oa as *const ObjectAttributes);
            assert_eq!(
                NtGdiDdDDIOpenBundleObjectNtHandleFromName(op),
                NAME_NOT_FOUND
            );
            assert_eq!(read::<HANDLE>(op, 16), sentinel_handle);

            // Named DxgkSharedResource item is rejected with TYPE_MISMATCH.
            write(op, 8, &item_oa as *const ObjectAttributes);
            assert_eq!(
                NtGdiDdDDIOpenBundleObjectNtHandleFromName(op),
                TYPE_MISMATCH
            );
            assert_eq!(read::<HANDLE>(op, 16), sentinel_handle);

            // Zero access and ACCESS_SYSTEM_SECURITY rejected with ACCESS_DENIED.
            let mut open_lower_u16: Vec<u16> = r"\BaseNamedObjects\win32ukstats74bundle"
                .encode_utf16()
                .collect();
            let (open_lower_us, mut open_lower_oa) =
                make_oa(&mut open_lower_u16, 0x40 | OBJ_INHERIT);
            open_lower_oa.name = &open_lower_us;

            write(op, 0, 0u32);
            write(op, 8, &open_lower_oa as *const ObjectAttributes);
            assert_eq!(
                NtGdiDdDDIOpenBundleObjectNtHandleFromName(op),
                ACCESS_DENIED
            );
            write(op, 0, 0x0100_0000u32);
            assert_eq!(
                NtGdiDdDDIOpenBundleObjectNtHandleFromName(op),
                ACCESS_DENIED
            );
            assert_eq!(read::<HANDLE>(op, 16), sentinel_handle);

            // Positive open by case-insensitive name with OBJ_INHERIT.
            write(op, 0, 1u32);
            assert_eq!(
                NtGdiDdDDIOpenBundleObjectNtHandleFromName(op),
                STATUS_SUCCESS
            );
            let h_bundle_opened = read::<HANDLE>(op, 16);
            assert!(!h_bundle_opened.is_null() && h_bundle_opened != h_bundle_orig);
            assert_eq!(
                handles::get_flags(h_bundle_opened),
                Some(handles::HANDLE_FLAG_INHERIT)
            );

            // Close original handle; opened handle keeps the bundle alive and extractable.
            assert!(handles::close(h_bundle_orig));

            let mut extracted: [HANDLE; 2] = [null_mut(), null_mut()];
            let desired = [1u32, 1u32];
            let mut ext_pkt = [0u8; 32];
            write(ext_pkt.as_mut_ptr(), 0, h_bundle_opened);
            write(ext_pkt.as_mut_ptr(), 8, 2u32);
            write(ext_pkt.as_mut_ptr(), 16, desired.as_ptr());
            write(ext_pkt.as_mut_ptr(), 24, extracted.as_mut_ptr());
            assert_eq!(
                NtGdiDdDDIExtractBundleObject(ext_pkt.as_mut_ptr()),
                STATUS_SUCCESS
            );
            let h_res_nt = extracted[0];
            let h_sync_nt = extracted[1];
            assert!(!h_res_nt.is_null() && !h_sync_nt.is_null());

            // Verify extracted sync handle observes the live fence value.
            let mut open_sync = [0u8; 88];
            write(open_sync.as_mut_ptr(), 0, h_sync_nt);
            write(open_sync.as_mut_ptr(), 8, dev);
            assert_eq!(
                NtGdiDdDDIOpenSyncObjectFromNtHandle2(open_sync.as_mut_ptr()),
                STATUS_SUCCESS
            );
            let opened_cpu = read::<*const u64>(open_sync.as_ptr(), 24);
            assert_eq!(opened_cpu.read_unaligned(), 41);
            assert_eq!(cpu_va.read_unaligned(), 41);

            // NtGdiDdDDIGetSharedResourceAdapterLuidFlipManager: negative and positive checks.
            let mut luid_raw = [0xc3u8; 26];
            let lp = luid_raw.as_mut_ptr().add(1);
            let mut std_pkt = [0u8; 24];

            // Both zero -> INVALID.
            write(lp, 0, 0u32);
            write(lp, 8, null_mut::<std::ffi::c_void>());
            write(lp, 16, 0x9999_9999_9999_9999u64);
            assert_eq!(
                NtGdiDdDDIGetSharedResourceAdapterLuidFlipManager(lp),
                INVALID
            );
            assert_eq!(read::<u64>(lp, 16), 0x9999_9999_9999_9999);

            // Both non-zero -> INVALID.
            write(lp, 0, h_global);
            write(lp, 8, h_res_nt);
            assert_eq!(
                NtGdiDdDDIGetSharedResourceAdapterLuidFlipManager(lp),
                INVALID
            );

            // Unknown global handle -> INVALID.
            write(lp, 0, 0xdead_beefu32);
            write(lp, 8, null_mut::<std::ffi::c_void>());
            assert_eq!(
                NtGdiDdDDIGetSharedResourceAdapterLuidFlipManager(lp),
                INVALID
            );

            // Invalid NT handle -> INVALID_HANDLE.
            write(lp, 0, 0u32);
            write(lp, 8, 0xdead_beefusize as HANDLE);
            assert_eq!(
                NtGdiDdDDIGetSharedResourceAdapterLuidFlipManager(lp),
                INVALID_HANDLE
            );

            // Wrong NT handle types (sync object and bundle object) -> TYPE_MISMATCH.
            write(lp, 8, h_sync_nt);
            assert_eq!(
                NtGdiDdDDIGetSharedResourceAdapterLuidFlipManager(lp),
                TYPE_MISMATCH
            );
            write(lp, 8, h_bundle_opened);
            assert_eq!(
                NtGdiDdDDIGetSharedResourceAdapterLuidFlipManager(lp),
                TYPE_MISMATCH
            );

            // Positive via NT resource handle: matches NtGdiDdDDIGetSharedResourceAdapterLuid.
            write(lp, 0, 0u32);
            write(lp, 8, h_res_nt);
            write(lp, 16, 0u64);
            assert_eq!(
                NtGdiDdDDIGetSharedResourceAdapterLuidFlipManager(lp),
                STATUS_SUCCESS
            );
            assert_eq!(read::<u64>(lp, 16), luid);

            write(std_pkt.as_mut_ptr(), 0, 0u32);
            write(std_pkt.as_mut_ptr(), 8, h_res_nt);
            assert_eq!(
                NtGdiDdDDIGetSharedResourceAdapterLuid(std_pkt.as_mut_ptr()),
                STATUS_SUCCESS
            );
            assert_eq!(read::<u64>(lp, 16), read::<u64>(std_pkt.as_ptr(), 16));

            // Positive via legacy global share handle.
            write(lp, 0, h_global);
            write(lp, 8, null_mut::<std::ffi::c_void>());
            write(lp, 16, 0u64);
            assert_eq!(
                NtGdiDdDDIGetSharedResourceAdapterLuidFlipManager(lp),
                STATUS_SUCCESS
            );
            assert_eq!(read::<u64>(lp, 16), luid);

            // Positive via direct NtGdiDdDDIShareObjects NT handle + ConfigureSharedResource denial.
            let mut h_direct_nt: HANDLE = null_mut();
            assert_eq!(
                NtGdiDdDDIShareObjects(
                    1,
                    std::ptr::addr_of!(res_nt),
                    null(),
                    1,
                    &mut h_direct_nt,
                ),
                STATUS_SUCCESS
            );
            assert!(!h_direct_nt.is_null());
            write(lp, 0, 0u32);
            write(lp, 8, h_direct_nt);
            write(lp, 16, 0u64);
            assert_eq!(
                NtGdiDdDDIGetSharedResourceAdapterLuidFlipManager(lp),
                STATUS_SUCCESS
            );
            assert_eq!(read::<u64>(lp, 16), luid);

            let mut cfg = [0u8; 32];
            write(cfg.as_mut_ptr(), 0, [dev, res_nt]);
            write(cfg.as_mut_ptr(), 8, 0u8);
            write(cfg.as_mut_ptr(), 16, handles::CURRENT_PROCESS);
            write(cfg.as_mut_ptr(), 24, 0u8);
            assert_eq!(
                NtGdiDdDDIConfigureSharedResource(cfg.as_ptr()),
                STATUS_SUCCESS
            );
            assert_eq!(
                NtGdiDdDDIGetSharedResourceAdapterLuidFlipManager(lp),
                ACCESS_DENIED
            );
            write(cfg.as_mut_ptr(), 24, 1u8);
            assert_eq!(
                NtGdiDdDDIConfigureSharedResource(cfg.as_ptr()),
                STATUS_SUCCESS
            );

            // Read-only output page rejected for both exports with otherwise-valid inputs.
            let base = memory::VirtualAlloc(
                null_mut(),
                2 * BOUNDARY,
                MEM_COMMIT | MEM_RESERVE,
                PAGE_READWRITE,
            );
            assert!(!base.is_null());
            let page0 = base.cast::<u8>();
            let page1 = page0.add(BOUNDARY);
            write(page1, 0, 1u32);
            write(page1, 8, &open_lower_oa as *const ObjectAttributes);
            write(page1.add(64), 0, 0u32);
            write(page1.add(64), 8, h_res_nt);
            let straddle = page1.sub(16);
            write(straddle, 0, 1u32);
            write(straddle, 8, &open_lower_oa as *const ObjectAttributes);
            let mut old_prot = 0u32;
            assert_ne!(
                memory::VirtualProtect(page1.cast(), 4096, PAGE_READONLY, &mut old_prot),
                0
            );
            assert_eq!(NtGdiDdDDIOpenBundleObjectNtHandleFromName(page1), INVALID);
            assert_eq!(
                NtGdiDdDDIOpenBundleObjectNtHandleFromName(straddle),
                INVALID
            );
            // Overwrite input header in still-RW page0 with valid h_res_nt; output at +16 lies in RO page1.
            write(straddle, 0, 0u32);
            write(straddle, 8, h_res_nt);
            assert_eq!(
                NtGdiDdDDIGetSharedResourceAdapterLuidFlipManager(page1.add(64)),
                INVALID
            );
            assert_eq!(
                NtGdiDdDDIGetSharedResourceAdapterLuidFlipManager(straddle),
                INVALID
            );
            assert_ne!(
                memory::VirtualProtect(page1.cast(), 4096, PAGE_READWRITE, &mut old_prot),
                0
            );
            assert_ne!(memory::VirtualFree(base, 0, MEM_RELEASE), 0);

            // Closing the last bundle handle unregisters the bundle name.
            assert!(handles::close(h_bundle_opened));
            write(op, 0, 1u32);
            write(op, 8, &open_lower_oa as *const ObjectAttributes);
            write(op, 16, sentinel_handle);
            assert_eq!(
                NtGdiDdDDIOpenBundleObjectNtHandleFromName(op),
                NAME_NOT_FOUND
            );
            assert_eq!(read::<HANDLE>(op, 16), sentinel_handle);

            assert!(handles::close(h_direct_nt));
            assert!(handles::close(h_res_nt));
            assert!(handles::close(h_sync_nt));
            destroy_device(dev);
            close_adapter(h_adapter);

            assert_eq!((open_raw[0], open_raw[OPEN_BUNDLE_NAME_SIZE + 1]), (0x5a, 0x5a));
            assert_eq!((luid_raw[0], luid_raw[25]), (0xc3, 0xc3));
            assert_eq!(teb::last_error(), 0x7402);
        }
    }
}
