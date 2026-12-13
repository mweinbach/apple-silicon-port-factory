use crate::misc::gdi32::*;
use std::ptr::{null, null_mut};

// Passing a null-size frame lets us compare recording and replay at the
// device's own scale, independently of monitor millimetre rounding.
unsafe fn compare(draw: unsafe fn(usize), expected: &[u32]) {
    let frame = GdiRect::default();
    let recording = CreateEnhMetaFileW(0, null(), &frame, null());
    assert_ne!(recording, 0);
    draw(recording);
    let file = CloseEnhMetaFile(recording);
    assert_ne!(file, 0);
    let bits = enhanced_metafile_bits(file).unwrap();
    let mut offset = 0;
    let mut operations = Vec::new();
    while offset < bits.len() {
        operations.push(super::super::dword(&bits, offset));
        offset += super::super::dword(&bits, offset + 4) as usize;
    }
    assert_eq!(offset, bits.len());
    assert_eq!(operations, expected);
    let mut images = Vec::new();
    for replay in [false, true] {
        let dc = CreateCompatibleDC(0);
        let bitmap = CreateCompatibleBitmap(dc, 32, 32);
        let old = SelectObject(dc, bitmap);
        if replay {
            let target = GdiRect {
                left: 0,
                top: 0,
                right: 32,
                bottom: 32,
            };
            assert_eq!(PlayEnhMetaFile(dc, file, &target), TRUE);
        } else {
            draw(dc);
        }
        let mut image = Vec::new();
        for y in 0..32 {
            for x in 0..32 {
                image.push(GetPixel(dc, x, y));
            }
        }
        assert_eq!(SelectObject(dc, old), bitmap);
        assert_eq!(DeleteObject(bitmap), TRUE);
        assert_eq!(DeleteDC(dc), TRUE);
        images.push(image);
    }
    assert!(images[0].iter().any(|p| *p != 0 && *p != CLR_INVALID));
    for (i, (a, b)) in images[0].iter().zip(&images[1]).enumerate() {
        assert_eq!(a, b, "pixel ({}, {})", i % 32, i / 32);
    }
    assert_eq!(DeleteEnhMetaFile(file), TRUE);
}

#[test]
fn path_geometry_and_clip_match_direct_device_drawing() {
    unsafe fn draw(dc: usize) {
        assert_ne!(SetGraphicsMode(dc, GM_ADVANCED), 0);
        assert!(SaveDC(dc) > 0);
        assert_eq!(EndPath(dc), FALSE);
        assert_eq!(BeginPath(dc), TRUE);
        assert_eq!(Rectangle(dc, 2, 3, 24, 25), TRUE);
        assert_eq!(EndPath(dc), TRUE);
        assert_eq!(SelectClipPath(dc, RGN_COPY), TRUE);
        assert_eq!(BeginPath(dc), TRUE);
        assert_eq!(MoveToEx(dc, 0, 6, null_mut()), TRUE);
        let curve = [
            POINT { x: 5, y: 1 },
            POINT { x: 19, y: 1 },
            POINT { x: 29, y: 9 },
        ];
        assert_eq!(PolyBezierTo(dc, curve.as_ptr(), 3), TRUE);
        assert_eq!(LineTo(dc, 28, 13), TRUE);
        let poly = [POINT { x: 24, y: 26 }, POINT { x: 0, y: 27 }];
        assert_eq!(PolyDraw(dc, poly.as_ptr(), [2, 7u8].as_ptr(), 2), FALSE);
        assert_eq!(PolyDraw(dc, poly.as_ptr(), [2, 2u8].as_ptr(), 2), TRUE);
        assert_eq!(CloseFigure(dc), TRUE);
        assert_eq!(EndPath(dc), TRUE);
        assert_eq!(GetPath(dc, null_mut(), null_mut(), 0), 7);
        assert_eq!(FlattenPath(dc), TRUE);
        assert_eq!(StrokeAndFillPath(dc), TRUE);
        assert_eq!(GetPath(dc, null_mut(), null_mut(), 0), -1);
        assert_eq!(RestoreDC(dc, -1), TRUE);
    }
    unsafe {
        compare(
            draw,
            &[
                1, 33, 59, 43, 60, 67, 59, 27, 5, 54, 56, 61, 60, 65, 63, 34, 14,
            ],
        );
    }
}

