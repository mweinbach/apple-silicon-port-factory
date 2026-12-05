//! One D3D volume mip spans every W plane. Exercise two fixed elements
//! of an HLSL UAV array, including a nonzero mip and a whole allocation.
use super::*;
use descriptor::resource_heap as tracked;
use dxil_metal::native::NativeBindings;

const SHADER: &[u8] = include_bytes!("../../fixtures/packed_volume.cs.dxil");
const FLAGS: u32 = resource_flags::ALLOW_UNORDERED_ACCESS | resource_flags::ALLOW_RENDER_TARGET;
const ROW: usize = 64;
const WORDS: usize = 42 * ROW;
const REPORT: usize = 24 * 12 + 1;

fn volume(format: u32, chain: bool, flags: u32) -> Resource {
    let (w, h, d, levels) = if chain { (8, 4, 7, 3) } else { (4, 2, 3, 1) };
    Resource::new_committed_default(
        &ResourceDesc {
            Dimension: dim::TEXTURE3D,
            Width: w,
            Height: h,
            DepthOrArraySize: d,
            MipLevels: levels,
            SampleCount: 1,
            Format: format,
            Flags: flags,
            ..Default::default()
        },
        &HeapProperties {
            Type: heap_type::DEFAULT,
            ..Default::default()
        },
        "packed volume",
    )
    .unwrap()
}

pub(super) fn run(q: &Queue, native: bool, format: u32) {
    let rs = signature(
        vec![
            Param::DescriptorTable(vec![
                range(Class::Srv, 0, 0, 1, 0),
                range(Class::Uav, 0, 0, 3, 1),
            ]),
            root(RootDescriptorKind::Uav, 3),
        ],
        vec![],
    );
    let p = Arc::new(ComputePipeline::new(rs.clone(), SHADER, "packed volume").unwrap());
    if native {
        assert_eq!(p.shader.producer, ShaderProducer::NativeDxil);
        let Some(NativeBindings::Dxil(rows)) = &p.shader.native_bindings else {
            panic!()
        };
        for (reg, load, store) in [(0, false, true), (1, true, true), (2, true, false)] {
            let a = rows
                .iter()
                .find(|a| a.class == Class::Uav && a.register == reg)
                .unwrap();
            // Constant selections of the declared array become individual slots.
            assert_eq!((a.count, a.texel_load, a.write), (Some(1), load, store));
            assert!(a.needs_texture_read_write(rows));
        }
    } else {
        assert_eq!(p.shader.producer, ShaderProducer::Msc);
    }
    for subview in [false, true] {
        let chain = volume(format, true, FLAGS);
        let whole = volume(format, false, FLAGS);
        let (dst, mip, rw, rw_mip) = if subview {
            (&chain, 1, &whole, 0)
        } else {
            (&whole, 0, &chain, 1)
        };
        let copies = [
            (&chain, 0, 0, 8, 4, 7),
            (&chain, 1, 28, 4, 2, 3),
            (&chain, 2, 34, 2, 1, 1),
            (&whole, 0, 36, 4, 2, 3),
        ]
        .map(|(r, level, row, w, h, depth)| {
            (
                r,
                level,
                PlacedFootprint {
                    offset: row * 256,
                    format,
                    depth,
                    ..footprint(w, h)
                },
            )
        });
        let (input, expected, report) = oracle(format, subview);
        let up = buffer(&input);
        let down = buffer(&[GUARD; WORDS]);
        let result = buffer(&[GUARD; REPORT]);
        let heap = tracked::new(4, true, "packed volume slots").unwrap();
        let saved = tracked::new(1, false, "full volume mip").unwrap();
        let slot = |i: usize| heap.cpu_base + i * size_of::<Entry>();
        let guide = desc(&[format, 8, 0x1688, 0, 2, 1]);
        unsafe {
            tracked::write_srv(slot(0), Some(&chain), Some(&guide)).unwrap();
            tracked::write_uav(
                saved.cpu_base,
                Some(dst),
                None,
                Some(&desc(&[format, 8, mip, 0, u32::MAX])),
            )
            .unwrap();
            tracked::copy(slot(1), saved.cpu_base, 1);
            tracked::write_uav(
                slot(2),
                Some(rw),
                None,
                Some(&desc(&[format, 8, rw_mip, 0, 3])),
            )
            .unwrap();
            tracked::write_uav(slot(3), Some(&chain), None, None).unwrap();
        }
        let alloc = CommandAllocator::new(ListType::Direct).unwrap();
        let mut list = CommandList::new(ListType::Direct).unwrap();
        list.begin(&alloc).unwrap();
        for (r, level, fp) in copies {
            list.copy_texture_region(
                CopyLoc::Subresource(r, level),
                [0; 3],
                CopyLoc::Footprint(&up, fp),
                None,
            )
            .unwrap();
        }
        list.barrier();
        list.set_compute_pipeline(p.clone());
        list.set_descriptor_heaps(heap.gpu_base, 0);
        list.compute_root.set_root_signature(rs.clone()).unwrap();
        list.compute_root.set_table(0, heap.gpu_base).unwrap();
        list.compute_root.set_descriptor(1, result.gpu_va).unwrap();
        list.dispatch(1, 1, 3).unwrap();
        list.barrier();
        for (r, level, fp) in copies {
            list.copy_texture_region(
                CopyLoc::Footprint(&down, fp),
                [0; 3],
                CopyLoc::Subresource(r, level),
                None,
            )
            .unwrap();
        }
        list.close().unwrap();
        if native && !verified() {
            rejected(q, &list, "read_write device");
            continue;
        }
        if native {
            // These W ranges all encode the same Metal ID. None describes
            // the retained full-depth mip (depth three, including at mip one).
            for (first, count) in [(1, u32::MAX), (0, 0), (0, 2), (0, 7), (u32::MAX, 2)] {
                let bad = desc(&[format, 8, mip, first, count]);
                unsafe { tracked::write_uav(slot(1), Some(dst), None, Some(&bad)).unwrap() };
                rejected(q, &list, "partial 3D UAV W range");
            }
            for bad in [
                desc(&[format, 8, dst.desc.mip_levels(), 0, 1]),
                desc(&[format, 8, u32::MAX, 0, 1]),
                desc(&[format, 4, mip, 0]),
            ] {
                assert!(
                    unsafe { tracked::write_uav(slot(1), Some(dst), None, Some(&bad)) }.is_err()
                );
                rejected(q, &list, "descriptor creation failed");
            }
            let readonly = volume(format, false, 0);
            unsafe { tracked::write_uav(slot(1), Some(&readonly), None, None).unwrap() };
            rejected(q, &list, "not a writable single-mip UAV");
            let stale = volume(format, false, FLAGS);
            unsafe { tracked::write_uav(slot(1), Some(&stale), None, None).unwrap() };
            stale.retire_native_access();
            rejected(q, &list, "released before submission");
            if subview {
                placed_overlap(q, &list, chain.desc, slot(1), slot(3));
                unsafe { tracked::write_uav(slot(3), Some(&chain), None, None).unwrap() };
            }
            unsafe { tracked::copy(slot(1), slot(2), 1) };
            rejected(q, &list, "incompatible overlapping texture mip");
            unsafe {
                tracked::copy(slot(1), saved.cpu_base, 1);
                let overlap = desc(&[format, 8, 0x1688, 0, 0, mip + 1]);
                tracked::write_srv(slot(0), Some(dst), Some(&overlap)).unwrap();
            }
            rejected(q, &list, "incompatible overlapping texture mip");
            unsafe { tracked::write_srv(slot(0), Some(&chain), Some(&guide)).unwrap() };
            q.wait_idle();
            assert_eq!(read::<REPORT>(&result), [GUARD; REPORT]);
            assert_eq!(read::<WORDS>(&down), [GUARD; WORDS]);
        }
        q.try_submit(&[&list.cb]).unwrap();
        q.wait_idle();
        assert_eq!(read::<REPORT>(&result), report);
        let got = read::<WORDS>(&down);
        for (_, level, fp) in copies {
            let n = fp.width as usize * if format == 16 { 2 } else { 1 };
            for y in 0..(fp.height * fp.depth) as usize {
                let i = fp.offset as usize / 4 + y * ROW;
                assert_eq!(
                    &got[i..i + n],
                    &expected[i..i + n],
                    "format {format}, mip {level}, row {y}"
                );
            }
        }
        eprintln!("volume passed, format {format}, destination mip {mip}");
    }
}

