//! Guarded readbacks for simultaneous depth testing and shader access.
use super::*;
use d3d12_metal::mesh::{MeshDesc, MeshPipeline};

const SAMPLE: u32 = 0x20 | 0x80; // DEPTH_READ | PIXEL_SHADER_RESOURCE

pub(super) fn readback() -> Resource {
    let r = Resource::new_committed_default(
        &ResourceDesc {
            Dimension: dim::BUFFER,
            Width: 512,
            Height: 1,
            DepthOrArraySize: 1,
            MipLevels: 1,
            SampleCount: 1,
            Layout: 1,
            ..Default::default()
        },
        &HeapProperties {
            Type: heap_type::READBACK,
            ..Default::default()
        },
        "guarded readback",
    )
    .unwrap();
    write(&r, &[GUARD; 128]);
    r
}

#[test]
#[ignore = "requires native shaders and a physical Metal 4 device"]
fn placed_depth() {
    let q = Queue::new(ListType::Direct, "placed depth").unwrap();
    super::run(&q);
    assert_eq!(q.take_submission_error(), None);
    converters::assert_no_converters();
}

fn pipeline(rs: &Arc<RootSignature>, write: bool) -> Arc<MeshPipeline> {
    let mut blend = BlendDesc::default();
    blend.RenderTarget[0].RenderTargetWriteMask = 15;
    let d = MeshDesc {
        amplification: None,
        mesh: include_bytes!("../../fixtures/mesh_depth.ms.dxil"),
        pixel: Some(include_bytes!("../../fixtures/placed_stencil.read.ps.dxil")),
        blend,
        sample_mask: u32::MAX,
        raster: RasterState {
            cull: MTLCullMode::None,
            ..Default::default()
        },
        depth_stencil: DepthStencilState {
            depth_compare: MTLCompareFunction::LessEqual,
            depth_write: write,
            ..Default::default()
        },
        rtv_formats: vec![2],
        dsv_format: 40,
        sample_count: 1,
    };
    let p = Arc::new(MeshPipeline::new(rs.clone(), &d, "depth test").unwrap());
    assert_eq!(p.mesh.producer, ShaderProducer::NativeDxil);
    assert_eq!(
        p.pixel.as_ref().unwrap().producer,
        ShaderProducer::NativeDxil
    );
    p
}

