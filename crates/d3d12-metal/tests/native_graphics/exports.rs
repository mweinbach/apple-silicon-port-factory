//! One original PS under different output mergers. Check every stored bit,
//! including discarded pixels, physical padding and a wholly undeclared target.
use super::*;
use d3d12_metal::{metal::cmdlist::Barrier, state::blend};
use dxil_metal::{
    FragmentComponent as C, FragmentDepth, FragmentTarget, RootDescriptor, RootDescriptorKind,
};

const RGBA16_FLOAT: u32 = 10;
const R32_FLOAT: u32 = 41;
const D32_FLOAT: u32 = 40;
const A8_UNORM: u32 = 65;
const PROBE: [u32; 4] = [0x8000_0000, 0x7f80_0000, 0x7fc1_2345, 0xbfc0_0000];

#[derive(Clone, Copy)]
enum Case {
    Add,
    Max,
    Alpha,
    DepthOnly,
    ReferenceBits,
    Effects,
}

pub(super) fn capture(dir: &Path, vs: &[u8], ps: &[u8], native: bool) {
    use dxil_metal::manifest::{Manifest, ManifestWriter};
    let pipeline = ShaderPipeline::global().unwrap();
    let dir = dir.join("stage-requests");
    pipeline.set_manifest(Some(Arc::new(ManifestWriter::open(&dir).unwrap())));
    let rs = root();
    let mut d = desc(vs, ps);
    let mut expected = std::collections::HashSet::new();
    for mask in [15, 1] {
        d.blend.RenderTarget[0].RenderTargetWriteMask = mask;
        let p = GraphicsPipeline::new_with_pso_opts(rs.clone(), &d, "capture", true, true, false)
            .unwrap();
        let opts = if native {
            d3d12_metal::metal::pipeline::portable_pixel_options(
                &d.blend,
                &d.rtv_formats,
                d.sample_count,
                d.sample_mask,
            )
            .unwrap()
        } else {
            // The historical all-float MSC request uses the unextended defaults.
            CompileOptions::default()
        };
        let req = CompileRequest::new(ps, Some(&rs), &opts).stage(ShaderStage::Fragment);
        assert_eq!(p.ps.as_ref().unwrap().key, req.cache_key(pipeline.converter_fingerprint()));
        expected.insert(req.cache_key(""));
    }
    pipeline.set_manifest(None);
    assert_eq!(expected.len(), if native { 2 } else { 1 });
    for e in Manifest::load_strict(&dir).unwrap().entries {
        if e.expected_stage == Some(ShaderStage::Fragment) {
            assert_eq!(e.options.native_fragment.is_some(), native);
            assert!(expected.remove(&e.key));
        }
    }
    assert!(expected.is_empty());
}

pub(super) fn reference_bits(vs: &[u8]) {
    let ps = signed(include_bytes!("../fixtures/export_bits.ps.dxil"));
    let mut d = desc(vs, &ps);
    d.rtv_formats = vec![R32_UINT];
    let p = GraphicsPipeline::new_with_pso_opts(root(), &d, "reference bitcast", true, true, false)
        .unwrap();
    assert_eq!(p.vs.producer, ShaderProducer::Msc);
    assert_eq!(p.ps.as_ref().unwrap().producer, ShaderProducer::Msc);
    draw_and_compare(Arc::new(p), Case::ReferenceBits);
    eprintln!("reference integer export preserved -0, infinity, NaN payload and -1.5");
}

