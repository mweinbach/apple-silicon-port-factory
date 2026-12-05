//! Mip colors identify the chosen footprint. A step across the center
//! distinguishes linear spatial filtering from point sampling at level zero.
use super::*;
use descriptor::sampler_heap as managed;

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
    for (immutable, limit) in [(true, 8), (false, 1), (false, 4), (false, 8)] {
        let mut params = vec![
            Param::DescriptorTable(vec![range(Class::Srv, 0, 0, 1, 0)]),
            root(RootDescriptorKind::Uav, 0),
        ];
        let statics = if immutable {
            vec![StaticSampler {
                filter: 0x55,
                max_anisotropy: limit,
                max_lod: 3.,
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
        let p = Arc::new(
            ComputePipeline::new(
                rs.clone(),
                include_bytes!("../fixtures/anisotropy.cs.dxil"),
                "anisotropy",
            )
            .unwrap(),
        );
        assert_eq!(p.shader.producer, ShaderProducer::NativeDxil);
        let set = |filter, max_anisotropy| unsafe {
            managed::write(
                cpu.cpu_base,
                &views::SamplerDesc {
                    filter,
                    max_anisotropy,
                    comparison: 2,
                    address: [1; 3],
                    max_lod: 3.,
                    ..Default::default()
                },
            )
            .unwrap();
            managed::copy(visible.cpu_base, cpu.cpu_base, 1);
            descriptor::bump_desc_heap_gen();
        };
        if !immutable {
            set(0x55, limit);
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
        if !immutable {
            set(0xd5, limit);
            rejected(q, &list, "sampler comparison");
            set(0x55, 3);
            rejected(q, &list, "MaxAnisotropy");
            set(0x45, limit);
            rejected(q, &list, "unsupported sampler filter");
            assert_eq!(read::<9>(&out), [GUARD; 9]);
            set(0x55, limit);
        }
        q.try_submit(&[&list.cb]).unwrap();
        q.wait_idle();
        let words = read::<9>(&out);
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
