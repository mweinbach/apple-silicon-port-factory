//! Cross-check the typed array interpretation with the same original PS
//! compiled using Metal Shader Converter's --forceTextureArray option.
use super::*;
use d3d12_metal::{
    metal::{
        cmdlist::TargetView,
        descriptor::{resource_heap as srv, sampler_heap as sam},
        heap::Heap,
        pipeline::{GraphicsDesc, GraphicsPipeline},
        resource::allocation_info,
        views::SamplerDesc,
    },
    state::{BlendDesc, DepthStencilState, RasterState},
    types::{HeapDesc, Rect},
};
use objc2_metal::MTLCullMode;

const PS: &[u8] = include_bytes!("../../fixtures/heap_line.ps.dxil");

fn pipeline() -> Arc<GraphicsPipeline> {
    let rs = RootSignature::new_deferred(RootSignatureDesc::from_blob(PS).unwrap());
    let mut blend = BlendDesc::default();
    blend.RenderTarget[0].RenderTargetWriteMask = 15;
    let d = GraphicsDesc {
        vs: include_bytes!("../../fixtures/single_slice.vs.dxil"),
        ps: Some(PS),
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
        rtv_formats: vec![2, 2],
        dsv_format: 0,
        sample_count: 1,
    };
    let p = Arc::new(GraphicsPipeline::new(rs, &d, "sampled line and original array").unwrap());
    assert_eq!(p.vs.producer, ShaderProducer::NativeDxil);
    assert_eq!(p.ps.as_ref().unwrap().producer, ShaderProducer::NativeDxil);
    p
}

// Red identifies the layer. Green alternates with horizontal block and
// mip. Blue is one on just the row below center at every mip, so neither
// an edge nor either nearest row can supply the linear result of 0.5.
fn array(q: &Queue, format: u32) -> Resource {
    let d = ResourceDesc {
        Dimension: dim::TEXTURE2D,
        Width: 32,
        Height: 32,
        DepthOrArraySize: 3,
        MipLevels: 3,
        SampleCount: 1,
        Format: format,
        ..Default::default()
    };
    let h = Arc::new(
        Heap::new(
            &HeapDesc {
                SizeInBytes: allocation_info(&d).unwrap().0,
                Properties: HeapProperties {
                    Type: heap_type::DEFAULT,
                    ..Default::default()
                },
                ..Default::default()
            },
            "line source",
        )
        .unwrap(),
    );
    let r = Resource::new_placed_default(&h, 0, &d, "BC1 stripes").unwrap();
    let mut words = vec![];
    let mut copies = vec![];
    for red in [0, 16, 31] {
        for mip in 0..3 {
            let n = 32 >> mip;
            copies.push(PlacedFootprint {
                offset: 4 * words.len() as u64,
                format,
                ..footprint(n, n)
            });
            for y in 0..n / 4 {
                let base = words.len();
                for x in 0..n / 4 {
                    let green = if (x + mip) % 2 == 0 { 0 } else { 63 };
                    let rgb = (red << 11) | (green << 5);
                    words.extend([rgb | ((rgb | 31) << 16), if y == n / 8 { 0x55 } else { 0 }]);
                }
                words.resize(base + 64, 0);
            }
        }
    }
    let upload = buffer(&words);
    commands(q, |l| {
        for (sub, fp) in copies.into_iter().enumerate() {
            l.copy_texture_region(
                CopyLoc::Subresource(&r, sub as u32),
                [0; 3],
                CopyLoc::Footprint(&upload, fp),
                None,
            )
            .unwrap();
        }
    });
    r
}