fn oracle(format: u32, subview: bool) -> ([u32; WORDS], [u32; WORDS], [u32; REPORT]) {
    let (dst, rw) = if subview { (28, 36) } else { (36, 28) };
    let mut input = [0x12345678; WORDS];
    let mut report = [GUARD; REPORT];
    input[34 * ROW] = match format {
        26 => 0x3c0,
        16 => 1f32.to_bits(),
        34 => rg16(0x3c00, 0),
        _ => unreachable!(),
    };
    let mut expected = input;
    for i in 0..24 {
        let (x, y, z) = (i % 4, i / 4 % 2, i / 8);
        let words = if format == 16 { 2 } else { 1 };
        let src = (4 * z + y) * ROW + x * words;
        let a = (dst + 2 * (z + 1) + y) * ROW + x * words;
        let b = (rw + 2 * z + y) * ROW + x * words;
        let r = 1. + i as f32 / 64.;
        let blue = if format == 26 {
            input[src] = pack(0x3c0 + i as u32, 0x400, 0);
            input[b] = pack(0x400, 0, 0);
            if z < 2 {
                // Blue loses the low fraction bit when narrowed to ten bits.
                expected[a] = pack(0x420, 0x400, 0x1e0 + i as u32 / 2);
            }
            expected[b] = pack(0x440, 0x3c0 + i as u32, 0x200);
            2.
        } else if format == 34 {
            let half_r = 0x3c00 + 16 * i as u16; // 1 + i/64
            input[src] = rg16(half_r, 0xc000);
            input[b] = rg16(0x4000, 0);
            if z < 2 {
                expected[a] = rg16(0x4200, 0xc000); // (3, -2)
            }
            expected[b] = rg16(0xc400, half_r); // (-4, r)
            0.
        } else {
            input[src..src + 2].copy_from_slice(&[r, -2.].map(f32::to_bits));
            input[b] = 2f32.to_bits();
            if z < 2 {
                expected[a..a + 2].copy_from_slice(&[3., -2.].map(f32::to_bits));
            }
            expected[b..b + 2].copy_from_slice(&[-4., r].map(f32::to_bits));
            0.
        };
        expected[src..src + words].copy_from_slice(&input[src..src + words]);
        let lane = &mut report[12 * i..12 * (i + 1)];
        lane[..4].copy_from_slice(&[4, 2, 3, 1f32.to_bits()]);
        let red = if format == 26 { 4. } else { -4. };
        lane[4..8].copy_from_slice(&[red, r, blue, 1.].map(f32::to_bits));
        lane[8..].copy_from_slice(&[0, 0, 0, 1f32.to_bits()]);
    }
    (input, expected, report)
}
