//! Classic WMF decoding, normalization and rendering metadata regression tests.
//! SPDX-License-Identifier: LGPL-2.1-or-later

use super::super::MAX_IMAGE_DIM;
use super::super::{
    decode, emf, visit_emf, Metafile, Origin, Records, FORMAT_EMF, FORMAT_WMF, STATUS_OK,
};
use super::bitmap::{Bitmap16, Dib};
use super::*;

fn words(values: &[u16]) -> Vec<u8> {
    values.iter().copied().flat_map(u16::to_le_bytes).collect()
}

fn example(slots: u16, records: &[(u16, &[u8])]) -> Vec<u8> {
    let mut file = words(&[1, 9, 0x300, 0, 0, slots, 0, 0, 0]);
    let mut max_words = 3;
    for &(kind, params) in records {
        assert_eq!(params.len() & 1, 0);
        let n = 3 + (params.len() / 2) as u32;
        max_words = max_words.max(n);
        file.extend_from_slice(&n.to_le_bytes());
        file.extend_from_slice(&kind.to_le_bytes());
        file.extend_from_slice(params);
    }
    file.extend_from_slice(&words(&[3, 0, 0]));
    let size = (file.len() / 2) as u32;
    file[6..10].copy_from_slice(&size.to_le_bytes());
    file[12..16].copy_from_slice(&max_words.to_le_bytes());
    file
}

#[test]
fn bitmap_transfer_reconstructs_dib_offsets_extents_and_scan_ranges() {
    let mut info = words(&[
        40, 0, 2, 0, 2, 0, 1, 24, 0, 0, 16, 0, 0, 0, 0, 0, 0, 0, 0, 0,
    ]);
    let pixels = [
        0x11, 0x22, 0x33, 0x44, 0x55, 0x66, 0, 0, 0x77, 0x88, 0x99, 0xaa, 0xbb, 0xcc, 0, 0,
    ];
    info.extend_from_slice(&pixels);
    for (function, mut params) in [
        (0x0940, words(&[0x0020, 0x00cc, 0, 0, 2, 2, 3, 5])),
        (0x0b41, words(&[0x0020, 0x00cc, 2, 2, 0, 0, 10, 15, 3, 5])),
        (
            0x0f43,
            words(&[0x0020, 0x00cc, 0, 2, 2, 0, 0, 10, 15, 3, 5]),
        ),
        (0x0d33, words(&[0, 2, 0, 0, 0, 2, 2, 3, 5])),
    ] {
        params.extend_from_slice(&info);
        let file = example(0, &[(function, &params)]);
        let m = Metafile::decode(file, Origin::Image).unwrap();
        let expected = if function == 0x0d33 { 80 } else { 81 };
        let mut seen = 0;
        assert_eq!(
            m.visit(|kind, _, data| {
                if kind != expected {
                    return true;
                }
                seen += 1;
                let start = if expected == 80 { 76 } else { 80 };
                let ext = if matches!(function, 0x0b41 | 0x0f43) {
                    [19, 12]
                } else {
                    [6, 4]
                };
                assert_eq!(
                    [0, 4, 8, 12].map(|off| dword(data, off).unwrap()),
                    [5, 3, ext[0], ext[1]]
                );
                assert_eq!(
                    [16, 20, 24, 28, 32, 36].map(|off| dword(data, off).unwrap()),
                    [5, 3, 0, 0, 2, 2]
                );
                assert_eq!(
                    [40, 44, 48, 52, 56].map(|off| dword(data, off).unwrap()),
                    [start, 40, start + 40, 16, 0]
                );
                if expected == 80 {
                    assert_eq!([60, 64].map(|off| dword(data, off).unwrap()), [0, 2]);
                } else {
                    assert_eq!(dword(data, 60), Ok(0x00cc_0020));
                }
                assert_eq!(&data[start as usize - 8..], &info);
                true
            }),
            STATUS_OK
        );
        assert_eq!(seen, 1);
        params.truncate(params.len() - 2);
        assert_eq!(
            convert(&example(0, &[(function, &params)]), "test").err(),
            Some(INVALID_DATA)
        );
    }
    let mut partial = words(&[0, 1, 1, 0, 0, 2, 2, 3, 5]);
    partial.extend_from_slice(&info[..48]);
    let file = example(0, &[(0x0d33, &partial)]);
    let m = Metafile::decode(file, Origin::Image).unwrap();
    let mut data = Vec::new();
    assert_eq!(
        m.visit(|ty, _, payload| {
            if ty == 80 {
                data = payload.to_vec();
            }
            true
        }),
        STATUS_OK
    );
    assert_eq!([52, 60, 64].map(|i| dword(&data, i).unwrap()), [8, 1, 1]);
    assert_eq!(&data[108..], &pixels[..8]);
    partial[4] = 2;
    assert_eq!(
        convert(&example(0, &[(0x0d33, &partial)]), "test").err(),
        Some(INVALID_DATA)
    );
}

#[test]
fn bitmap_info_core_palette_masks_rle_and_corruption() {
    let mut core = words(&[12, 0, 2, 1, 1, 1]);
    core.extend_from_slice(&[1, 2, 3, 4, 5, 6, 0x80, 0, 0, 0]);
    let dib = Dib::parse(&core, None, 0).unwrap();
    assert_eq!(dib.info.len(), 48);
    assert_eq!(
        [0, 4, 8, 12, 16].map(|i| dword(&dib.info, i).unwrap()),
        [40, 2, 1, 0x10001, 0]
    );
    assert_eq!(&dib.info[40..], &[1, 2, 3, 0, 4, 5, 6, 0]);
    assert_eq!(dib.bits, &[0x80, 0, 0, 0]);
    for n in 0..core.len() {
        assert!(Dib::parse(&core[..n], None, 0).is_err());
    }

    let mask = words(&[
        40, 0, 2, 0, 1, 0, 1, 16, 3, 0, 4, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0xf800, 0, 0x07e0, 0, 0x001f,
        0, 0xf800, 0x001f,
    ]);
    let dib = Dib::parse(&mask, None, 0).unwrap();
    assert_eq!(dib.info, &mask[..52]);
    assert_eq!(dib.bits, &mask[52..]);

    let mut rle = words(&[
        40, 0, 2, 0, 1, 0, 1, 8, 1, 0, 4, 0, 0, 0, 0, 0, 2, 0, 0, 0, 0, 0, 0xffff, 0xff, 0x102,
        0x100,
    ]);
    let dib = Dib::parse(&rle, None, 0).unwrap();
    assert_eq!(dib.info.len(), 48);
    assert_eq!(dib.bits, &[2, 1, 0, 1]);
    for (offset, value, status) in [
        (0, 18, INVALID_DATA),
        (4, 0, INVALID_DATA),
        (4, MAX_IMAGE_DIM + 1, STATUS_OUT_OF_MEMORY),
        (8, i32::MIN as u32, INVALID_DATA),
        (12, 8 << 16, INVALID_DATA),
        (16, 0x12345678, STATUS_NOT_IMPLEMENTED),
        (20, 5, INVALID_DATA),
        (32, 257, INVALID_DATA),
    ] {
        let original = dword(&rle, offset).unwrap();
        rle[offset..offset + 4].copy_from_slice(&value.to_le_bytes());
        assert_eq!(Dib::parse(&rle, None, 0).err(), Some(status));
        rle[offset..offset + 4].copy_from_slice(&original.to_le_bytes());
    }
}

