//! An implicit array lookup, with independent control over footprint, layer,
//! queried level and the two volatile descriptors. Every mip has a distinct
//! red value. Green identifies the original array slice.
use super::*;
use d3d12_metal::{
    metal::{
        cmdlist::TargetView,
        descriptor::{resource_heap as srv, sampler_heap as sam},
        pipeline::{GraphicsDesc, GraphicsPipeline},
        views::SamplerDesc,
    },
    state::{BlendDesc, DepthStencilState, RasterState},
    types::Rect,
};
use objc2_metal::MTLCullMode;

const PS: &[u8] = include_bytes!("../fixtures/view_lod.ps.dxil");

fn submit(q: &Queue, l: &CommandList) {
    q.try_submit(&[&l.cb]).unwrap();
    q.wait_idle();
    assert_eq!(q.take_submission_error(), None);
}

fn image(q: &Queue, layers: u16) -> Box<Resource> {
    let desc = ResourceDesc {
        Dimension: dim::TEXTURE2D,
        Width: 64,
        Height: 64,
        DepthOrArraySize: layers,
        MipLevels: 7,
        SampleCount: 1,
        Format: 2,
        ..Default::default()
    };
    let r = Box::new(
        Resource::new_committed_default(
            &desc,
            &HeapProperties {
                Type: heap_type::DEFAULT,
                ..Default::default()
            },
            "mip ramp",
        )
        .unwrap(),
    );
    let mut words = vec![];
    let mut copies = vec![];
    for layer in 0..u32::from(layers) {
        for mip in 0..7 {
            let n = 64 >> mip;
            let fp = PlacedFootprint {
                offset: words.len() as u64 * 4,
                row_pitch: (16 * n).max(256),
                ..footprint(n, n)
            };
            let value = [(mip as f32).to_bits(), (layer as f32).to_bits(), 0, 0];
            for _ in 0..n * fp.row_pitch / 16 {
                words.extend(value);
            }
            words.resize(words.len().next_multiple_of(128), 0);
            copies.push(fp);
        }
    }
    let upload = buffer(&words);
    let alloc = CommandAllocator::new(ListType::Direct).unwrap();
    let mut l = CommandList::new(ListType::Direct).unwrap();
    l.begin(&alloc).unwrap();
    for (i, fp) in copies.into_iter().enumerate() {
        l.copy_texture_region(
            CopyLoc::Subresource(&r, i as u32),
            [0; 3],
            CopyLoc::Footprint(&upload, fp),
            None,
        )
        .unwrap();
    }
    l.close().unwrap();
    submit(q, &l);
    r
}

fn pipeline(ps: &[u8]) -> Arc<GraphicsPipeline> {
    let rs = signature(
        vec![
            Param::Constants {
                shader_register: 0,
                register_space: 0,
                num_32bit_values: 4,
            },
            Param::DescriptorTable(vec![range(Class::Srv, 0, 0, 1, 0)]),
            Param::DescriptorTable(vec![range(Class::Sampler, 5, 0, 1, 5)]),
        ],
        vec![],
    );
    let mut blend = BlendDesc::default();
    blend.RenderTarget[0].RenderTargetWriteMask = 15;
    let desc = GraphicsDesc {
        vs: include_bytes!("../fixtures/single_slice.vs.dxil"),
        ps: Some(ps),
        blend,
        sample_mask: u32::MAX,
        raster: RasterState {
            cull: MTLCullMode::None,
            ..Default::default()
        },
        depth_stencil: DepthStencilState::default(),
        input_layout: vec![],
        strip_cut: 0,
        topology_type: 3,
        rtv_formats: vec![2],
        dsv_format: 0,
        sample_count: 1,
    };
    Arc::new(GraphicsPipeline::new(rs, &desc, "array minimum").unwrap())
}

fn state() -> SamplerDesc {
    SamplerDesc {
        filter: 0x55,
        address: [3, 3, 1],
        mip_lod_bias: -0.5,
        max_anisotropy: 8,
        comparison: 1,
        min_lod: -f32::MAX,
        max_lod: f32::MAX,
        ..Default::default()
    }
}