pub(super) fn run(q: &Queue) {
    let p = pipeline();
    for (format, first) in [(72, 1), (72, 0), (71, 1), (71, 0)] {
        let r = array(q, format);
        let bad = texture(2, 2, 2, 0);
        let heap = srv::new(8, true, "sparse resource heap").unwrap();
        let staging = srv::new(1, false, "view source").unwrap();
        let samplers = sam::new(4, true, "sparse samplers").unwrap();
        let sampler = SamplerDesc {
            filter: 0x15,
            address: [1; 3],
            max_lod: f32::MAX,
            ..Default::default()
        };
        let staged_sampler = sam::new(1, false, "sampler source").unwrap();
        unsafe { sam::write(staged_sampler.cpu_base, &sampler).unwrap() };
        let set = |i: usize, r: &Resource, words: &[u32]| unsafe {
            srv::write_srv(staging.cpu_base, Some(r), Some(&desc(words))).unwrap();
            srv::copy(heap.cpu_base + i * 24, staging.cpu_base, 1);
        };
        let view = [format, 5, MAP, 0, 1, 2, first, 2, 0, 0];
        let mut neighbor = view;
        neighbor[6] = 1;
        neighbor[2] = 0x1642; // B, R, G, A
        let targets = [(); 2].map(|_| texture(2, 1, 1, resource_flags::ALLOW_RENDER_TARGET));
        let rb = [(); 2].map(|_| buffer(&[GUARD; 128]));
        let ib = buffer(&[0, 1, 2]);
        let alloc = CommandAllocator::new(ListType::Direct).unwrap();
        let mut l = CommandList::new(ListType::Direct).unwrap();
        l.begin(&alloc).unwrap();
        l.set_graphics_pipeline(p.clone());
        l.gfx.topology = 4;
        l.gfx.ib = Some((ib.gpu_va, 12, 42));
        l.set_render_targets(
            targets
                .iter()
                .map(|t| TargetView::rtv(t, None).unwrap())
                .collect(),
            None,
        );
        l.set_viewports_raw(&[(0., 0., 4., 2., 0., 1.)]);
        l.set_descriptor_heaps(heap.gpu_base, samplers.gpu_base);
        l.gfx_root.set_root_signature(p.rs.clone()).unwrap();
        // t0 points into the *same* slot whose direct sample needs a sibling.
        l.gfx_root.set_table(1, heap.gpu_base + 2 * 24).unwrap();
        for y in 0..2 {
            l.set_scissors(vec![Rect {
                left: 0,
                top: y,
                right: 4,
                bottom: y + 1,
            }]);
            let scale = if y == 0 { 1.0f32 / 16. } else { 1. / 8. };
            l.gfx_root
                .set_constants(
                    0,
                    0,
                    &[(2 << 16) | 5, 3 << 16, scale.to_bits(), 0.25f32.to_bits()],
                )
                .unwrap();
            if y == 0 {
                l.draw(3, 1, 0, 0).unwrap();
            } else {
                l.draw_indexed(3, 1, 0, 0, 0).unwrap();
            }
        }
        l.barrier();
        for (t, b) in targets.iter().zip(&rb) {
            l.copy_texture_region(
                CopyLoc::Footprint(b, footprint(4, 2)),
                [0; 3],
                CopyLoc::Subresource(t, 0),
                None,
            )
            .unwrap();
        }
        l.close().unwrap();
        unsafe { sam::copy(samplers.cpu_base + 3 * 24, staged_sampler.cpu_base, 1) };
        set(5, &r, &neighbor);
        set(2, &bad, &[2, 5, MAP, 0, 0, 2, 0, 2]);
        rejected(q, &l, "incompatible live view");
        set(2, &r, &view);
        let line = image(41, 8, 1, 1, 0);
        set(5, &line, &[41, 2, MAP, 0, 0, 1]);
        rejected(q, &l, "incompatible live view");
        set(5, &r, &neighbor);
        let slot = || unsafe { ((heap.cpu_base + 2 * 24) as *const Entry).read_unaligned() };
        let original = slot();
        q.try_submit(&[&l.cb]).unwrap();
        q.wait_idle();
        assert_eq!(q.take_submission_error(), None);
        assert_eq!(slot(), original);
        let red = if format == 72 { 0.231 } else { 132. / 255. };
        for (target, b) in rb.iter().enumerate() {
            for (y, row) in read::<128>(b).chunks_exact(64).enumerate() {
                for x in 0..4 {
                    let green = if y == 1 && x >= 2 { 1. } else { 0. };
                    let want = if target == 0 {
                        [if first == 0 { 0. } else { red }, green, 0.5, 1.]
                    } else {
                        [0.5, 1., if first == 0 { red } else { 1. }, 1.]
                    };
                    let got = std::array::from_fn::<_, 4, _>(|i| f32::from_bits(row[x * 4 + i]));
                    assert!(
                        got.iter().zip(want).all(|(g, w)| (g - w).abs() < 0.004),
                        "format {format} target {target} ({x},{y}): {got:?} expected {want:?}"
                    );
                }
                assert!(row[16..].iter().all(|&w| w == GUARD));
            }
        }
    }
}

#[test]
#[ignore = "requires Metal 4, native DXIL and the offline Metal compiler"]
fn direct() {
    run(&Queue::new(ListType::Direct, "direct line").unwrap());
}
