//! Exercise fixed slots of an HLSL UAV array on a nonzero mip and a whole
//! allocation. Both shapes use the same row offsets, sized for the volume.
use super::*;
use descriptor::resource_heap as tracked;
use dxil_metal::native::NativeBindings;
use objc2_metal::{MTLTexture, MTLTextureUsage as Usage};

const SHADER: &[u8] = include_bytes!("../../fixtures/packed_volume.cs.dxil");
const FLAGS: u32 = resource_flags::ALLOW_UNORDERED_ACCESS | resource_flags::ALLOW_RENDER_TARGET;
pub(super) const ROW: usize = 64;
pub(super) const WORDS: usize = 42 * ROW;
pub(super) const REPORT: usize = 24 * 12 + 1;
pub(super) type Expected = ([u32; WORDS], [u32; WORDS], [u32; REPORT]);

// Row ranges for the largest case are 0..28, 28..34, 34..35 and 36..42.
// Keep every footprint aligned to 512 bytes.
const MIP_ONE: usize = 28;
pub(super) const GUIDE: usize = 34;
const WHOLE: usize = 36;

pub(super) fn output_rows(subview: bool) -> (usize, usize) {
    if subview {
        (MIP_ONE, WHOLE)
    } else {
        (WHOLE, MIP_ONE)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Shape {
    Plane,
    Volume,
}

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

// The same typed interpretation must work as a read-only guide, yet fail
// the stronger read_write proof when bound as a UAV. Use the normal creation
// paths so a missing PixelFormatView usage fails before submission.
fn typeless_guide(d: ResourceDesc, placed: bool) -> Option<Resource> {
    use d3d12_metal::{
        metal::{heap::Heap, resource::allocation_info},
        types::HeapDesc,
    };
    let parent = match d.Format {
        16 | 17 => 15,
        34..=36 => 33,
        49 | 50 => 48,
        _ => return None,
    };
    let d = ResourceDesc {
        Width: 2,
        Height: 1,
        DepthOrArraySize: 1,
        Format: parent,
        ..d
    };
    let properties = HeapProperties {
        Type: heap_type::DEFAULT,
        ..Default::default()
    };
    let r = if placed {
        let (size, alignment) = allocation_info(&d).unwrap();
        let heap = Arc::new(
            Heap::new(
                &HeapDesc {
                    SizeInBytes: alignment + size,
                    Properties: properties,
                    ..Default::default()
                },
                "placed guide",
            )
            .unwrap(),
        );
        Resource::new_placed_default(&heap, alignment, &d, "typeless guide").unwrap()
    } else {
        Resource::new_committed_default(&d, &properties, "typeless guide").unwrap()
    };
    assert!(r
        .texture()
        .unwrap()
        .usage()
        .contains(Usage::PixelFormatView));
    Some(r)
}

pub(super) fn float_volume(q: &Queue, native: bool, format: u32) {
    run(q, native, Shape::Volume, format, SHADER, 9, |subview| {
        oracle(format, subview)
    });
}

pub(super) fn run(
    q: &Queue,
    native: bool,
    shape: Shape,
    format: u32,
    shader: &[u8],
    component: u32,
    oracle: impl Fn(bool) -> Expected,
) {
    let (dimension, parent_depth, depth) = match shape {
        Shape::Plane => (4, 1, 1),
        Shape::Volume => (8, 7, 3),
    };
    let whole_image = |format, flags| match shape {
        Shape::Plane => texture(format, 1, 1, flags),
        Shape::Volume => volume(format, false, flags),
    };
    let view = |mip, count| match shape {
        Shape::Plane => desc(&[format, 4, mip, 0]),
        Shape::Volume => desc(&[format, 8, mip, 0, count]),
    };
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
    let p = Arc::new(ComputePipeline::new(rs.clone(), shader, "typed mip views").unwrap());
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
            assert_eq!(a.kind.texture_component(), Some(component));
            assert!(a.needs_texture_read_write(rows));
        }
    } else {
        assert_eq!(p.shader.producer, ShaderProducer::Msc);
    }
    for subview in [false, true] {
        let chain = match shape {
            Shape::Plane => chain(format),
            Shape::Volume => volume(format, true, FLAGS),
        };
        let whole = whole_image(format, FLAGS);
        let (dst, mip, rw, rw_mip) = if subview {
            (&chain, 1, &whole, 0)
        } else {
            (&whole, 0, &chain, 1)
        };
        let copies = [
            (&chain, 0, 0, 8, 4, parent_depth),
            (&chain, 1, MIP_ONE, 4, 2, depth),
            (&chain, 2, GUIDE, 2, 1, 1),
            (&whole, 0, WHOLE, 4, 2, depth),
        ]
        .map(|(r, level, row, w, h, depth)| {
            (
                r,
                level,
                PlacedFootprint {
                    offset: row as u64 * 256,
                    format,
                    depth,
                    ..footprint(w, h)
                },
            )
        });
        let (mut input, mut expected, report) = oracle(subview);
        let cast = if native && verified() {
            typeless_guide(whole.desc, subview)
                .map(|parent| (parent, buffer(&input[GUIDE * ROW..(GUIDE + 1) * ROW])))
        } else {
            None
        };
        let up = buffer(&input);
        let down = buffer(&[GUARD; WORDS]);
        let result = buffer(&[GUARD; REPORT]);
        let heap = tracked::new(4, true, "typed mip slots").unwrap();
        let saved = tracked::new(1, false, "exact mip").unwrap();
        let slot = |i: usize| heap.cpu_base + i * size_of::<Entry>();
        let guide = desc(&[format, dimension, 0x1688, 0, 2, 1]);
        unsafe {
            tracked::write_srv(slot(0), Some(&chain), Some(&guide)).unwrap();
            tracked::write_uav(saved.cpu_base, Some(dst), None, Some(&view(mip, u32::MAX)))
                .unwrap();
            tracked::copy(slot(1), saved.cpu_base, 1);
            tracked::write_uav(slot(2), Some(rw), None, Some(&view(rw_mip, depth))).unwrap();
            tracked::write_uav(slot(3), Some(&chain), None, None).unwrap();
        }
        let record = || {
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
            if let Some((parent, upload)) = &cast {
                let fp = PlacedFootprint {
                    offset: 0,
                    format: parent.desc.Format,
                    ..copies[2].2
                };
                list.copy_texture_region(
                    CopyLoc::Subresource(parent, 0),
                    [0; 3],
                    CopyLoc::Footprint(upload, fp),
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
            list.dispatch(1, 1, depth).unwrap();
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
            (alloc, list)
        };
        let (_alloc, list) = record();
        if native && !verified() {
            rejected(q, &list, "read_write device");
            continue;
        }
        if native {
            let wrong_dimension = match shape {
                Shape::Plane => {
                    let bad = desc(&[format, 4, mip, 1]);
                    unsafe { tracked::write_uav(slot(1), Some(dst), None, Some(&bad)).unwrap() };
                    rejected(q, &list, "unsupported UAV plane");
                    8
                }
                Shape::Volume => {
                    // These ranges encode the same Metal ID. None covers the selected mip.
                    for (first, count) in [(1, u32::MAX), (0, 0), (0, 2), (0, 7), (u32::MAX, 2)] {
                        let bad = desc(&[format, 8, mip, first, count]);
                        unsafe {
                            tracked::write_uav(slot(1), Some(dst), None, Some(&bad)).unwrap()
                        };
                        rejected(q, &list, "partial 3D UAV W range");
                    }
                    4
                }
            };
            for bad in [
                view(dst.desc.mip_levels(), 1),
                view(u32::MAX, 1),
                desc(&[format, wrong_dimension, mip, 0, 1]),
            ] {
                assert!(
                    unsafe { tracked::write_uav(slot(1), Some(dst), None, Some(&bad)) }.is_err()
                );
                rejected(q, &list, "descriptor creation failed");
            }
            // Both numeric families qualify on this device, but exchanging
            // the final float and integer slots must still fail.
            let wrong = whole_image(if component == 5 { 35 } else { 36 }, FLAGS);
            unsafe { tracked::write_uav(slot(1), Some(&wrong), None, None).unwrap() };
            rejected(q, &list, "incompatible numeric format");
            if let Some((parent, _)) = &cast {
                unsafe {
                    tracked::write_uav(slot(1), Some(parent), None, Some(&view(0, u32::MAX)))
                        .unwrap()
                };
                let name = d3d12_metal::format::info(format).name;
                rejected(q, &list, &format!("unverified {name}"));
            }
            let readonly = whole_image(format, 0);
            unsafe { tracked::write_uav(slot(1), Some(&readonly), None, None).unwrap() };
            rejected(q, &list, "not a writable single-mip UAV");
            let stale = whole_image(format, FLAGS);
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
                let overlap = desc(&[format, dimension, 0x1688, 0, 0, mip + 1]);
                tracked::write_srv(slot(0), Some(dst), Some(&overlap)).unwrap();
            }
            rejected(q, &list, "incompatible overlapping texture mip");
            unsafe { tracked::write_srv(slot(0), Some(&chain), Some(&guide)).unwrap() };
            q.wait_idle();
            assert_eq!(read::<REPORT>(&result), [GUARD; REPORT]);
            assert_eq!(read::<WORDS>(&down), [GUARD; WORDS]);
        }
        let check = |list: &CommandList, expected: &[u32]| {
            q.try_submit(&[&list.cb]).unwrap();
            q.wait_idle();
            assert_eq!(read::<REPORT>(&result), report);
            let got = read::<WORDS>(&down);
            for (_, level, fp) in copies {
                let row_bytes = fp.width * d3d12_metal::format::info(format).bytes;
                assert_eq!(row_bytes % 4, 0);
                let n = (row_bytes / 4) as usize;
                for y in 0..(fp.height * fp.depth) as usize {
                    let i = fp.offset as usize / 4 + y * ROW;
                    assert_eq!(
                        &got[i..i + n],
                        &expected[i..i + n],
                        "format {format}, mip {level}, row {y}"
                    );
                }
            }
        };
        check(&list, &expected);
        if let Some((parent, _)) = &cast {
            let (_alloc, alternate) = record();
            let srv = desc(&[format, dimension, 0x1688, 0, 0, 1]);
            unsafe { tracked::write_srv(slot(0), Some(parent), Some(&srv)).unwrap() };
            // Change only the old guide. Its readback must change, while
            // the shader must now get its original bias from the new SRV.
            input[GUIDE * ROW] ^= 0xff;
            expected[GUIDE * ROW] = input[GUIDE * ROW];
            write(&up, &input);
            write(&result, &[GUARD; REPORT]);
            write(&down, &[GUARD; WORDS]);
            check(&alternate, &expected);
            eprintln!("typeless {} as {format}, {shape:?}, placed={subview}: SRV readback passed and read_write rejected", parent.desc.Format);
        }
        eprintln!(
            "{shape:?} passed, format {format}, component {component}, destination mip {mip}"
        );
    }
}

fn oracle(format: u32, subview: bool) -> Expected {
    let (dst, rw) = output_rows(subview);
    let mut input = [0x12345678; WORDS];
    let mut report = [GUARD; REPORT];
    input[GUIDE * ROW] = match format {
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
