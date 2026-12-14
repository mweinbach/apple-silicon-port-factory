use super::*;
use std::ptr::{from_ref, null};

fn size(cx: i32, cy: i32) -> gdi32::SIZE {
    gdi32::SIZE { cx, cy }
}
fn raw<T>(value: &T) -> *const u8 {
    from_ref(value).cast()
}

struct Locked(usize, *mut u8);

impl Locked {
    unsafe fn new(width: i32, height: i32, stride: i32, format: u32, bits: *mut u8) -> Self {
        let handle = NtGdiEngCreateBitmap(size(width, height), stride, format, BMF_TOPDOWN, bits);
        assert_ne!(handle, 0);
        let p = NtGdiEngLockSurface(handle);
        assert!(!p.is_null());
        Self(handle, p)
    }
    unsafe fn desc(&self) -> Surface {
        self.1.cast::<Surface>().read_unaligned()
    }
}

impl Drop for Locked {
    fn drop(&mut self) {
        unsafe {
            NtGdiEngUnlockSurface(self.1);
            assert_eq!(NtGdiEngDeleteSurface(self.0), TRUE);
        }
    }
}

#[test]
fn bitmap_direction_stride_lifetime_and_authoritative_bounds() {
    unsafe {
        let mut guest = [0xabu8; 34];
        let p = guest.as_mut_ptr().add(1);
        crate::teb::set_last_error(0x321);
        for (stride, format, flags) in [
            (11, 6, 0),
            (16, 0, 0),
            (16, 7, 0),
            (-16, 6, 0),
            (16, 6, 0x100),
        ] {
            assert_eq!(
                NtGdiEngCreateBitmap(size(3, 2), stride, format, flags, p),
                0
            );
        }
        assert_eq!(
            NtGdiEngCreateBitmap(size(i32::MAX, i32::MAX), i32::MAX, 1, 0, null_mut()),
            0
        );
        assert_eq!(crate::teb::last_error(), 0x321);
        let handle = NtGdiEngCreateBitmap(size(3, 2), 16, 6, 0, p);
        let obj = NtGdiEngLockSurface(handle);
        assert!(!obj.is_null());
        assert_eq!(NtGdiEngLockSurface(handle), obj);
        let s = obj.cast::<Surface>().read_unaligned();
        assert_eq!(
            (s.hsurf, s.width, s.height, s.bytes, s.flags, s.kind),
            (handle, 3, 2, 32, 0, 0)
        );
        assert_eq!(
            (s.bits, s.scan0, s.delta),
            (p as usize, p.add(16) as usize, -16)
        );
        assert_eq!(NtGdiEngDeleteSurface(handle), FALSE);
        NtGdiEngUnlockSurface(obj);
        // The public record must never redirect writes into another buffer.
        let mut other = [0u8; 32];
        obj.add(56)
            .cast::<usize>()
            .write_unaligned(other.as_mut_ptr() as usize);
        assert_eq!(
            NtGdiEngEraseSurface(obj, raw(&[1, 0, 20, 1]), 0x12345678),
            TRUE
        );
        assert_eq!(other, [0; 32]);
        assert_eq!(
            &guest[21..29],
            &[0x78, 0x56, 0x34, 0x12, 0x78, 0x56, 0x34, 0x12]
        );
        assert_eq!(guest[..21], [0xab; 21]);
        assert_eq!(guest[29..], [0xab; 5]);
        assert_eq!(obj.cast::<Surface>().read_unaligned().unique, s.unique + 1);
        NtGdiEngUnlockSurface(obj);
        assert_eq!(NtGdiEngEraseSurface(obj, raw(&[0, 0, 1, 1]), 0), FALSE);
        assert_eq!(NtGdiEngDeleteSurface(handle), TRUE);
        assert!(NtGdiEngLockSurface(handle).is_null());
        assert_eq!(NtGdiEngDeleteSurface(handle), FALSE);
    }
}

