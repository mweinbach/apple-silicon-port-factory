use super::*;
use std::ptr::{null, null_mut};

/// Check both the Rust signature and the actual export pointer.
macro_rules! bound {
    ($name:ident($($arg:ty),* $(,)?) -> $ret:ty) => {{
        let expected: unsafe extern "win64" fn($($arg),*) -> $ret = $name;
        assert_eq!(
            crate::lookup("win32u.dll", stringify!($name)),
            Some(expected as *const ()),
            "wrong registration for {}",
            stringify!($name)
        );
    }};
}

#[test]
fn bitmap_bits_and_dimensions_use_distinct_storage() {
    bound!(NtGdiGetBitmapBits(usize, i32, *mut u8) -> i32);
    bound!(NtGdiGetBitmapDimension(usize, *mut GdiSize) -> BOOL);
    bound!(NtGdiSetBitmapDimension(usize, i32, i32, *mut GdiSize) -> BOOL);
    unsafe {
        let dc = NtGdiCreateCompatibleDC(0);
        assert_ne!(dc, 0);
        assert_eq!(NtGdiCreateCompatibleBitmap(dc, 0, 11), 0);
        assert_eq!(NtGdiCreateCompatibleBitmap(dc, 11, 0), 0);
        assert_eq!(NtGdiCreateBitmap(0, 4, 1, 8, null()), 0);
        assert_eq!(NtGdiCreateBitmap(4, 0, 1, 8, null()), 0);
        assert_eq!(NtGdiDeleteObjectApp(dc), TRUE);
        let pixels = [0xab, 0x80, 0x34, 0x00];
        let bitmap = NtGdiCreateBitmap(9, 2, 1, 1, pixels.as_ptr());
        assert_ne!(bitmap, 0);
        let mut buf = [0xccu8; 10];
        let ptr = buf.as_mut_ptr().add(1);
        assert_eq!(NtGdiGetBitmapBits(bitmap, 0, null_mut()), 4);
        assert_eq!(NtGdiGetBitmapBits(bitmap, 3, ptr), 3);
        assert_eq!(&buf[..5], &[0xcc, 0xab, 0x80, 0x34, 0xcc]);
        assert_eq!(NtGdiGetBitmapBits(bitmap, -1, ptr), 4);
        assert_eq!(&buf[1..5], &pixels);
        let out = ptr.cast::<GdiSize>();
        assert_eq!(NtGdiSetBitmapDimension(bitmap, -7, 1234, out), TRUE);
        let prev = out.read_unaligned();
        assert_eq!((prev.cx, prev.cy), (0, 0));
        assert_eq!(NtGdiGetBitmapDimension(bitmap, out), TRUE);
        let size = out.read_unaligned();
        assert_eq!((size.cx, size.cy), (-7, 1234));
        assert_eq!((buf[0], buf[9]), (0xcc, 0xcc));
        assert_eq!(NtGdiGetBitmapDimension(bitmap, null_mut()), FALSE);
        assert_eq!(NtGdiDeleteObjectApp(bitmap), TRUE);
        assert_eq!(NtGdiGetBitmapBits(bitmap, 4, ptr), 0);
        assert_eq!(NtGdiSetBitmapDimension(bitmap, 0, 0, null_mut()), FALSE);
        assert_eq!(NtGdiGetBitmapDimension(bitmap, out), FALSE);
    }
}

#[test]
fn selected_objects_clip_and_brush_origin_follow_saved_dc() {
    bound!(NtGdiSaveDC(usize) -> i32);
    bound!(NtGdiRestoreDC(usize, i32) -> BOOL);
    bound!(NtGdiGetDCObject(usize, u32) -> usize);
    bound!(NtGdiSetBrushOrg(usize, i32, i32, *mut GdiPoint) -> BOOL);
    bound!(NtGdiOffsetClipRgn(usize, i32, i32) -> i32);
    bound!(NtGdiPtVisible(usize, i32, i32) -> BOOL);
    bound!(NtGdiRectVisible(usize, *const GdiRect) -> BOOL);
    unsafe {
        let dc = NtGdiCreateCompatibleDC(0);
        let bitmap = NtGdiCreateCompatibleBitmap(dc, 9, 8);
        let clip = NtGdiCreateRectRgn(0, 1, 3, 6);
        let old = NtGdiSelectBitmap(dc, bitmap);
        assert_ne!(old, 0);
        assert_eq!(NtGdiGetDCObject(dc, 0x050000), bitmap);
        assert_eq!(NtGdiGetDCObject(dc, 7), 0); // OBJ_BITMAP is not NTGDI_OBJ_SURF
        assert_eq!(NtGdiGetDCObject(dc, 0x090000), 0);
        assert_eq!(
            NtGdiGetDCObject(dc, 0x500000),
            gdi32::GetCurrentObject(dc, 1)
        );
        assert_eq!(NtGdiExtSelectClipRgn(dc, clip, 5), 2);
        assert_eq!(NtGdiSetBrushOrg(dc, -2, 5, null_mut()), TRUE);
        assert_eq!(NtGdiSaveDC(dc), 1);
        let mut data = [0u8; 17];
        let pt = data.as_mut_ptr().add(1).cast::<GdiPoint>();
        assert_eq!(NtGdiSetBrushOrg(dc, 32, 100, pt), TRUE);
        assert_eq!(pt.read_unaligned(), GdiPoint { x: -2, y: 5 });
        let rect = pt.cast::<GdiRect>();
        rect.write_unaligned(GdiRect {
            left: 0,
            top: 0,
            right: 2,
            bottom: 2,
        });
        assert_eq!(NtGdiOffsetClipRgn(dc, 4, 0), 2);
        assert_eq!(NtGdiPtVisible(dc, 1, 1), FALSE);
        assert_eq!(NtGdiPtVisible(dc, 4, 1), TRUE);
        assert_eq!(NtGdiRectVisible(dc, rect), FALSE);
        assert_eq!(NtGdiRestoreDC(dc, -2), FALSE);
        assert_eq!(NtGdiRestoreDC(dc, -1), TRUE);
        assert_eq!(NtGdiRestoreDC(dc, -1), FALSE);
        assert_eq!(NtGdiPtVisible(dc, 1, 1), TRUE);
        assert_eq!(NtGdiRectVisible(dc, rect), TRUE);
        assert_eq!(NtGdiRectVisible(dc, null()), FALSE);
        assert_eq!(NtGdiGetDCPoint(dc, 0, pt), TRUE);
        assert_eq!(pt.read_unaligned(), GdiPoint { x: -2, y: 5 });
        assert_eq!(NtGdiMoveTo(dc, 8, 2, null_mut()), TRUE);
        assert_eq!(NtGdiGetDCPoint(dc, 1, pt), TRUE);
        assert_eq!(pt.read_unaligned(), GdiPoint { x: 8, y: 2 });
        assert_eq!(NtGdiGetDCPoint(dc, 2, pt), TRUE);
        assert_eq!(pt.read_unaligned(), GdiPoint::default());
        assert_eq!(NtGdiGetDCPoint(dc, 3, pt), FALSE);
        assert_eq!(NtGdiSelectBitmap(dc, old), bitmap);
        for handle in [bitmap, clip, dc] {
            assert_eq!(NtGdiDeleteObjectApp(handle), TRUE);
        }
        assert_eq!(NtGdiSaveDC(dc), 0);
        assert_eq!(NtGdiGetDCObject(dc, 0x050000), 0);
    }
}

#[test]
fn dc_attributes_preserve_failed_outputs_and_allow_black() {
    unsafe {
        let dc = NtGdiCreateCompatibleDC(0);
        let mut bytes = [0xeeu8; 6];
        let result = bytes.as_mut_ptr().add(1).cast::<u32>();
        let first = gdi32::GetDCBrushColor(dc);
        assert_eq!(NtGdiGetAndSetDCDword(dc, 103, 0, result), TRUE);
        assert_eq!(result.read_unaligned(), first);
        assert_eq!(NtGdiGetAndSetDCDword(dc, 103, 0x123456, result), TRUE);
        assert_eq!(result.read_unaligned(), 0);
        assert_eq!(NtGdiGetDCDword(dc, 3, result), TRUE);
        assert_eq!(result.read_unaligned(), 0x123456);
        assert_eq!(NtGdiGetDCDword(dc, 0xffff, result), FALSE);
        assert_eq!(NtGdiGetAndSetDCDword(dc, 105, 0, result), FALSE);
        assert_eq!(NtGdiGetAndSetDCDword(dc, 106, 17, result), FALSE);
        assert_eq!(NtGdiGetAndSetDCDword(dc, 104, 0x112233, null_mut()), FALSE);
        assert_eq!(gdi32::GetDCPenColor(dc), 0x112233);
        assert_eq!(NtGdiGetDCDword(0, 10, result), FALSE);
        assert_eq!(result.read_unaligned(), 0x123456);
        assert_eq!((bytes[0], bytes[5]), (0xee, 0xee));
        assert_eq!(NtGdiDeleteObjectApp(dc), TRUE);
    }
}

#[test]
fn palette_selectors_mutate_logical_colors_only() {
    bound!(NtGdiCreatePaletteInternal(*const u8, u32) -> usize);
    bound!(NtGdiDoPalette(usize, u16, u16, *mut u8, u32, BOOL) -> i32);
    bound!(NtUserSelectPalette(usize, usize, u16) -> usize);
    bound!(NtUserRealizePalette(usize) -> u32);
    bound!(NtGdiUnrealizeObject(usize) -> BOOL);
    bound!(NtGdiResizePalette(usize, u32) -> BOOL);
    bound!(NtGdiCreateHalftonePalette(usize) -> usize);
    bound!(NtGdiGetNearestPaletteIndex(usize, u32) -> u32);
    bound!(NtGdiGetNearestColor(usize, u32) -> u32);
    bound!(NtGdiGetSystemPaletteUse(usize) -> u32);
    bound!(NtGdiSetSystemPaletteUse(usize, u32) -> u32);
    unsafe {
        let dc = NtGdiCreateCompatibleDC(0);
        let mut bytes = [0x5a; 14];
        let logpal = bytes.as_mut_ptr().add(1);
        // The explicit count, not palNumEntries, determines this allocation.
        logpal
            .cast::<[u32; 3]>()
            .write_unaligned([0x0001_0300, 0x000000, 0x010000ff]);
        let palette = NtGdiCreatePaletteInternal(logpal, 2);
        assert_ne!(palette, 0);
        assert_eq!(NtGdiCreatePaletteInternal(logpal, 0), 0);
        let old = NtUserSelectPalette(dc, palette, 0);
        assert_ne!(old, 0);
        assert_eq!(NtGdiGetDCObject(dc, 0x080000), palette);
        assert_eq!(NtGdiGetNearestPaletteIndex(palette, 0x0000fa), 1);
        assert_eq!(NtGdiDoPalette(palette, 0, 0, null_mut(), 2, FALSE), 2);
        logpal
            .cast::<[u32; 2]>()
            .write_unaligned([0x00ff00, 0x112233]);
        assert_eq!(NtGdiDoPalette(palette, 0, 2, logpal, 0, TRUE), TRUE);
        assert_eq!(NtGdiDoPalette(palette, 0, 4, logpal, 2, FALSE), 2);
        // AnimatePalette only changes PC_RESERVED colors.
        assert_eq!(logpal.cast::<[u32; 2]>().read_unaligned(), [0, 0x112233]);
        assert_eq!(NtGdiResizePalette(palette, 3), TRUE);
        assert_eq!(NtGdiDoPalette(palette, 2, 1, logpal.add(4), 1, TRUE), 1);
        assert_eq!(NtGdiDoPalette(palette, 0, 3, logpal, 2, FALSE), 3);
        assert_eq!(
            logpal.cast::<[u32; 3]>().read_unaligned(),
            [0, 0x112233, 0x112233]
        );
        assert_eq!(NtGdiDoPalette(dc, 0, 3, logpal, 3, FALSE), 0);
        assert_eq!(NtGdiDoPalette(dc, 0, 3, logpal, 6, FALSE), 0);
        assert_eq!(
            logpal.cast::<[u32; 3]>().read_unaligned(),
            [0, 0x112233, 0x112233]
        );
        assert_eq!((bytes[0], bytes[13]), (0x5a, 0x5a));
        assert_eq!(NtUserRealizePalette(dc), 0);
        assert_eq!(NtGdiUnrealizeObject(palette), TRUE);
        assert_eq!(NtUserSelectPalette(dc, old, 1), palette);
        assert_eq!(NtGdiDeleteObjectApp(palette), TRUE);
        assert_eq!(NtGdiDoPalette(palette, 0, 1, logpal, 2, FALSE), 0);
        assert_eq!(NtGdiDeleteObjectApp(dc), TRUE);
    }
}

#[test]
fn transform_and_miter_limit_use_integer_abi_and_checked_output() {
    bound!(NtGdiGetTransform(usize, u32, *mut XFORM) -> BOOL);
    bound!(NtGdiSetLayout(usize, i32, u32) -> u32);
    bound!(NtGdiSetVirtualResolution(usize, u32, u32, u32, u32) -> BOOL);
    bound!(NtGdiGetMiterLimit(usize, *mut f32) -> BOOL);
    bound!(NtGdiSetMiterLimit(usize, u32, *mut f32) -> BOOL);
    bound!(NtGdiExtCreateRegion(*const XFORM, u32, *const u8) -> usize);
    bound!(NtGdiSetMetaRgn(usize) -> i32);
    unsafe {
        let dc = NtGdiCreateCompatibleDC(0);
        assert_eq!(NtGdiSetVirtualResolution(dc, 1440, 900, 0, 254), FALSE);
        assert_eq!(NtGdiSetVirtualResolution(dc, 1440, 900, 406, 254), TRUE);
        assert_eq!(NtGdiSetVirtualResolution(dc, 0, 0, 0, 0), TRUE);
        let mut data = [0x77u8; 26];
        let out = data.as_mut_ptr().add(1).cast::<XFORM>();
        assert_eq!(NtGdiGetTransform(dc, 0x204, out), TRUE);
        assert_eq!(
            out.cast::<[f32; 6]>().read_unaligned(),
            [1., 0., 0., 1., 0., 0.]
        );
        assert_eq!(NtGdiGetTransform(dc, 0, out), FALSE);
        let limit = out.cast::<f32>();
        assert_eq!(NtGdiSetMiterLimit(dc, 0.5f32.to_bits(), limit), TRUE);
        assert_eq!(limit.read_unaligned(), 10.);
        assert_eq!(NtGdiGetMiterLimit(dc, limit), TRUE);
        assert_eq!(limit.read_unaligned(), 0.5);
        assert_eq!(NtGdiSetMiterLimit(0, 4f32.to_bits(), limit), FALSE);
        assert_eq!(limit.read_unaligned(), 0.5);
        assert_eq!(NtGdiSetLayout(dc, -1, 9), 0);
        assert_eq!(gdi32::GetLayout(dc), 9);
        let value = out.cast::<u32>();
        assert_eq!(NtGdiGetDCDword(dc, 6, value), TRUE);
        assert_eq!(value.read_unaligned(), 9);
        assert_eq!(NtGdiGetDCDword(dc, 11, value), TRUE);
        assert_eq!(value.read_unaligned(), 1);
        assert_eq!(NtGdiSetLayout(dc, -1, 2), u32::MAX);
        assert_eq!(NtGdiSetLayout(dc, -1, 0), 9);
        assert_eq!((data[0], data[25]), (0x77, 0x77));
        assert_eq!(NtGdiDeleteObjectApp(dc), TRUE);
    }
}

#[test]
fn font_queries_use_native_sizes_and_partial_buffer_rules() {
    bound!(NtGdiEnumFonts(usize, u32, u32, u32, *const u16, u32, *mut u32, *mut u8) -> BOOL);
    bound!(NtGdiGetFontData(usize, u32, u32, *mut u8, u32) -> u32);
    bound!(NtGdiGetFontUnicodeRanges(usize, *mut u8) -> u32);
    bound!(NtGdiFontIsLinked(usize) -> BOOL);
    bound!(NtGdiGetCharABCWidthsW(usize, u32, u32, *const u16, u32, *mut u8) -> BOOL);
    bound!(NtGdiGetRasterizerCaps(*mut u16, u32) -> BOOL);
    bound!(NtGdiGetTextCharsetInfo(usize, *mut u32, u32) -> u32);
    bound!(NtGdiGetCharWidthInfo(usize, *mut i32) -> BOOL);
    bound!(NtGdiGetKerningPairs(usize, u32, *mut u8) -> u32);
    bound!(NtGdiGetOutlineTextMetricsInternalW(usize, u32, *mut u8, u32) -> u32);
    bound!(NtGdiSetTextJustification(usize, i32, i32) -> BOOL);
    unsafe {
        let dc = NtGdiCreateCompatibleDC(0);
        let mut data = [0xa5u8; 8];
        let p = data.as_mut_ptr().add(1);
        assert_eq!(NtGdiGetRasterizerCaps(p.cast(), 5), FALSE);
        assert_eq!(data, [0xa5; 8]);
        assert_eq!(NtGdiGetRasterizerCaps(p.cast(), 6), TRUE);
        assert_eq!(p.cast::<u16>().read_unaligned(), 6);
        assert_eq!(p.add(4).cast::<u16>().read_unaligned(), 0);
        assert_eq!((data[0], data[7]), (0xa5, 0xa5));
        assert_eq!(NtGdiGetFontData(0, 0, 0, null_mut(), 0), u32::MAX);
        assert_eq!(NtGdiFontIsLinked(0), FALSE);
        #[cfg(target_os = "macos")]
        assert_eq!(NtGdiFontIsLinked(dc), TRUE);
        assert_eq!(NtGdiGetCharABCWidthsW(dc, 0, 0, null(), 0xff, p), FALSE);
        let count = p.cast::<u32>();
        count.write_unaligned(0);
        assert_eq!(
            NtGdiEnumFonts(dc, 0, 0, 33, null(), 1, count, null_mut()),
            FALSE
        );
        #[cfg(target_os = "macos")]
        {
            let face: Vec<_> = "Arial".encode_utf16().collect();
            let call = |buf| NtGdiEnumFonts(dc, 0, 0, 5, face.as_ptr(), 1, count, buf);
            assert_eq!(call(null_mut()), TRUE);
            let size = count.read_unaligned();
            assert!(size >= 452 && size % 452 == 0);
            let mut records = vec![0x3cu8; size as usize + 2];
            let buf = records.as_mut_ptr().add(1);
            count.write_unaligned(451);
            assert_eq!(call(buf), FALSE);
            assert_eq!(count.read_unaligned(), size);
            assert!(records.iter().all(|&c| c == 0x3c));
            assert_eq!(call(buf), TRUE);
            assert_eq!(count.read_unaligned(), size);
            assert_eq!(records[0], 0x3c);
            assert_eq!(records[size as usize + 1], 0x3c);
            assert!(records[1..=452].iter().any(|&c| c != 0x3c));
        }
        assert_eq!(NtGdiDeleteObjectApp(dc), TRUE);
    }
}

const BUFFER_TOO_SMALL: NTSTATUS = 0xc000_0023u32 as i32;
const INVALID_HANDLE: NTSTATUS = 0xc000_0008u32 as i32;

pub(super) unsafe fn message_window() -> HWND {
    let class = crate::strings::to_wide_z("Static");
    let text = crate::strings::to_wide_z("Window");
    let hwnd = window::CreateWindowExW(
        0,
        class.as_ptr(),
        text.as_ptr(),
        0,
        0,
        0,
        32,
        24,
        window::HWND_MESSAGE as HWND,
        0,
        null_mut(),
        null_mut(),
    );
    assert!(!hwnd.is_null());
    hwnd
}

