//! Guest-local WDDM fullscreen gamma scale/offset adjustment syscall for `win32u.dll`.
//!
//! # Export (1)
//! - `NtGdiDdDDIAdjustFullscreenGamma` (`D3DKMT_ADJUSTFULLSCREENGAMMA`, 32 B)
//!
//! # Primary references
//! - Microsoft WDK `shared/d3dkmthk.h` and `shared/d3dukmdt.h` (verified via
//!   `Microsoft.Windows.WDK.Win32Metadata` / `windows-sys` bindings):
//!   - `D3DKMTAdjustFullscreenGamma(const D3DKMT_ADJUSTFULLSCREENGAMMA *) -> NTSTATUS`
//!   - `D3DDDI_DXGI_RGB { Red: f32, Green: f32, Blue: f32 }` (12 B, align 4)
//!   - `D3DKMT_ADJUSTFULLSCREENGAMMA { hAdapter: u32, VidPnSourceId: u32,
//!     Scale: D3DDDI_DXGI_RGB, Offset: D3DDDI_DXGI_RGB }` (32 B, align 4)
//! - Wine 12 `dlls/win32u/win32u.spec` (LGPL-2.1-or-later) for syscall export name.
//! - Existing guest KMT exclusive gamma ramp store (`super::Ramp`,
//!   `super::gamma_for_dc`, `super::NtGdiDdDDISetGammaRamp`) and VidPN ownership
//!   lifecycle (`super::super::kmt`).
//!
//! # Real consumers
//! - Updates the guest KMT exclusive display gamma ramp (`Registry.ramps`) for the
//!   targeted `VidPnSourceId`, immediately consumed by:
//!   - `super::gamma_for_dc`
//!   - `gdi32!GetDeviceGammaRamp` (via `gdi32::gamma_ramps`)
//!   - `win32u!NtGdiGetAppliedDeviceGammaRamp` (composing the adjusted public
//!     fullscreen ramp with any active `NtGdiSetPrivateDeviceGammaRamp` private
//!     calibration ramp)
//!
//! # Documented limits
//! - Gamma adjustments remain strictly in the guest display DC layer and never
//!   mutate host macOS display LUTs or hardware gamma tables.
//! - Requires an active KMT exclusive VidPN source owner
//!   (`D3DKMT_VIDPNSOURCEOWNER_EXCLUSIVE`, type `2`) on the adapter and
//!   `VidPnSourceId`; unowned, shared, or emulated sources return
//!   `STATUS_ACCESS_DENIED`.
//! - Stores an unadjusted base ramp snapshot per monitor/owner so repeated
//!   `AdjustFullscreenGamma` calls (such as fade-to-black with `Scale = 0` followed
//!   by restore with `Scale = 1, Offset = 0`) apply `(Scale, Offset)` cleanly to
//!   the active base ramp (`NtGdiDdDDISetGammaRamp` curve, or the default identity
//!   ramp when unset/reset) without compounding or losing the base curve.
//! - Releasing VidPN ownership, destroying the owning device, marking the owning
//!   device as error, or calling `NtGdiDdDDIReleaseProcessVidPnSourceOwners`
//!   automatically clears the fullscreen ramp via `kmt.rs`.

use super::super::{
    adapter, packet, read, registry, status, Result, ACCESS_DENIED, INVALID, INVALID_SOURCE,
    NO_MEMORY,
};
use super::Ramp;
use crate::dxgi::adapter as dxgi;
use crate::macos::display::monitors;
use crate::types::NTSTATUS;

// WDK shared/d3dkmthk.h x64 packet layout for D3DKMT_ADJUSTFULLSCREENGAMMA:
//   0..4   hAdapter: D3DKMT_HANDLE (u32)
//   4..8   VidPnSourceId: D3DDDI_VIDEO_PRESENT_SOURCE_ID (u32)
//   8..20  Scale: D3DDDI_DXGI_RGB ([f32; 3]: Red @ 8, Green @ 12, Blue @ 16)
//   20..32 Offset: D3DDDI_DXGI_RGB ([f32; 3]: Red @ 20, Green @ 24, Blue @ 28)
const PACKET_SIZE: usize = 32;
const CHANNEL_LEN: usize = 256;
const RAMP_ENTRIES: usize = 768;

