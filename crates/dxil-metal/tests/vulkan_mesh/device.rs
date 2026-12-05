use super::{fixtures, mesh, root, stage, Model, Stage};
use dxil_metal::{
    cache,
    spirv_metal::{MetalTarget, MetalToolchain},
    vulkan_shader::program::{self, Function},
    vulkan_store::digest,
};
use objc2::{rc::Retained, runtime::ProtocolObject};
use objc2_metal::*;
use std::{collections::BTreeMap, fs, ptr::NonNull};

fn words(bytes: &[u8]) -> Vec<u32> {
    assert!(bytes.len().is_multiple_of(4));
    bytes
        .chunks_exact(4)
        .map(|v| u32::from_le_bytes(v.try_into().unwrap()))
        .collect()
}

fn compile(tools: &MetalToolchain, label: &str, stages: &[Stage<'_>]) -> Result<(), String> {
    let output = root().join("programs").join(label);
    fs::create_dir_all(&output).unwrap();
    let t = mesh::translate(stages).map_err(|e| e.to_string())?;
    fs::write(output.join("source.metal"), &t.msl).unwrap();
    let lib = tools.compile(&t.msl).map_err(|e| e.to_string())?;
    let json = serde_json::json!({"functions": t.functions, "interface": t.interface,
        "msl_sha256": digest(t.msl.as_bytes()), "library_sha256": digest(&lib)});
    fs::write(output.join("library.metallib"), lib).unwrap();
    fs::write(
        output.join("program.json"),
        serde_json::to_vec_pretty(&json).unwrap(),
    )
    .unwrap();
    eprintln!("compiled {label} {:?}", t.interface["warnings"]);
    Ok(())
}

fn originals() -> Vec<(String, Vec<String>)> {
    let mut groups = vec![];
    for lang in ["glsl", "hlsl", "slang"] {
        let dir = format!("mesh_shading/{lang}");
        let mesh = format!("{dir}/ms.mesh.spv");
        groups.push((format!("triangle-{lang}-mesh"), vec![mesh.clone()]));
        groups.push((
            format!("triangle-{lang}"),
            vec![mesh, format!("{dir}/ps.frag.spv")],
        ));
    }
    for lang in ["glsl", "slang"] {
        let base = format!("gshader_to_mshader/{lang}/gshader_to_mshader");
        let mesh = format!("{base}.mesh.spv");
        groups.push((format!("lines-{lang}-mesh"), vec![mesh.clone()]));
        groups.push((
            format!("lines-{lang}"),
            vec![mesh, format!("{base}_mesh.frag.spv")],
        ));
    }
    for (label, suffixes) in [
        ("culling-task", vec!["task"]),
        ("culling-mesh", vec!["mesh"]),
        ("culling-pair", vec!["task", "mesh"]),
        ("culling", vec!["task", "mesh", "frag"]),
    ] {
        groups.push((
            label.into(),
            suffixes
                .into_iter()
                .map(|s| format!("mesh_shader_culling/mesh_shader_culling.{s}.spv"))
                .collect(),
        ));
    }
    groups
}

#[test]
#[ignore = "requires validated Vulkan-Samples inputs and Xcode Metal tools"]
fn build_originals() {
    let tools = MetalToolchain::discover(MetalTarget::macos(26, 0)).unwrap();
    let mut failures = vec![];
    for (label, paths) in originals() {
        let input: Vec<_> = paths
            .iter()
            .map(|p| words(&fs::read(root().join("inputs").join(p)).unwrap()))
            .collect();
        let stages: Vec<_> = input
            .iter()
            .map(|w| {
                let entries = program::entries(w).unwrap();
                assert_eq!(entries.len(), 1);
                assert_eq!(entries[0].1, "main");
                Stage {
                    words: w,
                    model: entries[0].0,
                    entry: "main",
                    specialization: &[],
                }
            })
            .collect();
        if let Err(e) = compile(&tools, &label, &stages) {
            eprintln!("{label}: {e}");
            failures.push(label);
        }
    }
    assert!(failures.is_empty(), "{failures:?}");
}

fn artifact(label: &str) -> (Vec<Function>, serde_json::Value, Vec<u8>) {
    let dir = root().join("programs").join(label);
    let json: serde_json::Value =
        serde_json::from_slice(&fs::read(dir.join("program.json")).unwrap()).unwrap();
    let lib = fs::read(dir.join("library.metallib")).unwrap();
    assert_eq!(json["library_sha256"], digest(&lib));
    (
        serde_json::from_value(json["functions"].clone()).unwrap(),
        json["interface"].clone(),
        lib,
    )
}

#[test]
#[ignore = "requires both offline builds and the iPhoneOS Metal SDK"]
fn ios_libraries() {
    let tools = MetalToolchain::discover(MetalTarget::ios(26, 0)).unwrap();
    let dir = root().join("ios");
    fs::create_dir_all(&dir).unwrap();
    let mut labels: Vec<_> = originals().into_iter().map(|(label, _)| label).collect();
    labels.extend(
        [
            "points",
            "points-2d",
            "points-specialized",
            "parents",
            "grid",
            "grid-direct",
            "grid-padded",
            "grid-discard",
        ]
        .map(String::from),
    );
    for label in labels {
        let input = root().join("programs").join(&label);
        let json: serde_json::Value =
            serde_json::from_slice(&fs::read(input.join("program.json")).unwrap()).unwrap();
        let source = fs::read_to_string(input.join("source.metal")).unwrap();
        assert_eq!(json["msl_sha256"], digest(source.as_bytes()));
        let lib = tools.compile(&source).unwrap();
        eprintln!("iOS offline {label} {}", digest(&lib));
        fs::write(dir.join(format!("{label}.metallib")), lib).unwrap();
    }
}

#[test]
#[ignore = "requires build_originals output and physical Metal 4"]
fn link_originals() {
    cache::run_cache_only(|| {
        assert!(MetalToolchain::discover(MetalTarget::macos(26, 0)).is_err());
        let device = MTLCreateSystemDefaultDevice().unwrap();
        eprintln!("Metal 4 on {}", device.name());
        for (label, _) in originals() {
            let (functions, meta, bytes) = artifact(&label);
            let lib = program::load_library(&device, &bytes).unwrap();
            program::check_functions(&lib, &functions).unwrap();
            let result = mesh::link(&device, &lib, &functions, &meta);
            eprintln!("{label}: {result:?}");
            if label == "culling-task" || label == "culling-mesh" {
                assert!(matches!(
                    result,
                    Err(dxil_metal::vulkan_shader::Failure::Unsupported(_))
                ));
            } else {
                result.unwrap();
            }
        }
    });
}

type Buffer = Retained<ProtocolObject<dyn MTLBuffer>>;
type Device = ProtocolObject<dyn MTLDevice>;
const N: usize = 64;
type Pixel = [u8; 4];

fn buffer(device: &Device, data: &[u32]) -> Buffer {
    let b = device
        .newBufferWithLength_options(
            std::mem::size_of_val(data),
            MTLResourceOptions::StorageModeShared,
        )
        .unwrap();
    // Fresh shared allocation of exactly data.len() words.
    unsafe {
        std::ptr::copy_nonoverlapping(data.as_ptr(), b.contents().as_ptr().cast(), data.len())
    };
    b
}

fn load(device: &Device, label: &str) -> mesh::Pipeline {
    let (functions, meta, bytes) = artifact(label);
    let lib = program::load_library(device, &bytes).unwrap();
    mesh::pipeline(device, &lib, &functions, &meta).unwrap()
}

fn draw(
    device: &Device,
    p: &mesh::Pipeline,
    grid: [u32; 3],
    resources: &[((u32, u32), &Buffer)],
) -> Vec<Pixel> {
    raster(device, p, grid, resources, MTLCullMode::None)
}

fn raster(
    device: &Device,
    p: &mesh::Pipeline,
    grid: [u32; 3],
    resources: &[((u32, u32), &Buffer)],
    cull: MTLCullMode,
) -> Vec<Pixel> {
    let bindings: BTreeMap<_, _> = resources
        .iter()
        .map(|&(key, b)| {
            (
                key,
                mesh::BufferSlice {
                    buffer: b,
                    offset: 0,
                    length: b.length(),
                },
            )
        })
        .collect();
    let desc = unsafe {
        MTLTextureDescriptor::texture2DDescriptorWithPixelFormat_width_height_mipmapped(
            MTLPixelFormat::RGBA8Unorm,
            N,
            N,
            false,
        )
    };
    desc.setStorageMode(MTLStorageMode::Shared);
    desc.setUsage(MTLTextureUsage::RenderTarget);
    let dst = device.newTextureWithDescriptor(&desc).unwrap();
    let pass = MTLRenderPassDescriptor::new();
    let color = unsafe { pass.colorAttachments().objectAtIndexedSubscript(0) };
    color.setTexture(Some(&dst));
    color.setClearColor(MTLClearColor {
        red: 0.,
        green: 0.,
        blue: 0.,
        alpha: 0.,
    });
    color.setLoadAction(MTLLoadAction::Clear);
    color.setStoreAction(MTLStoreAction::Store);
    let queue = device.newCommandQueue().unwrap();
    let cb = queue.commandBuffer().unwrap();
    let encoder = cb.renderCommandEncoderWithDescriptor(&pass).unwrap();
    encoder.setViewport(MTLViewport {
        originX: 0.,
        originY: 0.,
        width: N as f64,
        height: N as f64,
        znear: 0.,
        zfar: 1.,
    });
    encoder.setFrontFacingWinding(MTLWinding::Clockwise);
    encoder.setCullMode(cull);
    // Inputs below meet the reflected layout, counts and storage extents.
    // Keep them alive through the synchronous command buffer readback.
    unsafe {
        assert!(p.draw(&encoder, [1025, 1, 1], &bindings).is_err());
        if !bindings.is_empty() {
            assert!(p.draw(&encoder, grid, &BTreeMap::new()).is_err());
            let short = bindings
                .iter()
                .map(|(&k, b)| {
                    (
                        k,
                        mesh::BufferSlice {
                            buffer: b.buffer,
                            offset: 0,
                            length: 1,
                        },
                    )
                })
                .collect();
            assert!(p.draw(&encoder, grid, &short).is_err());
        }
        p.draw(&encoder, grid, &bindings).unwrap();
    }
    encoder.endEncoding();
    cb.commit();
    cb.waitUntilCompleted();
    assert_eq!(
        cb.status(),
        MTLCommandBufferStatus::Completed,
        "{:?}",
        cb.error()
    );
    let mut pixels = vec![[0; 4]; N * N];
    let region = MTLRegion {
        origin: MTLOrigin { x: 0, y: 0, z: 0 },
        size: MTLSize {
            width: N,
            height: N,
            depth: 1,
        },
    };
    unsafe {
        dst.getBytes_bytesPerRow_fromRegion_mipmapLevel(
            NonNull::from(pixels.as_mut_slice()).cast(),
            N * 4,
            region,
            0,
        )
    };
    pixels
}

fn verify(label: &str, pixels: &[Pixel], expected: impl Fn(usize, usize) -> Option<Pixel>) {
    let mut checked = 0;
    let mut mismatches = 0;
    for (i, actual) in pixels.iter().enumerate() {
        let (x, y) = (i % N, i / N);
        if let Some(want) = expected(x, y) {
            checked += 1;
            if actual.iter().zip(want).any(|(&got, w)| got.abs_diff(w) > 1) {
                if mismatches < 4 {
                    eprintln!("{label} ({x},{y}) {actual:?} expected {want:?}");
                }
                mismatches += 1;
            }
        }
    }
    assert!(checked > 0);
    let bytes: Vec<_> = pixels.iter().flatten().copied().collect();
    eprintln!(
        "{label} checked {checked} pixels, {mismatches} mismatches, {} covered, rgba SHA-256 {}",
        pixels.iter().filter(|p| p[3] != 0).count(),
        digest(&bytes)
    );
    assert_eq!(mismatches, 0);
}

fn rgba(r: f32, g: f32, b: f32) -> Pixel {
    [r, g, b, 1.].map(|v| (v * 255.).round() as u8)
}

#[test]
#[ignore = "requires build_originals output and physical Metal 4"]
fn draw_triangles() {
    cache::run_cache_only(|| {
        let device = MTLCreateSystemDefaultDevice().unwrap();
        for lang in ["glsl", "hlsl", "slang"] {
            let label = format!("triangle-{lang}");
            let p = load(&device, &label);
            let pixels = raster(&device, &p, [1; 3], &[], MTLCullMode::Back);
            verify(&label, &pixels, |x, y| {
                let inside = (16..48).contains(&x) && (16..48).contains(&y);
                // Exclude centers exactly on the diagonal rasterization edge.
                if inside && x + y + 1 == N {
                    return None;
                }
                Some(if inside && x + y + 1 > N {
                    [255, 0, 0, 255]
                } else {
                    [0; 4]
                })
            });
            let culled = raster(&device, &p, [1; 3], &[], MTLCullMode::Front);
            assert!(
                culled.iter().all(|p| *p == [0; 4]),
                "winding control for {label}"
            );
        }
    });
}

fn matrix(sx: f32, sy: f32, tx: f32, ty: f32) -> [u32; 16] {
    [
        sx, 0., 0., 0., 0., sy, 0., 0., 0., 0., 1., 0., tx, ty, 0., 1.,
    ]
    .map(f32::to_bits)
}

#[test]
#[ignore = "requires build_originals output and physical Metal 4"]
fn draw_lines() {
    cache::run_cache_only(|| {
        let device = MTLCreateSystemDefaultDevice().unwrap();
        // Column-major projection * view * model maps (x,y) to (2x,y/2).
        // The translations cancel only in the source multiplication order.
        let transforms = buffer(
            &device,
            &[
                matrix(1., 1., 0.125, 0.25),
                matrix(2., 0.5, 0., 0.),
                matrix(1., 1., -0.25, -0.125),
            ]
            .concat(),
        );
        let lines = [(16, 10), (32, 27), (8, 49)];
        let mut vertices = vec![];
        let mut meshlets = vec![0u32; 192 * 3];
        for (i, &(col, row)) in lines.iter().enumerate() {
            let x = (col as f32 / 32. - 1.) * 0.5;
            let y = ((row as f32 + 0.5) / 32. - 1.) * 2.;
            for (dx, dy, nx) in [
                (-0.09375, 0.0625, 0.),
                (0.09375, -0.0625, 0.),
                (0., 0., 2.5),
            ] {
                vertices.extend([x + dx, y + dy, 0.25, 1., nx, 0., 0., 0.].map(f32::to_bits));
            }
            let base = if i < 2 { 0 } else { 192 };
            let j = base + 64 + (i % 2) * 3;
            let v = i as u32 * 3;
            meshlets[j..j + 3].copy_from_slice(&[v + 2, v, v + 1]);
            meshlets[base + 190] += 3;
            meshlets[base + 191] += 3;
        }
        let meshlets = buffer(&device, &meshlets);
        let vertices = buffer(&device, &vertices);
        for lang in ["glsl", "slang"] {
            let label = format!("lines-{lang}");
            let p = load(&device, &label);
            let pixels = draw(
                &device,
                &p,
                [3, 1, 1],
                &[
                    ((0, 2), &transforms),
                    ((0, 3), &meshlets),
                    ((0, 4), &vertices),
                ],
            );
            verify(&label, &pixels, |x, y| {
                for (start, row) in lines {
                    if y == row && (start..start + 16).contains(&x) {
                        let t = (x as f32 + 0.5 - start as f32) / 16.;
                        return Some(rgba(t, 0., 1. - t));
                    }
                }
                Some([0; 4])
            });
        }
    });
}

#[test]
#[ignore = "observes nonuniform original EXT group operations on physical Metal 4"]
fn observe_culling() {
    cache::run_cache_only(|| {
        let device = MTLCreateSystemDefaultDevice().unwrap();
        let p = load(&device, "culling");
        assert_eq!(p.interface().warnings.len(), 2);
        // Both binaries violate dynamic uniformity. Compare this particular
        // execution with the lane-zero interpretation, without claiming a
        // uniquely specified Vulkan result.
        for (nx, ny, radius) in [(2, 1, 3.0f32), (2, 2, 1.2), (2, 2, 0.1)] {
            let ubo = buffer(&device, &[-1., -1., radius, 0.].map(f32::to_bits));
            let pixels = draw(&device, &p, [nx, ny, 1], &[((0, 0), &ubo)]);
            verify(
                &format!("nonuniform culling {nx}x{ny} r={radius}"),
                &pixels,
                |x, y| {
                    let u = (x as f32 + 0.5) / N as f32 * (2 * nx) as f32;
                    let v = (y as f32 + 0.5) / N as f32 * (2 * ny) as f32;
                    for dx in [0., 1.] {
                        for dy in [0., 1.] {
                            let px = -1. + (u.floor() + dx) / nx as f32;
                            let py = -1. + (v.floor() + dy) / ny as f32;
                            if px * px + py * py >= radius * radius {
                                return Some([0; 4]);
                            }
                        }
                    }
                    let (u, v) = ((u * 2.).fract(), (v * 2.).fract());
                    Some(if u >= v {
                        rgba(1. - u, u - v, v)
                    } else {
                        rgba(1. - u, v - u, u)
                    })
                },
            );
        }
    });
}

#[test]
#[ignore = "requires Xcode Metal tools"]
fn build_authored() {
    let tools = MetalToolchain::discover(MetalTarget::macos(26, 0)).unwrap();
    let (task, ms, frag) = (fixtures::task(), fixtures::mesh(), fixtures::fragment());
    for (label, task_spec, mesh_spec, fragment_spec) in [
        ("points", &[][..], &[][..], &[][..]),
        (
            "points-specialized",
            &[(7, 2)][..],
            &[(13, 1)][..],
            &[(17, 0.0625f32.to_bits()), (18, 0)][..],
        ),
    ] {
        compile(
            &tools,
            label,
            &[
                stage(&task, Model::TaskEXT, task_spec),
                stage(&ms, Model::MeshEXT, mesh_spec),
                stage(&frag, Model::Fragment, fragment_spec),
            ],
        )
        .unwrap();
    }
    compile(
        &tools,
        "points-2d",
        &[
            stage(&fixtures::votes(true), Model::TaskEXT, &[]),
            stage(&ms, Model::MeshEXT, &[]),
            stage(&frag, Model::Fragment, &[]),
        ],
    )
    .unwrap();
    compile(
        &tools,
        "parents",
        &[
            stage(&fixtures::parents(), Model::TaskEXT, &[]),
            stage(&fixtures::grid(true), Model::MeshEXT, &[]),
            stage(&frag, Model::Fragment, &[]),
        ],
    )
    .unwrap();
    let (task, ms) = (fixtures::dispatch(), fixtures::grid(false));
    let group = [
        stage(&task, Model::TaskEXT, &[]),
        stage(&ms, Model::MeshEXT, &[]),
        stage(&frag, Model::Fragment, &[]),
    ];
    compile(&tools, "grid", &group).unwrap();
    compile(&tools, "grid-direct", &group[1..]).unwrap();
    compile(
        &tools,
        "grid-padded",
        &[stage(&super::grid_stride(8), Model::MeshEXT, &[]), group[2]],
    )
    .unwrap();
    compile(&tools, "grid-discard", &group[1..2]).unwrap();
}

#[test]
#[ignore = "requires build_authored output and physical Metal 4"]
fn draw_authored() {
    cache::run_cache_only(|| {
        let device = MTLCreateSystemDefaultDevice().unwrap();
        for (label, width, cull, scale, blue) in [
            ("points", 4, 2, 0.125, 1.),
            ("points-specialized", 2, 1, 0.0625, 0.),
            ("points-2d", 4, 2, 0.125, 1.),
        ] {
            let p = load(&device, label);
            for mask in 0..1u32 << width {
                let guard = 0xcab0_0d1e;
                let mut data = [guard; 18];
                data[0] = mask;
                let report = buffer(&device, &data);
                let pixels = draw(&device, &p, [1; 3], &[((2, 7), &report)]);
                let got = unsafe {
                    std::slice::from_raw_parts(report.contents().as_ptr().cast::<u32>(), data.len())
                };
                let mut lanes = std::collections::BTreeSet::new();
                for i in 0..width {
                    let lane = got[1 + 4 * i];
                    assert!(lane < 32 && lanes.insert(lane));
                    // Vulkan leaves subgroup mapping implementation-defined.
                    // Derive ranks from the observed lane IDs independently.
                    let before = (0..width)
                        .filter(|&j| mask & (1 << j) != 0 && got[1 + 4 * j] < lane)
                        .count() as u32;
                    data[1 + 4 * i..5 + 4 * i].copy_from_slice(&[
                        lane,
                        before,
                        before + ((mask >> i) & 1),
                        mask.count_ones(),
                    ]);
                }
                assert_eq!(
                    got, data,
                    "task side effects and guards for {label} mask {mask}"
                );
                verify(&format!("{label} mask {mask}"), &pixels, |x, y| {
                    for i in 0..width {
                        for primitive in 0..2 {
                            let top = 12 + 32 * (1 - primitive);
                            let left = 4 + 16 * i;
                            if mask & (1 << i) != 0
                                && primitive != cull
                                && (left..left + 8).contains(&x)
                                && (top..top + 8).contains(&y)
                            {
                                return Some(rgba((i + 4 * primitive) as f32 * scale, 0., blue));
                            }
                        }
                    }
                    Some([0; 4])
                });
            }
        }
    });
}

#[test]
#[ignore = "requires build_authored output and physical Metal 4"]
fn draw_grid() {
    cache::run_cache_only(|| {
        let device = MTLCreateSystemDefaultDevice().unwrap();
        let sentinel = 0xfedc_ba98;
        for (label, root, depth, stride) in [
            ("grid", [1; 3], 2u32, 1),
            ("grid-direct", [4, 2, 1], 1, 1),
            ("grid-padded", [4, 2, 1], 1, 2),
            ("parents", [2; 3], 1, 1),
        ] {
            let p = load(&device, label);
            let n = 17 * stride;
            let report = buffer(&device, &vec![sentinel; n]);
            let pixels = draw(&device, &p, root, &[((1, 9), &report)]);
            verify(label, &pixels, |x, y| {
                Some(if (28..36).contains(&x) && (28..36).contains(&y) {
                    rgba(1., 0., 1.)
                } else {
                    [0; 4]
                })
            });
            let words =
                unsafe { std::slice::from_raw_parts(report.contents().as_ptr().cast::<u32>(), n) };
            for (i, record) in words.chunks_exact(stride).enumerate() {
                // arrayLength counts elements, including the final guard.
                let expected = if i < 16 {
                    (i / 2 + i % 2) as u32 + depth + 17
                } else {
                    sentinel
                };
                assert_eq!(record[0], expected, "{label} word {i}");
                assert!(
                    record[1..].iter().all(|&x| x == sentinel),
                    "{label} padding {i}"
                );
            }
        }
        // A real raster-discard PSO must still execute the mesh storage writes.
        // Bind only the middle of the allocation and check guards on both sides.
        let p = load(&device, "grid-discard");
        assert!(!p.interface().rasterization);
        let report = buffer(&device, &[sentinel; 81]);
        let pass = MTLRenderPassDescriptor::new();
        pass.setRenderTargetWidth(N);
        pass.setRenderTargetHeight(N);
        pass.setDefaultRasterSampleCount(1);
        let queue = device.newCommandQueue().unwrap();
        let cb = queue.commandBuffer().unwrap();
        let encoder = cb.renderCommandEncoderWithDescriptor(&pass).unwrap();
        let view = |offset, length| {
            BTreeMap::from([(
                (1, 9),
                mesh::BufferSlice {
                    buffer: &report,
                    offset,
                    length,
                },
            )])
        };
        // Exactly eight groups write two distinct u32 words each.
        unsafe {
            assert!(p.draw(&encoder, [2; 3], &view(4, 64)).is_err());
            assert!(p.draw(&encoder, [2; 3], &view(256, 72)).is_err());
            p.draw(&encoder, [0, 1, 1], &BTreeMap::new()).unwrap();
            p.draw(&encoder, [2; 3], &view(256, 64)).unwrap();
        }
        encoder.endEncoding();
        cb.commit();
        cb.waitUntilCompleted();
        assert_eq!(
            cb.status(),
            MTLCommandBufferStatus::Completed,
            "{:?}",
            cb.error()
        );
        let words =
            unsafe { std::slice::from_raw_parts(report.contents().as_ptr().cast::<u32>(), 81) };
        assert_eq!(&words[..64], &[sentinel; 64]);
        for (i, &word) in words[64..80].iter().enumerate() {
            assert_eq!(word, (i / 2 + i % 2) as u32 + 2 + 16, "discard word {i}");
        }
        assert_eq!(words[80], sentinel);
    });
}

#[test]
#[ignore = "requires build_authored output and physical Metal 4"]
fn refuse_mismatched_library() {
    cache::run_cache_only(|| {
        let device = MTLCreateSystemDefaultDevice().unwrap();
        let (functions, meta, bytes) = artifact("points");
        let (other, other_meta, _) = artifact("points-specialized");
        let lib = program::load_library(&device, &bytes).unwrap();
        mesh::link(&device, &lib, &functions, &meta).unwrap();
        let archive_only = dxil_metal::pso_cache::run_archive_only(|| {
            mesh::link(&device, &lib, &functions, &meta)
        });
        assert!(matches!(
            archive_only,
            Err(dxil_metal::vulkan_shader::Failure::Unsupported(_))
        ));
        assert!(mesh::link(&device, &lib, &other, &other_meta).is_err());
        assert!(mesh::link(&device, &lib, &functions, &other_meta).is_err());
        assert!(mesh::link(&device, &lib, &functions[..2], &meta).is_err());
        let mut bad = meta.clone();
        bad["stages"][0]["buffers"][0]["metal_slot"] = 31.into();
        assert!(mesh::link(&device, &lib, &functions, &bad).is_err());
    });
}
