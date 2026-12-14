use super::*;
use crate::misc::dxva2::MC_TIMING_REPORT;
use crate::misc::gdi32::{self, POINT, SIZE, XFORM};
use crate::misc::win32u::{
    NtGdiCLIPOBJ_ppoGetPath, NtGdiDestroyPhysicalMonitor, NtGdiEngCreateBitmap, NtGdiEngCreateClip,
    NtGdiEngDeleteClip, NtGdiEngDeletePath, NtGdiEngDeleteSurface, NtGdiEngLockSurface,
    NtGdiEngUnlockSurface, NtGdiPATHOBJ_bEnum, NtGdiPATHOBJ_vEnumStart, NtGdiPATHOBJ_vGetBounds,
    UniversalFontId,
};
use crate::types::{err, FALSE, HANDLE, TRUE};
use std::ptr::{null, null_mut};

const STATUS_SUCCESS: i32 = 0;

const STATUS_INVALID_HANDLE: i32 = 0xc000_0008u32 as i32;
const STATUS_INVALID_PARAMETER: i32 = 0xc000_000du32 as i32;
const STATUS_BUFFER_TOO_SMALL: i32 = 0xc000_0023u32 as i32;
const STATUS_OBJECT_NAME_NOT_FOUND: i32 = 0xc000_0034u32 as i32;

#[repr(C)]
#[derive(Clone, Copy)]
struct TestUnicodeString {
    length: u16,
    maximum_length: u16,
    _pad: u32,
    buffer: usize,
}

#[test]
fn physical_monitors_and_ddcci_round_trip_preserve_last_error_and_unaligned() {
    unsafe {
        let name: Vec<u16> = "\\\\.\\DISPLAY1".encode_utf16().collect();
        let us = TestUnicodeString {
            length: (name.len() * 2) as u16,
            maximum_length: (name.len() * 2) as u16,
            _pad: 0,
            buffer: name.as_ptr() as usize,
        };
        let bad_name: Vec<u16> = "\\\\.\\DISPLAY99".encode_utf16().collect();
        let bad_us = TestUnicodeString {
            length: (bad_name.len() * 2) as u16,
            maximum_length: (bad_name.len() * 2) as u16,
            _pad: 0,
            buffer: bad_name.as_ptr() as usize,
        };

        crate::teb::set_last_error(0x1234);
        let mut raw_count = [0xaau8; 8];
        let count_ptr = raw_count.as_mut_ptr().add(1).cast::<u32>();
        assert_eq!(
            NtGdiGetNumberOfPhysicalMonitors(null(), count_ptr),
            STATUS_INVALID_PARAMETER
        );
        assert_eq!(
            NtGdiGetNumberOfPhysicalMonitors(std::ptr::from_ref(&bad_us).cast(), count_ptr),
            STATUS_OBJECT_NAME_NOT_FOUND
        );
        assert_eq!(
            NtGdiGetNumberOfPhysicalMonitors(std::ptr::from_ref(&us).cast(), count_ptr),
            STATUS_SUCCESS
        );
        assert_eq!(count_ptr.read_unaligned(), 1);
        assert_eq!(crate::teb::last_error(), 0x1234);

        let mut got = 0u32;
        let mut mon_handle: HANDLE = null_mut();
        assert_eq!(
            NtGdiGetPhysicalMonitors(std::ptr::from_ref(&us).cast(), 0, &mut got, &mut mon_handle),
            STATUS_BUFFER_TOO_SMALL
        );
        assert_eq!(got, 1);
        assert_eq!(
            NtGdiGetPhysicalMonitors(std::ptr::from_ref(&us).cast(), 1, &mut got, &mut mon_handle),
            STATUS_SUCCESS
        );
        assert_eq!(got, 1);
        assert!(!mon_handle.is_null());

        let mut desc = [0u16; 128];
        assert_eq!(
            NtGdiGetPhysicalMonitorDescription(mon_handle, 1, desc.as_mut_ptr()),
            STATUS_BUFFER_TOO_SMALL
        );
        assert_eq!(
            NtGdiGetPhysicalMonitorDescription(mon_handle, 128, desc.as_mut_ptr()),
            STATUS_SUCCESS
        );
        let desc_len = desc.iter().position(|&c| c == 0).unwrap_or(0);
        assert!(desc_len > 0);

        // DDC/CI capabilities, timing report, VCP get/set, save.
        let mut cap_len = 0u32;
        assert_eq!(
            NtGdiDDCCIGetCapabilitiesStringLength(mon_handle, &mut cap_len),
            STATUS_SUCCESS
        );
        assert!(cap_len > 1);
        let mut cap_buf = vec![0u8; cap_len as usize];
        assert_eq!(
            NtGdiDDCCIGetCapabilitiesString(mon_handle, cap_buf.as_mut_ptr(), 1),
            STATUS_BUFFER_TOO_SMALL
        );
        assert_eq!(
            NtGdiDDCCIGetCapabilitiesString(mon_handle, cap_buf.as_mut_ptr(), cap_len),
            STATUS_SUCCESS
        );
        assert_eq!(cap_buf[cap_len as usize - 1], 0);

        let mut raw_timing = [0u8; 16];
        let timing_ptr = raw_timing.as_mut_ptr().add(1).cast::<MC_TIMING_REPORT>();
        assert_eq!(NtGdiDDCCIGetTimingReport(mon_handle, timing_ptr), STATUS_SUCCESS);
        let report = timing_ptr.read_unaligned();
        let v_hz = report.dw_vertical_frequency_in_hz;
        assert!(v_hz >= 30);

        // VCP code 0x10 = brightness (0..100).
        let mut vct = 0u32;
        let mut cur = 0u32;
        let mut max = 0u32;
        assert_eq!(
            NtGdiDDCCIGetVCPFeature(mon_handle, 0x10, &mut vct, &mut cur, &mut max),
            STATUS_SUCCESS
        );
        assert_eq!(max, 100);
        assert_eq!(NtGdiDDCCISetVCPFeature(mon_handle, 0x10, 77), STATUS_SUCCESS);
        assert_eq!(
            NtGdiDDCCIGetVCPFeature(mon_handle, 0x10, null_mut(), &mut cur, null_mut()),
            STATUS_SUCCESS
        );
        assert_eq!(cur, 77);
        assert_eq!(
            NtGdiDDCCISetVCPFeature(mon_handle, 0x100, 10),
            STATUS_INVALID_PARAMETER
        );

        // Destroy via verified NtGdiDestroyPhysicalMonitor and confirm stale handle fails.
        assert_eq!(NtGdiDestroyPhysicalMonitor(mon_handle), STATUS_SUCCESS);
        assert_eq!(
            NtGdiGetPhysicalMonitorDescription(mon_handle, 128, desc.as_mut_ptr()),
            STATUS_INVALID_HANDLE
        );
        assert_eq!(
            NtGdiDDCCIGetVCPFeature(mon_handle, 0x10, null_mut(), &mut cur, null_mut()),
            STATUS_INVALID_HANDLE
        );
        assert_eq!(crate::teb::last_error(), 0x1234);
    }
}

