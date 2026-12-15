//! Guest-local WDDM 3.2 feature-enablement query syscall for `win32u.dll`.
//!
//! # Exports (1)
//! - `NtDxgkIsFeatureEnabled` (`D3DKMT_ISFEATUREENABLED`, 12 B)
//!
//! # Primary references
//! - Microsoft Windows SDK / WDK `10.0.26100.6584` and `10.0.28000.3231`
//!   verbatim headers:
//!   - `shared/d3dkmthk.h` (`D3DKMT_ISFEATUREENABLED`, `D3DKMTIsFeatureEnabled`):
//!     - `+0x00` `hAdapter: D3DKMT_HANDLE` (`u32`, `[in]`)
//!     - `+0x04` `FeatureId: DXGK_FEATURE_ID` (`u32`, `[in]`)
//!     - `+0x08` `Result: DXGK_ISFEATUREENABLED_RESULT` (`4 B`, `[out]`)
//!   - `shared/d3dukmdt.h` (`DXGK_FEATURE_CATEGORY`, `DXGK_DEFINE_FEATURE_ID`,
//!     `DXGK_DRIVER_FEATURE`, `DXGK_OS_FEATURE`, `DXGK_FEATURE_ID`,
//!     `DXGK_FEATURE_VERSION`, `DXGK_ISFEATUREENABLED_RESULT`):
//!     - `DXGK_DEFINE_FEATURE_ID(Category, IdValue) = ((Category) << 28) | (IdValue)`
//!     - `DXGK_ISFEATUREENABLED_RESULT` (`4 B`):
//!       - `+0x00` `Version: UINT16`
//!       - `+0x02` `Value: DXGK_FEATURE_VERSION` (`UINT16`):
//!         bit 0 `Enabled`, bit 1 `KnownFeature`, bit 2 `SupportedByDriver`,
//!         bit 3 `SupportedOnCurrentConfig`, bits 4..15 reserved (`0` in WDK 26100).
//! - Microsoft Learn WDK DDI specification (`Querying WDDM feature support and
//!   enablement`, `D3DKMTIsFeatureEnabled`, `D3DKMT_ISFEATUREENABLED`,
//!   `DXGK_ISFEATUREENABLED_RESULT`, `DXGK_FEATURE_ID`).
//! - Wine 12 `dlls/win32u/win32u.spec` (LGPL-2.1-or-later) for syscall export name.
//!
//! # Real runtime feature backing
//! Only WDK features genuinely implemented by the guest WDDM runtime report
//! `Enabled = 1`:
//! - `DXGK_FEATURE_64K_PT_DEMOTION_FIX` (`0x0000_0022`, OS fix in legacy category 0):
//!   backed by `super::va::Space::{set_mapping,clear_mappings}`, which splits 64 KB
//!   GPU VA ranges on partial 4 KB remaps while preserving `driver_protection`,
//!   allocation handles, and adjusted allocation offsets (`SupportedByDriver = 0`).
//! - `DXGK_FEATURE_READONLY_EXISTINGSYSMEM` (`0x1000_0006`, OS): backed by
//!   `super::allocation` (`READ_ONLY | EXISTING_SYS_MEM` over read-only guest
//!   memory) and `kmt_va` (`Map`/`UpdateGpuVirtualAddress` rejecting `PROT_WRITE`
//!   with `STATUS_ACCESS_DENIED` on read-only allocations; `SupportedByDriver = 0`).
//!
//! All other verified WDK `10.0.26100` / `10.0.28000` `DXGK_FEATURE_ID` values
//! (including `HWFLIPQUEUE`, `LDA_GPUPV`, `USER_MODE_SUBMISSION`,
//! `KERNEL_MODE_TESTING`, `GPUVAIOMMU`, `NATIVE_FENCE`,
//! `QUERYSTATISTICS_EXTENSIONS`, `RESERVE_GPUVA_ZERO_BASE_ADDRESS`,
//! `PER_PTE_PAGE_SIZE`, `EXCLUSIVE_ENGINE_ACCESS`, etc.) report
//! `KnownFeature = 1, Enabled = 0, Version = 0` matching the runtime's actual
//! capabilities. Unknown feature IDs report `KnownFeature = 0, Enabled = 0,
//! Version = 0` with `STATUS_SUCCESS` after validating any non-zero `hAdapter`.
//!
//! # Documented limits
//! - No host registry overrides, KMD feature handshaking, or host driver probes
//!   are performed; all results reflect the local guest WDDM runtime only.
//! - `DXGK_FEATURE_GPUVAIOMMU` is a global feature per WDK (`hAdapter == 0`
//!   required; non-zero `hAdapter` fails with `STATUS_INVALID_PARAMETER`).
//!   Per-adapter driver features require a live open `hAdapter != 0` validated
//!   against `super::adapter`. OS-category features and legacy category-0 OS
//!   bugfixes accept either `hAdapter == 0` or a live open `hAdapter != 0`.