#[test]
fn window_queries_filter_by_owner_and_enumerate_with_sentinel() {
    bound!(NtUserBuildHwndList(usize, HWND, BOOL, BOOL, u32, u32, *mut HWND, *mut u32) -> NTSTATUS);
    bound!(NtUserGetWindowDC(HWND) -> usize);
    bound!(NtUserGetWindowDisplayAffinity(HWND, *mut u32) -> BOOL);
    bound!(NtUserWindowFromDC(usize) -> HWND);
    bound!(NtUserGetThreadState(u32) -> usize);
    bound!(NtUserQueryWindow(HWND, u32) -> HANDLE);
    bound!(NtUserGetCurrentInputMessageSource(*mut u32) -> BOOL);
    bound!(NtUserGetSystemDpiForProcess(HANDLE) -> u32);
    bound!(NtUserInternalGetWindowText(HWND, LPWSTR, i32) -> i32);
    bound!(NtUserInternalGetWindowIcon(HWND, u32) -> usize);
    bound!(NtUserGetTitleBarInfo(HWND, *mut window::TITLEBARINFO) -> BOOL);
    bound!(NtUserLogicalToPerMonitorDPIPhysicalPoint(HWND, *mut POINT) -> BOOL);
    bound!(NtUserPerMonitorDPIPhysicalToLogicalPoint(HWND, *mut POINT) -> BOOL);
    bound!(NtUserRealChildWindowFromPoint(HWND, i32, i32) -> HWND);
    bound!(NtUserChildWindowFromPointEx(HWND, i32, i32, u32) -> HWND);
    bound!(NtUserCallMsgFilter(*mut MSG, i32) -> BOOL);
    bound!(NtUserUnhookWindowsHook(i32, usize) -> BOOL);
    let _guard = crate::user32::TEST_SERIAL
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    std::thread::spawn(|| unsafe {
        let tid = crate::teb::thread_id();
        let hwnd = message_window();
        let mut flags = [0x31u8; 6];
        let affinity = flags.as_mut_ptr().add(1).cast::<u32>();
        assert_eq!(NtUserGetWindowDisplayAffinity(null_mut(), affinity), FALSE);
        assert_eq!(flags, [0x31; 6]);
        assert_eq!(NtUserGetWindowDisplayAffinity(hwnd, null_mut()), FALSE);
        assert_eq!(NtUserGetWindowDisplayAffinity(hwnd, affinity), TRUE);
        assert_eq!(flags, [0x31, 0, 0, 0, 0, 0x31]);
        let dc = NtUserGetWindowDC(hwnd);
        assert_ne!(dc, 0);
        assert_eq!(NtUserWindowFromDC(dc), hwnd);
        assert_eq!(
            NtUserQueryWindow(hwnd, 0) as usize,
            std::process::id() as usize
        );
        assert_eq!(NtUserQueryWindow(hwnd, 2) as usize, tid as usize);
        assert_eq!(NtUserQueryWindow(hwnd, 5) as usize, 0);
        assert_eq!(NtUserQueryWindow(hwnd, 3) as usize, NtUserGetThreadState(1));
        assert_eq!(NtUserQueryWindow(hwnd, 4) as usize, NtUserGetThreadState(0));
        assert_eq!(NtUserGetSystemDpiForProcess(null_mut()), window::dpi());
        let saved = NtUserSetMessageExtraInfo(0x1234_5678_abcd);
        assert_eq!(NtUserGetThreadState(7), 0x1234_5678_abcd);
        NtUserSetMessageExtraInfo(saved);

        let mut out = [0x7au8; 18];
        let ptr = out.as_mut_ptr().add(1);
        assert_eq!(NtUserGetCurrentInputMessageSource(ptr.cast()), TRUE);
        assert_eq!(ptr.cast::<[u32; 2]>().read_unaligned(), [0; 2]);
        assert_eq!(NtUserGetCurrentInputMessageSource(null_mut()), FALSE);
        assert_eq!(NtUserInternalGetWindowText(hwnd, ptr.cast(), 4), 3);
        assert_eq!(ptr.cast::<[u16; 4]>().read_unaligned(), [87, 105, 110, 0]);

        let mut size = 0;
        let entries = ptr.cast::<HWND>();
        let before = out;
        assert_eq!(
            NtUserBuildHwndList(0, hwnd, FALSE, FALSE, tid, 1, entries, &mut size),
            BUFFER_TOO_SMALL
        );
        assert_eq!(size, 2);
        assert_eq!(out, before);
        assert_eq!(
            NtUserBuildHwndList(0, hwnd, FALSE, FALSE, tid, 2, entries, &mut size),
            STATUS_SUCCESS
        );
        assert_eq!(entries.read_unaligned(), hwnd);
        assert_eq!(entries.add(1).read_unaligned() as usize, 1);
        assert_eq!((out[0], out[17]), (0x7a, 0x7a));
        assert_eq!(
            NtUserBuildHwndList(0, hwnd, TRUE, TRUE, 0, 1, entries, &mut size),
            STATUS_SUCCESS
        );
        assert_eq!(size, 1);
        assert_eq!(entries.read_unaligned() as usize, 1);
        assert_eq!(window::DestroyWindow(hwnd), TRUE);
        assert_eq!(NtUserGetWindowDC(hwnd), 0);
        assert_eq!(NtUserWindowFromDC(dc), null_mut());
        assert_eq!(
            NtUserBuildHwndList(0, hwnd, TRUE, FALSE, 0, 2, entries, &mut size),
            INVALID_HANDLE
        );
        assert_eq!(size, 1);
    })
    .join()
    .unwrap();
}

#[test]
fn window_position_batches_keep_stack_arguments_and_reject_unsupported_modes() {
    bound!(NtUserBeginDeferWindowPos(i32) -> HANDLE);
    bound!(NtUserEndDeferWindowPosEx(HANDLE, BOOL) -> BOOL);
    bound!(NtUserGetInternalWindowPos(HWND, *mut RECT, *mut POINT) -> u32);
    bound!(NtUserSetInternalWindowPos(HWND, u32, *const RECT, *const POINT) -> ());
    bound!(NtUserShowOwnedPopups(HWND, BOOL) -> BOOL);
    bound!(NtUserArrangeIconicWindows(HWND) -> u32);
    bound!(NtUserEnableScrollBar(HWND, u32, u32) -> BOOL);
    bound!(NtUserGetScrollBarInfo(HWND, i32, *mut u8) -> BOOL);
    bound!(NtUserSetScrollInfo(HWND, i32, *const u8, BOOL) -> i32);
    bound!(NtUserShowScrollBar(HWND, i32, BOOL) -> BOOL);
    assert_eq!(
        crate::lookup("win32u.dll", "NtUserDeferWindowPosAndBand"),
        Some(crate::bridge_entry!(NtUserDeferWindowPosAndBand))
    );
    let _guard = crate::user32::TEST_SERIAL
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    unsafe {
        let hwnd = message_window();
        let batch = NtUserBeginDeferWindowPos(1);
        assert!(!batch.is_null());
        let queue = |band, flags| {
            NtUserDeferWindowPosAndBand(batch, hwnd, null_mut(), 8, 4, 20, 10, 0x14, band, flags)
        };
        assert!(queue(1, 0).is_null());
        assert!(queue(0, 1).is_null());
        assert_eq!(crate::teb::last_error(), err::ERROR_NOT_SUPPORTED);
        assert_eq!(queue(0, 0), batch);
        assert_eq!(NtUserEndDeferWindowPosEx(batch, TRUE), FALSE);
        assert_eq!(NtUserEndDeferWindowPosEx(batch, FALSE), TRUE);
        assert_eq!(NtUserEndDeferWindowPosEx(batch, FALSE), FALSE);
        let mut rect = RECT::default();
        assert_eq!(window::GetWindowRect(hwnd, &mut rect), TRUE);
        assert_eq!((rect.width(), rect.height()), (20, 10));
        assert_eq!(window::DestroyWindow(hwnd), TRUE);
    }
}

#[test]
fn input_contexts_share_imm_handles_owner_rules_and_lock_lifetime() {
    use crate::misc::imm32;
    bound!(NtUserCreateInputContext(usize) -> usize);
    bound!(NtUserQueryInputContext(usize, u32) -> usize);
    bound!(NtUserDestroyInputContext(usize) -> BOOL);
    bound!(NtUserAssociateInputContext(HWND, usize, u32) -> u32);
    bound!(NtUserBuildHimcList(u32, u32, *mut usize, *mut u32) -> NTSTATUS);
    bound!(NtUserDisableThreadIme(u32) -> BOOL);
    let _guard = crate::user32::TEST_SERIAL
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    std::thread::spawn(|| unsafe {
        let tid = crate::teb::thread_id();
        let hwnd = message_window();
        let default = NtUserGetThreadState(4);
        assert_ne!(default, 0);
        assert_eq!(NtUserQueryWindow(hwnd, 9) as usize, default);
        assert_eq!(NtUserCreateInputContext(0), 0);
        assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_PARAMETER);
        crate::teb::set_last_error(0x3344);
        let h = NtUserCreateInputContext(0xdeadbeef);
        assert_ne!(h, 0);
        assert_eq!(crate::teb::last_error(), 0x3344);
        assert_eq!(NtUserQueryInputContext(h, 0), std::process::id() as usize);
        assert_eq!(NtUserQueryInputContext(h, 1), tid as usize);
        assert_eq!(NtUserQueryInputContext(h, 4), 0);
        assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_PARAMETER);
        assert_eq!(NtUserDestroyInputContext(default), FALSE);
        std::thread::spawn(move || {
            assert_eq!(NtUserQueryInputContext(h, 1), tid as usize);
            assert_eq!(NtUserDestroyInputContext(h), FALSE);
        })
        .join()
        .unwrap();

        let mut bytes = [0x76u8; 18];
        let out = bytes.as_mut_ptr().add(1).cast::<usize>();
        let mut size = 99;
        assert_eq!(NtUserBuildHimcList(tid, 1, out, &mut size), STATUS_SUCCESS);
        assert_eq!(size, 1);
        assert_eq!(out.read_unaligned(), default);
        assert_eq!(&bytes[9..], &[0x76; 9]);
        assert_eq!(NtUserBuildHimcList(0, 2, out, &mut size), STATUS_SUCCESS);
        assert_eq!(size, 2);
        assert_eq!(out.add(1).read_unaligned(), h);
        assert_eq!((bytes[0], bytes[17]), (0x76, 0x76));
        assert_eq!(NtUserAssociateInputContext(hwnd, h, 1), 2);
        assert_eq!(NtUserAssociateInputContext(hwnd, h, 0), 0);
        assert_eq!(
            NtUserCallHwnd(hwnd, NTUSER_CALL_HWND_GET_WINDOW_INPUT_CONTEXT),
            h
        );
        assert_eq!(imm32::ImmGetContext(hwnd), h);
        assert_eq!(imm32::ImmReleaseContext(hwnd, h), TRUE);
        assert_eq!(NtUserQueryWindow(hwnd, 9) as usize, h);
        assert_eq!(NtUserAssociateInputContext(hwnd, 0, 0x10), 0);
        assert_eq!(NtUserQueryWindow(hwnd, 9) as usize, default);
        assert!(!imm32::ImmLockIMC(h).is_null());
        assert_eq!(NtUserDestroyInputContext(h), FALSE);
        assert_eq!(imm32::ImmUnlockIMC(h), TRUE);
        assert_eq!(NtUserDestroyInputContext(h), TRUE);
        assert_eq!(NtUserQueryInputContext(h, 1), 0);
        assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_HANDLE);
        assert_eq!(window::DestroyWindow(hwnd), TRUE);
    })
    .join()
    .unwrap();
}

#[test]
fn desktop_names_fit_whole_entries_and_open_counted_utf16() {
    bound!(NtUserBuildNameList(usize, u32, *mut u8, *mut u32) -> NTSTATUS);
    bound!(NtUserOpenDesktop(*const ObjectAttributes, u32, u32) -> usize);
    unsafe {
        let station = NtUserGetProcessWindowStation();
        let desktop = NtUserGetThreadDesktop(crate::teb::thread_id());
        assert_ne!(station, 0);
        assert_ne!(desktop, 0);
        let mut raw = [0x77u8; 28];
        let p = raw.as_mut_ptr().add(1);
        let mut need = 99;
        assert_eq!(NtUserBuildNameList(0, 10, p, &mut need), INVALID_HANDLE);
        assert_eq!(need, 99);
        assert_eq!(raw, [0x77; 28]);
        assert_eq!(NtUserBuildNameList(0, 11, p, &mut need), BUFFER_TOO_SMALL);
        assert_eq!(need, 26);
        assert_eq!(p.cast::<[u32; 2]>().read_unaligned(), [10, 1]);
        assert_eq!(p.add(8).cast::<u16>().read_unaligned(), 0);
        assert_eq!(raw[11], 0x77);
        for (root, name) in [(0, "WinSta0"), (station, "Default")] {
            assert_eq!(NtUserBuildNameList(root, 26, p, &mut need), STATUS_SUCCESS);
            assert_eq!(need, 26);
            assert_eq!(p.cast::<[u32; 2]>().read_unaligned(), [26, 1]);
            assert_eq!(
                crate::strings::read_wide_slice(p.add(8).cast(), 8),
                crate::strings::to_wide_z(name)
            );
            assert_eq!(p.add(24).cast::<u16>().read_unaligned(), 0);
            assert_eq!((raw[0], raw[27]), (0x77, 0x77));
        }
        // Poison both terminators. OpenDesktop must respect the counted
        // string even when both its descriptor and payload are unaligned.
        p.add(22).cast::<u32>().write_unaligned(u32::MAX);
        let mut string = [0u8; 17];
        let name = string.as_mut_ptr().add(1).cast::<UnicodeString>();
        name.write_unaligned(UnicodeString {
            length: 14,
            maximum_length: 14,
            _pad: 0,
            buffer: p.add(8).cast(),
        });
        let mut attrs = ObjectAttributes {
            length: 48,
            _pad: 0,
            root: station,
            name,
            attributes: 0x40,
            _pad2: 0,
            security: null(),
            qos: null(),
        };
        let opened = NtUserOpenDesktop(&attrs, 0, 1);
        assert_ne!(opened, 0);
        assert_ne!(opened, desktop);
        assert_eq!(NtUserCloseDesktop(opened), TRUE);
        assert_eq!(NtUserOpenDesktop(&attrs, 1, 1), 0);
        assert_eq!(crate::teb::last_error(), err::ERROR_NOT_SUPPORTED);
        p.add(8).cast::<u16>().write_unaligned('d' as u16);
        let opened = NtUserOpenDesktop(&attrs, 0, 1);
        assert_ne!(opened, 0);
        assert_ne!(opened, desktop);
        assert_eq!(NtUserCloseDesktop(opened), TRUE);
        attrs.attributes = 0;
        assert_eq!(NtUserOpenDesktop(&attrs, 0, 1), 0);
        assert_eq!(crate::teb::last_error(), err::ERROR_FILE_NOT_FOUND);
        attrs.root = usize::MAX;
        assert_eq!(NtUserOpenDesktop(&attrs, 0, 1), 0);
        assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_HANDLE);
        assert_eq!(
            NtUserBuildNameList(desktop, 26, p, &mut need),
            INVALID_HANDLE
        );
    }
}

#[test]
fn cursor_geometry_counts_the_two_mask_planes() {
    bound!(NtUserGetIconSize(usize, u32, *mut i32, *mut i32) -> BOOL);
    bound!(NtUserGetCursorFrameInfo(usize, u32, *mut u32, *mut u32) -> usize);
    let _guard = crate::user32::TEST_SERIAL
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    unsafe {
        let cursor = cursor::LoadCursorW(null_mut(), 32512usize as LPCWSTR);
        assert_ne!(cursor, 0);
        let mut bytes = [0x35u8; 10];
        let w = bytes.as_mut_ptr().add(1).cast::<i32>();
        let h = w.add(1);
        assert_eq!(
            NtUserGetCursorFrameInfo(cursor, 0, w.cast(), h.cast()),
            cursor
        );
        assert_eq!((w.read_unaligned(), h.read_unaligned()), (0, 1));
        assert_eq!(NtUserGetIconSize(cursor, 3, w, h), TRUE);
        assert_eq!(w.read_unaligned(), u32_misc::GetSystemMetrics(13));
        assert_eq!(h.read_unaligned(), 2 * u32_misc::GetSystemMetrics(14));
        assert_eq!((bytes[0], bytes[9]), (0x35, 0x35));
        let before = bytes;
        assert_eq!(NtUserGetIconSize(cursor, 0, w, null_mut()), FALSE);
        assert_eq!(NtUserGetIconSize(0, 0, w, h), FALSE);
        assert_eq!(bytes, before);
    }
}

#[test]
fn display_config_validates_flags_buffer_lengths_and_virtual_mode_indices() {
    bound!(NtUserQueryDisplayConfig(u32, *mut u32, *mut u8, *mut u32, *mut u8, *mut u32) -> i32);
    let _guard = crate::user32::TEST_SERIAL
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    unsafe {
        let mut bytes = [0xabu8; 14];
        let np = bytes.as_mut_ptr().add(1).cast::<u32>();
        let nm = np.add(1);
        let topology = np.add(2);
        assert_eq!(NtUserGetDisplayConfigBufferSizes(3, np, nm), 87);
        assert_eq!((np.read_unaligned(), nm.read_unaligned()), (0, 0xabababab));
        assert_eq!(NtUserGetDisplayConfigBufferSizes(0x12, np, nm), 0);
        let n = np.read_unaligned();
        assert!(n > 0);
        assert_eq!(nm.read_unaligned(), n * 3);
        let mut paths = vec![0xbcu8; 72 * n as usize + 2];
        let mut modes = vec![0xcdu8; 192 * n as usize + 2];
        let p = paths.as_mut_ptr().add(1);
        let m = modes.as_mut_ptr().add(1);
        assert_eq!(NtUserQueryDisplayConfig(0x12, np, p, nm, m, topology), 87);
        assert_eq!(NtUserQueryDisplayConfig(4, np, p, nm, m, null_mut()), 87);
        nm.write_unaligned(3 * n - 1);
        assert_eq!(
            NtUserQueryDisplayConfig(0x12, np, p, nm, m, null_mut()),
            122
        );
        assert_eq!(nm.read_unaligned(), 3 * n - 1);
        assert!(paths.iter().all(|&c| c == 0xbc));
        assert!(modes.iter().all(|&c| c == 0xcd));
        nm.write_unaligned(3 * n);
        assert_eq!(NtUserQueryDisplayConfig(0x12, np, p, nm, m, null_mut()), 0);
        let word = |p: *mut u8, offset| p.add(offset).cast::<u32>().read_unaligned();
        for i in 0..n {
            let pi = p.add(i as usize * 72);
            let src = m.add(i as usize * 192);
            let tgt = src.add(64);
            let image = src.add(128);
            assert_eq!(word(pi, 12), ((3 * i) << 16) | 0xffff);
            assert_eq!(word(pi, 32), ((3 * i + 1) << 16) | (3 * i + 2));
            assert_eq!(word(pi, 68), 9);
            assert_eq!((word(src, 0), word(tgt, 0), word(image, 0)), (1, 2, 3));
            let (width, height) = (word(src, 16), word(src, 20));
            assert!(width > 0 && height > 0);
            assert_eq!((word(image, 16), word(image, 20)), (width, height));
            let region = RECT::new(0, 0, width as i32, height as i32);
            assert_eq!(image.add(24).cast::<RECT>().read_unaligned(), region);
            assert_eq!(image.add(40).cast::<RECT>().read_unaligned(), region);
        }
        assert_eq!((paths[0], paths[paths.len() - 1]), (0xbc, 0xbc));
        assert_eq!((modes[0], modes[modes.len() - 1]), (0xcd, 0xcd));
        assert_eq!(NtUserQueryDisplayConfig(4, np, p, nm, m, topology), 0);
        assert_eq!(nm.read_unaligned(), n * 2);
        assert_eq!(topology.read_unaligned(), if n > 1 { 4 } else { 1 });
        assert_eq!(word(p, 68), 1);
        assert_eq!(word(m.add(64), 48), 0);
        assert_eq!((bytes[0], bytes[13]), (0xab, 0xab));
    }
}