#[test]
fn packed_pixel_formats_preserve_neighbors_and_padding() {
    unsafe {
        for (format, bytes) in [
            (1, vec![0x40]),
            (2, vec![0x0d]),
            (3, vec![0, 0x7d]),
            (4, vec![0, 0, 0x7d, 0x46]),
            (5, vec![0, 0, 0, 0x7d, 0x46, 0x25]),
            (6, vec![0, 0, 0, 0, 0x7d, 0x46, 0x25, 0xab]),
        ] {
            let b = Locked::new(3, 2, 16, format, null_mut());
            let s = b.desc();
            assert_eq!((s.bits, s.delta), (s.scan0, 16));
            assert_eq!(
                NtGdiEngEraseSurface(b.1, raw(&[1, 1, 2, 2]), 0xab25467d),
                TRUE
            );
            let mut expected = [0u8; 32];
            expected[16..16 + bytes.len()].copy_from_slice(&bytes);
            assert_eq!((s.bits as *const [u8; 32]).read_unaligned(), expected);
        }
    }
}

#[test]
fn driver_managed_surfaces_keep_opaque_cookies_and_have_no_cpu_storage() {
    unsafe {
        for kind in [STYPE_DEVICE, STYPE_DEVBITMAP] {
            let cookie = 0x123456789abc;
            let handle = if kind == STYPE_DEVICE {
                NtGdiEngCreateDeviceSurface(cookie, size(3, 4), 6)
            } else {
                NtGdiEngCreateDeviceBitmap(cookie, size(3, 4), 6)
            };
            let p = NtGdiEngLockSurface(handle);
            assert!(!p.is_null());
            let s = p.cast::<Surface>().read_unaligned();
            assert_eq!(
                (s.hsurf, s.dhsurf, s.kind, s.width, s.height, s.format),
                (handle, cookie, kind, 3, 4, 6)
            );
            assert_eq!((s.bits, s.scan0, s.bytes), (0, 0, 0));
            assert_eq!(NtGdiEngEraseSurface(p, raw(&[0, 0, 1, 1]), 0xffffff), FALSE);
            NtGdiEngUnlockSurface(p);
            assert_eq!(NtGdiEngDeleteSurface(handle), TRUE);
        }
        assert_eq!(NtGdiEngCreateDeviceSurface(1, size(3, -1), 6), 0);
        assert_eq!(NtGdiEngCreateDeviceBitmap(1, size(1, 1), 7), 0);
    }
}

#[test]
fn copy_preserves_overlapping_input_and_rejects_bad_translations_atomically() {
    unsafe {
        let mut data = [1u8, 2, 3, 4, 5, 6, 0x77, 0x88];
        let obj = Locked::new(6, 1, 8, 3, data.as_mut_ptr());
        assert_eq!(
            NtGdiEngCopyBits(
                obj.1,
                obj.1,
                null(),
                null(),
                raw(&[1, 0, 6, 1]),
                raw(&[0, 0])
            ),
            TRUE
        );
        assert_eq!(data, [1, 1, 2, 3, 4, 5, 0x77, 0x88]);
        let table = [0u32, 10, 20, 30, 40];
        let xlate = [2u64 << 32, 5u64 << 32, table.as_ptr() as u64];
        assert_eq!(NtGdiXLATEOBJ_iXlate(raw(&xlate), 4), 40);
        assert_eq!(NtGdiXLATEOBJ_iXlate(raw(&xlate), 5), u32::MAX);
        let copy = |clip| {
            NtGdiEngCopyBits(
                obj.1,
                obj.1,
                clip,
                raw(&xlate),
                raw(&[0, 0, 6, 1]),
                raw(&[0, 0]),
            )
        };
        assert_eq!(copy(null()), FALSE);
        assert_eq!(data, [1, 1, 2, 3, 4, 5, 0x77, 0x88]);
        assert_eq!(copy(raw(&[0, 2, 0, 5, 1, 3])), FALSE);
        assert_eq!(copy(raw(&[0, 2, 0, 5, 1, 1])), TRUE);
        assert_eq!(data, [1, 1, 20, 30, 40, 5, 0x77, 0x88]);
        assert_eq!(
            NtGdiEngCopyBits(
                obj.1,
                obj.1,
                null(),
                null(),
                raw(&[i32::MIN, 0, i32::MAX, 1]),
                raw(&[0, 0])
            ),
            FALSE
        );
        assert_eq!(data, [1, 1, 20, 30, 40, 5, 0x77, 0x88]);
    }
}

