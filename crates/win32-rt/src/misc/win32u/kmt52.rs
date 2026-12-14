//! Guest-local WDDM GPU/CPU clock calibration syscall for `win32u.dll`.
//!
//! # Exports (1)
//! - `NtGdiDdDDIQueryClockCalibration` (`D3DKMT_QUERYCLOCKCALIBRATION`, 40 B;
//!   `DXGK_GPUCLOCKDATA`, `packed(1)`, 28 B)
//!
//! # Primary references
//! - Microsoft WDK `shared/d3dkmdt.h` (under `#include <pshpack1.h>`, WDDM 1.3–2.4+:
//!   `DXGK_GPUCLOCKDATA_FLAGS`, `DXGK_GPUCLOCKDATA`, `D3DKMT_QUERYCLOCKCALIBRATION`)
//!   and `km/d3dkmthk.h` (`D3DKMTQueryClockCalibration`), corroborated by Microsoft
//!   Learn WDK DDI documentation and Microsoft `windows` / `windows-sys` WDK metadata
//!   (`Wdk::Graphics::Direct3D::{DXGK_GPUCLOCKDATA, DXGK_GPUCLOCKDATA_FLAGS,
//!   D3DKMT_QUERYCLOCKCALIBRATION}`).
//! - Wine 12 `dlls/win32u/win32u.spec` (LGPL-2.1-or-later) for syscall export name.
//! - Metal samples both counters together, and the CPU sample is converted to guest QPC.
//!
//! # Documented limits
//! - Validates `hAdapter` against the live guest adapter table (`super::adapter`),
//!   and restricts `NodeOrdinal == 0` and `PhysicalAdapterIndex == 0` to match the
//!   single logical node and single physical adapter exposed by the guest runtime
//!   (`kmt.rs`, `adapter.rs`).
//! - Returns `STATUS_NOT_SUPPORTED` when hardware samples are unavailable or QPC is frozen.
//! - Reports `ClockData.Flags = 0` (primary GPU engine clock; not a separate
//!   context management processor clock). Performs zero host mutations.
//! - Intentionally skipped (unproven/undocumented ABI without public WDK/PHNT
//!   declarations or local verified `win32u.dll` reference, or blocked on DWM
//!   privilege / unimplemented producers / synthetic clocks / inert state):
//!   - Present queue / DWM / scanout: `NtGdiDdDDIGetPresentQueueEvent`,
//!     `NtGdiDdDDIGetPresentHistory`, `NtGdiDdDDIGetDWMVerticalBlankEvent`,
//!     `NtGdiDdDDISetSyncRefreshCountWaitTarget`, `NtGdiDdDDIGetScanLine`,
//!     `NtGdiDdDDIPresentRedirected`, `NtGdiDdDDIPresentMultiPlaneOverlay{,2,3}`.
//!   - Scheduling / budget / yield / power / hybrid:
//!     `NtGdiDdDDI{Get,Set}ProcessSchedulingPriorityBand`,
//!     `NtGdiDdDDI{Get,Set}MemoryBudgetTarget`,
//!     `NtGdiDdDDI{Get,Set}YieldPercentage`,
//!     `NtGdiDdDDISetProcessDeviceRemovalSupport`,
//!     `NtGdiDdDDI{Cache,GetCached}HybridQueryValue`,
//!     `NtGdiDdDDISetStablePowerState`.
//!   - Shared-resource identity / swapchain / bundles:
//!     `NtGdiDdDDIGetSharedResourceAdapterLuidFlipManager`,
//!     `NtGdiDdDDIOpenBundleObjectNtHandleFromName`,
//!     `NtGdiDdDDIGetSwapChainSurfacePhysicalAddress`,
//!     `NtGdiDdDDISetDodIndirectSwapchain`.

use super::adapter;
use super::kmt::{packet, read, status, write, Result, INVALID, UNSUPPORTED};
use crate::types::NTSTATUS;