#[test]
fn bitmap16_blits_repack_rows_and_retain_source_and_destination_rectangles() {
    let mut packed = words(&[0, 2, 2, 6, 0x1801]);
    packed.extend_from_slice(&[1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12]);
    let mut blit = words(&[0x20, 0xcc, 1, 0, 1, 2, 7, 6]);
    blit.extend_from_slice(&packed);
    let mut stretch = words(&[0x20, 0xcc, 2, 2, 0, 0, 9, 8, 3, 4]);
    stretch.extend_from_slice(&packed);
    let mut pattern = packed[..10].to_vec();
    pattern.resize(32, 0x7f);
    pattern.extend_from_slice(&packed[10..]);
    let file = example(
        1,
        &[(0x0922, &blit), (0x0b23, &stretch), (0x01f9, &pattern)],
    );
    let emr = convert(&file, "test").unwrap();
    let mut seen = Vec::new();
    visit_emf(&emr, &mut |kind, _, p| {
        let get = |off| dword(p, off).unwrap();
        let at = match kind {
            76 => {
                assert_eq!(
                    [16, 20, 24, 28, 32, 36, 40].map(get),
                    [6, 7, 2, 1, 0x00cc0020, 0, 1]
                );
                assert_eq!([76, 80, 84, 88].map(get), [100, 40, 140, 16]);
                92
            }
            77 => {
                assert_eq!(
                    [16, 20, 24, 28, 32, 36, 40].map(get),
                    [4, 3, 8, 9, 0x00cc0020, 0, 0]
                );
                assert_eq!([76, 80, 84, 88, 92, 96].map(get), [108, 40, 148, 16, 2, 2]);
                100
            }
            94 => {
                assert_eq!([0, 4, 8, 12, 16, 20].map(get), [1, 0, 32, 40, 72, 16]);
                24
            }
            _ => return true,
        };
        seen.push(kind);
        assert_eq!(get(at + 4), 2);
        assert_eq!(get(at + 8) as i32, -2);
        assert_eq!(get(at + 12), 1 | 24 << 16);
        assert_eq!(get(at + 20), 16);
        assert_eq!(
            &p[at + 40..],
            &[1, 2, 3, 4, 5, 6, 0, 0, 7, 8, 9, 10, 11, 12, 0, 0]
        );
        true
    })
    .unwrap();
    assert_eq!(seen, [76, 77, 94]);
    for len in 0..packed.len() {
        assert_eq!(
            Bitmap16::parse(&packed[..len], false).err(),
            Some(INVALID_DATA)
        );
    }
    for (at, value, status) in [
        (2, 0, INVALID_DATA),
        (4, 0xffff, INVALID_DATA),
        (6, 4, INVALID_DATA),
        (8, 0x1802, INVALID_DATA),
        (8, 0x0301, STATUS_NOT_IMPLEMENTED),
    ] {
        let mut bad = packed.clone();
        bad[at..at + 2].copy_from_slice(&u16::to_le_bytes(value));
        assert_eq!(Bitmap16::parse(&bad, false).err(), Some(status));
    }
    assert_eq!(Bitmap16::parse(&packed, true).err(), Some(INVALID_DATA));
    let aligned = words(&[0, 1, 1, 4, 0x2001, 0x1234, 0x5678]);
    let (_, bits) = Bitmap16::parse(&aligned, false).unwrap().dib(None).unwrap();
    assert!(matches!(bits, std::borrow::Cow::Borrowed(_)));
}

#[test]
fn word_bitmap_blits_honor_short_rop_and_separate_planes_and_depth() {
    let mut pixels = words(&[2, 2, 6, 1, 24]);
    pixels.extend_from_slice(&[1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12]);
    let mut copy = words(&[0xcc, 1, 0, 1, 2, 7, 6]);
    copy.extend_from_slice(&pixels);
    let mut stretch = words(&[0x20, 0xcc, 2, 2, 0, 0, 9, 8, 3, 4]);
    stretch.extend_from_slice(&pixels);
    let file = example(0, &[(0x0922, &copy), (0x0b23, &stretch)]);
    let emr = convert(&file, "test").unwrap();
    let mut seen = Vec::new();
    visit_emf(&emr, &mut |kind, _, p| {
        if !matches!(kind, 76 | 77) {
            return true;
        }
        seen.push(kind);
        let get = |off| dword(p, off).unwrap();
        let at = if kind == 76 { 92 } else { 100 };
        assert_eq!(
            [16, 20, 24, 28, 32, 36, 40].map(get),
            if kind == 76 {
                [6, 7, 2, 1, 0x00cc0000, 0, 1]
            } else {
                [4, 3, 8, 9, 0x00cc0020, 0, 0]
            }
        );
        assert_eq!(get(at + 8) as i32, -2);
        assert_eq!(get(at + 12), 1 | 24 << 16);
        assert_eq!(
            &p[at + 40..],
            &[1, 2, 3, 4, 5, 6, 0, 0, 7, 8, 9, 10, 11, 12, 0, 0]
        );
        true
    })
    .unwrap();
    assert_eq!(seen, [76, 77]);
    // Nonzero bmType and one scan line can resemble a WORD bitmap.
    // A complete standard record takes precedence.
    let standard = words(&[0x20, 0xcc, 0, 0, 1, 1, 4, 5, 5, 1, 1, 4, 0x2001, 1, 2]);
    let file = example(0, &[(0x0922, &standard)]);
    let mut shape = None;
    visit_emf(&convert(&file, "test").unwrap(), &mut |kind, _, p| {
        if kind == 76 {
            shape = Some([16, 20, 24, 28, 32, 92 + 12].map(|i| dword(p, i).unwrap()));
        }
        true
    })
    .unwrap();
    assert_eq!(shape, Some([5, 4, 1, 1, 0x00cc0020, 0x00200001]));
    for (opcode, body, start) in [(0x0922, &copy, 14), (0x0b23, &stretch, 20)] {
        for off in [0, 2, 4, 6, 8] {
            let mut damaged = body.clone();
            damaged[start + off..start + off + 2].fill(0);
            assert!(convert(&example(0, &[(opcode, &damaged)]), "test").is_err());
        }
        for end in [body.len() - 2, body.len() + 2] {
            let mut damaged = body.clone();
            damaged.resize(end, 0);
            assert!(convert(&example(0, &[(opcode, &damaged)]), "test").is_err());
        }
    }
}

