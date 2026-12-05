use super::*;
use d3d12_metal::{
    metal::{
        cmdlist::TargetView,
        pipeline::{GraphicsDesc, GraphicsPipeline},
    },
    state::{BlendDesc, DepthStencilState, RasterState},
    types::Rect,
};
use objc2_metal::MTLCullMode;

#[path = "dimensions.rs"]
mod dimensions;

enum Outcome {
    Run,
    Reject(&'static str),
    MissingClampProof,
    MissingFootprintProof(&'static str),
    MissingDimensionProof,
}

// Two 4 by 2 MRTs. Preserve every padding word through the readback.
fn draw(
    q: &Queue,
    rs: Arc<RootSignature>,
    ps: &[u8],
    heap: &DescriptorHeap,
    samplers: &DescriptorHeap,
    dynamic: bool,
    expect: Outcome,
) -> Option<[[[f32; 4]; 8]; 2]> {
    let mut blend = BlendDesc::default();
    blend.RenderTarget[0].RenderTargetWriteMask = 15;
    let desc = GraphicsDesc {
        vs: include_bytes!("../../../../dxil-metal/tests/fixtures/entry_v2.vs.dxil"),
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
        rtv_formats: vec![2, 2],
        dsv_format: 0,
        sample_count: 1,
    };
    let mut pipeline = GraphicsPipeline::new(rs.clone(), &desc, "sampler LOD").unwrap();
    let ps = pipeline.ps.as_mut().unwrap();
    assert_eq!(ps.producer, ShaderProducer::NativeDxil);
    if !matches!(expect, Outcome::Run | Outcome::Reject(_)) {
        // Simulate an older proof for s0. An image depending on that proof
        // cannot retain a complete list of checked sampler links.
        let Some(NativeBindings::Dxil(rows)) = &mut Arc::make_mut(ps).native_bindings else {
            unreachable!()
        };
        let index = rows
            .iter()
            .position(|r| r.class == Class::Sampler && r.register == 0)
            .unwrap();
        for row in rows.iter_mut() {
            row.packed_samplers = None;
            row.float16_filter = false;
            row.fractional_lod = false;
            if row.heap_lod_samplers.contains(&(index as u32)) {
                row.heap_lod_samplers = Box::default();
            }
        }
        let uniform = &mut rows[index];
        match expect {
            Outcome::MissingClampProof => {
                assert_eq!(uniform.sampler_lod, SamplerLod::ImplicitGradient);
                uniform.sampler_lod = SamplerLod::Implicit;
                assert_eq!(uniform.instruction_clamp.take(), Some(true));
            }
            Outcome::MissingFootprintProof(_) => {
                uniform.sampler_lod = match uniform.sampler_lod {
                    SamplerLod::ImplicitGradient => SamplerLod::Implicit,
                    SamplerLod::BiasedGradient => SamplerLod::InstructionBias,
                    other => panic!("expected an implicit lookup, got {other:?}"),
                };
            }
            Outcome::MissingDimensionProof => {
                assert_eq!(uniform.sampler_lod, SamplerLod::DimensionAware);
                uniform.sampler_lod = SamplerLod::BiasedGradient;
            }
            _ => unreachable!(),
        }
    }
    let p = Arc::new(pipeline);
    let targets = [(); 2].map(|_| texture(2, 1, 1, resource_flags::ALLOW_RENDER_TARGET));
    let rb = [(); 2].map(|_| buffer(&[GUARD; 128]));
    let alloc = CommandAllocator::new(ListType::Direct).unwrap();
    let mut list = CommandList::new(ListType::Direct).unwrap();
    list.begin(&alloc).unwrap();
    list.set_graphics_pipeline(p);
    list.gfx.topology = 4;
    list.set_render_targets(
        targets
            .iter()
            .map(|t| TargetView::rtv(t, None).unwrap())
            .collect(),
        None,
    );
    list.set_viewports_raw(&[(0., 0., 4., 2., 0., 1.)]);
    list.set_scissors(vec![Rect {
        left: 0,
        top: 0,
        right: 4,
        bottom: 2,
    }]);
    list.set_descriptor_heaps(heap.gpu_base, samplers.gpu_base);
    list.gfx_root.set_root_signature(rs).unwrap();
    list.gfx_root.set_table(0, heap.gpu_base).unwrap();
    if dynamic {
        list.gfx_root.set_table(1, samplers.gpu_base).unwrap();
    }
    list.draw(3, 1, 0, 0).unwrap();
    list.barrier();
    for (target, result) in targets.iter().zip(&rb) {
        list.copy_texture_region(
            CopyLoc::Footprint(result, footprint(4, 2)),
            [0; 3],
            CopyLoc::Subresource(target, 0),
            None,
        )
        .unwrap();
    }
    list.close().unwrap();
    if let Some(reason) = match expect {
        Outcome::Run => None,
        Outcome::Reject(reason) | Outcome::MissingFootprintProof(reason) => Some(reason),
        Outcome::MissingClampProof => Some("legacy fragment sampler"),
        Outcome::MissingDimensionProof => Some("isotropic filtering"),
    } {
        rejected(q, &list, reason);
        for result in &rb {
            assert_eq!(read::<128>(result), [GUARD; 128]);
        }
        return None;
    }
    q.try_submit(&[&list.cb]).unwrap();
    q.wait_idle();
    Some(rb.map(|result| {
        let words = read::<128>(&result);
        for row in words.chunks_exact(64) {
            assert_eq!(row[16..], [GUARD; 48]);
        }
        std::array::from_fn(|i| {
            std::array::from_fn(|c| f32::from_bits(words[i / 4 * 64 + i % 4 * 4 + c]))
        })
    }))
}

pub(super) fn run(q: &Queue, tex: &Resource) {
    dimensions::run(q);
    let depth = image(q, 39);
    let heap = DescriptorHeap::new(heap_kind::CBV_SRV_UAV, 2, true, "sampled views").unwrap();
    put(&heap, 0, views::srv_entry(Some(tex), None).unwrap());
    let samplers = DescriptorHeap::new(heap_kind::SAMPLER, 3, true, "sample states").unwrap();
    clamp(q, &heap, &samplers);
    put(
        &heap,
        1,
        views::srv_entry(Some(&depth), Some(&desc(&[41, 4, 0x1688, 0, 0, 5]))).unwrap(),
    );
    let full = (0., 4.);
    let fractional = (1. / 64., 65. / 64.);
    for (dynamic, plain, filter, limit, bias, (min, max), (cmp_min, cmp_max), refuse) in [
        (true, true, 0x55, 8u32, 0., full, full, None),
        (false, true, 0x55, 4, 0., full, full, None),
        (false, true, 0x55, 2, 0., (0.25, 2.75), full, None),
        (true, true, 0x55, 2, 0., (0.25, 1.25), full, None),
        (true, false, 0x55, 1, 0.5, full, full, None),
        (false, false, 0x15, 1, -0.75, full, full, None),
        (true, false, 0x15, 1, -0.5, fractional, full, None),
        // A comparison clamped to 1/64 can already have lost precision.
        (
            true,
            false,
            0x15,
            1,
            -0.5,
            fractional,
            fractional,
            Some("native sampler limits"),
        ),
        (true, false, 0x14, 1, 0.5, full, full, None),
        (false, false, 0, 1, -0.5, full, full, None),
        (false, false, 1, 1, 1. / 256., full, full, None),
        (true, false, 0x55, 2, 0., full, full, None),
        (false, true, 0x55, 2, 1., full, full, None),
        (true, false, 0x55, 2, -0.4375, full, full, None),
    ] {
        let mut params = vec![Param::DescriptorTable(vec![range(Class::Srv, 0, 0, 2, 0)])];
        let mut statics = vec![];
        if dynamic {
            params.push(Param::DescriptorTable(vec![range(
                Class::Sampler,
                0,
                0,
                3,
                0,
            )]));
        }
        let explicit_bias = if filter == 1 { 1. / 256. } else { 0.5 };
        for (reg, filter, bias, min, max) in [
            (0, filter, bias, min, max),
            (1, filter | 0x80, bias, cmp_min, cmp_max),
            (2, filter | 0x80, explicit_bias, cmp_min, cmp_max),
        ] {
            if dynamic {
                put(
                    &samplers,
                    reg as usize,
                    views::sampler_entry(&views::SamplerDesc {
                        filter,
                        max_anisotropy: limit,
                        address: [1; 3],
                        comparison: 2,
                        mip_lod_bias: bias,
                        min_lod: min,
                        max_lod: max,
                        ..Default::default()
                    })
                    .unwrap(),
                );
            } else {
                statics.push(StaticSampler {
                    shader_register: reg,
                    filter,
                    max_anisotropy: limit,
                    comparison_func: 2,
                    mip_lod_bias: bias,
                    min_lod: min,
                    max_lod: max,
                    ..Default::default()
                });
            }
        }
        let shader: &[u8] = if plain {
            include_bytes!("../../fixtures/sampler_plain.ps.dxil")
        } else {
            include_bytes!("../../fixtures/sampler_lod.ps.dxil")
        };
        let rs = signature(params, statics);
        if filter == 0x55 && limit > 1 && (!plain || bias != 0.) {
            let reason = if plain {
                "implicit anisotropic filtering"
            } else {
                "implicit instruction bias"
            };
            draw(
                q,
                rs.clone(),
                shader,
                &heap,
                &samplers,
                dynamic,
                Outcome::MissingFootprintProof(reason),
            );
        }
        let Some(result) = draw(
            q,
            rs,
            shader,
            &heap,
            &samplers,
            dynamic,
            refuse.map_or(Outcome::Run, Outcome::Reject),
        ) else {
            continue;
        };
        let base = 3. - limit.ilog2() as f32;
        let mip = |l: f32| if filter & 1 == 0 { l.round() } else { l };
        let lod = |l: f32| mip((l + bias).clamp(min, max));
        let red = |l| 10. + lod(l);
        // LESS passes only at odd levels. Filter the comparison outcomes.
        let cmp = |l: f32| 1. - (mip((l + bias).clamp(cmp_min, cmp_max)) % 2. - 1.).abs();
        let expected = [
            if plain {
                [red(base), red(0.), red(-20.), red(1.25)]
            } else {
                [red(base), red(base + 1.), red(base - 1.), red(1.25)]
            },
            [cmp(base), cmp(0.), mip(explicit_bias), red(20.)],
        ];
        assert_eq!(
            result,
            expected.map(|pixel| [pixel; 8]),
            "dynamic={dynamic}, limit={limit}, bias={bias}"
        );
    }
}

// Simultaneously exercise a uniform lookup and a masked, nonuniform sampler
// array. The latter reads a three-level R32 view beginning at resource mip 1.
// Its mapped green is always one. Its missing alpha defaults to one even
// when the allowed interval is empty. A null descriptor has no such view.
fn clamp(q: &Queue, heap: &DescriptorHeap, samplers: &DescriptorHeap) {
    let single = image(q, 41);
    let mapped = 0x1688 & !(7 << 3) | (5 << 3);
    let view = views::srv_entry(Some(&single), Some(&desc(&[41, 4, mapped, 0, 1, 3]))).unwrap();
    let shader = include_bytes!("../../fixtures/sampler_clamp.ps.dxil");
    let state = |filter, max_lod, mip_lod_bias| {
        views::sampler_entry(&views::SamplerDesc {
            filter,
            address: [1; 3],
            max_lod,
            mip_lod_bias,
            max_anisotropy: 2,
            ..Default::default()
        })
        .unwrap()
    };
    let limited = state(0x15, 1.25, 0.);
    let biased = state(0x15, 1.25, 1.);
    let full = state(0x15, f32::MAX, 0.);
    for (immutable, null) in [(false, false), (true, false), (false, true)] {
        put(heap, 1, if null { NULL } else { view });
        put(samplers, 0, limited);
        put(samplers, 1, biased);
        put(samplers, 2, full);
        let first = u32::from(immutable);
        let rs = signature(
            vec![
                Param::DescriptorTable(vec![range(Class::Srv, 0, 0, 2, 0)]),
                Param::DescriptorTable(vec![range(Class::Sampler, first, 0, 3 - first, first)]),
            ],
            if immutable {
                vec![StaticSampler::default()]
            } else {
                vec![]
            },
        );
        if !immutable && !null {
            draw(
                q,
                rs.clone(),
                shader,
                heap,
                samplers,
                true,
                Outcome::MissingClampProof,
            );
            // The physical sampler ID does not prove a replacement maximum.
            let mut forged = limited;
            forged[20..].copy_from_slice(&full[20..]);
            put(samplers, 0, forged);
            draw(
                q,
                rs.clone(),
                shader,
                heap,
                samplers,
                true,
                Outcome::Reject("unknown Metal sampler"),
            );
            put(samplers, 0, state(0x15, 1.25001, 0.));
            draw(
                q,
                rs.clone(),
                shader,
                heap,
                samplers,
                true,
                Outcome::Reject("instruction MinLOD"),
            );
            put(samplers, 0, state(0x55, 2., 0.));
            draw(
                q,
                rs.clone(),
                shader,
                heap,
                samplers,
                true,
                Outcome::MissingFootprintProof("instruction MinLOD"),
            );
            let [pixels, _] =
                draw(q, rs.clone(), shader, heap, samplers, true, Outcome::Run).unwrap();
            assert_eq!(pixels[0][0], 12.);
            assert_eq!(pixels[6], [0.; 4]);
            put(samplers, 0, limited);
        }
        let [rgba, r] = draw(q, rs, shader, heap, samplers, true, Outcome::Run).unwrap();
        let last = [14., 2., -1., 1.];
        let interior = [11.25, 1., -1., 1.];
        let empty = [0.; 4];
        if immutable {
            assert_eq!(rgba, [last, last, last, last, last, last, last, empty]);
        } else {
            assert_eq!(
                rgba,
                [interior, interior, empty, empty, interior, interior, empty, empty]
            );
        }
        let mapped_empty = [0., 1., 0., 1.];
        if null {
            assert_eq!(r[..4], [empty; 4]);
        } else {
            assert_eq!(
                r[..4],
                [
                    // LOD 3 + sampler 1 + instruction (-3), then minimum 0.5.
                    [12., 1., 0., 1.],
                    [12.25, 1., 0., 1.],
                    mapped_empty,
                    mapped_empty
                ]
            );
        }
        assert_eq!(r[4..], [[-5.; 4]; 4]);
    }
}

// A mutable heap can also be read by a reference shader. Its upper word
// must stay clear. With no encoded maximum the clamped shader is correct
// only for a separately proven full-range linear mip sampler.
#[test]
#[ignore = "requires Metal 4, the reference converter and PORT_SHADER_COMPILER=prefer-native"]
fn shared_sampler_layout() {
    assert_eq!(env::var("PORT_SHADER_COMPILER").unwrap(), "prefer-native");
    let q = Queue::new(ListType::Direct, "shared sampler layout").unwrap();
    let tex = image(&q, 2);
    let heap = DescriptorHeap::new(heap_kind::CBV_SRV_UAV, 2, true, "shared views").unwrap();
    put(&heap, 0, views::srv_entry(Some(&tex), None).unwrap());
    put(&heap, 1, NULL);
    let samplers = DescriptorHeap::new(heap_kind::SAMPLER, 3, true, "shared samplers").unwrap();
    let rs = signature(
        vec![
            Param::DescriptorTable(vec![range(Class::Srv, 0, 0, 2, 0)]),
            Param::DescriptorTable(vec![range(Class::Sampler, 0, 0, 3, 0)]),
        ],
        vec![],
    );
    for (filter, max_lod, mip_lod_bias, expect) in [
        (0x15, 1.25, 0., Outcome::Reject("instruction MinLOD")),
        (0x14, f32::MAX, 0., Outcome::Reject("instruction MinLOD")),
        (0x55, f32::MAX, 0., Outcome::Reject("native sampler limits")),
        (
            0x15,
            f32::MAX,
            -0.5,
            Outcome::Reject("native sampler limits"),
        ),
        (0x15, f32::MAX, 0., Outcome::Run),
    ] {
        let bytes = views::sampler_entry(&views::SamplerDesc {
            filter,
            address: [1; 3],
            max_anisotropy: 2,
            max_lod,
            mip_lod_bias,
            ..Default::default()
        })
        .unwrap();
        assert_eq!(bytes[16..20], mip_lod_bias.to_le_bytes());
        assert_eq!(bytes[20..], [0; 4]);
        for i in 0..3 {
            put(&samplers, i, bytes);
        }
        if let Some([rgba, single]) = draw(
            &q,
            rs.clone(),
            include_bytes!("../../fixtures/sampler_clamp.ps.dxil"),
            &heap,
            &samplers,
            true,
            expect,
        ) {
            assert_eq!(rgba[..7], [[14., 2., -1., 1.]; 7]);
            assert_eq!(rgba[7], [0.; 4]);
            assert_eq!(single[..4], [[0.; 4]; 4]);
            assert_eq!(single[4..], [[-5.; 4]; 4]);
        }
    }
}
