use super::*;
use crate::spirv_metal::{MetalTarget, MetalToolchain};
use std::path::Path;

mod fixture {
    include!("../../../tests/fixtures/vulkan_compute.rs");
}

fn request(stages: Vec<StageRequest>) -> ProgramRequest {
    let graphics = (stages[0].stage != COMPUTE).then(|| GraphicsState {
        topology: 3,
        bindings: vec![],
        attributes: vec![],
        colors: vec![37],
        depth: 0,
        stencil: 0,
        samples: 1,
    });
    ProgramRequest {
        driver: DriverAbi {
            version: [1, 4, 0],
            metadata_version: 1,
            flip_y: true,
            argument_buffers: false,
        },
        stages,
        sets: vec![],
        pushes: vec![],
        graphics,
    }
}

fn stage(kind: u32, words: Vec<u32>) -> StageRequest {
    StageRequest {
        stage: kind,
        words,
        entry: "main".into(),
        specialization: vec![],
    }
}

fn descriptor(binding: u32, kind: u32, stages: u32) -> Descriptor {
    Descriptor {
        binding,
        kind,
        stages,
        count: 1,
    }
}

fn source(output: &DirectStage) -> String {
    assert_eq!(output.words[0], MSL_SOURCE);
    let bytes: Vec<_> = output.words[1..]
        .iter()
        .flat_map(|w| w.to_le_bytes())
        .collect();
    String::from_utf8(bytes)
        .unwrap()
        .trim_end_matches('\0')
        .to_owned()
}

fn authored(kind: u32, wgsl: &str) -> StageRequest {
    use naga::{back::spv, valid::*};
    let module = naga::front::wgsl::parse_str(wgsl).unwrap();
    let info = Validator::new(ValidationFlags::all(), Capabilities::all())
        .validate(&module)
        .unwrap();
    let options = spv::Options {
        lang_version: (1, 3),
        flags: spv::WriterFlags::empty(),
        zero_initialize_workgroup_memory: spv::ZeroInitializeWorkgroupMemoryMode::None,
        ..Default::default()
    };
    stage(
        kind,
        spv::write_vec(&module, &info, &options, None).unwrap(),
    )
}

#[test]
fn ordinary_compute_keeps_stock_support_and_checks_replay_metadata() {
    let mut r = request(vec![stage(COMPUTE, fixture::COMPUTE.to_vec())]);
    r.driver.metadata_version = 0;
    r.sets = vec![vec![
        descriptor(7, 9, COMPUTE),
        descriptor(3, 7, COMPUTE),
        descriptor(0, 6, COMPUTE),
    ]];
    r.pushes.push(PushRange {
        stages: COMPUTE,
        offset: 0,
        size: 4,
    });
    let a = compile_program(&r).unwrap().remove(0);
    assert!(a.submission_size(true).is_err());
    assert_eq!(a.submission_size(false).unwrap(), a.words.len() * 4);
    assert_eq!(a.info.workgroup, Some([4, 2, 1]));
    assert_eq!(a.info.used_bindings, [(0, 3), (0, 7)]);
    assert!(source(&a).contains("[[buffer(3)]]"));
    r.stages[0].specialization.push((11, 0x8000_0001));
    assert_ne!(a.words, compile_program(&r).unwrap()[0].words);
    let mut saved = a.info.clone();
    saved.sizes_buffer = Some(29);
    assert!(driver_bindings(&r, 0, &saved).is_err());
    saved = a.info.clone();
    saved.workgroup = None;
    assert!(driver_bindings(&r, 0, &saved).is_err());
    r.sets[0][0].kind = 6;
    assert!(compile_program(&r).is_err());
}

#[test]
fn pair_uses_locations_in_stage_order_and_declines_mismatches() {
    let v = authored(
        VERTEX,
        "
        struct Out { @builtin(position) pos: vec4f, @location(4) c: vec3f }
        @vertex fn main(@location(2) p: vec2f) -> Out { return Out(vec4f(p,0,1), vec3f(p,1)); }",
    );
    let f = authored(
        FRAGMENT,
        "@fragment fn main(@location(4) c: vec3f) -> @location(0) vec4f { return vec4f(c,1); }",
    );
    let mut r = request(vec![f, v]);
    let g = r.graphics.as_mut().unwrap();
    g.bindings.push(VertexBinding {
        binding: 5,
        stride: 12,
        rate: 1,
    });
    g.attributes.push(VertexAttribute {
        location: 2,
        binding: 5,
        format: 103,
        offset: 4,
    });
    let outputs = compile_program(&r).unwrap();
    assert_eq!(outputs[1].info.used_attributes, [2]);
    assert!(source(&outputs[1]).contains("[[attribute(2)]]"));
    r.driver.flip_y = false;
    assert_ne!(outputs[1].words, compile_program(&r).unwrap()[1].words);
    r.driver.metadata_version = 0;
    assert!(compile_program(&r)
        .unwrap_err()
        .to_string()
        .contains("metadata v1"));
    r.driver.metadata_version = 1;
    r.graphics.as_mut().unwrap().attributes[0].format = 100;
    let scalar = source(&compile_program(&r).unwrap()[1]);
    assert!(scalar.contains("metal::float2(pf_fetch_data."));
    assert!(
        scalar.contains(", 0)") && scalar.contains("pf_fetch_input pf_fetch_data [[stage_in]]")
    );
    r.graphics.as_mut().unwrap().attributes[0].format = 101;
    assert!(compile_program(&r)
        .unwrap_err()
        .to_string()
        .contains("vertex attribute"));
    r.graphics.as_mut().unwrap().attributes[0].format = 103;
    r.stages[0] = authored(
        FRAGMENT,
        "@fragment fn main(@location(4) c: vec2f) -> @location(0) vec4f { return vec4f(c,0,1); }",
    );
    assert!(compile_program(&r)
        .unwrap_err()
        .to_string()
        .contains("varying location 4"));
}

