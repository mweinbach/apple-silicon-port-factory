//! Read-only replay for trusted compute and fragment cases. Never guess
//! dispatch dimensions, bindings, initialization or expected outputs from
//! a captured shader. See the convergence guide for the exact file format.
use super::*;

/// These replays share one physical layout across both native modes.
/// Keep the static/dynamic distinction, ranges and nonuniform flags.
/// A dynamic index's SSA number is local to the translated program.
fn check_replay_layout(raw: &Translation, opt: &Translation) {
    let bindings = |t: &Translation| {
        let mut access = t.access.clone();
        for r in &mut access {
            r.index_value = r.index_value.map(|_| 0);
        }
        access
    };
    assert_eq!(bindings(raw), bindings(opt));
    assert_eq!(raw.reflection, opt.reflection);
}

fn buffer_slot(g: &Gpu, kind: ResourceKind, input: &[u8], buffers: &mut Vec<Buffer>) -> Slot {
    assert!(!input.is_empty());
    if let ResourceKind::ConstantBuffer { bytes } = kind {
        assert!(input.len() >= bytes as usize && input.len().is_multiple_of(256));
    }
    let b = g.buffer(input);
    let slot = Slot::buffer(b.gpuAddress(), b.length() as u64);
    buffers.push(b);
    slot
}

#[test]
#[ignore = "requires PORT_NATIVE_DXIL_MANIFEST, trusted PORT_NATIVE_DXIL_CASE, Metal 4 and converter"]
fn compare_barrier_capture() {
    use std::{fs, path::PathBuf};
    let dir = PathBuf::from(std::env::var_os("PORT_NATIVE_DXIL_CASE").expect("case directory"));
    let text = |name| fs::read_to_string(dir.join(name)).unwrap();
    let hash = u128::from_str_radix(text("shader").trim(), 16).unwrap();
    let [gx, gy, gz, w, h]: [u32; 5] = text("shape")
        .split_whitespace()
        .map(|n| n.parse().unwrap())
        .collect::<Vec<_>>()
        .try_into()
        .unwrap();
    assert!(![gx, gy, gz, w, h].contains(&0));
    let (dxil, rs) = original_compute(hash);
    let opts = CompileOptions::default();
    let req = CompileRequest::new(&dxil, Some(&rs), &opts);
    let t = translate(&req).unwrap();
    let raw = translate_unoptimized(&req).unwrap();
    check_replay_layout(&raw, &t);
    assert!(t.msl.contains("threadgroup_barrier("));
    assert!(check_sites(&req, &raw, &t) > 0);
    let g = Gpu::new();
    for (n, k) in g.kernels(&dxil, &rs, true).into_iter().enumerate() {
        let mode = ["unoptimized", "optimized", "converter"][n];
        ComputeWaveRequirement::from_dxil(&dxil)
            .unwrap()
            .check(k.pso.threadExecutionWidth())
            .unwrap();
        let mut entries = Vec::new();
        let mut buffers = Vec::new();
        let mut textures = Vec::new();
        let mut expected = Vec::new();
        let mut changes = 0;
        for r in &t.access {
            assert_eq!(r.count, Some(1));
            let name = format!("{:?}-{}-{}", r.class, r.space, r.register);
            let data =
                |name: &str| fs::read(dir.join(name)).unwrap_or_else(|e| panic!("{name}: {e}"));
            let input = data(&name);
            let slot = match r.kind {
                ResourceKind::Texture2d { component } => {
                    let format = match component {
                        5 => MTLPixelFormat::RGBA32Uint,
                        9 => MTLPixelFormat::RGBA32Float,
                        _ => panic!("unsupported component {component}"),
                    };
                    let mut usage = MTLTextureUsage::ShaderRead;
                    if r.write {
                        usage |= MTLTextureUsage::ShaderWrite;
                    }
                    let tex = g.texture(format, w as usize, h as usize, usage);
                    assert_eq!(input.len(), tex.width() * tex.height() * 16);
                    let words: Vec<_> = input
                        .chunks_exact(4)
                        .map(|b| u32::from_le_bytes(b.try_into().unwrap()))
                        .collect();
                    upload(&tex, &words);
                    let want = if r.write {
                        data(&format!("{name}.expected"))
                    } else {
                        input.clone()
                    };
                    assert_eq!(input.len(), want.len());
                    changes += input
                        .chunks_exact(4)
                        .zip(want.chunks_exact(4))
                        .filter(|(a, b)| a != b)
                        .count();
                    expected.push((name, want));
                    let slot = Slot::texture(rid(tex.gpuResourceID()), 0., 0);
                    textures.push(tex);
                    slot
                }
                ResourceKind::ConstantBuffer { .. }
                | ResourceKind::Raw
                | ResourceKind::Structured { .. }
                    if !r.write =>
                {
                    buffer_slot(&g, r.kind, &input, &mut buffers)
                }
                _ => panic!("unsupported case binding {r:?}"),
            };
            entries.push((r, slot));
        }
        assert!(changes > 0, "expected at least one observable write");
        let root = captured_root(&g, &rs, &entries, &mut buffers);
        g.dispatch(
            &k,
            &root,
            &buffers.iter().collect::<Vec<_>>(),
            &textures.iter().collect::<Vec<_>>(),
            [gx, gy, gz],
        );
        for (tex, (name, want)) in textures.iter().zip(expected) {
            let got = read_texture(tex);
            assert_eq!(got.len() * 4, want.len());
            for (i, (word, bytes)) in got.iter().zip(want.chunks_exact(4)).enumerate() {
                assert_eq!(
                    *word,
                    u32::from_le_bytes(bytes.try_into().unwrap()),
                    "{name} word {i}, {mode}"
                );
            }
        }
        eprintln!("{hash:032x} {changes} changed words, exact texture readback, {mode}");
    }
}