#[test]
fn window_shapes_take_ownership_and_return_independent_regions() {
    bound!(NtUserGetWindowRgnEx(HWND, usize, u32) -> i32);
    bound!(NtUserGetUpdateRgn(HWND, usize, BOOL) -> i32);
    bound!(NtUserInvalidateRgn(HWND, usize, BOOL) -> BOOL);
    bound!(NtUserValidateRgn(HWND, usize) -> BOOL);
    bound!(NtUserExcludeUpdateRgn(usize, HWND) -> i32);
    let _guard = crate::user32::TEST_SERIAL
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    unsafe {
        let hwnd = message_window();
        let input = NtGdiCreateRectRgn(1, 2, 11, 10);
        let output = NtGdiCreateRectRgn(0, 0, 0, 0);
        assert_eq!(NtUserGetWindowRgnEx(hwnd, output, 0), 0);
        assert_eq!(NtUserSetWindowRgn(hwnd, input, FALSE), TRUE);
        assert_eq!(NtGdiDeleteObjectApp(input), FALSE);
        assert_eq!(NtUserGetWindowRgnEx(hwnd, output, 1), 0);
        assert_eq!(NtUserGetWindowRgnEx(hwnd, output, 0), 2);
        assert_eq!(NtGdiPtInRegion(output, 5, 5), TRUE);
        assert_eq!(NtGdiPtInRegion(output, 0, 0), FALSE);
        assert_eq!(NtUserSetWindowRgn(hwnd, 0, FALSE), TRUE);
        assert_eq!(NtUserGetWindowRgnEx(hwnd, output, 0), 0);
        assert_eq!(NtGdiPtInRegion(output, 5, 5), TRUE);
        assert_eq!(NtUserValidateRgn(hwnd, input), FALSE);
        assert_eq!(NtUserInvalidateRgn(hwnd, input, FALSE), FALSE);
        assert_eq!(NtGdiDeleteObjectApp(output), TRUE);
        assert_eq!(window::DestroyWindow(hwnd), TRUE);
    }
}

#[test]
fn process_layout_query_precedes_public_resource_fallback() {
    bound!(NtUserGetProcessDefaultLayout(*mut u32) -> BOOL);
    bound!(NtUserSetProcessDefaultLayout(u32) -> BOOL);
    let _guard = crate::user32::TEST_SERIAL
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    unsafe {
        let mut saved = 0u32;
        assert_eq!(NtUserGetProcessDefaultLayout(&mut saved), TRUE);
        assert_eq!(NtUserGetProcessDefaultLayout(null_mut()), FALSE);
        assert_eq!(crate::teb::last_error(), err::ERROR_NOACCESS);
        let mut bytes = [0xefu8; 6];
        let p = bytes.as_mut_ptr().add(1).cast::<u32>();
        assert_eq!(NtUserSetProcessDefaultLayout(1), TRUE);
        let ok = NtUserGetProcessDefaultLayout(p);
        let restore = NtUserSetProcessDefaultLayout(saved);
        assert_eq!(ok, TRUE);
        assert_eq!(restore, TRUE);
        assert_eq!(bytes, [0xef, 1, 0, 0, 0, 0xef]);
    }
}

#[test]
fn glyph_outline_rejects_null_transform_without_touching_metrics() {
    bound!(NtGdiGetGlyphOutline(usize, u32, u32, *mut u8, u32, *mut u8, *const i32, BOOL) -> u32);
    unsafe {
        let dc = NtGdiCreateCompatibleDC(0);
        let mut data = [0xfdu8; 22];
        let metrics = data.as_mut_ptr().add(1);
        assert_eq!(
            NtGdiGetGlyphOutline(dc, 65, 0, metrics, 0, null_mut(), null(), FALSE),
            u32::MAX
        );
        assert_eq!(data, [0xfd; 22]);
        #[cfg(target_os = "macos")]
        {
            let matrix = [65536, 0, 0, 65536];
            let query = |ch| {
                NtGdiGetGlyphOutline(dc, ch, 0, metrics, 0, null_mut(), matrix.as_ptr(), FALSE)
            };
            assert_ne!(query(65), u32::MAX);
            let first = data;
            assert_ne!(query(0x10041), u32::MAX);
            assert_eq!(data, first);
            assert_ne!(data, [0xfd; 22]);
            assert_eq!((data[0], data[21]), (0xfd, 0xfd));
        }
        assert_eq!(NtGdiDeleteObjectApp(dc), TRUE);
    }
}

#[test]
fn message_calls_reverse_timeout_outputs_and_preserve_pointer_sized_results() {
    use crate::user32::{register_typed_host_wndproc, wm, ws};
    bound!(NtUserMessageCall(HWND, u32, WPARAM, LPARAM, *mut c_void, u32, BOOL) -> LRESULT);
    bound!(NtUserAlterWindowStyle(HWND, u32, u32) -> u32);
    unsafe extern "win64" fn wndproc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
        if msg == wm::USER {
            return lp.wrapping_add(wp as LPARAM);
        }
        crate::user32::defproc::DefWindowProcW(hwnd, msg, wp, lp)
    }

    let _guard = crate::user32::TEST_SERIAL
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    unsafe {
        let hwnd = message_window();
        let old = window::GetWindowLongW(hwnd, -16) as u32;
        let mask = ws::VISIBLE | ws::TABSTOP;
        assert_eq!(NtUserAlterWindowStyle(hwnd, mask, mask), (old != 0) as u32);
        assert_eq!(window::GetWindowLongW(hwnd, -16) as u32, old | ws::TABSTOP);
        assert_eq!(NtUserAlterWindowStyle(hwnd, mask, old), 1);
        assert_eq!(window::GetWindowLongW(hwnd, -16) as u32, old);
        window::SetWindowLongPtrW(
            hwnd,
            window::GWLP_WNDPROC,
            register_typed_host_wndproc(wndproc) as isize,
        );

        let big = 0x1234_5678_9000;
        let send = |kind, info, ansi| NtUserMessageCall(hwnd, wm::USER, 3, big, info, kind, ansi);
        assert_eq!(send(0x2b1, null_mut(), FALSE), big + 3);
        assert_eq!(send(0x2b1, null_mut(), TRUE), big + 3);
        let mut raw = [0xacu8; 18];
        let info = raw.as_mut_ptr().add(1);
        info.cast::<[u32; 2]>().write_unaligned([0, 10]);
        assert_eq!(send(0x2b3, info.cast(), FALSE), big + 3);
        assert_eq!(info.add(8).cast::<usize>().read_unaligned(), 1);
        assert_eq!(send(0x2b7, 1usize as *mut c_void, FALSE), 1);
        assert_eq!(send(0x2b3, null_mut(), FALSE), 0);
        assert_eq!(crate::teb::last_error(), err::ERROR_NOACCESS);
        assert_eq!(send(0x2b1, info.cast(), FALSE), 0);
        assert_eq!(crate::teb::last_error(), err::ERROR_NOT_SUPPORTED);
        let text = b"ansi text\0";
        assert_eq!(
            NtUserMessageCall(
                hwnd,
                wm::SETTEXT,
                0,
                text.as_ptr() as LPARAM,
                null_mut(),
                0x29e,
                TRUE
            ),
            1
        );
        assert_eq!(
            NtUserMessageCall(hwnd, wm::GETTEXTLENGTH, 0, 0, null_mut(), 0x29e, FALSE),
            9
        );
        assert_eq!(window::DestroyWindow(hwnd), TRUE);
        assert_eq!(send(0x2b3, info.cast(), FALSE), 0);
        assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_WINDOW_HANDLE);
        assert_eq!(info.add(8).cast::<usize>().read_unaligned(), 0);
        assert_eq!((raw[0], raw[17]), (0xac, 0xac));
    }
}

#[test]
fn counted_class_names_round_trip_without_borrowing_guest_text() {
    use class::WNDCLASSEX;
    bound!(
        NtUserRegisterClassExWOW(
            *const WNDCLASSEX,
            *const UnicodeString,
            *const UnicodeString,
            *mut c_void,
            u32,
            u32,
            *mut u32,
        ) -> u16
    );
    bound!(
        NtUserGetClassInfoEx(
            HINSTANCE,
            *const UnicodeString,
            *mut WNDCLASSEX,
            *mut *mut c_void,
            BOOL,
        ) -> u16
    );
    let _guard = crate::user32::TEST_SERIAL
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    unsafe {
        let text = "NtCountedClass";
        let units: Vec<_> = text.encode_utf16().collect();
        let mut bytes = vec![0xa5u8; 2 * units.len() + 4];
        let ptr = bytes.as_mut_ptr().add(1).cast::<u16>();
        for (i, &u) in units.iter().enumerate() {
            ptr.add(i).write_unaligned(u);
        }
        let len = (2 * units.len()) as u16;
        let mut descriptor = [0x5cu8; 18];
        let desc = descriptor.as_mut_ptr().add(1).cast::<UnicodeString>();
        desc.write_unaligned(UnicodeString {
            length: len,
            maximum_length: len,
            _pad: 0,
            buffer: ptr,
        });
        let mut class_bytes = [0xe1u8; 82];
        let wc = class_bytes.as_mut_ptr().add(1).cast::<WNDCLASSEX>();
        let proc_ =
            crate::user32::register_typed_host_wndproc(crate::user32::defproc::DefWindowProcW);
        let instance = 0x1234_0000usize as HINSTANCE;
        wc.write_unaligned(WNDCLASSEX {
            cb_size: 80,
            style: 3,
            wndproc: proc_,
            cls_extra: 8,
            wnd_extra: 16,
            instance: instance as usize,
            icon: 0,
            cursor: 0,
            background: 0,
            menu_name: 5,
            class_name: usize::MAX,
            icon_sm: 0,
        });
        let register = |flags| {
            NtUserRegisterClassExWOW(
                wc,
                desc,
                null(),
                5usize as *mut c_void,
                0,
                flags,
                null_mut(),
            )
        };
        assert_eq!(register(2), 0);
        assert_eq!(crate::teb::last_error(), err::ERROR_NOT_SUPPORTED);
        let atom = register(0);
        assert!(atom >= 0xc000);
        assert_eq!(register(0), 0);
        assert_eq!(
            crate::teb::last_error(),
            crate::user32::e::CLASS_ALREADY_EXISTS
        );
        // Destroy the caller's original text. Atom resolution must still
        // produce the counted name from owned storage with a final NUL.
        bytes.fill(0x5b);
        let mut out = UnicodeString {
            length: 0,
            maximum_length: len + 2,
            _pad: 0,
            buffer: ptr,
        };
        assert_eq!(NtUserGetAtomName(atom, &mut out), units.len() as u32);
        assert_eq!(crate::strings::read_wide_slice(ptr, units.len()), units);
        assert_eq!(ptr.add(units.len()).read_unaligned(), 0);
        let mut menu = null_mut();
        class_bytes.fill(0xe1);
        assert_eq!(
            NtUserGetClassInfoEx(instance, desc, wc, &mut menu, FALSE),
            atom
        );
        let got = wc.read_unaligned();
        assert_eq!(got.cb_size, 0xe1e1e1e1);
        assert_eq!(
            (got.style, got.wndproc, got.cls_extra, got.wnd_extra),
            (3, proc_, 8, 16)
        );
        assert_eq!(
            (got.class_name, got.menu_name, menu as usize),
            (ptr as usize, 5, 5)
        );
        assert_eq!((class_bytes[0], class_bytes[81]), (0xe1, 0xe1));
        assert_eq!(
            NtUserGetClassInfoEx(
                0x56780000usize as HINSTANCE,
                desc,
                null_mut(),
                null_mut(),
                FALSE
            ),
            0
        );
        assert_eq!(
            NtUserGetClassInfoEx(instance, desc, null_mut(), null_mut(), FALSE),
            atom
        );
        assert_eq!(class::GetClassInfoExW(instance, ptr, wc), atom as i32);
        menu = null_mut();
        assert_eq!(NtUserUnregisterClass(desc, instance, &mut menu), TRUE);
        assert_eq!(menu as usize, 5);
        assert_eq!(
            NtUserGetClassInfoEx(instance, desc, wc, &mut menu, FALSE),
            0
        );
        assert_eq!(
            crate::teb::last_error(),
            crate::user32::e::CLASS_DOES_NOT_EXIST
        );
    }
}

#[test]
fn shapes_move_the_dc_position_only_for_endpoint_operations() {
    bound!(NtGdiAngleArc(usize, i32, i32, u32, u32, u32) -> BOOL);
    bound!(NtGdiEllipse(usize, i32, i32, i32, i32) -> BOOL);
    bound!(NtGdiRoundRect(usize, i32, i32, i32, i32, i32, i32) -> BOOL);
    bound!(NtGdiFrameRgn(usize, usize, usize, i32, i32) -> BOOL);
    bound!(NtGdiExtFloodFill(usize, i32, i32, u32, u32) -> BOOL);
    assert_eq!(
        crate::lookup("win32u.dll", "NtGdiArcInternal"),
        Some(crate::bridge_entry!(NtGdiArcInternal))
    );
    unsafe {
        let dc = NtGdiCreateCompatibleDC(0);
        let bitmap = NtGdiCreateCompatibleBitmap(dc, 32, 32);
        let original = NtGdiSelectBitmap(dc, bitmap);
        let brush = NtGdiCreateSolidBrush(0x123456, 0);
        let old = NtGdiSelectBrush(dc, brush);
        assert_eq!(NtGdiEllipse(dc, 2, 2, 18, 18), TRUE);
        assert_eq!(NtGdiGetPixel(dc, 10, 10), 0x123456);
        assert_eq!(NtGdiMoveTo(dc, 3, 3, null_mut()), TRUE);
        let mut pos = GdiPoint::default();
        let arc = |kind| NtGdiArcInternal(kind, dc, 2, 2, 18, 18, 18, 10, 10, 2);
        assert_eq!(arc(0), TRUE);
        assert_eq!(NtGdiGetDCPoint(dc, 1, &mut pos), TRUE);
        assert_eq!(pos, GdiPoint { x: 3, y: 3 });
        assert_eq!(arc(1), TRUE);
        assert_eq!(NtGdiGetDCPoint(dc, 1, &mut pos), TRUE);
        assert_eq!(pos, GdiPoint { x: 10, y: 2 });
        assert_eq!(arc(2), TRUE);
        assert_eq!(arc(3), FALSE);
        assert_eq!(crate::teb::last_error(), err::ERROR_NOT_SUPPORTED);
        assert_eq!(
            NtGdiAngleArc(dc, 12, 12, 6, 90f32.to_bits(), 90f32.to_bits()),
            TRUE
        );
        assert_eq!(NtGdiGetDCPoint(dc, 1, &mut pos), TRUE);
        assert_eq!(pos, GdiPoint { x: 6, y: 12 });
        assert_eq!(
            NtGdiAngleArc(dc, 12, 12, 6, f32::INFINITY.to_bits(), 0),
            FALSE
        );
        assert_eq!(NtGdiSelectBrush(dc, old), brush);
        assert_eq!(NtGdiSelectBitmap(dc, original), bitmap);
        for h in [brush, bitmap, dc] {
            assert_eq!(NtGdiDeleteObjectApp(h), TRUE);
        }
    }
}

#[test]
fn menu_hit_test_uses_separate_signed_coordinates() {
    bound!(NtUserMenuItemFromPoint(HWND, usize, i32, i32) -> i32);
    bound!(NtUserGetMenuItemRect(HWND, usize, u32, *mut RECT) -> BOOL);
    bound!(NtUserGetMenuBarInfo(HWND, i32, i32, *mut u8) -> BOOL);
    bound!(NtUserHiliteMenuItem(HWND, usize, u32, u32) -> BOOL);
    bound!(NtUserSetSystemMenu(HWND, usize) -> BOOL);
    bound!(NtUserDrawMenuBarTemp(HWND, usize, *mut RECT, usize, usize) -> u32);
    bound!(NtUserPrintWindow(HWND, usize, u32) -> BOOL);
    bound!(NtUserLockWindowUpdate(HWND) -> BOOL);
    bound!(NtUserScrollDC(usize, i32, i32, *const RECT, *const RECT, usize, *mut RECT) -> BOOL);
    bound!(
        NtUserScrollWindowEx(
            HWND,
            i32,
            i32,
            *const RECT,
            *const RECT,
            usize,
            *mut RECT,
            u32,
        ) -> i32
    );
    let _guard = crate::user32::TEST_SERIAL
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    unsafe {
        let hwnd = message_window();
        let menu = NtUserCreateMenu();
        let text = crate::strings::to_wide_z("&A");
        assert_eq!(u32_misc::AppendMenuW(menu, 0, 42, text.as_ptr()), TRUE);
        assert_eq!(NtUserSetMenu(hwnd, menu), TRUE);
        let mut rect = RECT::default();
        assert_eq!(NtUserGetMenuItemRect(hwnd, menu, 0, &mut rect), TRUE);
        assert!(rect.width() > 0 && rect.height() > 0);
        assert_eq!(NtUserMenuItemFromPoint(hwnd, menu, rect.left, rect.top), 0);
        assert_eq!(
            NtUserMenuItemFromPoint(hwnd, menu, rect.left - 1, rect.top),
            -1
        );
        assert_eq!(
            NtUserMenuItemFromPoint(hwnd, menu, rect.left, rect.bottom),
            -1
        );
        assert_eq!(NtUserSetMenu(hwnd, 0), TRUE);
        assert_eq!(NtUserDestroyMenu(menu), TRUE);
        assert_eq!(NtUserLockWindowUpdate(hwnd), TRUE);
        let second = NtUserLockWindowUpdate(hwnd);
        let unlocked = NtUserLockWindowUpdate(null_mut());
        assert_eq!((second, unlocked), (FALSE, TRUE));
        assert_eq!(window::DestroyWindow(hwnd), TRUE);
    }
}

#[test]
fn device_info_reports_ntstatus_and_checks_the_active_luid() {
    bound!(NtUserDisplayConfigGetDeviceInfo(*mut u8) -> NTSTATUS);
    const UNSUCCESSFUL: NTSTATUS = 0xc000_0001u32 as i32;
    const INVALID_PARAMETER: NTSTATUS = 0xc000_000du32 as i32;
    let _guard = crate::user32::TEST_SERIAL
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    unsafe {
        let mut raw = [0x81u8; 86];
        let packet = raw.as_mut_ptr().add(1);
        let header = packet.cast::<[u32; 5]>();
        assert_eq!(NtUserDisplayConfigGetDeviceInfo(null_mut()), UNSUCCESSFUL);
        header.write_unaligned([1, 20, 0, 0, 0]);
        assert_eq!(NtUserDisplayConfigGetDeviceInfo(packet), INVALID_PARAMETER);
        header.write_unaligned([1, 84, 0xffff, 0xffff, 0]);
        assert_eq!(NtUserDisplayConfigGetDeviceInfo(packet), UNSUCCESSFUL);
        assert!(raw[21..].iter().all(|&x| x == 0x81));

        let mut n = 0;
        let mut modes = 0;
        assert_eq!(NtUserGetDisplayConfigBufferSizes(2, &mut n, &mut modes), 0);
        assert!(n > 0 && modes > 0);
        let mut p = vec![0u8; n as usize * 72];
        let mut m = vec![0u8; modes as usize * 64];
        assert_eq!(
            NtUserQueryDisplayConfig(
                2,
                &mut n,
                p.as_mut_ptr(),
                &mut modes,
                m.as_mut_ptr(),
                null_mut()
            ),
            0
        );
        // Copy the source LUID and ID, including the unaligned high DWORD.
        std::ptr::copy_nonoverlapping(p.as_ptr(), packet.add(8), 12);
        assert_eq!(NtUserDisplayConfigGetDeviceInfo(packet), STATUS_SUCCESS);
        assert_eq!(
            crate::strings::from_wide(packet.add(20).cast()),
            r"\\.\DISPLAY1"
        );
        assert_eq!((raw[0], raw[85]), (0x81, 0x81));
        packet.add(16).cast::<u32>().write_unaligned(n);
        assert_eq!(NtUserDisplayConfigGetDeviceInfo(packet), UNSUCCESSFUL);
    }
}

#[test]
fn font_resource_count_and_reserved_field_fail_before_file_access() {
    bound!(NtGdiAddFontResourceW(LPCWSTR, u32, u32, u32, u32, *const u8) -> i32);
    bound!(NtGdiRemoveFontResourceW(LPCWSTR, u32, u32, u32, u32, *const u8) -> BOOL);
    unsafe {
        let name = crate::strings::to_wide_z("TestFont.ttf");
        let len = name.len() as u32;
        assert_eq!(
            NtGdiAddFontResourceW(name.as_ptr(), len, 2, 0, 0, null()),
            0
        );
        assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_PARAMETER);
        assert_eq!(
            NtGdiRemoveFontResourceW(name.as_ptr(), len, 1, 0, 0, name.as_ptr().cast()),
            FALSE
        );
        assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_PARAMETER);
    }
}