// Microsoft WDK shared/d3dkmdt.h (under #include <pshpack1.h>, WDDM 2.4+):
//   D3DKMT_QUERYCLOCKCALIBRATION (40 bytes):
//     0..4   hAdapter: D3DKMT_HANDLE (u32)
//     4..8   NodeOrdinal: UINT32 (u32)
//     8..12  PhysicalAdapterIndex: UINT32 (u32)
//     12..40 ClockData: DXGK_GPUCLOCKDATA (28 bytes, packed(1)):
//       12..20 GpuFrequency: ULONGLONG (u64)
//       20..28 GpuClockCounter: ULONGLONG (u64)
//       28..36 CpuClockCounter: ULONGLONG (u64)
//       36..40 Flags: DXGK_GPUCLOCKDATA_FLAGS (u32)
const QUERY_CLOCK_CALIBRATION_SIZE: usize = 40;
const CLOCK_DATA_OFFSET: usize = 12;

#[cfg(any(target_os = "macos", target_os = "ios"))]
fn mach_now_100ns() -> u64 {
    unsafe extern "C" {
        fn mach_absolute_time() -> u64;
    }
    crate::kernel32::time::mach_abs_to_100ns(unsafe { mach_absolute_time() })
}

/// Measure the live offset `guest_qpc - mach_100ns` in 100 ns units.
///
/// `interrupt_time_100ns()` can run on raw `CNTVCT_EL0` with a one-time offset
/// calibrated against `mach_absolute_time()` at process start; init latency or
/// system sleep can leave a persistent non-zero bias between the two domains.
/// Bracketing `mach_absolute_time()` (which issues an `ISB`) with two guest QPC
/// reads bounds the bias error to `<= (q1 - q0) / 2`.
#[cfg(any(target_os = "macos", target_os = "ios"))]
fn qpc_minus_mach_100ns() -> Option<i128> {
    use crate::kernel32::time::interrupt_time_100ns;
    let mut best_span = u64::MAX;
    let mut best_delta = 0i128;
    for _ in 0..8 {
        let q0 = interrupt_time_100ns();
        let m = mach_now_100ns();
        let q1 = interrupt_time_100ns();
        if crate::shadow::frozen_100ns().is_some() {
            return None;
        }
        let Some(span) = q1.checked_sub(q0) else {
            continue;
        };
        if span < best_span {
            best_span = span;
            let q_mid = q0.saturating_add(span / 2);
            best_delta = q_mid as i128 - m as i128;
            if span <= 1 {
                break;
            }
        }
    }
    (best_span != u64::MAX).then_some(best_delta)
}

#[cfg(any(target_os = "macos", target_os = "ios"))]
fn decode_clock_pair(
    freq: u64,
    gpu: u64,
    cpu: u64,
    mach_before: u64,
    mach_after: u64,
) -> Option<(u64, u64)> {
    use crate::kernel32::time::mach_abs_to_100ns;
    if freq == 0 || gpu == 0 || cpu == 0 || mach_after < mach_before {
        return None;
    }
    let in_mach = |m| (mach_before.saturating_sub(2)..=mach_after.saturating_add(2)).contains(&m);
    // On unified Apple GPUs `sampleTimestamps:gpuTimestamp:` returns nanosecond
    // timestamps on the host `mach_absolute_time` clock, even when the counter
    // heap runs at `freq` (e.g. 24 MHz). Validate against the Mach bracket
    // before converting GPU nanoseconds to `freq`-Hz ticks.
    let cpu_ns_100 = cpu / 100;
    if in_mach(cpu_ns_100) {
        if cpu == gpu || in_mach(gpu / 100) {
            let ticks = u64::try_from(gpu as u128 * freq as u128 / 1_000_000_000).ok()?;
            return (ticks != 0).then_some((ticks, cpu_ns_100));
        }
        if freq == 1_000_000_000 {
            return Some((gpu, cpu_ns_100));
        }
        let gpu_as_100ns = u64::try_from(gpu as u128 * 10_000_000 / freq as u128).ok()?;
        if in_mach(gpu_as_100ns) {
            return Some((gpu, cpu_ns_100));
        }
        return None;
    }
    let cpu_mach_100ns = mach_abs_to_100ns(cpu);
    in_mach(cpu_mach_100ns).then_some((gpu, cpu_mach_100ns))
}

