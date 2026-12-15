//! Guest-local WDDM 2.3 monitor color space transform syscall for `win32u.dll`.
//!
//! # Export (1)
//! - `NtGdiDdDDISetMonitorColorSpaceTransform` (`D3DKMT_SET_COLORSPACE_TRANSFORM`, 32 B)
//!
//! # Primary references
//! - Microsoft WDK `shared/d3dkmthk.h`, `shared/d3dkmdt.h`, and `shared/d3dukmdt.h`
//!   (WDDM 2.3+, verified via `Microsoft.Windows.WDK.Win32Metadata` / `windows-sys`):
//!   - `D3DKMTSetMonitorColorSpaceTransform(const D3DKMT_SET_COLORSPACE_TRANSFORM *) -> NTSTATUS`
//!   - `D3DKMT_SET_COLORSPACE_TRANSFORM` (32 B, align 8 on Win64):
//!     - `+0x00` `AdapterLuid: LUID` (`u64`)
//!     - `+0x08` `VidPnTargetId: D3DDDI_VIDEO_PRESENT_TARGET_ID` (`u32`)
//!     - `+0x0c` `Type: D3DDDI_GAMMARAMP_TYPE` (`u32`)
//!     - `+0x10` `Size: UINT` (`u32`)
//!     - `+0x14` 4 B Win64 alignment padding
//!     - `+0x18` `pColorSpaceTransform: *const D3DKMDT_3x4_COLORSPACE_TRANSFORM`
//!   - `D3DKMDT_3x4_COLORSPACE_TRANSFORM` (49204 B = `0xc034`, align 4):
//!     - `+0x0000` `ColorMatrix3x4: [[f32; 4]; 3]` (48 B, row-major 3x3 + 3x1 bias)
//!     - `+0x0030` `ScalarMultiplier: f32` (4 B, scales every element of `ColorMatrix3x4`)
//!     - `+0x0034` `LookupTable1D: [D3DDDI_DXGI_RGB; 4096]` (49152 B = `0xc000`)
//! - Retail Windows 10 `10.0.17763.1075` `mscms.dll` static disassembly
//!   (RVAs `0x58e6..0x5937`, `0xe5cc..0xe853`):
//!   - Sources `(AdapterLuid, VidPnTargetId)` from `QueryDisplayConfig`
//!     (`DISPLAYCONFIG_PATH_INFO.targetInfo.{adapterId, id}`), allocates 32 B
//!     `D3DKMT_SET_COLORSPACE_TRANSFORM`, and calls `D3DKMTSetMonitorColorSpaceTransform`
//!     with either `Type = 1` (`D3DDDI_GAMMARAMP_DEFAULT`, `Size = 0`, `ptr = NULL`)
//!     to reset or `Type = 4` (`D3DDDI_GAMMARAMP_MATRIX_3x4`, `Size = 0xc034`,
//!     49204 B `D3DKMDT_3x4_COLORSPACE_TRANSFORM` with 4096-entry LUT over `i / 4095.0`).
//!   - Note: Windows 11 `10.0.26100.863` `dxgkrnl.sys` (RVA `0x18d5b0`) stubbed
//!     this entry point to `STATUS_NOT_SUPPORTED` after migrating `mscms.dll` away
//!     in 19041+; this implementation provides WDDM 2.3 guest-local behavior for
//!     callers targeting the documented ABI.
//! - Wine 12 `dlls/win32u/win32u.spec` (LGPL-2.1-or-later) for syscall export name.
//!
//! # Real producers and consumers
//! - Producers: `user32!QueryDisplayConfig` and `NtGdiDdDDIEnumAdapters2` supply
//!   live `(AdapterLuid, VidPnTargetId)`; `NtGdiDdDDISetVidPnSourceOwner` gates
//!   exclusive display ownership; `mscms!InternalRefreshCalibration` shares the
//!   same guest display calibration sink.
//! - Consumers: publishes the verified per-channel 256x3x16 LUT (or resets to
//!   identity) in `gdi32::set_display_calibration_gamma`, immediately observed by:
//!   - `gdi32!GetDeviceGammaRamp` (via `gdi32::gamma_ramps`)
//!   - `win32u!NtGdiGetAppliedDeviceGammaRamp` (composing the monitor transform
//!     with any active `NtGdiSetPrivateDeviceGammaRamp` private ramp)
//!   - KMT exclusive fullscreen gamma precedence (`NtGdiDdDDISetGammaRamp` /
//!     `NtGdiDdDDIAdjustFullscreenGamma`), which overrides while exclusively owned
//!     and restores this monitor calibration when exclusive ownership ends.
//!
//! # Documented limits
//! - Strictly guest-local display DC calibration state; never mutates host macOS
//!   display LUTs, ICC profiles, or hardware color pipelines.
//! - Supports `D3DDDI_GAMMARAMP_DEFAULT` (`1`) and channel-separable (diagonal)
//!   `D3DDDI_GAMMARAMP_MATRIX_3x4` (`4`) transforms evaluated through the WDK
//!   3-stage pipeline (`ColorMatrix3x4` -> `ScalarMultiplier` -> `LookupTable1D`).
//! - Cross-channel 3x4 matrices (any non-zero `ScalarMultiplier * M[r][c]` for
//!   `r != c`) cannot be represented losslessly by a 1D per-channel DC LUT and
//!   honestly return `STATUS_NOT_SUPPORTED` (`0xc000_00bb`).
//! - Non-3x4 `D3DDDI_GAMMARAMP_TYPE` variants (`RGB256x3x16 = 2`, `DXGI_1 = 3`,
//!   `MATRIX_V2 = 5`) return `STATUS_NOT_SUPPORTED`.

