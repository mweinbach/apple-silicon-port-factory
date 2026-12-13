use super::*;
use std::ptr::{null, null_mut};

#[test]
fn native_bitmap_owner_and_pattern_follow_the_actual_handles() {
    unsafe {
        let dc = gdi32::CreateCompatibleDC(0);
        let bitmap = gdi32::CreateBitmap(8, 8, 1, 32, null());
        assert_ne!(bitmap, 0);
        let brush = gdi32::CreatePatternBrush(bitmap);
        assert_ne!(brush, 0);
        assert_eq!(NtGdiGetDCforBitmap(bitmap), 0);
        let original = gdi32::SelectObject(dc, bitmap);
        assert_ne!(original, 0);
        assert_eq!(NtGdiGetDCforBitmap(bitmap), dc);
        let mut storage = [0xabu8; 6];
        let usage = storage.as_mut_ptr().add(1).cast::<u32>();
        assert_eq!(NtGdiGetObjectBitmapHandle(dc, usage), 0);
        assert_eq!(storage, [0xab; 6]);
        assert_eq!(NtGdiGetObjectBitmapHandle(brush, null_mut()), 0);
        assert_eq!(NtGdiGetObjectBitmapHandle(brush, usage), bitmap);
        assert_eq!(storage, [0xab, 0, 0, 0, 0, 0xab]);
        assert_eq!(gdi32::SelectObject(dc, original), bitmap);
        assert_eq!(NtGdiGetDCforBitmap(bitmap), 0);
        assert_eq!(gdi32::DeleteObject(bitmap), TRUE);
        assert_eq!(NtGdiGetObjectBitmapHandle(brush, usage), 0);
        assert_eq!(gdi32::DeleteObject(brush), TRUE);
        assert_eq!(gdi32::DeleteDC(dc), TRUE);
    }
}

#[test]
fn native_text_queries_follow_selected_font_and_preserve_guards() {
    unsafe {
        let dc = gdi32::CreateCompatibleDC(0);
        let face: Vec<_> = "Arial\0".encode_utf16().collect();
        let font = gdi32::CreateFontW(-20, 0, 0, 0, 400, 0, 0, 0, 204, 0, 0, 0, 0, face.as_ptr());
        let original = gdi32::SelectObject(dc, font);
        assert_ne!(original, 0);
        assert_eq!(NtGdiGetCharSet(dc), (204 << 16) | 1251);
        let text = [65u16, 66];
        let mut expected = gdi32::SIZE { cx: 0, cy: 0 };
        assert_eq!(
            gdi32::GetTextExtentPoint32W(dc, text.as_ptr(), 2, &mut expected),
            TRUE
        );
        assert!(expected.cx > 0 && expected.cy > 0);
        let mut guard = [0xabu8; 10];
        let out = guard.as_mut_ptr().add(1).cast::<gdi32::SIZE>();
        assert_eq!(NtGdiGetTextExtent(dc, text.as_ptr(), -1, out, 0), FALSE);
        assert_eq!(NtGdiGetTextExtent(dc, text.as_ptr(), 2, out, 2), FALSE);
        assert_eq!(guard, [0xab; 10]);
        assert_eq!(NtGdiGetTextExtent(dc, text.as_ptr(), 2, out, 0), TRUE);
        let read = |s: *const gdi32::SIZE| {
            let size = s.read_unaligned();
            (size.cx, size.cy)
        };
        assert_eq!(read(out), read(&expected));
        assert_ne!(
            NtGdiGetCharacterPlacementW(dc, text.as_ptr(), 2, 0, null_mut(), 0),
            0
        );
        let mut indices = [0xdeadu16; 4];
        let glyphs = indices.as_mut_ptr().add(1);
        assert_eq!(
            NtGdiGetGlyphIndicesWInternal(dc, text.as_ptr(), 2, glyphs, 0, TRUE),
            u32::MAX
        );
        assert_eq!(indices, [0xdead; 4]);
        assert_eq!(
            NtGdiGetGlyphIndicesWInternal(dc, text.as_ptr(), 2, glyphs, 0, FALSE),
            2
        );
        assert_eq!((indices[0], indices[3]), (0xdead, 0xdead));
        assert_ne!(indices[1], indices[2]);
        assert_eq!(
            gdi32::GetTextExtentPointI(dc, glyphs, 2, &mut expected),
            TRUE
        );
        assert_eq!(NtGdiGetTextExtent(dc, glyphs, 2, out, 1), TRUE);
        assert_eq!(read(out), read(&expected));
        assert_eq!(NtGdiGetTextExtent(dc, null(), 0, out, 1), TRUE);
        assert_eq!(read(out), (0, 0));
        assert_eq!((guard[0], guard[9]), (0xab, 0xab));
        #[cfg(any(target_os = "macos", target_os = "ios"))]
        {
            let count = NtGdiGetGlyphIndicesWInternal(dc, null(), 0, null_mut(), 0, FALSE);
            assert_ne!(count, u32::MAX);
            assert!(count > u32::from(indices[2]));
        }
        assert_eq!(gdi32::SelectObject(dc, original), font);
        assert_eq!(gdi32::DeleteObject(font), TRUE);
        assert_eq!(gdi32::DeleteDC(dc), TRUE);
        assert_eq!(NtGdiGetCharSet(dc), 0);
        assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_HANDLE);
    }
}

