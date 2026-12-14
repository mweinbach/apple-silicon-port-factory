use super::*;
use crate::misc::gdi32::{self, POINT, SIZE, TEXTMETRICW};
use crate::misc::win32u::{
    NtGdiCreateDIBSection, NtGdiEngCreateBitmap, NtGdiEngCreateClip, NtGdiEngCreateDeviceSurface,
    NtGdiEngDeleteClip, NtGdiEngDeleteSurface, NtGdiEngLockSurface, NtGdiEngUnlockSurface,
};
use crate::types::{FALSE, TRUE};
use std::ptr::{null, null_mut};

#[test]
fn eng_text_out_renders_opaque_glyph_and_extra_rects_with_clip_and_gray16() {
    unsafe {
        let hsurf = NtGdiEngCreateBitmap(SIZE { cx: 12, cy: 8 }, 48, 6, 1, null_mut());
        assert_ne!(hsurf, 0);
        let pso = NtGdiEngLockSurface(hsurf);
        assert!(!pso.is_null());
        let bits = pso.add(56).cast::<usize>().read_unaligned() as *const u32;
        let uniq_before = pso.add(68).cast::<u32>().read_unaligned();

        // Prepare a 1-bpp 2x2 glyph at (3, 2) with origin (0, 0):
        // row 0: 0b1000_0000 -> (3, 2)
        // row 1: 0b0100_0000 -> (4, 3)
        let mut gbits = [0u8; 18];
        gbits[8..12].copy_from_slice(&2i32.to_le_bytes());
        gbits[12..16].copy_from_slice(&2i32.to_le_bytes());
        gbits[16] = 0x80;
        gbits[17] = 0x40;
        let gdf: usize = gbits.as_ptr() as usize;

        #[repr(C)]
        struct GlyphPosRaw {
            hg: u32,
            _pad: u32,
            pgdf: usize,
            x: i32,
            y: i32,
        }
        let gp = GlyphPosRaw {
            hg: 1,
            _pad: 0,
            pgdf: (&gdf as *const usize) as usize,
            x: 3,
            y: 2,
        };
        #[repr(C)]
        struct StrObjRaw {
            c_glyphs: u32,
            fl_accel: u32,
            ul_char_inc: u32,
            rcl: [i32; 4],
            _pad: u32,
            pgp: usize,
            pwsz_org: usize,
        }
        let stro = StrObjRaw {
            c_glyphs: 1,
            fl_accel: 0,
            ul_char_inc: 0,
            rcl: [0, 0, 12, 8],
            _pad: 0,
            pgp: (&gp as *const GlyphPosRaw) as usize,
            pwsz_org: 0,
        };
        #[repr(C)]
        struct BrushRaw {
            solid_color: u32,
            _pad0: u32,
            pv_rbrush: usize,
            color_type: u32,
            _pad1: u32,
        }
        let fore = BrushRaw {
            solid_color: 0x0011_2233,
            _pad0: 0,
            pv_rbrush: 0,
            color_type: 0,
            _pad1: 0,
        };
        let bg = BrushRaw {
            solid_color: 0x0044_5566,
            _pad0: 0,
            pv_rbrush: 0,
            color_type: 0,
            _pad1: 0,
        };
        let non_solid = BrushRaw {
            solid_color: 0xFFFF_FFFF,
            _pad0: 0,
            pv_rbrush: 0,
            color_type: 0,
            _pad1: 0,
        };

        let opaque = [1i32, 1, 9, 6];
        let extra = [[2i32, 5, 7, 6], [0, 0, 0, 0]];
        let clip = NtGdiEngCreateClip();
        assert!(!clip.is_null());
        // Set DC_RECT clip [0, 0, 6, 8] to test clipping of opaque & extra rects.
        clip.add(4).cast::<[i32; 4]>().write_unaligned([0, 0, 6, 8]);
        clip.add(20).write(1); // DC_RECT

        // Negative: invalid MIX (0), non-solid foreground brush, null pso.
        assert_eq!(
            NtGdiEngTextOut(
                pso,
                (&stro as *const StrObjRaw).cast(),
                null(),
                clip,
                null(),
                null(),
                (&fore as *const BrushRaw).cast(),
                null(),
                null(),
                0,
            ),
            FALSE
        );
        assert_eq!(
            NtGdiEngTextOut(
                pso,
                (&stro as *const StrObjRaw).cast(),
                null(),
                clip,
                null(),
                null(),
                (&non_solid as *const BrushRaw).cast(),
                null(),
                null(),
                0x0d0d,
            ),
            FALSE
        );
        assert_eq!(
            NtGdiEngTextOut(
                null_mut(),
                (&stro as *const StrObjRaw).cast(),
                null(),
                clip,
                null(),
                null(),
                (&fore as *const BrushRaw).cast(),
                null(),
                null(),
                0x0d0d,
            ),
            FALSE
        );

        // Positive: render opaque, 1-bpp glyph, and extra underline rect clipped to x < 6.
        assert_eq!(
            NtGdiEngTextOut(
                pso,
                (&stro as *const StrObjRaw).cast(),
                null(),
                clip,
                extra.as_ptr().cast(),
                opaque.as_ptr().cast(),
                (&fore as *const BrushRaw).cast(),
                (&bg as *const BrushRaw).cast(),
                null(),
                0x0d0d, // R2_COPYPEN
            ),
            TRUE
        );
        assert_ne!(pso.add(68).cast::<u32>().read_unaligned(), uniq_before);
        // Inside opaque rect & clip: (1, 1) -> bg
        assert_eq!(bits.add(1 * 12 + 1).read(), 0x0044_5566);
        // Outside clip (x == 6): untouched 0
        assert_eq!(bits.add(1 * 12 + 6).read(), 0);
        // Glyph set bits at (3, 2) and (4, 3) -> fore
        assert_eq!(bits.add(2 * 12 + 3).read(), 0x0011_2233);
        assert_eq!(bits.add(3 * 12 + 4).read(), 0x0011_2233);
        // Glyph unset bit at (4, 2) -> stays bg
        assert_eq!(bits.add(2 * 12 + 4).read(), 0x0044_5566);
        // Extra rect [2, 5, 7, 6] clipped to [2, 5, 6, 6] -> fore at (5, 5), 0 at (6, 5)
        assert_eq!(bits.add(5 * 12 + 5).read(), 0x0011_2233);
        assert_eq!(bits.add(5 * 12 + 6).read(), 0);

        // Positive: FO_GRAY16 4-bpp glyph blending (alpha 8/16 on white fg over black bg).
        let mut fo = [0u8; 64];
        fo[12..16].copy_from_slice(&0x0001_0000u32.to_le_bytes()); // FO_GRAY16
        let mut g16 = [0u8; 17];
        g16[8..12].copy_from_slice(&1i32.to_le_bytes());
        g16[12..16].copy_from_slice(&1i32.to_le_bytes());
        g16[16] = 0x80; // high nibble = 8 (50% alpha)
        let gdf16: usize = g16.as_ptr() as usize;
        let gp16 = GlyphPosRaw {
            hg: 2,
            _pad: 0,
            pgdf: (&gdf16 as *const usize) as usize,
            x: 0,
            y: 0,
        };
        let stro16 = StrObjRaw {
            c_glyphs: 1,
            fl_accel: 0,
            ul_char_inc: 0,
            rcl: [0, 0, 1, 1],
            _pad: 0,
            pgp: (&gp16 as *const GlyphPosRaw) as usize,
            pwsz_org: 0,
        };
        let white = BrushRaw {
            solid_color: 0x00ff_ffff,
            _pad0: 0,
            pv_rbrush: 0,
            color_type: 0,
            _pad1: 0,
        };
        assert_eq!(
            NtGdiEngTextOut(
                pso,
                (&stro16 as *const StrObjRaw).cast(),
                fo.as_ptr(),
                null(),
                null(),
                null(),
                (&white as *const BrushRaw).cast(),
                null(),
                null(),
                0x0d0d,
            ),
            TRUE
        );
        let blended = bits.add(0).read();
        assert_eq!(blended & 0xff, 0x80);
        assert_eq!((blended >> 8) & 0xff, 0x80);
        assert_eq!((blended >> 16) & 0xff, 0x80);

        NtGdiEngDeleteClip(clip);
        NtGdiEngUnlockSurface(pso);
        assert_eq!(NtGdiEngDeleteSurface(hsurf), TRUE);
    }
}