#[test]
fn masked_rop_solid_mix_and_stretch_keep_the_source_origin() {
    unsafe {
        let mut pixels = [11u8, 12, 13, 14, 15, 16, 17, 18];
        let mut values = [1u8, 2, 3, 4];
        let mut mask = [0b10100000u8, 0, 0, 0];
        let dst = Locked::new(8, 1, 8, 3, pixels.as_mut_ptr());
        let src = Locked::new(4, 1, 4, 3, values.as_mut_ptr());
        let m = Locked::new(4, 1, 4, 1, mask.as_mut_ptr());
        let start = [0, 0];
        let half = [0, 0, 4, 1];
        let full = [0, 0, 8, 1];
        let brush = [0xa5u64, 0, 0];
        let clip = [0, 1, 0, 7, 1, 1];
        assert_eq!(
            NtGdiEngBitBlt(
                dst.1,
                src.1,
                m.1,
                null(),
                null(),
                raw(&half),
                raw(&start),
                raw(&start),
                null(),
                null(),
                0xaacc
            ),
            TRUE
        );
        assert_eq!(pixels, [1, 12, 3, 14, 15, 16, 17, 18]);
        assert_eq!(
            NtGdiEngPaint(dst.1, raw(&clip), raw(&brush), null(), 0x0d0d),
            TRUE
        );
        assert_eq!(pixels, [1, 0xa5, 0xa5, 0xa5, 0xa5, 0xa5, 0xa5, 18]);
        assert_eq!(
            NtGdiEngStretchBlt(
                dst.1,
                src.1,
                null(),
                raw(&clip),
                null(),
                null(),
                null(),
                raw(&full),
                raw(&half),
                null(),
                3
            ),
            TRUE
        );
        assert_eq!(pixels, [1, 1, 2, 2, 3, 3, 4, 18]);
        assert_eq!(
            NtGdiEngStretchBltROP(
                dst.1,
                src.1,
                m.1,
                null(),
                null(),
                null(),
                null(),
                raw(&full),
                raw(&half),
                raw(&start),
                3,
                raw(&brush),
                0xaaf0
            ),
            FALSE
        );
        assert_eq!(
            NtGdiEngStretchBltROP(
                dst.1,
                src.1,
                m.1,
                null(),
                null(),
                null(),
                null(),
                raw(&full),
                raw(&half),
                raw(&start),
                3,
                raw(&brush),
                0xaa33
            ),
            TRUE
        );
        assert_eq!(pixels, [254, 254, 2, 2, 252, 252, 4, 18]);
        assert_eq!(
            NtGdiEngTransparentBlt(dst.1, src.1, null(), null(), raw(&half), raw(&half), 2, 1),
            FALSE
        );
        assert_eq!(
            NtGdiEngTransparentBlt(dst.1, src.1, null(), null(), raw(&half), raw(&half), 2, 0),
            TRUE
        );
        assert_eq!(pixels, [1, 254, 3, 4, 252, 252, 4, 18]);
    }
}

#[test]
fn alpha_blend_rounds_constant_and_premultiplied_channels() {
    unsafe {
        let mut pixels = [0xff0000ffu32];
        let mut values = [0x80800000u32];
        let dst = Locked::new(1, 1, 4, 6, pixels.as_mut_ptr().cast());
        let src = Locked::new(1, 1, 4, 6, values.as_mut_ptr().cast());
        let area = [0, 0, 1, 1];
        let blend = |spec: [u8; 4]| {
            NtGdiEngAlphaBlend(
                dst.1,
                src.1,
                null(),
                null(),
                raw(&area),
                raw(&area),
                raw(&spec),
            )
        };
        assert_eq!(blend([1, 0, 255, 1]), FALSE);
        assert_eq!(pixels, [0xff0000ff]);
        assert_eq!(blend([0, 0, 255, 1]), TRUE);
        assert_eq!(pixels, [0xff80007f]);
        pixels[0] = 0xff0000ff;
        assert_eq!(blend([0, 0, 128, 1]), TRUE);
        assert_eq!(pixels, [0xff4000bf]);
        pixels[0] = 0xff0000ff;
        assert_eq!(blend([0, 0, 128, 0]), TRUE);
        assert_eq!(pixels, [0xbf40007f]);
    }
}