#[test]
fn dc_caps_width_mono_layout_transform_enum_and_stock_attributes() {
    unsafe {
        assert_eq!(NtGdiInit(), TRUE);
        assert!(NtGdiDdQueryVisRgnUniqueness() >= 1);

        let dc = gdi32::CreateCompatibleDC(0);
        assert_ne!(dc, 0);

        // Unaligned DEVCAPS matches GetDeviceCaps.
        let mut caps_buf = [0x55u8; 150];
        let caps_ptr = caps_buf.as_mut_ptr().add(1).cast::<DevCaps>();
        assert_eq!(NtGdiGetDeviceCapsAll(0, caps_ptr), FALSE);
        assert_eq!(NtGdiGetDeviceCapsAll(dc, null_mut()), FALSE);
        assert_eq!(NtGdiGetDeviceCapsAll(dc, caps_ptr), TRUE);
        let caps = caps_ptr.read_unaligned();
        assert_eq!(caps.ul_version, gdi32::GetDeviceCaps(dc, 0) as u32);
        assert_eq!(caps.ul_horz_res, gdi32::GetDeviceCaps(dc, 8) as u32);
        assert_eq!(caps.ul_vert_res, gdi32::GetDeviceCaps(dc, 10) as u32);
        assert_eq!(caps.ul_bits_pixel, gdi32::GetDeviceCaps(dc, 12) as u32);
        assert_eq!(caps.ul_log_pixels_x, gdi32::GetDeviceCaps(dc, 88) as u32);
        assert_eq!(caps_buf[0], 0x55);
        assert_eq!(caps_buf[145], 0x55);

        // Monochrome vs color bitmap and device width.
        let mono = gdi32::CreateBitmap(12, 6, 1, 1, null());
        let color = gdi32::CreateBitmap(20, 8, 1, 32, null());
        assert_eq!(NtGdiMonoBitmap(mono), TRUE);
        assert_eq!(NtGdiMonoBitmap(color), FALSE);
        assert_eq!(NtGdiMonoBitmap(dc), FALSE);
        let old_bm = gdi32::SelectObject(dc, color);
        assert_eq!(NtGdiGetDeviceWidth(dc), 20);
        assert_eq!(NtGdiGetDeviceWidth(0), 0);

        // MirrorWindowOrg, UpdateTransform, SetSizeDevice.
        assert_eq!(gdi32::SetLayout(dc, 1), 0);
        assert_eq!(NtGdiMirrorWindowOrg(dc), TRUE);
        assert_eq!(NtGdiMirrorWindowOrg(0), FALSE);
        assert_eq!(gdi32::SetLayout(dc, 0), 1);

        assert_eq!(NtGdiUpdateTransform(dc), TRUE);
        assert_eq!(NtGdiUpdateTransform(0), FALSE);
        let mut xf = XFORM {
            eM11: 2.0,
            eM12: 0.0,
            eM21: 0.0,
            eM22: 2.0,
            eDx: 3.0,
            eDy: 4.0,
        };
        assert_ne!(gdi32::SetGraphicsMode(dc, 2), 0);
        assert_eq!(gdi32::SetWorldTransform(dc, &xf), TRUE);
        assert_eq!(NtGdiUpdateTransform(dc), TRUE);
        assert_eq!(gdi32::GetWorldTransform(dc, &mut xf), TRUE);
        assert_eq!(xf.eM11, 2.0);

        assert_eq!(NtGdiSetSizeDevice(dc, 0, 100), FALSE);
        assert_eq!(NtGdiSetSizeDevice(dc, 200, 100), TRUE);
        assert_ne!(gdi32::SetMapMode(dc, 2), 0); // MM_LOMETRIC observes virtual resolution
        let mut pt = POINT { x: 100, y: -100 };
        assert_eq!(gdi32::LPtoDP(dc, &mut pt, 1), TRUE);

        // NtGdiEnumObjects (count query + unaligned fill).
        assert_eq!(NtGdiEnumObjects(0, 1, 0, null_mut()), 0);
        assert_eq!(NtGdiEnumObjects(dc, 99, 0, null_mut()), 0);
        assert_eq!(NtGdiEnumObjects(dc, 1, 0, null_mut()), 16);
        assert_eq!(NtGdiEnumObjects(dc, 2, 0, null_mut()), 22);
        let mut pen_buf = [0u8; 16 * 16 + 2];
        assert_eq!(
            NtGdiEnumObjects(dc, 1, 16 * 16, pen_buf.as_mut_ptr().add(1)),
            16
        );
        let mut brush_buf = [0u8; 22 * 16 + 2];
        assert_eq!(
            NtGdiEnumObjects(dc, 2, 22 * 16, brush_buf.as_mut_ptr().add(1)),
            22
        );
        assert_eq!(
            brush_buf.as_ptr().add(1 + 16 * 16).cast::<u32>().read_unaligned(),
            2 // BS_HATCHED
        );

        // Set/Clear bitmap and brush stock attributes protect against DeleteObject.
        assert_eq!(gdi32::SelectObject(dc, old_bm), color);
        assert_eq!(NtGdiSetBitmapAttributes(mono, 2), 0);
        assert_eq!(NtGdiSetBitmapAttributes(mono, 1), mono);
        assert_eq!(gdi32::DeleteObject(mono), TRUE);
        assert_eq!(gdi32::GetObjectType(mono), 7); // still alive because marked stock/system
        assert_eq!(NtGdiClearBitmapAttributes(mono, 1), mono);
        assert_eq!(gdi32::DeleteObject(mono), TRUE);
        assert_eq!(gdi32::GetObjectType(mono), 0);

        let brush = gdi32::CreateSolidBrush(0x00112233);
        assert_eq!(NtGdiSetBrushAttributes(brush, 1), brush);
        assert_eq!(gdi32::DeleteObject(brush), TRUE);
        assert_eq!(gdi32::GetObjectType(brush), 2);
        assert_eq!(NtGdiClearBrushAttributes(brush, 1), brush);
        assert_eq!(gdi32::DeleteObject(brush), TRUE);
        assert_eq!(gdi32::GetObjectType(brush), 0);

        assert_eq!(gdi32::DeleteObject(color), TRUE);
        assert_eq!(gdi32::DeleteDC(dc), TRUE);
    }
}

#[test]
fn icm_color_transform_and_bitmap_gamut_check() {
    unsafe {
        let dc = gdi32::CreateCompatibleDC(0);
        assert_ne!(dc, 0);

        // Minimal LOGCOLORSPACEW header (sRGB, 588 bytes).
        let mut lcs = [0u8; 588];
        lcs[0..4].copy_from_slice(&0x5053_4f43u32.to_le_bytes()); // LCS_SIGNATURE
        lcs[4..8].copy_from_slice(&0x400u32.to_le_bytes()); // lcsVersion
        lcs[8..12].copy_from_slice(&588u32.to_le_bytes()); // lcsSize
        lcs[12..16].copy_from_slice(&0x7352_4742u32.to_le_bytes()); // LCS_sRGB

        assert!(NtGdiCreateColorTransform(0, lcs.as_ptr().cast(), null(), 0, null(), 0, null(), 0).is_null());
        let xform = NtGdiCreateColorTransform(dc, lcs.as_ptr().cast(), null(), 0, null(), 0, null(), 0);
        assert!(!xform.is_null());

        // 2x1 BM_RGBTRIPLETS (0x0002) with unaligned result buffer.
        let pixels = [255u8, 0, 0, 0, 128, 255, 0, 0];
        let mut res_raw = [0xabu8; 4];
        let res_ptr = res_raw.as_mut_ptr().add(1);
        assert_eq!(
            NtGdiCheckBitmapBits(dc, xform, pixels.as_ptr(), 0x0002, 2, 1, 0, res_ptr),
            TRUE
        );
        assert_eq!(res_raw[0], 0xab);
        assert_eq!(res_raw[1], 0);
        assert_eq!(res_raw[2], 0);
        assert_eq!(res_raw[3], 0xab);

        // Wrong DC rejected.
        let dc2 = gdi32::CreateCompatibleDC(0);
        assert_eq!(NtGdiDeleteColorTransform(dc2, xform), FALSE);
        assert_eq!(NtGdiDeleteColorTransform(dc, xform), TRUE);
        assert_eq!(NtGdiDeleteColorTransform(dc, xform), FALSE);
        assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_HANDLE);

        assert_eq!(gdi32::DeleteDC(dc2), TRUE);
        assert_eq!(gdi32::DeleteDC(dc), TRUE);
    }
}