#[test]
fn eng_mark_banding_surface_and_printer_banding_syscalls() {
    use crate::misc::winspool_drv::state::DEFAULT_PRINTER_NAME;
    unsafe {
        // EngMarkBandingSurface accepts EngCreateBitmap STYPE_BITMAP, rejects device/invalid.
        assert_eq!(NtGdiEngMarkBandingSurface(0), FALSE);
        assert_eq!(NtGdiEngMarkBandingSurface(0xdead_beef), FALSE);
        let dev_surf = NtGdiEngCreateDeviceSurface(0x1234, SIZE { cx: 8, cy: 8 }, 6);
        assert_ne!(dev_surf, 0);
        assert_eq!(NtGdiEngMarkBandingSurface(dev_surf), FALSE);
        assert_eq!(NtGdiEngDeleteSurface(dev_surf), TRUE);

        let bmp_surf = NtGdiEngCreateBitmap(SIZE { cx: 8, cy: 8 }, 32, 6, 1, null_mut());
        assert_ne!(bmp_surf, 0);
        assert!(!super::super::gdi_ext::engine::is_banding_surface(bmp_surf));
        assert_eq!(NtGdiEngMarkBandingSurface(bmp_surf), TRUE);
        assert!(super::super::gdi_ext::engine::is_banding_surface(bmp_surf));
        assert_eq!(NtGdiEngDeleteSurface(bmp_surf), TRUE);
        assert_eq!(NtGdiEngMarkBandingSurface(bmp_surf), FALSE);

        // Virtual printer DC banding & per-band info.
        let mem_dc = gdi32::CreateCompatibleDC(0);
        let mut pbi = PerBandInfo::default();
        assert_eq!(NtGdiGetPerBandInfo(mem_dc, &mut pbi), u32::MAX);
        let mut pt = POINT::default();
        let mut sz = SIZE::default();
        assert_eq!(NtGdiDoBanding(mem_dc, TRUE, &mut pt, &mut sz), FALSE);
        assert_eq!(gdi32::DeleteDC(mem_dc), TRUE);

        let device: Vec<u16> = DEFAULT_PRINTER_NAME.encode_utf16().chain([0]).collect();
        let prn_dc = gdi32::CreateDCW(null(), device.as_ptr(), null(), null());
        assert_ne!(prn_dc, 0);

        // Unaligned PERBANDINFO output succeeds on printer DC.
        let mut raw_pbi = [0u8; 25];
        let pbi_ptr = raw_pbi.as_mut_ptr().add(1).cast::<PerBandInfo>();
        assert_eq!(NtGdiGetPerBandInfo(prn_dc, pbi_ptr), 1);
        let info = pbi_ptr.read_unaligned();
        assert_eq!(info.b_repeat_this_band, FALSE);
        assert!(info.szl_band.cx > 0 && info.szl_band.cy > 0);
        assert_eq!(info.ul_horz_res, info.szl_band.cx as u32);
        assert_eq!(info.ul_vert_res, info.szl_band.cy as u32);

        // DoBanding fails before StartDoc.
        assert_eq!(NtGdiDoBanding(prn_dc, TRUE, &mut pt, &mut sz), FALSE);

        // Start a virtual print job and run a complete single-band cycle.
        let mut doc_info = [40usize, 0, 0, 0, 0];
        let job_id = gdi32::StartDocW(prn_dc, doc_info.as_mut_ptr().cast());
        assert!(job_id > 0);
        assert_eq!(NtGdiDoBanding(prn_dc, TRUE, &mut pt, &mut sz), TRUE);
        assert_eq!(pt, POINT { x: 0, y: 0 });
        assert_eq!(sz, info.szl_band);
        assert_eq!(NtGdiDoBanding(prn_dc, FALSE, &mut pt, &mut sz), TRUE);
        assert_eq!(pt, POINT { x: -1, y: -1 });
        assert_eq!(sz, SIZE { cx: 0, cy: 0 });
        assert!(gdi32::EndDoc(prn_dc) > 0);
        assert_eq!(gdi32::DeleteDC(prn_dc), TRUE);
    }
}