#[test]
fn old_pattern_brush_paths_keep_device_rows_distinct_from_dibs() {
    // Both carry BITMAPINFOHEADER. The CreateBitmap path skips one
    // reserved DWORD, uses top-down WORD rows and needs padding.
    let mut ddb = words(&[3, 0, 40, 0, 2, 0, 1, 0, 1, 24]);
    ddb.resize(44, 0);
    let mut dib = ddb.clone();
    dib[0] = 5;
    ddb.extend_from_slice(&[0x7f; 4]);
    ddb.extend_from_slice(&[1, 2, 3, 4, 5, 6]);
    dib.extend_from_slice(&[7, 8, 9, 10, 11, 12, 0, 0]);
    let file = example(2, &[(0x01f9, &ddb), (0x01f9, &dib)]);
    let emr = convert(&file, "test").unwrap();
    let mut ids = Vec::new();
    visit_emf(&emr, &mut |kind, _, p| {
        if kind != 94 {
            return true;
        }
        let get = |i| dword(p, i).unwrap();
        let id = get(0);
        ids.push(id);
        assert_eq!([4, 8, 12, 16, 20].map(get), [0, 32, 40, 72, 8]);
        assert_eq!(get(24 + 8) as i32, if id == 1 { -1 } else { 1 });
        assert_eq!(
            &p[64..],
            if id == 1 {
                &[1, 2, 3, 4, 5, 6, 0, 0]
            } else {
                &[7, 8, 9, 10, 11, 12, 0, 0]
            }
        );
        true
    })
    .unwrap();
    assert_eq!(ids, [1, 2]);
    for bytes in [&ddb, &dib] {
        for end in (0..bytes.len()).step_by(2) {
            assert!(convert(&example(1, &[(0x01f9, &bytes[..end])]), "test").is_err());
        }
    }
    ddb[16] = 2;
    assert!(convert(&example(1, &[(0x01f9, &ddb)]), "test").is_err());
    ddb[16] = 1;
    ddb[20] = 1;
    assert!(convert(&example(1, &[(0x01f9, &ddb)]), "test").is_err());
}

#[test]
fn bitmap16_monochrome_preserves_live_palette_and_deferred_brush_colors() {
    let mut pattern = words(&[0, 8, 1, 2, 0x0101]);
    pattern.resize(32, 0x7f);
    pattern.extend_from_slice(&[0xaa, 0]);
    let blit = words(&[0x20, 0xcc, 0, 0, 1, 8, 1, 1, 0, 8, 1, 2, 0x0101, 0xaa]);
    let mut pal = words(&[0x300, 2]);
    pal.extend_from_slice(&[0, 0, 0, 0, 0x11, 0x22, 0x33, 1]);
    let file = example(
        2,
        &[
            (0x00f7, &pal),
            (0x0234, &words(&[0])),
            (0x0209, &words(&[1, 0x100])),
            (0x0201, &words(&[0x5544, 0x66])),
            (0x01f9, &pattern),
            (0x0922, &blit),
            (0x0436, &words(&[1, 1, 0x8877, 0x199])),
            (0x001e, &[]),
            (0x0201, &words(&[0, 0])),
            (0x0922, &blit),
            (0x0127, &words(&[0xffff])),
            (0x0922, &blit),
        ],
    );
    let emr = convert(&file, "test").unwrap();
    let mut colors = Vec::new();
    let mut mono = false;
    visit_emf(&emr, &mut |kind, _, p| {
        if kind == 76 {
            assert_eq!(dword(p, 80), Ok(48));
            colors.push([132, 136].map(|i| dword(p, i).unwrap()));
            assert_eq!(&p[140..], &[0xaa, 0, 0, 0]);
        }
        if kind == 93 {
            mono = true;
            assert_eq!(
                [0, 4, 8, 12, 16, 20].map(|i| dword(p, i).unwrap()),
                [2, 2, 32, 40, 72, 4]
            );
            assert_eq!(&p[64..], &[0xaa, 0, 0, 0]);
        }
        true
    })
    .unwrap();
    assert!(mono);
    assert_eq!(
        colors,
        [[0x112233, 0x445566], [0x778899, 0], [0x778899, 0x445566]]
    );
    let bad = example(
        1,
        &[
            (0x00f7, &pal),
            (0x0234, &words(&[0])),
            (0x0209, &words(&[2, 0x100])),
            (0x0922, &blit),
        ],
    );
    assert_eq!(convert(&bad, "test").err(), Some(INVALID_DATA));
}

#[test]
fn omitted_bitmap_records_require_a_source_independent_raster_operation() {
    for kind in [0x0922, 0x0940, 0x0b23, 0x0b41] {
        let mut params = words(&[0x21, 0xf0, 0, 0]);
        if kind >> 8 == 11 {
            params.extend_from_slice(&[0; 4]);
        }
        params.extend_from_slice(&words(&[0x77, 3, 8, 9, 4]));
        let file = example(0, &[(kind, &params)]);
        let emr = convert(&file, "test").unwrap();
        let mut dest = None;
        visit_emf(&emr, &mut |ty, _, p| {
            if ty == 76 {
                dest = Some([16, 20, 24, 28, 32].map(|i| dword(p, i).unwrap()));
            }
            true
        })
        .unwrap();
        assert_eq!(dest, Some([4, 9, 8, 3, 0x00f00021]));
        params[..4].copy_from_slice(&0x00cc_0020u32.to_le_bytes());
        assert_eq!(
            convert(&example(0, &[(kind, &params)]), "test").err(),
            Some(INVALID_DATA)
        );
    }
}

#[test]
fn pattern_blt_distinguishes_absent_dibs_and_validates_raster_operations() {
    let pat = words(&[0x21, 0xf0, 4, 8, 5, 3]);
    let no_dib = words(&[0x21, 0xf0, 0, 0, 0, 4, 8, 5, 3]);
    let m = Metafile::decode(
        example(0, &[(0x061d, &pat), (0x0940, &no_dib)]),
        Origin::Image,
    )
    .unwrap();
    let mut seen = 0;
    assert_eq!(
        m.visit(|kind, _, data| {
            if kind == 76 {
                seen += 1;
                assert_eq!(data.len(), 92);
                assert_eq!(
                    [0, 4, 8, 12, 16, 20, 24, 28, 32].map(|i| dword(data, i).unwrap()),
                    [3, 5, 10, 8, 3, 5, 8, 4, 0x00f0_0021]
                );
                assert_eq!(dword(data, 44), Ok(1f32.to_bits()));
                assert_eq!(&data[76..], &[0; 16]);
            }
            true
        }),
        STATUS_OK
    );
    assert_eq!(seen, 2);
    let copy = words(&[0x20, 0xcc, 4, 8, 5, 3]);
    assert_eq!(
        convert(&example(0, &[(0x061d, &copy)]), "test").err(),
        Some(INVALID_DATA)
    );
    let pal = words(&[0x20, 0xcc, 3, 2, 2, 0, 0, 4, 4, 0, 0]);
    assert_eq!(
        convert(&example(0, &[(0x0f43, &pal)]), "test").err(),
        Some(INVALID_DATA)
    );
}

#[test]
fn reject_invalid_dc_modes_before_enumeration() {
    for (wmf, emr, last) in [
        (0x0102, 18, 2),
        (0x0104, 20, 16),
        (0x0106, 19, 2),
        (0x0107, 21, 4),
    ] {
        for n in 1..=last {
            let bytes = example(0, &[(wmf, &words(&[n]))]);
            let file = convert(&bytes, "test").unwrap();
            let mut value = None;
            visit_emf(&file, &mut |kind, _, data| {
                if kind == emr {
                    value = Some(dword(data, 0).unwrap());
                }
                true
            })
            .unwrap();
            assert_eq!(value, Some(n as u32));
        }
        for invalid in [0, last + 1, 0xffff] {
            let bytes = example(0, &[(wmf, &words(&[invalid]))]);
            assert_eq!(decode(&bytes, "test").err(), Some(INVALID_DATA));
            assert_eq!(convert(&bytes, "test").err(), Some(INVALID_DATA));
        }
    }
}