#[test]
fn path_brackets_keep_record_types_and_consume_the_closed_path() {
    bound!(NtGdiBeginPath(usize) -> BOOL);
    bound!(NtGdiEndPath(usize) -> BOOL);
    bound!(NtGdiCloseFigure(usize) -> BOOL);
    bound!(NtGdiAbortPath(usize) -> BOOL);
    bound!(NtGdiWidenPath(usize) -> BOOL);
    bound!(NtGdiFlattenPath(usize) -> BOOL);
    bound!(NtGdiFillPath(usize) -> BOOL);
    bound!(NtGdiStrokePath(usize) -> BOOL);
    bound!(NtGdiStrokeAndFillPath(usize) -> BOOL);
    bound!(NtGdiPathToRegion(usize) -> usize);
    bound!(NtGdiGetPath(usize, *mut GdiPoint, *mut u8, i32) -> i32);
    bound!(NtGdiPolyDraw(usize, *const GdiPoint, *const u8, u32) -> BOOL);
    bound!(NtGdiSelectClipPath(usize, i32) -> BOOL);
    unsafe {
        let dc = NtGdiCreateCompatibleDC(0);
        let points = [
            GdiPoint { x: 1, y: 2 },
            GdiPoint { x: 10, y: 2 },
            GdiPoint { x: 10, y: 9 },
            GdiPoint { x: 1, y: 9 },
        ];
        let types = [6u8, 2, 2, 2];
        assert_eq!(NtGdiWidenPath(dc), FALSE);
        assert_eq!(NtGdiEndPath(dc), FALSE);
        assert_eq!(NtGdiBeginPath(dc), TRUE);
        assert_eq!(NtGdiPolyDraw(dc, points.as_ptr(), types.as_ptr(), 4), TRUE);
        assert_eq!(NtGdiCloseFigure(dc), TRUE);
        assert_eq!(NtGdiGetPath(dc, null_mut(), null_mut(), 0), -1);
        assert_eq!(NtGdiEndPath(dc), TRUE);
        assert_eq!(NtGdiGetPath(dc, null_mut(), null_mut(), 0), 4);
        let mut out = [0xcau8; 34];
        let dst = out.as_mut_ptr().add(1).cast::<GdiPoint>();
        let mut kinds = [0xcau8; 4];
        assert_eq!(NtGdiGetPath(dc, dst, kinds.as_mut_ptr(), 3), -1);
        assert_eq!(out, [0xca; 34]);
        assert_eq!(NtGdiGetPath(dc, dst, kinds.as_mut_ptr(), 4), 4);
        assert_eq!(dst.cast::<[GdiPoint; 4]>().read_unaligned(), points);
        assert_eq!(kinds, [6, 2, 2, 3]);
        assert_eq!((out[0], out[33]), (0xca, 0xca));
        let region = NtGdiPathToRegion(dc);
        assert_ne!(region, 0);
        assert_eq!(NtGdiPtInRegion(region, 3, 4), TRUE);
        assert_eq!(NtGdiPtInRegion(region, 0, 0), FALSE);
        assert_eq!(NtGdiGetPath(dc, null_mut(), null_mut(), 0), -1);
        assert_eq!(NtGdiDeleteObjectApp(region), TRUE);
        assert_eq!(NtGdiDeleteObjectApp(dc), TRUE);
    }
}

#[test]
fn shell_manager_assignments_are_shared_and_retired_on_window_destroy() {
    bound!(NtUserSetShellWindowEx(HWND, HWND) -> BOOL);
    bound!(NtUserSetTaskmanWindow(HWND) -> HWND);
    bound!(NtUserSetProgmanWindow(HWND) -> HWND);
    let _guard = crate::user32::TEST_SERIAL
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    unsafe {
        let hwnd = message_window();
        assert_eq!(NtUserSetProgmanWindow(hwnd), hwnd);
        assert_eq!(window::GetProgmanWindow(), hwnd);
        assert!(NtUserSetProgmanWindow(hwnd).is_null());
        assert_eq!(NtUserSetTaskmanWindow(hwnd), hwnd);
        assert_eq!(
            NtUserCallNoParam(NTUSER_CALL_NO_PARAM_GET_TASKMAN_WINDOW),
            hwnd as usize
        );
        assert_eq!(NtUserSetShellWindowEx(hwnd, hwnd), TRUE);
        assert_eq!(
            NtUserCallNoParam(NTUSER_CALL_NO_PARAM_GET_SHELL_WINDOW),
            hwnd as usize
        );
        assert_eq!(window::DestroyWindow(hwnd), TRUE);
        assert_eq!(
            NtUserCallNoParam(NTUSER_CALL_NO_PARAM_GET_PROGMAN_WINDOW),
            0
        );
        assert!(window::GetTaskmanWindow().is_null());
        assert!(window::GetShellWindow().is_null());
    }
}

#[test]
fn font_file_query_uses_a_pointer_to_an_unaligned_u64_offset() {
    bound!(NtGdiGetRealizationInfo(usize, *mut u32) -> BOOL);
    bound!(NtGdiGetFontFileInfo(u32, u32, *mut u8, usize, *mut usize) -> BOOL);
    bound!(NtGdiGetFontFileData(u32, u32, *const u64, *mut u8, usize) -> BOOL);
    bound!(NtGdiMakeFontDir(u32, *mut u8, u32, LPCWSTR, u32) -> u32);
    unsafe {
        let dc = NtGdiCreateCompatibleDC(0);
        let mut raw = [0x99u8; 26];
        let record = raw.as_mut_ptr().add(1).cast::<u32>();
        record.write_unaligned(20);
        assert_eq!(NtGdiGetRealizationInfo(dc, record), FALSE);
        let mut buf = [0x8eu8; 6];
        let out = buf.as_mut_ptr().add(1);
        let mut invalid_dir = [0x8eu8; 253];
        let dir = invalid_dir.as_mut_ptr().add(1);
        let name = [b'a' as u16, 0];
        assert_eq!(NtGdiMakeFontDir(0, dir, 251, name.as_ptr(), 3), 0);
        assert_eq!(NtGdiMakeFontDir(0, dir, 250, name.as_ptr(), 4), 0);
        assert_eq!(invalid_dir, [0x8e; 253]);
        assert_eq!(NtGdiGetFontFileData(0, 0, null(), out, 4), FALSE);
        assert_eq!(crate::teb::last_error(), err::ERROR_NOACCESS);
        let mut needed = usize::MAX;
        assert_eq!(
            NtGdiGetFontFileInfo(0, 0, null_mut(), 0, &mut needed),
            FALSE
        );
        assert_eq!(needed, 0);
        #[cfg(target_os = "macos")]
        {
            record.write_unaligned(24);
            assert_eq!(NtGdiGetRealizationInfo(dc, record), TRUE);
            let instance = record.add(3).read_unaligned();
            assert_ne!(instance, 0);
            assert_eq!(record.add(4).read_unaligned(), 1);
            assert_eq!((raw[0], raw[25]), (0x99, 0x99));
            assert_eq!(
                NtGdiGetFontFileInfo(instance, 0, null_mut(), 0, &mut needed),
                FALSE
            );
            assert!(needed >= 24);
            let mut info = vec![0u8; needed];
            assert_eq!(
                NtGdiGetFontFileInfo(instance, 0, info.as_mut_ptr(), needed, &mut needed),
                TRUE
            );
            let size = info.as_ptr().add(8).cast::<u64>().read_unaligned();
            assert!(size > 4);
            let offset = record.cast::<u64>();
            offset.write_unaligned(0);
            assert_eq!(NtGdiGetFontFileData(instance, 0, offset, out, 4), TRUE);
            assert!(matches!(
                &buf[1..5],
                b"ttcf" | b"OTTO" | b"true" | b"\0\x01\0\0"
            ));
            assert_eq!((buf[0], buf[5]), (0x8e, 0x8e));
            offset.write_unaligned(size - 3);
            let before = buf;
            assert_eq!(NtGdiGetFontFileData(instance, 0, offset, out, 4), FALSE);
            assert_eq!(buf, before);
        }
        assert_eq!(NtGdiDeleteObjectApp(dc), TRUE);
    }
}

#[test]
fn station_names_use_counted_paths_permissions_and_atomic_entries() {
    bound!(NtUserOpenWindowStation(*const ObjectAttributes, u32) -> usize);
    bound!(
        NtUserCreateWindowStation(*const ObjectAttributes, u32, u32, u32, u32, u32, u32) -> usize
    );
    bound!(
        NtUserCreateDesktopEx(
            *const ObjectAttributes,
            *const UnicodeString,
            *const u8,
            u32,
            u32,
            u32,
        ) -> usize
    );
    bound!(NtUserSetProcessWindowStation(usize) -> BOOL);
    bound!(NtUserSetObjectInformation(usize, i32, *const u8, u32) -> BOOL);
    bound!(NtUserSwitchDesktop(usize) -> BOOL);
    let _guard = crate::user32::TEST_SERIAL
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    unsafe {
        let session: u32 = crate::teb::field(crate::teb::peb(), crate::teb::peb_off::SESSION_ID);
        let mut station_path = format!("\\Sessions\\{session}\\Windows\\WindowStations\\NtStation")
            .encode_utf16()
            .collect::<Vec<_>>();
        let mut first_name = [b'D' as u16, b'1' as u16];
        let mut second_name = [b'D' as u16, b'2' as u16];
        let descriptor = |name: &mut [u16]| UnicodeString {
            length: (name.len() * 2) as u16,
            maximum_length: (name.len() * 2) as u16,
            _pad: 0,
            buffer: name.as_mut_ptr(),
        };
        let station_name = descriptor(&mut station_path);
        let first_name = descriptor(&mut first_name);
        let second_name = descriptor(&mut second_name);
        let mut attrs = ObjectAttributes {
            length: 48,
            _pad: 0,
            root: 0,
            name: &station_name,
            attributes: 0x42,
            _pad2: 0,
            security: null(),
            qos: null(),
        };
        let mut bytes = [0x7fu8; 50];
        let unaligned = bytes.as_mut_ptr().add(1).cast::<ObjectAttributes>();
        unaligned.write_unaligned(attrs);
        assert_eq!(NtUserCreateWindowStation(unaligned, 9, 0, 0, 0, 0, 1), 0);
        assert_eq!(crate::teb::last_error(), err::ERROR_NOT_SUPPORTED);
        let station = NtUserCreateWindowStation(unaligned, 9, 0, 0, 0, 0, 0);
        assert_ne!(station, 0);
        assert_eq!((bytes[0], bytes[49]), (0x7f, 0x7f));
        assert_eq!(NtUserCreateWindowStation(unaligned, 9, 0, 0, 0, 0, 0), 0);
        assert_eq!(crate::teb::last_error(), err::ERROR_ALREADY_EXISTS);
        let limited = NtUserOpenWindowStation(&attrs, 8);
        assert_ne!(limited, 0);
        let mut buf = [0x78u8; 24];
        let p = buf.as_mut_ptr().add(1);
        let mut needed = 0;
        assert_eq!(
            NtUserBuildNameList(limited, 22, p, &mut needed),
            0xc000_0022u32 as i32
        );
        assert_eq!(buf, [0x78; 24]);
        assert_eq!(NtUserCloseWindowStation(limited), TRUE);
        assert_eq!(
            NtUserGetObjectInformation(station, 1, p, 12, &mut needed),
            TRUE
        );
        assert_eq!(p.cast::<[u32; 3]>().read_unaligned(), [1, 0, 0]);
        p.cast::<u32>().write_unaligned(0);
        assert_eq!(NtUserSetObjectInformation(station, 1, p, 12), TRUE);
        assert_eq!(crate::handles::get_flags(station as HANDLE), Some(0));
        assert_eq!(
            NtUserBuildNameList(station, 11, p, &mut needed),
            STATUS_SUCCESS
        );
        assert_eq!(needed, 10);
        assert_eq!(p.cast::<[u32; 2]>().read_unaligned(), [10, 0]);
        attrs.name = &first_name;
        attrs.root = station;
        let first = NtUserCreateDesktopEx(&attrs, null(), null(), 0, 0x1ff, 0);
        assert_ne!(first, 0);
        attrs.name = &second_name;
        let second = NtUserCreateDesktopEx(&attrs, null(), null(), 0, 0x1ff, 0);
        assert_ne!(second, 0);
        assert_eq!(NtUserSetProcessWindowStation(first), FALSE);
        assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_HANDLE);
        assert_eq!(NtUserSwitchDesktop(first), FALSE);
        assert_eq!(crate::teb::last_error(), err::ERROR_ACCESS_DENIED);
        assert_eq!(
            NtUserBuildNameList(station, 21, p, &mut needed),
            BUFFER_TOO_SMALL
        );
        assert_eq!(needed, 22);
        assert_eq!(p.cast::<[u32; 2]>().read_unaligned(), [16, 2]);
        assert_eq!(p.add(8).cast::<[u16; 4]>().read_unaligned(), [68, 49, 0, 0]);
        assert_eq!(buf[17], 0x78);
        assert_eq!(
            NtUserBuildNameList(station, 22, p, &mut needed),
            STATUS_SUCCESS
        );
        assert_eq!(p.cast::<[u32; 2]>().read_unaligned(), [22, 2]);
        assert_eq!(
            p.add(8).cast::<[u16; 7]>().read_unaligned(),
            [68, 49, 0, 68, 50, 0, 0]
        );
        assert_eq!((buf[0], buf[23]), (0x78, 0x78));
        let mut bottom = null_mut();
        assert_eq!(
            NtUserBuildHwndList(
                second,
                null_mut(),
                FALSE,
                FALSE,
                0,
                1,
                &mut bottom,
                &mut needed
            ),
            STATUS_SUCCESS
        );
        assert_eq!((bottom as usize, needed), (1, 1));
        assert_eq!(NtUserCloseDesktop(first), TRUE);
        assert_eq!(NtUserCloseDesktop(second), TRUE);
        assert_eq!(NtUserCloseWindowStation(station), TRUE);
        assert_eq!(
            NtUserBuildNameList(station, 22, p, &mut needed),
            INVALID_HANDLE
        );
    }
}

#[test]
fn layered_updates_reject_invalid_targets_and_unavailable_compositor() {
    bound!(
        NtUserUpdateLayeredWindow(
            HWND,
            usize,
            *const POINT,
            *const GdiSize,
            usize,
            *const POINT,
            u32,
            *const u32,
            u32,
            *const RECT,
        ) -> BOOL
    );
    let _guard = crate::user32::TEST_SERIAL
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    std::thread::spawn(|| unsafe {
        let dirty = RECT::new(1, 1, 4, 4);
        let update = |hwnd| {
            NtUserUpdateLayeredWindow(hwnd, 0, null(), null(), 0, null(), 0, null(), 4, &dirty)
        };
        assert_eq!(update(null_mut()), FALSE);
        assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_WINDOW_HANDLE);
        let hwnd = message_window();
        assert_eq!(update(hwnd), FALSE);
        assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_PARAMETER);
        let old_style = window::GetWindowLongW(hwnd, -20);
        NtUserSetWindowLong(hwnd, -20, old_style | 0x0008_0000, FALSE);
        assert_eq!(update(hwnd), FALSE);
        assert_eq!(crate::teb::last_error(), err::ERROR_NOT_SUPPORTED);
        assert_eq!(NtUserDestroyWindow(hwnd), TRUE);
    })
    .join()
    .unwrap();
}

#[test]
fn dib_transfers_honor_slot_order_and_byte_limits_before_any_side_effect() {
    assert_eq!(
        crate::lookup("win32u.dll", "NtGdiCreateDIBitmapInternal"),
        Some(crate::bridge_entry!(NtGdiCreateDIBitmapInternal))
    );
    assert_eq!(
        crate::lookup("win32u.dll", "NtGdiSetDIBitsToDeviceInternal"),
        Some(crate::bridge_entry!(NtGdiSetDIBitsToDeviceInternal))
    );
    assert_eq!(
        crate::lookup("win32u.dll", "NtGdiStretchDIBitsInternal"),
        Some(crate::bridge_entry!(NtGdiStretchDIBitsInternal))
    );
    unsafe {
        let dc = NtGdiCreateCompatibleDC(0);
        let dst = NtGdiCreateBitmap(4, 1, 1, 32, null());
        let old = NtGdiSelectBitmap(dc, dst);
        assert_ne!(old, 0);
        let mut header = [0x44u8; 42];
        let info = header.as_mut_ptr().add(1);
        info.cast::<[u32; 10]>()
            .write_unaligned([40, 2, 1, 0x0020_0001, 0, 8, 0, 0, 0, 0]);
        let mut slab = [0x9au8; 10];
        let bits = slab.as_mut_ptr().add(1);
        bits.cast::<[u32; 2]>().write_unaligned([0xff, 0xff0000]);
        let make = |max_info, max_bits, flags| {
            NtGdiCreateDIBitmapInternal(
                dc,
                2,
                1,
                4,
                bits,
                info,
                0,
                max_info,
                max_bits,
                flags,
                null_mut(),
            )
        };
        assert_eq!(make(39, 8, 0), 0);
        assert_eq!(make(40, 7, 0), 0);
        assert_eq!(make(40, 8, 1), 0);
        let bitmap = make(40, 8, 0);
        assert_ne!(bitmap, 0);
        let empty =
            NtGdiCreateDIBitmapInternal(dc, 2, 1, 0, null(), null(), 0, 0, 0, 0, null_mut());
        assert_ne!(empty, 0);
        let set = |max_bits, max_info, transform| {
            NtGdiSetDIBitsToDeviceInternal(
                dc, 1, 0, 2, 1, 0, 0, 0, 1, bits, info, 0, max_bits, max_info, FALSE, transform,
            )
        };
        assert_eq!(set(7, 40, null_mut()), 0);
        assert_eq!(set(8, 39, null_mut()), 0);
        assert_eq!(set(8, 40, bitmap as HANDLE), 0);
        assert_eq!(NtGdiGetPixel(dc, 1, 0), 0);
        assert_eq!(set(8, 40, null_mut()), 1);
        assert_eq!(NtGdiGetPixel(dc, 1, 0), 0xff0000);
        assert_eq!(NtGdiGetPixel(dc, 2, 0), 0xff);
        let stretch = |max_info, max_bits| {
            NtGdiStretchDIBitsInternal(
                dc,
                0,
                0,
                4,
                1,
                0,
                0,
                2,
                1,
                bits,
                info,
                0,
                0x00cc_0020,
                max_info,
                max_bits,
                null_mut(),
            )
        };
        assert_eq!(stretch(39, 8), 0);
        assert_eq!(stretch(40, 7), 0);
        assert_eq!(NtGdiGetPixel(dc, 0, 0), 0);
        assert_eq!(stretch(40, 8), 1);
        assert_eq!(NtGdiGetPixel(dc, 0, 0), 0xff0000);
        assert_eq!(NtGdiGetPixel(dc, 3, 0), 0xff);
        assert_eq!(
            NtGdiSetDIBitsToDeviceInternal(
                dc,
                0,
                0,
                0,
                0,
                0,
                0,
                0,
                1,
                bits,
                info,
                0,
                8,
                40,
                FALSE,
                empty as HANDLE
            ),
            1
        );
        let mut raw = [0x65u8; 10];
        let out = raw.as_mut_ptr().add(1);
        assert_eq!(
            NtGdiGetDIBitsInternal(dc, bitmap, 0, 1, out, info, 0, 7, 40),
            0
        );
        assert_eq!(raw, [0x65; 10]);
        assert_eq!(
            NtGdiGetDIBitsInternal(dc, bitmap, 0, 1, out, info, 0, 8, 39),
            0
        );
        assert_eq!(raw, [0x65; 10]);
        for source in [bitmap, empty] {
            assert_eq!(
                NtGdiGetDIBitsInternal(dc, source, 0, 1, out, info, 0, 8, 40),
                1
            );
            assert_eq!(&raw[1..4], &[255, 0, 0]);
            assert_eq!(&raw[5..8], &[0, 0, 255]);
            assert_eq!((raw[0], raw[9]), (0x65, 0x65));
            assert_eq!(NtGdiDeleteObjectApp(source), TRUE);
        }
        let mut storage = 1usize as *mut c_void;
        assert_eq!(
            NtGdiCreateDIBSection(dc, null_mut(), 0, info, 0, 39, 0, 0, &mut storage),
            0
        );
        assert!(storage.is_null());
        assert_eq!(
            NtGdiCreateDIBSection(dc, 1usize as HANDLE, 0, info, 0, 40, 0, 0, &mut storage),
            0
        );
        assert!(storage.is_null());
        assert_eq!(
            NtGdiCreateDIBSection(dc, null_mut(), 0, info, 0, 40, 1, 0, &mut storage),
            0
        );
        assert_eq!(crate::teb::last_error(), err::ERROR_NOT_SUPPORTED);
        assert!(storage.is_null());
        let dib = NtGdiCreateDIBSection(dc, null_mut(), 0, info, 0, 40, 0, 0, &mut storage);
        assert_ne!(dib, 0);
        assert!(!storage.is_null());
        assert_eq!(NtGdiDeleteObjectApp(dib), TRUE);
        assert_eq!((header[0], header[41]), (0x44, 0x44));
        assert_eq!((slab[0], slab[9]), (0x9a, 0x9a));
        assert_eq!(NtGdiSelectBitmap(dc, old), dst);
        assert_eq!(NtGdiDeleteObjectApp(dst), TRUE);
        assert_eq!(NtGdiDeleteObjectApp(dc), TRUE);
    }
}