#[test]
fn color_correct_palette_bitmap_color_space_and_make_info_dc() {
    use crate::misc::winspool_drv::state::DEFAULT_PRINTER_NAME;
    unsafe {
        // 1. NtGdiColorCorrectPalette query & set + validation.
        let dc = gdi32::CreateCompatibleDC(0);
        let mut logpal = [0u32; 4];
        logpal[0] = (3u32 << 16) | 0x300;
        logpal[1] = 0x0011_2233;
        logpal[2] = 0x0044_5566;
        logpal[3] = 0x0077_8899;
        let pal = gdi32::CreatePalette(logpal.as_ptr().cast());
        assert_ne!(pal, 0);

        let mut buf = [0u8; 13];
        let entries = buf.as_mut_ptr().add(1); // unaligned
        assert_eq!(NtGdiColorCorrectPalette(dc, pal, 0, 2, entries, 0), 2);
        assert_eq!(entries.cast::<u32>().read_unaligned(), 0x0011_2233);
        assert_eq!(entries.add(4).cast::<u32>().read_unaligned(), 0x0044_5566);

        // Update entries 1..3 via ColorPaletteSet (1).
        entries.cast::<u32>().write_unaligned(0x00aa_bbcc);
        entries.add(4).cast::<u32>().write_unaligned(0x00dd_eeff);
        assert_eq!(NtGdiColorCorrectPalette(dc, pal, 1, 2, entries, 1), 2);
        let mut check = [0u32; 3];
        assert_eq!(gdi32::GetPaletteEntries(pal, 0, 3, check.as_mut_ptr().cast()), 3);
        assert_eq!(check, [0x0011_2233, 0x00aa_bbcc, 0x00dd_eeff]);

        // Negative: invalid command, out-of-range, stock palette mutation, invalid DC.
        assert_eq!(NtGdiColorCorrectPalette(dc, pal, 0, 1, entries, 2), 0);
        assert_eq!(NtGdiColorCorrectPalette(dc, pal, 2, 2, entries, 0), 0);
        let stock_pal = gdi32::GetStockObject(15);
        assert_eq!(NtGdiColorCorrectPalette(dc, stock_pal, 0, 1, entries, 1), 0);
        assert_eq!(NtGdiColorCorrectPalette(0, pal, 0, 1, entries, 0), 0);
        assert_eq!(gdi32::DeleteObject(pal), TRUE);

        // 2. NtGdiGetColorSpaceforBitmap paired with NtGdiCreateDIBSection.
        let mut bmi = [0u8; 40];
        bmi[0..4].copy_from_slice(&40u32.to_le_bytes());
        bmi[4..8].copy_from_slice(&4i32.to_le_bytes());
        bmi[8..12].copy_from_slice(&(-4i32).to_le_bytes());
        bmi[12..14].copy_from_slice(&1u16.to_le_bytes());
        bmi[14..16].copy_from_slice(&32u16.to_le_bytes());
        let mut bits = null_mut();
        let cs_token = 0x7352_4742usize; // LCS_sRGB
        let dib = NtGdiCreateDIBSection(
            dc,
            null_mut(),
            0,
            bmi.as_ptr(),
            0,
            40,
            0,
            cs_token,
            &mut bits,
        );
        assert_ne!(dib, 0);
        assert_eq!(NtGdiGetColorSpaceforBitmap(dib), cs_token);
        assert_eq!(gdi32::DeleteObject(dib), TRUE);
        assert_eq!(NtGdiGetColorSpaceforBitmap(dib), 0);
        assert_eq!(NtGdiGetColorSpaceforBitmap(0), 0);

        // 3. NtGdiMakeInfoDC rejects memory DCs and permanent ICs, toggles printer DC.
        assert_eq!(NtGdiMakeInfoDC(dc, TRUE), FALSE);
        assert_eq!(NtGdiMakeInfoDC(0, TRUE), FALSE);
        assert_eq!(gdi32::DeleteDC(dc), TRUE);

        let device: Vec<u16> = DEFAULT_PRINTER_NAME.encode_utf16().chain([0]).collect();
        let ic = gdi32::CreateICW(null(), device.as_ptr(), null(), null());
        assert_ne!(ic, 0);
        assert_eq!(NtGdiMakeInfoDC(ic, TRUE), FALSE);
        assert_eq!(NtGdiMakeInfoDC(ic, FALSE), FALSE);
        assert_eq!(gdi32::DeleteDC(ic), TRUE);

        let prn = gdi32::CreateDCW(null(), device.as_ptr(), null(), null());
        assert_ne!(prn, 0);
        assert_eq!(NtGdiMakeInfoDC(prn, FALSE), FALSE);
        assert_eq!(NtGdiMakeInfoDC(prn, TRUE), TRUE);
        assert_eq!(NtGdiMakeInfoDC(prn, TRUE), FALSE);
        // Capability queries still work while in info mode; StartDocW fails.
        assert!(gdi32::GetDeviceCaps(prn, 8) > 0);
        let mut doc_info = [40usize, 0, 0, 0, 0];
        assert!(gdi32::StartDocW(prn, doc_info.as_mut_ptr().cast()) < 0);
        // Restoring leaves StartDocW functional again.
        assert_eq!(NtGdiMakeInfoDC(prn, FALSE), TRUE);
        assert_eq!(NtGdiMakeInfoDC(prn, FALSE), FALSE);
        assert!(gdi32::StartDocW(prn, doc_info.as_mut_ptr().cast()) > 0);
        assert!(gdi32::AbortDoc(prn) > 0);
        assert_eq!(gdi32::DeleteDC(prn), TRUE);
    }
}