#[test]
fn mapping_modes_update_device_bounds() {
    let display = || WmfBounds::new([1000; 2], [100; 2]);
    let file = [
        1u16, 9, 0x300, 19, 0, 0, 7, 0, 0, 7, 0, 0x041b, 52, 101, 2, 1, 3, 0, 0,
    ]
    .into_iter()
    .flat_map(u16::to_le_bytes)
    .collect::<Vec<_>>();
    let raw = wmf_parts(&file, &[], Some(display()), "test")
        .unwrap()
        .header;
    assert_eq!((raw.kind, raw.size, raw.dpi_x), (1, 38, 254.0));
    assert_eq!(
        raw.bounds,
        GpRect {
            x: 1,
            y: 2,
            width: 99,
            height: 49
        }
    );
    let mut state = display();
    state.record(0x020c, &[250, 0, 200, 0]).unwrap();
    state.record(0x0214, &[10, 0, 4, 0]).unwrap();
    state.record(0x0213, &[30, 0, 24, 0]).unwrap();
    assert_eq!(
        state.frame().unwrap().2,
        GpRect {
            x: 20,
            y: 40,
            width: 100,
            height: 80
        }
    );
    assert_eq!(state.record(0x0324, &[255, 255]), Err(INVALID_DATA));
    assert_eq!(
        state.record(0x0626, &[1, 0, 0, 0]),
        Err(STATUS_NOT_IMPLEMENTED)
    );
}

#[test]
fn frame_storage_and_metadata_reject_the_same_out_of_range_unit_coordinates() {
    // This reference DC has ten frame units per pixel.
    let mut state = WmfBounds::new([1000; 2], [100; 2]);
    let limit = i32::MAX / 10;
    state.bounds = Some([-limit, 0, limit, 10]);
    assert_eq!(
        state.device_frame().unwrap(),
        [-limit * 10, 0, limit * 10, 100]
    );
    assert!(state.frame().is_ok());
    for coord in [limit + 1, -limit - 1] {
        state.bounds = Some([coord, 0, coord, 10]);
        assert_eq!(state.device_frame(), Err(INVALID_DATA));
        assert_eq!(state.frame().err(), Some(INVALID_DATA));
    }
}

#[test]
fn coincident_arc_rays_need_the_full_ellipse_frame() {
    for function in [0x0817, 0x081a, 0x0830] {
        for x in [50, 80] {
            let p = words(&[10, x, 10, 50, 27, 50, (-7i16) as u16, (-10i16) as u16]);
            let bytes = example(0, &[(function, &p)]);
            let normalized = convert(&bytes, "test").unwrap();
            let (hdr, frame) = emf(&normalized).unwrap();
            assert_eq!(
                [8, 12, 16, 20].map(|i| dword(&hdr.raw, i).unwrap() as i32),
                [-10, -7, 49, 26]
            );
            assert_eq!(decode(&bytes, "test").unwrap().bounds, frame);
        }
    }
}

#[test]
fn mapped_wmf_state_and_polygon_groups_convert_to_native_emr_fields() {
    let mut state = WmfBounds::new([1000; 2], [100; 2]);
    state.record(0x0103, &7u16.to_le_bytes()).unwrap();
    state.record(0x020c, &[200, 0, 100, 0]).unwrap();
    assert_eq!(state.map.window_size, [100, 200]);
    assert_eq!(state.map.viewport_size, [500, -1000]);
    state.include([10, 20]).unwrap();
    assert_eq!(state.bounds, Some([50, -100, 50, -100]));
    assert_eq!(state.record(0x0127, &[1, 0]), Err(INVALID_DATA));
    assert_eq!(state.record(0x0410, &[0; 8]), Err(INVALID_DATA));
    assert_eq!(state.record(0x0538, &[2, 0, 2, 0]), Err(INVALID_DATA));

    #[rustfmt::skip]
    let mut records: Vec<u16> = vec![
        1,9,0x300,0,0,0,18,0,0,
        3,0,0x001e,                    // SaveDC
        5,0,0x020b,3,5,                // window origin
        5,0,0x020f,1,2,                // offset window
        5,0,0x0211,9,8,                // offset viewport
        7,0,0x0410,2,1,3,2,            // scale window
        7,0,0x0412,4,3,2,1,            // scale viewport
        7,0,0x0416,99,98,2,1,          // intersect clip
        7,0,0x0415,20,21,2,1,          // exclude clip
        5,0,0x0220,8,7,                // offset clip
        4,0,0x0127,1,                  // restore level one
        18,0,0x0538,2,3,3,             // PolyPolygon
            0,0,10,0,5,10,20,5,30,5,25,15,
        11,0,0x0817,0,50,50,100,100,100,0,0,
        11,0,0x081a,0,50,50,100,100,100,0,0,
        11,0,0x0830,0,50,50,100,100,100,0,0,
        3,0,0
    ];
    records[3] = records.len() as u16;
    let bytes: Vec<_> = records.into_iter().flat_map(u16::to_le_bytes).collect();
    assert_eq!(validated_wmf_len(&bytes), Some(bytes.len()));
    assert_eq!(validated_wmf_len(&bytes[1..]), None);
    let emf_data = convert(&bytes, "test").unwrap();
    let (header, bounds) = emf(&emf_data).unwrap();
    assert_eq!(dword(&header.raw, 16), Ok(99));
    assert_eq!(dword(&header.raw, 20), Ok(50));
    assert_eq!(bounds, decode(&bytes, "test").unwrap().bounds);
    let mut converted = Vec::new();
    visit_emf(&emf_data, &mut |kind, _, payload| {
        let fields: Vec<u32> = payload
            .chunks_exact(4)
            .map(|word| dword(word, 0).unwrap())
            .collect();
        converted.push((kind, fields));
        true
    })
    .unwrap();
    assert_eq!(converted[7], (10, vec![7, 4]));
    assert_eq!(converted[8], (12, vec![8, 9]));
    assert_eq!(converted[9], (32, vec![2, 3, 1, 2]));
    assert_eq!(converted[10], (31, vec![1, 2, 3, 4]));
    assert_eq!(converted[11], (30, vec![1, 2, 98, 99]));
    assert_eq!(converted[12], (29, vec![1, 2, 21, 20]));
    assert_eq!(converted[13], (26, vec![7, 8]));
    assert_eq!(converted[14], (34, vec![u32::MAX]));
    assert_eq!(converted[15].0, 91);
    assert_eq!(&converted[15].1[..8], &[0, 0, 30, 15, 2, 6, 3, 3]);
    for (i, kind) in [45, 47, 46].into_iter().enumerate() {
        assert_eq!(
            converted[16 + i],
            (kind, vec![0, 0, 99, 99, 100, 50, 50, 0])
        );
    }
}