#[test]
fn create_window_consumes_all_seventeen_slots_and_captures_counted_titles() {
    // A naked x64 thunk and a variadic ARM64 home-space adapter both
    // consume the same 17-slot frame. The x64 guest covers the actual entry.
    assert_eq!(
        crate::lookup("win32u.dll", "NtUserCreateWindowEx"),
        Some(NtUserCreateWindowEx as *const ())
    );
    let _guard = crate::user32::TEST_SERIAL
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    std::thread::spawn(|| unsafe {
        let mut class_name = crate::strings::to_wide_z("Static");
        class_name[6] = 0x4242;
        let class = UnicodeString {
            length: 12,
            maximum_length: 12,
            _pad: 0,
            buffer: class_name.as_mut_ptr(),
        };
        let mut raw = [0xaau8; 12];
        let name = raw.as_mut_ptr().add(1).cast::<u16>();
        name.cast::<[u16; 4]>().write_unaligned([65, 66, 67, 68]);
        let mut bytes = [0x4cu8; 18];
        let descriptor = bytes.as_mut_ptr().add(1).cast::<UnicodeString>();
        descriptor.write_unaligned(UnicodeString {
            length: 8,
            maximum_length: 8,
            _pad: 0,
            buffer: name,
        });
        let mut slots = [0u64; 17];
        slots[1] = &class as *const _ as u64;
        slots[3] = descriptor as u64;
        slots[5] = (-7i32) as u64;
        slots[6] = 11;
        slots[7] = 91;
        slots[8] = 30;
        slots[9] = window::HWND_MESSAGE as u64;
        slots[11] = 0x1234_5678_0000;
        slots[14] = 0x1234_9999_0000;
        slots[15] = class_name.as_ptr() as u64;
        slots[16] = 2;
        assert!(classes::create_with_slots(slots).is_null());
        assert_eq!(crate::teb::last_error(), err::ERROR_NOT_SUPPORTED);
        slots[16] = 0x3456_0000_0001;
        slots[13] = 1;
        assert!(classes::create_with_slots(slots).is_null());
        assert_eq!(crate::teb::last_error(), err::ERROR_NOT_SUPPORTED);
        slots[13] = 0;
        name.write_unaligned(0);
        assert!(classes::create_with_slots(slots).is_null());
        assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_PARAMETER);
        name.write_unaligned(65);
        let h = classes::create_with_slots(slots);
        assert!(!h.is_null());
        assert_eq!(window::GetWindowLongPtrW(h, -6) as u64, slots[14]);
        name.write_unaligned(99);
        let mut text = [0xffffu16; 6];
        assert_eq!(NtUserInternalGetWindowText(h, text.as_mut_ptr(), 6), 4);
        assert_eq!(text, [65, 66, 67, 68, 0, 0xffff]);
        assert_eq!(NtUserDestroyWindow(h), TRUE);
        slots[14] = 0;
        slots[15] = NtUserGetClassInfoEx(null_mut(), &class, null_mut(), null_mut(), FALSE) as u64;
        assert_ne!(slots[15], 0);
        slots[16] = 0;
        let h = classes::create_with_slots(slots);
        assert!(!h.is_null());
        assert_eq!(window::GetWindowLongPtrW(h, -6) as u64, slots[11]);
        assert_eq!(NtUserDestroyWindow(h), TRUE);
        slots[15] ^= 1;
        assert!(classes::create_with_slots(slots).is_null());
        assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_PARAMETER);
        assert_eq!(
            (bytes[0], bytes[17], raw[0], raw[11]),
            (0x4c, 0x4c, 0xaa, 0xaa)
        );
    })
    .join()
    .unwrap();
}

#[test]
fn dib_brush_owns_a_bounded_snapshot_of_the_callers_pattern() {
    bound!(NtGdiCreateDIBBrush(*const u8, u32, u32, BOOL, BOOL, *const c_void) -> usize);
    bound!(NtGdiCreatePatternBrushInternal(usize, BOOL, BOOL) -> usize);
    const PATCOPY: u32 = 0x00f0_0021;
    unsafe {
        let dc = NtGdiCreateCompatibleDC(0);
        let dst = NtGdiCreateBitmap(4, 1, 1, 32, null());
        let old = NtGdiSelectBitmap(dc, dst);
        assert_ne!(old, 0);
        let mut raw = [0x44u8; 50];
        let src = raw.as_mut_ptr().add(1);
        src.cast::<[u32; 12]>().write_unaligned([
            40,
            2,
            1,
            0x0020_0001,
            0,
            8,
            0,
            0,
            0,
            0,
            0xff,
            0xff0000,
        ]);
        assert_eq!(NtGdiCreateDIBBrush(src, 0, 47, FALSE, FALSE, null()), 0);
        assert_eq!(NtGdiCreateDIBBrush(src, 0, 48, TRUE, FALSE, null()), 0);
        let brush = NtGdiCreateDIBBrush(src, 0, 48, FALSE, FALSE, src.cast());
        assert_ne!(brush, 0);
        let bm = NtGdiCreateBitmap(2, 1, 1, 32, src.add(40));
        assert_ne!(bm, 0);
        assert_eq!(NtGdiCreatePatternBrushInternal(bm, TRUE, FALSE), 0);
        let pattern = NtGdiCreatePatternBrushInternal(bm, FALSE, FALSE);
        assert_ne!(pattern, 0);
        assert_eq!(NtGdiDeleteObjectApp(bm), TRUE);
        assert_eq!(NtGdiCreatePatternBrushInternal(bm, FALSE, FALSE), 0);
        assert_eq!((raw[0], raw[49]), (0x44, 0x44));
        raw.fill(0);
        for handle in [brush, pattern] {
            let previous = NtGdiSelectBrush(dc, handle);
            assert_ne!(previous, 0);
            assert_eq!(NtGdiPatBlt(dc, 0, 0, 4, 1, PATCOPY), TRUE);
            assert_eq!(NtGdiGetPixel(dc, 0, 0), 0xff0000);
            assert_eq!(NtGdiGetPixel(dc, 3, 0), 0xff);
            assert_eq!(NtGdiSelectBrush(dc, previous), handle);
            assert_eq!(NtGdiDeleteObjectApp(handle), TRUE);
        }
        assert_eq!(NtGdiSelectBitmap(dc, old), dst);
        assert_eq!(NtGdiDeleteObjectApp(dst), TRUE);
        assert_eq!(NtGdiDeleteObjectApp(dc), TRUE);
    }
}

#[test]
fn mouse_pointer_syscalls_share_user32_types_and_reject_non_mouse_devices() {
    bound!(NtUserGetMouseMovePointsEx(u32, *const u8, *mut u8, i32, u32) -> i32);
    bound!(NtUserGetPointerType(u32, *mut u32) -> BOOL);
    bound!(NtUserGetPointerDeviceRects(HANDLE, *mut RECT, *mut RECT) -> BOOL);
    bound!(NtUserEnableMouseInPointer(BOOL) -> BOOL);
    bound!(NtUserEnableMouseInPointerForThread() -> BOOL);
    bound!(NtUserIsMouseInPointerEnabled() -> BOOL);
    bound!(NtUserInitializeTouchInjection(u32, u32) -> BOOL);
    bound!(
        NtUserGetPointerInfoList(
            u32,
            u32,
            usize,
            usize,
            usize,
            *mut u32,
            *mut u32,
            *mut u8,
        ) -> BOOL
    );
    unsafe {
        assert_eq!(NtUserInitializeTouchInjection(0, 1), FALSE);
        assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_PARAMETER);
        let mut raw = [0x7du8; 34];
        let p = raw.as_mut_ptr().add(1);
        let kind = p.cast::<u32>();
        assert_eq!(NtUserGetPointerType(0, kind), FALSE);
        assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_PARAMETER);
        assert_eq!(NtUserGetPointerType(1, null_mut()), FALSE);
        assert_eq!(raw, [0x7d; 34]);
        assert_eq!(NtUserGetPointerType(1, kind), TRUE);
        assert_eq!(kind.read_unaligned(), 4);
        let device = p.cast::<RECT>();
        let display = device.add(1);
        assert_eq!(
            NtUserGetPointerDeviceRects(null_mut(), device, display),
            FALSE
        );
        assert_eq!(crate::teb::last_error(), 232);
        assert_eq!(
            NtUserGetPointerDeviceRects(INVALID_HANDLE_VALUE, device, display),
            TRUE
        );
        let screen = u32_misc::virtual_screen();
        assert_eq!(display.read_unaligned(), screen);
        let units = device.read_unaligned();
        assert_eq!((units.left, units.top), (0, 0));
        assert_eq!(
            units.right,
            (screen.width() as i64 * 2540 / window::dpi() as i64) as i32
        );
        assert_eq!(
            units.bottom,
            (screen.height() as i64 * 2540 / window::dpi() as i64) as i32
        );
        assert_eq!((raw[0], raw[33]), (0x7d, 0x7d));
        let (mut entries, mut pointers) = (2u32, 3u32);
        assert_eq!(
            NtUserGetPointerInfoList(1, 1, 0, 0, 95, &mut entries, &mut pointers, p),
            FALSE
        );
        for (id, kind, first, second, size) in [
            (1, 2, 0, 0, 144),
            (2, 2, 0, 0, 120),
            (2, 3, 0, 0, 144),
            (2, 2, 1, 0, 144),
            (2, 3, 0, usize::MAX, 120),
        ] {
            assert_eq!(
                NtUserGetPointerInfoList(
                    id,
                    kind,
                    first,
                    second,
                    size,
                    &mut entries,
                    &mut pointers,
                    p
                ),
                FALSE,
            );
            assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_PARAMETER);
        }
        assert_eq!((entries, pointers), (2, 3));
        assert_eq!(
            NtUserGetMouseMovePointsEx(24, null(), null_mut(), 65, 1),
            -1
        );
        assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_PARAMETER);
    }
}

#[test]
fn caption_background_and_virtual_layer_geometry_use_real_dc_and_window_state() {
    bound!(NtUserDrawCaptionTemp(HWND, usize, *const RECT, usize, usize, LPCWSTR, u32) -> BOOL);
    let _guard = crate::user32::TEST_SERIAL
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    std::thread::spawn(|| unsafe {
        let dc = NtGdiCreateCompatibleDC(0);
        let bitmap = NtGdiCreateBitmap(64, 20, 1, 32, null());
        let old = NtGdiSelectBitmap(dc, bitmap);
        let bounds = RECT::new(0, 0, 64, 20);
        assert_eq!(
            NtUserDrawCaptionTemp(null_mut(), dc, &bounds, 0, 0, null(), 0x2000),
            FALSE
        );
        assert_eq!(
            NtUserDrawCaptionTemp(null_mut(), dc, &bounds, 0, 0, null(), 1),
            TRUE
        );
        assert_eq!(NtGdiGetPixel(dc, 10, 10), u32_misc::GetSysColor(2));
        let h = window::create_virtual_dialog_hwnd(
            "NtLayerUpdateTest",
            "",
            0,
            crate::user32::WNDPROC_HANDLE_DEF_WINDOW_W,
        ) as HWND;
        let ex = window::GetWindowLongW(h, -20);
        NtUserSetWindowLong(h, -20, ex | 0x0008_0000, FALSE);
        let position = POINT { x: 21, y: 33 };
        let size = GdiSize { cx: 64, cy: 20 };
        assert_eq!(
            NtUserUpdateLayeredWindow(h, 0, &position, &size, dc, null(), 0, null(), 4, &bounds),
            TRUE
        );
        let mut rect = RECT::default();
        assert_eq!(window::GetWindowRect(h, &mut rect), TRUE);
        assert_eq!(rect, RECT::new(21, 33, 85, 53));
        assert_eq!(NtUserDestroyWindow(h), TRUE);
        assert_eq!(NtGdiSelectBitmap(dc, old), bitmap);
        assert_eq!(NtGdiDeleteObjectApp(bitmap), TRUE);
        assert_eq!(NtGdiDeleteObjectApp(dc), TRUE);
    })
    .join()
    .unwrap();
}

#[test]
fn dib_section_retains_shared_storage_at_a_nonzero_offset() {
    use crate::kernel32::file::{CreateFileMappingW, MapViewOfFile, UnmapViewOfFile};
    unsafe {
        let section = CreateFileMappingW(INVALID_HANDLE_VALUE, null_mut(), 4, 0, 65536, null());
        assert!(!section.is_null());
        let view = MapViewOfFile(section, 2, 0, 0, 128);
        assert!(!view.is_null());
        let info = [40u32, 2, 1, 0x0020_0001, 0, 8, 0, 0, 0, 0];
        let mut bits = null_mut();
        let bitmap =
            NtGdiCreateDIBSection(0, section, 16, info.as_ptr().cast(), 0, 40, 0, 0, &mut bits);
        assert_ne!(bitmap, 0);
        assert!(!bits.is_null());
        assert!(crate::handles::close(section));
        view.cast::<u8>()
            .add(16)
            .cast::<u32>()
            .write_unaligned(0x10203040);
        assert_eq!(bits.cast::<u32>().read_unaligned(), 0x10203040);
        bits.cast::<u32>().add(1).write_unaligned(0x40506070);
        assert_eq!(
            view.cast::<u8>().add(20).cast::<u32>().read_unaligned(),
            0x40506070
        );
        assert_eq!(NtGdiDeleteObjectApp(bitmap), TRUE);
        assert_eq!(UnmapViewOfFile(view), TRUE);
    }
}

#[test]
fn affine_bitmap_calls_preserve_mask_origin_and_validate_background_before_blit() {
    assert_eq!(
        crate::lookup("win32u.dll", "NtGdiMaskBlt"),
        Some(crate::bridge_entry!(NtGdiMaskBlt))
    );
    assert_eq!(
        crate::lookup("win32u.dll", "NtGdiPlgBlt"),
        Some(crate::bridge_entry!(NtGdiPlgBlt))
    );
    unsafe {
        let dc = NtGdiCreateCompatibleDC(0);
        let bitmap = NtGdiCreateBitmap(4, 2, 1, 32, null());
        let old = NtGdiSelectBitmap(dc, bitmap);
        let mask = NtGdiCreateBitmap(3, 1, 1, 1, [0x40, 0].as_ptr());
        assert_ne!(old, 0);
        assert_ne!(mask, 0);
        let red = 0xff;
        let blue = 0xff0000;
        NtGdiSetPixel(dc, 0, 0, red);
        NtGdiSetPixel(dc, 1, 0, blue);
        let masked = |color| NtGdiMaskBlt(dc, 2, 0, 2, 1, dc, 0, 0, mask, 1, 0, 0xaacc_0020, color);
        assert_eq!(masked(5), FALSE);
        assert_eq!(crate::teb::last_error(), err::ERROR_NOT_SUPPORTED);
        assert_eq!(NtGdiGetPixel(dc, 2, 0), 0);
        assert_eq!(masked(0), TRUE);
        assert_eq!(NtGdiGetPixel(dc, 2, 0), red);
        assert_eq!(NtGdiGetPixel(dc, 3, 0), 0);

        let mut bytes = [0xcdu8; 26];
        let points = bytes.as_mut_ptr().add(1).cast::<GdiPoint>();
        points.cast::<[GdiPoint; 3]>().write_unaligned([
            GdiPoint { x: 1, y: 1 },
            GdiPoint { x: 3, y: 1 },
            GdiPoint { x: 1, y: 2 },
        ]);
        let plg = |color| NtGdiPlgBlt(dc, points, dc, 0, 0, 2, 1, 0, 0, 0, color);
        assert_eq!(plg(7), FALSE);
        assert_eq!(crate::teb::last_error(), err::ERROR_NOT_SUPPORTED);
        assert_eq!(NtGdiGetPixel(dc, 1, 1), 0);
        assert_eq!(plg(0), TRUE);
        assert_eq!(NtGdiGetPixel(dc, 1, 1), red);
        assert_eq!(NtGdiGetPixel(dc, 2, 1), blue);
        assert_eq!((bytes[0], bytes[25]), (0xcd, 0xcd));
        assert_eq!(NtGdiSelectBitmap(dc, old), bitmap);
        for handle in [bitmap, mask, dc] {
            assert_eq!(NtGdiDeleteObjectApp(handle), TRUE);
        }
    }
}

#[test]
fn drag_detector_compares_client_coordinates_and_releases_only_its_own_capture() {
    use crate::user32::{make_long, wm};
    bound!(NtUserDragDetect(HWND, i32, i32) -> BOOL);
    bound!(NtUserModifyUserStartupInfoFlags(u32, u32) -> BOOL);
    let _guard = crate::user32::TEST_SERIAL
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    std::thread::spawn(|| unsafe {
        // Exercise the real flags path without consuming any first-window settings.
        assert_eq!(NtUserModifyUserStartupInfoFlags(0, 0), TRUE);
        let user = crate::lookup("user32.dll", "DragDetect");
        assert_eq!(user, Some(input::DragDetect as *const ()));
        let hwnd = message_window();
        let mut saved = [0; 256];
        assert_eq!(NtUserGetKeyboardState(saved.as_mut_ptr()), TRUE);
        let mut held = [0; 256];
        assert_eq!(NtUserSetKeyboardState(held.as_ptr()), TRUE);
        assert_eq!(NtUserDragDetect(hwnd, 0, 0), FALSE);
        assert!(input::GetCapture().is_null());
        held[1] = 0x80;
        assert_eq!(NtUserSetKeyboardState(held.as_ptr()), TRUE);
        let dx = u32_misc::GetSystemMetrics(68);
        let dy = u32_misc::GetSystemMetrics(69);
        let motion = |x, y| {
            assert_eq!(
                NtUserPostMessage(hwnd, wm::MOUSEMOVE, 1, make_long(x, y)),
                TRUE
            )
        };
        let up = || assert_eq!(NtUserPostMessage(hwnd, wm::LBUTTONUP, 0, 0), TRUE);
        let start = (-40i32, 91i32);
        motion(start.0 - dx, start.1 + dy - 1);
        up();
        assert_eq!(NtUserDragDetect(hwnd, start.0, start.1), FALSE);
        assert!(input::GetCapture().is_null());

        motion(start.0 + dx, start.1);
        up();
        assert_eq!(NtUserDragDetect(hwnd, start.0, start.1), TRUE);
        assert!(input::GetCapture().is_null());
        let mut msg = MSG::default();
        let take = |m: &mut MSG| message::PeekMessageW(m, null_mut(), 0, 0, message::PM_REMOVE);
        assert_eq!(take(&mut msg), TRUE);
        assert_eq!(msg.message, wm::LBUTTONUP);
        assert_eq!(NtUserPostMessage(hwnd, wm::KEYDOWN, 0x1b, 0), TRUE);
        motion(300, 300);
        up();
        assert_eq!(NtUserDragDetect(hwnd, start.0, start.1), FALSE);
        assert!(input::GetCapture().is_null());
        for ty in [wm::KEYDOWN, wm::MOUSEMOVE, wm::LBUTTONUP] {
            assert_eq!(take(&mut msg), TRUE);
            assert_eq!(msg.message, ty);
        }
        message::PostQuitMessage(44);
        assert_eq!(NtUserDragDetect(hwnd, i32::MIN, i32::MAX), FALSE);
        assert!(input::GetCapture().is_null());
        assert_eq!(take(&mut msg), TRUE);
        assert_eq!((msg.message, msg.wparam), (wm::QUIT, 44));
        assert_eq!(NtUserSetKeyboardState(saved.as_ptr()), TRUE);
        assert_eq!(NtUserDestroyWindow(hwnd), TRUE);
    })
    .join()
    .unwrap();
}

