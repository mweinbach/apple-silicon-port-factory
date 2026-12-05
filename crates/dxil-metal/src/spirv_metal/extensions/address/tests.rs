use super::*;
use crate::spirv_metal::*;

mod fixtures;
mod reject;

const SAMPLES: [&str; 7] = [
    "buffer_device_address/glsl/update_vbo.comp.spv",
    "buffer_device_address/glsl/render.vert.spv",
    "buffer_device_address/slang/update_vbo.comp.spv",
    "buffer_device_address/slang/render.vert.spv",
    "device_fault/glsl/update_vbo.comp.spv",
    "device_fault/glsl/render.vert.spv",
    "multi_draw_indirect/cull_address.comp.spv",
];

const FRAGMENTS: [&str; 3] = [
    "buffer_device_address/glsl/render.frag.spv",
    "buffer_device_address/slang/render.frag.spv",
    "device_fault/glsl/render.frag.spv",
];

fn original(name: &str) -> Vec<u8> {
    // Pin the test inputs at Vulkan-Samples 65d2ec56 before submitting work
    // with host data laid out for these exact interfaces.
    const HASHES: [u128; 10] = [
        0xbd60162c46ccaf64a90cf2b8464dae00,
        0xd9814637a1b4ec13128426f4d5d19baf,
        0xcda269eef5281577a27bef1d16f4d302,
        0xfd5d91a4520d6c70df70cdae6d5419e7,
        0x680105537bbaa7e22a5e36962e8c7a25,
        0xd9814637a1b4ec13128426f4d5d19baf,
        0x73671adccb324556477dc219482b93cc,
        0xf0666148a7d055dc58843d6e0b9ee1d0,
        0x7f44faa72cff44117f732a38a5c33e5f,
        0xf0666148a7d055dc58843d6e0b9ee1d0,
    ];
    let root = std::path::PathBuf::from(
        std::env::var_os("PORT_TEST_VULKAN_SAMPLES").expect("Vulkan-Samples shaders directory"),
    );
    let i = SAMPLES
        .into_iter()
        .chain(FRAGMENTS)
        .position(|n| n == name)
        .unwrap();
    let data = std::fs::read(root.join(name)).unwrap();
    assert_eq!(
        crate::hash::hash128(&data),
        HASHES[i],
        "unexpected input for {name}"
    );
    data
}

#[test]
#[ignore = "requires the tagged Vulkan-Samples shaders directory"]
fn original_translations() {
    use Direction::{Read, Write};
    let expected: [&[_]; 7] = [
        &[Read, Write],
        &[Read, Read],
        &[Read, Write],
        &[Read, Read],
        &[Read, Write, Write],
        &[Read, Read],
        &[Write],
    ];
    for (name, directions) in SAMPLES.into_iter().zip(expected) {
        let bytes = original(name);
        let source = ShaderSource::Spirv(&bytes);
        let options = ShaderOptions::default();
        let shader = translate(source, &options, MslCompileOptions::default())
            .unwrap_or_else(|e| panic!("{name}: {e}"));
        let accesses = contract(&shader).accesses;
        let actual: Vec<_> = accesses.iter().map(|a| a.direction).collect();
        assert_eq!(actual, directions, "{name}");
        // Legalizing the address representation needs Metal u64. Preserve
        // the capabilities the original Vulkan module actually declared.
        assert!(!shader
            .spirv_capabilities()
            .contains(&(spirv::Capability::Int64 as u32)));
        let plan = shader.bindings();
        if name == SAMPLES[6] {
            assert!(plan.push_constants.is_none());
            let mut bindings: Vec<_> = plan
                .resources
                .iter()
                .map(|r| (r.source.space, r.source.slot))
                .collect();
            bindings.sort();
            assert_eq!(bindings, [(0, 0), (0, 2), (0, 4)]);
        } else {
            assert!(plan.resources.is_empty());
            assert_eq!(
                plan.push_constants.unwrap().size,
                if name.ends_with(".vert.spv") { 80 } else { 16 }
            );
            assert_eq!(accesses[0].lanes[0].kind, LaneKind::Address64);
        }
        eprintln!("{name} {actual:?} request {:032x}", shader.request_key());
    }
}

fn bytes(words: &[u32]) -> Vec<u8> {
    words.iter().flat_map(|w| w.to_le_bytes()).collect()
}

fn translated(words: &[u32], options: &ShaderOptions) -> Result<ShaderTranslation, Error> {
    translate(
        ShaderSource::Spirv(&bytes(words)),
        options,
        MslCompileOptions::metal41(false),
    )
}