use super::*;

// Microsoft WDK shared/d3dkmthk.h: sizeof(D3DKMT_ISFEATUREENABLED) == 12.
//   0..4  hAdapter: D3DKMT_HANDLE (u32)
//   4..8  FeatureId: DXGK_FEATURE_ID (u32)
//   8..12 Result: DXGK_ISFEATUREENABLED_RESULT ([Version: u16, Value: u16])
const IS_FEATURE_ENABLED_SIZE: usize = 12;

// DXGK_ISFEATUREENABLED_RESULT bitflags (WDK 10.0.26100.0 shared/d3dukmdt.h).
const FLAG_ENABLED: u16 = 1 << 0;
const FLAG_KNOWN_FEATURE: u16 = 1 << 1;
const FLAG_SUPPORTED_ON_CURRENT_CONFIG: u16 = 1 << 3;

// DXGK_FEATURE_CATEGORY / DXGK_DEFINE_FEATURE_ID (WDK shared/d3dukmdt.h).
const DXGK_FEATURE_ID_CATEGORY_SHIFT: u32 = 28;
const DXGK_FEATURE_CATEGORY_DRIVER: u32 = 0;
const DXGK_FEATURE_CATEGORY_OS: u32 = 1;

const fn define_feature_id(category: u32, sub_id: u32) -> u32 {
    (category << DXGK_FEATURE_ID_CATEGORY_SHIFT) | sub_id
}

// Verified WDK 10.0.26100.6584 / 10.0.28000.3231 DXGK_FEATURE_ID constants.
// Category 0: DXGK_FEATURE_CATEGORY_DRIVER (includes legacy category-0 OS fixes).
const DXGK_FEATURE_HWSCH: u32 = define_feature_id(DXGK_FEATURE_CATEGORY_DRIVER, 0);
const DXGK_FEATURE_HWFLIPQUEUE: u32 = define_feature_id(DXGK_FEATURE_CATEGORY_DRIVER, 1);
const DXGK_FEATURE_LDA_GPUPV: u32 = define_feature_id(DXGK_FEATURE_CATEGORY_DRIVER, 2);
const DXGK_FEATURE_KMD_SIGNAL_CPU_EVENT: u32 = define_feature_id(DXGK_FEATURE_CATEGORY_DRIVER, 3);
const DXGK_FEATURE_USER_MODE_SUBMISSION: u32 = define_feature_id(DXGK_FEATURE_CATEGORY_DRIVER, 4);
const DXGK_FEATURE_SHARE_BACKING_STORE_WITH_KMD: u32 =
    define_feature_id(DXGK_FEATURE_CATEGORY_DRIVER, 5);
const DXGK_FEATURE_SAMPLE: u32 = define_feature_id(DXGK_FEATURE_CATEGORY_DRIVER, 31);
const DXGK_FEATURE_PAGE_BASED_MEMORY_MANAGER: u32 =
    define_feature_id(DXGK_FEATURE_CATEGORY_DRIVER, 32);
const DXGK_FEATURE_KERNEL_MODE_TESTING: u32 = define_feature_id(DXGK_FEATURE_CATEGORY_DRIVER, 33);
const DXGK_FEATURE_64K_PT_DEMOTION_FIX: u32 = define_feature_id(DXGK_FEATURE_CATEGORY_DRIVER, 34);
const DXGK_FEATURE_GPUPV_PRESENT_HWQUEUE: u32 = define_feature_id(DXGK_FEATURE_CATEGORY_DRIVER, 35);
const DXGK_FEATURE_GPUVAIOMMU: u32 = define_feature_id(DXGK_FEATURE_CATEGORY_DRIVER, 36);
const DXGK_FEATURE_NATIVE_FENCE: u32 = define_feature_id(DXGK_FEATURE_CATEGORY_DRIVER, 37);
// WDK 10.0.28000.3231 driver feature additions (shared/d3dukmdt.h).
const DXGK_FEATURE_EXTENDED_SEGMENT_FLAGS: u32 =
    define_feature_id(DXGK_FEATURE_CATEGORY_DRIVER, 38);
const DXGK_FEATURE_FAULT_AND_STALL: u32 = define_feature_id(DXGK_FEATURE_CATEGORY_DRIVER, 39);
const DXGK_FEATURE_SINGLE_ADAPTER_HYBRID_MODE: u32 =
    define_feature_id(DXGK_FEATURE_CATEGORY_DRIVER, 40);
const DXGK_FEATURE_SYNC_PRESENT_RENDER_HWQ_ONLY: u32 =
    define_feature_id(DXGK_FEATURE_CATEGORY_DRIVER, 41);
const DXGK_FEATURE_UNIFIED_SCHEDULING_MODEL: u32 =
    define_feature_id(DXGK_FEATURE_CATEGORY_DRIVER, 42);