#[test]
fn memory_dc_descriptor_shares_guest_pitch_and_rejects_unmatched_destructors() {
    bound!(NtGdiDdDDICreateDCFromMemory(*mut u8) -> NTSTATUS);
    bound!(NtGdiDdDDIDestroyDCFromMemory(*const u8) -> NTSTATUS);
    const BAD_ARGS: NTSTATUS = 0xc000000du32 as i32;
    unsafe {
        let device = NtGdiCreateCompatibleDC(0);
        let mut data = [0x88u8; 26];
        let mut storage = [0x22u8; 58];
        let desc = storage.as_mut_ptr().add(1);
        let pixels = data.as_mut_ptr().add(1);
        desc.cast::<*mut u8>().write_unaligned(pixels);
        desc.add(8)
            .cast::<[u32; 4]>()
            .write_unaligned([21, 2, 2, 4]);
        desc.add(24)
            .cast::<[usize; 2]>()
            .write_unaligned([device, 0]);
        assert_eq!(NtGdiDdDDICreateDCFromMemory(desc), BAD_ARGS);
        assert_eq!(&storage[41..], &[0x22; 17]);
        desc.add(20).cast::<u32>().write_unaligned(12);
        assert_eq!(NtGdiDdDDICreateDCFromMemory(desc), 0);
        let pair = desc.add(40);
        let [dc, bitmap] = pair.cast::<[usize; 2]>().read_unaligned();
        assert_ne!(dc, 0);
        assert_ne!(bitmap, 0);
        assert_eq!(NtGdiSetPixel(dc, 1, 1, 0x0012_3456), 0x0012_3456);
        assert_eq!(&data[17..20], &[0x12, 0x34, 0x56]);
        assert_eq!(&data[9..13], &[0x88; 4]);
        assert_eq!(
            NtGdiDdDDIDestroyDCFromMemory([device, bitmap].as_ptr().cast()),
            BAD_ARGS
        );
        assert_eq!(NtGdiGetPixel(dc, 1, 1), 0x0012_3456);
        assert_eq!(NtGdiDdDDIDestroyDCFromMemory(pair), 0);
        assert_eq!(NtGdiDdDDIDestroyDCFromMemory(pair), BAD_ARGS);
        assert_eq!((data[0], data[25]), (0x88, 0x88));
        assert_eq!((storage[0], storage[57]), (0x22, 0x22));
        assert_eq!(NtGdiDeleteObjectApp(device), TRUE);
    }
}

#[test]
fn kmt_enumerates_only_the_dxgi_adapter_and_keeps_independent_local_handles() {
    bound!(NtGdiDdDDIEnumAdapters(*mut u8) -> NTSTATUS);
    bound!(NtGdiDdDDIEnumAdapters2(*mut u8) -> NTSTATUS);
    bound!(NtGdiDdDDIOpenAdapterFromDeviceName(*mut u8) -> NTSTATUS);
    bound!(NtGdiDdDDIOpenAdapterFromHdc(*mut u8) -> NTSTATUS);
    bound!(NtGdiDdDDIOpenAdapterFromLuid(*mut c_void) -> NTSTATUS);
    bound!(NtGdiDdDDIQueryAdapterInfo(*mut u8) -> NTSTATUS);
    bound!(NtGdiDdDDICloseAdapter(*const u8) -> NTSTATUS);
    const BAD: NTSTATUS = 0xc000000du32 as i32;
    let _guard = crate::user32::TEST_SERIAL
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    unsafe {
        let mut desc = [0xb5u8; 26];
        let p = desc.as_mut_ptr().add(1);
        let mut record = [0xb6u8; 22];
        let info = record.as_mut_ptr().add(1);
        let close = |handle: u32| NtGdiDdDDICloseAdapter((&handle as *const u32).cast());
        assert_eq!(NtGdiDdDDIEnumAdapters2(null_mut()), BAD);
        assert_eq!(NtGdiDdDDIEnumAdapters(null_mut()), BAD);
        assert_eq!(NtGdiDdDDICloseAdapter(null()), BAD);
        assert_eq!(close(0), BAD);
        p.add(8).cast::<usize>().write_unaligned(0);
        assert_eq!(NtGdiDdDDIEnumAdapters2(p), 0);
        assert_eq!(p.cast::<u32>().read_unaligned(), 34);
        assert_eq!(&desc[5..9], &[0xb5; 4]);
        p.add(8).cast::<*mut u8>().write_unaligned(info);
        let luid = crate::dxgi::adapter::adapter_luid();
        let mut fixed = [0x19u8; 326];
        let a = fixed.as_mut_ptr().add(1);
        assert_eq!(NtGdiDdDDIEnumAdapters(a), 0);
        assert_eq!(a.cast::<u32>().read_unaligned(), (luid != 0) as u32);
        if luid == 0 {
            assert_eq!(NtGdiDdDDIEnumAdapters2(p), 0);
            assert_eq!(p.cast::<u32>().read_unaligned(), 0);
            assert_eq!(record, [0xb6; 22]);
            assert!(fixed[5..].iter().all(|b| *b == 0x19));
            p.cast::<u64>().write_unaligned(0x63a);
            assert_eq!(NtGdiDdDDIOpenAdapterFromLuid(p.cast()), BAD);
            return;
        }
        assert!(fixed[25..].iter().all(|b| *b == 0x19));
        assert_eq!(a.add(8).cast::<u64>().read_unaligned(), luid);
        assert_eq!(close(a.add(4).cast::<u32>().read_unaligned()), 0);
        p.cast::<u32>().write_unaligned(0);
        assert_eq!(NtGdiDdDDIEnumAdapters2(p), 0xc0000023u32 as i32);
        assert_eq!(record, [0xb6; 22]);
        p.cast::<u32>().write_unaligned(1);
        assert_eq!(NtGdiDdDDIEnumAdapters2(p), 0);
        let first = info.cast::<u32>().read_unaligned();
        assert_ne!(first & 0xc000_0000, 0);
        assert_eq!(first & 0x3f, 0);
        assert_eq!(info.add(4).cast::<u64>().read_unaligned(), luid);
        assert_eq!(
            info.add(12).cast::<u32>().read_unaligned() as usize,
            crate::macos::display::monitors().len()
        );
        assert_eq!(info.add(16).cast::<BOOL>().read_unaligned(), FALSE);
        assert_eq!((record[0], record[21]), (0xb6, 0xb6));
        let h = p.add(8).cast::<u32>();
        h.write_unaligned(0x7777_8888);
        p.cast::<u64>().write_unaligned(!luid);
        assert_eq!(NtGdiDdDDIOpenAdapterFromLuid(p.cast()), BAD);
        assert_eq!(h.read_unaligned(), 0x7777_8888);
        p.cast::<u64>().write_unaligned(luid);
        assert_eq!(NtGdiDdDDIOpenAdapterFromLuid(p.cast()), 0);
        let second = h.read_unaligned();
        assert_ne!(second, first);
        assert_eq!(close(first), 0);
        assert_eq!(close(first), BAD);
        assert_eq!(close(second | 2), BAD);
        let mut data = [0x59u8; 10];
        let out = data.as_mut_ptr().add(1);
        let ask = |handle: u32, kind: u32, size: u32| {
            p.cast::<[u32; 2]>().write_unaligned([handle, kind]);
            p.add(8).cast::<*mut u8>().write_unaligned(out);
            p.add(16).cast::<u32>().write_unaligned(size);
            NtGdiDdDDIQueryAdapterInfo(p)
        };
        assert_eq!(ask(first, 18, 8), BAD);
        assert_eq!(ask(second, 18, 7), BAD);
        assert_eq!(ask(second, 0xffff, 8), STATUS_NOT_IMPLEMENTED);
        assert_eq!(data, [0x59; 10]);
        assert_eq!(ask(second, 11, 4), 0);
        assert_eq!(out.cast::<u32>().read_unaligned(), 0);
        assert_eq!(ask(second, 15, 4), 0);
        assert_eq!(out.cast::<u32>().read_unaligned(), 3);
        assert_eq!(ask(second, 30, 4), 0);
        assert_eq!(out.cast::<u32>().read_unaligned(), 1);
        assert_eq!(ask(second, 18, 8), 0);
        assert_eq!(
            out.cast::<u64>().read_unaligned(),
            crate::dxgi::adapter::UMD_DRIVER_VERSION
        );
        assert_eq!((data[0], data[9]), (0x59, 0x59));
        let display = crate::misc::setupapi::primary_display_adapter();
        let expected = crate::strings::to_wide_z(&display.name);
        for kind in [65, 66] {
            let mut description = vec![0x5cu8; 8194];
            let target = description.as_mut_ptr().add(1);
            p.cast::<[u32; 2]>().write_unaligned([second, kind]);
            p.add(8).cast::<*mut u8>().write_unaligned(target);
            p.add(16).cast::<u32>().write_unaligned(8191);
            assert_eq!(NtGdiDdDDIQueryAdapterInfo(p), BAD);
            assert!(description.iter().all(|v| *v == 0x5c));
            p.add(16).cast::<u32>().write_unaligned(8192);
            assert_eq!(NtGdiDdDDIQueryAdapterInfo(p), 0);
            for (i, value) in expected.iter().enumerate() {
                assert_eq!(target.cast::<u16>().add(i).read_unaligned(), *value);
            }
            assert_eq!((description[0], description[8193]), (0x5c, 0x5c));
        }
        assert_eq!(close(second), 0);
        assert_eq!(ask(second, 11, 4), BAD);
        assert_eq!((desc[0], desc[25]), (0xb5, 0xb5));
    }
}

#[test]
fn kmt_validates_device_interfaces_and_active_display_source_ids() {
    let _guard = crate::user32::TEST_SERIAL
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    unsafe {
        let mut raw = [0xdau8; 82];
        let p = raw.as_mut_ptr().add(1);
        let bad = crate::strings::to_wide_z(r"\\?\pci#bad");
        p.cast::<*const u16>().write_unaligned(bad.as_ptr());
        assert_eq!(NtGdiDdDDIOpenAdapterFromDeviceName(p), 0xc000000du32 as i32);
        assert!(raw[9..].iter().all(|b| *b == 0xda));
        assert!(monitor::display_source(Some("1")).is_none());
        assert!(monitor::display_source(Some(r"\\.\DISPLAY0")).is_none());
        assert_eq!(monitor::display_source(Some(r"\\.\display1")), Some(0));
        let memory = NtGdiCreateCompatibleDC(0);
        p.cast::<usize>().write_unaligned(memory);
        assert_eq!(NtGdiDdDDIOpenAdapterFromHdc(p), 0xc000000du32 as i32);
        assert_eq!(NtGdiDeleteObjectApp(memory), TRUE);
        p.cast::<u16>().write_unaligned(0);
        assert_eq!(
            adapter::open_adapter_from_gdi_display_name(p),
            0xc0000001u32 as i32
        );
        let luid = crate::dxgi::adapter::adapter_luid();
        if luid == 0 {
            return;
        }
        let mut bytes = [0xdcu8; 278];
        let packet = bytes.as_mut_ptr().add(1);
        packet
            .cast::<[u32; 5]>()
            .write_unaligned([4, 276, luid as u32, (luid >> 32) as u32, 0]);
        assert_eq!(NtUserDisplayConfigGetDeviceInfo(packet), 0);
        let path = packet.add(20).cast::<u16>();
        assert_eq!(
            crate::strings::from_wide(path),
            crate::misc::setupapi::primary_display_adapter().interface_path
        );
        p.cast::<*const u16>().write_unaligned(path);
        assert_eq!(NtGdiDdDDIOpenAdapterFromDeviceName(p), 0);
        assert_eq!(p.add(12).cast::<u64>().read_unaligned(), luid);
        assert_eq!(NtGdiDdDDICloseAdapter(p.add(8)), 0);
        assert!(raw[21..].iter().all(|b| *b == 0xda));
        assert_eq!((bytes[0], bytes[277]), (0xdc, 0xdc));
        let name = crate::strings::to_wide_z(r"\\.\display1");
        std::ptr::copy_nonoverlapping(name.as_ptr().cast::<u8>(), p, name.len() * 2);
        assert_eq!(adapter::open_adapter_from_gdi_display_name(p), 0);
        assert_eq!(p.add(68).cast::<u64>().read_unaligned(), luid);
        assert_eq!(p.add(76).cast::<u32>().read_unaligned(), 0);
        assert_eq!(NtGdiDdDDICloseAdapter(p.add(64)), 0);
        let screen = NtUserGetDC(null_mut());
        assert_ne!(screen, 0);
        p.cast::<usize>().write_unaligned(screen);
        assert_eq!(NtGdiDdDDIOpenAdapterFromHdc(p), 0);
        assert_eq!(p.add(12).cast::<u64>().read_unaligned(), luid);
        assert_eq!(
            p.add(20).cast::<u32>().read_unaligned(),
            monitor::display_source(None).unwrap()
        );
        assert_eq!(NtGdiDdDDICloseAdapter(p.add(8)), 0);
        NtUserReleaseDC(null_mut(), screen);
        assert_eq!((raw[0], raw[81]), (0xda, 0xda));
    }
}

macro_rules! gdi_bound {
    ($name:ident($arg:ty), $expected:path) => {{
        let f: unsafe extern "win64" fn($arg) -> NTSTATUS = gdi32::$name;
        let target: unsafe extern "win64" fn($arg) -> NTSTATUS = $expected;
        assert_eq!(f as *const (), target as *const ());
        assert_eq!(
            crate::lookup("gdi32.dll", stringify!($name)),
            Some(f as *const ())
        );
    }};
}

#[test]
fn kmt_gdi_aliases_match_signatures_and_display_dc_sources() {
    gdi_bound!(D3DKMTEnumAdapters(*mut u8), NtGdiDdDDIEnumAdapters);
    gdi_bound!(D3DKMTEnumAdapters2(*mut u8), NtGdiDdDDIEnumAdapters2);
    gdi_bound!(
        D3DKMTOpenAdapterFromLuid(*mut c_void),
        NtGdiDdDDIOpenAdapterFromLuid
    );
    gdi_bound!(
        D3DKMTOpenAdapterFromHdc(*mut u8),
        NtGdiDdDDIOpenAdapterFromHdc
    );
    gdi_bound!(
        D3DKMTOpenAdapterFromDeviceName(*mut u8),
        NtGdiDdDDIOpenAdapterFromDeviceName
    );
    gdi_bound!(
        D3DKMTOpenAdapterFromGdiDisplayName(*mut u8),
        adapter::open_adapter_from_gdi_display_name
    );
    gdi_bound!(D3DKMTCloseAdapter(*const u8), NtGdiDdDDICloseAdapter);
    gdi_bound!(D3DKMTQueryAdapterInfo(*mut u8), NtGdiDdDDIQueryAdapterInfo);
    gdi_bound!(
        D3DKMTCreateDCFromMemory(*mut u8),
        NtGdiDdDDICreateDCFromMemory
    );
    gdi_bound!(
        D3DKMTDestroyDCFromMemory(*const u8),
        NtGdiDdDDIDestroyDCFromMemory
    );
    let _guard = crate::user32::TEST_SERIAL
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    unsafe {
        let open = |name, display| {
            NtGdiOpenDCW(
                name,
                null(),
                null(),
                0,
                display,
                null_mut(),
                null_mut(),
                null_mut(),
            )
        };
        assert_eq!(open(null(), FALSE), 0);
        assert_eq!(crate::teb::last_error(), err::ERROR_NOT_SUPPORTED);
        let primary = open(null(), TRUE);
        assert_ne!(primary, 0);
        assert_eq!(
            gdi32::display_dc_source(primary),
            monitor::display_source(None)
        );
        assert_eq!(NtGdiDeleteObjectApp(primary), TRUE);
        let mut bytes = [0xacu8; 26];
        let name = bytes.as_mut_ptr().add(1).cast::<u16>();
        let units: Vec<_> = r"\\.\DISPLAY1".encode_utf16().collect();
        std::ptr::copy_nonoverlapping(units.as_ptr().cast::<u8>(), name.cast(), units.len() * 2);
        let mut text = UnicodeString {
            length: 23,
            maximum_length: 24,
            _pad: 0,
            buffer: name,
        };
        assert_eq!(open(&text, TRUE), 0);
        text.length = 24;
        text.maximum_length = 22;
        assert_eq!(open(&text, TRUE), 0);
        text.maximum_length = 24;
        let named = open(&text, TRUE);
        assert_ne!(named, 0);
        assert_eq!(gdi32::display_dc_source(named), Some(0));
        assert_eq!((bytes[0], bytes[25]), (0xac, 0xac));
        if crate::dxgi::adapter::adapter_luid() != 0 {
            let mut raw = [0x34u8; 26];
            let desc = raw.as_mut_ptr().add(1);
            desc.cast::<usize>().write_unaligned(named);
            assert_eq!(gdi32::D3DKMTOpenAdapterFromHdc(desc), 0);
            assert_eq!(desc.add(20).cast::<u32>().read_unaligned(), 0);
            assert_eq!(NtGdiDdDDICloseAdapter(desc.add(8)), 0);
            assert_eq!((raw[0], raw[25]), (0x34, 0x34));
        }
        assert_eq!(NtGdiDeleteObjectApp(named), TRUE);
    }
}

#[test]
fn counted_window_class_descriptors_keep_length_and_reject_malformed_filters() {
    let _guard = crate::user32::TEST_SERIAL
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    std::thread::spawn(|| unsafe {
        let hwnd = message_window();
        let mut bytes = [0xccu8; 10];
        let output = bytes.as_mut_ptr().add(1).cast::<u16>();
        let mut raw = [0xabu8; 18];
        let us = raw.as_mut_ptr().add(1).cast::<UnicodeString>();
        us.write_unaligned(UnicodeString {
            length: 0xdead,
            maximum_length: 8,
            _pad: 0,
            buffer: output,
        });
        let before = raw;
        assert_eq!(NtUserGetClassName(hwnd, FALSE, us), 3);
        assert_eq!(before, raw);
        assert_eq!((bytes[0], bytes[9]), (0xcc, 0xcc));
        assert!(crate::strings::from_wide(output).eq_ignore_ascii_case("Sta"));
        std::ptr::addr_of_mut!((*us).maximum_length).write_unaligned(1);
        assert_eq!(NtUserGetClassName(hwnd, TRUE, us), 0);
        assert_eq!(crate::teb::last_error(), err::ERROR_INSUFFICIENT_BUFFER);
        let mut title: Vec<u16> = "Window".encode_utf16().collect();
        let mut query = UnicodeString {
            length: 12,
            maximum_length: 12,
            _pad: 0,
            buffer: title.as_mut_ptr(),
        };
        let atom = window::get(hwnd as usize).unwrap().class.atom;
        us.write_unaligned(UnicodeString {
            length: 0,
            maximum_length: 0,
            _pad: 0,
            buffer: atom as usize as *mut u16,
        });
        let find =
            |filter| NtUserFindWindowEx(window::HWND_MESSAGE as HWND, null_mut(), us, filter, 0);
        assert_eq!(find(&query), hwnd);
        query.length = 11;
        assert!(find(&query).is_null());
        query.length = 12;
        query.buffer = 1usize as *mut u16;
        assert!(find(&query).is_null());
        query.buffer = title.as_mut_ptr();
        title[2] = 0;
        assert!(find(&query).is_null());
        assert_eq!(NtUserDestroyWindow(hwnd), TRUE);
    })
    .join()
    .unwrap();
}