#[test]
fn halftone_format_and_mask_palettes() {
    unsafe {
        assert_eq!(NtGdiHT_Get8BPPFormatPalette(null_mut(), 10000, 10000, 10000), 256);
        let mut raw = [0xeeu8; 256 * 4 + 2];
        let ptr = raw.as_mut_ptr().add(1);
        assert_eq!(NtGdiHT_Get8BPPFormatPalette(ptr, 20000, 20000, 20000), 256);
        assert_eq!(raw[0], 0xee);
        assert_eq!(raw[256 * 4 + 1], 0xee);
        // Entry 0 is black, entry 255 is white.
        assert_eq!(ptr.cast::<[u8; 4]>().read_unaligned(), [0, 0, 0, 0]);
        assert_eq!(
            ptr.add(255 * 4).cast::<[u8; 4]>().read_unaligned(),
            [255, 255, 255, 0]
        );

        // Mask palette modes: Use8BPPMaskPal=FALSE -> 256, mask=0 -> 256 gray, mask=1 -> 125, mask=2 -> 216,
        // custom 4x4x2 = (4<<5)|(4<<2)|2 = 0x92 -> 32, invalid zero channel -> 0.
        assert_eq!(NtGdiHT_Get8BPPMaskPalette(null_mut(), FALSE, 1, 10000, 10000, 10000), 256);
        assert_eq!(NtGdiHT_Get8BPPMaskPalette(null_mut(), TRUE, 0, 10000, 10000, 10000), 256);
        assert_eq!(NtGdiHT_Get8BPPMaskPalette(null_mut(), TRUE, 1, 10000, 10000, 10000), 125);
        assert_eq!(NtGdiHT_Get8BPPMaskPalette(null_mut(), TRUE, 2, 10000, 10000, 10000), 216);
        assert_eq!(NtGdiHT_Get8BPPMaskPalette(null_mut(), TRUE, 0x92, 10000, 10000, 10000), 32);
        assert_eq!(NtGdiHT_Get8BPPMaskPalette(null_mut(), TRUE, 0x20, 10000, 10000, 10000), 0);

        let mut mask_pal = [0u8; 32 * 4];
        assert_eq!(
            NtGdiHT_Get8BPPMaskPalette(mask_pal.as_mut_ptr(), TRUE, 0x92, 10000, 10000, 10000),
            32
        );
        // First CMY entry is (0,0,0) -> RGB (255,255,255); last is max CMY -> RGB (0,0,0).
        assert_eq!(&mask_pal[0..4], &[255, 255, 255, 0]);
        assert_eq!(&mask_pal[31 * 4..32 * 4], &[0, 0, 0, 0]);
    }
}