#[test]
fn wmf_playback_converts_object_slots_and_inclusive_bounds() {
    let mut words: Vec<u16> = vec![
        1, 9, 0x300, 0, 0, 2, 8, 0, 0, // METAHEADER
        5, 0, 0x020c, 50, 100, // window size
        8, 0, 0x02fa, 5, 0, 0, 0, 0, // null pen
        4, 0, 0x012d, 0, 7, 0, 0x02fc, 0, 0x1234, 0x56, 0, 4, 0, 0x012d, 1, 7, 0, 0x041b, 50, 100,
        0, 0, 4, 0, 0x01f0, 0, 7, 0, 0x02fc, 1, 0, 0, 0, // reuse slot 0
        4, 0, 0x012d, 0, 3, 0, 0,
    ];
    words[3] = words.len() as u16;
    let bytes: Vec<_> = words.into_iter().flat_map(u16::to_le_bytes).collect();
    let m = Metafile::decode(bytes.clone(), Origin::Image).unwrap();
    assert_eq!(m.kind, 1);
    assert_eq!(m.raw_format, FORMAT_EMF);
    assert_eq!(
        Metafile::decode(bytes.clone(), Origin::WmfFile(None))
            .unwrap()
            .raw_format,
        FORMAT_WMF
    );
    let emf_bytes = convert(&bytes, "test").unwrap();
    let (header, bounds) = emf(&emf_bytes).unwrap();
    assert_eq!(header.kind, 3);
    assert_eq!(bounds, m.bounds);
    assert_eq!(word(&header.raw, 56), Ok(3));
    let mut kinds = Vec::new();
    let mut slots = Vec::new();
    assert_eq!(
        m.visit(|k, flags, p| {
            assert_eq!(flags, 0);
            kinds.push(k);
            if (37..=40).contains(&k) {
                slots.push(dword(p, 0).unwrap());
            }
            if k == 43 {
                assert_eq!([0, 4, 8, 12].map(|i| dword(p, i).unwrap()), [0, 0, 99, 49]);
            }
            if k == EMR_GDICOMMENT {
                assert_eq!(&p[28..28 + bytes.len()], &bytes);
            }
            true
        }),
        STATUS_OK
    );
    assert_eq!(
        kinds,
        [1, 70, 17, 11, 9, 9, 38, 37, 39, 37, 43, 40, 39, 37, 14]
    );
    assert_eq!(slots, [1, 1, 2, 2, 1, 1, 1]);
    let mut damaged = bytes;
    damaged[50] = 4; // Select an object before it has been created.
    assert_eq!(convert(&damaged, "test").err(), Some(INVALID_DATA));
}

#[test]
fn text_encoding_checks_lengths_alignment_dbcs_spacing_and_overflow() {
    let mut simple = words(&[3]);
    simple.extend_from_slice(b"abc!");
    simple.extend_from_slice(&words(&[15, (-8i16) as u16]));
    let parsed = TextRun::parse(0x0521, &simple).unwrap();
    assert_eq!(parsed.point, [-8, 15]);
    assert_eq!(parsed.bytes, b"abc");
    assert!(parsed.widths.is_empty());
    for end in 0..simple.len() {
        assert!(TextRun::parse(0x0521, &simple[..end]).is_err());
    }
    let mut ext = words(&[2, 3, 3, 6, 0, 1, 99, 100]);
    ext.extend_from_slice(&[0x82, 0xa0, b'X', 0]); // CP932 hiragana A, X
    ext.extend_from_slice(&words(&[4, 5, (-2i16) as u16]));
    let run = TextRun::parse(0x0a32, &ext).unwrap();
    assert_eq!(run.rect, [0, 1, 99, 100]);
    assert_eq!(run.advances(932, 2).unwrap(), [9, -2]);
    assert_eq!(run.advances(932, 3), Err(STATUS_NOT_IMPLEMENTED));
    assert!(TextRun::parse(0x0a32, &ext[..ext.len() - 2]).is_err());
    ext[6] = 0x80;
    assert_eq!(
        TextRun::parse(0x0a32, &ext).err(),
        Some(STATUS_NOT_IMPLEMENTED)
    );
    let bad = words(&[1, 2, 3, 4, 5, 6, 7, 8, 9]);
    assert!(font_record(&bad).is_err());

    let measured = MeasuredText {
        units: vec![65, 66],
        widths: vec![6, 7],
        width: 13,
        height: 18,
        descent: 4,
    };
    assert_eq!(measured.bounds([10, 20], 0), Ok([10, 20, 24, 39]));
    assert_eq!(measured.bounds([10, 20], 2 | 8), Ok([-4, 1, 10, 20]));
    assert_eq!(measured.bounds([10, 20], 6 | 24), Ok([3, 1, 17, 25]));
    assert_eq!(measured.bounds([i32::MAX, 20], 0), Err(INVALID_DATA));
    assert_eq!(measured.bounds([10, i32::MIN], 8), Err(INVALID_DATA));
    assert_eq!(measured.bounds([10, 20], 4), Err(INVALID_DATA));
}

#[test]
fn paired_text_advances_fold_dbcs_bytes_and_bound_each_baseline() {
    let mut record = words(&[20, 4, 4, ETO_PDY as u16]);
    record.extend_from_slice(&[0x82, 0xa0, b'X', b'Y']);
    let before = record.len();
    record.extend_from_slice(&words(&[3, 2, 4, 3, 6, (-8i16) as u16, 4, 10]));
    let run = TextRun::parse(0x0a32, &record).unwrap();
    let advances = run.advances(932, 3).unwrap();
    assert_eq!(advances, [7, 5, 6, -8, 4, 10]);
    for end in before..record.len() {
        assert_eq!(
            TextRun::parse(0x0a32, &record[..end]).err(),
            Some(INVALID_DATA)
        );
    }
    let text = MeasuredText {
        units: vec![0x3042, 88, 89],
        widths: advances,
        width: 17,
        height: 18,
        descent: 4,
    };
    assert_eq!(text.vertical(), (-5, 3, -7));
    assert_eq!(text.bounds([4, 20], 0), Ok([4, 15, 22, 42]));
    assert_eq!(text.bounds([4, 20], 24), Ok([4, -4, 22, 28]));
    record[9] = 0;
    let run = TextRun::parse(0x0a32, &record).unwrap();
    assert_eq!(run.advances(932, 4).unwrap(), [3, 2, 4, 3, 6, -8, 4, 10]);
}