/// Keep shader/root pairs distinct, including mesh recipes' fragment stages.
/// Compiling a fragment function here makes no claim about pipeline linkage.
#[test]
#[ignore = "requires PORT_NATIVE_DXIL_MANIFEST and a physical Metal 4 device"]
fn compile_convergent_manifest() {
    use crate::pso_manifest::{PortablePsoManifest, PsoRecipe};
    use std::collections::{BTreeMap, BTreeSet};
    let m = PortablePsoManifest::load(
        std::env::var_os("PORT_NATIVE_DXIL_MANIFEST").expect("portable recipe directory"),
    )
    .unwrap();
    let info = m.inspect(true);
    assert!(info.clean_tail && info.missing_blobs == 0 && info.corrupt_blobs == 0);
    let g = Gpu::new();
    let opts = CompileOptions::default();
    let mut seen = BTreeSet::new();
    let mut counts = BTreeMap::new();
    for e in &m.entries {
        let key = match e.recipe {
            PsoRecipe::Compute {
                cs_hash, rs_hash, ..
            } => ("compute", cs_hash, rs_hash),
            PsoRecipe::Graphics {
                ps_hash: Some(h),
                rs_hash,
                ..
            } => ("pixel", h, rs_hash),
            PsoRecipe::Mesh {
                ps_hash: Some(h),
                rs_hash,
                ..
            } => ("mesh-pixel", h, rs_hash),
            _ => continue,
        };
        if !seen.insert(key) {
            continue;
        }
        let (stage, hash, root) = key;
        let [total, accepted, built, changed, sites] = counts.entry(stage).or_insert([0usize; 5]);
        *total += 1;
        let bytes = m.read_blob(hash).unwrap();
        let rs = RootSignature::new_deferred(
            RootSignatureDesc::from_blob(&m.read_blob(root).unwrap()).unwrap(),
        );
        let req = CompileRequest::new(&bytes, Some(&rs), &opts);
        let opt = match translate(&req) {
            Ok(t) => t,
            Err(e) if e.is_unsupported() => {
                eprintln!("DECLINE {stage} {hash:032x} {root:032x} {e}");
                continue;
            }
            Err(e) => panic!("{hash:032x}: {e}"),
        };
        *accepted += 1;
        let selected = if stage == "compute" {
            opt.msl.contains("threadgroup_barrier(")
        } else {
            (opt.msl.contains("block_id") || opt.access.iter().any(|r| r.nonuniform))
                && [".sample(", "dfdx(", "dfdy("]
                    .iter()
                    .any(|p| opt.msl.contains(p))
        };
        if !selected {
            continue;
        }
        eprintln!("BUILD {stage} {hash:032x} {root:032x}");
        let raw = translate_unoptimized(&req).unwrap();
        assert_eq!(raw.reflection, opt.reflection);
        assert!(raw.optimizations.is_empty());
        *sites += check_sites(&req, &raw, &opt);
        *changed += usize::from(!opt.optimizations.is_empty());
        objc2::rc::autoreleasepool(|_| {
            for t in [&raw, &opt] {
                let lib = g.native_library(t);
                if stage == "compute" {
                    let k = g.pipeline(&lib, &t.reflection);
                    assert!(
                        k.threads.into_iter().product::<u32>() as usize
                            <= k.pso.maxTotalThreadsPerThreadgroup()
                    );
                    ComputeWaveRequirement::from_dxil(&bytes)
                        .unwrap()
                        .check(k.pso.threadExecutionWidth())
                        .unwrap();
                } else {
                    lib.newFunctionWithName(&NSString::from_str(&t.reflection.function_name))
                        .unwrap();
                }
            }
        });
        *built += 1;
    }
    assert!(counts.values().any(|c| c[2] != 0));
    for (stage, [total, accepted, built, changed, sites]) in counts {
        eprintln!("manifest {:032x} {stage}: {accepted}/{total} translated, {built} built in both modes, {changed} with optional edits, {sites} retained sites", info.content_digest);
    }
}

