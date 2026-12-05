//! Exercise the additional compute read_write formats. Check both decoded
//! channels and the underlying texels after a load, store and same-lane reload.
use super::*;
use objc2_metal::{MTLDevice, MTLReadWriteTextureTier as Tier};

const CS: &[u8] = include_bytes!("../fixtures/packed_rw.cs.dxil");
#[path = "packed/mips.rs"]
mod mips;
#[path = "packed/pairs.rs"]
mod pairs;
#[path = "packed/split.rs"]
mod split;

pub(super) fn pack(r: u32, g: u32, b: u32) -> u32 {
    r | (g << 11) | (b << 22)
}

fn rg16(r: u16, g: u16) -> u32 {
    u32::from(r) | (u32::from(g) << 16)
}

#[test]
#[ignore = "independent control requiring Metal Shader Converter"]
fn reference() {
    run(
        &Queue::new(ListType::Direct, "packed reference").unwrap(),
        false,
    );
}

#[test]
#[ignore = "focused native build or cache-only archive replay on Metal 4"]
fn native() {
    let q = Queue::new(ListType::Direct, "packed native").unwrap();
    let cache = d3d12_metal::metal::pipeline::pso_cache().unwrap();
    let cached = env::var("PORT_SHADER_BACKEND").as_deref() == Ok("cache-only");
    // Instrumented pipelines cannot supply a reusable Metal archive.
    let instrumented = env::var("MTL_SHADER_VALIDATION").as_deref() == Ok("1");
    if cached && !instrumented {
        dxil_metal::pso_cache::run_archive_only(|| run(&q, true));
        assert_eq!(cache.stats().compiles, 0);
        assert!(cache.stats().archive_hits >= 9);
    } else {
        run(&q, true);
        if !instrumented {
            cache.flush().unwrap();
        }
    }
    if cached {
        let shaders = ShaderPipeline::global().unwrap().stats();
        assert_eq!(shaders.compiles, 0);
        assert!(shaders.disk_hits >= 9);
        eprintln!("{} shader disk hits, zero conversions", shaders.disk_hits);
    }
    eprintln!("{:?}", cache.stats());
    converters::assert_no_converters();
}

pub(super) fn run(q: &Queue, native: bool) {
    for mip in [0, 1] {
        for edges in [false, true] {
            exercise(q, native, 26, mip, edges);
        }
        exercise(q, native, 16, mip, false);
        exercise(q, native, 34, mip, false);
    }
    for format in [26, 16, 34] {
        split::run(q, native, format, false);
        split::run(q, native, format, true);
        mips::float_volume(q, native, format);
    }
    pairs::run(q, native);
}

pub(super) fn verified() -> bool {
    let d = d3d12_metal::metal::device().unwrap();
    cfg!(target_arch = "aarch64")
        && dxil_metal::pso_cache::device_identity(&d.dev)
            == "Apple M3 Ultra | Version 27.3 (Build 26C5047e)"
        && d.dev.readWriteTextureSupport() == Tier::Tier2
}

fn chain(format: u32) -> Resource {
    Resource::new_committed_default(
        &ResourceDesc {
            Dimension: dim::TEXTURE2D,
            Width: 8,
            Height: 4,
            DepthOrArraySize: 1,
            MipLevels: 3,
            SampleCount: 1,
            Format: format,
            Flags: resource_flags::ALLOW_UNORDERED_ACCESS | resource_flags::ALLOW_RENDER_TARGET,
            ..Default::default()
        },
        &HeapProperties {
            Type: heap_type::DEFAULT,
            ..Default::default()
        },
        "three distinct levels",
    )
    .unwrap()
}

// Different mip numbers prove separation only for views of one allocation.
// Two distinct D3D resources placed at the same heap offset must still fail.
pub(super) fn placed_overlap(q: &Queue, list: &CommandList, d: ResourceDesc, dst: usize, src: usize) {
    use d3d12_metal::{
        metal::{heap::Heap, resource::allocation_info},
        types::HeapDesc,
    };
    use descriptor::resource_heap as tracked;
    let heap = Arc::new(
        Heap::new(
            &HeapDesc {
                SizeInBytes: allocation_info(&d).unwrap().0,
                Properties: HeapProperties {
                    Type: heap_type::DEFAULT,
                    ..Default::default()
                },
                ..Default::default()
            },
            "overlapping typed UAVs",
        )
        .unwrap(),
    );
    let a = Resource::new_placed_default(&heap, 0, &d, "first owner").unwrap();
    let b = Resource::new_placed_default(&heap, 0, &d, "second owner").unwrap();
    let mip = match d.Dimension {
        dim::TEXTURE2D => desc(&[d.Format, 4, 1, 0]),
        dim::TEXTURE3D => desc(&[d.Format, 8, 1, 0, u32::MAX]),
        _ => unreachable!(),
    };
    unsafe {
        tracked::write_uav(dst, Some(&a), None, Some(&mip)).unwrap();
        tracked::write_uav(src, Some(&b), None, None).unwrap();
    }
    rejected(q, list, "overlapping placed allocations");
}