#[test]
fn palette_changes_preserve_reserved_entries_and_collect_eof_colors() {
    let first = words(&[0x300, 3, 0x0001, 0x0100, 0x0002, 0, 0x0003, 0x0100]);
    let second = words(&[0x300, 2, 0x0002, 0, 0x0004, 0]);
    let changes = words(&[0, 3, 0x000a, 0x0100, 0x000b, 0x0100, 0x000c, 0x0100]);
    let replace = words(&[3, 1, 0xabcd, 0xef]);
    let bytes = example(
        2,
        &[
            (0x00f7, &first),
            (0x0234, &words(&[0])),
            (0x0035, &[]),
            (0x001e, &[]),
            (0x00f7, &second),
            (0x0234, &words(&[0, 1])),
            (0x0127, &words(&[0xffff])),
            (0x0436, &changes),
            (0x0139, &words(&[4])),
            (0x0037, &replace),
            (0x01f0, &words(&[1])),
            (0x01f0, &words(&[0])),
        ],
    );
    let emr = convert(&bytes, "test").unwrap();
    let (hdr, _) = emf(&emr).unwrap();
    assert_eq!(dword(&hdr.raw, 68), Ok(4));
    let mut operations = Vec::new();
    visit_emf(&emr, &mut |ty, _, data| {
        if matches!(ty, 48..=52 | 14 | 40) {
            let args: Vec<_> = data
                .chunks_exact(4)
                .map(|arg| dword(arg, 0).unwrap())
                .collect();
            operations.push((ty, args));
        }
        true
    })
    .unwrap();
    assert_eq!(
        operations,
        vec![
            (49, vec![1, 0x30300, 0x1000001, 2, 0x1000003]),
            (48, vec![1]),
            (52, vec![]),
            (49, vec![2, 0x20300, 2, 4]),
            (48, vec![2]),
            (50, vec![1, 0, 1, 0x100000a]),
            (50, vec![1, 2, 1, 0x100000c]),
            (51, vec![1, 4]),
            (50, vec![1, 3, 1, 0xefabcd]),
            (40, vec![2]),
            (40, vec![1]),
            (14, vec![4, 16, 1, 2, 3, 4, 36])
        ]
    );
    let mut state = display_bounds();
    state.max_objects = 1;
    state.record(0x00f7, &first).unwrap();
    assert_eq!(state.record(0x0037, &replace), Err(INVALID_DATA));
    assert_eq!(state.record(0x012d, &[0, 0]), Err(INVALID_DATA));
    state.record(0x0234, &[0, 0]).unwrap();
    assert_eq!(state.record(0x0037, &replace), Err(INVALID_DATA));
    assert_eq!(state.record(0x0139, &[0, 0]), Err(INVALID_DATA));
    state.record(0x001e, &[]).unwrap();
    state.record(0x01f0, &[0, 0]).unwrap();
    assert_eq!(state.palette_entries, 0);
    state.record(0x00f7, &second).unwrap();
    state.record(0x0127, &[0xff, 0xff]).unwrap();
    assert_eq!(state.record(0x0139, &[3, 0]), Err(INVALID_DATA));
    assert_eq!(
        WmfPalette::entries(&first[..first.len() - 2]),
        Err(INVALID_DATA)
    );
}

#[test]
fn indexed_dib_patterns_keep_word_tables_and_aligned_pixel_offsets() {
    let mut info = words(&[40, 0, 2, 0, 1, 0, 1, 8, 0, 0, 4, 0, 0, 0, 0, 0, 3, 0, 0, 0]);
    let mut direct = info.clone();
    direct.extend_from_slice(&[1, 2, 0, 0]);
    let direct = Dib::parse(&direct, None, 2).unwrap();
    assert_eq!(direct.info.len(), 40);
    assert_eq!(direct.bits, [1, 2, 0, 0]);
    info.extend_from_slice(&words(&[2, 0, 1])); // Three WORDs, no WMF padding.
    info.extend_from_slice(&[0, 1, 0, 0]);
    let dib = Dib::parse(&info, None, 1).unwrap();
    assert_eq!(dib.info.len(), 48);
    assert_eq!(&dib.info[40..], &words(&[2, 0, 1, 0]));
    assert_eq!(dib.bits, [0, 1, 0, 0]);
    let mut pattern = words(&[5, 1]);
    pattern.extend_from_slice(&info);
    let mut stretch = words(&[0x20, 0xcc, 1, 1, 2, 0, 0, 4, 4, 0, 0]);
    stretch.extend_from_slice(&info);
    let data = example(
        1,
        &[(0x0142, &pattern), (0x012d, &[0, 0]), (0x0f43, &stretch)],
    );
    let m = Metafile::decode(data, Origin::Image).unwrap();
    let mut seen = 0;
    assert_eq!(
        m.visit(|ty, _, data| {
            let start = match ty {
                94 => {
                    assert_eq!(
                        [0, 4, 8, 12, 16, 20].map(|i| dword(data, i).unwrap()),
                        [1, 1, 32, 48, 80, 4]
                    );
                    24
                }
                81 => {
                    assert_eq!(
                        [40, 44, 48, 52, 56].map(|i| dword(data, i).unwrap()),
                        [80, 48, 128, 4, 1]
                    );
                    72
                }
                _ => return true,
            };
            assert_eq!(&data[start..start + 48], dib.info);
            assert_eq!(&data[start + 48..], dib.bits);
            seen += 1;
            true
        }),
        STATUS_OK
    );
    assert_eq!(seen, 2);
}

#[test]
fn region_bands_emit_exclusive_rects_inclusive_bounds_and_clip_reset() {
    let region = words(&[
        0, 6, 0x2f6, 0, 52, 2, 4, 0, 0, 14, 19, 4, 0, 5, 0, 4, 10, 14, 4, 2, 5, 19, 1, 7, 2,
    ]);
    let brush = words(&[0, 0x1234, 0x56, 0]);
    let file = example(
        2,
        &[
            (0x02fc, &brush),
            (0x06ff, &region),
            (0x012c, &[1, 0]),
            (0x0228, &words(&[0, 1])),
            (0x0429, &words(&[2, 3, 0, 1])),
            (0x012a, &[1, 0]),
            (0x012b, &[1, 0]),
            (0x012c, &[0, 0]),
            (0x01f0, &[1, 0]),
            (0x02fc, &brush),
            (0x012d, &[1, 0]),
        ],
    );
    let emr = convert(&file, "test").unwrap();
    let (hdr, bounds) = emf(&emr).unwrap();
    assert_eq!(bounds, decode(&file, "test").unwrap().bounds);
    assert_eq!(
        [8, 12, 16, 20].map(|i| dword(&hdr.raw, i).unwrap()),
        [0, 0, 13, 18]
    );
    let mut kinds = Vec::new();
    let mut ids = Vec::new();
    visit_emf(&emr, &mut |ty, _, data| {
        if matches!(ty, 37 | 39 | 40) {
            ids.push((ty, dword(data, 0).unwrap()));
        }
        if !(71..=75).contains(&ty) {
            return true;
        }
        kinds.push(ty);
        let args: Vec<_> = data
            .chunks_exact(4)
            .map(|arg| dword(arg, 0).unwrap())
            .collect();
        let fixed = match ty {
            71 => &[0, 0, 13, 18, 80, 1][..],
            72 => &[0, 0, 13, 18, 80, 1, 3, 2],
            73 | 74 => &[0, 0, 13, 18, 80],
            _ if args[0] == 0 => {
                assert_eq!(args, [0, 5]);
                return true;
            }
            _ => &[80, 5],
        };
        assert_eq!(&args[..fixed.len()], fixed);
        assert_eq!(
            &args[fixed.len()..],
            &[32, 1, 3, 48, 0, 0, 14, 19, 0, 0, 4, 5, 10, 0, 14, 5, 1, 5, 7, 19]
        );
        true
    })
    .unwrap();
    assert_eq!(kinds, [75, 71, 72, 73, 74, 75]);
    assert_eq!(ids, [(39, 1), (39, 2), (37, 2)]);
    for end in 0..region.len() {
        assert!(WmfRegion::parse(&region[..end], true).is_err());
    }
    for (offset, invalid) in [(2, 5), (8, 0), (10, 3), (12, 2), (22, 3), (36, 2), (40, 1)] {
        let mut damaged = region.clone();
        damaged[offset] = invalid;
        assert_eq!(WmfRegion::parse(&damaged, false).err(), Some(INVALID_DATA));
    }
    let wrong = example(1, &[(0x02fc, &brush), (0x012b, &[0, 0])]);
    assert_eq!(convert(&wrong, "test").err(), Some(INVALID_DATA));
}