fn identity_ramp() -> [u16; RAMP_ENTRIES] {
    std::array::from_fn(|i| ((i & 0xff) as u16) << 8)
}

fn apply_scale_offset(
    base: &[u16; RAMP_ENTRIES],
    scale: [f32; 3],
    offset: [f32; 3],
) -> [u16; RAMP_ENTRIES] {
    let mut out = [0u16; RAMP_ENTRIES];
    for ch in 0..3usize {
        let s = f64::from(scale[ch]);
        let o = f64::from(offset[ch]);
        let start = ch * CHANNEL_LEN;
        for i in 0..CHANNEL_LEN {
            let norm = f64::from(base[start + i]) / 65535.0;
            let adjusted = (norm * s + o).clamp(0.0, 1.0);
            out[start + i] = (adjusted * 65535.0).round() as u16;
        }
    }
    out
}

unsafe fn adjust_fullscreen_gamma(p: *const u8) -> Result {
    packet(p, PACKET_SIZE, false)?;
    let [h_adapter, source] = read::<[u32; 2]>(p, 0);
    let scale = read::<[f32; 3]>(p, 8);
    let offset = read::<[f32; 3]>(p, 20);

    let luid = adapter::current_luid(h_adapter)?;
    let outputs = monitors();
    let id = outputs.get(source as usize).ok_or(INVALID_SOURCE)?.id;

    // Reject NaN/Inf in Scale or Offset and negative Scale (which would invert
    // a monotonic gamma curve). IEEE -0.0f32 satisfies `v < 0.0 == false` and
    // acts as 0.0 (fade-to-black).
    if scale.iter().any(|&v| !v.is_finite() || v < 0.0)
        || offset.iter().any(|&v| !v.is_finite())
    {
        return Err(INVALID);
    }

    let mut table = registry();
    let owner = table
        .devices
        .iter()
        .find_map(|(&handle, dev)| {
            (!dev.stopped && dev.luid == luid && dxgi::kmt_exclusive_owner(id, handle))
                .then_some(handle)
        })
        .ok_or(ACCESS_DENIED)?;

    // Store both curves on the owning ramp. A SetGammaRamp call always
    // replaces the base, even when the input equals the last adjusted image.
    let base = table.ramps.get(&id).filter(|r| r.owner == owner)
        .map(|r| **r.base.as_ref().unwrap_or(&r.curve))
        .unwrap_or_else(identity_ramp);
    table.ramps.try_reserve(1).map_err(|_| NO_MEMORY)?;
    table.ramps.insert(id, Ramp {
        owner,
        curve: Box::new(apply_scale_offset(&base, scale, offset)),
        base: Some(Box::new(base)),
    });
    Ok(())
}

pub unsafe extern "win64" fn NtGdiDdDDIAdjustFullscreenGamma(p: *const u8) -> NTSTATUS {
    status(adjust_fullscreen_gamma(p))
}

#[cfg(test)]
mod tests {
    use super::super::super::{
        write, NtGdiDdDDICreateDevice, NtGdiDdDDIDestroyDevice, NtGdiDdDDIMarkDeviceAsError,
        NtGdiDdDDIReleaseProcessVidPnSourceOwners, NtGdiDdDDISetVidPnSourceOwner, STATUS_SUCCESS,
    };
    use super::super::{gamma_for_dc, NtGdiDdDDISetGammaRamp};
    use super::*;
    use crate::kernel32::memory;
    use crate::misc::gdi32;
    use crate::misc::win32u::{NtGdiGetAppliedDeviceGammaRamp, NtGdiSetPrivateDeviceGammaRamp};
    use crate::types::{FALSE, TRUE};
    use std::ptr::{null, null_mut};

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

    unsafe fn close_adapter(h_adapter: u32) {
        assert_eq!(
            adapter::NtGdiDdDDICloseAdapter((&h_adapter as *const u32).cast()),
            STATUS_SUCCESS
        );
    }

    unsafe fn make_device(h_adapter: u32) -> u32 {
        let mut raw = [0u8; 64];
        write(raw.as_mut_ptr(), 0, h_adapter);
        assert_eq!(NtGdiDdDDICreateDevice(raw.as_mut_ptr()), STATUS_SUCCESS);
        let dev = read::<u32>(raw.as_ptr(), 12);
        assert_ne!(dev, 0);
        dev
    }