fn exercise(q: &Queue, native: bool, format: u32, mip: u32, edges: bool) {
    let name = d3d12_metal::format::info(format).name;
    let d = d3d12_metal::metal::device().unwrap();
    let identity = dxil_metal::pso_cache::device_identity(&d.dev);
    let verified = verified();
    // An explicit reference run can collect independent evidence on another
    // Tier 2 device. It has no effect on native admission.
    if !native {
        assert_eq!(d.dev.readWriteTextureSupport(), Tier::Tier2);
    }
    let rs = signature(
        vec![
            Param::DescriptorTable(vec![range(Class::Uav, 0, 0, 1, 0)]),
            root(RootDescriptorKind::Uav, 1),
        ],
        vec![],
    );
    let p = Arc::new(ComputePipeline::new(rs.clone(), CS, "packed read/write").unwrap());
    assert_eq!(
        p.shader.producer,
        if native {
            ShaderProducer::NativeDxil
        } else {
            ShaderProducer::Msc
        }
    );
    let heap = DescriptorHeap::new(heap_kind::CBV_SRV_UAV, 1, true, "packed table").unwrap();
    let alloc = CommandAllocator::new(ListType::Direct).unwrap();
    let mut list = CommandList::new(ListType::Direct).unwrap();
    let tex = if mip == 0 {
        texture(format, 1, 1, resource_flags::ALLOW_UNORDERED_ACCESS)
    } else {
        chain(format)
    };
    let good = views::uav_entry(Some(&tex), Some(&desc(&[format, 4, mip, 0]))).unwrap();
    put(&heap, 0, good);

    // Two pitched rows, with untouched pixels on both sides.
    let mut source = [GUARD; 128];
    let mut expected = source;
    let (row_words, values) = match format {
        26 => {
            let vectors = vectors(edges);
            for (i, (before, after, _)) in [1, 2, 65, 66].into_iter().zip(vectors) {
                source[i] = before;
                expected[i] = after;
            }
            (4, vectors.map(|(_, _, values)| values))
        }
        16 => {
            // RG32Float reads fill B with 0 and A with 1. The shader stores
            // (2*G, B/2, ..., 42). Only R and G have storage in this view.
            let pairs = [[-5., 0.5], [1.25, -3.], [65537., 1. / 131072.], [-1., 19.]];
            for (i, [r, g]) in [2, 4, 66, 68].into_iter().zip(pairs) {
                source[i..i + 2].copy_from_slice(&[r, g].map(f32::to_bits));
                expected[i..i + 2].copy_from_slice(&[2. * g, 0.].map(f32::to_bits));
            }
            (8, pairs.map(|[r, g]| [r, g, 0., 2. * g, 0., 0.]))
        }
        34 => {
            // The shader doubles G into R and writes the missing B (zero)
            // into G. Check signed subnormals and finite overflow separately
            // from infinity. The reload must observe the narrowed result.
            let tiny = 2f32.powi(-24);
            let cases = [
                (rg16(0xc500, 0x3800), 0x3c00, [-5., 0.5, 1.]),
                (rg16(0x8000, 0x8001), 0x8002, [-0., -tiny, -2. * tiny]),
                (rg16(1, 0x7bff), 0x7bff, [tiny, 65504., 65504.]),
                (
                    rg16(0x7e01, 0xfc00),
                    0xfc00,
                    [f32::NAN, f32::NEG_INFINITY, f32::NEG_INFINITY],
                ),
            ];
            for (i, (before, after, _)) in [1, 2, 65, 66].into_iter().zip(cases) {
                source[i] = before;
                expected[i] = rg16(after, 0);
            }
            (4, cases.map(|(_, _, [r, g, x])| [r, g, 0., x, 0., 0.]))
        }
        _ => unreachable!(),
    };
    let upload = buffer(&source);
    let pixels = buffer(&[GUARD; 128]);
    let report = buffer(&[GUARD; 33]);
    let fp = PlacedFootprint {
        format,
        ..footprint(4, 2)
    };
    list.begin(&alloc).unwrap();
    list.copy_texture_region(
        CopyLoc::Subresource(&tex, mip),
        [0; 3],
        CopyLoc::Footprint(&upload, fp),
        None,
    )
    .unwrap();
    list.barrier();
    list.set_compute_pipeline(p);
    list.set_descriptor_heaps(heap.gpu_base, 0);
    list.compute_root.set_root_signature(rs).unwrap();
    list.compute_root.set_table(0, heap.gpu_base).unwrap();
    list.compute_root.set_descriptor(1, report.gpu_va).unwrap();
    list.dispatch(1, 1, 1).unwrap();
    list.barrier();
    list.copy_texture_region(
        CopyLoc::Footprint(&pixels, fp),
        [0; 3],
        CopyLoc::Subresource(&tex, mip),
        None,
    )
    .unwrap();
    list.close().unwrap();

    if native {
        // Metal can form a 2D view of one slice, but this D3D UAV cannot
        // qualify an array allocation as an ordinary non-array texture.
        let array = texture(format, 2, 1, resource_flags::ALLOW_UNORDERED_ACCESS);
        put(
            &heap,
            0,
            views::uav_entry(Some(&array), Some(&desc(&[format, 4, 0, 0]))).unwrap(),
        );
        rejected(q, &list, &format!("unverified {name}"));
        let other = texture(24, 1, 1, resource_flags::ALLOW_UNORDERED_ACCESS);
        put(&heap, 0, views::uav_entry(Some(&other), None).unwrap());
        rejected(q, &list, "read_write");
        put(&heap, 0, good);
        if !verified {
            rejected(q, &list, &format!("unverified {name} read_write device"));
        }
        q.wait_idle();
        assert_eq!(read::<33>(&report), [GUARD; 33]);
        assert_eq!(read::<128>(&pixels), [GUARD; 128]);
        if !verified {
            eprintln!("verified {name} rejection on {identity}");
            return;
        }
    }
    q.try_submit(&[&list.cb]).unwrap();
    q.wait_idle();
    let mut actual = read::<128>(&pixels);
    let got = read::<33>(&report);
    if edges {
        // NaN payloads can change. Require a NaN in the green field before
        // normalizing just its payload for the exact packed comparison.
        assert!(((actual[66] >> 11) & 0x7ff) > 0x7c0);
        actual[66] = (actual[66] & !(0x7ff << 11)) | (0x7e0 << 11);
    }
    // Row padding is outside the copied image.
    for row in [0, 64] {
        assert_eq!(
            &actual[row..row + row_words],
            &expected[row..row + row_words]
        );
    }
    for (lane, values) in values.into_iter().enumerate() {
        let [r, g, b, x, y, z] = values;
        for (i, v) in [r, g, b, 1., x, y, z, 1.].into_iter().enumerate() {
            let bits = got[8 * lane + i];
            if v.is_nan() {
                assert!(f32::from_bits(bits).is_nan());
            } else {
                assert_eq!(bits, v.to_bits(), "lane {lane}, channel {i}");
            }
        }
    }
    assert_eq!(got[32], GUARD);
    eprintln!("{name} load, store and reload passed on {identity}, mip={mip}, edges={edges}");
}

