//! Guest-local WDDM display power, multiplane overlay capability/support,
//! post-composition capability, and GDI-name VidPN source query syscalls for
//! `win32u.dll`.
//!
//! # Exports (8)
//! - `NtGdiDdDDIGetScanLine` (`D3DKMT_GETSCANLINE`, 16 B, headless software output only)
//! - `NtGdiDdDDICheckMonitorPowerState` (`D3DKMT_CHECKMONITORPOWERSTATE`, 8 B)
//! - `NtGdiDdDDIGetMultiPlaneOverlayCaps` (`D3DKMT_GET_MULTIPLANE_OVERLAY_CAPS`, 32 B)
//! - `NtGdiDdDDIGetPostCompositionCaps` (`D3DKMT_GET_POST_COMPOSITION_CAPS`, 16 B)
//! - `NtGdiDdDDICheckMultiPlaneOverlaySupport` (`D3DKMT_CHECKMULTIPLANEOVERLAYSUPPORT`, 24 B)
//! - `NtGdiDdDDICheckMultiPlaneOverlaySupport2` (`D3DKMT_CHECKMULTIPLANEOVERLAYSUPPORT2`, 32 B)
//! - `NtGdiDdDDICheckMultiPlaneOverlaySupport3` (`D3DKMT_CHECKMULTIPLANEOVERLAYSUPPORT3`, 48 B)
//! - `NtGdiDdDDIQueryRemoteVidPnSourceFromGdiDisplayName`
//!   (`D3DKMT_QUERYREMOTEVIDPNSOURCEFROMGDIDISPLAYNAME`, 68 B)
//!
//! # Primary references
//! - Microsoft WDK `km/d3dkmthk.h` (WDDM 1.3–2.3) and Microsoft Learn WDK DDI
//!   documentation (`MicrosoftDocs/windows-driver-docs-ddi`).
//! - Wine 12 `dlls/win32u/win32u.spec` and `include/ntstatus.h` (LGPL-2.1-or-later)
//!   for syscall export names and `STATUS_GRAPHICS_*` / `STATUS_DEVICE_POWERED_OFF`
//!   constants.
//! - Guest adapter, device, and monitor state in `super::adapter`, `super::kmt`,
//!   `crate::macos::display`, `crate::user32::monitor`, and `crate::dxgi::adapter`.
//!
//! # Documented limits
//! - `NtGdiDdDDICheckMonitorPowerState` performs a read-only `CoreGraphics`
//!   `CGDisplayIsOnline`/`CGDisplayIsAsleep` query on macOS when the guest
//!   monitor carries a real `CGDirectDisplayID` (`id > 1`); synthetic/headless
//!   and iOS displays report powered-on (`STATUS_SUCCESS`). Zero host display
//!   mutations are performed.
//! - Multiplane overlay and post-composition queries match the runtime's
//!   single-plane guest display stack (`IDXGIOutput::SupportsOverlays() == FALSE`,
//!   `IDXGIOutput3::CheckOverlaySupport() == 0`,
//!   `IDXGIOutput6::CheckHardwareCompositionSupport() == 0`): `MaxPlanes = 1`,
//!   `MaxRGBPlanes = 1`, `MaxYUVPlanes = 0`, `OverlayCaps = 0`,
//!   `MaxStretchFactor = 1.0`, `MaxShrinkFactor = 1.0`, and
//!   `CheckMultiPlaneOverlaySupport[2|3]` report `Supported = FALSE`,
//!   `ReturnInfo = 0` after full handle/pointer/source validation.
//! - `NtGdiDdDDIQueryRemoteVidPnSourceFromGdiDisplayName` resolves active guest
//!   display names (`\\.\DISPLAY1` .. `\\.\DISPLAY<N>`) via
//!   `crate::user32::monitor::display_source` without a separate RDP/IDD stack.
//! - The following require DWM privileges or missing event producers:
//!   `NtGdiDdDDIGetPresentHistory`, `NtGdiDdDDIGetPresentQueueEvent`, and
//!   `NtGdiDdDDIGetDWMVerticalBlankEvent`.

use super::adapter;
use super::kmt::{packet, read, registry, status, write, Result, INVALID};
use crate::macos::display::monitors;
use crate::types::NTSTATUS;
use crate::user32::{guest, monitor};

const INVALID_SOURCE: NTSTATUS = 0xc01e_0304u32 as NTSTATUS;
const DEVICE_POWERED_OFF: NTSTATUS = 0x8000_000fu32 as NTSTATUS;