    unsafe fn destroy_device(device: u32) {
        assert_eq!(
            NtGdiDdDDIDestroyDevice((&device as *const u32).cast()),
            STATUS_SUCCESS
        );
    }

    unsafe fn own_output(device: u32, source: u32, mode: u32) -> NTSTATUS {
        let pkt = [
            device as u64,
            std::ptr::addr_of!(mode) as u64,
            std::ptr::addr_of!(source) as u64,
            1u64,
        ];
        NtGdiDdDDISetVidPnSourceOwner(pkt.as_ptr().cast())
    }

    unsafe fn pack_adjust(
        dst: *mut u8,
        h_adapter: u32,
        source: u32,
        scale: [f32; 3],
        offset: [f32; 3],
    ) {
        write(dst, 0, [h_adapter, source]);
        write(dst, 8, scale);
        write(dst, 20, offset);
    }

    fn compose_ramps(public_ramp: &[u16; 768], private_ramp: &[u16; 768]) -> [u16; 768] {
        let mut out = [0u16; 768];
        for ch in 0..3usize {
            let base = ch * 256;
            for i in 0..256usize {
                let idx = usize::from(public_ramp[base + i] >> 8);
                out[base + i] = private_ramp[base + idx];
            }
        }
        out
    }

    #[test]
    fn apply_scale_offset_preserves_identity_clamping_and_monotonicity() {
        let id = identity_ramp();
        assert_eq!(apply_scale_offset(&id, [1.0, 1.0, 1.0], [0.0, 0.0, 0.0]), id);
        assert_eq!(
            apply_scale_offset(&id, [-0.0, 0.0, 0.0], [0.0, 0.0, 0.0]),
            [0u16; 768]
        );

        let custom: [u16; 768] = std::array::from_fn(|i| {
            let ch = i / 256;
            let idx = (i % 256) as u32;
            let v = match ch {
                0 => idx * 257,
                1 => (idx * 193).min(65535),
                _ => ((idx * 129) + 1000).min(65535),
            };
            v as u16
        });
        // Identity transform restores every u16 entry bit-for-bit.
        assert_eq!(
            apply_scale_offset(&custom, [1.0, 1.0, 1.0], [0.0, 0.0, 0.0]),
            custom
        );

        // Extreme finite scale/offset stays finite, clamped, and monotonic.
        let extreme = apply_scale_offset(
            &custom,
            [f32::MAX, 0.5, 2.0],
            [0.0, -0.25, 0.25],
        );
        assert_eq!(extreme[0], 0);
        assert_eq!(extreme[1], 65535);
        assert_eq!(extreme[255], 65535);
        for ch in extreme.chunks_exact(256) {
            assert!(ch.windows(2).all(|w| w[0] <= w[1]));
        }
    }

    #[test]
    fn adjust_fullscreen_gamma_validation_ownership_consumers_and_teardown() {
        let _serial = crate::user32::TEST_SERIAL
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        unsafe {
            assert_eq!(NtGdiDdDDIAdjustFullscreenGamma(null()), INVALID);
            assert_eq!(
                NtGdiDdDDIAdjustFullscreenGamma(0x1000usize as *const u8),
                INVALID
            );

            // Guard-page straddling rejection (32 KB = 2 ARM64 pages).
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
                    &mut old_prot,
                ),
                0
            );
            assert_eq!(
                NtGdiDdDDIAdjustFullscreenGamma(pages.add(0x4000 - 16)),
                INVALID
            );

            // Zero/unknown adapter handle fails before ownership check.
            let mut raw = [0x5au8; PACKET_SIZE + 2];
            let pkt = raw.as_mut_ptr().add(1);
            pack_adjust(pkt, 0, 0, [1.0, 1.0, 1.0], [0.0, 0.0, 0.0]);
            assert_eq!(NtGdiDdDDIAdjustFullscreenGamma(pkt), INVALID);
            assert_eq!((raw[0], raw[PACKET_SIZE + 1]), (0x5a, 0x5a));