// Packed input, packed output, and exact floats from the shader's two reads.
pub(super) fn vectors(edges: bool) -> [(u32, u32, [f32; 6]); 4] {
    if edges {
        let inf = f32::INFINITY;
        let sub = 1.0 / 1048576.0;
        return [
            // Finite overflow saturates. Infinity survives narrowing.
            (
                pack(0x7bf, 0x7bf, 0x3df),
                pack(0x7bf, 0x77e, 0x3df),
                [65024., 65024., 64512., 65024., 32256., 64512.],
            ),
            (
                pack(0x7c0, 0x3c0, 0x3e0),
                pack(0x400, 0x7c0, 0x3e0),
                [inf, 1., inf, 2., inf, inf],
            ),
            (
                pack(1, 1, 1),
                pack(2, 1, 0),
                [sub, sub, sub * 2., sub * 2., sub, 0.],
            ),
            (
                pack(0, 0, 0x3f0),
                pack(0, 0x7e0, 0),
                [0., 0., f32::NAN, 0., f32::NAN, 0.],
            ),
        ];
    }
    let tiny = 1.0 / 16384.0;
    [
        (
            pack(0x3c0, 0x400, 0x220),
            pack(0x440, 0x400, 0x1e0),
            [1., 2., 4., 4., 2., 1.],
        ),
        // The shader subtracts one from zero in this lane. Blue is unsigned.
        (
            pack(0, 0x3e0, 0x210),
            pack(0x420, 0x3e0, 0),
            [0., 1.5, 3., 3., 1.5, 0.],
        ),
        (
            pack(0x040, 0x440, 0x1e0),
            pack(0x480, 0x380, 0x020),
            [tiny, 4., 1., 8., 0.5, tiny],
        ),
        // Format conversion truncates toward zero. The halfway source is
        // 1 + 19/64, so blue must contain 1 + 9/32.
        (
            pack(0x3d3, 0x3d8, 0x1f4),
            pack(0x418, 0x3a8, 0x1e9),
            [1.296875, 1.375, 1.625, 2.75, 0.8125, 1.28125],
        ),
    ]
}