pub(super) fn run(dir: &Path, replay: bool, vs: &[u8]) {
    let ps = signed(include_bytes!("../fixtures/exports.ps.dxil"));
    let mut d = desc(vs, &ps);
    d.dsv_format = D32_FLOAT;
    d.blend.IndependentBlendEnable = 1;
    d.rtv_formats = vec![RGBA16_FLOAT, 0, R32_UINT, RGBA32_FLOAT];
    let a = &mut d.blend.RenderTarget[0];
    a.BlendEnable = 1;
    a.SrcBlend = blend::ONE;
    a.DestBlend = blend::ONE;
    a.BlendOp = 1;
    a.SrcBlendAlpha = blend::ONE;
    a.DestBlendAlpha = blend::ZERO;
    a.BlendOpAlpha = 1;
    a.RenderTargetWriteMask = 7;
    d.blend.RenderTarget[2].RenderTargetWriteMask = 1;
    d.blend.RenderTarget[3].RenderTargetWriteMask = 15;

    let mut keys = std::collections::HashSet::new();
    let mut check = |name: &str, case, d: &GraphicsDesc<'_>, fields: &[(usize, C, u8, u8)]| {
        let p = GraphicsPipeline::new_with_pso_opts(root(), d, name, true, true, false).unwrap();
        let ps = p.ps.as_ref().expect("the PS still controls discard and depth");
        assert_eq!(ps.producer, ShaderProducer::NativeDxil);
        assert!(keys.insert(ps.key), "aliased specialized PS in {name}");
        let mut colors = [None; 8];
        for &(index, component, mask, width) in fields {
            colors[index] = Some(FragmentTarget { component, mask, width });
        }
        let StageInfo::LinkedFragment { outputs, discards } = ps.reflection.info else {
            panic!("missing exact pixel reflection")
        };
        assert!(discards && !outputs.coverage);
        assert_eq!(outputs.depth, FragmentDepth::Any);
        assert_eq!(outputs.colors, colors);
        draw_and_compare(Arc::new(p), case);
        if !replay {
            archive_round_trip(&dir.join(name), d);
        }
        eprintln!("{name} matched the per-pixel CPU output and depth");
    };

    check("rgb-add", Case::Add, &d, &[(0, C::Float, 7, 4), (2, C::Uint, 1, 1)]);
    let strict = ShaderPipeline::global().unwrap().policy() == CompilerPolicy::Native;
    if strict {
        d.blend.RenderTarget[0].RenderTargetWriteMask = 15;
        rejection(&d, "needs lanes");
    }
    d.blend.RenderTarget[0].DestBlend = blend::INV_SRC_ALPHA;
    d.blend.RenderTarget[0].RenderTargetWriteMask = 5;
    if strict {
        rejection(&d, "needs lanes");
    }
    // MAX ignores the source-alpha factor. Red and blue survive, green and
    // alpha must retain the clear value even though green was declared.
    d.blend.RenderTarget[0].BlendOp = 5;
    check("masked-max", Case::Max, &d, &[(0, C::Float, 5, 4), (2, C::Uint, 1, 1)]);

    // Broadcast blend over an empty slot, a single-channel target which reads
    // masked source alpha, and an undeclared integer attachment.
    d.blend.IndependentBlendEnable = 0;
    d.blend.RenderTarget[0].BlendOp = 1;
    d.blend.RenderTarget[0].SrcBlend = blend::SRC_ALPHA;
    d.rtv_formats = vec![0, R32_FLOAT, 0, R32_UINT];
    check("alpha-factor", Case::Alpha, &d, &[(1, C::Float, 9, 4)]);
    d.rtv_formats = vec![RGBA16_FLOAT];
    d.blend.RenderTarget[0].RenderTargetWriteMask = 0;
    check("masked", Case::DepthOnly, &d, &[]);
    d.rtv_formats.clear();
    check("unbound", Case::DepthOnly, &d, &[]);

    // A single component need not be red. Read the physical alpha byte.
    d.rtv_formats = vec![0, A8_UNORM];
    d.blend.RenderTarget[0].BlendEnable = 0;
    d.blend.RenderTarget[0].RenderTargetWriteMask = 8;
    check("alpha-only", Case::Alpha, &d, &[(1, C::Float, 8, 4)]);
    effects(vs);
}