#[cfg(any(target_os = "macos", target_os = "ios"))]
fn sample_hardware_clock_calibration() -> Option<(u64, u64, u64)> {
    if crate::shadow::frozen_100ns().is_some() {
        return None;
    }
    let mach_before = mach_now_100ns();
    let (freq, gpu, cpu) = d3d12_metal::metal::query::hardware_clock_pair()?;
    let mach_after = mach_now_100ns();
    let (gpu_ticks, cpu_mach_100ns) = decode_clock_pair(freq, gpu, cpu, mach_before, mach_after)?;
    let delta = qpc_minus_mach_100ns()?;
    let cpu_qpc = u64::try_from(cpu_mach_100ns as i128 + delta).ok()?;
    (gpu_ticks != 0 && cpu_qpc != 0).then_some((freq, gpu_ticks, cpu_qpc))
}

#[cfg(not(any(target_os = "macos", target_os = "ios")))]
fn sample_hardware_clock_calibration() -> Option<(u64, u64, u64)> {
    None
}

unsafe fn query_clock_calibration(p: *mut u8) -> Result {
    packet(p, QUERY_CLOCK_CALIBRATION_SIZE, true)?;
    let [h_adapter, node_ordinal, physical_adapter_index] = read::<[u32; 3]>(p, 0);
    adapter::current_luid(h_adapter)?;
    if node_ordinal != 0 || physical_adapter_index != 0 {
        return Err(INVALID);
    }
    let (gpu_freq, gpu_ticks, cpu_qpc) = sample_hardware_clock_calibration().ok_or(UNSUPPORTED)?;
    write(p, CLOCK_DATA_OFFSET, gpu_freq);
    write(p, CLOCK_DATA_OFFSET + 8, gpu_ticks);
    write(p, CLOCK_DATA_OFFSET + 16, cpu_qpc);
    write(p, CLOCK_DATA_OFFSET + 24, 0u32);
    Ok(())
}

pub unsafe extern "win64" fn NtGdiDdDDIQueryClockCalibration(p: *mut u8) -> NTSTATUS {
    status(query_clock_calibration(p))
}

#[cfg(test)]
mod tests {
    use super::super::STATUS_SUCCESS;
    use super::*;
    use crate::dxgi::adapter as dxgi;
    use crate::kernel32::{memory, time};
    use crate::teb;
    use std::ptr::null_mut;

    const MEM_COMMIT: u32 = 0x1000;
    const MEM_RESERVE: u32 = 0x2000;
    const MEM_RELEASE: u32 = 0x8000;
    const PAGE_READONLY: u32 = 0x02;
    const PAGE_READWRITE: u32 = 0x04;

    unsafe fn open_adapter() -> Option<u32> {
        if dxgi::adapter_luid() == 0 {
            return None;
        }
        let mut info = [0u32; 5];
        let mut enum2 = [0u8; 16];
        write(enum2.as_mut_ptr(), 0, 1u32);
        write(enum2.as_mut_ptr(), 8, info.as_mut_ptr().cast::<u8>());
        assert_eq!(
            adapter::NtGdiDdDDIEnumAdapters2(enum2.as_mut_ptr()),
            STATUS_SUCCESS
        );
        assert_ne!(info[0], 0);
        Some(info[0])
    }

    unsafe fn close_adapter(handle: u32) {
        assert_eq!(
            adapter::NtGdiDdDDICloseAdapter((&handle as *const u32).cast()),
            STATUS_SUCCESS
        );
    }

