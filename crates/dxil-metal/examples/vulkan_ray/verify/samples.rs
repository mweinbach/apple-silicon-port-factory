//! A known scene and CPU expectations for the public, externally supplied
//! binaries. Nothing in the compiler depends on a sample path or shader body.
use super::*;
use gpu::*;
use ray::{BufferView as View, Kind, Resource as R};

const GUARD: [f32; 4] = [-9.; 4];
const TEX: [f32; 4] = [0.25, 0.5, 0.75, 1.];
const SKY: [f32; 4] = [0., 0., 0.2, 0.];
// Center ray starts at (.25,0,-2) with dx/dz=3/16. At z=0,
// world X=5/8 and object X=1/8. The neighboring rays miss the triangle.
const BARY: [f32; 3] = [0.1875, 0.3125, 0.5];
const CUSTOM: u32 = 2;
const SELECTED: usize = 19;

/// Separate dispatch using the original reflection raygen and primary miss.
/// The caller supplies one explicit zero triangle record. A hit preserves the
/// initial black payload through the bounded loop. A miss writes gray once.
pub fn zero_hit(root: &Path) {
    let [request]: [program::Group; 1] =
        serde_json::from_str(include_str!("../../vulkan-coverage/samples-zero-hit.json")).unwrap();
    let package = dxil_metal::vulkan_store::programs::Package::open(root).unwrap();
    let mut absent = request.clone();
    absent.ray_groups = None;
    assert!(package.lookup(&absent).is_err());
    let (record, _) = package.lookup(&request).unwrap();
    let gpu = Gpu::new();
    let library = package.load(&gpu.d, &request).unwrap();
    let functions: [Function; 1] = record.functions.clone().try_into().unwrap();
    let interface = record.interface.clone();
    let p = Program {
        pipeline: ray::pipeline(&gpu.d, &library, &functions, &interface).unwrap(),
        plan: ray::Interface::decode(&interface, &functions).unwrap(),
        functions,
        interface,
    };
    assert_eq!(p.plan.groups, request.ray_groups);
    assert_eq!(p.plan.record_min_bytes, [0; 3]);
    let cam = gpu.buffer(&camera(0, 0));
    for (x, center_hit) in [(0.5, true), (100., false)] {
        let scene = gpu.scene(false, true, x, CUSTOM);
        let output = gpu.texture(4, GUARD, true);
        let bindings = p
            .plan
            .bindings
            .iter()
            .map(|b| match (b.kind, b.set, b.binding) {
                (Kind::Scene, Some(0), Some(0)) => R::Scene {
                    top: &scene.top,
                    bases: &[0],
                    has_boxes: false,
                    has_position_data: true,
                },
                (Kind::StorageImage, Some(0), Some(1)) => R::Images(vec![&output]),
                (Kind::Uniform, Some(0), Some(2)) => R::Buffer(View::whole(&cam)),
                _ => panic!("unexpected reflection binding {b:?}"),
            })
            .collect();
        gpu.dispatch(
            &p,
            Some(&scene),
            ray::Launch {
                grid: [3, 1, 1],
                bindings,
                physical: vec![],
                records: vec![],
                invocations: None,
            },
        )
        .unwrap();
        let actual = pixels(&output);
        let gray = [0.3, 0.3, 0.3, 0.];
        close(&actual[0], &gray);
        close(&actual[1], if center_hit { &[0.; 4] } else { &gray });
        close(&actual[2], &gray);
        assert_eq!(actual[3], GUARD);
        println!("zero triangle record, translation {x}, pixels {actual:?}");
    }
}

fn camera(mode: u32, hint: u32) -> [u32; 35] {
    let mut w = [0; 35];
    for i in [0, 5, 10, 15, 21, 26, 31] {
        w[i] = 1f32.to_bits();
    }
    w[12] = 0.25f32.to_bits();
    w[14] = (-2f32).to_bits();
    w[16] = 1.5f32.to_bits();
    w[28] = 0.1875f32.to_bits();
    w[32] = mode;
    w[33] = hint;
    w
}

fn homogeneous(v: [f32; 3], a: f32) -> [f32; 4] {
    [v[0], v[1], v[2], a]
}
fn scaled(s: f32, a: f32) -> [f32; 4] {
    [TEX[0] * s, TEX[1] * s, TEX[2] * s, a]
}
fn flame(a: f32) -> [f32; 4] {
    scaled(2. * (0.8 + 0.2 * (0.625f32 * 10.).sin()), a)
}