fn shared_kernel() -> ProgramRequest {
    let mut r = request(vec![authored(
        COMPUTE,
        include_str!("../../../tests/fixtures/vulkan_lengths.wgsl"),
    )]);
    r.sets = vec![vec![descriptor(9, 7, COMPUTE), descriptor(1, 6, COMPUTE)]];
    r
}

#[test]
fn runtime_lengths_follow_metal_slots_and_shared_storage_is_static() {
    let mut r = shared_kernel();
    let stage = compile_program(&r).unwrap().remove(0);
    let text = source(&stage);
    assert_eq!(stage.info.sizes_buffer, Some(29));
    assert!(
        text.contains("pf_bytes[1]") && text.contains(" / 16u)"),
        "{text}"
    );
    assert!(
        text.contains("threadgroup_barrier(") && !text.contains("[[threadgroup("),
        "{text}"
    );
    r.driver.metadata_version = 0;
    assert!(compile_program(&r).is_err());
    r.driver.metadata_version = 1;
    r.sets[0][1].count = 29;
    assert!(compile_program(&r).is_err());
}

#[test]
fn argument_mode_without_sets_keeps_discrete_push_index() {
    let mut r = request(vec![authored(
        VERTEX,
        "@vertex fn main() -> @builtin(position) vec4f { return vec4f(0,0,0,1); }",
    )]);
    r.driver.argument_buffers = true;
    let info = compile_program(&r).unwrap().remove(0).info;
    let n = u32::MAX;
    assert_eq!(driver_bindings(&r, 0, &info).unwrap(), [[n; 5]]);
    r.pushes.push(PushRange {
        stages: VERTEX,
        offset: 0,
        size: 4,
    });
    assert_eq!(
        driver_bindings(&r, 0, &info).unwrap(),
        [[n; 5], [n, 0, 0, n, n]]
    );
}

#[test]
fn inactive_argument_descriptors_take_ids_without_exhausting_discrete_slots() {
    let mut r = shared_kernel();
    r.sets[0].extend((10..60).map(|binding| descriptor(binding, 7, COMPUTE)));
    r.sets[0].extend((60..85).map(|binding| descriptor(binding, 0, COMPUTE)));
    r.sets[0][1].count = 42;
    assert!(compile_program(&r).is_err());
    r.driver.argument_buffers = true;
    let stage = compile_program(&r).unwrap().remove(0);
    assert_eq!(stage.info.used_bindings, [(0, 9)]);
    assert_eq!(driver_bindings(&r, 0, &stage.info).unwrap()[1][2], 43);
    assert!(source(&stage).contains("pf_mvk_sizes_0[43]"));
}