            let Some(adapter) = open_adapter() else {
                assert_ne!(memory::VirtualFree(pages.cast(), 0, memory::MEM_RELEASE), 0);
                return;
            };
            let dev1 = make_device(adapter);
            let dev2 = make_device(adapter);

            let display_name: Vec<u16> = "DISPLAY".encode_utf16().chain([0]).collect();
            let dc = gdi32::CreateDCW(display_name.as_ptr(), null(), null(), null());
            assert_ne!(dc, 0);
            let source = gdi32::display_dc_source(dc).unwrap();

            let mut initial = [0u16; 768];
            assert_eq!(gdi32::GetDeviceGammaRamp(dc, initial.as_mut_ptr()), TRUE);

            // Out-of-range VidPnSourceId -> STATUS_GRAPHICS_INVALID_VIDEO_PRESENT_SOURCE.
            pack_adjust(pkt, adapter, 0xffff, [1.0, 1.0, 1.0], [0.0, 0.0, 0.0]);
            assert_eq!(NtGdiDdDDIAdjustFullscreenGamma(pkt), INVALID_SOURCE);

            // Non-finite and negative Scale / non-finite Offset -> INVALID even without ownership.
            for (bad_scale, bad_offset) in [
                ([f32::NAN, 1.0, 1.0], [0.0, 0.0, 0.0]),
                ([1.0, f32::INFINITY, 1.0], [0.0, 0.0, 0.0]),
                ([1.0, 1.0, f32::NEG_INFINITY], [0.0, 0.0, 0.0]),
                ([-0.01, 1.0, 1.0], [0.0, 0.0, 0.0]),
                ([1.0, -1.0, 1.0], [0.0, 0.0, 0.0]),
                ([1.0, 1.0, -0.5], [0.0, 0.0, 0.0]),
                ([1.0, 1.0, 1.0], [f32::NAN, 0.0, 0.0]),
                ([1.0, 1.0, 1.0], [0.0, f32::INFINITY, 0.0]),
                ([1.0, 1.0, 1.0], [0.0, 0.0, f32::NEG_INFINITY]),
            ] {
                pack_adjust(pkt, adapter, source, bad_scale, bad_offset);
                assert_eq!(NtGdiDdDDIAdjustFullscreenGamma(pkt), INVALID);
            }

            // Unowned source -> ACCESS_DENIED.
            pack_adjust(pkt, adapter, source, [0.5, 0.5, 0.5], [0.0, 0.0, 0.0]);
            assert_eq!(NtGdiDdDDIAdjustFullscreenGamma(pkt), ACCESS_DENIED);
            assert!(gamma_for_dc(source).is_none());

            // Emulated (non-exclusive, mode 4) owner -> ACCESS_DENIED.
            assert_eq!(own_output(dev1, source, 4), STATUS_SUCCESS);
            assert_eq!(NtGdiDdDDIAdjustFullscreenGamma(pkt), ACCESS_DENIED);
            assert_eq!(own_output(dev1, source, 0), STATUS_SUCCESS);

            // Exclusive (mode 2) owner: adjust from default identity ramp via unaligned packet.
            assert_eq!(own_output(dev1, source, 2), STATUS_SUCCESS);
            let scale1 = [0.5f32, 0.75f32, 0.25f32];
            let offset1 = [0.1f32, 0.0f32, 0.05f32];
            pack_adjust(pkt, adapter, source, scale1, offset1);
            assert_eq!(NtGdiDdDDIAdjustFullscreenGamma(pkt), STATUS_SUCCESS);
            assert_eq!((raw[0], raw[PACKET_SIZE + 1]), (0x5a, 0x5a));

            let expected1 = apply_scale_offset(&identity_ramp(), scale1, offset1);
            assert_eq!(gamma_for_dc(source), Some(expected1));
            let mut observed = [0u16; 768];
            assert_eq!(gdi32::GetDeviceGammaRamp(dc, observed.as_mut_ptr()), TRUE);
            assert_eq!(observed, expected1);