use super::super::{
    packet, read, status, unsupported, Result, ACCESS_DENIED, INVALID, NO_MEMORY,
};
use super::NO_TARGET;
use crate::dxgi::adapter as dxgi;
use crate::macos::display::monitors;
use crate::misc::gdi32;
use crate::types::{err, NTSTATUS};

// WDK shared/d3dkmthk.h Win64 packet layout for D3DKMT_SET_COLORSPACE_TRANSFORM:
//   0..8   AdapterLuid: LUID (u64)
//   8..12  VidPnTargetId: D3DDDI_VIDEO_PRESENT_TARGET_ID (u32)
//   12..16 Type: D3DDDI_GAMMARAMP_TYPE (u32)
//   16..20 Size: UINT (u32)
//   20..24 padding (4 B)
//   24..32 pColorSpaceTransform: *const D3DKMDT_3x4_COLORSPACE_TRANSFORM
const PACKET_SIZE: usize = 32;

// WDK shared/d3dukmdt.h D3DDDI_GAMMARAMP_TYPE values.
const GAMMARAMP_DEFAULT: u32 = 1;
const GAMMARAMP_RGB256X3X16: u32 = 2;
const GAMMARAMP_DXGI_1: u32 = 3;
const GAMMARAMP_MATRIX_3X4: u32 = 4;
const GAMMARAMP_MATRIX_V2: u32 = 5;

// WDK shared/d3dkmdt.h D3DKMDT_3x4_COLORSPACE_TRANSFORM layout:
//   0..48       ColorMatrix3x4: [f32; 12] (3 rows x 4 cols, row-major)
//   48..52      ScalarMultiplier: f32
//   52..49204   LookupTable1D: [[f32; 3]; 4096]
const LUT_LEN: usize = 4096;
const LUT_OFFSET: usize = 52;
const TRANSFORM_3X4_SIZE: usize = LUT_OFFSET + LUT_LEN * 12; // 49204 == 0xc034

const CHANNEL_LEN: usize = 256;
const RAMP_ENTRIES: usize = 768;