#[test]
fn ddi_brushobj_xlate_glyphset_gradient_plgblt_cliplines_and_strobj() {
    unsafe {
        // BRUSHOBJ lifecycle.
        let mut brush_raw = [0u8; 32];
        let pbo = brush_raw.as_mut_ptr().add(1);
        pbo.cast::<u32>().write_unaligned(0x00aabbcc);
        assert_eq!(NtGdiBRUSHOBJ_ulGetBrushColor(pbo), 0x00aabbcc);
        assert!(NtGdiBRUSHOBJ_pvGetRbrush(pbo).is_null());
        let rbrush = NtGdiBRUSHOBJ_pvAllocRbrush(pbo, 64);
        assert!(!rbrush.is_null());
        assert_eq!(NtGdiBRUSHOBJ_pvGetRbrush(pbo), rbrush);
        assert_eq!(NtGdiBRUSHOBJ_DeleteRbrush(pbo, null_mut()), TRUE);
        assert!(NtGdiBRUSHOBJ_pvGetRbrush(pbo).is_null());
        assert_eq!(NtGdiBRUSHOBJ_DeleteRbrush(pbo, null_mut()), FALSE);

        // XLATEOBJ_cGetPalette (table + RGB bitfields).
        let pal_entries = [0x112233u32, 0x445566, 0x778899];
        let mut xlo = [0u8; 24];
        xlo[4..8].copy_from_slice(&2u32.to_le_bytes()); // XO_TABLE
        xlo[8..10].copy_from_slice(&1u16.to_le_bytes()); // PAL_INDEXED
        xlo[10..12].copy_from_slice(&4u16.to_le_bytes()); // PAL_RGB
        xlo[12..16].copy_from_slice(&3u32.to_le_bytes());
        xlo[16..24].copy_from_slice(&(pal_entries.as_ptr() as usize).to_le_bytes());
        assert_eq!(NtGdiXLATEOBJ_cGetPalette(xlo.as_ptr(), 1, 0, null_mut()), 3);
        let mut out_pal = [0u32; 3];
        assert_eq!(NtGdiXLATEOBJ_cGetPalette(xlo.as_ptr(), 1, 3, out_pal.as_mut_ptr()), 3);
        assert_eq!(out_pal, pal_entries);
        let mut masks = [0u32; 3];
        assert_eq!(NtGdiXLATEOBJ_cGetPalette(xlo.as_ptr(), 5, 3, masks.as_mut_ptr()), 3);
        assert_eq!(masks, [0x0000_00ff, 0x0000_ff00, 0x00ff_0000]);

        // EngComputeGlyphSet for ASCII 'A'..'E', cache dedup, and >1024 distinct eviction.
        let gs = NtGdiEngComputeGlyphSet(1252, b'A' as i32, 5);
        assert!(!gs.is_null());
        assert_eq!(gs.add(8).cast::<u32>().read_unaligned(), 5);
        assert_eq!(gs.add(12).cast::<u32>().read_unaligned(), 1);
        assert_eq!(gs.add(16).cast::<u16>().read_unaligned(), b'A' as u16);
        assert_eq!(gs.add(18).cast::<u16>().read_unaligned(), 5);
        assert_eq!(NtGdiEngComputeGlyphSet(1252, b'A' as i32, 5), gs);
        for first in 32..96 {
            for count in 1..=18 {
                let p = NtGdiEngComputeGlyphSet(1252, first, count);
                assert!(!p.is_null());
                assert_eq!(p.add(8).cast::<u32>().read_unaligned(), count as u32);
            }
        }

        // EngGradientFill + EngPlgBlt on real locked EngCreateBitmap surfaces.
        let mut dst_bits = [0u32; 16];
        let h_dst = NtGdiEngCreateBitmap(SIZE { cx: 4, cy: 4 }, 16, 6, 1, dst_bits.as_mut_ptr().cast());
        let p_dst = NtGdiEngLockSurface(h_dst);
        assert!(!p_dst.is_null());

        #[repr(C)]
        struct Tv { x: i32, y: i32, r: u16, g: u16, b: u16, a: u16 }
        let verts = [
            Tv { x: 0, y: 0, r: 0, g: 0, b: 0, a: 0 },
            Tv { x: 4, y: 4, r: 0xff00, g: 0, b: 0, a: 0 },
        ];
        let rect_mesh = [0u32, 1u32];
        let extents = [0i32, 0, 4, 4];
        assert_eq!(
            NtGdiEngGradientFill(
                p_dst,
                null(),
                null(),
                verts.as_ptr().cast(),
                2,
                rect_mesh.as_ptr().cast(),
                1,
                extents.as_ptr().cast(),
                null(),
                0, // GRADIENT_FILL_RECT_H
            ),
            TRUE
        );
        assert_eq!(dst_bits[0], 0);
        assert!(dst_bits[3] > dst_bits[1]);

        let mut src_bits = [0x00112233u32, 0x00445566, 0x00778899, 0x00aabbcc];
        let h_src = NtGdiEngCreateBitmap(SIZE { cx: 2, cy: 2 }, 8, 6, 1, src_bits.as_mut_ptr().cast());
        let p_src = NtGdiEngLockSurface(h_src);
        let plg_pts = [0i32, 0, 4 * 16, 0, 0, 4 * 16]; // 2x scale parallelogram
        let src_rect = [0i32, 0, 2, 2];
        assert_eq!(
            NtGdiEngPlgBlt(
                p_dst,
                p_src,
                null(),
                null(),
                null(),
                null(),
                null(),
                plg_pts.as_ptr().cast(),
                src_rect.as_ptr().cast(),
                null(),
                3, // COLORONCOLOR
            ),
            TRUE
        );
        assert_eq!(dst_bits[0], 0x00112233);
        assert_eq!(dst_bits[3], 0x00445566);
        assert_eq!(dst_bits[15], 0x00aabbcc);

        // PATHOBJ clip-line enumeration against CLIPOBJ.
        let clip = NtGdiEngCreateClip();
        assert!(!clip.is_null());
        clip.add(4).cast::<[i32; 4]>().write_unaligned([1, 1, 3, 3]);
        clip.add(20).write(1); // DC_RECT
        let path = NtGdiCLIPOBJ_ppoGetPath(clip);
        assert!(!path.is_null());
        NtGdiPATHOBJ_vEnumStartClipLines(path, clip, p_dst, null());
        let mut cl_buf = [0u8; 32];
        let mut count = 0u32;
        loop {
            let more = NtGdiPATHOBJ_bEnumClipLines(path, 32, cl_buf.as_mut_ptr());
            let run_count = cl_buf.as_ptr().add(20).cast::<u32>().read_unaligned();
            if run_count > 0 {
                count += 1;
            }
            if more == FALSE {
                break;
            }
        }
        assert_eq!(count, 4);
        // Post-exhaustion call observes reclaimed state and returns FALSE with zeroed run count.
        assert_eq!(NtGdiPATHOBJ_bEnumClipLines(path, 32, cl_buf.as_mut_ptr()), FALSE);
        assert_eq!(cl_buf.as_ptr().add(20).cast::<u32>().read_unaligned(), 0);
        NtGdiEngDeletePath(path);
        NtGdiEngDeleteClip(clip);

        NtGdiEngUnlockSurface(p_src);
        NtGdiEngDeleteSurface(h_src);
        NtGdiEngUnlockSurface(p_dst);
        NtGdiEngDeleteSurface(h_dst);

        // STROBJ enumeration, code page, and advance widths.
        let wide: [u16; 3] = [b'H' as u16, b'i' as u16, b'!' as u16];
        let mut strobj = [0u8; 48];
        strobj[0..4].copy_from_slice(&3u32.to_le_bytes()); // cGlyphs
        strobj[8..12].copy_from_slice(&8u32.to_le_bytes()); // ulCharInc
        strobj[12..28].copy_from_slice(&[10i32, 20, 34, 32].map(i32::to_le_bytes).concat());
        strobj[40..48].copy_from_slice(&(wide.as_ptr() as usize).to_le_bytes());
        assert_ne!(NtGdiSTROBJ_dwGetCodePage(strobj.as_ptr()), 0);

        // NtGdiSTROBJ_bEnum must reject pgp == NULL (cannot fabricate GLYPHDEF*).
        NtGdiSTROBJ_vEnumStart(strobj.as_mut_ptr());
        let mut n_glyphs = 99u32;
        let mut gp_ptr: *mut u8 = null_mut();
        assert_eq!(NtGdiSTROBJ_bEnum(strobj.as_mut_ptr(), &mut n_glyphs, &mut gp_ptr), -1);

        // NtGdiSTROBJ_bEnumPositionsOnly synthesizes positions into pointer-stable buffers.
        NtGdiSTROBJ_vEnumStart(strobj.as_mut_ptr());
        assert_eq!(
            NtGdiSTROBJ_bEnumPositionsOnly(strobj.as_mut_ptr(), &mut n_glyphs, &mut gp_ptr),
            FALSE
        );
        assert_eq!(n_glyphs, 3);
        assert!(!gp_ptr.is_null());
        assert_eq!(gp_ptr.cast::<u32>().read_unaligned(), b'H' as u32);
        assert_eq!(gp_ptr.add(24 + 16).cast::<i32>().read_unaligned(), 18);
        let first_synth = gp_ptr;

        // Re-enumerating positions does not mutate or alias the previous buffer.
        let wide2: [u16; 3] = [b'X' as u16, b'Y' as u16, b'Z' as u16];
        strobj[40..48].copy_from_slice(&(wide2.as_ptr() as usize).to_le_bytes());
        NtGdiSTROBJ_vEnumStart(strobj.as_mut_ptr());
        assert_eq!(
            NtGdiSTROBJ_bEnumPositionsOnly(strobj.as_mut_ptr(), &mut n_glyphs, &mut gp_ptr),
            FALSE
        );
        assert_eq!(n_glyphs, 3);
        assert_ne!(gp_ptr, first_synth);
        assert_eq!(first_synth.cast::<u32>().read_unaligned(), b'H' as u32);
        assert_eq!(gp_ptr.cast::<u32>().read_unaligned(), b'X' as u32);

        // NtGdiSTROBJ_bEnum rejects pgp entries with NULL pgdf and succeeds with valid pgdf.
        #[repr(C)]
        #[derive(Clone, Copy)]
        struct TestGlyphPos {
            hg: u32,
            _pad: u32,
            pgdf: usize,
            x: i32,
            y: i32,
        }
        let dummy_gdf: [u8; 16] = [0; 16];
        let mut gp_arr = [
            TestGlyphPos { hg: b'A' as u32, _pad: 0, pgdf: dummy_gdf.as_ptr() as usize, x: 10, y: 20 },
            TestGlyphPos { hg: b'B' as u32, _pad: 0, pgdf: 0, x: 18, y: 20 },
            TestGlyphPos { hg: b'C' as u32, _pad: 0, pgdf: dummy_gdf.as_ptr() as usize, x: 26, y: 20 },
        ];
        strobj[32..40].copy_from_slice(&(gp_arr.as_ptr() as usize).to_le_bytes());
        NtGdiSTROBJ_vEnumStart(strobj.as_mut_ptr());
        assert_eq!(NtGdiSTROBJ_bEnum(strobj.as_mut_ptr(), &mut n_glyphs, &mut gp_ptr), -1);

        gp_arr[1].pgdf = dummy_gdf.as_ptr() as usize;
        NtGdiSTROBJ_vEnumStart(strobj.as_mut_ptr());
        assert_eq!(NtGdiSTROBJ_bEnum(strobj.as_mut_ptr(), &mut n_glyphs, &mut gp_ptr), FALSE);
        assert_eq!(n_glyphs, 3);
        assert_eq!(gp_ptr, gp_arr.as_mut_ptr().cast::<u8>());
        // Exhausted call returns FALSE with 0 glyphs until vEnumStart.
        assert_eq!(NtGdiSTROBJ_bEnum(strobj.as_mut_ptr(), &mut n_glyphs, &mut gp_ptr), FALSE);
        assert_eq!(n_glyphs, 0);
        assert!(gp_ptr.is_null());

        let mut adv = [0i64; 6];
        assert_eq!(
            NtGdiSTROBJ_bGetAdvanceWidths(strobj.as_mut_ptr(), 0, 3, adv.as_mut_ptr().cast()),
            TRUE
        );
        assert_eq!(adv[0], 8i64 << 28);
        assert_eq!(adv[2], 8i64 << 28);
        assert_eq!(adv[4], 8i64 << 28);
    }
}