const MAX_MPO_PLANES: u32 = 16;
const MAX_DIRTY_RECTS: u32 = 65536;

// WDK x64 struct sizes verified against km/d3dkmthk.h.
const CHECK_POWER_SIZE: usize = 8;
const MPO_CAPS_SIZE: usize = 32;
const POST_COMP_CAPS_SIZE: usize = 16;
const REMOTE_VIDPN_SIZE: usize = 68;
const CHECK_MPO1_SIZE: usize = 24;
const CHECK_MPO2_SIZE: usize = 32;
const CHECK_MPO3_SIZE: usize = 48;
const MPO_PLANE1_SIZE: usize = 120;
const MPO_PLANE2_SIZE: usize = 128;
const MPO_PLANE3_SIZE: usize = 32;
const MPO_ATTRS3_MIN_SIZE: usize = 80;
const POST_COMP_WITH_SOURCE_SIZE: usize = 44;

// D3DKMT_MULTIPLANE_OVERLAY_POST_COMPOSITION_FLAGS: VerticalFlip(1) | HorizontalFlip(2).
const POST_COMP_KNOWN_FLAGS: u32 = 0x3;

#[cfg(target_os = "macos")]
fn display_is_powered_on(monitor_id: u32) -> bool {
    use std::ffi::c_void;
    use std::sync::OnceLock;

    if monitor_id <= 1 {
        return true;
    }

    #[derive(Clone, Copy)]
    struct CgDisplayPower {
        is_online: unsafe extern "C" fn(u32) -> u32,
        is_asleep: unsafe extern "C" fn(u32) -> u32,
    }

    static CG: OnceLock<Option<CgDisplayPower>> = OnceLock::new();
    let Some(cg) = CG
        .get_or_init(|| unsafe {
            let lib = libc::dlopen(
                c"/System/Library/Frameworks/CoreGraphics.framework/CoreGraphics".as_ptr(),
                libc::RTLD_LAZY | libc::RTLD_LOCAL,
            );
            if lib.is_null() {
                return None;
            }
            let p_online = libc::dlsym(lib, c"CGDisplayIsOnline".as_ptr());
            let p_asleep = libc::dlsym(lib, c"CGDisplayIsAsleep".as_ptr());
            if p_online.is_null() || p_asleep.is_null() {
                return None;
            }
            Some(CgDisplayPower {
                is_online: std::mem::transmute::<*mut c_void, unsafe extern "C" fn(u32) -> u32>(
                    p_online,
                ),
                is_asleep: std::mem::transmute::<*mut c_void, unsafe extern "C" fn(u32) -> u32>(
                    p_asleep,
                ),
            })
        })
        .as_ref()
    else {
        return true;
    };

    unsafe {
        if (cg.is_online)(monitor_id) == 0 {
            return true;
        }
        (cg.is_asleep)(monitor_id) == 0
    }
}

#[cfg(not(target_os = "macos"))]
fn display_is_powered_on(_monitor_id: u32) -> bool {
    true
}

fn monitor_power_status(powered_on: bool) -> Result {
    if powered_on {
        Ok(())
    } else {
        Err(DEVICE_POWERED_OFF)
    }
}

unsafe fn validate_dirty_rects(count: u32, ptr: *const u8) -> Result {
    if count > MAX_DIRTY_RECTS {
        return Err(INVALID);
    }
    if count != 0 {
        if ptr.is_null() {
            return Err(INVALID);
        }
        let bytes = (count as usize).checked_mul(16).ok_or(INVALID)?;
        packet(ptr, bytes, false)?;
    }
    Ok(())
}

unsafe fn check_monitor_power_state(p: *const u8) -> Result {
    packet(p, CHECK_POWER_SIZE, false)?;
    let [h_adapter, source] = read::<[u32; 2]>(p, 0);
    adapter::current_luid(h_adapter)?;
    let outputs = monitors();
    let m = outputs.get(source as usize).ok_or(INVALID_SOURCE)?;
    monitor_power_status(display_is_powered_on(m.id))
}

pub unsafe extern "win64" fn NtGdiDdDDICheckMonitorPowerState(p: *const u8) -> NTSTATUS {
    status(check_monitor_power_state(p))
}

// dxgkrnl!BLTQUEUE::UpdateDisplayModeInfoWorker (RVA 0x26766c) and
// GetScanLineEmulation (0x2669ec), x64 26100. Software BLT queues count
// from the start of top blanking. The last active line is inclusive.
fn software_scanline(height: u32, phase: u64, period: u64) -> (u8, u32) {
    let first = height / 25;
    let last = first + height;
    let lines = last + height / 200;
    let line = (u128::from(phase) * u128::from(lines) / u128::from(period)) as u32;
    (u8::from(line < first || line > last), line)
}