    #[test]
    fn query_clock_calibration_validates_inputs_and_reports_correlated_hardware_clocks() {
        unsafe {
            teb::set_last_error(0x5252);
            assert_eq!(NtGdiDdDDIQueryClockCalibration(null_mut()), INVALID);
            assert_eq!(
                NtGdiDdDDIQueryClockCalibration(0x1000usize as *mut u8),
                INVALID
            );

            // Odd-aligned 40-byte packet surrounded by sentinel guard bytes.
            let mut raw = [0xa5u8; QUERY_CLOCK_CALIBRATION_SIZE + 2];
            let p = raw.as_mut_ptr().add(1);
            std::ptr::write_bytes(p.add(CLOCK_DATA_OFFSET), 0x5a, 28);

            // Unknown and zero adapter handles fail without modifying ClockData.
            write(p, 0, [0xdead_beefu32, 0, 0]);
            assert_eq!(NtGdiDdDDIQueryClockCalibration(p), INVALID);
            assert_eq!(read::<u64>(p, CLOCK_DATA_OFFSET), 0x5a5a_5a5a_5a5a_5a5a);
            assert_eq!(read::<u32>(p, CLOCK_DATA_OFFSET + 24), 0x5a5a_5a5a);

            write(p, 0, [0u32, 0, 0]);
            assert_eq!(NtGdiDdDDIQueryClockCalibration(p), INVALID);
            assert_eq!(read::<u64>(p, CLOCK_DATA_OFFSET), 0x5a5a_5a5a_5a5a_5a5a);

            if let Some(h_adapter) = open_adapter() {
                // Out-of-range NodeOrdinal and PhysicalAdapterIndex fail cleanly.
                write(p, 0, [h_adapter, 1u32, 0u32]);
                assert_eq!(NtGdiDdDDIQueryClockCalibration(p), INVALID);
                assert_eq!(read::<u64>(p, CLOCK_DATA_OFFSET), 0x5a5a_5a5a_5a5a_5a5a);

                write(p, 0, [h_adapter, 0u32, 1u32]);
                assert_eq!(NtGdiDdDDIQueryClockCalibration(p), INVALID);
                assert_eq!(read::<u64>(p, CLOCK_DATA_OFFSET), 0x5a5a_5a5a_5a5a_5a5a);

                // Positive calibration query on node 0 / physical adapter 0.
                write(p, 0, [h_adapter, 0u32, 0u32]);
                let qpc_before = time::interrupt_time_100ns();
                let st1 = NtGdiDdDDIQueryClockCalibration(p);
                let qpc_after = time::interrupt_time_100ns();
                assert!(qpc_after >= qpc_before);
                if st1 == STATUS_SUCCESS {
                    assert_eq!(read::<[u32; 3]>(p, 0), [h_adapter, 0, 0]);
                    let freq1 = read::<u64>(p, CLOCK_DATA_OFFSET);
                    let gpu1 = read::<u64>(p, CLOCK_DATA_OFFSET + 8);
                    let cpu1 = read::<u64>(p, CLOCK_DATA_OFFSET + 16);
                    let flags1 = read::<u32>(p, CLOCK_DATA_OFFSET + 24);
                    assert!(freq1 > 0);
                    assert!(gpu1 > 0);
                    assert!(cpu1 > 0);
                    assert_eq!(flags1, 0);
                    #[cfg(any(target_os = "macos", target_os = "ios"))]
                    assert_eq!(freq1, d3d12_metal::metal::query::timestamp_frequency());
                    // CpuClockCounter aligns with the guest QPC (10 MHz) timebase.
                    assert!((qpc_before.saturating_sub(2)..=qpc_after + 2).contains(&cpu1));

                    // Second query must be monotonic with identical frequency.
                    let qpc_before2 = time::interrupt_time_100ns();
                    assert_eq!(NtGdiDdDDIQueryClockCalibration(p), STATUS_SUCCESS);
                    let qpc_after2 = time::interrupt_time_100ns();
                    assert!(qpc_after2 >= qpc_before2);
                    let freq2 = read::<u64>(p, CLOCK_DATA_OFFSET);
                    let gpu2 = read::<u64>(p, CLOCK_DATA_OFFSET + 8);
                    let cpu2 = read::<u64>(p, CLOCK_DATA_OFFSET + 16);
                    let flags2 = read::<u32>(p, CLOCK_DATA_OFFSET + 24);
                    assert_eq!(freq2, freq1);
                    assert!(gpu2 >= gpu1);
                    assert!(cpu2 >= cpu1);
                    assert!((qpc_before2.saturating_sub(2)..=qpc_after2 + 2).contains(&cpu2));
                    let gpu_ns = (gpu2 - gpu1) as u128 * 1_000_000_000 / freq1 as u128;
                    let cpu_ns = (cpu2 - cpu1) as u128 * 100;
                    assert!(gpu_ns.abs_diff(cpu_ns) < 5_000_000);
                    assert_eq!(flags2, 0);
                } else {
                    assert_eq!(st1, UNSUPPORTED);
                    assert_eq!(read::<u64>(p, CLOCK_DATA_OFFSET), 0x5a5a_5a5a_5a5a_5a5a);
                    assert_eq!(read::<u32>(p, CLOCK_DATA_OFFSET + 24), 0x5a5a_5a5a);
                }

                // Closed adapter handle is rejected without clobbering ClockData.
                close_adapter(h_adapter);
                std::ptr::write_bytes(p.add(CLOCK_DATA_OFFSET), 0x3c, 28);
                write(p, 0, [h_adapter, 0u32, 0u32]);
                assert_eq!(NtGdiDdDDIQueryClockCalibration(p), INVALID);
                assert_eq!(read::<u64>(p, CLOCK_DATA_OFFSET), 0x3c3c_3c3c_3c3c_3c3c);
            }

            assert_eq!((raw[0], raw[QUERY_CLOCK_CALIBRATION_SIZE + 1]), (0xa5, 0xa5));
            assert_eq!(teb::last_error(), 0x5252);
        }
    }