fn effects(vs: &[u8]) {
    let ps = signed(include_bytes!("../fixtures/export_effects.ps.dxil"));
    let mut d = desc(vs, &ps);
    d.dsv_format = D32_FLOAT;
    d.rtv_formats.clear();
    let mut rs = root().desc().clone();
    rs.parameters.push(RootParameter {
        visibility: 5,
        kind: RootParameterKind::Descriptor(
            RootDescriptorKind::Uav,
            RootDescriptor { shader_register: 0, register_space: 0, flags: 0 },
        ),
    });
    let p = GraphicsPipeline::new_with_pso_opts(
        RootSignature::new_deferred(rs),
        &d,
        "discard and buffer writes",
        true,
        true,
        false,
    )
    .unwrap();
    let ps = p.ps.as_ref().unwrap();
    assert_eq!(ps.producer, ShaderProducer::NativeDxil);
    assert_eq!(
        ps.reflection.info,
        StageInfo::LinkedFragment { outputs: Default::default(), discards: true }
    );
    draw_and_compare(Arc::new(p), Case::Effects);
    eprintln!("void fragment preserved pre-discard stores and suppressed subsequent stores");
}

fn draw_and_compare(p: Arc<GraphicsPipeline>, case: Case) {
    let mut vertices = Vec::new();
    for [x, y] in [[-1f32, -1.], [3., -1.], [-1., 3.]] {
        vertices.extend([x.to_bits(), y.to_bits(), 0xff00ffff]);
    }
    let vb = upload(&vertices);
    let instance = upload(&[0, 0]);
    let q = Queue::new(ListType::Direct, "export-queue").unwrap();
    let alloc = CommandAllocator::new(ListType::Direct).unwrap();
    let mut list = CommandList::new(ListType::Direct).unwrap();
    list.begin(&alloc).unwrap();
    let mut views = Vec::new();
    let mut read = Vec::new();
    for (slot, &format) in p.rtv_formats.iter().enumerate() {
        if format == 0 {
            views.push(TargetView::NULL);
            continue;
        }
        // TargetView holds a non-owning resource address through deferred clears.
        let rt = Box::new(target(format, resource_flags::ALLOW_RENDER_TARGET, 1, 1));
        let view = TargetView::rtv(&rt, None).unwrap();
        let clear = match (format, case) {
            (R32_UINT, _) => 3.,
            (A8_UNORM, _) => 1.,
            (RGBA16_FLOAT, Case::Max) => 0.375,
            _ => 0.5,
        };
        unsafe { list.clear_rtv(&view, [clear; 4], &[]).unwrap() };
        views.push(view);
        read.push((slot, format, rt));
    }
    let dsv = if p.dsv_format == 0 {
        None
    } else {
        let depth = Box::new(target(D32_FLOAT, resource_flags::ALLOW_DEPTH_STENCIL, 1, 1));
        let dsv = TargetView::dsv(&depth, None).unwrap();
        unsafe { list.clear_dsv(&dsv, true, 1., false, 0, &[]).unwrap() };
        read.push((8, D32_FLOAT, depth));
        Some(dsv)
    };
    list.set_render_targets(views, dsv);
    list.set_viewports(vec![MTLViewport {
        originX: 0.,
        originY: 0.,
        width: N as f64,
        height: N as f64,
        znear: 0.,
        zfar: 1.,
    }]);
    list.set_scissors(vec![Rect { left: 0, top: 0, right: N as i32, bottom: N as i32 }]);
    list.gfx_root.set_root_signature(p.rs.clone()).unwrap();
    list.set_graphics_pipeline(p);
    list.gfx.topology = d3d::TRIANGLELIST;
    let params = if matches!(case, Case::ReferenceBits) { PROBE } else { TINT.map(f32::to_bits) };
    list.gfx_root.set_constants(0, 0, &params).unwrap();
    const BYTES: u64 = (4 * N * N) as u64;
    let effects = matches!(case, Case::Effects).then(|| {
        let desc = ResourceDesc {
            Dimension: dim::BUFFER,
            Width: BYTES,
            Height: 1,
            DepthOrArraySize: 1,
            MipLevels: 1,
            SampleCount: 1,
            Layout: 1,
            Flags: resource_flags::ALLOW_UNORDERED_ACCESS,
            ..Default::default()
        };
        let heap = HeapProperties { Type: heap_type::DEFAULT, ..Default::default() };
        let dst = Arc::new(Resource::new_committed_default(&desc, &heap, "fragment log").unwrap());
        dst.register_ptr();
        list.gfx_root.set_descriptor(1, dst.gpu_va).unwrap();
        (dst, buffer(BYTES, heap_type::READBACK))
    });
    list.gfx.vbs[2] = (vb.gpu_va, vb.desc.Width as u32, 12);
    list.gfx.vbs[5] = (instance.gpu_va, instance.desc.Width as u32, 8);
    list.draw(3, 1, 0, 0).unwrap();
    if let Some((dst, out)) = &effects {
        // Transition the original UAV to copy source after the draw.
        list.barrier_list(&[Barrier::Transition(Arc::as_ptr(dst) as usize, 8, 0x800)]);
        list.copy_buffer(out, 0, dst, 0, BYTES).unwrap();
    }

    let size = (N * PITCH) as u64;
    let rb = buffer(size * read.len() as u64, heap_type::READBACK);
    for (i, (_, format, rt)) in read.iter().enumerate() {
        let fp = PlacedFootprint {
            offset: i as u64 * size,
            format: *format,
            width: N,
            height: N,
            depth: 1,
            row_pitch: PITCH,
            _pad: 0,
        };
        list.copy_texture_region(
            CopyLoc::Footprint(&rb, fp),
            [0; 3],
            CopyLoc::Subresource(rt, 0),
            None,
        )
        .unwrap();
    }
    list.close().unwrap();
    q.submit(&[&list.cb]);
    q.wait_idle();
    if let Some((_, out)) = &effects {
        let words = out.buffer().unwrap().contents().as_ptr().cast::<u32>();
        for i in 0..N * N {
            let expected = i + if i % N < 4 { 100 } else { 200 };
            assert_eq!(unsafe { words.add(i as usize).read_unaligned() }, expected, "UAV word {i}");
        }
    }
    let src = rb.buffer().unwrap().contents().as_ptr().cast::<u32>();
    for (i, (slot, format, _)) in read.iter().enumerate() {
        for y in 0..N {
            for x in 0..N {
                let live = x >= 4;
                if *format == A8_UNORM {
                    let index = i * size as usize + (y * PITCH + x) as usize;
                    let byte = unsafe { *src.cast::<u8>().add(index) };
                    // SV_Target1.a = 0.25, rounded to the nearest UNORM8.
                    assert_eq!(byte, if live { 64 } else { 255 }, "alpha ({x},{y})");
                    continue;
                }
                let half = 0.5f32.to_bits();
                let expected: &[u32] = match *format {
                    // Half pairs (0.75, 1), (1.25, unchanged 0.5) after ONE + ONE.
                    RGBA16_FLOAT if live && matches!(case, Case::Add) => {
                        &[0x3c00_3a00, 0x3800_3d00]
                    }
                    RGBA16_FLOAT if live && matches!(case, Case::Max) => {
                        &[0x3600_3600, 0x3600_3a00]
                    }
                    RGBA16_FLOAT if matches!(case, Case::Max) => &[0x3600_3600; 2],
                    RGBA16_FLOAT => &[0x3800_3800; 2],
                    R32_UINT if matches!(case, Case::ReferenceBits) => &[PROBE[(x & 3) as usize]],
                    R32_UINT if live && *slot == 2 => &[0x8765_4320 + x],
                    R32_UINT => &[3],
                    RGBA32_FLOAT => &[half; 4],
                    R32_FLOAT if live => &[0.625f32.to_bits()], // 1*.25 + .5*.75
                    R32_FLOAT => &[half],
                    D32_FLOAT if live && matches!(case, Case::Effects) => &[0.25f32.to_bits()],
                    D32_FLOAT if live => &[half],
                    D32_FLOAT => &[1f32.to_bits()],
                    _ => unreachable!(),
                };
                let index =
                    (i * size as usize + (y * PITCH) as usize) / 4 + x as usize * expected.len();
                let actual = unsafe { std::slice::from_raw_parts(src.add(index), expected.len()) };
                assert_eq!(actual, expected, "attachment {slot}, format {format}, ({x},{y})");
            }
        }
    }
}