fn positions(name: &str, mode: u32) -> [f32; 3] {
    if name.contains("hlsl") {
        // Its binary has constant zero vertices. Mode 0 normalizes zero.
        assert_eq!(mode, 1);
        [0.; 3]
    } else if mode == 1 {
        [0.125, 0., 0.]
    } else if name.contains("slang") {
        // This binary includes translation (multiplies by float4(normal,1)).
        [-1. / 5f32.sqrt(), 0., 2. / 5f32.sqrt()]
    } else {
        [0., 0., 1.]
    }
}

fn seed() -> Vec<u32> {
    let mut w = vec![0; ray::INVOCATION_WORDS as usize + 4];
    w[0] = 0.625f32.to_bits();
    w[2] = (-2f32).to_bits();
    w[6] = 1f32.to_bits();
    w[7] = 2f32.to_bits();
    w[8] = 0.125f32.to_bits();
    w[10] = w[2];
    w[14] = w[6];
    w[15] = 255;
    w[17] = CUSTOM;
    w[20] = 255;
    for i in [24, 28, 32, 36, 40, 44] {
        w[i] = 1f32.to_bits();
    }
    w[33] = 0.5f32.to_bits();
    w[45] = (-0.5f32).to_bits();
    w[48..57].copy_from_slice(&TRI.map(f32::to_bits));
    w[57] = BARY[1].to_bits();
    w[58] = BARY[2].to_bits();
    for (i, x) in w[65..].iter_mut().enumerate() {
        *x = (0.25f32 * (i + 1) as f32).to_bits();
    }
    w
}

fn single(name: &str, mode: u32, before: &[u32], after: &[u32]) {
    let mut expected = before.to_vec();
    let dst = &mut expected[65..];
    let set = |dst: &mut [u32], v: &[f32]| {
        for (d, x) in dst.iter_mut().zip(v) {
            *d = x.to_bits();
        }
    };
    if name.ends_with("-missShadow") {
        dst[0] = 0;
    } else if name.ends_with("-miss") {
        if name.contains("reflection") {
            for i in 0..3 {
                dst[i] = (0.3 * f32::from_bits(dst[3 + i])).to_bits();
            }
            dst[6] = 1;
        } else if name.contains("invocation_reorder-slang") {
            set(dst, &[0.2, 0.35, 0.6]);
        } else if name.contains("extended") || name.contains("invocation_reorder") {
            dst[7] = 100f32.to_bits();
            dst[11] = 10000f32.to_bits();
        } else {
            set(dst, &SKY[..3]);
        }
    } else if name.contains("-basic-") {
        set(dst, &BARY);
    } else if name.contains("position_fetch") {
        set(dst, &positions(name, mode));
    } else {
        let (color, kind) = if name.ends_with("_normal") {
            (scaled(0.3, 0.3), 0.)
        } else if name.ends_with("_refraction") {
            ([1.01, 0., 0., 0.], 1.)
        } else if name.ends_with("_flame") {
            (flame(1.), 2.)
        } else {
            (TEX, 0.)
        };
        set(dst, &color);
        set(&mut dst[4..], &[0.625, 0., 0., kind]);
        set(&mut dst[8..], &[0., 0., 1., 2.]);
    }
    println!(
        "incoming -> {:?}",
        after[65..78]
            .iter()
            .copied()
            .map(f32::from_bits)
            .collect::<Vec<_>>()
    );
    for (i, (&actual, &want)) in after.iter().zip(&expected).enumerate() {
        if want == before[i] || want == 1 || want == 0 {
            assert_eq!(actual, want, "word {i}");
        } else {
            close(&[f32::from_bits(actual)], &[f32::from_bits(want)]);
        }
    }
}

fn group(name: &str, mode: u32, base: u32, occluded: bool, pixels: &[[f32; 4]]) {
    println!("mode={mode} base={base} -> {pixels:?}");
    assert_eq!(pixels[3], GUARD);
    let bary = name.ends_with("-bary");
    let (hit, miss) = if name.starts_with("basic") {
        (homogeneous(BARY, 0.), SKY)
    } else if name.starts_with("position_fetch") {
        (homogeneous(positions(name, mode), 0.), SKY)
    } else if name.starts_with("reflection") {
        // Half the attenuated Lambert term plus the reflected sky.
        // Shadow uses a distinct boolean payload, with closest hit skipped.
        let visibility = if occluded { 0.3 } else { 1. };
        (
            homogeneous(
                [0.3, 0.6, 0.9].map(|v| visibility * v / (2. * 3f32.sqrt()) + 0.15),
                0.,
            ),
            [0.3, 0.3, 0.3, 0.],
        )
    } else if bary {
        (homogeneous(BARY, 1.), [0.; 4])
    } else if name.starts_with("extended") {
        (TEX, [0.; 4])
    } else {
        (
            match base {
                0 => scaled(0.3, 1.),
                1 => [0.; 4],
                2 => flame(0.1),
                _ => unreachable!(),
            },
            [0.; 4],
        )
    };
    close(&pixels[1], &hit);
    // Only the extended barycentric paths forward an undefined incoming
    // color on primary misses. The reorder binaries explicitly initialize it.
    if !(bary && name.starts_with("extended")) {
        for i in [0, 2] {
            close(&pixels[i], &miss);
        }
    }
}

