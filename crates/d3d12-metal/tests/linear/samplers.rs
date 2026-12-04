use super::*;
use d3d12_metal::{layout::PlacedFootprint, metal::cmdlist::CopyLoc};
use dxil_metal::DescriptorRangeType as Class;

const TEXELS: [[f32; 4]; 4] = [
    [1., 0., 0., 1.],
    [0., 2., 0., 1.],
    [0., 0., 3., 1.],
    [4., 4., 4., 1.],
];
const MIRROR: u32 = 2;
const CLAMP: u32 = 3;

fn expected() -> Vec<u32> {
    let mut out = vec![GUARD; 4];
    for i in 0..16 {
        let u = -1.0 + (i as f32 + 0.5) / 16.0 * 3.0;
        let t = u.rem_euclid(2.0);
        for coord in [t.min(2.0 - t), u.clamp(0., 1.)] {
            let texel = (coord * 4.).floor().min(3.) as usize;
            out.extend(TEXELS[texel].map(f32::to_bits));
        }
    }
    out.extend([GUARD; 4]);
    out
}

fn texture(q: &Queue) -> Arc<Resource> {
    let tex = resource(ResourceDesc {
        Dimension: dim::TEXTURE2D,
        Width: 4,
        Height: 1,
        DepthOrArraySize: 1,
        MipLevels: 1,
        Format: 2,
        SampleCount: 1,
        ..Default::default()
    });
    let staging = buffer(64, false);
    fill(&staging, |i| TEXELS[(i / 4) % 4][i % 4].to_bits());
    let footprint = PlacedFootprint {
        format: 2,
        width: 4,
        height: 1,
        depth: 1,
        row_pitch: 256,
        ..Default::default()
    };
    record(
        q,
        |l| {
            l.copy_texture_region(
                CopyLoc::Subresource(&tex, 0),
                [0; 3],
                CopyLoc::Footprint(&staging, footprint),
                None,
            )
            .unwrap()
        },
        || {},
    );
    tex
}

fn signature(table: bool) -> Arc<RootSignature> {
    let param = |kind| RootParameter {
        kind,
        visibility: 0,
    };
    let range = |range_type, num_descriptors| {
        param(RootParameterKind::DescriptorTable(vec![DescriptorRange {
            range_type,
            num_descriptors,
            base_shader_register: 0,
            register_space: 0,
            flags: 0,
            offset_in_descriptors_from_table_start: 0,
        }]))
    };
    let mut parameters = vec![
        range(Class::Srv, 1),
        param(RootParameterKind::Descriptor(
            RootDescriptorKind::Uav,
            RootDescriptor {
                shader_register: 0,
                register_space: 0,
                flags: 0,
            },
        )),
    ];
    let s = |shader_register, mode| StaticSampler {
        shader_register,
        filter: 0,
        address_u: mode,
        address_v: mode,
        address_w: mode,
        ..Default::default()
    };
    let static_samplers = if table {
        parameters.push(range(Class::Sampler, 2));
        vec![]
    } else {
        vec![s(1, CLAMP), s(0, MIRROR)]
    };
    RootSignature::new_deferred(RootSignatureDesc {
        version: RootSignatureVersion::V1_1,
        parameters,
        static_samplers,
        flags: 0,
    })
}

fn authored(slots: &[Slot], name: &str) -> objc2::rc::Retained<MtlComputePipeline> {
    let mut src = String::new();
    for s in slots {
        let field = match (s.register.class, s.register.register) {
            (Class::Srv, 0) => "TEX",
            (Class::Uav, 0) => "OUT",
            (Class::Sampler, 0) => "S0",
            (Class::Sampler, 1) => "S1",
            _ => unreachable!(),
        };
        src.push_str(&format!("#define {field}_OFFSET {}\n", s.offset));
    }
    src.push_str(include_str!("samplers.metal"));
    let lib =
        pipeline::library_from_source_with_opts("linear sampler fixture", &src, false).unwrap();
    pipeline::pso_cache()
        .unwrap()
        .compute_pipeline_from_function(None, &lib, name)
        .unwrap()
}

fn wrong_order(actual: &[u32], expected: &[u32]) {
    assert_eq!(&actual[..4], &expected[..4]);
    assert_eq!(&actual[132..], &expected[132..]);
    let mismatches = actual[4..132]
        .chunks_exact(4)
        .zip(expected[4..132].chunks_exact(4))
        .filter(|(a, b)| a != b)
        .count();
    assert_eq!(mismatches, 16);
}