#[test]
fn build_external_direct_programs_when_configured() {
    let Some(root) = std::env::var_os("PORT_TEST_VULKAN_SAMPLES") else {
        return;
    };
    let read = |kind, file: &str| {
        let bytes = std::fs::read(Path::new(&root).join(file)).unwrap();
        eprintln!("{file} {:032x}", crate::hash::hash128(&bytes));
        stage(
            kind,
            bytes
                .chunks_exact(4)
                .map(|b| u32::from_le_bytes(b.try_into().unwrap()))
                .collect(),
        )
    };
    let triangle = request(vec![
        read(VERTEX, "triangle.vert.spv"),
        read(FRAGMENT, "triangle.frag.spv"),
    ]);
    let mut imgui = request(vec![
        read(VERTEX, "imgui.vert.spv"),
        read(FRAGMENT, "imgui.frag.spv"),
    ]);
    let g = imgui.graphics.as_mut().unwrap();
    g.bindings.push(VertexBinding {
        binding: 3,
        stride: 20,
        rate: 0,
    });
    g.attributes = [(0, 103, 0), (1, 103, 8), (2, 37, 16)]
        .map(|(location, format, offset)| VertexAttribute {
            location,
            binding: 3,
            format,
            offset,
        })
        .to_vec();
    imgui.pushes.push(PushRange {
        stages: VERTEX,
        offset: 0,
        size: 64,
    });
    imgui.sets.push(vec![descriptor(0, 1, FRAGMENT)]);
    let mut separate = request(vec![
        read(
            VERTEX,
            "separate_image_sampler/glsl/separate_image_sampler.vert.spv",
        ),
        read(
            FRAGMENT,
            "separate_image_sampler/glsl/separate_image_sampler.frag.spv",
        ),
    ]);
    let g = separate.graphics.as_mut().unwrap();
    g.bindings.push(VertexBinding {
        binding: 3,
        stride: 32,
        rate: 0,
    });
    g.attributes = [(0, 106, 0), (1, 103, 12), (2, 106, 20)]
        .map(|(location, format, offset)| VertexAttribute {
            location,
            binding: 3,
            format,
            offset,
        })
        .to_vec();
    separate.sets = vec![
        vec![descriptor(0, 6, VERTEX), descriptor(1, 2, FRAGMENT)],
        vec![descriptor(0, 0, FRAGMENT)],
    ];
    let mut particles = request(vec![read(
        COMPUTE,
        "compute_nbody/glsl/particle_integrate.comp.spv",
    )]);
    particles
        .sets
        .push(vec![descriptor(0, 7, COMPUTE), descriptor(1, 6, COMPUTE)]);
    particles.stages[0].specialization.push((0, 4));
    let mut forces = request(vec![read(
        COMPUTE,
        "compute_nbody/glsl/particle_calculate.comp.spv",
    )]);
    forces.sets = particles.sets.clone();
    forces.stages[0].specialization = vec![
        (0, 4),
        (1, 4),
        (2, 0.25f32.to_bits()),
        (3, 1f32.to_bits()),
        (4, 1f32.to_bits()),
    ];
    let mut dynamic = request(vec![authored(
        COMPUTE,
        include_str!("../../../tests/fixtures/vulkan_dynamic.wgsl"),
    )]);
    dynamic.sets = vec![
        vec![descriptor(1, 3, COMPUTE), descriptor(6, 8, COMPUTE)],
        vec![descriptor(5, 9, COMPUTE)],
    ];
    let mut raster = request(vec![
        authored(
            VERTEX,
            include_str!("../../../tests/fixtures/vulkan_raster_vertex.wgsl"),
        ),
        authored(
            FRAGMENT,
            include_str!("../../../tests/fixtures/vulkan_raster_fragment.wgsl"),
        ),
    ]);
    let g = raster.graphics.as_mut().unwrap();
    g.colors.push(37);
    g.bindings.push(VertexBinding {
        binding: 3,
        stride: 32,
        rate: 0,
    });
    g.attributes = vec![
        VertexAttribute {
            location: 0,
            binding: 3,
            format: 103,
            offset: 0,
        },
        VertexAttribute {
            location: 1,
            binding: 3,
            format: 106,
            offset: 12,
        },
    ];
    raster.sets.push(vec![descriptor(5, 7, VERTEX | FRAGMENT)]);
    let mut target = MetalTarget::macos(14, 0);
    target.msl = MslCompileOptions::legacy_msl31();
    let tools = MetalToolchain::discover(target).unwrap();
    for (name, mut r) in [
        ("triangle", triangle),
        ("imgui", imgui),
        ("separate", separate),
        ("particles", particles),
        ("forces", forces),
        ("shared", shared_kernel()),
        ("dynamic", dynamic),
        ("raster", raster),
    ] {
        for args in [false, true] {
            r.driver.argument_buffers = args;
            for stage in compile_program(&r).unwrap_or_else(|e| panic!("{name}: {e}")) {
                if name == "particles" {
                    assert_eq!(stage.info.workgroup, Some([4, 1, 1]));
                }
                let text = source(&stage);
                let lib = tools
                    .compile(&text)
                    .unwrap_or_else(|e| panic!("{name}: {e}\n{text}"));
                assert!(lib.starts_with(b"MTLB"));
                eprintln!(
                    "{name} args={args} {:?} MTLB bytes={}",
                    stage.info,
                    lib.len()
                );
            }
        }
    }
}

#[test]
fn argument_layout_counts_other_stages_and_checks_dynamic_indices() {
    let mut r = shared_kernel();
    r.driver.argument_buffers = true;
    let earlier = descriptor(4, 8, VERTEX);
    r.sets.push(vec![]);
    r.sets[0].push(earlier);
    r.sets[0][0].kind = 9;
    let stage = compile_program(&r).unwrap().remove(0);
    assert_eq!(stage.info.sizes_buffer, None);
    assert_eq!(
        driver_bindings(&r, 0, &stage.info).unwrap(),
        [
            [u32::MAX, u32::MAX, 30, u32::MAX, u32::MAX],
            [0, 9, 3, u32::MAX, u32::MAX],
            [u32::MAX, 1, 0, 9, 1],
        ]
    );
    let msl = source(&stage);
    assert!(
        msl.contains("pf_mvk_offsets[1]") && msl.contains("pf_mvk_sizes_0[3]"),
        "{msl}"
    );
    let mut stale = stage.info;
    stale.sizes_buffer = Some(29);
    assert!(driver_bindings(&r, 0, &stale).is_err());
    r.driver.metadata_version = 0;
    assert!(compile_program(&r).is_err());
}