#[test]
fn rectangular_clip_enumeration_can_retry_and_the_path_is_independent() {
    unsafe {
        let clip = NtGdiEngCreateClip();
        assert!(!clip.is_null());
        let rect = Rect {
            left: -2,
            top: 1,
            right: 5,
            bottom: 8,
        };
        clip.cast::<Clip>().write_unaligned(Clip {
            bounds: rect,
            complexity: DC_RECT,
            full_complexity: 1,
            ..Clip::default()
        });
        assert_eq!(NtGdiCLIPOBJ_cEnumStart(clip, TRUE, 0, 5, 1), u32::MAX);
        assert_eq!(NtGdiCLIPOBJ_cEnumStart(clip, TRUE, 0, 4, 1), 1);
        let mut bytes = [0xabu8; 22];
        let out = bytes.as_mut_ptr().add(1).cast::<u32>();
        assert_eq!(NtGdiCLIPOBJ_bEnum(clip, 3, out), FALSE);
        assert_eq!(bytes, [0xab; 22]);
        assert_eq!(NtGdiCLIPOBJ_bEnum(clip, 19, out), TRUE);
        assert_eq!(out.read_unaligned(), 0);
        assert_eq!(&bytes[5..], &[0xab; 17]);
        assert_eq!(NtGdiCLIPOBJ_bEnum(clip, 20, out), FALSE);
        assert_eq!(out.read_unaligned(), 1);
        assert_eq!(out.add(1).cast::<Rect>().read_unaligned(), rect);
        assert_eq!((bytes[0], bytes[21]), (0xab, 0xab));
        assert_eq!(NtGdiCLIPOBJ_bEnum(clip, 20, out), FALSE);
        assert_eq!(out.read_unaligned(), 0);
        let path = NtGdiCLIPOBJ_ppoGetPath(clip);
        assert!(!path.is_null());
        NtGdiEngDeleteClip(clip);
        let mut bounds = [0i32; 4];
        NtGdiPATHOBJ_vGetBounds(path, bounds.as_mut_ptr().cast());
        assert_eq!(bounds, [-32, 16, 81, 129]);
        let mut pd = [0u32; 4];
        assert_eq!(NtGdiPATHOBJ_bEnum(path, pd.as_mut_ptr().cast()), FALSE);
        assert_eq!(&pd[..2], &[11, 4]);
        let points = pd
            .as_ptr()
            .add(2)
            .cast::<*const [i32; 8]>()
            .read_unaligned();
        assert_eq!(
            points.read_unaligned(),
            [-32, 16, 80, 16, 80, 128, -32, 128]
        );
        assert_eq!(NtGdiPATHOBJ_bEnum(path, pd.as_mut_ptr().cast()), FALSE);
        assert_eq!(pd, [0; 4]);
        path.cast::<u32>().write_unaligned(4 | 8);
        NtGdiPATHOBJ_vEnumStart(path);
        assert_eq!(NtGdiPATHOBJ_bEnum(path, pd.as_mut_ptr().cast()), FALSE);
        assert_eq!(&pd[..2], &[11, 4]);
        let points = pd
            .as_ptr()
            .add(2)
            .cast::<*const [i32; 8]>()
            .read_unaligned();
        assert_eq!(points.read_unaligned(), [-2, 1, 5, 1, 5, 8, -2, 8]);
        NtGdiEngDeletePath(path);
        pd.fill(0xdead);
        assert_eq!(NtGdiPATHOBJ_bEnum(path, pd.as_mut_ptr().cast()), FALSE);
        assert_eq!(pd, [0xdead; 4]);
    }
}