#[test]
fn fontobj_and_xformobj_query_real_sfnt_metrics_cmap_and_apply_transforms() {
    unsafe {
        let dc = gdi32::CreateCompatibleDC(0);
        assert_ne!(dc, 0);
        let face: Vec<u16> = "Arial\0".encode_utf16().collect();
        let font = gdi32::CreateFontW(-24, 0, 0, 0, 400, 0, 0, 0, 0, 0, 0, 0, 0, face.as_ptr());
        assert_ne!(font, 0);
        let prev = gdi32::SelectObject(dc, font);
        assert_ne!(prev, 0);

        let mut real_info = [24u32, 0, 0, 0, 0, 0];
        assert_eq!(gdi32::GetFontRealizationInfo(dc, real_info.as_mut_ptr()), TRUE);
        let inst_id = real_info[3] as usize;
        assert_ne!(inst_id, 0);

        // Build Win64 FONTOBJ (64 bytes) with iFile = inst_id, 96x96 DPI, 18pt style size.
        let mut fo = [0u8; 64];
        fo[24..32].copy_from_slice(&inst_id.to_le_bytes()); // iFile
        fo[32..36].copy_from_slice(&96i32.to_le_bytes());   // sizLogResPpi.cx
        fo[36..40].copy_from_slice(&96i32.to_le_bytes());   // sizLogResPpi.cy
        fo[40..44].copy_from_slice(&18u32.to_le_bytes());   // ulStyleSize

        // 1. NtGdiFONTOBJ_pvTrueTypeFontFile returns raw SFNT/TTC bytes.
        let mut cj_file = 0u32;
        let raw_ptr = NtGdiFONTOBJ_pvTrueTypeFontFile(fo.as_ptr(), &mut cj_file);
        assert!(!raw_ptr.is_null());
        assert!(cj_file >= 128);
        let magic = std::slice::from_raw_parts(raw_ptr.cast::<u8>(), 4);
        assert!(
            magic == b"\x00\x01\x00\x00"
                || magic == b"OTTO"
                || magic == b"ttcf"
                || magic == b"true"
        );
        assert!(NtGdiFONTOBJ_pvTrueTypeFontFile(fo.as_ptr(), null_mut()).is_null());

        // 2. NtGdiFONTOBJ_cGetAllGlyphHandles matches FONTINFO.cGlyphsSupported.
        let total_glyphs = NtGdiFONTOBJ_cGetAllGlyphHandles(fo.as_ptr(), null_mut());
        assert!(total_glyphs >= 64);
        let mut handles = vec![u32::MAX; total_glyphs as usize];
        assert_eq!(
            NtGdiFONTOBJ_cGetAllGlyphHandles(fo.as_ptr(), handles.as_mut_ptr()),
            total_glyphs
        );
        assert_eq!(handles[0], 0);
        assert_eq!(handles[1], 1);
        assert_eq!(handles[total_glyphs as usize - 1], total_glyphs - 1);

        // 3. NtGdiFONTOBJ_vGetInfo writes real FONTINFO (including partial/unaligned).
        let mut fi_raw = [0xabu8; 32];
        let fi_ptr = fi_raw.as_mut_ptr().add(1);
        NtGdiFONTOBJ_vGetInfo(fo.as_ptr(), 28, fi_ptr);
        let fi = fi_ptr.cast::<FontInfo>().read_unaligned();
        assert_eq!(fi.cj_this, 28);
        assert_eq!(fi.fl_caps, 2); // FO_OUTLINE_CAPABLE
        assert_eq!(fi.c_glyphs_supported, total_glyphs);
        assert!(fi.cj_max_glyph1 >= 16);
        assert!(fi.cj_max_glyph4 >= fi.cj_max_glyph1);
        assert!(fi.cj_max_glyph8 >= fi.cj_max_glyph4);
        assert!(fi.cj_max_glyph32 >= fi.cj_max_glyph8);
        assert_eq!(fi_raw[0], 0xab);
        assert_eq!(fi_raw[29], 0xab);

        // 4. NtGdiFONTOBJ_pfdg maps real BMP Unicode 'A' (0x0041) to a valid glyph index.
        let pfdg = NtGdiFONTOBJ_pfdg(fo.as_ptr());
        assert!(!pfdg.is_null());
        let cj_this = pfdg.cast::<u32>().read_unaligned();
        let c_supported = pfdg.add(8).cast::<u32>().read_unaligned();
        let c_runs = pfdg.add(12).cast::<u32>().read_unaligned();
        assert!(cj_this >= 16 + c_runs * 16 + c_supported * 4);
        assert!(c_runs >= 1 && c_supported >= 26);
        let mut found_a = None;
        for r in 0..c_runs as usize {
            let run = pfdg.add(16 + r * 16);
            let wc_low = run.cast::<u16>().read_unaligned();
            let count = run.add(2).cast::<u16>().read_unaligned();
            let phg = run.add(8).cast::<usize>().read_unaligned() as *const u32;
            assert!(!phg.is_null());
            if (wc_low..wc_low.saturating_add(count)).contains(&0x0041) {
                found_a = Some(phg.add((0x0041 - wc_low) as usize).read_unaligned());
                break;
            }
        }
        let gid_a = found_a.expect("BMP cmap must map U+0041");
        assert!(gid_a > 0 && gid_a < total_glyphs);

        // 5. NtGdiFONTOBJ_pxoGetXform + NtGdiXFORMOBJ_iGetXform + NtGdiXFORMOBJ_bApplyXform.
        let pxo = NtGdiFONTOBJ_pxoGetXform(fo.as_ptr());
        assert!(!pxo.is_null());
        assert_eq!(NtGdiFONTOBJ_pxoGetXform(fo.as_ptr()), pxo);
        let mut xf_buf = [0u8; 26];
        let xf_ptr = xf_buf.as_mut_ptr().add(1).cast::<XFormL>(); // unaligned
        let hint = NtGdiXFORMOBJ_iGetXform(pxo, xf_ptr);
        assert_eq!(hint, NtGdiXFORMOBJ_iGetXform(pxo, null_mut()));
        assert!(hint <= 3);
        let xf = xf_ptr.read_unaligned();
        assert!(xf.e_m11 > 0.0 && xf.e_m22 > 0.0);
        assert_eq!(xf.e_m12, 0.0);
        assert_eq!(xf.e_m21, 0.0);

        // Forward XF_LTOFX and inverse XF_INV_FXTOL round-trip.
        let pts_in: [[i32; 2]; 2] = [[1000, 500], [-2000, 1500]];
        let mut pts_fx = [[0i32; 2]; 2];
        assert_eq!(
            NtGdiXFORMOBJ_bApplyXform(pxo, 2, 2, pts_in.as_ptr().cast(), pts_fx.as_mut_ptr().cast()),
            TRUE
        );
        let mut pts_back = [[0i32; 2]; 2];
        assert_eq!(
            NtGdiXFORMOBJ_bApplyXform(pxo, 3, 2, pts_fx.as_ptr().cast(), pts_back.as_mut_ptr().cast()),
            TRUE
        );
        for i in 0..2 {
            assert!((pts_back[i][0] - pts_in[i][0]).abs() <= 8);
            assert!((pts_back[i][1] - pts_in[i][1]).abs() <= 8);
        }

        // In-place XF_LTOL + XF_INV_LTOL round-trip.
        let mut inplace = [[2048i32, -1024]];
        assert_eq!(
            NtGdiXFORMOBJ_bApplyXform(pxo, 0, 1, inplace.as_ptr().cast(), inplace.as_mut_ptr().cast()),
            TRUE
        );
        assert_eq!(
            NtGdiXFORMOBJ_bApplyXform(pxo, 1, 1, inplace.as_ptr().cast(), inplace.as_mut_ptr().cast()),
            TRUE
        );
        assert!((inplace[0][0] - 2048).abs() <= 128);
        assert!((inplace[0][1] + 1024).abs() <= 128);

        // Rotated font produces GX_GENERAL (3) transform.
        let rot_font = gdi32::CreateFontW(-24, 0, 900, 900, 400, 0, 0, 0, 0, 0, 0, 0, 0, face.as_ptr());
        assert_ne!(rot_font, 0);
        let mut fo_rot = [0u8; 64];
        fo_rot[24..32].copy_from_slice(&rot_font.to_le_bytes());
        let pxo_rot = NtGdiFONTOBJ_pxoGetXform(fo_rot.as_ptr());
        assert!(!pxo_rot.is_null());
        let mut xf_rot = XFormL::default();
        assert_eq!(NtGdiXFORMOBJ_iGetXform(pxo_rot, &mut xf_rot), 3); // GX_GENERAL
        assert_eq!(xf_rot.e_m11, 0.0);
        assert_ne!(xf_rot.e_m12, 0.0);

        // Negative validation: bogus FONTOBJ, bogus/null XFORMOBJ, invalid mode.
        let bogus_fo = [0u8; 64];
        assert!(NtGdiFONTOBJ_pxoGetXform(bogus_fo.as_ptr()).is_null());
        assert!(NtGdiFONTOBJ_pfdg(bogus_fo.as_ptr()).is_null());
        assert_eq!(NtGdiFONTOBJ_cGetAllGlyphHandles(bogus_fo.as_ptr(), null_mut()), 0);
        assert!(NtGdiFONTOBJ_pvTrueTypeFontFile(bogus_fo.as_ptr(), &mut cj_file).is_null());
        let dummy_xo = [0u8; 4];
        assert_eq!(NtGdiXFORMOBJ_iGetXform(null(), &mut xf_rot), u32::MAX);
        assert_eq!(NtGdiXFORMOBJ_iGetXform(dummy_xo.as_ptr(), &mut xf_rot), u32::MAX);
        assert_eq!(
            NtGdiXFORMOBJ_bApplyXform(pxo, 99, 1, pts_in.as_ptr().cast(), pts_back.as_mut_ptr().cast()),
            FALSE
        );
        assert_eq!(
            NtGdiXFORMOBJ_bApplyXform(dummy_xo.as_ptr(), 0, 1, pts_in.as_ptr().cast(), pts_back.as_mut_ptr().cast()),
            FALSE
        );

        assert_eq!(gdi32::SelectObject(dc, prev), font);
        assert_eq!(gdi32::DeleteObject(rot_font), TRUE);
        assert_eq!(NtGdiXFORMOBJ_iGetXform(pxo_rot, null_mut()), u32::MAX);
        assert_eq!(NtGdiXFORMOBJ_iGetXform(pxo, null_mut()), hint);
        assert_eq!(gdi32::DeleteObject(font), TRUE);
        assert_eq!(NtGdiXFORMOBJ_iGetXform(pxo, null_mut()), u32::MAX);
        assert_eq!(gdi32::DeleteDC(dc), TRUE);
    }
}