pub fn check(gpu: &Gpu, p: &Program, name: &str) {
    let solo = p.plan.groups.is_none();
    let mut scenes = vec![(!solo).then(|| gpu.scene(false, true, 0.5, CUSTOM))];
    if name.starts_with("reflection") {
        scenes.push(Some(gpu.shadow(CUSTOM)));
    }
    let positions = name.contains("position_fetch");
    let reorder = name.starts_with("invocation_reorder");
    let modes: &[(u32, u32)] = if reorder {
        &[(0, 0), (1, 0), (1, 1)]
    } else if positions && !name.contains("hlsl") {
        &[(0, 0), (1, 0)]
    } else {
        &[(1, 0)]
    };
    let ids = gpu.buffer(&[0, 1, 2]);
    let material = gpu.floats(&[0.3, 0.6, 0.9, 0., 0., 0., 0.5]);
    let face = gpu.buffer(&[0]);
    let mut packed = vec![];
    let mut padded = vec![];
    for v in TRI.chunks_exact(3) {
        packed.extend(v);
        packed.extend([0., 0., 1.]);
        padded.extend(v);
        padded.extend([0., 0., 1., 0.5, 0.5]);
    }
    packed.push(0.); // A shifted view below stays in range but fails Aligned 8.
    let packed = gpu.floats(&packed);
    let padded = gpu.floats(&padded);
    let ranges = [&packed, &ids, &material, &face];
    let mut addresses = vec![0; 8 * CUSTOM as usize];
    for b in ranges {
        let a = b.gpuAddress();
        addresses.extend([a as u32, (a >> 32) as u32]);
    }
    let physical_map = gpu.buffer(&addresses);
    let decoy = gpu.texture(1, [0.875, 0., 0., 0.5], false);
    let color = gpu.texture(1, TEX, false);
    let sampler = gpu.sampler();
    for (index, scene) in scenes.iter().enumerate() {
        for &(mode, hint) in modes {
            for base in 0..if reorder { 3 } else { 1 } {
                let mut binding_map = vec![0; 4 * CUSTOM as usize];
                binding_map.extend([0, 0, SELECTED as u32, base]);
                let map = gpu.buffer(&binding_map);
                let cam = gpu.buffer(&camera(mode, hint));
                let output = gpu.texture(4, GUARD, true);
                let mut initial = seed();
                if name.ends_with("-missShadow") {
                    initial[65] = 1;
                }
                let frame = gpu.buffer(&initial);
                let bases = vec![base; index + 1];
                let launch = || {
                    let bindings = p
                        .plan
                        .bindings
                        .iter()
                        .map(|b| {
                            assert_eq!(b.set, Some(0));
                            match (b.kind, b.binding.unwrap()) {
                                (Kind::Scene, 0) => R::Scene {
                                    top: &scene.as_ref().unwrap().top,
                                    bases: &bases,
                                    has_boxes: false,
                                    has_position_data: true,
                                },
                                (Kind::StorageImage, 1) => R::Images(vec![&output]),
                                (Kind::Uniform, 2) => R::Buffer(View::whole(&cam)),
                                (Kind::Storage, i) => R::Buffer(View::whole(match i {
                                    3 => &physical_map,
                                    4 | 8 => &padded,
                                    5 | 9 => &ids,
                                    6 => &map,
                                    _ => unreachable!(),
                                })),
                                (Kind::Texture, 7) => R::Images(
                                    (0..26)
                                        .map(|i| if i == SELECTED { &*color } else { &*decoy })
                                        .collect(),
                                ),
                                (Kind::Sampler, 7) => R::Samplers(vec![&*sampler; 26]),
                                _ => panic!("unexpected {b:?}"),
                            }
                        })
                        .collect();
                    let physical = if p.plan.physical_reads {
                        ranges.iter().map(|b| View::whole(b)).collect()
                    } else {
                        vec![]
                    };
                    ray::Launch {
                        grid: if solo { [1, 1, 1] } else { [3, 1, 1] },
                        bindings,
                        physical,
                        records: vec![],
                        invocations: solo.then(|| View::whole(&frame)),
                    }
                };
                if !solo {
                    let mut bad = launch();
                    let image = p
                        .plan
                        .bindings
                        .iter()
                        .position(|b| b.kind == Kind::StorageImage)
                        .unwrap();
                    bad.bindings[image] = R::Images(vec![&decoy]);
                    assert!(gpu
                        .dispatch(p, scene.as_ref(), bad)
                        .unwrap_err()
                        .contains("image view"));
                    if p.plan.triangle_positions {
                        let mut bad = launch();
                        for b in &mut bad.bindings {
                            if let R::Scene {
                                has_position_data, ..
                            } = b
                            {
                                *has_position_data = false;
                            }
                        }
                        assert!(gpu
                            .dispatch(p, scene.as_ref(), bad)
                            .unwrap_err()
                            .contains("missing BLAS triangle positions"));
                    }
                }
                if p.plan.physical_reads {
                    let mut bad = launch();
                    let hit = p.plan.stages.last().unwrap();
                    assert_eq!(hit.physical_views.len(), 4);
                    assert_eq!(hit.aligned_bytes.values().max(), Some(&8));
                    bad.physical.pop();
                    let err = gpu.dispatch(p, scene.as_ref(), bad).unwrap_err();
                    assert!(err.contains("ray dispatch faults 0x1,"), "{err}");
                    let mut shifted = addresses.clone();
                    let a = packed.gpuAddress() + 4;
                    shifted[8 * CUSTOM as usize..][..2]
                        .copy_from_slice(&[a as u32, (a >> 32) as u32]);
                    let misaligned = gpu.buffer(&shifted);
                    let mut bad = launch();
                    let slot = p
                        .plan
                        .bindings
                        .iter()
                        .position(|b| b.binding == Some(3))
                        .unwrap();
                    bad.bindings[slot] = R::Buffer(View::whole(&misaligned));
                    let err = gpu.dispatch(p, scene.as_ref(), bad).unwrap_err();
                    assert!(err.contains("ray dispatch faults 0x1,"), "{err}");
                }
                gpu.dispatch(p, scene.as_ref(), launch()).unwrap();
                if solo {
                    single(name, mode, &initial, &read(&frame));
                } else {
                    group(name, mode, base, index == 1, &pixels(&output));
                }
            }
        }
    }
    if solo && name.contains("-extended-") && name.ends_with("-closesthit") {
        divergent(gpu, p, &ids);
    }
}