unsafe fn scan_line(p: *mut u8) -> Result {
    packet(p, 16, true)?;
    let [handle, source] = read::<[u32; 2]>(p, 0);
    adapter::current_luid(handle)?;
    let displays = monitors();
    let output = displays.get(source as usize).ok_or(INVALID)?;
    let Some((height, phase, period)) = monitor::headless_raster(output.id) else {
        return Err(super::kmt::unsupported("physical scanline query"));
    };
    let (blank, line) = software_scanline(height, phase, period);
    // InVerticalBlank is a BOOLEAN, not a Win32 BOOL.
    write(p, 8, blank);
    write(p, 12, line);
    Ok(())
}

pub unsafe extern "win64" fn NtGdiDdDDIGetScanLine(p: *mut u8) -> NTSTATUS {
    status(scan_line(p))
}

unsafe fn get_mpo_caps(p: *mut u8) -> Result {
    packet(p, MPO_CAPS_SIZE, true)?;
    let [h_adapter, source] = read::<[u32; 2]>(p, 0);
    adapter::current_luid(h_adapter)?;
    if source as usize >= monitors().len() {
        return Err(INVALID_SOURCE);
    }
    // Single primary desktop plane only; matches IDXGIOutput::SupportsOverlays() == FALSE
    // and IDXGIOutput6::CheckHardwareCompositionSupport() == 0.
    write(p, 8, [1u32, 1u32, 0u32, 0u32]);
    write(p, 24, [1.0f32, 1.0f32]);
    Ok(())
}

pub unsafe extern "win64" fn NtGdiDdDDIGetMultiPlaneOverlayCaps(p: *mut u8) -> NTSTATUS {
    status(get_mpo_caps(p))
}

unsafe fn get_post_composition_caps(p: *mut u8) -> Result {
    packet(p, POST_COMP_CAPS_SIZE, true)?;
    let [h_adapter, source] = read::<[u32; 2]>(p, 0);
    adapter::current_luid(h_adapter)?;
    if source as usize >= monitors().len() {
        return Err(INVALID_SOURCE);
    }
    write(p, 8, [1.0f32, 1.0f32]);
    Ok(())
}

pub unsafe extern "win64" fn NtGdiDdDDIGetPostCompositionCaps(p: *mut u8) -> NTSTATUS {
    status(get_post_composition_caps(p))
}

unsafe fn check_mpo_support_v1(p: *mut u8) -> Result {
    packet(p, CHECK_MPO1_SIZE, true)?;
    let [h_device, plane_count] = read::<[u32; 2]>(p, 0);
    let planes_ptr = read::<*const u8>(p, 8);
    if plane_count == 0 || plane_count > MAX_MPO_PLANES || planes_ptr.is_null() {
        return Err(INVALID);
    }
    {
        let table = registry();
        table.device(h_device)?;
    }
    let plane_bytes = (plane_count as usize)
        .checked_mul(MPO_PLANE1_SIZE)
        .ok_or(INVALID)?;
    packet(planes_ptr, plane_bytes, false)?;
    let num_sources = monitors().len();
    for i in 0..plane_count as usize {
        let plane = planes_ptr.add(i * MPO_PLANE1_SIZE);
        let source = read::<u32>(plane, 12);
        if source as usize >= num_sources {
            return Err(INVALID_SOURCE);
        }
        let dirty_count = read::<u32>(plane, 76);
        let dirty_ptr = read::<*const u8>(plane, 80);
        validate_dirty_rects(dirty_count, dirty_ptr)?;
    }
    write(p, 16, [0u32, 0u32]);
    Ok(())
}

pub unsafe extern "win64" fn NtGdiDdDDICheckMultiPlaneOverlaySupport(p: *mut u8) -> NTSTATUS {
    status(check_mpo_support_v1(p))
}

