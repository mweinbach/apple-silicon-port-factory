//! Mip colors identify the chosen footprint. A step across the center
//! distinguishes linear spatial filtering from point sampling at level zero.
use super::*;
use descriptor::sampler_heap as managed;
use dxil_metal::{native::NativeBindings, native_dxil::SamplerLod};

#[path = "anisotropy/graphics.rs"]
mod graphics;

fn image(q: &Queue, format: u32) -> Resource {
    let depth = format == 39;
    let tex = Resource::new_committed_default(
        &ResourceDesc {
            Dimension: dim::TEXTURE2D,
            Width: 16,
            Height: 16,
            DepthOrArraySize: 1,
            MipLevels: 5,
            SampleCount: 1,
            Format: format,
            Flags: if depth {
                resource_flags::ALLOW_DEPTH_STENCIL
            } else {
                0
            },
            ..Default::default()
        },
        &HeapProperties {
            Type: heap_type::DEFAULT,
            ..Default::default()
        },
        "sampler mip colors",
    )
    .unwrap();
    let mut data = vec![GUARD; 5 * 16 * 64];
    for mip in 0..5 {
        let side = 16 >> mip;
        for y in 0..side {
            for x in 0..side {
                let row = (16 * mip + y) * 64;
                if depth {
                    data[row + x] = if mip % 2 == 0 { 0.25f32 } else { 0.75f32 }.to_bits();
                    continue;
                }
                if format == 41 {
                    data[row + x] = (10. + mip as f32).to_bits();
                    continue;
                }
                let i = row + 4 * x;
                let green = if x < side / 2 { 0. } else { 2. };
                data[i..i + 4]
                    .copy_from_slice(&[10. + mip as f32, green, -1., 1.].map(f32::to_bits));
            }
        }
    }
    let src = buffer(&data);
    let alloc = CommandAllocator::new(ListType::Direct).unwrap();
    let mut list = CommandList::new(ListType::Direct).unwrap();
    list.begin(&alloc).unwrap();
    for mip in 0..5 {
        list.copy_texture_region(
            CopyLoc::Subresource(&tex, mip),
            [0; 3],
            CopyLoc::Footprint(
                &src,
                PlacedFootprint {
                    offset: u64::from(mip) * 4096,
                    format: if depth { 41 } else { format },
                    ..footprint(16 >> mip, 16 >> mip)
                },
            ),
            None,
        )
        .unwrap();
    }
    list.close().unwrap();
    q.try_submit(&[&list.cb]).unwrap();
    q.wait_idle();
    tex
}