#[test]
fn outline_and_fill_use_distinct_brushes_and_reject_styled_lines() {
    unsafe {
        let c = NtGdiEngCreateClip();
        assert!(!c.is_null());
        c.cast::<[i32; 6]>().write_unaligned([0, 1, 1, 4, 4, 1]);
        let path = NtGdiCLIPOBJ_ppoGetPath(c);
        assert!(!path.is_null());
        NtGdiEngDeleteClip(c);
        let mut data = [0u8; 36];
        let dst = Locked::new(6, 6, 6, 3, data.as_mut_ptr());
        let fill = [0x22u64, 0, 0];
        let stroke = [0x55u64, 0, 0];
        let mut attrs = [0i32; 10];
        attrs[3] = 1;
        assert_eq!(
            NtGdiEngFillPath(dst.1, path, null(), raw(&fill), null(), 13, 1),
            TRUE
        );
        assert_eq!(&data[6..12], &[0, 34, 34, 34, 0, 0]);
        assert_eq!(
            NtGdiEngStrokePath(
                dst.1,
                path,
                null(),
                null(),
                raw(&stroke),
                null(),
                raw(&attrs),
                13
            ),
            TRUE
        );
        assert_eq!(&data[6..12], &[0, 85, 85, 85, 85, 0]);
        assert_eq!(&data[12..18], &[0, 85, 34, 34, 85, 0]);
        let expected = data;
        data.fill(0);
        attrs[0] = 8;
        let draw = |attrs: &[i32; 10]| {
            NtGdiEngStrokeAndFillPath(
                dst.1,
                path,
                null(),
                null(),
                raw(&stroke),
                raw(attrs),
                raw(&fill),
                null(),
                13,
                2,
            )
        };
        assert_eq!(draw(&attrs), FALSE);
        assert_eq!(data, [0; 36]);
        attrs[0] = 0;
        assert_eq!(draw(&attrs), TRUE);
        assert_eq!(data, expected);
        NtGdiEngDeletePath(path);
    }
}

#[test]
fn line_ties_follow_the_eight_octants_and_the_last_endpoint_is_excluded() {
    unsafe {
        let mut data = [0u8; 100];
        let dst = Locked::new(10, 10, 10, 3, data.as_mut_ptr());
        let brush = [0x3cu64, 0, 0];
        // x- and y-major tie cases walk a half-pixel at each step.
        for swap in [false, true] {
            for major in [-1, 1] {
                for minor in [-1, 1] {
                    data.fill(0);
                    let point = |u, v| if swap { (v, u) } else { (u, v) };
                    let (x, y) = point(5 + 4 * major, 5 + 2 * minor);
                    assert_eq!(
                        NtGdiEngLineTo(dst.1, null(), raw(&brush), 5, 5, x, y, null(), 13),
                        TRUE
                    );
                    let mut expected = [0u8; 100];
                    let steps = if minor > 0 {
                        [0, 0, 1, 1]
                    } else {
                        [0, -1, -1, -2]
                    };
                    for (i, minor_delta) in steps.into_iter().enumerate() {
                        let (x, y) = point(5 + i as i32 * major, 5 + minor_delta);
                        expected[(10 * y + x) as usize] = 0x3c;
                    }
                    assert_eq!(data, expected);
                }
            }
        }
        data.fill(0);
        let clip = [0, 1, 1, 4, 4, 1];
        assert_eq!(
            NtGdiEngLineTo(
                dst.1,
                raw(&clip),
                raw(&brush),
                i32::MIN,
                2,
                i32::MAX,
                2,
                null(),
                13
            ),
            TRUE
        );
        assert_eq!(&data[20..25], &[0, 0x3c, 0x3c, 0x3c, 0]);
        assert_eq!(data.iter().filter(|&&v| v != 0).count(), 3);
    }
}