/// Single-level inputs use one row for a 2D image or one RGBA32 texel
/// per slice for arrays and cubes. The latter are in Metal face order.
fn planes(g: &Gpu, kind: ResourceKind, data: &[u8]) -> Texture {
    use MTLTextureType as T;
    assert!(!data.is_empty() && data.len().is_multiple_of(16));
    let n = data.len() / 16;
    let (ty, component, width, layers) = match kind {
        ResourceKind::Texture2d { component: 5 } => (T::Type2D, 5, n, 1),
        ResourceKind::Texture2dArray { component } => (T::Type2DArray, component, 1, n),
        ResourceKind::TextureCube { component } if n == 6 => (T::TypeCube, component, 1, 1),
        ResourceKind::TextureCubeArray { component } if n.is_multiple_of(6) => {
            (T::TypeCubeArray, component, 1, n / 6)
        }
        _ => panic!("unsupported case image {kind:?} with {n} texels"),
    };
    let d = MTLTextureDescriptor::new();
    d.setTextureType(ty);
    d.setPixelFormat(match component {
        5 => MTLPixelFormat::RGBA32Uint,
        9 => MTLPixelFormat::RGBA32Float,
        _ => panic!("unsupported component {component}"),
    });
    d.setUsage(MTLTextureUsage::ShaderRead);
    d.setStorageMode(MTLStorageMode::Shared);
    // All extents are positive and each cube has exactly six square faces.
    unsafe {
        d.setWidth(width);
        d.setHeight(1);
        d.setArrayLength(layers);
    }
    let t = g.device.newTextureWithDescriptor(&d).unwrap();
    for (slice, row) in data.chunks_exact(16 * width).enumerate() {
        let pixels: Vec<_> = row
            .chunks_exact(16)
            .map(|p| {
                std::array::from_fn(|i| u32::from_le_bytes(p[4 * i..4 * i + 4].try_into().unwrap()))
            })
            .collect();
        images::put(&t, slice, 0, &pixels);
    }
    t
}