#[test]
fn embedded_emf_requires_consistent_wmfc_chain_and_checksum() {
    fn seal(bytes: &mut [u8]) {
        bytes[40..42].fill(0); // first packed chunk's checksum
        let sum = bytes
            .chunks_exact(2)
            .fold(0u16, |a, b| a.wrapping_add(word(b, 0).unwrap()));
        bytes[40..42].copy_from_slice(&sum.wrapping_neg().to_le_bytes());
    }
    let original = example(0, &[(0x041b, &words(&[55, 88, 3, 7]))]);
    let emf = convert(&original, "test").unwrap();
    let (header, bounds) = super::super::emf(&emf).unwrap();
    let chunk = |part: &[u8], left: usize| {
        let mut p = words(&[15, (34 + part.len()) as u16]);
        p.extend_from_slice(b"WMFC");
        p.extend_from_slice(&words(&[1, 0, 0, 1, 0]));
        for v in [0, 2, part.len() as u32, left as u32, emf.len() as u32] {
            p.extend_from_slice(&v.to_le_bytes());
        }
        p.extend_from_slice(part);
        p
    };
    let first = chunk(&emf[..66], emf.len() - 66);
    let second = chunk(&emf[66..], 0);
    let fallback = words(&[6, 7, 1, 2]);
    let mut file = example(
        0,
        &[(0x0626, &first), (0x0626, &second), (0x041b, &fallback)],
    );
    seal(&mut file);
    let image = Metafile::decode(file.clone(), Origin::Image).unwrap();
    assert_eq!(image.kind, 1);
    assert_eq!(image.header.bounds, header.bounds);
    assert_eq!(image.bounds, bounds);
    assert_eq!(image.header.size as usize, file.len());
    let mut prefix = [0u8; 22];
    prefix[14..16].copy_from_slice(&720u16.to_le_bytes());
    let placed = Metafile::decode(file.clone(), Origin::WmfFile(Some(prefix))).unwrap();
    assert_eq!(
        (placed.kind, placed.xres, placed.raw_format),
        (2, 720., FORMAT_WMF)
    );
    for m in [&image, &placed] {
        let Records::Enhanced(bytes) = &m.bytes else {
            panic!("WMFC restored stream was discarded");
        };
        assert_eq!(bytes, &emf);
        let copy = m.bytes.clone();
        assert!(Arc::ptr_eq(bytes, &copy.enhanced("test").unwrap()));
        assert!(Arc::ptr_eq(bytes, &m.enhanced().unwrap()));
    }
    for offset in [32, 36, 40, 42, 46, 50, 54, 58, 62] {
        let mut corrupt = file.clone();
        corrupt[offset] ^= 1;
        if offset != 40 {
            seal(&mut corrupt);
        }
        assert!(embedded(&corrupt).unwrap().is_none());
        let restored = Metafile::decode(corrupt, Origin::Image)
            .unwrap()
            .enhanced()
            .unwrap();
        assert_ne!(restored, emf);
        let (hdr, _) = super::super::emf(&restored).unwrap();
        assert_eq!(
            [8, 12, 16, 20].map(|i| dword(&hdr.raw, i).unwrap()),
            [2, 1, 6, 5]
        );
    }
    assert_eq!(comment(&words(&[15, 2])), Err(INVALID_DATA));
    assert_eq!(comment(&words(&[1, 0])), Err(STATUS_NOT_IMPLEMENTED));
    assert_eq!(
        comment(&words(&[15, 4, 0x4d45, 0x2b46])),
        Err(STATUS_NOT_IMPLEMENTED)
    );
    assert_eq!(
        comment(&words(&[15, 3, 0x0201, 0xab03])).unwrap(),
        [1, 2, 3]
    );
}

#[test]
fn layout_reflects_bounds_and_restores_saved_mapping_and_font_flags() {
    let mut state = WmfBounds::new([100, 50], [10, 5]);
    let records: [(u16, &[u8]); 7] = [
        (0x0103, &words(&[1])),
        (0x001e, &[]),
        (0x0149, &words(&[9, 0xfedc])),
        (0x0231, &words(&[1, 0])),
        (0x041b, &words(&[9, 24, 2, 17])),
        (0x0127, &words(&[0xffff])),
        (0x041f, &words(&[0, 0, 17, 4])),
    ];
    for &(kind, p) in &records[..5] {
        state.record(kind, p).unwrap();
    }
    assert_eq!(state.bounds, Some([76, 2, 82, 8]));
    assert_eq!(
        (state.map.layout, state.map.mode, state.map.mapper_flags),
        (9, 8, 1)
    );
    assert_eq!(
        state.record(0x0521, &words(&[1, 65, 1, 1])),
        Err(STATUS_NOT_IMPLEMENTED)
    );
    for &(kind, p) in &records[5..] {
        state.record(kind, p).unwrap();
    }
    assert_eq!(
        (state.map.layout, state.map.mode, state.map.mapper_flags),
        (0, 1, 0)
    );
    assert_eq!(state.bounds, Some([4, 2, 82, 17]));
    assert_eq!(
        state.record(0x0149, &words(&[2, 0])),
        Err(STATUS_NOT_IMPLEMENTED)
    );
    assert_eq!(state.record(0x0149, &words(&[0])), Err(INVALID_DATA));
    assert_eq!(state.record(0x0231, &words(&[0])), Err(INVALID_DATA));
    let emr = convert(&example(0, &records), "test").unwrap();
    let mut flags = Vec::new();
    visit_emf(&emr, &mut |ty, _, p| {
        if ty == 16 || ty == 115 {
            flags.push((ty, dword(p, 0).unwrap()));
        }
        true
    })
    .unwrap();
    assert_eq!(flags, [(115, 9), (16, 1)]);
}

#[test]
fn flood_modes_preserve_coordinates_without_expanding_bounds() {
    let file = example(
        0,
        &[
            (0x041b, &words(&[7, 8, 1, 2])),
            (0x0419, &words(&[0x2211, 0x33, 4, 5])),
            (0x0548, &words(&[1, 0x4433, 0x55, 300, 0xffff])),
        ],
    );
    let emr = convert(&file, "test").unwrap();
    let (hdr, _) = emf(&emr).unwrap();
    assert_eq!(
        [8, 12, 16, 20].map(|i| dword(&hdr.raw, i).unwrap()),
        [2, 1, 7, 6]
    );
    let mut data = Vec::new();
    visit_emf(&emr, &mut |ty, _, p| {
        if ty == 53 {
            data.push([0, 4, 8, 12].map(|i| dword(p, i).unwrap()));
        }
        true
    })
    .unwrap();
    assert_eq!(data, [[5, 4, 0x332211, 0], [u32::MAX, 300, 0x554433, 1]]);
    let bad = example(0, &[(0x0548, &words(&[2, 0, 0, 1, 1]))]);
    assert_eq!(convert(&bad, "test").err(), Some(INVALID_DATA));
}

