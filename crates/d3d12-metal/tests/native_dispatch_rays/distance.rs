//! Link a scalar payload across independently selected exports. The optional
//! private input must implement exactly the documented four-byte ABI.
use super::*;
use d3d12_metal::rt::pipeline::ExportSpec;

const LAUNCHER: &[u8] = include_bytes!("../fixtures/native_distance.dxil");
const DISTANCES: [f32; 8] = [1., 1., -17., 2., 2., -17., 1., 2.];

fn distance(bytes: &[u8], closest: &str, miss: &str) {
    let mut expected = DISTANCES.map(f32::to_bits).to_vec();
    expected.push(0xcccc_cccc);
    dispatch(LAUNCHER, bytes, closest, miss, bytes_of(&RAYS), &expected);
}

fn dispatch(
    launcher: &[u8],
    bytes: &[u8],
    closest: &str,
    miss: &str,
    input: &[u8],
    expected: &[u32],
) {
    let alloc = CommandAllocator::new(ListType::Direct).unwrap();
    let mut list = CommandList::new(ListType::Direct).unwrap();
    let scene = build_test_scene(&alloc, &mut list);
    let binding = |kind, shader_register| {
        RootParameterKind::Descriptor(
            kind,
            RootDescriptor {
                shader_register,
                register_space: 0,
                flags: 0,
            },
        )
    };
    let global = root(
        false,
        vec![
            binding(RootDescriptorKind::Srv, 0),
            binding(RootDescriptorKind::Srv, 1),
            binding(RootDescriptorKind::Uav, 0),
        ],
    );
    let mut d = StateObjectDesc {
        ty: STATE_OBJECT_TYPE_RAYTRACING_PIPELINE,
        global_rs: Some(global.clone()),
        shader_config: Some(ShaderConfig {
            MaxPayloadSizeInBytes: 4,
            MaxAttributeSizeInBytes: 8,
        }),
        pipeline_config: Some(PipelineConfig {
            MaxTraceRecursionDepth: 1,
            Flags: 0,
        }),
        ..Default::default()
    };
    let name = |name: &str, target: &str| ExportSpec {
        name: name.into(),
        export_to_rename: Some(target.into()),
        flags: 0,
    };
    d.add_dxil_library(&DxilLibraryDesc {
        dxil: launcher.into(),
        exports: vec![name("Trace", "Distance")],
    })
    .unwrap();
    d.add_dxil_library(&DxilLibraryDesc {
        dxil: bytes.into(),
        exports: vec![name("CopyT", closest), name("PreserveT", miss)],
    })
    .unwrap();
    d.hit_groups.insert(
        "Group".into(),
        HitGroupDesc {
            export: "Group".into(),
            hit_group_type: HIT_GROUP_TYPE_TRIANGLES,
            closest_hit: Some("CopyT".into()),
            ..Default::default()
        },
    );
    let state = Harness::new(d);
    let mut records = [0u8; 160];
    for (i, n) in ["Trace", "PreserveT", "Group"].into_iter().enumerate() {
        records[64 * i..64 * i + 32].copy_from_slice(&state.id(n));
    }
    let sbt = shared(&records);
    let base = sbt.gpuAddress();
    let origins = shared(input);
    let out = shared(&vec![0xcc; std::mem::size_of_val(expected)]);
    list.begin(&alloc).unwrap();
    list.set_raytracing_pipeline(state.0.clone());
    list.compute_root.set_root_signature(global).unwrap();
    for (n, va) in [scene.tlas_va, origins.gpuAddress(), out.gpuAddress()]
        .into_iter()
        .enumerate()
    {
        list.compute_root.set_descriptor(n as u32, va).unwrap();
    }
    // Both instance contributions address the same hit record (stride zero).
    let repeated = |off| VaRangeAndStride {
        StartAddress: base + off,
        SizeInBytes: 32,
        StrideInBytes: 0,
    };
    list.dispatch_rays(&DispatchRaysDesc {
        RayGenerationShaderRecord: VaRange {
            StartAddress: base,
            SizeInBytes: 32,
        },
        MissShaderTable: repeated(64),
        HitGroupTable: repeated(128),
        Width: RAYS.len() as u32,
        Height: 1,
        Depth: 1,
        ..Default::default()
    })
    .unwrap();
    submit_and_wait(&mut list);
    let actual = unsafe {
        state.0.check_dispatch_status().unwrap();
        std::slice::from_raw_parts(out.contents().as_ptr().cast::<u32>(), expected.len())
    };
    assert_eq!(actual, expected);
}

#[test]
#[ignore = "requires Metal 4 ray tracing and native shader policy"]
fn vector_calls_across_profiles() {
    let mut rows = Vec::new();
    let mut expected = Vec::new();
    for (i, ([x, y], distance)) in RAYS.into_iter().zip(DISTANCES).enumerate() {
        let words = (1..=25).map(|j| 32 * i as u32 + j).collect::<Vec<_>>();
        let weights = (1..=9).chain(21..=36);
        let sum = words.iter().zip(weights).map(|(x, w)| x * w).sum::<u32>();
        rows.extend([x.to_bits(), y.to_bits()]);
        rows.extend(words);
        let dx = (x - 0.5).abs().max(0.25);
        let dy = (y - 0.5).abs().max(0.125);
        let bits = u32::from(x > 0.3 && y > 0.3) | (u32::from(x < 0. || y < 0.) << 1);
        expected.extend([
            distance.to_bits(),
            (dy * 2. + dx * 4.).to_bits(),
            bits | (sum << 2),
            0xcccc_cccc,
        ]);
    }
    expected.extend_from_slice(&rows[2..11]);
    expected.extend([0xcccc_cccc; 3]);
    dispatch(
        include_bytes!("../fixtures/native_vector.dxil"),
        LAUNCHER,
        "DistanceHit",
        "DistanceMiss",
        bytes_of(&rows),
        &expected,
    );
}

#[test]
#[ignore = "requires Metal 4 ray tracing and native shader policy"]
fn scalar_payload_and_aliases() {
    distance(LAUNCHER, "DistanceHit", "DistanceMiss")
}

#[test]
#[ignore = "optional external DXIL with scalar distance closest hit and preserving miss"]
fn external_scalar_payload() {
    let get = |name| std::env::var(name).unwrap_or_else(|_| panic!("set {name}"));
    let bytes = std::fs::read(get("PORT_NATIVE_RAY_DISTANCE_LIBRARY")).unwrap();
    distance(
        &bytes,
        &get("PORT_NATIVE_RAY_CLOSEST"),
        &get("PORT_NATIVE_RAY_MISS"),
    )
}
