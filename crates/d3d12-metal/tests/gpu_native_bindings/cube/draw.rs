//! The vertex stage samples a cube and an array. The fragment stage
//! shares one of those slots and reads a neighbor of the same kind.
use super::*;
use d3d12_metal::{
    metal::{
        cmdlist::TargetView,
        pipeline::{GraphicsDesc, GraphicsPipeline},
    },
    state::{BlendDesc, RasterState},
    types::Rect,
};
use objc2_metal::MTLCullMode;

enum Case {
    CubeNeighbor,
    ArrayNeighbor,
    VertexConflict,
    FragmentConflict,
}

fn pipeline(case: Case, native: bool) -> Arc<GraphicsPipeline> {
    let vertex_alias = matches!(case, Case::VertexConflict);
    let neighbor = if matches!(case, Case::FragmentConflict) {
        1
    } else {
        4
    };
    let ps: &[u8] = match case {
        Case::CubeNeighbor | Case::VertexConflict => {
            include_bytes!("../../fixtures/single_cube.ps.dxil")
        }
        Case::ArrayNeighbor | Case::FragmentConflict => {
            include_bytes!("../../fixtures/single_cube_array.ps.dxil")
        }
    };
    let mut rows = vec![
        range(Class::Srv, 0, 0, 1, 1),
        range(Class::Srv, 2, 0, 1, neighbor),
    ];
    if vertex_alias {
        rows.push(range(Class::Srv, 1, 0, 1, 1));
    }
    let mut params = vec![
        Param::Constants {
            shader_register: 0,
            register_space: 0,
            num_32bit_values: 1,
        },
        Param::DescriptorTable(rows),
    ];
    if !vertex_alias {
        params.push(Param::DescriptorTable(vec![range(Class::Srv, 1, 0, 1, 0)]));
    }
    let rs = signature(
        params,
        vec![StaticSampler {
            filter: 0,
            address_u: 3,
            address_v: 3,
            address_w: 3,
            ..Default::default()
        }],
    );
    let mut blend = BlendDesc::default();
    blend.RenderTarget[0].RenderTargetWriteMask = 15;
    let d = GraphicsDesc {
        vs: include_bytes!("../../fixtures/single_cube.vs.dxil"),
        ps: Some(ps),
        blend,
        sample_mask: u32::MAX,
        raster: RasterState {
            cull: MTLCullMode::None,
            ..Default::default()
        },
        depth_stencil: Default::default(),
        input_layout: vec![],
        strip_cut: 0,
        topology_type: 3,
        rtv_formats: vec![3],
        dsv_format: 0,
        sample_count: 1,
    };
    let p = Arc::new(GraphicsPipeline::new(rs, &d, "cube draw").unwrap());
    for s in [&p.vs, p.ps.as_ref().unwrap()] {
        assert_eq!(s.producer == ShaderProducer::NativeDxil, native);
    }
    p
}