fn eval_3x4_separable(
    matrix: &[f32; 12],
    scalar: f32,
    lut: &[[f32; 3]],
) -> [u16; RAMP_ENTRIES] {
    let s = f64::from(scalar);
    let mut out = [0u16; RAMP_ENTRIES];
    for ch in 0..3usize {
        let diag = s * f64::from(matrix[ch * 4 + ch]);
        let bias = s * f64::from(matrix[ch * 4 + 3]);
        let start = ch * CHANNEL_LEN;
        for i in 0..CHANNEL_LEN {
            let x = (i as f64) / 255.0;
            let u = (diag * x + bias).clamp(0.0, 1.0);
            let pos = u * ((LUT_LEN - 1) as f64);
            let lo = (pos as usize).min(LUT_LEN - 1);
            let hi = (lo + 1).min(LUT_LEN - 1);
            let frac = pos - (lo as f64);
            let y = f64::from(lut[lo][ch]) * (1.0 - frac) + f64::from(lut[hi][ch]) * frac;
            let clamped = y.clamp(0.0, 1.0);
            out[start + i] = (clamped * 65535.0 + 0.5) as u16;
        }
    }
    out
}

unsafe fn set_monitor_color_space_transform(p: *const u8) -> Result {
    packet(p, PACKET_SIZE, false)?;
    let luid = read::<u64>(p, 0);
    let target_id = read::<u32>(p, 8);
    let kind = read::<u32>(p, 12);
    let size = read::<u32>(p, 16);
    let payload = read::<*const u8>(p, 24);

    let current_luid = dxgi::adapter_luid();
    if luid == 0 || current_luid == 0 || luid != current_luid {
        return Err(INVALID);
    }

    let outputs = monitors();
    if outputs.get(target_id as usize).is_none() {
        return Err(NO_TARGET);
    }

    let target_ramp = match kind {
        GAMMARAMP_DEFAULT => {
            if size != 0 || !payload.is_null() {
                return Err(INVALID);
            }
            None
        }
        GAMMARAMP_MATRIX_3X4 => {
            if size as usize != TRANSFORM_3X4_SIZE || payload.is_null() {
                return Err(INVALID);
            }
            packet(payload, TRANSFORM_3X4_SIZE, false)?;
            let matrix = read::<[f32; 12]>(payload, 0);
            let scalar = read::<f32>(payload, 48);
            if !scalar.is_finite() || matrix.iter().any(|v| !v.is_finite()) {
                return Err(INVALID);
            }
            let mut lut = Vec::new();
            lut.try_reserve_exact(LUT_LEN).map_err(|_| NO_MEMORY)?;
            for i in 0..LUT_LEN {
                let rgb = read::<[f32; 3]>(payload, LUT_OFFSET + i * 12);
                if rgb.iter().any(|v| !v.is_finite()) {
                    return Err(INVALID);
                }
                lut.push(rgb);
            }
            let s = f64::from(scalar);
            for row in 0..3usize {
                for col in 0..3usize {
                    if row != col && (s * f64::from(matrix[row * 4 + col])) != 0.0 {
                        return Err(unsupported("cross-channel 3x4 color space matrix"));
                    }
                }
            }
            Some(eval_3x4_separable(&matrix, scalar, &lut))
        }
        GAMMARAMP_RGB256X3X16 | GAMMARAMP_DXGI_1 | GAMMARAMP_MATRIX_V2 => {
            return Err(unsupported("non-3x4 monitor color space transform type"));
        }
        _ => return Err(INVALID),
    };

    match gdi32::set_display_calibration_gamma(target_id, target_ramp) {
        Ok(()) => Ok(()),
        Err(err::ERROR_ACCESS_DENIED) => Err(ACCESS_DENIED),
        Err(err::ERROR_NOT_ENOUGH_MEMORY) => Err(NO_MEMORY),
        Err(_) => Err(NO_TARGET),
    }
}

pub unsafe extern "win64" fn NtGdiDdDDISetMonitorColorSpaceTransform(p: *const u8) -> NTSTATUS {
    status(set_monitor_color_space_transform(p))
}