const DXGK_FEATURE_NOTIFY_RESIDENCY2: u32 = define_feature_id(DXGK_FEATURE_CATEGORY_DRIVER, 43);
const DXGK_FEATURE_PROCESS_DEBUG_BLOB_COLLECTION: u32 =
    define_feature_id(DXGK_FEATURE_CATEGORY_DRIVER, 45);
const DXGK_FEATURE_PANEL_BUFFER_CONTROL: u32 = define_feature_id(DXGK_FEATURE_CATEGORY_DRIVER, 46);
const DXGK_FEATURE_ENGINE_PPM_SETTINGS: u32 = define_feature_id(DXGK_FEATURE_CATEGORY_DRIVER, 47);
const DXGK_FEATURE_INTELLIGENT_CARVEOUT: u32 = define_feature_id(DXGK_FEATURE_CATEGORY_DRIVER, 48);
const DXGK_FEATURE_TARGET_PROPERTY_MAP: u32 = define_feature_id(DXGK_FEATURE_CATEGORY_DRIVER, 49);
const DXGK_FEATURE_PARTITION_SEGMENT: u32 = define_feature_id(DXGK_FEATURE_CATEGORY_DRIVER, 51);
const DXGK_FEATURE_PAGING_INTENT: u32 = define_feature_id(DXGK_FEATURE_CATEGORY_DRIVER, 52);
const DXGK_FEATURE_SYSMEM_PAGING: u32 = define_feature_id(DXGK_FEATURE_CATEGORY_DRIVER, 53);

// Category 1: DXGK_FEATURE_CATEGORY_OS (WDK 10.0.26100.6584 / 10.0.28000.3231).
const DXGK_FEATURE_QUERYSTATISTICS_EXTENSIONS: u32 = define_feature_id(DXGK_FEATURE_CATEGORY_OS, 0);
const DXGK_FEATURE_RESERVE_GPUVA_ZERO_BASE_ADDRESS: u32 =
    define_feature_id(DXGK_FEATURE_CATEGORY_OS, 1);
const DXGK_FEATURE_PER_PTE_PAGE_SIZE: u32 = define_feature_id(DXGK_FEATURE_CATEGORY_OS, 2);
const DXGK_FEATURE_FENCE_SIGNAL_FROM_SWS_NODE: u32 = define_feature_id(DXGK_FEATURE_CATEGORY_OS, 3);
const DXGK_FEATURE_SUPPRESSVSYNC_INTERRUPTS: u32 = define_feature_id(DXGK_FEATURE_CATEGORY_OS, 4);
const DXGK_FEATURE_FEATURE_INTERFACE_EXTENSIONS: u32 =
    define_feature_id(DXGK_FEATURE_CATEGORY_OS, 5);
const DXGK_FEATURE_READONLY_EXISTINGSYSMEM: u32 = define_feature_id(DXGK_FEATURE_CATEGORY_OS, 6);
const DXGK_FEATURE_OPPORTUNISTIC_64KB_PAGES: u32 = define_feature_id(DXGK_FEATURE_CATEGORY_OS, 7);
const DXGK_FEATURE_IOMMU_ATS_SUPPORT: u32 = define_feature_id(DXGK_FEATURE_CATEGORY_OS, 8);
const DXGK_FEATURE_EXCLUSIVE_ENGINE_ACCESS: u32 = define_feature_id(DXGK_FEATURE_CATEGORY_OS, 9);
const DXGK_FEATURE_INTELLIGENT_CARVEOUT_OS: u32 = define_feature_id(DXGK_FEATURE_CATEGORY_OS, 11);

#[derive(Clone, Copy, PartialEq, Eq)]
enum AdapterScope {
    /// Per-adapter WDDM feature: requires a live open `hAdapter != 0`.
    AdapterRequired,
    /// Global WDDM feature (WDK: `hAdapter` must be `NULL`).
    GlobalOnly,
    /// OS-level feature or legacy category-0 OS fix: accepts `hAdapter == 0`
    /// or a validated live `hAdapter != 0`.
    OsGlobalOrAdapter,
}

#[derive(Clone, Copy)]
struct FeatureEntry {
    scope: AdapterScope,
    version: u16,
    flags: u16,
}

impl FeatureEntry {
    const fn disabled_driver() -> Self {
        Self {
            scope: AdapterScope::AdapterRequired,
            version: 0,
            flags: FLAG_KNOWN_FEATURE,
        }
    }

    const fn disabled_global() -> Self {
        Self {
            scope: AdapterScope::GlobalOnly,
            version: 0,
            flags: FLAG_KNOWN_FEATURE,
        }
    }

    const fn enabled_os(version: u16) -> Self {
        Self {
            scope: AdapterScope::OsGlobalOrAdapter,
            version,
            flags: FLAG_ENABLED | FLAG_KNOWN_FEATURE | FLAG_SUPPORTED_ON_CURRENT_CONFIG,
        }
    }