unsafe fn check_mpo_support_v2(p: *mut u8) -> Result {
    packet(p, CHECK_MPO2_SIZE, true)?;
    let [h_adapter, h_device, plane_count] = read::<[u32; 3]>(p, 0);
    let planes_ptr = read::<*const u8>(p, 16);
    if plane_count == 0 || plane_count > MAX_MPO_PLANES || planes_ptr.is_null() {
        return Err(INVALID);
    }
    let adapter_luid = adapter::current_luid(h_adapter)?;
    {
        let table = registry();
        if table.device(h_device)?.luid != adapter_luid {
            return Err(INVALID);
        }
    }
    let plane_bytes = (plane_count as usize)
        .checked_mul(MPO_PLANE2_SIZE)
        .ok_or(INVALID)?;
    packet(planes_ptr, plane_bytes, false)?;
    let num_sources = monitors().len();
    for i in 0..plane_count as usize {
        let plane = planes_ptr.add(i * MPO_PLANE2_SIZE);
        let source = read::<u32>(plane, 16);
        if source as usize >= num_sources {
            return Err(INVALID_SOURCE);
        }
        let dirty_count = read::<u32>(plane, 84);
        let dirty_ptr = read::<*const u8>(plane, 88);
        validate_dirty_rects(dirty_count, dirty_ptr)?;
    }
    write(p, 24, [0u32, 0u32]);
    Ok(())
}

pub unsafe extern "win64" fn NtGdiDdDDICheckMultiPlaneOverlaySupport2(p: *mut u8) -> NTSTATUS {
    status(check_mpo_support_v2(p))
}

unsafe fn check_mpo_support_v3(p: *mut u8) -> Result {
    packet(p, CHECK_MPO3_SIZE, true)?;
    let [h_adapter, h_device, plane_count] = read::<[u32; 3]>(p, 0);
    let pp_planes = read::<*const u8>(p, 16);
    let post_comp_count = read::<u32>(p, 24);
    let pp_post_comp = read::<*const u8>(p, 32);
    if plane_count == 0
        || plane_count > MAX_MPO_PLANES
        || pp_planes.is_null()
        || post_comp_count > MAX_MPO_PLANES
        || (post_comp_count != 0 && pp_post_comp.is_null())
    {
        return Err(INVALID);
    }
    let adapter_luid = adapter::current_luid(h_adapter)?;
    {
        let table = registry();
        if table.device(h_device)?.luid != adapter_luid {
            return Err(INVALID);
        }
    }
    let ptr_bytes = (plane_count as usize).checked_mul(8).ok_or(INVALID)?;
    packet(pp_planes, ptr_bytes, false)?;
    let num_sources = monitors().len();
    for i in 0..plane_count as usize {
        let plane_ptr = read::<*const u8>(pp_planes, i * 8);
        if plane_ptr.is_null() {
            return Err(INVALID);
        }
        packet(plane_ptr, MPO_PLANE3_SIZE, false)?;
        let source = read::<u32>(plane_ptr, 16);
        if source as usize >= num_sources {
            return Err(INVALID_SOURCE);
        }
        let attrs_ptr = read::<*const u8>(plane_ptr, 24);
        if attrs_ptr.is_null() {
            return Err(INVALID);
        }
        packet(attrs_ptr, MPO_ATTRS3_MIN_SIZE, false)?;
        let dirty_count = read::<u32>(attrs_ptr, 60);
        let dirty_ptr = read::<*const u8>(attrs_ptr, 64);
        validate_dirty_rects(dirty_count, dirty_ptr)?;
    }
    if post_comp_count != 0 {
        let pc_ptr_bytes = (post_comp_count as usize).checked_mul(8).ok_or(INVALID)?;
        packet(pp_post_comp, pc_ptr_bytes, false)?;
        for i in 0..post_comp_count as usize {
            let pc_ptr = read::<*const u8>(pp_post_comp, i * 8);
            if pc_ptr.is_null() {
                return Err(INVALID);
            }
            packet(pc_ptr, POST_COMP_WITH_SOURCE_SIZE, false)?;
            let source = read::<u32>(pc_ptr, 0);
            if source as usize >= num_sources {
                return Err(INVALID_SOURCE);
            }
            let flags = read::<u32>(pc_ptr, 4);
            if flags & !POST_COMP_KNOWN_FLAGS != 0 {
                return Err(INVALID);
            }
        }
    }
    write(p, 40, [0u32, 0u32]);
    Ok(())
}

pub unsafe extern "win64" fn NtGdiDdDDICheckMultiPlaneOverlaySupport3(p: *mut u8) -> NTSTATUS {
    status(check_mpo_support_v3(p))
}

unsafe fn query_remote_vidpn_source(p: *mut u8) -> Result {
    packet(p, REMOTE_VIDPN_SIZE, true)?;
    let name = guest::text(p, false, 32).ok_or(INVALID)?;
    if name.is_empty() {
        return Err(INVALID);
    }
    let source = monitor::display_source(Some(&name)).ok_or(INVALID)?;
    write(p, 64, source);
    Ok(())
}

