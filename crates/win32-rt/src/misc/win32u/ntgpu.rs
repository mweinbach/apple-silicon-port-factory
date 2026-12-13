//! Verified guest-local WDDM adapter-enumeration and exclusive-ownership
//! syscalls for `win32u.dll`.
//!
//! # Primary references
//! - Microsoft WDK `shared/d3dkmthk.h` and Microsoft Learn documentation for
//!   `D3DKMTEnumAdapters3` (`D3DKMT_ENUMADAPTERS3`, `D3DKMT_ENUMADAPTERS_FILTER`)
//!   and `D3DKMTCheckExclusiveOwnership`.
//! - Local guest adapter and VidPN ownership state in `super::adapter` and
//!   `crate::dxgi::adapter`.
//!
//! # Documented limits
//! - `NtDxgkEnumAdapters3` enumerates only the runtime's single guest DXGI
//!   render+display adapter via `super::adapter::NtGdiDdDDIEnumAdapters2`.
//!   There are no separate compute-only, display-only, or GPU-P virtual
//!   adapters, and no host kernel driver access.
//! - `NtGdiDdDDICheckExclusiveOwnership` observes guest-local VidPN and DXGI
//!   exclusive output ownership only, with no cross-process display ownership.

use super::{adapter, STATUS_SUCCESS};
use crate::dxgi::adapter as dxgi;
use crate::types::NTSTATUS;
use crate::user32::guest;

const INVALID_PARAMETER: NTSTATUS = 0xc000_000du32 as i32;

// sizeof(D3DKMT_ADAPTERINFO) and sizeof(D3DKMT_ENUMADAPTERS3) on x64.
const INFO_SIZE: usize = 20;
const ENUM3_SIZE: usize = 24;

// D3DKMT_ENUMADAPTERS_FILTER defined bits in WDK d3dkmthk.h:
// bit 0: IncludeComputeOnly, bit 1: IncludeDisplayOnly,
// bit 2: IncludeVirtualGpuOnly (WDDM 3.2).
const KNOWN_FILTER_BITS: u64 = 0x7;

#[repr(C)]
struct EnumAdapters2 {
    num_adapters: u32,
    _pad: u32,
    adapters: *mut u8,
}
const _: () = assert!(std::mem::size_of::<EnumAdapters2>() == 16);

pub unsafe extern "win64" fn NtDxgkEnumAdapters3(desc: *mut u8) -> NTSTATUS {
    if !guest::valid(desc as usize, ENUM3_SIZE, false)
        || !guest::valid((desc as usize).wrapping_add(8), 4, true)
    {
        return INVALID_PARAMETER;
    }
    let filter = desc.cast::<u64>().read_unaligned();
    if filter & !KNOWN_FILTER_BITS != 0 {
        return INVALID_PARAMETER;
    }
    let capacity = desc.add(8).cast::<u32>().read_unaligned();
    let out = desc.add(16).cast::<*mut u8>().read_unaligned();
    if !out.is_null()
        && (desc as usize) < (out as usize).saturating_add(INFO_SIZE)
        && (out as usize) < (desc as usize).saturating_add(ENUM3_SIZE)
    {
        return INVALID_PARAMETER;
    }
    // The single guest DXGI adapter is a render+display adapter, so it is
    // eligible under all valid additive filter combinations. Delegate handle
    // allocation and capacity checks to adapter::NtGdiDdDDIEnumAdapters2 so
    // returned handles belong to the shared KMT adapter table.
    let mut v2 = EnumAdapters2 {
        num_adapters: capacity,
        _pad: 0,
        adapters: out,
    };
    let status = adapter::NtGdiDdDDIEnumAdapters2((&mut v2 as *mut EnumAdapters2).cast());
    if status == STATUS_SUCCESS {
        desc.add(8).cast::<u32>().write_unaligned(v2.num_adapters);
    }
    status
}