    #[test]
    fn query_clock_calibration_rejects_readonly_and_straddling_packets() {
        unsafe {
            let base = memory::VirtualAlloc(
                null_mut(),
                8192,
                MEM_COMMIT | MEM_RESERVE,
                PAGE_READWRITE,
            );
            assert!(!base.is_null());
            let page0 = base.cast::<u8>();
            let page1 = page0.add(4096);

            let h_adapter = open_adapter();
            if let Some(h) = h_adapter {
                // Prepare valid header both at page1 and straddling page0 -> page1.
                write(page1, 0, [h, 0u32, 0u32]);
                write(page0.add(4096 - 16), 0, [h, 0u32, 0u32]);
            }

            let mut old_prot = 0u32;
            assert_ne!(
                memory::VirtualProtect(page1.cast(), 4096, PAGE_READONLY, &mut old_prot),
                0
            );

            teb::set_last_error(0x5253);
            assert_eq!(NtGdiDdDDIQueryClockCalibration(page1), INVALID);
            assert_eq!(
                NtGdiDdDDIQueryClockCalibration(page0.add(4096 - 16)),
                INVALID
            );
            assert_eq!(teb::last_error(), 0x5253);

            assert_ne!(
                memory::VirtualProtect(page1.cast(), 4096, PAGE_READWRITE, &mut old_prot),
                0
            );
            if let Some(h) = h_adapter {
                close_adapter(h);
            }
            assert_ne!(memory::VirtualFree(base, 0, MEM_RELEASE), 0);
        }
    }

    #[cfg(any(target_os = "macos", target_os = "ios"))]
    #[test]
    fn decode_clock_pair_validates_mach_bracket_and_units() {
        let freq = 24_000_000u64;
        let ns = 2_384_872_740_200_041u64;
        let mach = ns / 100;
        let expected_ticks = (ns as u128 * freq as u128 / 1_000_000_000) as u64;
        assert_eq!(
            decode_clock_pair(freq, ns, ns, mach - 1, mach + 1),
            Some((expected_ticks, mach))
        );
        assert_eq!(
            decode_clock_pair(freq, ns + 42, ns, mach - 1, mach + 1),
            Some((((ns + 42) as u128 * freq as u128 / 1_000_000_000) as u64, mach))
        );
        assert_eq!(
            decode_clock_pair(freq, expected_ticks, ns, mach - 1, mach + 1),
            Some((expected_ticks, mach))
        );
        assert_eq!(
            decode_clock_pair(1_000_000_000, 0x9999_0000, ns, mach - 1, mach + 1),
            Some((0x9999_0000, mach))
        );
        let raw_cpu = 1_000_000_000u64;
        let raw_mach = time::mach_abs_to_100ns(raw_cpu);
        if raw_mach != raw_cpu / 100 {
            assert_eq!(
                decode_clock_pair(freq, 0x1234_5678, raw_cpu, raw_mach, raw_mach),
                Some((0x1234_5678, raw_mach))
            );
        }
        // Out-of-bracket, zero, or inverted intervals fail closed.
        assert_eq!(decode_clock_pair(freq, ns, ns, mach + 10, mach + 20), None);
        assert_eq!(decode_clock_pair(0, ns, ns, mach, mach), None);
        assert_eq!(decode_clock_pair(freq, 0, ns, mach, mach), None);
        assert_eq!(decode_clock_pair(freq, ns, 0, mach, mach), None);
        assert_eq!(decode_clock_pair(freq, ns, ns, mach + 1, mach), None);
    }
}