pub unsafe extern "win64" fn NtGdiDdDDIQueryRemoteVidPnSourceFromGdiDisplayName(
    p: *mut u8,
) -> NTSTATUS {
    status(query_remote_vidpn_source(p))
}

#[cfg(test)]
mod tests {
    use super::super::{kmt, STATUS_SUCCESS};
    use super::*;
    use crate::dxgi::adapter as dxgi;
    use crate::teb;
    use std::ptr::{null, null_mut};

    unsafe fn open_adapter() -> Option<(u32, u32)> {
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
        Some((info[0], info[3]))
    }

    unsafe fn close_adapter(handle: u32) {
        assert_eq!(
            adapter::NtGdiDdDDICloseAdapter((&handle as *const u32).cast()),
            STATUS_SUCCESS
        );
    }

    unsafe fn create_device(h_adapter: u32) -> u32 {
        let mut desc = [0u8; 64];
        write(desc.as_mut_ptr(), 0, h_adapter);
        assert_eq!(
            kmt::NtGdiDdDDICreateDevice(desc.as_mut_ptr()),
            STATUS_SUCCESS
        );
        let h_dev = read::<u32>(desc.as_ptr(), 12);
        assert_ne!(h_dev, 0);
        h_dev
    }

    unsafe fn destroy_device(h_device: u32) {
        assert_eq!(
            kmt::NtGdiDdDDIDestroyDevice((&h_device as *const u32).cast()),
            STATUS_SUCCESS
        );
    }

    #[test]
    fn software_scanline_includes_last_visible_line_and_preserves_padding() {
        for (tick, blank) in [(0, 1), (42, 1), (43, 0), (1123, 0), (1124, 1), (1127, 1)] {
            assert_eq!(software_scanline(1080, tick, 1128), (blank, tick as u32));
        }
        unsafe {
            assert_eq!(NtGdiDdDDIGetScanLine(null_mut()), INVALID);
            let Some((handle, _)) = open_adapter() else { return };
            let mut data = [0xa5u8; 18];
            let p = data.as_mut_ptr().add(1);
            write(p, 0, [handle, 0u32]);
            let original = data;
            let result = NtGdiDdDDIGetScanLine(p);
            if crate::macos::display::is_headless() {
                assert_eq!(result, STATUS_SUCCESS);
                assert_eq!(&data[10..13], &[0xa5; 3]);
                assert!(data[9] <= 1);
                assert_ne!(read::<u32>(p, 12), 0xa5a5a5a5);
            } else {
                assert_eq!(result, kmt::UNSUPPORTED);
                assert_eq!(data, original);
            }
            close_adapter(handle);
            let before = data;
            assert_eq!(NtGdiDdDDIGetScanLine(p), INVALID);
            assert_eq!(data, before);
        }
    }

    #[test]
    fn monitor_power_state_validates_inputs_and_maps_sleep_status() {
        assert_eq!(monitor_power_status(true), Ok(()));
        assert_eq!(monitor_power_status(false), Err(DEVICE_POWERED_OFF));
        assert!(display_is_powered_on(1));

        unsafe {
            teb::set_last_error(0x6161);
            assert_eq!(NtGdiDdDDICheckMonitorPowerState(null()), INVALID);

            // Unaligned 8-byte buffer with guard bytes.
            let mut raw = [0xa5u8; 10];
            let p = raw.as_mut_ptr().add(1);
            write(p, 0, [0xdead_beefu32, 0]);
            assert_eq!(NtGdiDdDDICheckMonitorPowerState(p), INVALID);

            if let Some((h_adapter, sources)) = open_adapter() {
                if sources > 0 {
                    write(p, 0, [h_adapter, 0u32]);
                    let st = NtGdiDdDDICheckMonitorPowerState(p);
                    assert!(st == STATUS_SUCCESS || st == DEVICE_POWERED_OFF);
                }
                write(p, 0, [h_adapter, sources]);
                assert_eq!(NtGdiDdDDICheckMonitorPowerState(p), INVALID_SOURCE);

                close_adapter(h_adapter);
                write(p, 0, [h_adapter, 0u32]);
                assert_eq!(NtGdiDdDDICheckMonitorPowerState(p), INVALID);
            }
            assert_eq!((raw[0], raw[9]), (0xa5, 0xa5));
            assert_eq!(teb::last_error(), 0x6161);
        }
    }