#[test]
#[ignore = "requires native shaders and a physical Metal 4 device"]
fn mesh_depth() {
    // Switch only the depth write mask. The fragment load and the second
    // draw's depth test must both see the first draw's writes.
    let q = Queue::new(ListType::Direct, "mesh depth").unwrap();
    let rs = signature(
        vec![
            Param::Constants {
                shader_register: 0,
                register_space: 0,
                num_32bit_values: 1,
            },
            Param::DescriptorTable(vec![range(Class::Srv, 1, 0, 1, 0)]),
        ],
        vec![],
    );
    let (reader, writer) = (pipeline(&rs, false), pipeline(&rs, true));
    let desc32 = ResourceDesc {
        Dimension: dim::TEXTURE2D,
        Width: 8,
        Height: 2,
        DepthOrArraySize: 1,
        MipLevels: 1,
        Format: 39,
        SampleCount: 1,
        Flags: resource_flags::ALLOW_DEPTH_STENCIL,
        ..Default::default()
    };
    let make = || {
        Resource::new_committed_default(
            &desc32,
            &HeapProperties {
                Type: heap_type::DEFAULT,
                ..Default::default()
            },
            "depth",
        )
        .unwrap()
    };
    let (depth, other) = (make(), make());
    let target = color_target(desc32);
    let rtv = TargetView::rtv(&target, None).unwrap();
    let dsv = |r: &Resource, flags| TargetView::dsv(r, Some(&[40, 3, flags, 0, 0, 0])).unwrap();
    let heap = tracked::new(2, true, "late depth").unwrap();
    let bind = |i, r: &Resource, fmt| unsafe {
        tracked::write_srv(
            heap.cpu_base + i * STEP,
            Some(r),
            Some(&desc(&[fmt, 4, 0x1688, 0, 0, 1, 0, 0])),
        )
        .unwrap();
    };
    let alloc = CommandAllocator::new(ListType::Direct).unwrap();
    let layout = IndirectLayout::new(
        16,
        &[(arg::CONSTANT, [0, 0, 1]), (arg::DISPATCH_MESH, [0; 3])],
    )
    .unwrap();
    let args = buffer_with_flags(&[0, 1, 1, 1, 1], 0);
    let colors = readback();
    let depths = readback();
    let record = |view, indirect, z: f32| {
        let mut list = begin(&alloc, heap.gpu_base, &rs, rtv, dsv(&depth, 0));
        list.barrier_list(&[
            transition(&depth, 0, DS_WRITE),
            transition(&other, 0, DS_WRITE),
            transition(&target, 0, 4),
        ]);
        unsafe {
            list.clear_dsv(&dsv(&depth, 0), true, 0.875, false, 0, &[])
                .unwrap();
            list.clear_dsv(&dsv(&other, 0), true, 0.125, false, 0, &[])
                .unwrap();
            list.clear_rtv(&rtv, [-1.; 4], &[]).unwrap();
        }
        list.barrier_list(&[transition(&other, DS_WRITE, 0x80)]);
        list.set_mesh_pipeline(writer.clone());
        list.set_scissors(vec![scissor(4)]);
        list.gfx_root.set_table(1, heap.gpu_base).unwrap();
        list.gfx_root
            .set_constants(0, 0, &[0.5f32.to_bits()])
            .unwrap();
        list.dispatch_mesh(1, 1, 1).unwrap();

        list.barrier_list(&[transition(&depth, DS_WRITE, SAMPLE)]);
        list.set_render_targets(vec![rtv], Some(view));
        list.set_mesh_pipeline(reader.clone());
        list.set_scissors(vec![scissor(8)]);
        list.gfx_root
            .set_table(1, heap.gpu_base + STEP as u64)
            .unwrap();
        let root = if indirect { 1.0 } else { z };
        list.gfx_root
            .set_constants(0, 0, &[root.to_bits()])
            .unwrap();
        if indirect {
            list.execute_indirect(&layout, 1, args.gpu_va, None, Some(args.gpu_va + 16))
                .unwrap();
        } else {
            list.dispatch_mesh(1, 1, 1).unwrap();
        }
        // A later binding cannot turn the recorded test back into a write.
        list.set_mesh_pipeline(writer.clone());
        read_color(&mut list, &target, &colors);
        list.barrier_list(&[transition(&depth, SAMPLE, 0x800)]);
        list.copy_texture_region(
            CopyLoc::Footprint(
                &depths,
                PlacedFootprint {
                    format: 40,
                    ..footprint(8, 2)
                },
            ),
            [0; 3],
            CopyLoc::Subresource(&depth, 0),
            None,
        )
        .unwrap();
        list.barrier_list(&[
            transition(&depth, 0x800, 0),
            transition(&other, 0x80, 0),
            transition(&target, 4, 0),
        ]);
        list.close().unwrap();
        list
    };

    // Even a view that normalized to mip zero needs the original DSV proof.
    bind(0, &other, 41);
    bind(1, &depth, 41);
    for flags in [0, 1] {
        let invalid = TargetView::dsv(&depth, Some(&[40, 3, flags, 65536, 0, 0])).unwrap();
        rejected(
            &q,
            &record(invalid, false, 0.5),
            "incompatible overlapping texture",
        );
    }
    let mut invalid = begin(&alloc, heap.gpu_base, &rs, rtv, dsv(&depth, 1));
    invalid.set_mesh_pipeline(writer.clone());
    invalid.gfx_root.set_table(1, heap.gpu_base).unwrap();
    invalid.gfx_root.set_constants(0, 0, &[0]).unwrap();
    assert!(invalid
        .dispatch_mesh(1, 1, 1)
        .unwrap_err()
        .contains("enabled depth writes"));
    invalid.close().unwrap();

    for flags in [0, 1] {
        for indirect in [false, true] {
            for z in [0.5f32, 0.75] {
                write(&colors, &[GUARD; 128]);
                write(&depths, &[GUARD; 128]);
                // At recording the count suppresses all work and the
                // argument fails both depth tests. Change both after Close.
                write(&args, &[1.0f32.to_bits(), 1, 1, 1, 0]);
                let list = record(dsv(&depth, flags), indirect, z);
                write(&args, &[z.to_bits(), 1, 1, 1, 1]);
                // A late SRV on the writer still conflicts. So does an SRV
                // of the color target on the depth reader. Repair the same list.
                bind(0, &depth, 41);
                rejected(&q, &list, "incompatible overlapping texture");
                bind(0, &other, 41);
                bind(1, &target, 2);
                rejected(&q, &list, "incompatible overlapping texture");
                assert_eq!(read::<128>(&colors), [GUARD; 128]);
                assert_eq!(read::<128>(&depths), [GUARD; 128]);
                bind(1, &depth, 41);
                q.try_submit(&[&list.cb]).unwrap();
                q.wait_idle();
                assert_eq!(q.take_submission_error(), None);
                // Equal passes on the left. A greater value must retain
                // the writer's color there. The right half always passes.
                let left = if z == 0.5 { 0.5f32 } else { 0.125 };
                for row in read::<128>(&colors).chunks_exact(64) {
                    assert_eq!(row[..16], [left, 3., 5., 7.].map(f32::to_bits).repeat(4));
                    assert_eq!(
                        row[16..32],
                        [0.875f32, 3., 5., 7.].map(f32::to_bits).repeat(4)
                    );
                    assert_eq!(row[32..], [GUARD; 32]);
                }
                for row in read::<128>(&depths).chunks_exact(64) {
                    assert_eq!(row[..4], [0.5f32.to_bits(); 4]);
                    assert_eq!(row[4..8], [0.875f32.to_bits(); 4]);
                    assert_eq!(row[8..], [GUARD; 56]);
                }
            }
        }
    }
    let shaders = ShaderPipeline::global().unwrap();
    let stats = shaders.stats();
    if shaders.backend() == dxil_metal::BackendKind::CacheOnly {
        assert_eq!(stats.compiles, 0);
        assert!(stats.disk_hits >= 2);
    }
    eprintln!("mesh depth passed 8 readbacks, rejected writer and color aliases, {stats:?}");
    converters::assert_no_converters();
}