pub(super) fn run(q: &Queue, native: bool) {
    let p = pipeline(Case::CubeNeighbor, native);
    let array = pipeline(Case::ArrayNeighbor, native);
    let cubes = image(q);
    let target = texture(3, 1, 1, resource_flags::ALLOW_RENDER_TARGET);
    let out = buffer(&[GUARD; 128]);
    let heap = tracked::new(5, true, "cube draw tables").unwrap();
    let set = |i: usize, w| unsafe {
        tracked::write_srv(heap.cpu_base + i * 24, Some(&cubes), Some(&desc(w))).unwrap();
    };
    set(0, ARRAY);
    set(4, CUBE);
    let alloc = CommandAllocator::new(ListType::Direct).unwrap();
    let args = buffer(&[3, 3, 1, 0, 0]);
    let record = |p: &Arc<GraphicsPipeline>, same: bool, indirect: bool| {
        write(&out, &[GUARD; 128]);
        let mut l = CommandList::new(ListType::Direct).unwrap();
        l.begin(&alloc).unwrap();
        l.set_graphics_pipeline(p.clone());
        l.gfx.topology = 4;
        l.set_render_targets(vec![TargetView::rtv(&target, None).unwrap()], None);
        l.set_viewports_raw(&[(0., 0., 4., 2., 0., 1.)]);
        l.set_scissors(vec![Rect {
            left: 0,
            top: 0,
            right: 4,
            bottom: 2,
        }]);
        l.set_descriptor_heaps(heap.gpu_base, 0);
        l.gfx_root.set_root_signature(p.rs.clone()).unwrap();
        l.gfx_root.set_constants(0, 0, &[1]).unwrap();
        l.gfx_root.set_table(1, heap.gpu_base).unwrap();
        if p.rs.desc().parameters.len() == 3 {
            l.gfx_root
                .set_table(2, heap.gpu_base + if same { 24 } else { 0 })
                .unwrap();
        }
        if indirect {
            let layout =
                IndirectLayout::new(20, &[(arg::CONSTANT, [0, 0, 1]), (arg::DRAW, [0; 3])])
                    .unwrap();
            l.execute_indirect(&layout, 1, args.gpu_va, None, None)
                .unwrap();
        } else {
            l.draw(3, 1, 0, 0).unwrap();
        }
        l.barrier();
        l.copy_texture_region(
            CopyLoc::Footprint(
                &out,
                PlacedFootprint {
                    format: 3,
                    ..footprint(4, 2)
                },
            ),
            [0; 3],
            CopyLoc::Subresource(&target, 0),
            None,
        )
        .unwrap();
        l.close().unwrap();
        l
    };
    let shared = native.then(|| pipeline(Case::VertexConflict, native));
    let fragment = native.then(|| pipeline(Case::FragmentConflict, native));
    for indirect in [false, true] {
        let mip = if indirect { 3 } else { 1 };
        let check = |l: &CommandList, shifted: bool| {
            let entries = || {
                [0, 1, 4]
                    .map(|i| unsafe { ((heap.cpu_base + 24 * i) as *const Entry).read_unaligned() })
            };
            let before = entries();
            submit(q, l);
            assert_eq!(entries(), before);
            let offset = mip + if shifted { 37 } else { 0 };
            let pixels = [
                expected(24 + offset, shifted),
                expected(6 + offset, shifted),
                expected(30 + offset, shifted),
                expected(12 + mip, false),
            ];
            for row in read::<128>(&out).chunks_exact(64) {
                assert_eq!(&row[..16], pixels.as_flattened());
                assert!(row[16..].iter().all(|&v| v == GUARD));
            }
        };
        set(1, CUBE);
        check(&record(&p, false, indirect), false);
        set(4, ARRAY);
        check(&record(&array, false, indirect), false);
        set(4, CUBE);
        let (Some(shared), Some(fragment)) = (&shared, &fragment) else {
            continue;
        };
        // Project both array accesses. A conflicting fragment reader of
        // the vertex cube slot has no separate root in which to do this.
        check(&record(&array, true, indirect), false);
        rejected(
            q,
            &record(fragment, false, indirect),
            "requires the original cube slot",
        );
        // The vertex array sample projects the cube in the second root.
        // Both ordinary cube readers must still see the guest descriptor.
        check(&record(&p, true, indirect), false);
        rejected(
            q,
            &record(shared, true, indirect),
            "requires the original cube slot",
        );
        let l = record(&p, true, indirect);
        set(1, ARRAY);
        check(&l, false);
        let l = record(&p, true, indirect);
        set(1, &[95, 10, 0x1688, 0, 0, 6, 0, 2]);
        rejected(q, &l, "incompatible live view");
        set(1, SHIFTED);
        descriptor::bump_desc_heap_range(heap.cpu_base + 24, 24);
        rejected(q, &l, "incompatible live view");
        set(1, SHIFTED);
        set(4, &[95, 5, 0x1688, 0, 0, 6, 0, 6]);
        rejected(q, &l, "Srv2 space 0");
        assert_eq!(read::<128>(&out), [GUARD; 128]);
        set(4, CUBE);
        check(&l, true);
        rejected(
            q,
            &record(shared, true, indirect),
            "requires the original cube-array slot",
        );
    }
}