    #[test]
    fn mpo_and_post_composition_caps_validate_and_report_single_plane_guest_caps() {
        unsafe {
            teb::set_last_error(0x6262);
            assert_eq!(NtGdiDdDDIGetMultiPlaneOverlayCaps(null_mut()), INVALID);
            assert_eq!(NtGdiDdDDIGetPostCompositionCaps(null_mut()), INVALID);

            let mut mpo_raw = [0x5au8; MPO_CAPS_SIZE + 2];
            let mp = mpo_raw.as_mut_ptr().add(1);
            let mut pc_raw = [0x6bu8; POST_COMP_CAPS_SIZE + 2];
            let pp = pc_raw.as_mut_ptr().add(1);

            write(mp, 0, [0x1234_5678u32, 0]);
            assert_eq!(NtGdiDdDDIGetMultiPlaneOverlayCaps(mp), INVALID);
            assert_eq!(read::<u32>(mp, 8), 0x5a5a_5a5a);

            write(pp, 0, [0x1234_5678u32, 0]);
            assert_eq!(NtGdiDdDDIGetPostCompositionCaps(pp), INVALID);
            assert_eq!(read::<u32>(pp, 8), 0x6b6b_6b6b);

            if let Some((h_adapter, sources)) = open_adapter() {
                write(mp, 0, [h_adapter, sources]);
                assert_eq!(NtGdiDdDDIGetMultiPlaneOverlayCaps(mp), INVALID_SOURCE);
                assert_eq!(read::<u32>(mp, 8), 0x5a5a_5a5a);

                write(pp, 0, [h_adapter, sources]);
                assert_eq!(NtGdiDdDDIGetPostCompositionCaps(pp), INVALID_SOURCE);
                assert_eq!(read::<u32>(pp, 8), 0x6b6b_6b6b);

                if sources > 0 {
                    write(mp, 0, [h_adapter, 0u32]);
                    assert_eq!(NtGdiDdDDIGetMultiPlaneOverlayCaps(mp), STATUS_SUCCESS);
                    assert_eq!(read::<[u32; 4]>(mp, 8), [1, 1, 0, 0]);
                    assert_eq!(read::<[f32; 2]>(mp, 24), [1.0, 1.0]);

                    write(pp, 0, [h_adapter, 0u32]);
                    assert_eq!(NtGdiDdDDIGetPostCompositionCaps(pp), STATUS_SUCCESS);
                    assert_eq!(read::<[f32; 2]>(pp, 8), [1.0, 1.0]);
                }
                close_adapter(h_adapter);
                write(mp, 0, [h_adapter, 0u32]);
                assert_eq!(NtGdiDdDDIGetMultiPlaneOverlayCaps(mp), INVALID);
                write(pp, 0, [h_adapter, 0u32]);
                assert_eq!(NtGdiDdDDIGetPostCompositionCaps(pp), INVALID);
            }

            assert_eq!((mpo_raw[0], mpo_raw[MPO_CAPS_SIZE + 1]), (0x5a, 0x5a));
            assert_eq!((pc_raw[0], pc_raw[POST_COMP_CAPS_SIZE + 1]), (0x6b, 0x6b));
            assert_eq!(teb::last_error(), 0x6262);
        }
    }