    const fn disabled_os() -> Self {
        Self {
            scope: AdapterScope::OsGlobalOrAdapter,
            version: 0,
            flags: FLAG_KNOWN_FEATURE,
        }
    }
}

fn lookup_feature(feature_id: u32) -> Option<FeatureEntry> {
    match feature_id {
        // CPU-side queue and mapping bookkeeping doesn't imply KMD support.
        DXGK_FEATURE_HWSCH | DXGK_FEATURE_PAGE_BASED_MEMORY_MANAGER =>
            Some(FeatureEntry::disabled_driver()),

        // Real guest WDDM OS-level features implemented in win32u::kmt / kmt_va.
        DXGK_FEATURE_64K_PT_DEMOTION_FIX => Some(FeatureEntry::enabled_os(1)),
        DXGK_FEATURE_READONLY_EXISTINGSYSMEM => Some(FeatureEntry::enabled_os(1)),

        // Global WDK feature: WDK requires hAdapter == NULL.
        DXGK_FEATURE_GPUVAIOMMU => Some(FeatureEntry::disabled_global()),

        // Known WDK driver features not implemented by the guest runtime.
        DXGK_FEATURE_HWFLIPQUEUE
        | DXGK_FEATURE_LDA_GPUPV
        | DXGK_FEATURE_KMD_SIGNAL_CPU_EVENT
        | DXGK_FEATURE_USER_MODE_SUBMISSION
        | DXGK_FEATURE_SHARE_BACKING_STORE_WITH_KMD
        | DXGK_FEATURE_SAMPLE
        | DXGK_FEATURE_KERNEL_MODE_TESTING
        | DXGK_FEATURE_NATIVE_FENCE
        | DXGK_FEATURE_EXTENDED_SEGMENT_FLAGS
        | DXGK_FEATURE_FAULT_AND_STALL
        | DXGK_FEATURE_SINGLE_ADAPTER_HYBRID_MODE
        | DXGK_FEATURE_SYNC_PRESENT_RENDER_HWQ_ONLY
        | DXGK_FEATURE_UNIFIED_SCHEDULING_MODEL
        | DXGK_FEATURE_NOTIFY_RESIDENCY2
        | DXGK_FEATURE_PROCESS_DEBUG_BLOB_COLLECTION
        | DXGK_FEATURE_PANEL_BUFFER_CONTROL
        | DXGK_FEATURE_ENGINE_PPM_SETTINGS
        | DXGK_FEATURE_INTELLIGENT_CARVEOUT
        | DXGK_FEATURE_TARGET_PROPERTY_MAP
        | DXGK_FEATURE_PARTITION_SEGMENT
        | DXGK_FEATURE_PAGING_INTENT
        | DXGK_FEATURE_SYSMEM_PAGING => Some(FeatureEntry::disabled_driver()),

        // Known WDK OS features (and legacy category-0 GPU-PV OS fix) not enabled
        // by the guest runtime.
        DXGK_FEATURE_GPUPV_PRESENT_HWQUEUE
        | DXGK_FEATURE_QUERYSTATISTICS_EXTENSIONS
        | DXGK_FEATURE_RESERVE_GPUVA_ZERO_BASE_ADDRESS
        | DXGK_FEATURE_PER_PTE_PAGE_SIZE
        | DXGK_FEATURE_FENCE_SIGNAL_FROM_SWS_NODE
        | DXGK_FEATURE_SUPPRESSVSYNC_INTERRUPTS
        | DXGK_FEATURE_FEATURE_INTERFACE_EXTENSIONS
        | DXGK_FEATURE_OPPORTUNISTIC_64KB_PAGES
        | DXGK_FEATURE_IOMMU_ATS_SUPPORT
        | DXGK_FEATURE_EXCLUSIVE_ENGINE_ACCESS
        | DXGK_FEATURE_INTELLIGENT_CARVEOUT_OS => Some(FeatureEntry::disabled_os()),

        _ => None,
    }
}

unsafe fn is_feature_enabled(p: *mut u8) -> Result {
    packet(p, IS_FEATURE_ENABLED_SIZE, true)?;
    let [h_adapter, feature_id] = read::<[u32; 2]>(p, 0);

    // Always validate a non-zero adapter handle first so closed/invalid handles
    // return STATUS_INVALID_PARAMETER and removed adapters return
    // STATUS_DEVICE_REMOVED regardless of FeatureId.
    if h_adapter != 0 {
        adapter::current_luid(h_adapter)?;
    }

    let (version, flags) = match lookup_feature(feature_id) {
        Some(entry) => {
            match entry.scope {
                AdapterScope::AdapterRequired if h_adapter == 0 => return Err(INVALID),
                AdapterScope::GlobalOnly if h_adapter != 0 => return Err(INVALID),
                _ => {}
            }
            (entry.version, entry.flags)
        }
        None => (0, 0),
    };

    write(p, 8, [version, flags]);
    Ok(())
}

