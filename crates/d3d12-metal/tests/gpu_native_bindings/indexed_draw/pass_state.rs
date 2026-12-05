use super::*;
use d3d12_metal::state::blend;

const D32: u32 = 40;

fn pipeline(
    rs: Arc<RootSignature>,
    ps: &[u8],
    rtv_formats: Vec<u32>,
    blend: BlendDesc,
) -> Arc<GraphicsPipeline> {
    let desc = GraphicsDesc {
        vs: VS,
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
        rtv_formats,
        dsv_format: D32,
        sample_count: 1,
    };
    let p = GraphicsPipeline::new(rs, &desc, "native pass ordering").unwrap();
    assert_eq!(p.vs.producer, ShaderProducer::NativeDxil);
    assert_eq!(p.ps.as_ref().unwrap().producer, ShaderProducer::NativeDxil);
    Arc::new(p)
}

pub(super) fn run(q: &Queue, f: &Draw) {
    let depth = texture(D32, 1, 1, resource_flags::ALLOW_DEPTH_STENCIL);
    let dsv = TargetView::dsv(&depth, None).unwrap();
    let rtv = TargetView::rtv(&f.target, None).unwrap();
    let mut blend = BlendDesc::default();
    let color = &mut blend.RenderTarget[0];
    color.BlendEnable = 1;
    color.RenderTargetWriteMask = 15;
    color.SrcBlend = blend::BLEND_FACTOR;
    color.SrcBlendAlpha = blend::BLEND_FACTOR;
    color.DestBlend = blend::ONE;
    color.DestBlendAlpha = blend::ONE;
    color.BlendOp = 1;
    color.BlendOpAlpha = 1;
    let p = pipeline(f.rs.clone(), PS, vec![2], blend);
    f.write(TILE + 32, Some(&f.a), mip(1));

    // The first two layers add a quarter and a half of the same source
    // to the clear. The third fails LESS against the second layer.
    for split in [false, true] {
        let mut l = f.begin(false, 4, WORDS);
        unsafe { l.clear_dsv(&dsv, true, 1., false, 0, &[]).unwrap() };
        l.set_render_targets(vec![rtv], Some(dsv));
        l.set_graphics_pipeline(p.clone());
        let before = draw_passes();
        for (far, factor) in [(1., 0.25), (0.5, 0.5), (0.75, 1.)] {
            if split && far != 1. {
                l.barrier();
            }
            l.set_viewports_raw(&[(0., 0., 4., 2., 0., far)]);
            l.gfx.blend_factor = [factor; 4];
            l.draw(3, 1, 0, 0).unwrap();
        }
        check_passes(before, 3, split);
        f.submit(q, f.end(l), [7, 8], None, None);
        let a = [7.25, -1., 7.25, 0.5];
        let b = [7.25, -1., 15.5, 0.5];
        f.expect([a, a, b, b]);
    }
    f.write(TILE + 32, Some(&f.b), mip(1));
    writes(q, f, dsv);
}

// Each fragment stores a unique word before discard. Even with disjoint
// destinations the draw-time shader contract includes a UAV write.
fn writes(q: &Queue, f: &Draw, dsv: TargetView) {
    let rs = signature(
        vec![
            Param::Constants {
                shader_register: 0,
                register_space: 0,
                num_32bit_values: 4,
            },
            root(RootDescriptorKind::Srv, 0),
            root(RootDescriptorKind::Uav, 0),
        ],
        vec![],
    );
    let mut ps = include_bytes!("../../fixtures/export_effects.ps.dxil").to_vec();
    dxil_metal::dxbc::sign_container(&mut ps).unwrap();
    let p = pipeline(rs.clone(), &ps, vec![], BlendDesc::default());
    let logs = [buffer(&[GUARD; 16]), buffer(&[GUARD; 16])];
    let mut l = f.begin(false, 4, WORDS);
    unsafe { l.clear_dsv(&dsv, true, 1., false, 0, &[]).unwrap() };
    l.set_render_targets(vec![], Some(dsv));
    l.set_graphics_pipeline(p);
    l.gfx_root.set_root_signature(rs).unwrap();
    l.gfx_root.set_constants(0, 0, &WORDS).unwrap();
    l.gfx_root.set_descriptor(1, f.jobs.gpu_va).unwrap();
    let before = draw_passes();
    for log in &logs {
        l.gfx_root.set_descriptor(2, log.gpu_va).unwrap();
        l.draw(3, 1, 0, 0).unwrap();
    }
    check_passes(before, 2, true);
    f.submit(q, f.end(l), [7, 8], None, None);
    for log in &logs {
        for (i, word) in read::<16>(log).into_iter().enumerate() {
            assert_eq!(word, if i % 8 < 4 { 100 + i as u32 } else { GUARD });
        }
    }
}