#[test]
#[ignore = "physical Metal 4 and PORT_SHADER_LINEAR=1"]
fn control_sampler_order_across_msc_and_authored_layouts() {
    let q = gpu();
    let dxil = signed(include_bytes!(
        "../../../dxil-metal/tests/fixtures/static_samplers.cs.dxil"
    ));
    let tex = texture(&q);
    let resources = DescriptorHeap::new(heap_kind::CBV_SRV_UAV, 2, true, "textures").unwrap();
    put(&resources, 1, views::srv_entry(Some(&tex), None).unwrap());
    let samplers = DescriptorHeap::new(heap_kind::SAMPLER, 3, true, "samplers").unwrap();
    for (i, mode) in [MIRROR, CLAMP].into_iter().enumerate() {
        put(
            &samplers,
            i + 1,
            views::sampler_entry(&views::SamplerDesc {
                address: [mode; 3],
                max_lod: f32::MAX,
                ..Default::default()
            })
            .unwrap(),
        );
    }
    let expected = expected();
    let output = buffer(expected.len(), true);
    for table in [true, false] {
        let rs = signature(table);
        let base = Arc::new(ComputePipeline::new(rs.clone(), &dxil, "samplers").unwrap());
        let trial = base.linear_trial().unwrap();
        let flat = trial.wait().unwrap();
        let plan = flat.encoder.plan();
        assert_eq!(
            (rs.layout().size, plan.image_bytes(), plan.upload_bytes()),
            (24, 96, 96)
        );
        let mut slots: Vec<_> = plan.bindings().iter().map(|b| b.slot).collect();
        let heaps = [
            resources.gpu_base,
            if table { samplers.gpu_base } else { 0 },
        ];
        let bind = |r: &mut RootState| {
            r.set_root_signature(rs.clone()).unwrap();
            r.set_table(0, resources.gpu_base + 24).unwrap();
            r.set_descriptor(1, output.gpu_va + 16).unwrap();
            if table {
                r.set_table(2, samplers.gpu_base + 24).unwrap();
            }
        };
        let mut root = RootState::default();
        bind(&mut root);
        let mut ring = UploadRing::default();
        let run = |pso: &MtlComputePipeline, va| {
            fill(&output, |_| GUARD);
            dispatch(&q, pso, va, base.threadgroup);
            words(&output)
        };
        let compatible = root.flush(&mut ring).unwrap();
        assert_eq!(run(&base.pso, compatible), expected);
        let (right, wrong) = if table {
            ("table_order", "static_order")
        } else {
            ("static_order", "table_order")
        };
        assert_eq!(run(&authored(&slots, right), compatible), expected);
        wrong_order(&run(&authored(&slots, wrong), compatible), &expected);

        fill(&output, |_| GUARD);
        record(
            &q,
            |l| {
                l.set_compute_pipeline(base.clone());
                l.set_descriptor_heaps(heaps[0], heaps[1]);
                bind(&mut l.compute_root);
                l.dispatch(1, 1, 1).unwrap();
            },
            || {},
        );
        assert_eq!(
            trial.stats().encoded,
            1,
            "{:?}",
            trial.first_guard_failure()
        );
        assert_eq!(words(&output), expected);
        let va = flat.encoder.upload_live(&mut ring, &root, heaps).unwrap();
        assert_eq!(run(&authored(&slots, "flat"), va), expected);

        // Deliberately feed the actual MSC kernel the opposite sampler mapping.
        let a = slots
            .iter()
            .position(|s| s.register.class == Class::Sampler && s.register.register == 0)
            .unwrap();
        let b = slots
            .iter()
            .position(|s| s.register.class == Class::Sampler && s.register.register == 1)
            .unwrap();
        (slots[a].offset, slots[b].offset) = (slots[b].offset, slots[a].offset);
        let upload = |slots: &[Slot], ring: &mut UploadRing| {
            let plan = Layout::parse(&rs, &dxil)
                .unwrap()
                .with_offsets(slots)
                .unwrap();
            LinearEncoder::new(&rs, plan)
                .unwrap()
                .upload_live(ring, &root, heaps)
                .unwrap()
        };
        wrong_order(&run(&flat.pso, upload(&slots, &mut ring)), &expected);
        // Derive the sparse MSL layout from the original inputs alone.
        let slots = sparse_slots(&Layout::parse(&rs, &dxil).unwrap());
        assert_eq!(
            run(&authored(&slots, "flat"), upload(&slots, &mut ring)),
            expected
        );
        eprintln!("{right}: all five paths matched 32 float4s and guards bitwise, each reversed order missed 16");
    }
}

fn sparse_slots(layout: &Layout) -> Vec<Slot> {
    layout
        .sources()
        .map(|(register, _, _)| {
            let offset = match register.class {
                Class::Sampler if register.register == 1 => 0,
                Class::Srv => 32,
                Class::Sampler => 56,
                Class::Uav => 88,
                _ => unreachable!(),
            };
            Slot { register, offset }
        })
        .collect()
}

#[test]
#[ignore = "fresh process, physical Metal 4, PORT_SHADER_BACKEND=cache-only and no MSC trial"]
fn native_offsets_without_msc() {
    assert!(!linear::enabled());
    assert_eq!(BackendKind::from_env(), Some(BackendKind::CacheOnly));
    linear::enable_binding_tracking().unwrap();
    assert!(!linear::enabled());
    let q = Queue::new(ListType::Direct, "independent layout").unwrap();
    let dxil = include_bytes!("../../../dxil-metal/tests/fixtures/static_samplers.cs.dxil");
    let rs = signature(false);
    let layout = Layout::parse(&rs, dxil).unwrap();
    let slots = sparse_slots(&layout);
    let encoder = LinearEncoder::new(&rs, layout.with_offsets(&slots).unwrap()).unwrap();
    let tex = texture(&q);
    let resources = DescriptorHeap::new(heap_kind::CBV_SRV_UAV, 1, true, "native texture").unwrap();
    put(&resources, 0, views::srv_entry(Some(&tex), None).unwrap());
    let expected = expected();
    let out = buffer(expected.len(), true);
    let mut root = RootState::default();
    root.set_root_signature(rs).unwrap();
    root.set_table(0, resources.gpu_base).unwrap();
    root.set_descriptor(1, out.gpu_va + 16).unwrap();
    let mut ring = UploadRing::default();
    let va = encoder
        .upload_live(&mut ring, &root, [resources.gpu_base, 0])
        .unwrap();
    dispatch(&q, &authored(&slots, "flat"), va, [16, 1, 1]);
    assert_eq!(words(&out), expected);
    assert!(ShaderPipeline::stats_if_initialized().is_none());
    eprintln!(
        "authored sparse MSL matched 32 float4s and guards with no initialized ShaderPipeline"
    );
}