#[test]
fn fontobj_pifi_glyph_attrs_and_cgetglyphs_round_trip() {
    unsafe {
        let dc = gdi32::CreateCompatibleDC(0);
        assert_ne!(dc, 0);
        let face: Vec<u16> = "Arial\0".encode_utf16().collect();
        let font = gdi32::CreateFontW(-24, 0, 0, 0, 400, 0, 0, 0, 0, 0, 0, 0, 0, face.as_ptr());
        assert_ne!(font, 0);
        let prev = gdi32::SelectObject(dc, font);
        assert_ne!(prev, 0);

        let mut ri = [24u32, 0, 0, 0, 0, 0];
        assert_eq!(gdi32::GetFontRealizationInfo(dc, ri.as_mut_ptr()), TRUE);
        assert_ne!(ri[3], 0);

        let mut fo = [0u8; 64];
        fo[24..32].copy_from_slice(&(ri[3] as usize).to_le_bytes()); // iFile
        fo[32..36].copy_from_slice(&96i32.to_le_bytes());
        fo[36..40].copy_from_slice(&96i32.to_le_bytes());
        fo[40..44].copy_from_slice(&18u32.to_le_bytes());

        // 1. NtGdiFONTOBJ_pifi returns pointer-stable 192-byte IFIMETRICS + UTF-16 names.
        let pifi = NtGdiFONTOBJ_pifi(fo.as_ptr());
        assert!(!pifi.is_null());
        assert_eq!(NtGdiFONTOBJ_pifi(fo.as_ptr()), pifi);
        let ifi = pifi.cast::<IfiMetrics>().read_unaligned();
        assert!(ifi.cj_this as usize > std::mem::size_of::<IfiMetrics>());
        assert!(ifi.fwd_units_per_em > 0);
        assert!(ifi.fwd_win_ascender > 0);
        assert!(ifi.dpwsz_family_name as usize >= std::mem::size_of::<IfiMetrics>());
        let fam_ptr = pifi.add(ifi.dpwsz_family_name as usize).cast::<u16>();
        assert_ne!(fam_ptr.read_unaligned(), 0);
        assert!(NtGdiFONTOBJ_pifi(null()).is_null());

        // 2. NtGdiFONTOBJ_pQueryGlyphAttrs: NULL on horizontal font, real bitmask on vertical font.
        assert!(NtGdiFONTOBJ_pQueryGlyphAttrs(fo.as_ptr(), 1).is_null());
        assert!(NtGdiFONTOBJ_pQueryGlyphAttrs(fo.as_ptr(), 99).is_null());

        let mut fo_vert = fo;
        fo_vert[12..16].copy_from_slice(&0x0080_0000u32.to_le_bytes()); // FO_VERT_FACE
        let pattr = NtGdiFONTOBJ_pQueryGlyphAttrs(fo_vert.as_ptr(), 1);
        assert!(!pattr.is_null());
        assert_eq!(NtGdiFONTOBJ_pQueryGlyphAttrs(fo_vert.as_ptr(), 1), pattr);
        let attr_cj = pattr.cast::<u32>().read_unaligned();
        let attr_c = pattr.add(4).cast::<u32>().read_unaligned();
        let attr_mode = pattr.add(8).cast::<u32>().read_unaligned();
        assert_eq!(attr_mode, 1);
        assert!(attr_c >= 64);
        assert_eq!(attr_cj, 12 + attr_c.div_ceil(8));

        // Find real glyph ID for 'A' from NtGdiFONTOBJ_pfdg.
        let pfdg = NtGdiFONTOBJ_pfdg(fo.as_ptr());
        assert!(!pfdg.is_null());
        let c_runs = pfdg.add(12).cast::<u32>().read_unaligned();
        let mut gid_a = 0u32;
        for r in 0..c_runs as usize {
            let run = pfdg.add(16 + r * 16);
            let wc_low = run.cast::<u16>().read_unaligned();
            let count = run.add(2).cast::<u16>().read_unaligned();
            let phg = run.add(8).cast::<usize>().read_unaligned() as *const u32;
            if (wc_low..wc_low.saturating_add(count)).contains(&0x0041) {
                gid_a = phg.add((0x0041 - wc_low) as usize).read_unaligned();
                break;
            }
        }
        assert!(gid_a > 0 && gid_a < attr_c);
        let bit_a = (pattr.add(12 + (gid_a as usize) / 8).read() >> (7 - (gid_a % 8))) & 1;
        assert_eq!(bit_a, 1); // Latin 'A' rotates in vertical mode.

        // 3. NtGdiFONTOBJ_cGetGlyphs in FO_GLYPHBITS (1) and FO_PATHOBJ (2) modes.
        let mut raw_out = [0u8; 16];
        let out_ptr = raw_out.as_mut_ptr().add(1).cast::<*mut std::ffi::c_void>();
        assert_eq!(
            NtGdiFONTOBJ_cGetGlyphs(fo.as_ptr(), 1, 1, &gid_a, out_ptr),
            1
        );
        let pgd = out_ptr.read_unaligned().cast::<GlyphData>();
        assert!(!pgd.is_null());
        let gd = pgd.read_unaligned();
        assert_eq!(gd.hg, gid_a);
        assert!(gd.fx_d > 0);
        assert_eq!(gd.ptq_d[0], i64::from(gd.fx_d) << 32);
        assert_ne!(gd.gdf, 0);
        let pgb = gd.gdf as *const u8;
        let gb_w = pgb.add(8).cast::<i32>().read_unaligned();
        let gb_h = pgb.add(12).cast::<i32>().read_unaligned();
        assert!(gb_w > 0 && gb_h > 0);
        let gb_bytes = (gb_w as usize).div_ceil(8) * (gb_h as usize);
        let any_lit = (0..gb_bytes).any(|i| pgb.add(16 + i).read() != 0);
        assert!(any_lit);

        // FO_PATHOBJ returns a live PATHOBJ compatible with NtGdiPATHOBJ_*.
        assert_eq!(
            NtGdiFONTOBJ_cGetGlyphs(fo.as_ptr(), 2, 1, &gid_a, out_ptr),
            1
        );
        let pgd_path = out_ptr.read_unaligned().cast::<GlyphData>();
        assert!(!pgd_path.is_null());
        let gd_path = pgd_path.read_unaligned();
        assert_eq!(gd_path.hg, gid_a);
        assert_ne!(gd_path.gdf, 0);
        let ppo = gd_path.gdf as *mut u8;
        let mut bounds = [0i32; 4];
        NtGdiPATHOBJ_vGetBounds(ppo, bounds.as_mut_ptr().cast());
        assert!(bounds[2] > bounds[0] && bounds[3] > bounds[1]);
        NtGdiPATHOBJ_vEnumStart(ppo);
        let mut pd = [0u8; 16];
        let mut total_pts = 0u32;
        loop {
            let more = NtGdiPATHOBJ_bEnum(ppo, pd.as_mut_ptr());
            let cnt = pd.as_ptr().add(4).cast::<u32>().read_unaligned();
            let pts_ptr = pd.as_ptr().add(8).cast::<usize>().read_unaligned();
            if cnt > 0 {
                assert_ne!(pts_ptr, 0);
                total_pts += cnt;
            }
            if more == FALSE {
                break;
            }
        }
        assert!(total_pts >= 4);

        // Negative validation.
        let bad_hg = attr_c + 100;
        assert_eq!(NtGdiFONTOBJ_cGetGlyphs(fo.as_ptr(), 99, 1, &gid_a, out_ptr), 0);
        assert_eq!(NtGdiFONTOBJ_cGetGlyphs(fo.as_ptr(), 1, 0, &gid_a, out_ptr), 0);
        assert_eq!(NtGdiFONTOBJ_cGetGlyphs(fo.as_ptr(), 1, 1, &bad_hg, out_ptr), 0);
        assert_eq!(NtGdiFONTOBJ_cGetGlyphs(fo.as_ptr(), 1, 1, &gid_a, null_mut()), 0);

        assert_eq!(gdi32::SelectObject(dc, prev), font);
        assert_eq!(gdi32::DeleteObject(font), TRUE);
        assert_eq!(gdi32::DeleteDC(dc), TRUE);
    }
}