#[test]
fn ufi_linked_remote_fonts_and_width_table_round_trip() {
    unsafe {
        let dc = gdi32::CreateCompatibleDC(0);
        assert_ne!(dc, 0);

        // 1. NtGdiGetUFI on real selected font + NtGdiQueryFonts + NtGdiGetUFIPathname.
        let mut ufi = UniversalFontId::default();
        let mut cj_dv = 99u32;
        let mut base_cs = 0u32;
        let mut fl = 0u32;
        assert_eq!(
            NtGdiGetUFI(dc, &mut ufi, null_mut(), &mut cj_dv, &mut base_cs, &mut fl),
            TRUE
        );
        assert_ne!(ufi.check_sum, 0);
        assert_eq!(base_cs, ufi.check_sum);
        assert_eq!(cj_dv, 0);

        let mut ts = 0i64;
        let total = NtGdiQueryFonts(null_mut(), 0, &mut ts);
        assert!(total >= 1);
        assert!(ts > 0);
        let mut list = vec![UniversalFontId::default(); total as usize];
        assert_eq!(NtGdiQueryFonts(list.as_mut_ptr(), total as u32, null_mut()), total);
        assert!(list.contains(&ufi));

        let mut cwc = 0u32;
        let mut num_files = 0u32;
        let mut is_mem = -1;
        let mut is_ttc = -1;
        let mut i_ttc = 99u32;
        assert_eq!(
            NtGdiGetUFIPathname(
                &ufi,
                &mut cwc,
                null_mut(),
                &mut num_files,
                0,
                &mut is_mem,
                null_mut(),
                null_mut(),
                &mut is_ttc,
                &mut i_ttc,
            ),
            TRUE
        );
        assert!(cwc >= 1);
        assert_eq!(num_files, 1);

        // 2. Linked UFIs + NtGdiAnyLinkedFonts + NtGdiForceUFIMapping.
        let links = [ufi, UniversalFontId { check_sum: 0x1234_5678, index: 1 }];
        assert_eq!(NtGdiSetLinkedUFIs(dc, links.as_ptr(), 2), TRUE);
        assert_eq!(NtGdiAnyLinkedFonts(), TRUE);
        assert_eq!(NtGdiGetLinkedUFIs(dc, null_mut(), 0), 2);
        let mut out_links = [UniversalFontId::default(); 2];
        assert_eq!(NtGdiGetLinkedUFIs(dc, out_links.as_mut_ptr(), 2), 2);
        assert_eq!(out_links, links);
        assert_eq!(NtGdiForceUFIMapping(dc, &ufi), TRUE);
        assert_eq!(
            NtGdiForceUFIMapping(dc, &UniversalFontId { check_sum: 0xDEAD_BEEF, index: 99 }),
            FALSE
        );
        assert_eq!(NtGdiForceUFIMapping(dc, null()), TRUE);
        assert_eq!(NtGdiSetLinkedUFIs(dc, null(), 0), TRUE);
        assert_eq!(NtGdiGetLinkedUFIs(dc, null_mut(), 0), 0);

        // 3. NtGdiAddRemoteFontToDC + NtGdiGetUFIPathname(view) + NtGdiUnmapMemFont + NtGdiRemoveMergeFont.
        let bogus = [0u8; 32];
        assert_eq!(NtGdiAddRemoteFontToDC(dc, bogus.as_ptr(), 32, null()), FALSE);
        // Extract real SFNT bytes from the currently realized font via GetFontRealizationInfo/GetFontFileData.
        let mut real_info = [24u32, 0, 0, 0, 0, 0];
        assert_eq!(gdi32::GetFontRealizationInfo(dc, real_info.as_mut_ptr()), TRUE);
        let mut fhdr = [0u64; 128];
        assert_eq!(
            gdi32::GetFontFileInfo(real_info[3], 0, fhdr.as_mut_ptr().cast(), 1024, null_mut()),
            TRUE
        );
        let mut sfnt = vec![0u8; fhdr[1] as usize];
        assert_eq!(
            gdi32::GetFontFileData(real_info[3], 0, 0, sfnt.as_mut_ptr(), sfnt.len()),
            TRUE
        );
        let remote_ufi = UniversalFontId { check_sum: 0x4242_1337, index: 0 };
        assert_eq!(
            NtGdiAddRemoteFontToDC(dc, sfnt.as_ptr(), sfnt.len() as u32, &remote_ufi),
            TRUE
        );
        let mut view_ptr: *mut std::ffi::c_void = null_mut();
        let mut cj_view = 0u32;
        let mut mem_flag = 0;
        assert_eq!(
            NtGdiGetUFIPathname(
                &remote_ufi,
                null_mut(),
                null_mut(),
                null_mut(),
                0,
                &mut mem_flag,
                &mut cj_view,
                (&mut view_ptr as *mut *mut std::ffi::c_void).cast(),
                null_mut(),
                null_mut(),
            ),
            TRUE
        );
        assert_eq!(mem_flag, TRUE);
        assert_eq!(cj_view as usize, sfnt.len());
        assert!(!view_ptr.is_null());
        assert_eq!(NtGdiUnmapMemFont(view_ptr), TRUE);
        assert_eq!(NtGdiUnmapMemFont(view_ptr), FALSE);
        assert_eq!(NtGdiUnmapMemFont(null_mut()), FALSE);
        assert_eq!(NtGdiRemoveMergeFont(dc, &remote_ufi), TRUE);
        assert_eq!(NtGdiRemoveMergeFont(dc, &remote_ufi), FALSE);

        // 3b. NtGdiAddRemoteMMInstanceToDC with unaligned DOWNLOADDESIGNVECTOR.
        let mut ddv_raw = [0u8; 29]; // 1-byte misalignment + 24 bytes (8 ufi + 8 hdr + 2 axes)
        let ddv = ddv_raw.as_mut_ptr().add(1);
        ddv.cast::<UniversalFontId>().write_unaligned(ufi);
        ddv.add(8).cast::<u32>().write_unaligned(0x0800_7664); // STAMP_DESIGNVECTOR
        ddv.add(12).cast::<u32>().write_unaligned(2); // 2 axes
        ddv.add(16).cast::<i32>().write_unaligned(400);
        ddv.add(20).cast::<i32>().write_unaligned(100);
        let before_count = NtGdiQueryFonts(null_mut(), 0, null_mut());
        assert_eq!(NtGdiAddRemoteMMInstanceToDC(dc, ddv, 24), TRUE);
        let after_count = NtGdiQueryFonts(null_mut(), 0, null_mut());
        assert!(after_count >= before_count + 1);
        // Reject invalid DC, truncated size, wrong stamp, unknown base UFI, >16 axes.
        assert_eq!(NtGdiAddRemoteMMInstanceToDC(0, ddv, 24), FALSE);
        assert_eq!(NtGdiAddRemoteMMInstanceToDC(dc, ddv, 20), FALSE); // too small for 2 axes
        assert_eq!(NtGdiAddRemoteMMInstanceToDC(dc, ddv, 12), FALSE); // < 16
        ddv.add(8).cast::<u32>().write_unaligned(0x1234_5678); // bad stamp
        assert_eq!(NtGdiAddRemoteMMInstanceToDC(dc, ddv, 24), FALSE);
        ddv.add(8).cast::<u32>().write_unaligned(0x0800_7664);
        ddv.add(12).cast::<u32>().write_unaligned(17); // > MM_MAX_NUMAXES
        assert_eq!(NtGdiAddRemoteMMInstanceToDC(dc, ddv, 24), FALSE);
        ddv.add(12).cast::<u32>().write_unaligned(1);
        ddv.cast::<UniversalFontId>()
            .write_unaligned(UniversalFontId { check_sum: 0xDEAD_C0DE, index: 77 });
        assert_eq!(NtGdiAddRemoteMMInstanceToDC(dc, ddv, 20), FALSE);

        // 4. NtGdiGetWidthTable matches GetCharWidth32W & TEXTMETRICW.
        let chars = [b'A' as u16, b'W' as u16, b' ' as u16];
        let mut widths = [0u16; 3];
        let mut wd = WidthData::default();
        let mut fl_info = 0u32;
        assert_eq!(
            NtGdiGetWidthTable(
                dc,
                0,
                chars.as_ptr(),
                chars.len() as u32,
                widths.as_mut_ptr(),
                &mut wd,
                &mut fl_info,
            ),
            TRUE
        );
        let mut expected_a = 0i32;
        assert_eq!(gdi32::GetCharWidth32W(dc, b'A' as u32, b'A' as u32, &mut expected_a), TRUE);
        assert_eq!(widths[0], expected_a as u16);
        let mut tm = TEXTMETRICW::default();
        assert_eq!(gdi32::GetTextMetricsW(dc, &mut tm), TRUE);
        assert_eq!(wd.s_height, tm.tmHeight as u16);
        assert_ne!(fl_info & 1, 0);

        // Negative checks.
        assert_eq!(NtGdiGetWidthTable(0, 0, chars.as_ptr(), 3, widths.as_mut_ptr(), &mut wd, &mut fl_info), FALSE);
        assert_eq!(NtGdiGetLinkedUFIs(0, null_mut(), 0), -1);
        assert_eq!(NtGdiGetLinkedUFIs(dc, null_mut(), -1), -1);
        assert_eq!(NtGdiGetUFI(0, &mut ufi, null_mut(), null_mut(), null_mut(), null_mut()), FALSE);

        assert_eq!(gdi32::DeleteDC(dc), TRUE);
    }
}