pub(super) fn run(q: &Queue) {
    let tex = image(q, 2);
    footprints(q, &tex);
    graphics::run(q, &tex);
    clamped_gradients(q, &tex);
    let heap = DescriptorHeap::new(heap_kind::CBV_SRV_UAV, 1, true, "sampled mips").unwrap();
    put(&heap, 0, views::srv_entry(Some(&tex), None).unwrap());
    let cpu = managed::new(1, false, "sampler source").unwrap();
    let visible = managed::new(1, true, "sampler destination").unwrap();
    for (immutable, limit, bias, legacy) in [
        (true, 8, 0., false),
        (false, 1, 0., false),
        (false, 4, 0., false),
        (false, 8, 0., false),
        (false, 2, -0.4375, true),
        (false, 2, -0.4375, false),
        (false, 2, 1. / 256., false),
        (true, 2, 0.5, false),
    ] {
        let levels = bias != 0.;
        let max_lod = if bias < 0. { f32::MAX } else { 3. };
        let cs: &[u8] = if levels {
            include_bytes!("../fixtures/sampler_levels.cs.dxil")
        } else {
            include_bytes!("../fixtures/anisotropy.cs.dxil")
        };
        let mut params = vec![
            Param::DescriptorTable(vec![range(Class::Srv, 0, 0, 1, 0)]),
            root(RootDescriptorKind::Uav, 0),
        ];
        let statics = if immutable {
            vec![StaticSampler {
                filter: 0x55,
                max_anisotropy: limit,
                mip_lod_bias: bias,
                max_lod,
                ..Default::default()
            }]
        } else {
            params.push(Param::DescriptorTable(vec![range(
                Class::Sampler,
                0,
                0,
                1,
                0,
            )]));
            vec![]
        };
        let rs = signature(params, statics);
        let mut pipeline = ComputePipeline::new(rs.clone(), cs, "anisotropy").unwrap();
        if legacy {
            // Model a cache entry from before LOD requirements were saved.
            let shader = Arc::make_mut(&mut pipeline.shader);
            let Some(NativeBindings::Dxil(rows)) = &mut shader.native_bindings else {
                unreachable!()
            };
            for row in rows.iter_mut() {
                row.packed_samplers = None;
                row.float16_filter = false;
                row.fractional_lod = false;
                row.heap_lod_samplers = Box::default();
            }
            let sampler = rows.iter_mut().find(|r| r.class == Class::Sampler).unwrap();
            assert_eq!(sampler.sampler_lod, SamplerLod::Explicit);
            sampler.sampler_lod = SamplerLod::Unknown;
            sampler.instruction_clamp = None;
        }
        let p = Arc::new(pipeline);
        assert_eq!(p.shader.producer, ShaderProducer::NativeDxil);
        let set = |filter, max_anisotropy, bias| unsafe {
            managed::write(
                cpu.cpu_base,
                &views::SamplerDesc {
                    filter,
                    max_anisotropy,
                    comparison: if filter == 0xd5 { 2 } else { 1 },
                    address: [1; 3],
                    mip_lod_bias: bias,
                    max_lod,
                    ..Default::default()
                },
            )
            .unwrap();
            managed::copy(visible.cpu_base, cpu.cpu_base, 1);
            descriptor::bump_desc_heap_gen();
        };
        if !immutable {
            // Publish even the negative-control states before dispatch.
            // Replacement after Close tests descriptor admission alone.
            set(0xd5, limit, bias);
            set(0x55, 3, bias);
            set(0x45, limit, bias);
            set(0x11, limit, bias);
            set(0x55, limit, bias);
        }
        let out = buffer(&[GUARD; 9]);
        let alloc = CommandAllocator::new(ListType::Direct).unwrap();
        let mut list = CommandList::new(ListType::Direct).unwrap();
        list.begin(&alloc).unwrap();
        list.set_compute_pipeline(p);
        list.set_descriptor_heaps(heap.gpu_base, visible.gpu_base);
        list.compute_root.set_root_signature(rs).unwrap();
        list.compute_root.set_table(0, heap.gpu_base).unwrap();
        list.compute_root.set_descriptor(1, out.gpu_va).unwrap();
        if !immutable {
            list.compute_root.set_table(2, visible.gpu_base).unwrap();
        }
        list.dispatch(1, 1, 1).unwrap();
        list.close().unwrap();
        if legacy {
            rejected(q, &list, "MipLODBias");
            assert_eq!(read::<9>(&out), [GUARD; 9]);
            continue;
        }
        if !immutable {
            set(0xd5, limit, bias);
            rejected(q, &list, "sampler comparison");
            set(0x55, 3, bias);
            rejected(q, &list, "MaxAnisotropy");
            set(0x45, limit, bias);
            rejected(q, &list, "unsupported sampler filter");
            if levels {
                set(0x11, limit, bias);
                rejected(q, &list, "native sampler limits");
                set(0x55, limit, 16.);
                rejected(q, &list, "MipLODBias");
            } else {
                set(0x11, limit, 0.5);
                rejected(q, &list, "native sampler limits");
            }
            assert_eq!(read::<9>(&out), [GUARD; 9]);
            set(0x55, limit, bias);
        }
        q.try_submit(&[&list.cb]).unwrap();
        q.wait_idle();
        let words = read::<9>(&out);
        if levels {
            // The descriptor must retain the full signed float. Mip blending
            // itself has finite precision. Detect missing, doubled or clamped
            // bias at interior levels as well as both ends of the view.
            for (bits, level) in words[..4].iter().zip([0., 1., 1.25, 9.]) {
                let expected = 10. + (level + bias).clamp(0., max_lod.min(4.));
                let got = f32::from_bits(*bits);
                assert!(
                    (got - expected).abs() <= 1e-5,
                    "level={level}, bias={bias}, got={got}"
                );
            }
            assert_eq!(words[4..], [GUARD; 5]);
            continue;
        }
        // Explicit LOD is isotropic. The 8 by 1 gradient footprint instead
        // selects log2(8 / limit) on these mip-constant red channels.
        let grad = 13. - limit.ilog2() as f32;
        assert_eq!(words[..4], [10., 1., 11.25, 13.].map(f32::to_bits));
        assert_eq!(
            words[4],
            grad.to_bits(),
            "limit {limit}, static {immutable}"
        );
        assert_eq!(words[6..], [(-1f32).to_bits(), 1f32.to_bits(), GUARD]);
    }
}