#[test]
fn string_bitmap_font_enum_cookie_and_initial_fonts() {
    unsafe {
        // 1. NtGdiAddInitialFonts initializes baseline system fonts.
        assert_eq!(NtGdiAddInitialFonts(), TRUE);

        // 2. NtGdiSetFontEnumeration + gdi32::SetFontEnumeration share filter state.
        let orig = NtGdiSetFontEnumeration(1);
        assert_ne!(orig, u32::MAX);
        assert_eq!(gdi32::SetFontEnumeration(0), 1);
        assert_eq!(NtGdiSetFontEnumeration(0x8000_0000), u32::MAX);
        assert_eq!(NtGdiSetFontEnumeration(orig), 0);

        // 3. NtGdiGetStringBitmapW measures and rasterizes real 1bpp text.
        let dc = gdi32::CreateCompatibleDC(0);
        assert_ne!(dc, 0);
        let face: Vec<u16> = "Arial\0".encode_utf16().collect();
        let font = gdi32::CreateFontW(-20, 0, 0, 0, 400, 0, 0, 0, 0, 0, 0, 0, 0, face.as_ptr());
        assert_ne!(font, 0);
        let prev = gdi32::SelectObject(dc, font);
        let text: Vec<u16> = "Hi".encode_utf16().collect();
        let needed = NtGdiGetStringBitmapW(dc, text.as_ptr(), text.len() as u32, null_mut(), 0);
        assert!(needed > 8);

        let mut raw = vec![0xAAu8; needed as usize + 2];
        // Short buffer fails with ERROR_INSUFFICIENT_BUFFER.
        assert_eq!(
            NtGdiGetStringBitmapW(dc, text.as_ptr(), text.len() as u32, raw.as_mut_ptr().add(1), needed - 1),
            0
        );
        assert_eq!(crate::teb::last_error(), err::ERROR_INSUFFICIENT_BUFFER);
        // Full unaligned buffer succeeds and writes lit glyph bits.
        assert_eq!(
            NtGdiGetStringBitmapW(dc, text.as_ptr(), text.len() as u32, raw.as_mut_ptr().add(1), needed),
            needed
        );
        let hdr = raw.as_ptr().add(1).cast::<StringBitmapHeader>().read_unaligned();
        assert!(hdr.ui_width > 0 && hdr.ui_height > 0);
        let bits = &raw[9..1 + needed as usize];
        assert!(bits.iter().any(|&b| b != 0));
        assert_eq!(raw[0], 0xAA);
        assert_eq!(raw[1 + needed as usize], 0xAA);

        // Negative checks.
        assert_eq!(NtGdiGetStringBitmapW(0, text.as_ptr(), 2, null_mut(), 0), 0);
        assert_eq!(NtGdiGetStringBitmapW(dc, text.as_ptr(), 0, null_mut(), 0), 0);

        // 4. NtGdiGetPublicFontTableChangeCookie increments on real font registration.
        let mut fo = [0u8; 64];
        fo[24..32].copy_from_slice(&font.to_le_bytes());
        let mut cj_file = 0u32;
        let sfnt = NtGdiFONTOBJ_pvTrueTypeFontFile(fo.as_ptr(), &mut cj_file);
        assert!(!sfnt.is_null() && cj_file >= 128);
        let cookie_before = NtGdiGetPublicFontTableChangeCookie();
        let mut num_added = 0u32;
        let mem = gdi32::AddFontMemResourceEx(sfnt.cast(), cj_file, null(), &mut num_added);
        assert_ne!(mem, 0);
        let cookie_after_add = NtGdiGetPublicFontTableChangeCookie();
        assert!(cookie_after_add > cookie_before);
        assert_eq!(gdi32::RemoveFontMemResourceEx(mem), TRUE);
        let cookie_after_rem = NtGdiGetPublicFontTableChangeCookie();
        assert!(cookie_after_rem > cookie_after_add);

        assert_eq!(gdi32::SelectObject(dc, prev), font);
        assert_eq!(gdi32::DeleteObject(font), TRUE);
        assert_eq!(gdi32::DeleteDC(dc), TRUE);
    }
}