#[test]
fn native_text_metrics_font_selection_save_restore_and_explicit_advances() {
    let mut font = words(&[(-18i16) as u16, 0, 0, 0, 400, 0, 0, 0, 0]);
    font.extend_from_slice(b"Arial\0");
    let mut simple = words(&[3]);
    simple.extend_from_slice(&[b'A', b' ', 0x80, 0]); // ANSI_CHARSET, U+20AC
    simple.extend_from_slice(&words(&[8, 5]));
    let mut ext = words(&[12, 23, 3, 6, 1, 2, 99, 100]);
    ext.extend_from_slice(b"abc\0");
    ext.extend_from_slice(&words(&[5, 7, 11]));
    let image = example(
        1,
        &[
            (0x02fb, &font),
            (0x012d, &words(&[0])),
            (0x0521, &simple),
            (0x001e, &[]),
            (0x0108, &words(&[3])),
            (0x0231, &words(&[1, 0])),
            (0x020a, &words(&[1, 5])),
            (0x0521, &simple),
            (0x0127, &words(&[0xffff])),
            (0x0521, &simple),
            (0x012e, &words(&[6 | 24])),
            (0x0a32, &ext),
        ],
    );
    let m = Metafile::decode(image, Origin::Image).unwrap();
    let mut output = Vec::new();
    let mut has_font = false;
    assert_eq!(
        m.visit(|kind, _, data| {
            if kind == 82 {
                assert_eq!(data.len(), 324);
                assert_eq!(dword(data, 0), Ok(1));
                assert_eq!(dword(data, 4), Ok((-18i32) as u32));
                assert_eq!(dword(data, 20), Ok(400));
                assert_eq!(&data[32..44], &words(&[65, 114, 105, 97, 108, 0]));
                assert_eq!(&data[312..322], &[1; 10]);
                has_font = true;
            }
            if kind == 84 {
                output.push(data.to_vec());
            }
            true
        }),
        STATUS_OK
    );
    assert!(has_font);
    assert_eq!(output.len(), 4);
    assert_eq!(output[0], output[2]);
    for data in &output {
        assert_eq!(data.len(), 88);
        assert_eq!(
            [16, 36, 40, 64].map(|i| dword(data, i).unwrap()),
            [1, 3, 76, 84]
        );
    }
    let widths = |data: &[u8]| [76, 80, 84].map(|i| dword(data, i).unwrap());
    let [a, b, c] = widths(&output[0]);
    assert_eq!(widths(&output[1]), [a + 3, b + 3 + 5, c + 3]);
    assert_eq!(&output[0][68..76], &words(&[65, 32, 0x20ac, 0]));
    assert_eq!(widths(&output[3]), [5, 7, 11]);
    assert_eq!([0, 8].map(|i| dword(&output[3], i).unwrap()), [11, 35]);
    assert_eq!(
        [28, 32, 44, 48, 52, 56, 60].map(|i| dword(&output[3], i).unwrap()),
        [23, 12, 6, 1, 2, 99, 100]
    );
    let mut state = display_bounds();
    state.max_objects = 1;
    state.record(0x02fb, &font).unwrap();
    state.record(0x012d, &[0, 0]).unwrap();
    state.record(0x012e, &[1, 0]).unwrap();
    state.record(0x0214, &[10, 0, 20, 0]).unwrap();
    state.record(0x0a32, &ext).unwrap();
    assert_eq!(state.map.current, [43, 10]);
}

#[test]
fn bitmap16_indexed_tables_match_stock_and_halftone_device_colors() {
    for depth in [4, 8] {
        let data = words(&[0, 2, 1, 2, depth << 8 | 1, 0x1234]);
        let bitmap = Bitmap16::parse(&data, false).unwrap();
        let (info, bits) = bitmap.dib(None).unwrap();
        assert_eq!(info.len(), 40 + 4 * (1 << depth));
        assert_eq!(&*bits, &[0x34, 0x12, 0, 0]);
        let color = |i: usize| dword(&info, 40 + 4 * i).unwrap();
        assert_eq!(color(0), 0);
        assert_eq!(color(1), 0x800000);
        if depth == 4 {
            assert_eq!(
                [7, 8, 9, 15].map(color),
                [0x808080, 0xc0c0c0, 0xff0000, 0xffffff]
            );
        } else {
            assert_eq!(color(128), 0x000080);
            assert_eq!(color(255), 0xffffff);
        }
    }
    let state = display_bounds();
    assert_eq!(state.ddb_color(0x0100000d), Ok(0xff));
    assert_eq!(state.ddb_color(0x01000020), Err(INVALID_DATA));
}

#[test]
fn native_rel_abs_is_saved_and_does_not_remap_absolute_line_endpoints() {
    let mut state = display_bounds();
    let line = words(&[3, 7]);
    let text = words(&[1, 65, 10, 20]);
    let dc_mode = |state: &WmfBounds| {
        let hdc = state.measure.as_ref().unwrap().hdc;
        unsafe { gdi32::GetRelAbs(hdc, 0) }
    };
    state.record(0x001e, &[]).unwrap();
    state.record(0x0105, &words(&[2])).unwrap();
    state.record(0x0521, &text).unwrap();
    assert_eq!(dc_mode(&state), 2);
    state.record(0x0214, &words(&[20, 40])).unwrap();
    state.record(0x0213, &line).unwrap();
    assert_eq!(state.map.current, [7, 3]);
    state.record(0x0127, &words(&[0xffff])).unwrap();
    state.record(0x0521, &text).unwrap();
    assert_eq!(dc_mode(&state), 1);
    assert_eq!(state.record(0x0105, &words(&[0])), Err(INVALID_DATA));
    assert_eq!(state.record(0x0105, &words(&[3])), Err(INVALID_DATA));
    assert_eq!(state.map.rel_abs, 1);
}

#[test]
fn native_paired_advances_preserve_emr_displacements_and_updatecp_direction() {
    let mut text = words(&[30, 11, 3, ETO_PDY as u16]);
    text.extend_from_slice(b"ABC\0");
    text.extend_from_slice(&words(&[8, 5, 6, (-8i16) as u16, 4, 10]));
    let file = example(0, &[(0x0a32, &text)]);
    let bytes = convert(&file, "test").unwrap();
    let mut seen = false;
    visit_emf(&bytes, &mut |kind, _, data| {
        if kind == 84 {
            seen = true;
            assert_eq!(data.len(), 100);
            assert_eq!(
                [0, 4, 8, 28, 32, 36, 44, 64].map(|i| dword(data, i).unwrap()),
                [11, 25, 30, 11, 30, 3, ETO_PDY, 84]
            );
            assert_eq!(
                [76, 80, 84, 88, 92, 96].map(|i| dword(data, i).unwrap() as i32),
                [8, 5, 6, -8, 4, 10]
            );
        }
        true
    })
    .unwrap();
    assert!(seen);
    let mut state = display_bounds();
    for (align, expected) in [(1, [38, 3]), (3, [2, 17]), (7, [20, 10])] {
        state.record(0x012e, &words(&[align])).unwrap();
        state.record(0x0214, &words(&[10, 20])).unwrap();
        state.record(0x0a32, &text).unwrap();
        assert_eq!(state.map.current, expected);
    }
}