    #[test]
    fn check_mpo_support_v1_v2_v3_validate_handles_pointers_sources_and_report_unsupported() {
        unsafe {
            teb::set_last_error(0x6363);
            assert_eq!(NtGdiDdDDICheckMultiPlaneOverlaySupport(null_mut()), INVALID);
            assert_eq!(
                NtGdiDdDDICheckMultiPlaneOverlaySupport2(null_mut()),
                INVALID
            );
            assert_eq!(
                NtGdiDdDDICheckMultiPlaneOverlaySupport3(null_mut()),
                INVALID
            );

            let Some((h_adapter, sources)) = open_adapter() else {
                assert_eq!(teb::last_error(), 0x6363);
                return;
            };
            if sources == 0 {
                close_adapter(h_adapter);
                assert_eq!(teb::last_error(), 0x6363);
                return;
            }
            let h_dev = create_device(h_adapter);
            let dirty_rect = [0i32, 0, 64, 64];

            // v1: unaligned descriptor + unaligned plane array.
            let mut v1_raw = [0x77u8; CHECK_MPO1_SIZE + 2];
            let v1 = v1_raw.as_mut_ptr().add(1);
            let mut p1_raw = [0u8; MPO_PLANE1_SIZE + 2];
            let p1 = p1_raw.as_mut_ptr().add(1);
            write(p1, 12, 0u32); // VidPnSourceId
            write(p1, 76, 1u32); // DirtyRectCount
            write(p1, 80, dirty_rect.as_ptr().cast::<u8>());

            // PlaneCount == 0 rejected without modifying output fields.
            write(v1, 0, [h_dev, 0u32]);
            write(v1, 8, p1 as *const u8);
            write(v1, 16, [1u32, 0xfeedu32]);
            assert_eq!(NtGdiDdDDICheckMultiPlaneOverlaySupport(v1), INVALID);
            assert_eq!(read::<[u32; 2]>(v1, 16), [1u32, 0xfeedu32]);

            // Null dirty rect pointer with count > 0 rejected.
            write(v1, 4, 1u32);
            write(p1, 80, null::<u8>());
            assert_eq!(NtGdiDdDDICheckMultiPlaneOverlaySupport(v1), INVALID);
            write(p1, 80, dirty_rect.as_ptr().cast::<u8>());

            // Out-of-range VidPnSourceId rejected.
            write(p1, 12, sources);
            assert_eq!(NtGdiDdDDICheckMultiPlaneOverlaySupport(v1), INVALID_SOURCE);
            write(p1, 12, 0u32);

            // Valid v1 succeeds with Supported = FALSE, ReturnInfo = 0.
            assert_eq!(NtGdiDdDDICheckMultiPlaneOverlaySupport(v1), STATUS_SUCCESS);
            assert_eq!(read::<[u32; 2]>(v1, 16), [0, 0]);
            assert_eq!((v1_raw[0], v1_raw[CHECK_MPO1_SIZE + 1]), (0x77, 0x77));

            // v2: unaligned descriptor + unaligned plane array.
            let mut v2_raw = [0x88u8; CHECK_MPO2_SIZE + 2];
            let v2 = v2_raw.as_mut_ptr().add(1);
            let mut p2_raw = [0u8; MPO_PLANE2_SIZE + 2];
            let p2 = p2_raw.as_mut_ptr().add(1);
            write(p2, 16, 0u32); // VidPnSourceId
            write(p2, 84, 1u32); // DirtyRectCount
            write(p2, 88, dirty_rect.as_ptr().cast::<u8>());

            write(v2, 0, [0xbad0_0001u32, h_dev, 1u32]);
            write(v2, 16, p2 as *const u8);
            write(v2, 24, [1u32, 0xbeefu32]);
            assert_eq!(NtGdiDdDDICheckMultiPlaneOverlaySupport2(v2), INVALID);
            assert_eq!(read::<[u32; 2]>(v2, 24), [1u32, 0xbeefu32]);

            write(v2, 0, h_adapter);
            write(p2, 16, sources);
            assert_eq!(NtGdiDdDDICheckMultiPlaneOverlaySupport2(v2), INVALID_SOURCE);
            write(p2, 16, 0u32);

            assert_eq!(NtGdiDdDDICheckMultiPlaneOverlaySupport2(v2), STATUS_SUCCESS);
            assert_eq!(read::<[u32; 2]>(v2, 24), [0, 0]);
            assert_eq!((v2_raw[0], v2_raw[CHECK_MPO2_SIZE + 1]), (0x88, 0x88));

            // v3: unaligned descriptor + pointer arrays + post-composition entry.
            let mut v3_raw = [0x99u8; CHECK_MPO3_SIZE + 2];
            let v3 = v3_raw.as_mut_ptr().add(1);
            let mut a3_raw = [0u8; MPO_ATTRS3_MIN_SIZE + 2];
            let a3 = a3_raw.as_mut_ptr().add(1);
            write(a3, 60, 1u32);
            write(a3, 64, dirty_rect.as_ptr().cast::<u8>());
            let mut p3_raw = [0u8; MPO_PLANE3_SIZE + 2];
            let p3 = p3_raw.as_mut_ptr().add(1);
            write(p3, 16, 0u32);
            write(p3, 24, a3 as *const u8);
            let p3_arr: [*const u8; 1] = [p3];

            let mut pc3_raw = [0u8; POST_COMP_WITH_SOURCE_SIZE + 2];
            let pc3 = pc3_raw.as_mut_ptr().add(1);
            write(pc3, 0, 0u32); // VidPnSourceId
            write(pc3, 4, 0x3u32); // VerticalFlip | HorizontalFlip
            let pc3_arr: [*const u8; 1] = [pc3];

            write(v3, 0, [h_adapter, h_dev, 1u32]);
            write(v3, 16, p3_arr.as_ptr().cast::<u8>());
            write(v3, 24, 1u32);
            write(v3, 32, pc3_arr.as_ptr().cast::<u8>());
            write(v3, 40, [1u32, 0xcafeu32]);

            // Reserved post-composition flag bit rejected.
            write(pc3, 4, 0x4u32);
            assert_eq!(NtGdiDdDDICheckMultiPlaneOverlaySupport3(v3), INVALID);
            assert_eq!(read::<[u32; 2]>(v3, 40), [1u32, 0xcafeu32]);

            // Out-of-range post-composition VidPnSourceId rejected.
            write(pc3, 4, 0x1u32);
            write(pc3, 0, sources);
            assert_eq!(NtGdiDdDDICheckMultiPlaneOverlaySupport3(v3), INVALID_SOURCE);
            write(pc3, 0, 0u32);

            // Null pPlaneAttributes rejected.
            write(p3, 24, null::<u8>());
            assert_eq!(NtGdiDdDDICheckMultiPlaneOverlaySupport3(v3), INVALID);
            write(p3, 24, a3 as *const u8);

            // Valid v3 succeeds with Supported = FALSE, ReturnInfo = 0.
            assert_eq!(NtGdiDdDDICheckMultiPlaneOverlaySupport3(v3), STATUS_SUCCESS);
            assert_eq!(read::<[u32; 2]>(v3, 40), [0, 0]);
            assert_eq!((v3_raw[0], v3_raw[CHECK_MPO3_SIZE + 1]), (0x99, 0x99));

            destroy_device(h_dev);
            assert_eq!(NtGdiDdDDICheckMultiPlaneOverlaySupport(v1), INVALID);
            assert_eq!(NtGdiDdDDICheckMultiPlaneOverlaySupport2(v2), INVALID);
            assert_eq!(NtGdiDdDDICheckMultiPlaneOverlaySupport3(v3), INVALID);
            close_adapter(h_adapter);
            assert_eq!(teb::last_error(), 0x6363);
        }
    }