#[cfg(test)]
mod tests {
    use super::super::super::{
        adapter, write, NtGdiDdDDICreateDevice, NtGdiDdDDIDestroyDevice,
        NtGdiDdDDISetVidPnSourceOwner, STATUS_SUCCESS, UNSUPPORTED,
    };
    use super::super::NtGdiDdDDISetGammaRamp;
    use super::*;
    use crate::kernel32::memory;
    use crate::misc::win32u::{NtGdiGetAppliedDeviceGammaRamp, NtGdiSetPrivateDeviceGammaRamp};
    use crate::teb;
    use crate::types::{FALSE, TRUE};
    use std::ptr::{null, null_mut};

    fn identity_ramp() -> [u16; RAMP_ENTRIES] {
        std::array::from_fn(|i| ((i & 0xff) as u16) << 8)
    }

    fn identity_matrix() -> [f32; 12] {
        [
            1.0, 0.0, 0.0, 0.0, //
            0.0, 1.0, 0.0, 0.0, //
            0.0, 0.0, 1.0, 0.0,
        ]
    }

    fn linear_lut() -> Vec<[f32; 3]> {
        (0..LUT_LEN)
            .map(|i| {
                let t = (i as f32) / ((LUT_LEN - 1) as f32);
                [t, t, t]
            })
            .collect()
    }

    unsafe fn pack_request(
        dst: *mut u8,
        luid: u64,
        target_id: u32,
        kind: u32,
        size: u32,
        payload: *const u8,
    ) {
        write(dst, 0, luid);
        write(dst, 8, target_id);
        write(dst, 12, kind);
        write(dst, 16, size);
        write(dst, 20, 0u32);
        write(dst, 24, payload);
    }

    unsafe fn pack_3x4(dst: *mut u8, matrix: &[f32; 12], scalar: f32, lut: &[[f32; 3]]) {
        write(dst, 0, *matrix);
        write(dst, 48, scalar);
        for (i, rgb) in lut.iter().enumerate() {
            write(dst, LUT_OFFSET + i * 12, *rgb);
        }
    }