fn reflection(shader: &ShaderTranslation) -> serde_json::Value {
    serde_json::from_str(&shader.translation().reflection.json).unwrap()
}

fn contract(shader: &ShaderTranslation) -> AddressRequirements {
    assert!(shader.spirv_capabilities().contains(&CAP));
    let json = reflection(shader);
    assert_eq!(json["ir_interface"]["has_extensions"], true);
    assert_eq!(
        json["requirements"],
        serde_json::to_value(shader.requirements()).unwrap()
    );
    AddressRequirements::parse(json["requirements"][REQUIREMENT].as_str().unwrap()).unwrap()
}

#[test]
fn original_interface_and_recursive_pointer_layout() {
    let mut options = ShaderOptions::default();
    options.bindings.push_constant_buffer = 11;
    let shader = translated(&fixtures::linked(8), &options).unwrap();
    let plan = shader.bindings();
    let push = plan.push_constants.unwrap();
    assert_eq!((push.buffer, push.size, push.alignment), (11, 16, 8));
    assert!(plan.resources.is_empty() && plan.sizes_buffer.is_none());
    let accesses = contract(&shader).accesses;
    assert_eq!(accesses.len(), 2);
    assert_eq!(accesses[0].direction, Direction::Read);
    assert_eq!(accesses[1].direction, Direction::Write);
    assert_eq!(accesses[0].lanes, accesses[1].lanes);
    use LaneKind::*;
    let lanes: Vec<_> = accesses[0]
        .lanes
        .iter()
        .map(|l| (l.offset, l.kind))
        .collect();
    assert_eq!(
        lanes,
        [(0, Address64), (10, Bits16), (12, Bits16), (16, Bits64)]
    );
    assert_eq!(accesses[0].extent().unwrap(), 24);
    let src = &shader.translation().msl_source;
    // Addresses and u64 share one raw transfer. Both 16-bit types share another.
    assert_eq!(src.matches("sizeof(ulong)").count(), 2);
    assert_eq!(src.matches("sizeof(ushort)").count(), 2);
    assert!(src.contains("[[buffer(11)]]"));
}

#[test]
fn padded_push_table_changes_binding_size_but_preserves_physical_transfers() {
    let mut options = ShaderOptions::default();
    options.bindings.push_constant_buffer = 11;
    let tight = translated(&fixtures::linked(8), &options).unwrap();
    let padded = translated(&fixtures::linked(16), &options).unwrap();
    let plan = padded.bindings();
    let push = plan.push_constants.unwrap();
    assert_eq!((push.buffer, push.size, push.alignment), (11, 32, 8));
    assert!(plan.resources.is_empty() && plan.sizes_buffer.is_none());
    assert_eq!(contract(&padded), contract(&tight));
    assert_ne!(padded.request_key(), tight.request_key());
}

#[test]
fn specialization_changes_physical_footprints_and_identity() {
    let opts = ShaderOptions::default();
    let words = fixtures::packed();
    let default = translated(&words, &opts).unwrap();
    let mut smaller = opts.clone();
    smaller.constants.insert("7".into(), 0.);
    let single = translated(&words, &smaller).unwrap();
    assert_ne!(default.request_key(), single.request_key());
    for (shader, count) in [(&default, 2), (&single, 1)] {
        let json = reflection(shader);
        let spec = &json["spirv_specialization"][0];
        assert_eq!(spec["spec_id"], 7);
        assert_eq!(spec["bits"], count - 1);
        assert_eq!(spec["supplied"], count == 1);
        let a = contract(shader).accesses;
        let offsets = |i: usize| a[i].lanes.iter().map(|l| l.offset).collect::<Vec<_>>();
        assert_eq!(offsets(0), [0, 4, 12, 16, 24, 28]);
        assert_eq!(offsets(1), [0, 4, 8, 16, 20, 24]);
        assert_eq!(offsets(2), [0, 12, 24]);
        assert_eq!(offsets(3), [0, 4, 8]);
        assert_eq!(a[4].lanes.len(), 7 * count);
        assert_eq!(a[4].lanes, a[5].lanes);
        assert_eq!(a[5].extent().unwrap(), (32 * count - 4) as u64);
    }
}