    #[test]
    fn query_remote_vidpn_source_maps_gdi_display_names_and_rejects_invalid_inputs() {
        unsafe {
            teb::set_last_error(0x6464);
            assert_eq!(
                NtGdiDdDDIQueryRemoteVidPnSourceFromGdiDisplayName(null_mut()),
                INVALID
            );

            let mut raw = [0xbau8; REMOTE_VIDPN_SIZE + 2];
            let p = raw.as_mut_ptr().add(1);

            // Unterminated 32-WCHAR name fails without modifying VidPnSourceId.
            for i in 0..32 {
                write(p, i * 2, b'A' as u16);
            }
            write(p, 64, 0x1122_3344u32);
            assert_eq!(
                NtGdiDdDDIQueryRemoteVidPnSourceFromGdiDisplayName(p),
                INVALID
            );
            assert_eq!(read::<u32>(p, 64), 0x1122_3344);

            // Empty string fails.
            write(p, 0, 0u16);
            assert_eq!(
                NtGdiDdDDIQueryRemoteVidPnSourceFromGdiDisplayName(p),
                INVALID
            );
            assert_eq!(read::<u32>(p, 64), 0x1122_3344);

            // Unknown display name fails.
            let bad = crate::strings::to_wide_z(r"\\.\DISPLAY999");
            for (i, &w) in bad.iter().enumerate() {
                write(p, i * 2, w);
            }
            assert_eq!(
                NtGdiDdDDIQueryRemoteVidPnSourceFromGdiDisplayName(p),
                INVALID
            );
            assert_eq!(read::<u32>(p, 64), 0x1122_3344);

            // Every active guest display maps case-insensitively to its zero-based source ID.
            let count = monitors().len();
            for i in 0..count {
                let name = if i % 2 == 0 {
                    format!(r"\\.\DISPLAY{}", i + 1)
                } else {
                    format!(r"\\.\display{}", i + 1)
                };
                let wide = crate::strings::to_wide_z(&name);
                for j in 0..32 {
                    write(p, j * 2, *wide.get(j).unwrap_or(&0));
                }
                write(p, 64, 0xffff_ffffu32);
                assert_eq!(
                    NtGdiDdDDIQueryRemoteVidPnSourceFromGdiDisplayName(p),
                    STATUS_SUCCESS
                );
                assert_eq!(read::<u32>(p, 64), i as u32);
            }

            assert_eq!((raw[0], raw[REMOTE_VIDPN_SIZE + 1]), (0xba, 0xba));
            assert_eq!(teb::last_error(), 0x6464);
        }
    }
}