#[test]
fn geometric_pen_uses_unaligned_user_dashes_and_keeps_the_client_hatch() {
    assert_eq!(
        crate::lookup("win32u.dll", "NtGdiExtCreatePen"),
        Some(crate::bridge_entry!(NtGdiExtCreatePen))
    );
    unsafe {
        let mut input = [0x76u8; 10];
        let sequence = input.as_mut_ptr().add(1).cast::<u32>();
        sequence.cast::<[u32; 2]>().write_unaligned([2, 5]);
        let client = 0x1122_3344_5566_7788;
        let create = |count, legacy, brush| {
            NtGdiExtCreatePen(
                0x10007, 3, 2, 0x112233, client, 1, count, sequence, 0, legacy, brush,
            )
        };
        assert_eq!(create(17, FALSE, 0), 0);
        assert_eq!(create(2, TRUE, 0), 0);
        assert_eq!(crate::teb::last_error(), err::ERROR_NOT_SUPPORTED);
        assert_eq!(create(2, FALSE, 4), 0);
        let pen = create(2, FALSE, 0);
        assert_ne!(pen, 0);
        input.fill(0);
        assert_eq!(NtGdiExtGetObjectW(pen, 0, null_mut()), 36);
        let mut bytes = [0xa4u8; 38];
        let output = bytes.as_mut_ptr().add(1);
        assert_eq!(NtGdiExtGetObjectW(pen, 35, output), 0);
        assert_eq!(bytes, [0xa4; 38]);
        assert_eq!(NtGdiExtGetObjectW(pen, 36, output), 36);
        assert_eq!(
            output.cast::<[u32; 4]>().read_unaligned(),
            [0x10007, 3, 2, 0x112233]
        );
        assert_eq!(output.add(16).cast::<usize>().read_unaligned(), client);
        assert_eq!(
            output.add(24).cast::<[u32; 3]>().read_unaligned(),
            [2, 2, 5]
        );
        assert_eq!((bytes[0], bytes[37]), (0xa4, 0xa4));
        assert_eq!(NtGdiDeleteObjectApp(pen), TRUE);
    }
}

#[test]
fn message_beep_obeys_the_disabled_system_setting_without_host_playback() {
    bound!(NtUserMessageBeep(u32) -> BOOL);
    let _guard = crate::user32::TEST_SERIAL
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    unsafe {
        let mut original = 0u32;
        assert_eq!(
            NtUserSystemParametersInfo(1, 0, (&mut original as *mut u32).cast(), 0),
            TRUE
        );
        assert_eq!(NtUserSystemParametersInfo(2, 0, null_mut(), 0), TRUE);
        let result = NtUserMessageBeep(0x40);
        assert_eq!(NtUserSystemParametersInfo(2, original, null_mut(), 0), TRUE);
        assert_eq!(result, TRUE);
    }
}

#[test]
fn icm_brush_query_reconstructs_the_pattern_after_bitmap_deletion() {
    bound!(
        NtGdiIcmBrushInfo(
            usize,
            usize,
            *mut u8,
            *mut u8,
            *mut u32,
            *mut u32,
            *mut BOOL,
            u32,
        ) -> BOOL
    );
    unsafe {
        // Each 24-bit DDB row has two pixels, a DIB row requires two
        // additional alignment bytes. NtGdiIcmBrushInfo is bottom-up.
        let source = [1u8, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12];
        let bitmap = NtGdiCreateBitmap(2, 2, 1, 24, source.as_ptr());
        assert_ne!(bitmap, 0);
        let brush = NtGdiCreatePatternBrushInternal(bitmap, FALSE, FALSE);
        assert_ne!(brush, 0);
        assert_eq!(NtGdiDeleteObjectApp(bitmap), TRUE);
        let mut info = [0x71u8; 42];
        let mut bits = [0x43u8; 18];
        let mut sizes = [0x98u8; 10];
        let header = info.as_mut_ptr().add(1);
        let pixels = bits.as_mut_ptr().add(1);
        let bytes = sizes.as_mut_ptr().add(1).cast::<u32>();
        let usage = bytes.add(1);
        let mut reserved = 117;
        assert_eq!(
            NtGdiIcmBrushInfo(0, brush, header, pixels, bytes, usage, &mut reserved, 2),
            FALSE
        );
        assert_eq!(crate::teb::last_error(), err::ERROR_NOT_SUPPORTED);
        assert_eq!(info, [0x71; 42]);
        assert_eq!(bits, [0x43; 18]);
        assert_eq!(sizes, [0x98; 10]);
        assert_eq!(
            NtGdiIcmBrushInfo(0, brush, header, null_mut(), bytes, usage, null_mut(), 0),
            TRUE
        );
        assert_eq!(
            header.cast::<[u32; 10]>().read_unaligned(),
            [40, 2, 2, 0x180001, 0, 16, 0, 0, 0, 0]
        );
        assert_eq!(bytes.read_unaligned(), 16);
        assert_eq!(usage.read_unaligned(), 0);
        assert_eq!(
            NtGdiIcmBrushInfo(
                0,
                brush,
                null_mut(),
                pixels,
                null_mut(),
                null_mut(),
                &mut reserved,
                0
            ),
            TRUE
        );
        assert_eq!(reserved, 117);
        assert_eq!(
            bits,
            [0x43, 7, 8, 9, 10, 11, 12, 0, 0, 1, 2, 3, 4, 5, 6, 0, 0, 0x43]
        );
        assert_eq!((info[0], info[41]), (0x71, 0x71));
        assert_eq!((sizes[0], sizes[9]), (0x98, 0x98));
        assert_eq!(NtGdiDeleteObjectApp(brush), TRUE);
    }
}

#[test]
fn dc_bounds_report_manual_accumulation_and_reset_once() {
    bound!(NtGdiGetBoundsRect(usize, *mut GdiRect, u32) -> u32);
    bound!(NtGdiSetBoundsRect(usize, *const GdiRect, u32) -> u32);
    unsafe {
        let dc = NtGdiCreateCompatibleDC(0);
        let mut data = [0xcdu8; 18];
        let p = data.as_mut_ptr().add(1).cast::<GdiRect>();
        let rect = GdiRect {
            left: 0,
            top: 0,
            right: 1,
            bottom: 1,
        };
        p.write_unaligned(rect);
        assert_eq!(NtGdiSetBoundsRect(dc, p, 4 | 8), 0);
        assert_eq!(NtGdiSetBoundsRect(dc, p, 3), 9);
        assert_eq!(NtGdiGetBoundsRect(dc, p, 1), 3);
        assert_eq!(p.read_unaligned(), rect);
        assert_eq!(NtGdiGetBoundsRect(dc, p, 0), 1);
        assert_eq!(p.read_unaligned(), GdiRect::default());
        assert_eq!((data[0], data[17]), (0xcd, 0xcd));
        assert_eq!(NtGdiDeleteObjectApp(dc), TRUE);
    }
}

#[test]
fn keyed_mutex_descriptors_have_matching_kmt_abis() {
    bound!(NtGdiDdDDIAcquireKeyedMutex(*mut u8) -> NTSTATUS);
    gdi_bound!(
        D3DKMTAcquireKeyedMutex(*mut u8),
        NtGdiDdDDIAcquireKeyedMutex
    );
    bound!(NtGdiDdDDIAcquireKeyedMutex2(*mut u8) -> NTSTATUS);
    gdi_bound!(
        D3DKMTAcquireKeyedMutex2(*mut u8),
        NtGdiDdDDIAcquireKeyedMutex2
    );
    bound!(NtGdiDdDDICreateKeyedMutex(*mut u8) -> NTSTATUS);
    gdi_bound!(D3DKMTCreateKeyedMutex(*mut u8), NtGdiDdDDICreateKeyedMutex);
    bound!(NtGdiDdDDICreateKeyedMutex2(*mut u8) -> NTSTATUS);
    gdi_bound!(
        D3DKMTCreateKeyedMutex2(*mut u8),
        NtGdiDdDDICreateKeyedMutex2
    );
    bound!(NtGdiDdDDIDestroyKeyedMutex(*const u8) -> NTSTATUS);
    gdi_bound!(
        D3DKMTDestroyKeyedMutex(*const u8),
        NtGdiDdDDIDestroyKeyedMutex
    );
    bound!(NtGdiDdDDIOpenKeyedMutex(*mut u8) -> NTSTATUS);
    gdi_bound!(D3DKMTOpenKeyedMutex(*mut u8), NtGdiDdDDIOpenKeyedMutex);
    bound!(NtGdiDdDDIOpenKeyedMutex2(*mut u8) -> NTSTATUS);
    gdi_bound!(D3DKMTOpenKeyedMutex2(*mut u8), NtGdiDdDDIOpenKeyedMutex2);
    bound!(NtGdiDdDDIReleaseKeyedMutex(*mut u8) -> NTSTATUS);
    gdi_bound!(
        D3DKMTReleaseKeyedMutex(*mut u8),
        NtGdiDdDDIReleaseKeyedMutex
    );
    bound!(NtGdiDdDDIReleaseKeyedMutex2(*mut u8) -> NTSTATUS);
    gdi_bound!(
        D3DKMTReleaseKeyedMutex2(*mut u8),
        NtGdiDdDDIReleaseKeyedMutex2
    );
}

#[test]
fn virtual_printer_reset_reconfigures_metrics_without_driver_callbacks() {
    use crate::misc::winspool_drv::{
        devmode::{default_devmode_w, DMORIENT_LANDSCAPE},
        state::DEFAULT_PRINTER_NAME,
    };
    bound!(NtGdiResetDC(usize, *const u8, *mut BOOL, *mut c_void, *mut c_void) -> BOOL);
    unsafe {
        let device = crate::strings::to_wide_z(DEFAULT_PRINTER_NAME);
        let driver = crate::strings::to_wide_z("WINSPOOL");
        let dc = gdi32::CreateICW(driver.as_ptr(), device.as_ptr(), null(), null());
        assert_ne!(dc, 0);
        let mut eligible = 99;
        assert_eq!(NtGdiGetDCDword(dc, 11, &mut eligible), TRUE);
        assert_eq!(eligible, 0);
        let dimensions = || (NtGdiGetDeviceCaps(dc, 8), NtGdiGetDeviceCaps(dc, 10));
        let original = dimensions();
        assert!(original.0 < original.1);
        let mut landscape = default_devmode_w(DEFAULT_PRINTER_NAME);
        landscape.dmOrientation = DMORIENT_LANDSCAPE;
        let mut raw = vec![0u8; std::mem::size_of_val(&landscape) + 1];
        let mode = raw.as_mut_ptr().add(1);
        std::ptr::write_unaligned(mode.cast(), landscape);
        let mut banding = 88;
        assert_eq!(
            NtGdiResetDC(dc, mode, &mut banding, null_mut(), null_mut()),
            FALSE
        );
        assert_eq!(crate::teb::last_error(), err::ERROR_NOT_SUPPORTED);
        assert_eq!(banding, 88);
        assert_eq!(dimensions(), original);
        assert_eq!(
            NtGdiResetDC(dc, mode, null_mut(), null_mut(), null_mut()),
            TRUE
        );
        assert_eq!(dimensions(), (original.1, original.0));
        assert_eq!(
            NtGdiResetDC(dc, null(), null_mut(), null_mut(), null_mut()),
            TRUE
        );
        assert_eq!(dimensions(), original);
        assert_eq!(gdi32::DeleteDC(dc), TRUE);
        assert_eq!(
            NtGdiResetDC(dc, null(), null_mut(), null_mut(), null_mut()),
            FALSE
        );
    }
}

#[test]
fn point_transform_validates_before_writes_and_handles_overlapping_arrays() {
    bound!(NtGdiTransformPoints(usize, *const GdiPoint, *mut GdiPoint, i32, u32) -> BOOL);
    unsafe {
        let dc = NtGdiCreateCompatibleDC(0);
        assert_eq!(gdi32::SetViewportOrgEx(dc, 5, -8, null_mut()), TRUE);
        let src = [
            GdiPoint { x: 3, y: 2 },
            GdiPoint { x: 5, y: -1 },
            GdiPoint { x: 11, y: 7 },
        ];
        let mapped = [
            GdiPoint { x: 8, y: -6 },
            GdiPoint { x: 10, y: -9 },
            GdiPoint { x: 16, y: -1 },
        ];
        let mut raw = [0xadu8; 34];
        let ptr = raw.as_mut_ptr().add(1).cast::<GdiPoint>();
        assert_eq!(
            NtGdiTransformPoints(dc, src.as_ptr(), ptr, 3, u32::MAX),
            FALSE
        );
        assert_eq!(
            NtGdiTransformPoints(0, src.as_ptr(), ptr, 3, NTGDI_DP_TO_LP),
            FALSE
        );
        assert_eq!(
            NtGdiTransformPoints(dc, 1usize as *const GdiPoint, ptr, 3, NTGDI_LP_TO_DP),
            FALSE
        );
        assert_eq!(
            NtGdiTransformPoints(dc, null(), null_mut(), 0, NTGDI_LP_TO_DP),
            TRUE
        );
        assert_eq!(raw, [0xad; 34]);
        ptr.cast::<[GdiPoint; 3]>().write_unaligned(src);
        assert_eq!(
            NtGdiTransformPoints(dc, ptr, ptr.add(1), 3, NTGDI_LP_TO_DP),
            TRUE
        );
        assert_eq!(ptr.add(1).cast::<[GdiPoint; 3]>().read_unaligned(), mapped);
        assert_eq!(
            NtGdiTransformPoints(dc, ptr.add(1), ptr, 3, NTGDI_DP_TO_LP),
            TRUE
        );
        assert_eq!(ptr.cast::<[GdiPoint; 3]>().read_unaligned(), src);
        assert_eq!(gdi32::LPtoDP(dc, ptr, 3), TRUE);
        assert_eq!(ptr.cast::<[GdiPoint; 3]>().read_unaligned(), mapped);
        assert_eq!(gdi32::DPtoLP(dc, ptr, 3), TRUE);
        assert_eq!(ptr.cast::<[GdiPoint; 3]>().read_unaligned(), src);
        assert_eq!((raw[0], raw[33]), (0xad, 0xad));
        assert_eq!(NtGdiDeleteObjectApp(dc), TRUE);
    }
}

#[test]
fn keyboard_snapshot_uses_live_state_independently_of_the_sync_table() {
    bound!(NtUserGetKeyboardState(*mut u8) -> BOOL);
    bound!(NtUserSetKeyboardState(*const u8) -> BOOL);
    let _guard = crate::user32::TEST_SERIAL
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    unsafe {
        let mut saved = [0u8; 256];
        assert_eq!(NtUserGetKeyboardState(saved.as_mut_ptr()), TRUE);
        let mut synced = saved;
        let key = b'A';
        let index = key as usize;
        let down = input::async_down(key);
        synced[index] = if down { 0 } else { 0x80 };
        let mut live = [0xa5u8; 258];
        let mut readback = [0u8; 256];
        assert_eq!(NtUserSetKeyboardState(synced.as_ptr()), TRUE);
        let got_sync = NtUserGetKeyboardState(readback.as_mut_ptr());
        let got_live = NtUserCallOneParam(
            live.as_mut_ptr().add(1) as usize,
            NTUSER_CALL_ONE_PARAM_GET_ASYNC_KEYBOARD_STATE,
        );
        assert_eq!(NtUserSetKeyboardState(saved.as_ptr()), TRUE);
        assert_eq!((got_sync, got_live), (TRUE, 1));
        assert_eq!(readback, synced);
        assert_eq!(live[index + 1] & 0x80 != 0, down);
        assert_eq!((live[0], live[257]), (0xa5, 0xa5));
        assert_eq!(NtUserGetKeyboardState(1 as _), FALSE);
        assert_eq!(NtUserSetKeyboardState(1 as _), FALSE);
        assert_eq!(
            NtUserCallOneParam(1, NTUSER_CALL_ONE_PARAM_GET_ASYNC_KEYBOARD_STATE),
            0
        );
    }
}

#[test]
fn indirect_selector_and_property_outputs_reject_invalid_guest_spans() {
    let _guard = crate::user32::TEST_SERIAL
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    unsafe {
        let hwnd = message_window();
        assert_eq!(NtUserGetGUIThreadInfo(0, 1 as _), FALSE);
        assert_eq!(crate::teb::last_error(), err::ERROR_NOACCESS);
        let process = crate::kernel32::process::GetCurrentProcess();
        assert_eq!(NtUserGetProcessUIContextInformation(process, 1 as _), FALSE);
        assert_eq!(
            NtUserCallOneParam(1, NTUSER_CALL_ONE_PARAM_GET_PRIMARY_MONITOR_RECT),
            0
        );
        assert_eq!(
            NtUserCallTwoParam(1, 0, NTUSER_CALL_TWO_PARAM_GET_VIRTUAL_SCREEN_RECT),
            0
        );
        let mut rect = RECT::new(5, 6, 18, 23);
        let addr = &mut rect as *mut RECT as usize;
        assert_eq!(
            NtUserCallTwoParam(addr, 1, NTUSER_CALL_TWO_PARAM_ADJUST_WINDOW_RECT),
            0
        );
        assert_eq!(rect, RECT::new(5, 6, 18, 23));
        let params = GetWindowRectsParams {
            rect: 1 as _,
            dpi: 96,
        };
        assert_eq!(
            NtUserCallHwndParam(
                hwnd,
                &params as *const _ as usize,
                NTUSER_CALL_HWND_PARAM_GET_CLIENT_RECT
            ),
            0
        );
        assert_eq!(
            NtUserCallHwndParam(hwnd, 1, NTUSER_CALL_HWND_PARAM_GET_WINDOW_THREAD),
            0
        );
        assert_eq!(NtUserSetProp(hwnd, 77 as _, 0x1234), TRUE);
        let mut total = 0x1234;
        let mut output = [0xa5u8; 18];
        let dst = output.as_mut_ptr().add(1);
        assert_eq!(
            NtUserBuildPropList(hwnd, 1, 1 as _, &mut total),
            STATUS_ACCESS_VIOLATION
        );
        assert_eq!(total, 0x1234);
        assert_eq!(
            NtUserBuildPropList(hwnd, 1, dst, 1 as _),
            STATUS_ACCESS_VIOLATION
        );
        assert_eq!(output, [0xa5; 18]);
        assert_eq!(
            NtUserBuildPropList(hwnd, 1, dst, &mut total),
            STATUS_SUCCESS
        );
        assert_eq!(total, 1);
        assert_eq!(dst.cast::<usize>().read_unaligned(), 0x1234);
        assert_eq!(dst.add(8).cast::<u16>().read_unaligned(), 77);
        assert_eq!(dst.add(10).read(), 0);
        assert_eq!((output[0], output[17]), (0xa5, 0xa5));
        assert_eq!(window::DestroyWindow(hwnd), TRUE);
    }
}

#[test]
fn dc_color_adjustment_is_shared_with_gdi32_and_restored_by_saved_state() {
    bound!(NtGdiGetColorAdjustment(usize, *mut u8) -> BOOL);
    bound!(NtGdiSetColorAdjustment(usize, *const u8) -> BOOL);
    unsafe {
        let dc = NtGdiCreateCompatibleDC(0);
        let mut raw = [0xadu8; 26];
        let ca = raw.as_mut_ptr().add(1);
        assert_eq!(NtGdiGetColorAdjustment(dc, ca), TRUE);
        let initial = raw;
        assert_eq!(ca.cast::<u16>().read_unaligned(), 24);
        assert_eq!(NtGdiSaveDC(dc), 1);
        let brightness = ca.add(18).cast::<i16>();
        brightness.write_unaligned(-44);
        assert_eq!(NtGdiSetColorAdjustment(dc, ca), TRUE);
        brightness.write_unaligned(-101);
        assert_eq!(NtGdiSetColorAdjustment(dc, ca), FALSE);
        assert_eq!(gdi32::GetColorAdjustment(dc, ca), TRUE);
        assert_eq!(brightness.read_unaligned(), -44);
        assert_eq!(NtGdiRestoreDC(dc, -1), TRUE);
        assert_eq!(NtGdiGetColorAdjustment(dc, ca), TRUE);
        assert_eq!(raw, initial);
        assert_eq!(NtGdiDeleteObjectApp(dc), TRUE);
    }
}