#[test]
fn specialization_keeps_only_retained_calls_and_repeated_emission_is_stable() {
    let data = bytes(&fixtures::alias());
    for optimize in [false, true] {
        let options = ShaderOptions {
            constants: [("6".into(), 0.)].into(),
            optimize,
            ..Default::default()
        };
        let prepared = prepare(ShaderSource::Spirv(&data), &options).unwrap();
        assert!(prepared.has_extensions());
        let emit = || {
            prepared
                .emit_vulkan(&options.bindings, MslCompileOptions::default())
                .unwrap()
        };
        let shader = emit();
        assert_eq!(shader.request_key(), emit().request_key());
        let a = contract(&shader).accesses;
        assert_eq!(a.len(), if optimize { 5 } else { 6 });
        assert_eq!(a[1].lanes[0].kind, LaneKind::Address64);
        assert_eq!(a[2].direction, Direction::Read);
        assert_eq!(a[1].lanes, a[2].lanes);
        assert_eq!(
            shader
                .translation()
                .msl_source
                .matches("__builtin_memcpy")
                .count(),
            a.len()
        );
    }
}

#[test]
fn endian_normalization_preserves_code_and_original_bytes_in_key() {
    let words = fixtures::fragment();
    let swapped: Vec<_> = words.iter().map(|w| w.swap_bytes()).collect();
    let translate = |w: &[u32]| translated(w, &ShaderOptions::default()).unwrap();
    let (a, b) = (translate(&words), translate(&swapped));
    assert_eq!(a.translation().msl_source, b.translation().msl_source);
    assert_eq!(contract(&a), contract(&b));
    assert_ne!(a.request_key(), b.request_key());
    let access = &contract(&a).accesses[0];
    assert_eq!((access.alignment, access.extent().unwrap()), (4, 16));
    assert_eq!(access.checked_address(0x1000, 20, 4).unwrap(), 0x1004);
}

fn validate(data: &[u8], scalar: bool) {
    use std::{
        io::Write,
        process::{Command, Stdio},
    };
    for target in ["vulkan1.3", "vulkan1.4"] {
        let mut cmd = Command::new("spirv-val");
        cmd.args(["--target-env", target]);
        if scalar {
            cmd.arg("--scalar-block-layout");
        }
        let mut process = cmd.stdin(Stdio::piped()).spawn().unwrap();
        process.stdin.take().unwrap().write_all(data).unwrap();
        assert!(process.wait().unwrap().success(), "{target}");
    }
}

// This checks internal typing and framing, including the private declarations
// carrying through Naga. Only completed Metal output has execution semantics.
fn validate_lowering(mut words: Vec<u32>, scalar: bool) -> Vec<u32> {
    validate(&bytes(&words), scalar);
    let mut extensions = Vec::new();
    super::lower(&mut words, &Default::default(), &mut extensions).unwrap();
    assert_eq!(extensions.len(), 1);
    validate(&bytes(&words), false);
    words
}

#[test]
#[ignore = "requires Khronos spirv-val"]
fn authored_validation() {
    validate_lowering(fixtures::alias(), false);
    validate_lowering(fixtures::packed(), true);
    validate_lowering(fixtures::fragment(), false);
    for stride in [8, 16] {
        // The physical pass has reduced each pointer in the push array to
        // u64. Validate the common layout pass on that exact representation.
        let mut words = validate_lowering(fixtures::linked(stride), false);
        spv::layout::lower(&mut words).unwrap();
        validate(&bytes(&words), false);
    }
    validate(&bytes(&reject::volatile()), false);
    validate(&bytes(&reject::atomic()), false);
    validate(&bytes(&reject::copy()), false);
}

#[test]
#[ignore = "requires the tagged Vulkan-Samples shaders and Khronos spirv-val"]
fn original_validation() {
    for name in SAMPLES {
        validate_lowering(spv::words(&original(name)).unwrap(), false);
    }
}

#[test]
#[ignore = "requires the tagged Vulkan-Samples shaders, spirv-val and offline iOS Metal tools"]
fn original_mobile_libraries() {
    for target in [MetalTarget::ios(26, 0), MetalTarget::ios_simulator(26, 0)] {
        let tools = MetalToolchain::discover(target).unwrap();
        eprintln!("offline producer {}", tools.identity());
        for name in SAMPLES {
            let input = original(name);
            validate(&input, false);
            let options = ShaderOptions::default();
            let prepared = prepare(ShaderSource::Spirv(&input), &options).unwrap();
            let shader = prepared
                .emit_vulkan(&options.bindings, tools.msl_options())
                .unwrap();
            assert!(!contract(&shader).accesses.is_empty());
            let compiled = shader
                .compile(&tools)
                .unwrap_or_else(|e| panic!("{name}: {e}"));
            target.check_deployment(&compiled.metallib).unwrap();
            eprintln!(
                "offline {name} {:032x} {} bytes",
                compiled.key,
                compiled.metallib.len()
            );
        }
    }
}

#[cfg(all(feature = "metal", target_os = "macos"))]
mod gpu;