fn clamped_gradients(q: &Queue, tex: &Resource) {
    let heap = DescriptorHeap::new(heap_kind::CBV_SRV_UAV, 1, true, "gradient view").unwrap();
    put(
        &heap,
        0,
        views::srv_entry(Some(tex), Some(&desc(&[2, 4, 0x1688, 0, 1, 3]))).unwrap(),
    );
    let samplers = managed::new(1, true, "gradient sampler").unwrap();
    let rs = signature(
        vec![
            Param::DescriptorTable(vec![range(Class::Srv, 0, 0, 1, 0)]),
            root(RootDescriptorKind::Uav, 0),
            Param::DescriptorTable(vec![range(Class::Sampler, 0, 0, 1, 0)]),
        ],
        vec![],
    );
    let p = Arc::new(
        ComputePipeline::new(
            rs.clone(),
            include_bytes!("../fixtures/sampler_clamp_grad.cs.dxil"),
            "gradient clamp",
        )
        .unwrap(),
    );
    assert_eq!(p.shader.producer, ShaderProducer::NativeDxil);
    for (filter, min_lod, max_lod, expected) in [
        // Exact sampler maximum and its next larger float differ. The
        // 1/256 step also discriminates hardware mip weight truncation.
        (
            0x15,
            0.,
            1.25,
            [11., 11.5, 11. + 1. / 256., 12.25, 0., 0., 0., 12.],
        ),
        // The D3D nearest-mip midpoint rounds up. A minimum just beyond
        // the last view mip is already empty before rounding.
        (0x14, 0., 2., [11., 12., 11., 12., 12., 13., 0., 12.]),
        (
            0x15,
            0.75,
            1.25,
            [11.75, 11.75, 11.75, 12.25, 0., 0., 0., 12.],
        ),
        (0x15, 3., 4., [0.; 8]),
    ] {
        let set = |bias| unsafe {
            managed::write(
                samplers.cpu_base,
                &views::SamplerDesc {
                    filter,
                    min_lod,
                    max_lod,
                    address: [1; 3],
                    mip_lod_bias: bias,
                    ..Default::default()
                },
            )
            .unwrap();
            descriptor::bump_desc_heap_gen();
        };
        set(0.);
        let out = buffer(&[GUARD; 9]);
        let alloc = CommandAllocator::new(ListType::Direct).unwrap();
        let mut list = CommandList::new(ListType::Direct).unwrap();
        list.begin(&alloc).unwrap();
        list.set_compute_pipeline(p.clone());
        list.set_descriptor_heaps(heap.gpu_base, samplers.gpu_base);
        list.compute_root.set_root_signature(rs.clone()).unwrap();
        list.compute_root.set_table(0, heap.gpu_base).unwrap();
        list.compute_root.set_descriptor(1, out.gpu_va).unwrap();
        list.compute_root.set_table(2, samplers.gpu_base).unwrap();
        list.dispatch(1, 1, 1).unwrap();
        list.close().unwrap();
        if filter == 0x15 {
            // Bias lives in the entry. The state itself was already visible.
            set(16.);
            rejected(q, &list, "MipLODBias");
            assert_eq!(read::<9>(&out), [GUARD; 9]);
            set(0.);
        }
        q.try_submit(&[&list.cb]).unwrap();
        q.wait_idle();
        let words = read::<9>(&out);
        assert_eq!(words[..8], expected.map(f32::to_bits));
        assert_eq!(words[8], GUARD);
    }
}

// Also run by native_descriptor_submission in both cache-only players.
#[test]
#[ignore = "requires Metal 4, Xcode Metal tools and PORT_SHADER_COMPILER=native"]
fn sampler_gradients() {
    let q = Queue::new(ListType::Direct, "gradient filtering").unwrap();
    run(&q);
}