#[test]
fn display_device_prefixes_match_the_virtual_ccd_monitor_interface() {
    bound!(NtUserEnumDisplayDevices(*const UnicodeString, u32, *mut u8, u32) -> NTSTATUS);
    bound!(NtUserEnumDisplaySettings(*const UnicodeString, u32, *mut u8, u32) -> BOOL);
    let _guard = crate::user32::TEST_SERIAL
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    unsafe {
        let mut bytes = [0x6eu8; 842];
        let output = bytes.as_mut_ptr().add(1);
        let cb = output.cast::<u32>();
        cb.write_unaligned(69);
        assert_eq!(
            NtUserEnumDisplayDevices(null(), 0, output, 0),
            STATUS_SUCCESS
        );
        assert_eq!(
            crate::strings::from_wide(output.add(4).cast()),
            r"\\.\DISPLAY1"
        );
        assert!(bytes[69..].iter().all(|&x| x == 0x6e));
        cb.write_unaligned(840);
        assert_eq!(
            NtUserEnumDisplayDevices(null(), 0, output, 1),
            STATUS_SUCCESS
        );
        assert_eq!(output.add(328).cast::<u16>().read_unaligned(), 0);
        let mut source: Vec<u16> = r"\\.\display1".encode_utf16().collect();
        let size = (source.len() * 2) as u16;
        let name = UnicodeString {
            length: size,
            maximum_length: size,
            buffer: source.as_mut_ptr(),
            _pad: 0,
        };
        assert_eq!(
            NtUserEnumDisplayDevices(&name, 0, output, 1),
            STATUS_SUCCESS
        );
        assert_eq!(
            crate::strings::from_wide(output.add(4).cast()),
            r"\\.\DISPLAY1\Monitor0"
        );
        assert_eq!(output.add(324).cast::<u32>().read_unaligned() & 3, 3);
        let interface = crate::strings::from_wide(output.add(328).cast());
        assert!(interface.starts_with(r"\\?\DISPLAY#"));
        let mut target = [0u8; 420];
        target[..4].copy_from_slice(&2u32.to_le_bytes());
        target[4..8].copy_from_slice(&420u32.to_le_bytes());
        assert_eq!(monitor::DisplayConfigGetDeviceInfo(target.as_mut_ptr()), 0);
        assert_eq!(
            crate::strings::from_wide(target.as_ptr().add(164).cast()),
            interface
        );
        let mut ansi = [0x67u8; 426];
        let out_a = ansi.as_mut_ptr().add(1);
        out_a.cast::<u32>().write_unaligned(296);
        assert_eq!(
            monitor::EnumDisplayDevicesA(b"\\\\.\\DISPLAY1\0".as_ptr(), 0, out_a, 1),
            TRUE
        );
        assert_eq!(crate::strings::from_ansi(out_a.add(168)), interface);
        assert!(ansi[297..].iter().all(|&x| x == 0x67));
        let unchanged = bytes;
        assert_ne!(
            NtUserEnumDisplayDevices(&name, 1, output, 1),
            STATUS_SUCCESS
        );
        assert_eq!(
            monitor::EnumDisplayDevicesA(b"1\0".as_ptr(), 0, output, 1),
            FALSE
        );
        assert_eq!(monitor::EnumDisplayDevicesW(1 as _, 0, output, 0), FALSE);
        assert_eq!(bytes, unchanged);
        assert_eq!((bytes[0], bytes[841]), (0x6e, 0x6e));

        let mut mode = [0xabu8; 222];
        let dm = mode.as_mut_ptr().add(1);
        dm.add(68).cast::<u16>().write_unaligned(188);
        assert_eq!(NtUserEnumDisplaySettings(&name, u32::MAX, dm, 0), TRUE);
        assert_eq!(dm.add(68).cast::<u16>().read_unaligned(), 188);
        assert_ne!(dm.add(172).cast::<u32>().read_unaligned(), 0);
        assert!(mode[189..].iter().all(|&x| x == 0xab));
        dm.add(68).cast::<u16>().write_unaligned(187);
        let before = mode;
        assert_eq!(NtUserEnumDisplaySettings(&name, u32::MAX, dm, 0), FALSE);
        assert_eq!(mode, before);
        assert_eq!(NtUserEnumDisplaySettings(&name, u32::MAX, 1 as _, 0), FALSE);
        assert_eq!(
            NtUserChangeDisplaySettings(&name, 1 as _, null_mut(), 2, null_mut()),
            -5
        );
        assert_eq!(monitor::DisplayConfigSetDeviceInfo(1 as _), 87);
    }
}

#[test]
fn classic_metafile_clients_allocate_typed_slots_without_drawing_or_playback_data() {
    bound!(NtGdiCreateClientObj(u32) -> usize);
    bound!(NtGdiDeleteClientObj(usize) -> BOOL);
    unsafe {
        assert_eq!(NtGdiCreateClientObj(0), 0);
        assert_eq!(NtGdiCreateClientObj(0x010000), 0);
        assert_eq!(NtGdiCreateClientObj(0x460000), 0);
        assert_eq!(crate::teb::last_error(), err::ERROR_NOT_SUPPORTED);
        let dc = NtGdiCreateCompatibleDC(0);
        assert_eq!(NtGdiDeleteClientObj(dc), FALSE);
        assert_eq!(gdi32::GetObjectType(dc), OBJ_MEMDC);
        let wmf = NtGdiCreateClientObj(0x260000);
        let recorder = NtGdiCreateClientObj(0x660000);
        assert_eq!(wmf & 0x7f0000, 0x260000);
        assert_eq!(recorder & 0x7f0000, 0x660000);
        assert_ne!(wmf & 0xffff, recorder & 0xffff);
        assert_eq!(gdi32::GetObjectType(wmf), 9);
        assert_eq!(gdi32::GetObjectType(recorder), 4);
        assert_eq!(gdi32::GetMetaFileBitsEx(wmf, 0, null_mut()), 0);
        assert_eq!(gdi32::DeleteMetaFile(wmf), FALSE);
        assert_eq!(NtGdiDeleteObjectApp(wmf), FALSE);
        assert_eq!(NtGdiSaveDC(recorder), 0);
        assert_eq!(NtGdiDeleteClientObj(wmf ^ 0x400000), FALSE);
        assert_eq!(NtGdiDeleteClientObj(wmf), TRUE);
        assert_eq!(NtGdiDeleteClientObj(wmf), FALSE);
        assert_eq!(gdi32::GetObjectType(wmf), 0);
        assert_eq!(NtGdiDeleteClientObj(recorder), TRUE);
        assert_eq!(NtGdiDeleteObjectApp(dc), TRUE);

        let eof = [1u16, 9, 0x300, 12, 0, 0, 3, 0, 0, 3, 0, 0];
        let backed = gdi32::SetMetaFileBitsEx(24, eof.as_ptr().cast());
        let bytes = gdi32::metafile_bits(backed).unwrap();
        assert_eq!(NtGdiDeleteClientObj(backed), TRUE);
        assert_eq!(gdi32::GetMetaFileBitsEx(backed, 0, null_mut()), 0);
        assert_eq!(bytes.len(), 24);
        assert_eq!(&bytes[18..], &[3, 0, 0, 0, 0, 0]);
        assert_eq!(NtGdiDeleteClientObj(backed), FALSE);
    }
}

#[test]
fn nt_flush_uses_the_same_calling_thread_batch_as_gdi32() {
    bound!(NtGdiFlush() -> BOOL);
    assert_eq!(
        crate::lookup("win32u.dll", "NtGdiFlush"),
        Some(gdi32::GdiFlush as *const ())
    );
    unsafe {
        let dc = NtGdiCreateCompatibleDC(0);
        let bitmap = NtGdiCreateBitmap(2, 1, 1, 32, null());
        let old = NtGdiSelectBitmap(dc, bitmap);
        assert_ne!(old, 0);
        let previous = gdi32::GdiSetBatchLimit(4);
        assert_eq!(gdi32::SetPixelV(dc, 1, 0, 0x817263), TRUE);
        assert_eq!(NtGdiFlush(), TRUE);
        assert_eq!(gdi32::GetPixel(dc, 1, 0), 0x817263);
        assert_eq!(gdi32::GdiSetBatchLimit(previous), 4);
        assert_eq!(NtGdiSelectBitmap(dc, old), bitmap);
        assert_eq!(NtGdiDeleteObjectApp(bitmap), TRUE);
        assert_eq!(NtGdiDeleteObjectApp(dc), TRUE);
    }
}

#[test]
fn kmt_composed_occlusion_tracks_live_dxgi_output_ownership() {
    use crate::com::{com_call_release, com_call_slot};
    use crate::macos::display;
    bound!(NtGdiDdDDICheckOcclusion(*const u8) -> NTSTATUS);
    bound!(NtGdiDdDDICheckVidPnExclusiveOwnership(*const u8) -> NTSTATUS);
    assert_eq!(
        crate::lookup("gdi32.dll", "D3DKMTCheckOcclusion"),
        Some(NtGdiDdDDICheckOcclusion as *const ())
    );
    assert_eq!(
        crate::lookup("gdi32.dll", "D3DKMTCheckVidPnExclusiveOwnership"),
        Some(NtGdiDdDDICheckVidPnExclusiveOwnership as *const ())
    );
    const BAD: NTSTATUS = 0xc000000du32 as i32;
    const INVALID_SOURCE: NTSTATUS = 0xc01e0304u32 as i32;
    const OCCLUDED: NTSTATUS = 0xc01e0006u32 as i32;
    let _guard = crate::user32::TEST_SERIAL
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let monitor = |id, x| display::ScreenDesc {
        id,
        frame_pt: (x, 0., 800., 600.),
        visible_pt: (x, 0., 800., 600.),
        backing_scale: 1.,
        refresh_hz: 60,
        name: format!("KMT test display {id}"),
    };
    let single = display::build_displays(&[monitor(3051, 0.)], 0., false);
    display::with_test_displays(single, || unsafe {
        let mut bytes = [0xacu8; 10];
        let hwnd = bytes.as_mut_ptr().add(1);
        hwnd.cast::<usize>().write_unaligned(0);
        assert_eq!(NtGdiDdDDICheckOcclusion(null()), BAD);
        assert_eq!(NtGdiDdDDICheckOcclusion(hwnd), BAD);
        assert_eq!(NtGdiDdDDICheckVidPnExclusiveOwnership(null()), BAD);
        assert_eq!(NtGdiDdDDICheckVidPnExclusiveOwnership(hwnd), BAD);
        hwnd.cast::<usize>().write_unaligned(window::DESKTOP_HWND);
        assert_eq!(NtGdiDdDDICheckOcclusion(hwnd), STATUS_SUCCESS);

        let mut factory = null_mut();
        let mut output = null_mut();
        assert_eq!(
            crate::dxgi::CreateDXGIFactory1(&crate::dxgi::IID_IDXGIFactory1, &mut factory),
            S_OK
        );
        assert_eq!(
            crate::dxgi::adapter::primary_output(factory.cast(), &mut output),
            S_OK
        );
        let luid = crate::dxgi::adapter::adapter_luid();
        let mut descriptor = [luid as u32, (luid >> 32) as u32, 0];
        let mut owner_bytes = [0xcdu8; 10];
        let owner = owner_bytes.as_mut_ptr().add(1);
        let mut handle = 0;
        if luid != 0 {
            assert_eq!(
                NtGdiDdDDIOpenAdapterFromLuid(descriptor.as_mut_ptr().cast()),
                STATUS_SUCCESS
            );
            handle = descriptor[2];
            owner.cast::<[u32; 2]>().write_unaligned([handle, 1]);
            assert_eq!(
                NtGdiDdDDICheckVidPnExclusiveOwnership(owner),
                INVALID_SOURCE
            );
            owner.cast::<[u32; 2]>().write_unaligned([handle, 0]);
            assert_eq!(
                NtGdiDdDDICheckVidPnExclusiveOwnership(owner),
                STATUS_SUCCESS
            );
        }
        // IDXGIOutput::TakeOwnership uses a stable device identity for
        // ownership comparisons and never dereferences that identifier.
        let id = &descriptor as *const _ as u64;
        assert_eq!(com_call_slot(output, 11, id, FALSE as u64, 0), S_OK);
        assert_eq!(NtGdiDdDDICheckOcclusion(hwnd), STATUS_SUCCESS);
        assert_eq!(com_call_slot(output, 11, id, TRUE as u64, 0), S_OK);
        assert_eq!(NtGdiDdDDICheckOcclusion(hwnd), OCCLUDED);
        if handle != 0 {
            assert_eq!(NtGdiDdDDICheckVidPnExclusiveOwnership(owner), OCCLUDED);
        }
        let dual = display::build_displays(&[monitor(3051, 0.), monitor(3052, 800.)], 0., false);
        display::with_test_displays(dual, || {
            assert_eq!(NtGdiDdDDICheckOcclusion(hwnd), STATUS_SUCCESS);
        });
        assert_eq!(NtGdiDdDDICheckOcclusion(hwnd), OCCLUDED);
        let _ = com_call_slot(output, 12, 0, 0, 0);
        assert_eq!(NtGdiDdDDICheckOcclusion(hwnd), STATUS_SUCCESS);
        if handle != 0 {
            assert_eq!(
                NtGdiDdDDICheckVidPnExclusiveOwnership(owner),
                STATUS_SUCCESS
            );
            assert_eq!(NtGdiDdDDICloseAdapter(owner), STATUS_SUCCESS);
            assert_eq!(NtGdiDdDDICheckVidPnExclusiveOwnership(owner), BAD);
        }
        assert_eq!(com_call_slot(output, 11, id, TRUE as u64, 0), S_OK);
        assert_eq!(NtGdiDdDDICheckOcclusion(hwnd), OCCLUDED);
        com_call_release(output);
        assert_eq!(NtGdiDdDDICheckOcclusion(hwnd), STATUS_SUCCESS);
        com_call_release(factory);
        assert_eq!((bytes[0], bytes[9]), (0xac, 0xac));
        assert_eq!((owner_bytes[0], owner_bytes[9]), (0xcd, 0xcd));
    });
}

#[test]
fn native_long_selectors_use_four_byte_access_without_user32_index_guards() {
    let _serial = crate::user32::TEST_SERIAL
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    unsafe {
        let hwnd = message_window();
        let idx = window::GWLP_HINSTANCE;
        let original = window::GetWindowLongPtrW(hwnd, idx);
        assert_eq!(
            NtUserSetWindowLong(hwnd, idx, 0x1234_5678, FALSE),
            original as i32
        );
        for code in [
            NTUSER_CALL_HWND_PARAM_GET_WINDOW_LONG_A,
            NTUSER_CALL_HWND_PARAM_GET_WINDOW_LONG_W,
        ] {
            assert_eq!(NtUserCallHwndParam(hwnd, idx as usize, code), 0x1234_5678);
        }
        assert_eq!(
            NtUserSetWindowLongPtr(hwnd, idx, original, FALSE),
            0x1234_5678
        );
        assert_ne!(window::DestroyWindow(hwnd), FALSE);
    }
}

#[test]
fn legacy_window_selectors_use_cached_text_and_shared_menu_and_scroll_state() {
    let _guard = crate::user32::TEST_SERIAL
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    unsafe {
        let hwnd = message_window();
        assert_eq!(
            NtUserCallHwnd(hwnd, NTUSER_CALL_HWND_GET_WINDOW_TEXT_LENGTH),
            6
        );
        assert_eq!(
            NtUserCallHwnd(hwnd, NTUSER_CALL_HWND_GET_WINDOW_SYS_SUB_MENU),
            0
        );
        let popup = NtUserCreatePopupMenu();
        assert_ne!(popup, 0);
        assert_eq!(NtUserSetSystemMenu(hwnd, popup), TRUE);
        assert_eq!(
            NtUserCallHwnd(hwnd, NTUSER_CALL_HWND_GET_WINDOW_SYS_SUB_MENU),
            popup
        );
        assert_eq!(NtUserSetSystemMenu(hwnd, 0), TRUE);
        assert_eq!(
            NtUserCallHwnd(hwnd, NTUSER_CALL_HWND_GET_WINDOW_SYS_SUB_MENU),
            0
        );

        let input = [28i32, 7, -5, 90, 5, 48, 0];
        assert_eq!(
            NtUserSetScrollInfo(hwnd, 0, input.as_ptr().cast(), FALSE),
            48
        );
        let mut bytes = [0xceu8; 30];
        let info = bytes.as_mut_ptr().add(1);
        info.cast::<[i32; 2]>().write_unaligned([28, 0x17]);
        let mut args = [0xd3u8; 18];
        let data = args.as_mut_ptr().add(1);
        data.cast::<i32>().write_unaligned(0);
        data.add(8).cast::<*mut u8>().write_unaligned(info);
        let read = |ptr| NtUserCallHwndParam(hwnd, ptr, NTUSER_CALL_HWND_PARAM_GET_SCROLL_INFO);
        assert_eq!(read(data as usize), 1);
        assert_eq!(
            info.cast::<[i32; 7]>().read_unaligned(),
            [28, 0x17, -5, 90, 5, 48, 48]
        );
        assert_eq!((bytes[0], bytes[29]), (0xce, 0xce));
        data.add(8).cast::<usize>().write_unaligned(1);
        assert_eq!(read(data as usize), 0);
        assert_eq!(read(1), 0);
        assert_eq!(window::DestroyWindow(hwnd), TRUE);
    }
}

#[test]
fn legacy_geometry_selectors_scale_point_origins_and_preserve_unaligned_canaries() {
    let _guard = crate::user32::TEST_SERIAL
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    unsafe {
        let parent = window::create_virtual_dialog_hwnd(
            "Legacy geometry",
            "",
            0,
            crate::user32::WNDPROC_HANDLE_DEF_WINDOW_W,
        ) as HWND;
        let class = crate::strings::to_wide_z("Static");
        let hwnd = window::CreateWindowExW(
            0,
            class.as_ptr(),
            null(),
            0x4000_0000,
            8,
            6,
            24,
            16,
            parent,
            7,
            null_mut(),
            null_mut(),
        );
        assert!(!hwnd.is_null());
        let dpi = window::GetDpiForWindow(hwnd);
        assert_ne!(dpi, 0);
        let call = |param, code| NtUserCallHwndParam(hwnd, param, code);
        let mut bytes = [0xafu8; 18];
        let ptr = bytes.as_mut_ptr().add(1).cast::<RECT>();
        let descriptor = GetWindowRectsParams {
            rect: ptr,
            dpi: dpi * 2,
        };
        let arg = &descriptor as *const _ as usize;
        assert_eq!(call(ptr as usize, NTUSER_CALL_HWND_PARAM_GET_CHILD_RECT), 1);
        assert_eq!(ptr.read_unaligned(), RECT::new(8, 6, 32, 22));
        assert_eq!(call(arg, NTUSER_CALL_HWND_PARAM_GET_WINDOW_RECT), 1);
        let mut screen = RECT::default();
        assert_eq!(window::GetWindowRect(hwnd, &mut screen), TRUE);
        assert_eq!(
            ptr.read_unaligned(),
            RECT::new(
                screen.left * 2,
                screen.top * 2,
                screen.right * 2,
                screen.bottom * 2
            )
        );
        assert_eq!(call(arg, NTUSER_CALL_HWND_PARAM_GET_CLIENT_RECT), 1);
        assert_eq!(ptr.read_unaligned(), RECT::new(0, 0, 48, 32));
        assert_eq!(call(arg, NTUSER_CALL_HWND_PARAM_GET_PRESENT_RECT), 0);
        assert_eq!(ptr.read_unaligned(), RECT::default());
        assert_eq!(
            call(0, NTUSER_CALL_HWND_PARAM_GET_WIN_MONITOR_DPI),
            monitor::dpi_for_window(hwnd as usize) as usize
        );

        let mut map = MapWindowPointsParams {
            to: parent,
            points: ptr.cast(),
            count: 2,
            dpi: dpi * 2,
        };
        let address = &mut map as *mut _ as usize;
        ptr.write_unaligned(RECT::new(1, 2, 9, 7));
        assert_eq!(
            call(address, NTUSER_CALL_HWND_PARAM_MAP_WINDOW_POINTS),
            (12 << 16) | 16
        );
        assert_eq!(ptr.read_unaligned(), RECT::new(17, 14, 25, 19));
        map.points = 1 as _;
        assert_eq!(
            call(
                &map as *const _ as usize,
                NTUSER_CALL_HWND_PARAM_MAP_WINDOW_POINTS
            ),
            0
        );
        assert_eq!(call(1, NTUSER_CALL_HWND_PARAM_MAP_WINDOW_POINTS), 0);
        assert_eq!((bytes[0], bytes[17]), (0xaf, 0xaf));

        let rgn = NtGdiCreateRectRgn(1, 2, 8, 6);
        assert_ne!(rgn, 0);
        assert_eq!(call(rgn, NTUSER_CALL_HWND_PARAM_MIRROR_RGN), 1);
        let mut bounds = GdiRect::default();
        assert_eq!(NtGdiGetRgnBox(rgn, &mut bounds), 2);
        assert_eq!(
            (bounds.left, bounds.top, bounds.right, bounds.bottom),
            (16, 2, 23, 6)
        );
        assert_eq!(NtGdiDeleteObjectApp(rgn), TRUE);
        assert_eq!(window::DestroyWindow(hwnd), TRUE);
        assert_eq!(window::DestroyWindow(parent), TRUE);
    }
}
