//! One original PS under different output mergers. Check every stored bit,
//! including discarded pixels, physical padding and a wholly undeclared target.
use super::*;
use d3d12_metal::{metal::cmdlist::Barrier, state::blend};
use dxil_metal::{
    FragmentComponent as C, FragmentDepth, FragmentTarget, RootDescriptor, RootDescriptorKind,
};

const RGBA16_FLOAT: u32 = 10;
const R32_FLOAT: u32 = 41;
const R16_FLOAT: u32 = 54;
const RG16_FLOAT: u32 = 34;
const D32_FLOAT: u32 = 40;
const A8_UNORM: u32 = 65;
const PROBE: [u32; 4] = [0x8000_0000, 0x7f80_0000, 0x7fc1_2345, 0xbfc0_0000];
const CONDITIONAL: &[u8] =
    include_bytes!("../../../dxil-metal/tests/fixtures/standalone_outputs.ps.dxil");

#[derive(Clone, Copy)]
enum Case {
    Add,
    Max,
    Alpha,
    DepthOnly,
    Bits,
    Pair { blended: bool },
    Conditional { mask: u8, blend: bool },
    MissingAlpha,
    Effects,
}

fn pair_desc<'a>(vs: &'a [u8], ps: &'a [u8]) -> GraphicsDesc<'a> {
    let mut d = desc(vs, ps);
    d.rtv_formats = vec![R16_FLOAT, RG16_FLOAT];
    let a = &mut d.blend.RenderTarget[0];
    a.BlendEnable = 1;
    a.SrcBlend = blend::SRC_ALPHA;
    a.DestBlend = blend::INV_SRC_ALPHA;
    a.BlendOp = 1;
    a.SrcBlendAlpha = blend::INV_DEST_ALPHA;
    a.DestBlendAlpha = blend::ONE;
    a.BlendOpAlpha = 1;
    d
}

#[test]
#[ignore = "requires the macOS, iOS and simulator Metal toolchains"]
fn offline_fragment_exports() {
    use d3d12_metal::metal::pipeline::portable_pixel_options;
    use dxil_metal::spirv_metal::{MetalTarget, MetalToolchain};
    let vs = signed(include_bytes!("../fixtures/linked.vs.dxil"));
    let pair = signed(include_bytes!("../fixtures/export_pair.ps.dxil"));
    let bits = signed(include_bytes!("../fixtures/export_bits.ps.dxil"));
    let conditional = signed(CONDITIONAL);
    let mut integer = desc(&vs, &bits);
    integer.rtv_formats = vec![R32_UINT];
    let rs = root();
    for (d, expected) in [
        (pair_desc(&vs, &pair), (1, 0, 0)),
        (integer, (0, 1, 0)),
        (conditional_desc(&vs, &conditional, 5, true), (0, 0, 8)),
    ] {
        let opts = portable_pixel_options(&d.blend, &d.rtv_formats, d.sample_count, d.sample_mask)
            .unwrap();
        let req = CompileRequest::new(d.ps.unwrap(), Some(&rs), &opts).stage(ShaderStage::Fragment);
        let t = dxil_metal::translate_native(&req).unwrap();
        let StageInfo::LinkedFragment { outputs, .. } = t.reflection.info else { panic!() };
        assert_eq!(
            (outputs.unspecified_alpha, outputs.float_bits_to_uint, outputs.possibly_unwritten[2]),
            expected
        );
        for target in
            [MetalTarget::macos(26, 0), MetalTarget::ios(26, 0), MetalTarget::ios_simulator(26, 0)]
        {
            let lib = MetalToolchain::discover(target).unwrap().compile(&t.msl).unwrap();
            assert!(lib.starts_with(b"MTLB"));
            eprintln!("{target:?} compiled {outputs:?}");
        }
    }
}