#[test]
fn associate_surface_updates_hdev_hooks_and_tracks_printer_abort() {
    use crate::misc::winspool_drv::state::DEFAULT_PRINTER_NAME;
    unsafe {
        // Negative: invalid surface handle and unsupported hook bits.
        assert_eq!(NtGdiEngAssociateSurface(0, 0x1000, 0), FALSE);
        assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_HANDLE);
        assert_eq!(NtGdiEngAssociateSurface(0xdead_beef, 0x1000, 1), FALSE);
        assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_HANDLE);

        let dst = Locked::new(4, 4, 16, 6, null_mut());
        assert_eq!(surface_association(dst.0), Some((0, 0)));
        assert_eq!(dst.desc().hdev, 0);

        // Bit 9 (0x200) and high bits are outside winddi.h HOOK_FLAGS (0x0003_b5ff).
        assert_eq!(NtGdiEngAssociateSurface(dst.0, 0x1234, 0x0000_0200), FALSE);
        assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_PARAMETER);
        assert_eq!(NtGdiEngAssociateSurface(dst.0, 0x1234, 0x8000_0000), FALSE);
        assert_eq!(surface_association(dst.0), Some((0, 0)));

        // Valid association updates both registry and live locked SURFOBJ.hdev.
        let hooks = 0x0000_0001 | 0x0000_0008 | 0x0002_0000; // BITBLT | TEXTOUT | GRADIENTFILL
        assert_eq!(NtGdiEngAssociateSurface(dst.0, 0x1234, hooks), TRUE);
        assert_eq!(surface_association(dst.0), Some((0x1234, hooks)));
        assert_eq!(dst.desc().hdev, 0x1234);

        // Passing hdev == 0 disassociates while preserving requested hook flags.
        assert_eq!(NtGdiEngAssociateSurface(dst.0, 0, 0), TRUE);
        assert_eq!(surface_association(dst.0), Some((0, 0)));
        assert_eq!(dst.desc().hdev, 0);

        // Device surface association also works.
        let dev = NtGdiEngCreateDeviceSurface(0x5555, size(8, 8), 6);
        assert_ne!(dev, 0);
        assert_eq!(NtGdiEngAssociateSurface(dev, 0x7777, HOOK_FLAGS), TRUE);
        assert_eq!(surface_association(dev), Some((0x7777, HOOK_FLAGS)));
        let dev_pso = NtGdiEngLockSurface(dev);
        assert!(!dev_pso.is_null());
        assert_eq!(dev_pso.cast::<Surface>().read_unaligned().hdev, 0x7777);
        NtGdiEngUnlockSurface(dev_pso);
        assert_eq!(NtGdiEngDeleteSurface(dev), TRUE);

        // EngCheckAbort on null / unassociated surface returns FALSE.
        assert_eq!(NtGdiEngCheckAbort(null_mut()), FALSE);
        assert_eq!(NtGdiEngCheckAbort(dst.1), FALSE);

        // Link surface to a real virtual printer DC and track StartDoc/AbortDoc/EndDoc.
        let device: Vec<u16> = DEFAULT_PRINTER_NAME.encode_utf16().chain([0]).collect();
        let prn_dc = gdi32::CreateDCW(null(), device.as_ptr(), null(), null());
        assert_ne!(prn_dc, 0);
        assert_eq!(NtGdiEngAssociateSurface(dst.0, prn_dc, 0), TRUE);
        assert_eq!(NtGdiEngCheckAbort(dst.1), FALSE);

        let mut doc_info = [40usize, 0, 0, 0, 0];
        let job1 = gdi32::StartDocW(prn_dc, doc_info.as_mut_ptr().cast());
        assert!(job1 > 0);
        assert_eq!(NtGdiEngCheckAbort(dst.1), FALSE);
        assert!(gdi32::AbortDoc(prn_dc) > 0);
        assert_eq!(NtGdiEngCheckAbort(dst.1), TRUE);

        // A new print job resets the aborted state; clean EndDoc stays non-aborted.
        let job2 = gdi32::StartDocW(prn_dc, doc_info.as_mut_ptr().cast());
        assert!(job2 > 0);
        assert_eq!(NtGdiEngCheckAbort(dst.1), FALSE);
        assert!(gdi32::EndDoc(prn_dc) > 0);
        assert_eq!(NtGdiEngCheckAbort(dst.1), FALSE);

        assert_eq!(gdi32::DeleteDC(prn_dc), TRUE);
    }
}