pub unsafe extern "win64" fn NtDxgkIsFeatureEnabled(p: *mut u8) -> NTSTATUS {
    status(is_feature_enabled(p))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::kernel32::memory;
    use crate::misc::win32u::{
        NtGdiDdDDIFreeGpuVirtualAddress, NtGdiDdDDIMapGpuVirtualAddress,
        NtGdiDdDDIReserveGpuVirtualAddress,
    };
    use crate::teb;
    use std::ptr::null_mut;

    unsafe fn open_adapter() -> Option<u32> {
        let luid = dxgi::adapter_luid();
        let mut pkt = [luid as u32, (luid >> 32) as u32, u32::MAX];
        let st = adapter::open_from_luid(pkt.as_mut_ptr().cast());
        if luid == 0 {
            assert_eq!(st, INVALID);
            return None;
        }
        assert_eq!(st, STATUS_SUCCESS);
        Some(pkt[2])
    }

    unsafe fn close_adapter(h: u32) {
        assert_eq!(
            adapter::NtGdiDdDDICloseAdapter((&h as *const u32).cast()),
            STATUS_SUCCESS
        );
    }

    unsafe fn query(h_adapter: u32, feature_id: u32) -> (NTSTATUS, u16, u16) {
        let mut raw = [0x5au8; IS_FEATURE_ENABLED_SIZE + 2];
        let p = raw.as_mut_ptr().add(1);
        write(p, 0, [h_adapter, feature_id]);
        write(p, 8, [0xbeefu16, 0xcafeu16]);
        let st = NtDxgkIsFeatureEnabled(p);
        assert_eq!((raw[0], raw[IS_FEATURE_ENABLED_SIZE + 1]), (0x5a, 0x5a));
        assert_eq!(read::<[u32; 2]>(p, 0), [h_adapter, feature_id]);
        let [version, flags] = read::<[u16; 2]>(p, 8);
        (st, version, flags)
    }

    #[test]
    fn feature_enabled_pointer_scope_and_unknown_ids() {
        let _serial = crate::user32::TEST_SERIAL
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        unsafe {
            teb::set_last_error(0x2720);
            assert_eq!(NtDxgkIsFeatureEnabled(null_mut()), INVALID);
            assert_eq!(
                NtDxgkIsFeatureEnabled(0x1000usize as *mut u8),
                INVALID
            );

            // Guard-page straddling and read-only packet rejection.
            let pages = memory::VirtualAlloc(
                null_mut(),
                0x8000,
                memory::MEM_COMMIT | memory::MEM_RESERVE,
                memory::PAGE_READWRITE,
            ) as *mut u8;
            assert!(!pages.is_null());
            let mut old_prot = 0u32;
            assert_ne!(
                memory::VirtualProtect(
                    pages.add(0x4000).cast(),
                    0x4000,
                    memory::PAGE_NOACCESS,
                    &mut old_prot
                ),
                0
            );
            assert_eq!(NtDxgkIsFeatureEnabled(pages.add(0x4000 - 4)), INVALID);
            assert_eq!(NtDxgkIsFeatureEnabled(pages.add(0x4000 - 8)), INVALID);

            write(pages, 0, [0u32, DXGK_FEATURE_GPUVAIOMMU]);
            write(pages, 8, [0x1111u16, 0x2222u16]);
            assert_ne!(
                memory::VirtualProtect(
                    pages.cast(),
                    0x4000,
                    memory::PAGE_READONLY,
                    &mut old_prot
                ),
                0
            );
            assert_eq!(NtDxgkIsFeatureEnabled(pages), INVALID);
            assert_eq!(read::<[u16; 2]>(pages, 8), [0x1111, 0x2222]);
            assert_ne!(memory::VirtualFree(pages.cast(), 0, memory::MEM_RELEASE), 0);

            // Invalid adapter handle fails across all feature categories without touching Result.
            for fid in [
                DXGK_FEATURE_HWSCH,
                DXGK_FEATURE_PAGE_BASED_MEMORY_MANAGER,
                DXGK_FEATURE_64K_PT_DEMOTION_FIX,
                DXGK_FEATURE_GPUVAIOMMU,
                DXGK_FEATURE_READONLY_EXISTINGSYSMEM,
                0x0000_0999,
            ] {
                assert_eq!(query(0x1234_5678, fid), (INVALID, 0xbeef, 0xcafe));
            }

            // Per-adapter driver features reject hAdapter == 0.
            for fid in [
                DXGK_FEATURE_HWSCH,
                DXGK_FEATURE_HWFLIPQUEUE,
                DXGK_FEATURE_USER_MODE_SUBMISSION,
                DXGK_FEATURE_PAGE_BASED_MEMORY_MANAGER,
                DXGK_FEATURE_KERNEL_MODE_TESTING,
                DXGK_FEATURE_NATIVE_FENCE,
            ] {
                assert_eq!(query(0, fid), (INVALID, 0xbeef, 0xcafe));
            }

            // Global feature DXGK_FEATURE_GPUVAIOMMU (36) succeeds with hAdapter == 0.
            assert_eq!(
                query(0, DXGK_FEATURE_GPUVAIOMMU),
                (STATUS_SUCCESS, 0, FLAG_KNOWN_FEATURE)
            );

            // OS-level features work with hAdapter == 0.
            let expected_os_enabled =
                FLAG_ENABLED | FLAG_KNOWN_FEATURE | FLAG_SUPPORTED_ON_CURRENT_CONFIG;
            assert_eq!(
                query(0, DXGK_FEATURE_64K_PT_DEMOTION_FIX),
                (STATUS_SUCCESS, 1, expected_os_enabled)
            );
            assert_eq!(
                query(0, DXGK_FEATURE_READONLY_EXISTINGSYSMEM),
                (STATUS_SUCCESS, 1, expected_os_enabled)
            );
            for fid in [
                DXGK_FEATURE_GPUPV_PRESENT_HWQUEUE,
                DXGK_FEATURE_QUERYSTATISTICS_EXTENSIONS,
                DXGK_FEATURE_RESERVE_GPUVA_ZERO_BASE_ADDRESS,
                DXGK_FEATURE_PER_PTE_PAGE_SIZE,
                DXGK_FEATURE_FENCE_SIGNAL_FROM_SWS_NODE,
                DXGK_FEATURE_SUPPRESSVSYNC_INTERRUPTS,
                DXGK_FEATURE_FEATURE_INTERFACE_EXTENSIONS,
                DXGK_FEATURE_OPPORTUNISTIC_64KB_PAGES,
                DXGK_FEATURE_IOMMU_ATS_SUPPORT,
                DXGK_FEATURE_EXCLUSIVE_ENGINE_ACCESS,
                DXGK_FEATURE_INTELLIGENT_CARVEOUT_OS,
            ] {
                assert_eq!(query(0, fid), (STATUS_SUCCESS, 0, FLAG_KNOWN_FEATURE));
            }

            // Unknown feature IDs report KnownFeature == 0, Enabled == 0, Version == 0.
            for fid in [6u32, 30, 44, 50, 0x1000_000a, 0x1000_00ff, 0x2000_0000, 0xffff_ffff] {
                assert_eq!(query(0, fid), (STATUS_SUCCESS, 0, 0));
            }

            assert_eq!(teb::last_error(), 0x2720);
        }
    }

    #[test]
    fn feature_enabled_matches_live_runtime_consumers() {
        let _serial = crate::user32::TEST_SERIAL
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        unsafe {
            let Some(h_adapter) = open_adapter() else {
                return;
            };

            let expected_os_enabled =
                FLAG_ENABLED | FLAG_KNOWN_FEATURE | FLAG_SUPPORTED_ON_CURRENT_CONFIG;

            // Global-only DXGK_FEATURE_GPUVAIOMMU rejects non-zero hAdapter.
            assert_eq!(
                query(h_adapter, DXGK_FEATURE_GPUVAIOMMU),
                (INVALID, 0xbeef, 0xcafe)
            );

            // Disabled driver features report KnownFeature == 1, Enabled == 0.
            for fid in [
                DXGK_FEATURE_HWSCH,
                DXGK_FEATURE_PAGE_BASED_MEMORY_MANAGER,
                DXGK_FEATURE_HWFLIPQUEUE,
                DXGK_FEATURE_LDA_GPUPV,
                DXGK_FEATURE_KMD_SIGNAL_CPU_EVENT,
                DXGK_FEATURE_USER_MODE_SUBMISSION,
                DXGK_FEATURE_SHARE_BACKING_STORE_WITH_KMD,
                DXGK_FEATURE_SAMPLE,
                DXGK_FEATURE_KERNEL_MODE_TESTING,
                DXGK_FEATURE_NATIVE_FENCE,
            ] {
                assert_eq!(
                    query(h_adapter, fid),
                    (STATUS_SUCCESS, 0, FLAG_KNOWN_FEATURE)
                );
            }

            // OS features also succeed when queried with a live adapter handle.
            assert_eq!(
                query(h_adapter, DXGK_FEATURE_64K_PT_DEMOTION_FIX),
                (STATUS_SUCCESS, 1, expected_os_enabled)
            );
            assert_eq!(
                query(h_adapter, DXGK_FEATURE_READONLY_EXISTINGSYSMEM),
                (STATUS_SUCCESS, 1, expected_os_enabled)
            );
            assert_eq!(
                query(h_adapter, DXGK_FEATURE_QUERYSTATISTICS_EXTENSIONS),
                (STATUS_SUCCESS, 0, FLAG_KNOWN_FEATURE)
            );
            assert_eq!(
                query(h_adapter, DXGK_FEATURE_RESERVE_GPUVA_ZERO_BASE_ADDRESS),
                (STATUS_SUCCESS, 0, FLAG_KNOWN_FEATURE)
            );
            assert_eq!(query(h_adapter, 0x1000_00ff), (STATUS_SUCCESS, 0, 0));

            // Cross-check against real runtime consumers on the same adapter.
            let mut dev_pkt = [0u8; 64];
            write(dev_pkt.as_mut_ptr(), 0, h_adapter);
            assert_eq!(NtGdiDdDDICreateDevice(dev_pkt.as_mut_ptr()), STATUS_SUCCESS);
            let h_device = read::<u32>(dev_pkt.as_ptr(), 12);

            // CPU-backed queues remain usable without hardware scheduling.
            //    UMS/NativeFence/KernelModeTesting disabled <-> flags rejected with UNSUPPORTED.
            let mut hc_pkt = [0u8; 40];
            write(hc_pkt.as_mut_ptr(), 0, h_device);
            assert_eq!(NtGdiDdDDICreateHwContext(hc_pkt.as_mut_ptr()), STATUS_SUCCESS);
            let h_hw_ctx = read::<u32>(hc_pkt.as_ptr(), 32);

            let mut hq_pkt = [0u8; 48];
            write(hq_pkt.as_mut_ptr(), 0, h_hw_ctx);
            assert_eq!(NtGdiDdDDICreateHwQueue(hq_pkt.as_mut_ptr()), STATUS_SUCCESS);
            let h_hw_q = read::<u32>(hq_pkt.as_ptr(), 24);
            assert_eq!(
                NtGdiDdDDIDestroyHwQueue((&h_hw_q as *const u32).cast()),
                STATUS_SUCCESS
            );
            for bad_flag in [1u32 << 4, 1 << 5, 1 << 6] {
                hq_pkt.fill(0);
                write(hq_pkt.as_mut_ptr(), 0, [h_hw_ctx, bad_flag]);
                assert_eq!(NtGdiDdDDICreateHwQueue(hq_pkt.as_mut_ptr()), UNSUPPORTED);
            }
            assert_eq!(
                NtGdiDdDDIDestroyHwContext((&h_hw_ctx as *const u32).cast()),
                STATUS_SUCCESS
            );

            // 2. PAGE_BASED_MEMORY_MANAGER + 64K_PT_DEMOTION_FIX + READONLY_EXISTINGSYSMEM
            //    enabled, RESERVE_GPUVA_ZERO_BASE_ADDRESS disabled.
            let mut pq_pkt = [0u8; 32];
            write(pq_pkt.as_mut_ptr(), 0, h_device);
            assert_eq!(
                NtGdiDdDDICreatePagingQueue(pq_pkt.as_mut_ptr()),
                STATUS_SUCCESS
            );
            let h_pq = read::<u32>(pq_pkt.as_ptr(), 8);

            let mut res_pkt = [0u8; 72];
            write(res_pkt.as_mut_ptr(), 0, h_pq);
            write(res_pkt.as_mut_ptr(), 32, 0x1_0000u64); // 64 KB
            write(res_pkt.as_mut_ptr(), 48, 0x1234u64); // DriverProtection
            assert_eq!(
                NtGdiDdDDIReserveGpuVirtualAddress(res_pkt.as_mut_ptr()),
                STATUS_SUCCESS
            );
            let va_base = read::<u64>(res_pkt.as_ptr(), 56);
            assert!(va_base >= 0x1_0000);

            // Read-only ExistingSysMem allocation over PAGE_READONLY memory.
            let ro_mem = memory::VirtualAlloc(
                null_mut(),
                0x1_0000,
                memory::MEM_COMMIT | memory::MEM_RESERVE,
                memory::PAGE_READWRITE,
            ) as *mut u8;
            assert!(!ro_mem.is_null());
            let mut old_prot = 0u32;
            assert_ne!(
                memory::VirtualProtect(
                    ro_mem.cast(),
                    0x1_0000,
                    memory::PAGE_READONLY,
                    &mut old_prot
                ),
                0
            );
            let mut std_alloc = [0u8; 24];
            write(std_alloc.as_mut_ptr(), 0, 1u32); // EXISTINGHEAP
            write(std_alloc.as_mut_ptr(), 8, 0x1_0000usize);
            let mut alloc_info = [0u8; 40];
            write(alloc_info.as_mut_ptr(), 8, ro_mem as usize);
            let mut create_alloc = [0u8; 72];
            write(create_alloc.as_mut_ptr(), 0, h_device);
            write(create_alloc.as_mut_ptr(), 32, std_alloc.as_ptr());
            write(create_alloc.as_mut_ptr(), 44, 1u32);
            write(create_alloc.as_mut_ptr(), 48, alloc_info.as_mut_ptr());
            write(create_alloc.as_mut_ptr(), 56, 0x0001_00a1u32); // STANDARD | READ_ONLY | EXISTING_SYS_MEM | CREATE_RESOURCE
            assert_eq!(
                NtGdiDdDDICreateAllocation(create_alloc.as_mut_ptr()),
                STATUS_SUCCESS
            );
            let h_alloc = read::<u32>(alloc_info.as_ptr(), 0);

            // Writable GPU VA map on read-only ExistingSysMem fails with ACCESS_DENIED.
            let mut map_pkt = [0u8; 104];
            write(map_pkt.as_mut_ptr(), 0, h_pq);
            write(map_pkt.as_mut_ptr(), 8, va_base);
            write(map_pkt.as_mut_ptr(), 32, h_alloc);
            write(map_pkt.as_mut_ptr(), 48, 16u64); // 64 KB
            write(map_pkt.as_mut_ptr(), 56, va::PROT_WRITE);
            assert_eq!(
                NtGdiDdDDIMapGpuVirtualAddress(map_pkt.as_mut_ptr()),
                ACCESS_DENIED
            );

            // Read-only 64 KB map, then partial 4 KB subrange demotion preserving neighbors.
            write(map_pkt.as_mut_ptr(), 56, 0u64);
            write(map_pkt.as_mut_ptr(), 64, 0x5678u64);
            assert_eq!(
                NtGdiDdDDIMapGpuVirtualAddress(map_pkt.as_mut_ptr()),
                STATUS_SUCCESS
            );
            write(map_pkt.as_mut_ptr(), 8, va_base + 0x2000);
            write(map_pkt.as_mut_ptr(), 40, 2u64);
            write(map_pkt.as_mut_ptr(), 48, 1u64);
            write(map_pkt.as_mut_ptr(), 64, 0x9abcu64);
            assert_eq!(
                NtGdiDdDDIMapGpuVirtualAddress(map_pkt.as_mut_ptr()),
                STATUS_SUCCESS
            );
            {
                let table = registry();
                let left = table.va.mappings.get(&va_base).expect("left 64K split");
                assert_eq!(left.end, va_base + 0x2000);
                assert_eq!(left.driver_protection, 0x5678);
                let mid = table
                    .va
                    .mappings
                    .get(&(va_base + 0x2000))
                    .expect("4K demoted slice");
                assert_eq!(mid.end, va_base + 0x3000);
                assert_eq!(mid.driver_protection, 0x9abc);
                let right = table
                    .va
                    .mappings
                    .get(&(va_base + 0x3000))
                    .expect("right 64K split");
                assert_eq!(right.end, va_base + 0x1_0000);
                assert_eq!(right.driver_protection, 0x5678);
                assert_eq!(
                    right.target,
                    va::MappingTarget::Allocation {
                        device: h_device,
                        token: h_alloc,
                        alloc_offset: 0x3000,
                    }
                );
            }

            let mut free_pkt = [0u8; 24];
            write(free_pkt.as_mut_ptr(), 0, h_adapter);
            write(free_pkt.as_mut_ptr(), 8, va_base);
            write(free_pkt.as_mut_ptr(), 16, 0x1_0000u64);
            assert_eq!(
                NtGdiDdDDIFreeGpuVirtualAddress(free_pkt.as_ptr()),
                STATUS_SUCCESS
            );
            assert_eq!(
                NtGdiDdDDIDestroyPagingQueue((&h_pq as *const u32).cast()),
                STATUS_SUCCESS
            );
            assert_eq!(
                NtGdiDdDDIDestroyDevice((&h_device as *const u32).cast()),
                STATUS_SUCCESS
            );
            assert_ne!(memory::VirtualFree(ro_mem.cast(), 0, memory::MEM_RELEASE), 0);

            // 3. QUERYSTATISTICS_EXTENSIONS disabled <-> extended query class returns UNSUPPORTED.
            let mut stats_pkt = [0u8; 0x328];
            let luid = dxgi::adapter_luid();
            write(stats_pkt.as_mut_ptr(), 0, 9u32); // D3DKMT_QUERYSTATISTICS_ADAPTER2 (extension)
            write(stats_pkt.as_mut_ptr(), 4, luid);
            assert_eq!(
                NtGdiDdDDIQueryStatistics(stats_pkt.as_mut_ptr()),
                UNSUPPORTED
            );

            // 4. Closing the adapter invalidates subsequent feature queries on that handle.
            close_adapter(h_adapter);
            assert_eq!(
                query(h_adapter, DXGK_FEATURE_HWSCH),
                (INVALID, 0xbeef, 0xcafe)
            );
            assert_eq!(
                query(h_adapter, DXGK_FEATURE_READONLY_EXISTINGSYSMEM),
                (INVALID, 0xbeef, 0xcafe)
            );
            assert_eq!(query(h_adapter, 0x1000_00ff), (INVALID, 0xbeef, 0xcafe));
        }
    }
}