// Adjacent lanes choose different images AND sampler states. With u=1.25,
// repeat selects texel zero, while clamp selects texel one.
fn divergent(gpu: &Gpu, p: &Program, ids: &Buffer) {
    let a = gpu.texture_row(&[TEX, GUARD], false);
    let b = gpu.texture_row(&[GUARD, [0.375, 0.25, 0.125, 1.]], false);
    let repeat = gpu.address_sampler(MTLSamplerAddressMode::Repeat);
    let clamp = gpu.sampler();
    let mut data = vec![];
    for v in TRI.chunks_exact(3) {
        data.extend(v);
        data.extend([0., 0., 1., 1.25, 0.5]);
    }
    let vertices = gpu.floats(&data);
    let map = gpu.buffer(&[0, 0, 0, 0, 0, 0, 0, 0, 0, 0, SELECTED as u32, 0]);
    let stride = ray::INVOCATION_WORDS as usize;
    let mut input = seed()[..stride].repeat(2);
    input[stride + 17] = 0;
    let frames = gpu.buffer(&input);
    let launch = || {
        let bindings = p
            .plan
            .bindings
            .iter()
            .map(|d| match (d.kind, d.binding.unwrap()) {
                (Kind::Storage, i) => R::Buffer(View::whole(match i {
                    4 | 8 => &vertices,
                    5 | 9 => ids,
                    6 => &map,
                    _ => unreachable!(),
                })),
                (Kind::Texture, 7) => R::Images(
                    (0..26)
                        .map(|i| if i == SELECTED { &*a } else { &*b })
                        .collect(),
                ),
                (Kind::Sampler, 7) => R::Samplers(
                    (0..26)
                        .map(|i| if i == SELECTED { &*repeat } else { &*clamp })
                        .collect(),
                ),
                _ => panic!("unexpected {d:?}"),
            })
            .collect();
        ray::Launch {
            grid: [2, 1, 1],
            bindings,
            physical: vec![],
            records: vec![],
            invocations: Some(View::whole(&frames)),
        }
    };
    let mut bad = launch();
    for b in &mut bad.bindings {
        if let R::Samplers(s) = b {
            s.pop();
        }
    }
    assert!(gpu
        .dispatch(p, None, bad)
        .unwrap_err()
        .contains("array count"));
    gpu.dispatch(p, None, launch()).unwrap();
    let output = read(&frames);
    assert_eq!(output[65..69], TEX.map(f32::to_bits));
    assert_eq!(
        output[stride + 65..stride + 69],
        [0.375, 0.25, 0.125, 1.].map(f32::to_bits)
    );
}
