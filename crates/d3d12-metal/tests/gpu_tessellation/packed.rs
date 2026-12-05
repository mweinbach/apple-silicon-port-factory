//! Independently lowered vertex, control-point, patch, domain and
//! geometry bodies. Swap two sampler descriptions on a closed draw.
use super::*;
use d3d12_metal::metal::{
    descriptor::{resource_heap, sampler_heap},
    views::SamplerDesc,
};

#[test]
#[ignore = "requires strict native and a physical Metal 4 device"]
fn packed_samples_across_patch_bodies() {
    patch_samples(26, [0x7fc0_03ff, 0x4fde_023f]);
}

#[test]
#[ignore = "requires native or prefer-native and a physical Metal 4 device"]
fn half_samples_across_patch_bodies() {
    // RG16_FLOAT. Averaging 2 and -2^-13 gives the same 1 - 2^-14
    // tested by each original body. The nearest sampler still sees G=1.
    patch_samples(34, [0x0000_4000, 0x3c00_8800]);
}

fn patch_samples(format: u32, texels: [u32; 2]) {
    let vs = signed(include_bytes!("../fixtures/packed_filter.patch.vs.dxil"));
    let hs = signed(include_bytes!("../fixtures/packed_filter.patch.hs.dxil"));
    let ds = signed(include_bytes!("../fixtures/packed_filter.patch.ds.dxil"));
    let gs = signed(include_bytes!("../fixtures/packed_filter.patch.gs.dxil"));
    let ps = signed(PS_COLOR);
    let rs = ShaderPipeline::global()
        .unwrap()
        .root_signature(&hs)
        .unwrap();
    let d = graphics_desc(&vs, Some(&ps), vec![DXGI_FORMAT_R8G8B8A8_UNORM], 0);
    let verts = [[-1., -1.], [-1., 3.], [3., -1.]].map(|[x, y]| Vertex {
        pos: [x, y, 0.5, 1.],
        col: [0.; 4],
    });
    let vb = upload_buf(&verts, "positions");
    let tex = Resource::new_committed_default(
        &ResourceDesc {
            Dimension: dim::TEXTURE2D,
            Width: 1,
            Height: 2,
            DepthOrArraySize: 1,
            MipLevels: 1,
            SampleCount: 1,
            Format: format,
            ..Default::default()
        },
        &HeapProperties {
            Type: heap_type::DEFAULT,
            ..Default::default()
        },
        "two packed rows",
    )
    .unwrap();
    let mut words = [0u32; 128];
    words[0] = texels[0];
    words[64] = texels[1];
    let src = upload_buf(&words, "packed rows");
    let images = resource_heap::new(2, true, "patch images").unwrap();
    let states = sampler_heap::new(2, true, "patch samplers").unwrap();
    for i in 0..2 {
        unsafe { resource_heap::write_srv(images.cpu_base + 24 * i, Some(&tex), None).unwrap() };
    }
    let rt = rt_texture("packed patch colors");
    let rb = readback_buf((ROW_PITCH * SIZE) as u64, "patch readback");
    let q = Queue::new(ListType::Direct, "patch filtering").unwrap();
    for geometry in [false, true] {
        let p = Arc::new(
            GraphicsPipeline::new_with_tessellation(
                rs.clone(),
                &d,
                &hs,
                &ds,
                geometry.then_some(gs.as_slice()),
                "packed patch",
            )
            .unwrap(),
        );
        assert_eq!(p.vs.producer, dxil_metal::ShaderProducer::NativeDxil);
        let publish = |filters: [u32; 2]| {
            for (i, filter) in filters.into_iter().enumerate() {
                let desc = SamplerDesc {
                    filter,
                    address: [3; 3],
                    max_anisotropy: 1,
                    max_lod: f32::MAX,
                    ..Default::default()
                };
                unsafe { sampler_heap::write(states.cpu_base + 24 * i, &desc).unwrap() };
            }
        };
        publish([0x15, 0]);
        for (filters, expected) in [([0x15, 0], [255; 4]), ([0, 0x15], [0, 128, 0, 0])] {
            let a = CommandAllocator::new(ListType::Direct).unwrap();
            let mut l = CommandList::new(ListType::Direct).unwrap();
            l.begin(&a).unwrap();
            let fp = PlacedFootprint {
                offset: 0,
                format,
                width: 1,
                height: 2,
                depth: 1,
                row_pitch: 256,
                _pad: 0,
            };
            l.copy_texture_region(
                CopyLoc::Subresource(&tex, 0),
                [0; 3],
                CopyLoc::Footprint(&src, fp),
                None,
            )
            .unwrap();
            l.barrier();
            setup_rt_pass(&mut l, &rt, &p, &rs);
            l.set_descriptor_heaps(images.gpu_base, states.gpu_base);
            l.gfx_root.set_table(0, images.gpu_base).unwrap();
            l.gfx_root.set_table(1, states.gpu_base).unwrap();
            l.gfx.vbs[0] = (vb.gpu_va, size_of_val(&verts) as u32, 32);
            l.gfx.topology = topo::PATCHLIST_1 + 2;
            l.draw(3, 1, 0, 0).unwrap();
            copy_back_rgba(&mut l, &rb, &rt);
            l.close().unwrap();
            publish(filters);
            q.try_submit(&[&l.cb]).unwrap();
            q.wait_idle();
            assert_eq!(q.take_submission_error(), None);
            for y in 0..SIZE {
                for x in 0..SIZE {
                    assert_eq!(
                        read_rgba(&rb, x, y),
                        expected,
                        "geometry {geometry}, {filters:?}, ({x},{y})"
                    );
                }
            }
        }
    }
}
