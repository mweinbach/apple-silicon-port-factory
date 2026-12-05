//! One sampler used across dimensions in the same fragment, including a
//! volume derivative in Z and the synthetic Metal row of a D3D line.
use super::*;

fn colors(q: &Queue, dimension: u32, [width, height, layers]: [u32; 3], base: f32) -> Resource {
    let volume = dimension == dim::TEXTURE3D;
    let tex = Resource::new_committed_default(
        &ResourceDesc {
            Dimension: dimension,
            Width: width.into(),
            Height: height,
            DepthOrArraySize: layers as u16,
            MipLevels: 5,
            SampleCount: 1,
            Format: 2,
            ..Default::default()
        },
        &HeapProperties {
            Type: heap_type::DEFAULT,
            ..Default::default()
        },
        "dimension mip colors",
    )
    .unwrap();
    let mut data = Vec::new();
    let mut regions = Vec::new();
    for slice in 0..if volume { 1 } else { layers } {
        for mip in 0..5 {
            let size = |n: u32| (n >> mip).max(1);
            let (w, h) = (size(width), size(height));
            let depth = if volume { size(layers) } else { 1 };
            let start = data.len();
            data.resize(start + (h * depth * 64) as usize, GUARD);
            let red = base + 10. * slice as f32 + mip as f32;
            for row in data[start..].chunks_exact_mut(64) {
                row[..4 * w as usize].fill(red.to_bits());
            }
            regions.push((
                slice * 5 + mip,
                PlacedFootprint {
                    offset: (start * 4) as u64,
                    depth,
                    ..footprint(w, h)
                },
            ));
            data.resize(data.len().next_multiple_of(128), GUARD);
        }
    }
    let src = buffer(&data);
    let alloc = CommandAllocator::new(ListType::Direct).unwrap();
    let mut list = CommandList::new(ListType::Direct).unwrap();
    list.begin(&alloc).unwrap();
    for (index, layout) in regions {
        list.copy_texture_region(
            CopyLoc::Subresource(&tex, index),
            [0; 3],
            CopyLoc::Footprint(&src, layout),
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
    let line = colors(q, dim::TEXTURE1D, [16, 1, 1], 10.);
    let volume = colors(q, dim::TEXTURE3D, [8, 4, 16], 20.);
    let array = colors(q, dim::TEXTURE2D, [16, 8, 2], 30.);
    let cubes = colors(q, dim::TEXTURE2D, [16, 16, 12], 50.);
    let heap = DescriptorHeap::new(heap_kind::CBV_SRV_UAV, 5, true, "mixed dimensions").unwrap();
    for (i, (tex, view)) in [
        (&line, None),
        (&volume, None),
        (&array, None),
        (&cubes, Some(desc(&[2, 9, 0x1688, 0, 0, 5]))),
        (&cubes, Some(desc(&[2, 10, 0x1688, 0, 0, 5, 0, 2]))),
    ]
    .into_iter()
    .enumerate()
    {
        put(
            &heap,
            i,
            views::srv_entry(Some(tex), view.as_ref()).unwrap(),
        );
    }
    let samplers = DescriptorHeap::new(heap_kind::SAMPLER, 1, true, "shared sampler").unwrap();
    let rs = signature(
        vec![
            Param::DescriptorTable(vec![range(Class::Srv, 0, 0, 5, 0)]),
            Param::DescriptorTable(vec![range(Class::Sampler, 0, 0, 1, 0)]),
        ],
        vec![],
    );
    let ps = include_bytes!("../../fixtures/sampler_dimensions.ps.dxil");
    for (limit, bias) in [(2u32, 0.), (4, -0.5), (8, 0.5)] {
        put(
            &samplers,
            0,
            views::sampler_entry(&views::SamplerDesc {
                filter: 0x55,
                address: [1; 3],
                comparison: 1,
                max_anisotropy: limit,
                mip_lod_bias: bias,
                max_lod: f32::MAX,
                ..Default::default()
            })
            .unwrap(),
        );
        if limit == 2 {
            draw(
                q,
                rs.clone(),
                ps,
                &heap,
                &samplers,
                true,
                Outcome::MissingDimensionProof,
            );
        }
        let [a, b] = draw(q, rs.clone(), ps, &heap, &samplers, true, Outcome::Run).unwrap();
        for i in 0..8 {
            let x = i % 4;
            let instruction = if x < 2 { 0.5 } else { -0.5 };
            let level = 3. + bias;
            let minimum = if x == 0 { 0. } else { 20. + level.max(3.25) };
            assert_eq!(
                a[i],
                [10. + level, 10. + level, 20. + level + instruction, minimum]
            );
            // Only the 8 by 1 footprint of layer 1 uses the anisotropic
            // limit. Projected trilinear filtering reaches +Z of cube 0
            // and -Z of cube 1 (slices 4 and 11).
            let layer = (level - limit.ilog2() as f32).max(0.);
            assert_eq!(b[i], [21. + bias, 40. + layer, 91. + bias, 162. + bias]);
        }
    }
}