#[test]
fn eudc_embedded_ufi_monitor_id_and_pumpdobj_round_trip() {
    unsafe {
        let dc = gdi32::CreateCompatibleDC(0);
        assert_ne!(dc, 0);
        let face: Vec<u16> = "Arial\0".encode_utf16().collect();
        let font = gdi32::CreateFontW(-20, 0, 0, 0, 400, 0, 0, 0, 0, 0, 0, 0, 0, face.as_ptr());
        assert_ne!(font, 0);
        let prev = gdi32::SelectObject(dc, font);

        // 1. EUDC enable + load/unload real SFNT file + timestamps + QueryFontAssocInfo.
        assert_eq!(NtGdiEnableEudc(FALSE), TRUE);
        assert_eq!(NtGdiQueryFontAssocInfo(dc), 0);
        assert_eq!(NtGdiEnableEudc(TRUE), TRUE);
        assert_ne!(NtGdiQueryFontAssocInfo(dc), 0);
        assert_eq!(NtGdiQueryFontAssocInfo(0), 0);

        let mut fo = [0u8; 64];
        fo[24..32].copy_from_slice(&font.to_le_bytes());
        let mut cj_file = 0u32;
        let sfnt = NtGdiFONTOBJ_pvTrueTypeFontFile(fo.as_ptr(), &mut cj_file);
        assert!(!sfnt.is_null() && cj_file >= 128);
        let sfnt_slice = std::slice::from_raw_parts(sfnt.cast::<u8>(), cj_file as usize);

        let win_path = "C:\\Windows\\Temp\\ntgdi_eudc_test.ttf";
        if let Some(host_path) = crate::path::to_host(win_path) {
            if let Some(parent) = host_path.parent() {
                let _ = std::fs::create_dir_all(parent);
            }
            if std::fs::write(&host_path, sfnt_slice).is_ok() {
                let base_w: Vec<u16> = "Arial".encode_utf16().collect();
                let path_w: Vec<u16> = win_path.encode_utf16().collect();
                let ts0 = NtGdiGetEudcTimeStampEx(null(), 0, TRUE);
                assert!(ts0 >= 1);
                assert_eq!(
                    NtGdiEudcLoadUnloadLink(
                        base_w.as_ptr(),
                        base_w.len() as u32,
                        path_w.as_ptr(),
                        path_w.len() as u32,
                        0,
                        2, // FACE_LINK
                        TRUE,
                    ),
                    TRUE
                );
                let ts1 = NtGdiGetEudcTimeStampEx(null(), 0, TRUE);
                assert!(ts1 > ts0);
                let face_ts = NtGdiGetEudcTimeStampEx(base_w.as_ptr(), base_w.len() as u32, FALSE);
                assert_eq!(face_ts, ts1);
                assert_ne!(NtGdiQueryFontAssocInfo(dc) & 0x0010, 0);

                // Negative validation on EUDC.
                assert_eq!(
                    NtGdiEudcLoadUnloadLink(null(), 0, path_w.as_ptr(), path_w.len() as u32, 0, 2, TRUE),
                    FALSE
                );
                assert_eq!(
                    NtGdiEudcLoadUnloadLink(base_w.as_ptr(), base_w.len() as u32, path_w.as_ptr(), path_w.len() as u32, -1, 2, TRUE),
                    FALSE
                );

                // Unload link and verify timestamp advances again.
                assert_eq!(
                    NtGdiEudcLoadUnloadLink(
                        base_w.as_ptr(),
                        base_w.len() as u32,
                        path_w.as_ptr(),
                        path_w.len() as u32,
                        0,
                        2,
                        FALSE,
                    ),
                    TRUE
                );
                let ts2 = NtGdiGetEudcTimeStampEx(null(), 0, TRUE);
                assert!(ts2 > ts1);
                // Double unload fails.
                assert_eq!(
                    NtGdiEudcLoadUnloadLink(
                        base_w.as_ptr(),
                        base_w.len() as u32,
                        path_w.as_ptr(),
                        path_w.len() as u32,
                        0,
                        2,
                        FALSE,
                    ),
                    FALSE
                );
                let _ = std::fs::remove_file(&host_path);
            }
        }

        // 2. NtGdiGetEmbUFI + NtGdiAddEmbFontToDC + NtGdiGetEmbedFonts + NtGdiChangeGhostFont.
        let emb_before = NtGdiGetEmbedFonts();
        let mut ufi = UniversalFontId::default();
        let mut emb_id = 0usize;
        assert_eq!(
            NtGdiGetEmbUFI(dc, &mut ufi, null_mut(), null_mut(), null_mut(), null_mut(), &mut emb_id),
            TRUE
        );
        assert_ne!(ufi.check_sum, 0);
        assert_ne!(emb_id, 0);

        let dc2 = gdi32::CreateCompatibleDC(0);
        assert_ne!(dc2, 0);
        assert_eq!(NtGdiAddEmbFontToDC(dc2, &emb_id), TRUE);
        assert!(NtGdiGetEmbedFonts() >= emb_before + 1);

        assert_eq!(NtGdiChangeGhostFont(&emb_id, TRUE), TRUE);
        let with_ghost = NtGdiGetEmbedFonts();
        assert!(with_ghost >= emb_before + 2);
        assert_eq!(NtGdiChangeGhostFont(&emb_id, FALSE), TRUE);
        assert_eq!(NtGdiGetEmbedFonts(), with_ghost - 1);
        assert_eq!(NtGdiChangeGhostFont(&emb_id, FALSE), FALSE);

        let bogus_id = 0xdead_beefusize;
        assert_eq!(NtGdiAddEmbFontToDC(dc2, &bogus_id), FALSE);
        assert_eq!(NtGdiAddEmbFontToDC(0, &emb_id), FALSE);
        assert_eq!(NtGdiChangeGhostFont(&bogus_id, TRUE), FALSE);
        assert_eq!(gdi32::DeleteDC(dc2), TRUE);

        // 3. NtGdiGetMonitorID (byte-sized buffer + unaligned output).
        let mut mon_raw = [0u8; 130];
        assert_eq!(NtGdiGetMonitorID(0, 128, mon_raw.as_mut_ptr().add(1).cast()), FALSE);
        assert_eq!(NtGdiGetMonitorID(dc, 4, mon_raw.as_mut_ptr().add(1).cast()), FALSE);
        assert_eq!(crate::teb::last_error(), err::ERROR_INSUFFICIENT_BUFFER);
        assert_eq!(NtGdiGetMonitorID(dc, 128, mon_raw.as_mut_ptr().add(1).cast()), TRUE);
        let mut mon_units = Vec::new();
        for i in 0..64 {
            let u = mon_raw.as_ptr().add(1 + i * 2).cast::<u16>().read_unaligned();
            if u == 0 {
                break;
            }
            mon_units.push(u);
        }
        let mon_str = String::from_utf16(&mon_units).unwrap();
        assert!(mon_str.starts_with("MONITOR\\"));

        // 4. NtGdiSetPUMPDOBJ per-thread store/swap/query + pbWOW64 = FALSE.
        let mut prev_h = 0usize;
        let mut wow64 = TRUE;
        assert_eq!(NtGdiSetPUMPDOBJ(0x1122_3344, TRUE, &mut prev_h, &mut wow64), TRUE);
        assert_eq!(wow64, FALSE);
        let mut queried = 0usize;
        assert_eq!(NtGdiSetPUMPDOBJ(0, FALSE, &mut queried, &mut wow64), TRUE);
        assert_eq!(queried, 0x1122_3344);
        assert_eq!(wow64, FALSE);
        assert_eq!(NtGdiSetPUMPDOBJ(0, TRUE, &mut queried, null_mut()), TRUE);
        assert_eq!(queried, 0x1122_3344);
        assert_eq!(NtGdiSetPUMPDOBJ(0, FALSE, &mut queried, null_mut()), TRUE);
        assert_eq!(queried, 0);

        assert_eq!(gdi32::SelectObject(dc, prev), font);
        assert_eq!(gdi32::DeleteObject(font), TRUE);
        assert_eq!(gdi32::DeleteDC(dc), TRUE);
    }
}