    unsafe fn open_adapter() -> Option<(u32, u64)> {
        let luid = dxgi::adapter_luid();
        let mut pkt = [luid as u32, (luid >> 32) as u32, u32::MAX];
        let st = adapter::open_from_luid(pkt.as_mut_ptr().cast());
        if luid == 0 {
            assert_eq!(st, INVALID);
            return None;
        }
        assert_eq!(st, STATUS_SUCCESS);
        Some((pkt[2], luid))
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
    fn eval_3x4_separable_pipeline_identity_gain_bias_and_lut() {
        let lut = linear_lut();
        let id = eval_3x4_separable(&identity_matrix(), 1.0, &lut);
        assert_eq!(id[0], 0);
        assert_eq!(id[1], 257);
        assert_eq!(id[255], 65535);
        assert_eq!(id[256 + 128], 32896);
        assert_eq!(id[512 + 255], 65535);

        let scaled_m = [
            0.5, 0.0, 0.0, 0.1, //
            0.0, 1.0, 0.0, 0.0, //
            0.0, 0.0, 0.25, 0.25,
        ];
        let custom_lut: Vec<[f32; 3]> = (0..LUT_LEN)
            .map(|i| {
                let t = (i as f32) / ((LUT_LEN - 1) as f32);
                [t * t, t.sqrt(), (1.0 - t) * 0.5 + 0.25]
            })
            .collect();
        let out = eval_3x4_separable(&scaled_m, 1.2, &custom_lut);
        // Red at i=0: u = 1.2 * 0.1 = 0.12 -> y = 0.12^2 = 0.0144 -> round(943.704) = 944.
        assert_eq!(out[0], 944);
        // Green at i=255: u = clamp(1.2, 0, 1) = 1.0 -> y = 1.0 -> 65535.
        assert_eq!(out[511], 65535);
        // Blue at i=0: u = 0.30 -> y = 0.60 -> round(39321.0) = 39321.
        assert_eq!(out[512], 39321);

        // Zero scalar multiplier evaluates LUT at u = 0.0 across all entries.
        let black = eval_3x4_separable(&scaled_m, 0.0, &lut);
        assert_eq!(black, [0u16; RAMP_ENTRIES]);
    }

    #[test]
    fn monitor_color_space_transform_validation_consumers_and_ownership() {
        let _serial = crate::user32::TEST_SERIAL
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        unsafe {
            assert_eq!(TRANSFORM_3X4_SIZE, 0xc034);

            // 1. Null, unmapped, and guard-page straddling packets preserve LastError.
            teb::set_last_error(0x5275);
            assert_eq!(NtGdiDdDDISetMonitorColorSpaceTransform(null()), INVALID);
            assert_eq!(
                NtGdiDdDDISetMonitorColorSpaceTransform(0x1000usize as *const u8),
                INVALID
            );
            assert_eq!(teb::last_error(), 0x5275);

            let pkt_guard = memory::VirtualAlloc(
                null_mut(),
                0x8000,
                memory::MEM_COMMIT | memory::MEM_RESERVE,
                memory::PAGE_READWRITE,
            ) as *mut u8;
            assert!(!pkt_guard.is_null());
            let mut old_prot = 0u32;
            assert_ne!(
                memory::VirtualProtect(
                    pkt_guard.add(0x4000).cast(),
                    0x4000,
                    memory::PAGE_NOACCESS,
                    &mut old_prot,
                ),
                0
            );
            assert_eq!(
                NtGdiDdDDISetMonitorColorSpaceTransform(pkt_guard.add(0x4000 - 16)),
                INVALID
            );

            // 2. Zero/bogus LUID in unaligned packet leaves sentinel bytes untouched.
            let mut raw = [0x5au8; PACKET_SIZE + 2];
            let pkt = raw.as_mut_ptr().add(1);
            pack_request(pkt, 0, 0, GAMMARAMP_DEFAULT, 0, null());
            assert_eq!(NtGdiDdDDISetMonitorColorSpaceTransform(pkt), INVALID);
            pack_request(pkt, 0xdead_beef_u64, 0, GAMMARAMP_DEFAULT, 0, null());
            assert_eq!(NtGdiDdDDISetMonitorColorSpaceTransform(pkt), INVALID);
            assert_eq!((raw[0], raw[PACKET_SIZE + 1]), (0x5a, 0x5a));

            let Some((h_adapter, luid)) = open_adapter() else {
                assert_ne!(
                    memory::VirtualFree(pkt_guard.cast(), 0, memory::MEM_RELEASE),
                    0
                );
                return;
            };

            let display_name: Vec<u16> = "DISPLAY".encode_utf16().chain([0]).collect();
            let dc = gdi32::CreateDCW(display_name.as_ptr(), null(), null(), null());
            let dc2 = gdi32::CreateDCW(display_name.as_ptr(), null(), null(), null());
            assert_ne!(dc, 0);
            assert_ne!(dc2, 0);
            let target_id = gdi32::display_dc_source(dc).unwrap();
            let _ = gdi32::set_display_calibration_gamma(target_id, None);

            // 3. Out-of-range VidPnTargetId -> STATUS_GRAPHICS_INVALID_VIDEO_PRESENT_TARGET.
            pack_request(pkt, luid, 0xffff, GAMMARAMP_DEFAULT, 0, null());
            assert_eq!(NtGdiDdDDISetMonitorColorSpaceTransform(pkt), NO_TARGET);

            // 4. Allocate 5 ARM64 pages (0x14000) with page 4 as PAGE_NOACCESS guard for payload checks.
            let payload_buf = memory::VirtualAlloc(
                null_mut(),
                0x14000,
                memory::MEM_COMMIT | memory::MEM_RESERVE,
                memory::PAGE_READWRITE,
            ) as *mut u8;
            assert!(!payload_buf.is_null());
            assert_ne!(
                memory::VirtualProtect(
                    payload_buf.add(0x10000).cast(),
                    0x4000,
                    memory::PAGE_NOACCESS,
                    &mut old_prot,
                ),
                0
            );

            // Payload straddling into guard page (0x4000 + 0xc034 = 0x10034) -> INVALID.
            pack_request(
                pkt,
                luid,
                target_id,
                GAMMARAMP_MATRIX_3X4,
                TRANSFORM_3X4_SIZE as u32,
                payload_buf.add(0x4000),
            );
            assert_eq!(NtGdiDdDDISetMonitorColorSpaceTransform(pkt), INVALID);

            // 5. Type / size / null validation.
            pack_request(pkt, luid, target_id, 0, 0, null());
            assert_eq!(NtGdiDdDDISetMonitorColorSpaceTransform(pkt), INVALID);
            pack_request(pkt, luid, target_id, 6, 0, null());
            assert_eq!(NtGdiDdDDISetMonitorColorSpaceTransform(pkt), INVALID);
            pack_request(pkt, luid, target_id, GAMMARAMP_DEFAULT, 4, null());
            assert_eq!(NtGdiDdDDISetMonitorColorSpaceTransform(pkt), INVALID);
            pack_request(pkt, luid, target_id, GAMMARAMP_DEFAULT, 0, payload_buf);
            assert_eq!(NtGdiDdDDISetMonitorColorSpaceTransform(pkt), INVALID);
            pack_request(pkt, luid, target_id, GAMMARAMP_MATRIX_3X4, 0, payload_buf);
            assert_eq!(NtGdiDdDDISetMonitorColorSpaceTransform(pkt), INVALID);
            pack_request(
                pkt,
                luid,
                target_id,
                GAMMARAMP_MATRIX_3X4,
                (TRANSFORM_3X4_SIZE - 1) as u32,
                payload_buf,
            );
            assert_eq!(NtGdiDdDDISetMonitorColorSpaceTransform(pkt), INVALID);
            pack_request(
                pkt,
                luid,
                target_id,
                GAMMARAMP_MATRIX_3X4,
                TRANSFORM_3X4_SIZE as u32,
                null(),
            );
            assert_eq!(NtGdiDdDDISetMonitorColorSpaceTransform(pkt), INVALID);
            for unsupported_type in [GAMMARAMP_RGB256X3X16, GAMMARAMP_DXGI_1, GAMMARAMP_MATRIX_V2]
            {
                pack_request(pkt, luid, target_id, unsupported_type, 0, null());
                assert_eq!(NtGdiDdDDISetMonitorColorSpaceTransform(pkt), UNSUPPORTED);
            }

            // 6. Non-finite floats in matrix, scalar, and LUT -> INVALID.
            let lut = linear_lut();
            let base_m = identity_matrix();
            pack_3x4(payload_buf, &base_m, f32::NAN, &lut);
            pack_request(
                pkt,
                luid,
                target_id,
                GAMMARAMP_MATRIX_3X4,
                TRANSFORM_3X4_SIZE as u32,
                payload_buf,
            );
            assert_eq!(NtGdiDdDDISetMonitorColorSpaceTransform(pkt), INVALID);

            let mut bad_m = base_m;
            bad_m[3] = f32::INFINITY;
            pack_3x4(payload_buf, &bad_m, 1.0, &lut);
            assert_eq!(NtGdiDdDDISetMonitorColorSpaceTransform(pkt), INVALID);

            let mut bad_lut = lut.clone();
            bad_lut[LUT_LEN - 1][2] = f32::NEG_INFINITY;
            pack_3x4(payload_buf, &base_m, 1.0, &bad_lut);
            assert_eq!(NtGdiDdDDISetMonitorColorSpaceTransform(pkt), INVALID);

            // 7. Cross-channel (off-diagonal) 3x4 matrix -> STATUS_NOT_SUPPORTED.
            for off_idx in [1usize, 2, 4, 6, 8, 9] {
                let mut cross = base_m;
                cross[off_idx] = 0.25;
                pack_3x4(payload_buf, &cross, 1.0, &lut);
                assert_eq!(NtGdiDdDDISetMonitorColorSpaceTransform(pkt), UNSUPPORTED);
            }

            // 8. Positive diagonal 3x4 transform from read-only guest pages -> observed by both DCs.
            let diag_m = [
                0.75, 0.0, 0.0, 0.05, //
                0.0, 0.5, 0.0, 0.1, //
                0.0, 0.0, 0.9, 0.0,
            ];
            let curve_lut: Vec<[f32; 3]> = (0..LUT_LEN)
                .map(|i| {
                    let t = (i as f32) / ((LUT_LEN - 1) as f32);
                    [t * t, 0.5 * t + 0.25 * t * t, t.sqrt()]
                })
                .collect();
            let ro_payload = memory::VirtualAlloc(
                null_mut(),
                0x10000,
                memory::MEM_COMMIT | memory::MEM_RESERVE,
                memory::PAGE_READWRITE,
            ) as *mut u8;
            assert!(!ro_payload.is_null());
            pack_3x4(ro_payload, &diag_m, 1.1, &curve_lut);
            assert_ne!(
                memory::VirtualProtect(
                    ro_payload.cast(),
                    0x10000,
                    memory::PAGE_READONLY,
                    &mut old_prot,
                ),
                0
            );

            pack_request(
                pkt_guard,
                luid,
                target_id,
                GAMMARAMP_MATRIX_3X4,
                TRANSFORM_3X4_SIZE as u32,
                ro_payload,
            );
            assert_ne!(
                memory::VirtualProtect(
                    pkt_guard.cast(),
                    0x4000,
                    memory::PAGE_READONLY,
                    &mut old_prot,
                ),
                0
            );
            teb::set_last_error(0x7275);
            assert_eq!(
                NtGdiDdDDISetMonitorColorSpaceTransform(pkt_guard),
                STATUS_SUCCESS
            );
            assert_eq!(teb::last_error(), 0x7275);

            let expected = eval_3x4_separable(&diag_m, 1.1, &curve_lut);
            assert_eq!(gdi32::display_calibration_gamma(target_id), Some(expected));

            let mut observed = [0u16; RAMP_ENTRIES];
            let mut observed2 = [0u16; RAMP_ENTRIES];
            assert_eq!(gdi32::GetDeviceGammaRamp(dc, observed.as_mut_ptr()), TRUE);
            assert_eq!(gdi32::GetDeviceGammaRamp(dc2, observed2.as_mut_ptr()), TRUE);
            assert_eq!(observed, expected);
            assert_eq!(observed2, expected);

            // Failed call leaves active calibration intact.
            pack_request(pkt, luid, target_id, GAMMARAMP_MATRIX_3X4, 4, ro_payload);
            assert_eq!(NtGdiDdDDISetMonitorColorSpaceTransform(pkt), INVALID);
            assert_eq!(gdi32::GetDeviceGammaRamp(dc, observed.as_mut_ptr()), TRUE);
            assert_eq!(observed, expected);

            // 9. Consumer #2: NtGdiGetAppliedDeviceGammaRamp composes with private ramp.
            let priv_ramp: [u16; RAMP_ENTRIES] = std::array::from_fn(|i| {
                let idx = (i % 256) as u32;
                ((idx * 220) + 2048).min(65535) as u16
            });
            assert_eq!(
                NtGdiSetPrivateDeviceGammaRamp(dc, priv_ramp.as_ptr(), TRUE),
                TRUE
            );
            let mut applied = [0u16; RAMP_ENTRIES];
            assert_eq!(
                NtGdiGetAppliedDeviceGammaRamp(dc, applied.as_mut_ptr()),
                TRUE
            );
            assert_eq!(applied, compose_ramps(&expected, &priv_ramp));
            let id_ramp = identity_ramp();
            assert_eq!(
                NtGdiSetPrivateDeviceGammaRamp(dc, id_ramp.as_ptr(), FALSE),
                TRUE
            );
            assert_eq!(
                NtGdiGetAppliedDeviceGammaRamp(dc, applied.as_mut_ptr()),
                TRUE
            );
            assert_eq!(applied, expected);

            // 10. Exclusive VidPN ownership gates updates with ACCESS_DENIED and overrides while owned.
            let dev = make_device(h_adapter);
            // Emulated (mode 4) does not block monitor color space transforms.
            assert_eq!(own_output(dev, target_id, 4), STATUS_SUCCESS);
            assert_eq!(
                NtGdiDdDDISetMonitorColorSpaceTransform(pkt_guard),
                STATUS_SUCCESS
            );
            assert_eq!(own_output(dev, target_id, 0), STATUS_SUCCESS);

            // Exclusive (mode 2) blocks both MATRIX_3X4 and DEFAULT.
            assert_eq!(own_output(dev, target_id, 2), STATUS_SUCCESS);
            assert_eq!(
                NtGdiDdDDISetMonitorColorSpaceTransform(pkt_guard),
                ACCESS_DENIED
            );
            pack_request(pkt, luid, target_id, GAMMARAMP_DEFAULT, 0, null());
            assert_eq!(NtGdiDdDDISetMonitorColorSpaceTransform(pkt), ACCESS_DENIED);

            // KMT exclusive ramp takes precedence while owned, then falls back on release.
            let excl_ramp: [u16; RAMP_ENTRIES] =
                std::array::from_fn(|i| ((i % 256) as u16) * 128);
            let mut set_gamma_pkt = [0u8; 32];
            write(set_gamma_pkt.as_mut_ptr(), 0, [dev, target_id, 2u32]);
            write(set_gamma_pkt.as_mut_ptr(), 16, excl_ramp.as_ptr());
            write(set_gamma_pkt.as_mut_ptr(), 24, 1536u32);
            assert_eq!(
                NtGdiDdDDISetGammaRamp(set_gamma_pkt.as_ptr()),
                STATUS_SUCCESS
            );
            assert_eq!(gdi32::GetDeviceGammaRamp(dc, observed.as_mut_ptr()), TRUE);
            assert_eq!(observed, excl_ramp);

            assert_eq!(own_output(dev, target_id, 0), STATUS_SUCCESS);
            assert_eq!(gdi32::GetDeviceGammaRamp(dc, observed.as_mut_ptr()), TRUE);
            assert_eq!(observed, expected);

            // 11. ScalarMultiplier = 0.0 zeroes off-diagonal coupling and outputs LUT[0].
            let mut zero_scalar_m = base_m;
            zero_scalar_m[1] = 3.0;
            pack_3x4(payload_buf, &zero_scalar_m, 0.0, &lut);
            pack_request(
                pkt,
                luid,
                target_id,
                GAMMARAMP_MATRIX_3X4,
                TRANSFORM_3X4_SIZE as u32,
                payload_buf,
            );
            assert_eq!(NtGdiDdDDISetMonitorColorSpaceTransform(pkt), STATUS_SUCCESS);
            assert_eq!(gdi32::GetDeviceGammaRamp(dc, observed.as_mut_ptr()), TRUE);
            assert_eq!(observed, [0u16; RAMP_ENTRIES]);

            // 12. GAMMARAMP_DEFAULT clears calibration sink back to linear identity.
            pack_request(pkt, luid, target_id, GAMMARAMP_DEFAULT, 0, null());
            assert_eq!(NtGdiDdDDISetMonitorColorSpaceTransform(pkt), STATUS_SUCCESS);
            assert_eq!(gdi32::display_calibration_gamma(target_id), None);
            assert_eq!(gdi32::GetDeviceGammaRamp(dc, observed.as_mut_ptr()), TRUE);
            assert_eq!(observed, id_ramp);
            assert_eq!(
                NtGdiGetAppliedDeviceGammaRamp(dc, applied.as_mut_ptr()),
                TRUE
            );
            assert_eq!(applied, id_ramp);

            destroy_device(dev);
            close_adapter(h_adapter);
            assert_eq!(gdi32::DeleteDC(dc2), TRUE);
            assert_eq!(gdi32::DeleteDC(dc), TRUE);
            assert_ne!(
                memory::VirtualFree(ro_payload.cast(), 0, memory::MEM_RELEASE),
                0
            );
            assert_ne!(
                memory::VirtualFree(payload_buf.cast(), 0, memory::MEM_RELEASE),
                0
            );
            assert_ne!(
                memory::VirtualFree(pkt_guard.cast(), 0, memory::MEM_RELEASE),
                0
            );
        }
    }
}