fn footprints(q: &Queue, tex: &Resource) {
    let heap = DescriptorHeap::new(heap_kind::CBV_SRV_UAV, 1, true, "gradient view").unwrap();
    put(&heap, 0, views::srv_entry(Some(tex), None).unwrap());
    let samplers = managed::new(1, true, "gradient state").unwrap();
    for (immutable, legacy, filter, limit, bias) in [
        (false, true, 0x55, 2, -0.4375),
        (false, false, 0x55, 2, -0.4375),
        (true, false, 0x55, 2, -2.),
        (false, false, 0x55, 2, 1. / 256.),
        (false, false, 0x55, 2, 1.5),
        // Separate rounded products miss the correctly rounded red by
        // one ULP at LOD 1.92. Also exercise the full range of limits.
        (false, false, 0x55, 2, -0.08),
        (false, false, 0x55, 4, -1.),
        (true, false, 0x55, 8, 0.5),
        (false, false, 0x55, 16, 1.5),
        (false, false, 0x15, 1, -0.4375),
        (false, false, 0x14, 1, 0.),
        (false, false, 0x14, 1, -1.),
    ] {
        let set = |bias| unsafe {
            managed::write(
                samplers.cpu_base,
                &views::SamplerDesc {
                    filter,
                    max_anisotropy: limit,
                    comparison: 1,
                    address: [1; 3],
                    mip_lod_bias: bias,
                    max_lod: f32::MAX,
                    ..Default::default()
                },
            )
            .unwrap();
            descriptor::bump_desc_heap_gen();
        };
        let mut params = vec![
            Param::DescriptorTable(vec![range(Class::Srv, 0, 0, 1, 0)]),
            root(RootDescriptorKind::Uav, 0),
        ];
        let statics = if immutable {
            vec![StaticSampler {
                filter,
                max_anisotropy: limit,
                mip_lod_bias: bias,
                ..Default::default()
            }]
        } else {
            params.push(Param::DescriptorTable(vec![range(
                Class::Sampler,
                0,
                0,
                1,
                0,
            )]));
            set(bias);
            set(0.);
            vec![]
        };
        let rs = signature(params, statics);
        let mut p = ComputePipeline::new(
            rs.clone(),
            include_bytes!("../fixtures/sampler_footprint.cs.dxil"),
            "gradient footprint",
        )
        .unwrap();
        assert_eq!(p.shader.producer, ShaderProducer::NativeDxil);
        let Some(NativeBindings::Dxil(rows)) = &mut Arc::make_mut(&mut p.shader).native_bindings
        else {
            unreachable!()
        };
        let row = rows.iter_mut().find(|r| r.class == Class::Sampler).unwrap();
        assert_eq!(row.sampler_lod, SamplerLod::Gradient);
        assert!(!row.zero_bias && row.instruction_clamp == Some(true));
        if legacy {
            // A kind-17 gradient library has a clamp proof but no biased footprint.
            row.sampler_lod = SamplerLod::Explicit;
            row.zero_bias = true;
        }
        let out = buffer(&[GUARD; 25]);
        let alloc = CommandAllocator::new(ListType::Direct).unwrap();
        let mut list = CommandList::new(ListType::Direct).unwrap();
        list.begin(&alloc).unwrap();
        list.set_compute_pipeline(Arc::new(p));
        list.set_descriptor_heaps(heap.gpu_base, samplers.gpu_base);
        list.compute_root.set_root_signature(rs).unwrap();
        list.compute_root.set_table(0, heap.gpu_base).unwrap();
        list.compute_root.set_descriptor(1, out.gpu_va).unwrap();
        if !immutable {
            list.compute_root.set_table(2, samplers.gpu_base).unwrap();
        }
        list.dispatch(1, 1, 1).unwrap();
        list.close().unwrap();
        if !immutable {
            set(bias);
        }
        if legacy {
            rejected(q, &list, "explicit gradients");
            assert_eq!(read::<25>(&out), [GUARD; 25]);
            continue;
        }
        q.try_submit(&[&list.cb]).unwrap();
        q.wait_idle();
        let words = read::<25>(&out);
        assert_eq!(words[24], GUARD);
        let actual = words.map(f32::from_bits);
        eprintln!(
            "gradient static={immutable} filter={filter:#x} limit={limit} bias={bias} {:?}",
            &actual[..24]
        );
        let mip = |l: f32| if filter == 0x14 { l.round() } else { l };
        let red = |lod: f32| 10. + mip((lod + bias).clamp(0., 4.));
        let log_limit = limit.ilog2() as f32;
        let parallel = 3. - log_limit;
        let wide = parallel.max(0.);
        // (4,1) and (4,-1) have principal lengths sqrt(32) and sqrt(2).
        // Isotropic sampling uses the longer input, of length sqrt(17).
        let shear = if filter == 0x55 {
            (2.5 - log_limit).max(0.5)
        } else {
            0.5 * 17f32.log2()
        };
        let small = (-log_limit).max(-2.);
        for pixel in actual[..12].chunks_exact(4) {
            assert_eq!(pixel[0], red(wide));
            assert_eq!(pixel[2..], [-1., 1.]);
        }
        assert_eq!(
            actual[12..16],
            [red(1.), red(parallel), red(shear), red(small)]
        );
        let clamped = 10. + mip((wide + bias).clamp(1.25, 4.));
        assert_eq!(actual[16..20], [10., clamped, 0., red(1.)]);
        assert_eq!(actual[20], red(0.5));
        // The nonintegral log2 can round differently in Metal and Rust.
        // Bound only that readback to one output ULP and demand exact
        // agreement when swapping the two parallel input directions.
        let expected = red((35f32 / 4.).log2() - log_limit);
        assert!(words[21].abs_diff(expected.to_bits()) <= 1);
        assert_eq!(words[21], words[22]);
        assert_eq!(actual[23], 10.);
        if bias == -2. {
            // At mip zero, horizontal taps centered on texels 4 and 8
            // straddle the step. A center fetch or bias-scaled footprint
            // would miss it. A vertical line stays on texel 6 (8 with offset).
            assert_eq!([actual[1], actual[5], actual[9]], [1., 0., 2.]);
        }
    }
}