pub(super) fn pair(dir: &Path, replay: bool, vs: &[u8], producer: ShaderProducer) {
    let ps = signed(include_bytes!("../fixtures/export_pair.ps.dxil"));
    let mut d = pair_desc(vs, &ps);
    let mut keys = Vec::new();
    for blended in [false, true] {
        d.blend.RenderTarget[0].BlendEnable = i32::from(blended);
        let p = GraphicsPipeline::new_with_pso_opts(root(), &d, "paired alpha", true, true, false)
            .unwrap();
        let ps = p.ps.as_ref().unwrap();
        assert_eq!((p.vs.producer, ps.producer), (producer, producer));
        keys.push(ps.key);
        if producer.is_native() {
            let StageInfo::LinkedFragment { outputs, .. } = ps.reflection.info else { panic!() };
            assert_eq!(outputs.unspecified_alpha, u8::from(blended));
            assert_eq!(outputs.float_bits_to_uint, 0);
            assert_eq!(outputs.colors[0].unwrap().mask, if blended { 9 } else { 1 });
            assert_eq!(outputs.colors[1].unwrap().mask, if blended { 11 } else { 3 });
        }
        draw_and_compare(Arc::new(p), Case::Pair { blended });
        if blended && !replay {
            archive_round_trip(&dir.join("pair"), &d);
        }
    }
    assert_eq!(keys[0] != keys[1], producer.is_native());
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

pub(super) fn bits(dir: &Path, replay: bool, vs: &[u8], producer: ShaderProducer) {
    let ps = signed(include_bytes!("../fixtures/export_bits.ps.dxil"));
    let mut d = desc(vs, &ps);
    d.rtv_formats = vec![R32_UINT];
    let p = GraphicsPipeline::new_with_pso_opts(root(), &d, "integer bitcast", true, true, false)
        .unwrap();
    let ps = p.ps.as_ref().unwrap();
    assert_eq!((p.vs.producer, ps.producer), (producer, producer));
    if producer.is_native() {
        let StageInfo::LinkedFragment { outputs, .. } = ps.reflection.info else { panic!() };
        assert_eq!(outputs.float_bits_to_uint, 1);
        assert_eq!(outputs.unspecified_alpha, 0);
        assert_eq!(
            outputs.colors[0],
            Some(FragmentTarget { component: C::Uint, mask: 1, width: 1 })
        );
    }
    draw_and_compare(Arc::new(p), Case::Bits);
    if !replay {
        archive_round_trip(&dir.join("bits"), &d);
    }
    eprintln!("{producer:?} integer export preserved -0, infinity, NaN payload and -1.5");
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
        assert_eq!(outputs.unspecified_alpha, u8::from(matches!(case, Case::MissingAlpha)));
        assert_eq!(outputs.float_bits_to_uint, 0);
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
    check("missing-alpha", Case::MissingAlpha, &d, &[(0, C::Float, 13, 4), (2, C::Uint, 1, 1)]);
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
    conditional(dir, replay, vs);
}

fn conditional_desc<'a>(vs: &'a [u8], ps: &'a [u8], mask: u8, blend: bool) -> GraphicsDesc<'a> {
    let mut d = desc(vs, ps);
    d.rtv_formats = vec![RGBA32_FLOAT, 0, RGBA32_FLOAT];
    d.blend.IndependentBlendEnable = 1;
    let a = &mut d.blend.RenderTarget[2];
    a.RenderTargetWriteMask = mask;
    if blend {
        a.BlendEnable = 1;
        a.SrcBlend = blend::ONE;
        a.DestBlend = blend::SRC_ALPHA;
        a.BlendOp = 1;
        a.SrcBlendAlpha = blend::ONE;
        a.DestBlendAlpha = blend::ZERO;
        a.BlendOpAlpha = 1;
    }
    d
}

fn conditional(dir: &Path, replay: bool, vs: &[u8]) {
    let ps = signed(CONDITIONAL);
    for (name, mask, blend, missing) in [
        ("conditional", 15, false, 10),
        ("conditional-masked", 5, false, 0),
        ("conditional-factor", 5, true, 8),
    ] {
        let d = conditional_desc(vs, &ps, mask, blend);
        let p = GraphicsPipeline::new_with_pso_opts(root(), &d, name, true, true, false).unwrap();
        let ps = p.ps.as_ref().unwrap();
        assert_eq!(ps.producer, ShaderProducer::NativeDxil);
        let StageInfo::LinkedFragment { outputs, .. } = ps.reflection.info else {
            panic!()
        };
        assert_eq!(outputs.possibly_unwritten, [0, 0, missing, 0, 0, 0, 0, 0]);
        assert_eq!(outputs.unspecified_alpha, 0);
        draw_and_compare(Arc::new(p), Case::Conditional { mask, blend });
        if !replay {
            archive_round_trip(&dir.join(name), &d);
        }
    }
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
    let producer = p.ps.as_ref().unwrap().producer;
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
    let params = if matches!(case, Case::Bits) { PROBE } else { TINT.map(f32::to_bits) };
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
    q.try_submit(&[&list.cb]).expect("admit graphics bindings");
    q.wait_idle();
    if let Some((_, out)) = &effects {
        let words = out.buffer().unwrap().contents().as_ptr().cast::<u32>();
        for i in 0..N * N {
            let expected = i + if i % N < 4 { 100 } else { 200 };
            assert_eq!(unsafe { words.add(i as usize).read_unaligned() }, expected, "UAV word {i}");
        }
    }
    let src = rb.buffer().unwrap().contents().as_ptr().cast::<u32>();
    let mut alpha_differences = 0;
    for (i, (slot, format, _)) in read.iter().enumerate() {
        for y in 0..N {
            for x in 0..N {
                let live = x >= 4;
                if let Case::Conditional { mask, blend } = case {
                    // Only odd columns store target 2 Y and W. A masked W can
                    // still weight the nonzero destination in the RGB blend.
                    let (px, py) = (x as f32 + 0.5, y as f32 + 0.5);
                    let odd = x & 1 != 0;
                    let green = if odd { px + 13.0 } else { 0.0 };
                    let alpha = if odd { py + 17.0 } else { 0.0 };
                    let weight = if blend { alpha * 0.5 } else { 0.0 };
                    let expected = match *slot {
                        0 => [px, py, if odd { 5.0 } else { 5.0 + px }, 7.0],
                        2 => [
                            11.0 + weight,
                            if mask & 2 == 0 { 0.5 } else { green },
                            py + weight,
                            if mask & 8 == 0 { 0.5 } else { alpha },
                        ],
                        _ => unreachable!(),
                    };
                    let index = (i * size as usize + (y * PITCH) as usize) / 4 + x as usize * 4;
                    let got = unsafe { std::slice::from_raw_parts(src.add(index), 4) };
                    assert_eq!(got, expected.map(f32::to_bits), "slot {slot} ({x},{y})");
                    continue;
                }
                if let Case::Pair { blended } = case {
                    let lanes = slot + 1;
                    let index = (i * size as usize + (y * PITCH) as usize) / 2 + x as usize * lanes;
                    let got =
                        unsafe { std::slice::from_raw_parts(src.cast::<u16>().add(index), lanes) };
                    // Exact dyadic values. Compare both unblended sources first,
                    // then blend each against 0.5 with its own alpha.
                    let red = if y < 4 { 0.125 } else { 0.875 };
                    let alpha = if *slot == 0 { 0.0 } else { TINT[(x & 3) as usize] };
                    for (lane, &source) in [red, 0.75][..lanes].iter().enumerate() {
                        let expected =
                            if blended { source * alpha + 0.5 * (1.0 - alpha) } else { source };
                        // All expected values are positive, normal and exactly representable in f16.
                        let bits = expected.to_bits();
                        assert_eq!(bits & 0x1fff, 0);
                        let half = ((bits - (112 << 23)) >> 13) as u16;
                        if blended && *slot == 0 && !producer.is_native() {
                            // A different driver can choose a different unspecified alpha.
                            alpha_differences += usize::from(got[lane] != half);
                        } else {
                            assert_eq!(got[lane], half, "slot {slot} lane {lane} ({x},{y})");
                        }
                    }
                    continue;
                }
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
                    // ONE + INV_SRC_ALPHA, A chosen as +0. Only R and B are stored.
                    RGBA16_FLOAT if live && matches!(case, Case::MissingAlpha) => {
                        &[0x3800_3a00, 0x3800_3d00]
                    }
                    RGBA16_FLOAT if live && matches!(case, Case::Max) => {
                        &[0x3600_3600, 0x3600_3a00]
                    }
                    RGBA16_FLOAT if matches!(case, Case::Max) => &[0x3600_3600; 2],
                    RGBA16_FLOAT => &[0x3800_3800; 2],
                    R32_UINT if matches!(case, Case::Bits) => &[PROBE[(x & 3) as usize]],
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
    if matches!(case, Case::Pair { blended: true }) {
        eprintln!("{producer:?} paired blend matched explicit alpha, {alpha_differences}/{} differences from +0 on the unspecified slot", N * N);
    }
}