#[test]
fn selected_regions_and_rectangle_clips_match_direct_device_drawing() {
    unsafe fn draw(dc: usize) {
        assert_ne!(SetGraphicsMode(dc, GM_ADVANCED), 0);
        assert!(SaveDC(dc) > 0);
        let rgn = CreateRectRgn(4, 2, 21, 29);
        assert_ne!(SelectClipRgn(dc, rgn), RGN_ERROR);
        assert_eq!(DeleteObject(rgn), TRUE);
        assert_ne!(OffsetClipRgn(dc, 2, 1), RGN_ERROR);
        assert_ne!(ExcludeClipRect(dc, 12, 8, 18, 27), RGN_ERROR);
        assert_ne!(IntersectClipRect(dc, 0, 1, 27, 24), RGN_ERROR);
        assert_ne!(SetMetaRgn(dc), RGN_ERROR);
        assert_eq!(Rectangle(dc, 0, 0, 30, 31), TRUE);
        assert_eq!(RestoreDC(dc, -1), TRUE);
    }
    unsafe {
        compare(draw, &[1, 33, 75, 26, 29, 30, 28, 43, 34, 14]);
        let classic = CreateMetaFileW(null());
        assert_eq!(BeginPath(classic), FALSE);
        assert_eq!(crate::teb::last_error(), 50);
        assert_eq!(Rectangle(classic, 0, 0, 8, 9), TRUE);
        let wm = CloseMetaFile(classic);
        assert_ne!(wm, 0);
        assert_eq!(DeleteMetaFile(wm), TRUE);
    }
}

#[test]
fn text_displacements_clipping_and_opaque_fills_match_direct_drawing() {
    unsafe fn draw(dc: usize) {
        let clip = GdiRect {
            left: 3,
            top: 6,
            right: 27,
            bottom: 25,
        };
        let text = [b'A' as u16, b'Z' as u16];
        let delta = [10, 2, 9, -1];
        assert_ne!(SetBkColor(dc, 0x204060), CLR_INVALID);
        assert_ne!(SetTextColor(dc, 0xffffff), CLR_INVALID);
        assert_eq!(ExtTextOutW(dc, 0, 0, 2, &clip, null(), 0, null()), TRUE);
        assert_ne!(SetBkMode(dc, 1), 0);
        assert_eq!(MoveToEx(dc, 4, 5, null_mut()), TRUE);
        assert_eq!(SetTextAlign(dc, 1), 0);
        assert_eq!(
            ExtTextOutW(dc, 0, 0, 0x2004, &clip, text.as_ptr(), 2, delta.as_ptr()),
            TRUE
        );
        let mut current = POINT::default();
        assert_eq!(GetCurrentPositionEx(dc, &mut current), TRUE);
        assert_eq!(current, POINT { x: 23, y: 6 });
    }
    unsafe {
        compare(draw, &[1, 25, 24, 84, 18, 27, 22, 84, 14]);
    }
}

#[test]
fn dib_rows_gradient_and_pattern_transfer_match_direct_pixels() {
    unsafe fn draw(dc: usize) {
        let info = [40i32, 2, 2, (32 << 16) | 1, 0, 16, 0, 0, 0, 0];
        let pixels = [0x00123456u32, 0x00ff8040, 0x00ffff00, 0x0000ffaa];
        let bits = pixels.as_ptr().cast();
        let bmi = info.as_ptr().cast();
        assert_eq!(
            SetDIBitsToDevice(dc, 1, 2, 2, 2, 0, 0, 0, 2, bits, bmi, 0),
            2
        );
        assert_eq!(
            StretchDIBits(dc, 4, 3, 21, 12, 0, 0, 2, 2, bits, bmi, 0, SRCCOPY),
            2
        );
        let vertices = [3u32, 16, 0xff00, 0, 29, 28, 0, 0xff00, 10, 16, 0, 0];
        let mesh = [0u32, 1];
        assert_eq!(
            GdiGradientFill(dc, vertices.as_ptr().cast(), 3, [0u32, 3].as_ptr(), 1, 0),
            FALSE
        );
        assert_eq!(
            GdiGradientFill(dc, vertices.as_ptr().cast(), 3, mesh.as_ptr(), 1, 0),
            TRUE
        );
        assert_eq!(PatBlt(dc, 12, 12, 6, 10, 0x00f00021), TRUE);
    }
    unsafe {
        compare(draw, &[1, 80, 81, 118, 76, 14]);
    }
}