#[test]
fn native_poly_text_out_observes_the_declared_record_count() {
    unsafe {
        let dc = gdi32::CreateCompatibleDC(0);
        let bitmap = gdi32::CreateBitmap(8, 8, 1, 32, null());
        let original = gdi32::SelectObject(dc, bitmap);
        assert_ne!(original, 0);
        gdi32::SetBkColor(dc, 0x112233);
        let mut bytes = [0u8; 113];
        let records = bytes.as_mut_ptr().add(1);
        for (i, left) in [(0, 0), (1, 4)] {
            let record = records.add(i * 56);
            // POLYTEXTW.fwOpts = ETO_OPAQUE, followed by its RECT.
            record
                .add(24)
                .cast::<[i32; 5]>()
                .write_unaligned([2, left, 1, left + 2, 3]);
        }
        assert_eq!(NtGdiPolyTextOutW(dc, records, u32::MAX, 0), FALSE);
        assert_eq!(NtGdiPolyTextOutW(dc, records, 1, 0), TRUE);
        assert_eq!(gdi32::GetPixel(dc, 1, 1), 0x112233);
        assert_ne!(gdi32::GetPixel(dc, 5, 1), 0x112233);
        assert_eq!(NtGdiPolyTextOutW(dc, records, 2, 0), TRUE);
        assert_eq!(gdi32::GetPixel(dc, 5, 1), 0x112233);
        assert_eq!(NtGdiDrawEscape(dc, 0, -1, null()), 0);
        assert_eq!(gdi32::SelectObject(dc, original), bitmap);
        assert_eq!(gdi32::DeleteObject(bitmap), TRUE);
        assert_eq!(gdi32::DeleteDC(dc), TRUE);
    }
}

#[test]
fn native_color_space_returns_bool_and_tracks_selection() {
    unsafe {
        let dc = gdi32::CreateCompatibleDC(0);
        let original = gdi32::GetColorSpace(dc);
        assert_ne!(original, 0);
        let mut input = [0u8; 593];
        let desc = input.as_mut_ptr().add(1);
        desc.cast::<[u32; 5]>()
            .write_unaligned([0x50534f43, 0x400, 588, 0x73524742, 4]);
        desc.add(588).write(2);
        assert_eq!(NtGdiCreateColorSpace(desc), 0);
        desc.add(588).write(0);
        let space = NtGdiCreateColorSpace(desc);
        assert_ne!(space, 0);
        assert_eq!(NtGdiSetColorSpace(dc, space), TRUE);
        assert_eq!(gdi32::GetColorSpace(dc), space);
        assert_eq!(NtGdiSetColorSpace(dc, dc), FALSE);
        assert_eq!(gdi32::GetColorSpace(dc), space);
        assert_eq!(NtGdiDeleteColorSpace(space), FALSE);
        assert_eq!(NtGdiSetColorSpace(dc, original), TRUE);
        assert_eq!(NtGdiDeleteColorSpace(space), TRUE);
        assert_eq!(NtGdiDeleteColorSpace(space), FALSE);
        assert_eq!(gdi32::DeleteDC(dc), TRUE);
    }
}

#[test]
fn native_font_resource_requires_bounded_single_name() {
    unsafe {
        let mut bytes = [0xabu8; 4];
        let mut size = 4;
        let name = [65u16, 0, 0];
        for (cwc, files) in [(0, 1), (1, 1), (3, 1), (2, 2), (u32::MAX, 1)] {
            assert_eq!(
                NtGdiGetFontResourceInfoInternalW(
                    name.as_ptr(),
                    cwc,
                    files,
                    4,
                    &mut size,
                    bytes.as_mut_ptr(),
                    0,
                ),
                FALSE
            );
            assert_eq!(size, 4);
            assert_eq!(bytes, [0xab; 4]);
        }
    }
}

#[test]
fn native_metafile_snapshots_bytes_and_requires_exact_read_size() {
    unsafe {
        let mut bytes = [8, 9, 10, 11];
        let tag = u32::from_be_bytes(*b"_PFM");
        let object = NtGdiCreateServerMetaFile(tag, 4, bytes.as_ptr(), 8, u32::MAX, 42);
        assert!(!object.is_null());
        bytes.fill(0xab);
        assert_eq!(
            NtGdiGetServerMetaFileBits(
                object,
                0,
                null_mut(),
                null_mut(),
                null_mut(),
                null_mut(),
                null_mut()
            ),
            4
        );
        let mut meta = [0xabu8; 18];
        let p = meta.as_mut_ptr().add(1).cast::<u32>();
        let read =
            |n, out| NtGdiGetServerMetaFileBits(object, n, out, p, p.add(1), p.add(2), p.add(3));
        assert_eq!(read(3, bytes.as_mut_ptr()), 0);
        assert_eq!(bytes, [0xab; 4]);
        assert_eq!(meta, [0xab; 18]);
        assert_eq!(read(4, bytes.as_mut_ptr()), 4);
        assert_eq!(bytes, [8, 9, 10, 11]);
        assert_eq!(
            p.cast::<[u32; 4]>().read_unaligned(),
            [tag, 8, u32::MAX, 42]
        );
        assert_eq!((meta[0], meta[17]), (0xab, 0xab));
        assert_eq!(gdi32::DeleteObject(object as usize), TRUE);
        assert_eq!(read(4, bytes.as_mut_ptr()), 0);
    }
}