pub(super) fn run(q: &Queue) {
    let two = image(q, 2);
    let one = image(q, 1);
    let target = Box::new(texture(2, 1, 1, resource_flags::ALLOW_RENDER_TARGET));
    let out = buffer(&[GUARD; 128]);
    let heap = srv::new(1, true, "array").unwrap();
    let cpu = srv::new(1, false, "staging").unwrap();
    let samplers = sam::new(6, true, "sampler with holes").unwrap();
    let address = samplers.cpu_base + 5 * 24;
    let set = |r: &Resource, words: &[u32]| unsafe {
        srv::write_srv(cpu.cpu_base, Some(r), Some(&desc(words))).unwrap();
        srv::copy(heap.cpu_base, cpu.cpu_base, 1);
    };
    let array = |floor: f32| [2, 5, 0x1688, 0, 0, 7, 0, 2, 0, floor.to_bits()];
    let p = pipeline(PS);
    assert_eq!(p.ps.as_ref().unwrap().producer, ShaderProducer::NativeDxil);
    let alloc = CommandAllocator::new(ListType::Direct).unwrap();
    let record = |scale: f32, query| {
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
        l.set_descriptor_heaps(heap.gpu_base, samplers.gpu_base);
        l.gfx_root.set_root_signature(p.rs.clone()).unwrap();
        l.gfx_root
            .set_constants(
                0,
                0,
                &[scale.to_bits(), scale.to_bits(), 1f32.to_bits(), query],
            )
            .unwrap();
        l.gfx_root.set_table(1, heap.gpu_base).unwrap();
        l.gfx_root.set_table(2, samplers.gpu_base).unwrap();
        l.draw(3, 1, 0, 0).unwrap();
        l.barrier();
        l.copy_texture_region(
            CopyLoc::Footprint(&out, footprint(4, 2)),
            [0; 3],
            CopyLoc::Subresource(&target, 0),
            None,
        )
        .unwrap();
        l.close().unwrap();
        l
    };
    let check = |l: &CommandList, expected: [f32; 4]| {
        let bytes = |p: usize| unsafe { (p as *const Entry).read_unaligned() };
        let before = (bytes(heap.cpu_base), bytes(address));
        submit(q, l);
        assert_eq!((bytes(heap.cpu_base), bytes(address)), before);
        for row in read::<128>(&out).chunks_exact(64) {
            for pixel in row[..16].chunks_exact(4) {
                assert_eq!(pixel, expected.map(f32::to_bits), "expected {expected:?}");
            }
            assert_eq!(row[16..], [GUARD; 48]);
        }
    };

    unsafe { sam::write(address, &state()).unwrap() };
    set(&two, &array(0.));
    check(&record(1. / 64., 4), [0., 1., 4., 7.]);
    let late = record(1. / 64., 4);
    set(&two, &array(4.));
    check(&late, [4., 1., 4., 7.]);
    // LOD 5 plus the sampler bias, above the floor. Both mips contribute.
    check(&record(0.5, 4), [4.5, 1., 4., 7.]);
    let retry = record(1. / 64., 2);
    for floor in [3.5, 7., f32::NAN] {
        set(&two, &array(floor));
        rejected(q, &retry, "ResourceMinLODClamp");
        assert_eq!(read::<128>(&out), [GUARD; 128]);
    }
    set(&two, &[2, 5, 0x1688, 0, 2, 4, 1, 1, 0, 4f32.to_bits()]);
    check(&retry, [4., 1., 4., 4.]);
    set(&one, &[2, 4, 0x1688, 0, 0, 7, 0, 4f32.to_bits()]);
    check(&record(1. / 64., 4), [4., 0., 4., 7.]);
}

#[test]
#[ignore = "focused native draws on Metal 4"]
fn physical() {
    let q = Queue::new(ListType::Direct, "resource minimum").unwrap();
    run(&q);
    converters::assert_no_converters();
    let p = ShaderPipeline::global().unwrap();
    let stats = p.stats();
    eprintln!(
        "namespace {} conversions {} disk hits {}",
        p.converter_fingerprint(),
        stats.compiles,
        stats.disk_hits
    );
    if env::var("PORT_SHADER_BACKEND").as_deref() == Ok("cache-only") {
        assert_eq!(stats.compiles, 0);
        assert!(stats.disk_hits > 0);
    }
}
