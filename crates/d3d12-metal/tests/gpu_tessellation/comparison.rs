//! A full 32-point patch followed by an incomplete one. Depth comparisons
//! run in both hull functions and in the domain, including the visible link
//! imported by the geometry library.
use super::*;
use d3d12_metal::metal::{
    descriptor::{self, heap_kind, DescriptorHeap},
    views::Entry,
};

fn put(heap: &DescriptorHeap, slot: usize, value: Entry) {
    assert!(slot < heap.count as usize);
    // No pending submission can access this heap during these writes.
    unsafe {
        (heap.cpu_base as *mut Entry)
            .add(slot)
            .write_unaligned(value)
    };
    descriptor::bump_desc_heap_gen();
}

#[test]
#[ignore = "requires a physical Metal 4 device"]
fn full_patch_depth_comparisons() {
    assert!(ready());
    let vs = signed(include_bytes!(
        "../../../dxil-metal/tests/fixtures/tessellation/comparison.vs.dxil"
    ));
    let hs = signed(include_bytes!(
        "../../../dxil-metal/tests/fixtures/tessellation/comparison.hs.dxil"
    ));
    let ds = signed(include_bytes!(
        "../../../dxil-metal/tests/fixtures/tessellation/comparison.ds.dxil"
    ));
    let gs = signed(GS_SWIZZLE);
    let ps = signed(PS_COLOR);
    let rs = ShaderPipeline::global()
        .unwrap()
        .root_signature(&hs)
        .unwrap();
    let mut d = graphics_desc(&vs, Some(&ps), vec![DXGI_FORMAT_R8G8B8A8_UNORM], 0);
    d.input_layout.clear();
    let queue = Queue::new(ListType::Direct, "depth comparison").unwrap();
    let heap = DescriptorHeap::new(heap_kind::CBV_SRV_UAV, 3, true, "sampled depths").unwrap();
    let samplers = DescriptorHeap::new(heap_kind::SAMPLER, 1, true, "compare").unwrap();
    let views = [0.5, 0.625, 0.75].map(capture::sampled_depth);
    let (_color, color) = capture::sampled_texel([0.5; 4]);
    let compare = capture::comparison_sampler();
    let rt = rt_texture("comparison output");
    let rb = readback_buf((ROW_PITCH * SIZE) as u64, "comparison readback");
    let commands = upload_buf(&[63u32, 1, 0, 0], "one whole patch");
    let layout = IndirectLayout::new(16, &[(arg::DRAW, [0; 3])]).unwrap();
    for geometry in [false, true] {
        let p = Arc::new(
            GraphicsPipeline::new_with_tessellation(
                rs.clone(),
                &d,
                &hs,
                &ds,
                geometry.then_some(gs.as_slice()),
                "32 control points",
            )
            .unwrap(),
        );
        if ShaderPipeline::global().unwrap().policy() != CompilerPolicy::Msc {
            assert!(p.vs.producer.is_native());
        }
        for cull in [false, true] {
            for (i, (_, entry)) in views.iter().enumerate() {
                put(&heap, i, *entry);
            }
            put(&samplers, 0, compare);
            let a = CommandAllocator::new(ListType::Direct).unwrap();
            let mut l = CommandList::new(ListType::Direct).unwrap();
            l.begin(&a).unwrap();
            setup_rt_pass(&mut l, &rt, &p, &rs);
            l.set_descriptor_heaps(heap.gpu_base, samplers.gpu_base);
            l.gfx_root.set_table(0, heap.gpu_base).unwrap();
            l.gfx_root.set_table(1, samplers.gpu_base).unwrap();
            l.gfx.topology = topo::PATCHLIST_1 + 31;
            if geometry {
                l.execute_indirect(&layout, 1, commands.gpu_va, None, None)
                    .unwrap();
            } else {
                l.draw(63, 1, 0, 0).unwrap();
            }
            copy_back_rgba(&mut l, &rb, &rt);
            l.close().unwrap();

            if p.vs.producer.is_native() {
                for (i, stage) in ["Hull", "Hull", "Domain"].iter().enumerate() {
                    put(&heap, i, color);
                    let e = queue.try_submit(&[&l.cb]).unwrap_err();
                    assert!(
                        e.contains(&format!("admission for {stage}")) && e.contains("D32"),
                        "{e}"
                    );
                    put(&heap, i, views[i].1);
                }
                put(&samplers, 0, capture::sampler());
                let e = queue.try_submit(&[&l.cb]).unwrap_err();
                assert!(e.contains("sampler comparison"), "{e}");
                put(&samplers, 0, compare);
            }
            // A valid late edit to the patch-only descriptor must change
            // coverage. The reference 0.625 passes against the equal stored
            // depth and fails when that depth changes to 0.5.
            if cull {
                put(&heap, 1, views[0].1);
            }
            queue.try_submit(&[&l.cb]).unwrap();
            queue.wait_idle();
            // Points 0..=16 pass against 0.5. The domain and reversed
            // endpoints contribute green 1 and blue 1/4, respectively.
            let expected = if cull {
                [0, 0, 0, 255]
            } else if geometry {
                [64, 255, 135, 255]
            } else {
                [135, 255, 64, 255]
            };
            for y in 0..SIZE {
                for x in 0..SIZE {
                    assert_eq!(
                        read_rgba(&rb, x, y),
                        expected,
                        "GS={geometry} cull={cull} at {x},{y}"
                    );
                }
            }
        }
    }
}
