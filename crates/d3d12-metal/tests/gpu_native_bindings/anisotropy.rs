//! Mip colors identify the chosen footprint. A step across the center
//! distinguishes linear spatial filtering from point sampling at level zero.
use super::*;
use descriptor::sampler_heap as managed;
use dxil_metal::{native::NativeBindings, native_dxil::SamplerLod};

fn image(q: &Queue) -> Resource {
    let tex = Resource::new_committed_default(
        &ResourceDesc {
            Dimension: dim::TEXTURE2D,
            Width: 16,
            Height: 16,
            DepthOrArraySize: 1,
            MipLevels: 5,
            SampleCount: 1,
            Format: 2,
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
                let i = (16 * mip + y) * 64 + 4 * x;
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
    let tex = image(q);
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
            let sampler = rows.iter_mut().find(|r| r.class == Class::Sampler).unwrap();
            assert_eq!(sampler.sampler_lod, SamplerLod::Explicit);
            sampler.sampler_lod = SamplerLod::Unknown;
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
                set(0x55, limit, 16.);
                rejected(q, &list, "MipLODBias");
            } else {
                set(0x55, limit, 0.5);
                rejected(q, &list, "explicit gradients");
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
                    (got - expected).abs() <= 1. / 64.,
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