            // Read-only guest page input packet succeeds (const input contract).
            let ro_page = memory::VirtualAlloc(
                null_mut(),
                0x4000,
                memory::MEM_COMMIT | memory::MEM_RESERVE,
                memory::PAGE_READWRITE,
            ) as *mut u8;
            assert!(!ro_page.is_null());
            pack_adjust(ro_page, adapter, source, [-0.0, 0.0, 0.0], [0.0, 0.0, 0.0]);
            assert_ne!(
                memory::VirtualProtect(ro_page.cast(), 0x4000, memory::PAGE_READONLY, &mut old_prot),
                0
            );
            assert_eq!(NtGdiDdDDIAdjustFullscreenGamma(ro_page), STATUS_SUCCESS);
            assert_eq!(gdi32::GetDeviceGammaRamp(dc, observed.as_mut_ptr()), TRUE);
            assert_eq!(observed, [0u16; 768]);

            // Restore from fade-to-black recovers identity cleanly (non-compounding base).
            pack_adjust(pkt, adapter, source, [1.0, 1.0, 1.0], [0.0, 0.0, 0.0]);
            assert_eq!(NtGdiDdDDIAdjustFullscreenGamma(pkt), STATUS_SUCCESS);
            assert_eq!(gdi32::GetDeviceGammaRamp(dc, observed.as_mut_ptr()), TRUE);
            assert_eq!(observed, identity_ramp());

            // Custom base ramp via NtGdiDdDDISetGammaRamp + per-channel adjustment + clamping.
            let custom: [u16; 768] = std::array::from_fn(|i| {
                let ch = i / 256;
                let idx = (i % 256) as u16;
                match ch {
                    0 => idx * 200,
                    1 => idx * 180 + 4096,
                    _ => idx * 250,
                }
            });
            let mut set_pkt = [0u8; 32];
            write(set_pkt.as_mut_ptr(), 0, [dev1, source, 2u32]);
            write(set_pkt.as_mut_ptr(), 16, custom.as_ptr());
            write(set_pkt.as_mut_ptr(), 24, 1536u32);
            assert_eq!(NtGdiDdDDISetGammaRamp(set_pkt.as_ptr()), STATUS_SUCCESS);

            let scale2 = [0.5f32, 1.0f32, 1.5f32];
            let offset2 = [0.0f32, 0.25f32, -0.1f32];
            pack_adjust(pkt, adapter, source, scale2, offset2);
            assert_eq!(NtGdiDdDDIAdjustFullscreenGamma(pkt), STATUS_SUCCESS);
            let expected2 = apply_scale_offset(&custom, scale2, offset2);
            assert_eq!(gdi32::GetDeviceGammaRamp(dc, observed.as_mut_ptr()), TRUE);
            assert_eq!(observed, expected2);
            // Low blue entries clamp to 0; high green/blue entries clamp to 65535.
            assert_eq!(observed[512], 0);
            assert_eq!(observed[511], 65535);
            assert_eq!(observed[767], 65535);

            // Failed adjustment leaves active ramp untouched.
            pack_adjust(pkt, adapter, source, [f32::NAN, 1.0, 1.0], [0.0, 0.0, 0.0]);
            assert_eq!(NtGdiDdDDIAdjustFullscreenGamma(pkt), INVALID);
            assert_eq!(gdi32::GetDeviceGammaRamp(dc, observed.as_mut_ptr()), TRUE);
            assert_eq!(observed, expected2);

            // Real consumer #2: NtGdiGetAppliedDeviceGammaRamp composes adjusted ramp with private ramp.
            let priv_ramp: [u16; 768] = std::array::from_fn(|i| {
                let idx = (i % 256) as u32;
                ((idx * 220) + 2048).min(65535) as u16
            });
            assert_eq!(
                NtGdiSetPrivateDeviceGammaRamp(dc, priv_ramp.as_ptr(), TRUE),
                TRUE
            );
            let mut applied = [0u16; 768];
            assert_eq!(
                NtGdiGetAppliedDeviceGammaRamp(dc, applied.as_mut_ptr()),
                TRUE
            );
            assert_eq!(applied, compose_ramps(&expected2, &priv_ramp));
            let id_ramp = identity_ramp();
            assert_eq!(
                NtGdiSetPrivateDeviceGammaRamp(dc, id_ramp.as_ptr(), FALSE),
                TRUE
            );
            assert_eq!(
                NtGdiGetAppliedDeviceGammaRamp(dc, applied.as_mut_ptr()),
                TRUE
            );
            assert_eq!(applied, expected2);