/// Supply an independently authored two-triangle vertex stage matching a
/// trusted captured fragment interface. Fill every possible descriptor
/// and compare all words of the caller's expected render targets.
#[test]
#[ignore = "requires PORT_NATIVE_DXIL_MANIFEST, trusted PORT_NATIVE_DXIL_CASE, Metal 4 and converter"]
fn compare_fragment_capture() {
    use crate::pso_manifest::{PortablePsoManifest, PsoRecipe};
    use std::{collections::BTreeMap, fs, path::PathBuf};
    let dir = PathBuf::from(std::env::var_os("PORT_NATIVE_DXIL_CASE").expect("case directory"));
    let text = |name| fs::read_to_string(dir.join(name)).unwrap();
    let hash = |name| u128::from_str_radix(text(name).trim(), 16).unwrap();
    let (shader, root) = (hash("shader"), hash("root"));
    let m =
        PortablePsoManifest::load(std::env::var_os("PORT_NATIVE_DXIL_MANIFEST").unwrap()).unwrap();
    assert!(m.entries.iter().any(|e| matches!(
        e.recipe,
        PsoRecipe::Graphics { ps_hash: Some(h), rs_hash: r, .. } if (h, r) == (shader, root)
    )));
    let vs = fs::read(dir.join("vertex.dxil")).unwrap();
    let ps = m.read_blob(shader).unwrap();
    let rs = RootSignature::new_deferred(
        RootSignatureDesc::from_blob(&m.read_blob(root).unwrap()).unwrap(),
    );
    let opts = CompileOptions::default();
    let req = CompileRequest::new(&ps, Some(&rs), &opts);
    let raw = translate_unoptimized(&req).unwrap();
    let opt = translate(&req).unwrap();
    check_replay_layout(&raw, &opt);
    assert!(opt.msl.contains(".sample("));
    assert!(check_sites(&req, &raw, &opt) > 0);
    let g = Gpu::new();
    let sampler = nearest(&g);
    let mut tables = BTreeMap::<u32, Vec<Slot>>::new();
    let mut buffers = Vec::new();
    let mut tex = Vec::new();
    let mut bind = |t: Texture| {
        let slot = Slot::texture(rid(t.gpuResourceID()), 0., 0);
        tex.push(t);
        slot
    };
    let l = rs.layout();
    let mut args = l.new_argument_buffer();
    let param = |offset| {
        l.parameters
            .iter()
            .position(|p| p.offset == offset)
            .unwrap()
    };
    for r in &opt.access {
        assert!(!r.write);
        let file = dir.join(format!("{:?}-{}-{}", r.class, r.space, r.register));
        if let Binding::Root { offset } = r.binding {
            let slot = buffer_slot(&g, r.kind, &fs::read(file).unwrap(), &mut buffers);
            assert_ne!(slot.gpu_va, 0);
            args.set_root_descriptor(l, param(offset), slot.gpu_va);
            continue;
        }
        let Binding::Table { offset, index } = r.binding else {
            panic!("expected table")
        };
        let first = index as usize;
        let count = r.count.expect("bounded physical range") as usize;
        let slots = tables.entry(offset).or_default();
        slots.resize(slots.len().max(first + count), Slot::NULL);
        let slots = &mut slots[first..first + count];
        assert!(slots.iter().all(|s| *s == Slot::NULL));
        if r.kind == (ResourceKind::Texture2d { component: 9 }) {
            // A 16x16 float mip chain with an optional distinct slot.
            let spec: Vec<u32> = fs::read_to_string(file)
                .unwrap()
                .split_whitespace()
                .map(|x| x.parse().unwrap())
                .collect();
            assert!(matches!(spec.len(), 1 | 3));
            slots.fill(bind(mip_colors(&g, spec[0])));
            if let [_, index, base] = spec[..] {
                slots[index as usize] = bind(mip_colors(&g, base));
            }
        } else {
            assert_eq!(count, 1);
            slots[0] = match r.kind {
                ResourceKind::Sampler => Slot::sampler(rid(sampler.gpuResourceID()), 0.),
                ResourceKind::ConstantBuffer { .. }
                | ResourceKind::Raw
                | ResourceKind::Structured { .. } => {
                    buffer_slot(&g, r.kind, &fs::read(file).unwrap(), &mut buffers)
                }
                kind => bind(planes(&g, kind, &fs::read(file).unwrap())),
            };
        }
        for slot in slots {
            r.check_descriptor(slot).unwrap();
        }
    }
    for (offset, slots) in tables {
        let table = g.table(&slots);
        args.set_descriptor_table(l, param(offset), table.gpuAddress());
        buffers.push(table);
    }
    let formats: Vec<_> = text("targets")
        .split_whitespace()
        .map(|m| match m {
            "rg11b10" => MTLPixelFormat::RG11B10Float,
            "rgba32" => MTLPixelFormat::RGBA32Float,
            _ => panic!("unsupported target format {m}"),
        })
        .collect();
    for mode in [Some(Passes::NONE), Some(Passes::default()), None] {
        let targets = render(
            &g,
            &rs,
            [&vs, &ps],
            mode,
            &args.bytes,
            (&buffers, &tex),
            &formats,
        );
        assert!(targets.iter().flatten().any(|&v| v != 0));
        for (n, words) in targets.iter().enumerate() {
            let want = fs::read(dir.join(format!("target{n}.expected"))).unwrap();
            assert_eq!(words.len() * 4, want.len());
            for (i, (&word, b)) in words.iter().zip(want.chunks_exact(4)).enumerate() {
                assert_eq!(
                    word,
                    u32::from_le_bytes(b.try_into().unwrap()),
                    "target {n} word {i}, {mode:?}"
                );
            }
        }
        eprintln!("{shader:032x} exact target readback, passes={mode:?} (None uses converter)");
    }
}