pub unsafe extern "win64" fn NtGdiDdDDICheckExclusiveOwnership() -> u8 {
    let owned = crate::macos::display::monitors()
        .iter()
        .any(|monitor| dxgi::monitor_exclusively_owned(monitor.id));
    u8::from(owned)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::misc::win32u::kmt;
    use crate::teb;
    use std::ptr::{null, null_mut};

    const BUFFER_TOO_SMALL: NTSTATUS = 0xc000_0023u32 as i32;

    #[test]
    fn enum_adapters3_validates_descriptor_filter_and_unaligned_output() {
        unsafe {
            teb::set_last_error(0x4242);
            assert_eq!(NtDxgkEnumAdapters3(null_mut()), INVALID_PARAMETER);

            // Unaligned 24-byte D3DKMT_ENUMADAPTERS3 with guard bytes.
            let mut raw = [0xabu8; 26];
            let p = raw.as_mut_ptr().add(1);
            // Reserved filter bit fails without modifying NumAdapters.
            p.cast::<u64>().write_unaligned(1u64 << 3);
            p.add(8).cast::<u32>().write_unaligned(0x1122_3344);
            p.add(16).cast::<*mut u8>().write_unaligned(null_mut());
            assert_eq!(NtDxgkEnumAdapters3(p), INVALID_PARAMETER);
            assert_eq!(p.add(8).cast::<u32>().read_unaligned(), 0x1122_3344);

            p.cast::<u64>().write_unaligned(1u64 << 63);
            assert_eq!(NtDxgkEnumAdapters3(p), INVALID_PARAMETER);
            assert_eq!(p.add(8).cast::<u32>().read_unaligned(), 0x1122_3344);

            // Count query (pAdapters == NULL) returns MAX_ADAPTERS2 (34) and
            // leaves guard and padding bytes untouched.
            p.cast::<u64>().write_unaligned(0);
            assert_eq!(NtDxgkEnumAdapters3(p), STATUS_SUCCESS);
            assert_eq!(p.add(8).cast::<u32>().read_unaligned(), 34);
            assert_eq!(p.add(12).cast::<u32>().read_unaligned(), 0xabab_abab);
            assert_eq!((raw[0], raw[25]), (0xab, 0xab));

            // Output buffer overlapping the 24-byte descriptor is rejected.
            p.add(8).cast::<u32>().write_unaligned(1);
            p.add(16).cast::<*mut u8>().write_unaligned(p.add(20));
            assert_eq!(NtDxgkEnumAdapters3(p), INVALID_PARAMETER);

            let luid = dxgi::adapter_luid();
            let mut info_raw = [0xcdu8; 22];
            let info = info_raw.as_mut_ptr().add(1);
            p.add(8).cast::<u32>().write_unaligned(0);
            p.add(16).cast::<*mut u8>().write_unaligned(info);
            if luid == 0 {
                assert_eq!(NtDxgkEnumAdapters3(p), STATUS_SUCCESS);
                assert_eq!(p.add(8).cast::<u32>().read_unaligned(), 0);
            } else {
                assert_eq!(NtDxgkEnumAdapters3(p), BUFFER_TOO_SMALL);
                assert_eq!(p.add(8).cast::<u32>().read_unaligned(), 0);
                assert_eq!(info_raw, [0xcd; 22]);

                for filter in [0u64, 1, 2, 4, 7] {
                    info_raw.fill(0xcd);
                    p.cast::<u64>().write_unaligned(filter);
                    p.add(8).cast::<u32>().write_unaligned(1);
                    p.add(16).cast::<*mut u8>().write_unaligned(info);
                    assert_eq!(NtDxgkEnumAdapters3(p), STATUS_SUCCESS);
                    assert_eq!(p.add(8).cast::<u32>().read_unaligned(), 1);
                    let fields = info.cast::<[u32; 5]>().read_unaligned();
                    let handle = fields[0];
                    let got_luid = u64::from(fields[1]) | (u64::from(fields[2]) << 32);
                    assert_ne!(handle, 0);
                    assert_eq!(got_luid, luid);
                    assert_eq!(fields[3], crate::macos::display::monitors().len() as u32);
                    assert_eq!(fields[4], 0);
                    assert_eq!((info_raw[0], info_raw[21]), (0xcd, 0xcd));
                    assert_eq!(
                        adapter::NtGdiDdDDICloseAdapter((&handle as *const u32).cast()),
                        STATUS_SUCCESS
                    );
                    assert_eq!(
                        adapter::NtGdiDdDDICloseAdapter((&handle as *const u32).cast()),
                        INVALID_PARAMETER
                    );
                }
            }
            assert_eq!((raw[0], raw[25]), (0xab, 0xab));
            assert_eq!(teb::last_error(), 0x4242);
        }
    }

    #[test]
    fn check_exclusive_ownership_tracks_vidpn_owner_lifecycle() {
        unsafe {
            teb::set_last_error(0x5151);
            assert_eq!(NtGdiDdDDICheckExclusiveOwnership(), 0);

            if dxgi::adapter_luid() == 0 || crate::macos::display::monitors().is_empty() {
                assert_eq!(teb::last_error(), 0x5151);
                return;
            }

            let mut info = [0u32; 5];
            let mut enum3 = [0u8; 24];
            enum3.as_mut_ptr().add(8).cast::<u32>().write_unaligned(1);
            enum3
                .as_mut_ptr()
                .add(16)
                .cast::<*mut u8>()
                .write_unaligned(info.as_mut_ptr().cast());
            assert_eq!(NtDxgkEnumAdapters3(enum3.as_mut_ptr()), STATUS_SUCCESS);
            let adapter_handle = info[0];

            let mut create = [0u8; 64];
            create
                .as_mut_ptr()
                .cast::<u32>()
                .write_unaligned(adapter_handle);
            assert_eq!(kmt::NtGdiDdDDICreateDevice(create.as_mut_ptr()), STATUS_SUCCESS);
            let device = create.as_ptr().add(12).cast::<u32>().read_unaligned();
            assert_ne!(device, 0);

            // Emulated ownership (4) does not count as exclusive ownership.
            let mut mode: u32 = 4;
            let source: u32 = 0;
            let mut owner = [0u8; 32];
            owner.as_mut_ptr().cast::<u32>().write_unaligned(device);
            owner
                .as_mut_ptr()
                .add(8)
                .cast::<*const u32>()
                .write_unaligned(&mode);
            owner
                .as_mut_ptr()
                .add(16)
                .cast::<*const u32>()
                .write_unaligned(&source);
            owner.as_mut_ptr().add(24).cast::<u32>().write_unaligned(1);
            assert_eq!(
                kmt::NtGdiDdDDISetVidPnSourceOwner(owner.as_ptr()),
                STATUS_SUCCESS
            );
            assert_eq!(NtGdiDdDDICheckExclusiveOwnership(), 0);

            // Release emulated owner, then acquire exclusive ownership (2).
            mode = 0;
            owner.as_mut_ptr().add(8).cast::<*const u32>().write_unaligned(&mode);
            assert_eq!(
                kmt::NtGdiDdDDISetVidPnSourceOwner(owner.as_ptr()),
                STATUS_SUCCESS
            );
            mode = 2;
            owner.as_mut_ptr().add(8).cast::<*const u32>().write_unaligned(&mode);
            assert_eq!(
                kmt::NtGdiDdDDISetVidPnSourceOwner(owner.as_ptr()),
                STATUS_SUCCESS
            );
            assert_eq!(NtGdiDdDDICheckExclusiveOwnership(), 1);

            // Destroying the owning device clears exclusive ownership.
            assert_eq!(
                kmt::NtGdiDdDDIDestroyDevice((&device as *const u32).cast()),
                STATUS_SUCCESS
            );
            assert_eq!(NtGdiDdDDICheckExclusiveOwnership(), 0);

            // Releasing an empty list after close keeps ownership clear.
            owner.as_mut_ptr().add(8).cast::<*const u32>().write_unaligned(null());
            owner.as_mut_ptr().add(16).cast::<*const u32>().write_unaligned(null());
            owner.as_mut_ptr().add(24).cast::<u32>().write_unaligned(0);
            assert_eq!(
                kmt::NtGdiDdDDISetVidPnSourceOwner(owner.as_ptr()),
                INVALID_PARAMETER
            );
            assert_eq!(
                adapter::NtGdiDdDDICloseAdapter((&adapter_handle as *const u32).cast()),
                STATUS_SUCCESS
            );
            assert_eq!(teb::last_error(), 0x5151);
        }
    }
}