            // Restore recovers custom ramp bit-for-bit.
            pack_adjust(pkt, adapter, source, [1.0, 1.0, 1.0], [0.0, 0.0, 0.0]);
            assert_eq!(NtGdiDdDDIAdjustFullscreenGamma(pkt), STATUS_SUCCESS);
            assert_eq!(gdi32::GetDeviceGammaRamp(dc, observed.as_mut_ptr()), TRUE);
            assert_eq!(observed, custom);

            // Reset via SetGammaRamp(DEFAULT) drops custom base; next adjust uses identity.
            write(set_pkt.as_mut_ptr(), 8, 1u32);
            write(set_pkt.as_mut_ptr(), 16, 0u64);
            write(set_pkt.as_mut_ptr(), 24, 0u32);
            assert_eq!(NtGdiDdDDISetGammaRamp(set_pkt.as_ptr()), STATUS_SUCCESS);
            pack_adjust(pkt, adapter, source, [0.5, 0.5, 0.5], [0.0, 0.0, 0.0]);
            assert_eq!(NtGdiDdDDIAdjustFullscreenGamma(pkt), STATUS_SUCCESS);
            assert_eq!(
                gamma_for_dc(source),
                Some(apply_scale_offset(&id_ramp, [0.5, 0.5, 0.5], [0.0, 0.0, 0.0]))
            );

            // Release ownership clears ramp and blocks further adjustments.
            assert_eq!(own_output(dev1, source, 0), STATUS_SUCCESS);
            assert!(gamma_for_dc(source).is_none());
            assert_eq!(gdi32::GetDeviceGammaRamp(dc, observed.as_mut_ptr()), TRUE);
            assert_eq!(observed, initial);
            assert_eq!(NtGdiDdDDIAdjustFullscreenGamma(pkt), ACCESS_DENIED);

            // Ownership handoff to dev2 + MarkDeviceAsError teardown.
            assert_eq!(own_output(dev2, source, 2), STATUS_SUCCESS);
            pack_adjust(pkt, adapter, source, [0.25, 0.5, 0.75], [0.0, 0.0, 0.0]);
            assert_eq!(NtGdiDdDDIAdjustFullscreenGamma(pkt), STATUS_SUCCESS);
            let stop_pkt = [dev2, 0x8000_0000u32];
            assert_eq!(
                NtGdiDdDDIMarkDeviceAsError(stop_pkt.as_ptr().cast()),
                STATUS_SUCCESS
            );
            assert!(gamma_for_dc(source).is_none());
            assert_eq!(NtGdiDdDDIAdjustFullscreenGamma(pkt), ACCESS_DENIED);

            // ReleaseProcessVidPnSourceOwners teardown.
            assert_eq!(own_output(dev1, source, 2), STATUS_SUCCESS);
            assert_eq!(NtGdiDdDDIAdjustFullscreenGamma(pkt), STATUS_SUCCESS);
            assert_eq!(
                NtGdiDdDDIReleaseProcessVidPnSourceOwners(crate::handles::CURRENT_PROCESS),
                STATUS_SUCCESS
            );
            assert!(gamma_for_dc(source).is_none());
            assert_eq!(NtGdiDdDDIAdjustFullscreenGamma(pkt), ACCESS_DENIED);

            // DestroyDevice teardown + closed adapter rejection.
            assert_eq!(own_output(dev1, source, 2), STATUS_SUCCESS);
            assert_eq!(NtGdiDdDDIAdjustFullscreenGamma(pkt), STATUS_SUCCESS);
            destroy_device(dev1);
            assert!(gamma_for_dc(source).is_none());
            assert_eq!(NtGdiDdDDIAdjustFullscreenGamma(pkt), ACCESS_DENIED);

            destroy_device(dev2);
            close_adapter(adapter);
            assert_eq!(NtGdiDdDDIAdjustFullscreenGamma(pkt), INVALID);

            assert_eq!(gdi32::DeleteDC(dc), TRUE);
            assert_ne!(memory::VirtualFree(ro_page.cast(), 0, memory::MEM_RELEASE), 0);
            assert_ne!(memory::VirtualFree(pages.cast(), 0, memory::MEM_RELEASE), 0);
        }
    }
}
