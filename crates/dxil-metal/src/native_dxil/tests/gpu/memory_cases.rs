//! Explicit, local-only differential runs against original portable recipes.
//! Inputs, group counts and the independent expected images stay outside Git.
//! See NATIVE_DXIL_MEMORY.md and docs/design/NATIVE_DXIL_DEFINEDNESS.md.
//! Only use trusted cases with valid root addresses.
use super::*;
use crate::pso_manifest::{PortablePsoManifest, PsoRecipe};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    path::{Path, PathBuf},
};

mod layers;

fn words(file: &Path) -> Vec<u32> {
    let data = fs::read(file).unwrap_or_else(|e| panic!("{}: {e}", file.display()));
    assert!(!data.is_empty() && data.len() % 4 == 0);
    data.chunks_exact(4)
        .map(|b| u32::from_le_bytes(b.try_into().unwrap()))
        .collect()
}

fn sizes<const N: usize>(file: PathBuf) -> [u32; N] {
    let size: Vec<u32> = fs::read_to_string(file)
        .unwrap()
        .split_whitespace()
        .map(|v| v.parse().unwrap())
        .collect();
    assert!(!size.contains(&0));
    size.try_into().unwrap()
}

fn compare(name: &str, expected: &[u32], actual: &[u32]) {
    assert_eq!(expected.len(), actual.len(), "{name}");
    if let Some(i) = expected.iter().zip(actual).position(|(a, b)| a != b) {
        panic!(
            "{name} word {i}: expected {:#010x}, read {:#010x}",
            expected[i], actual[i]
        );
    }
}

// One tightly packed, identity-mapped R32 view over the entire allocation.
// Keep both the view and the backing buffer resident. Native integer UAV
// atomics address the same words via gpu_va.
fn word_view(r: &ResourceAccess, component: u32, b: &Buffer) -> (Slot, Texture) {
    use crate::runtime::{buffer_metadata, buffer_metadata_word_uav};
    assert!(matches!(r.binding, Binding::Table { .. }));
    let format = match component {
        4 => MTLPixelFormat::R32Sint,
        5 => MTLPixelFormat::R32Uint,
        _ => panic!("case needs an integer R32 view"),
    };
    let bytes = b.length();
    let mut usage = MTLTextureUsage::ShaderRead;
    let metadata = if r.class == Class::Uav {
        usage |= MTLTextureUsage::ShaderWrite;
        buffer_metadata_word_uav(bytes as u64, component == 4)
    } else {
        assert_eq!(r.class, Class::Srv);
        buffer_metadata(bytes as u64, 0, true)
    };
    // The reader checked the nonempty word count. Every element fits in b.
    let desc = unsafe {
        MTLTextureDescriptor::textureBufferDescriptorWithPixelFormat_width_resourceOptions_usage(
            format,
            bytes / 4,
            b.resourceOptions(),
            usage,
        )
    };
    let view = b
        .newTextureWithDescriptor_offset_bytesPerRow(&desc, 0, bytes)
        .unwrap();
    let slot = Slot {
        gpu_va: b.gpuAddress(),
        texture_view_id: rid(view.gpuResourceID()),
        metadata,
    };
    (slot, view)
}

fn run(
    g: &Gpu,
    k: &Kernel,
    rs: &RootSignature,
    resources: &[ResourceAccess],
    dir: &Path,
    expect_change: bool,
) {
    let l = rs.layout();
    let param = |offset| {
        l.parameters
            .iter()
            .position(|p| p.offset == offset)
            .unwrap()
    };
    let mut root = l.new_argument_buffer();
    let mut tables = BTreeMap::<u32, Vec<Slot>>::new();
    let mut buffers = vec![];
    let mut textures = vec![];
    let mut samplers = vec![];
    let mut views = vec![];
    let mut repeated = BTreeMap::new();
    let mut changed = false;
    for r in resources {
        assert!(!r.counter, "case reader has no counter allocation");
        let c = match r.class {
            Class::Srv => "t",
            Class::Uav => "u",
            Class::Cbv => "b",
            Class::Sampler => "s",
        };
        let mut name = format!("{c}{}.{}", r.register, r.space);
        eprintln!("  {name} {:?} {:?}", r.kind, r.binding);
        let dynamic = r.count != Some(1) || r.index_value.is_some();
        if dynamic {
            // A trusted case may explicitly bind one read-only image to
            // every candidate slot. Require the exact finite span for each
            // selection. Overlapping selections must name the same image.
            assert!(r.class == Class::Srv && r.read && !r.write && !r.atomic && !r.comparison);
            assert!(matches!(r.kind, ResourceKind::Texture2d { .. }));
            assert!(matches!(r.binding, Binding::Table { .. }));
            let spec = fs::read_to_string(dir.join(format!("{name}.repeat"))).unwrap();
            let mut fields = spec.split_whitespace();
            let source: u32 = fields.next().unwrap().parse().unwrap();
            let count: u32 = fields.next().unwrap().parse().unwrap();
            assert!(fields.next().is_none() && count != 0 && r.count == Some(count));
            name = format!("t{source}.{}", r.space);
        }
        let file = dir.join(&name);
        let slot = if let Some(&(kind, slot)) = repeated.get(&name) {
            assert!(dynamic && r.kind == kind);
            slot
        } else if r.class == Class::Sampler {
            // This fixture convention only uses normalized, linear-clamp
            // sampling of single-mip images, with no LOD bias.
            assert_eq!(fs::read_to_string(file).unwrap().trim(), "linear-clamp");
            if let Binding::StaticSampler { index, .. } = r.binding {
                let s = rs.desc().static_samplers[index as usize];
                assert!(
                    matches!(s.filter, 0x14 | 0x15)
                        && s.address_u == 3
                        && s.address_v == 3
                        && s.mip_lod_bias == 0.
                        && s.min_lod <= 0.
                        && s.max_lod >= 0.
                        && s.flags == 0,
                    "{s:?}"
                );
            }
            let desc = MTLSamplerDescriptor::new();
            desc.setSupportArgumentBuffers(true);
            desc.setMinFilter(MTLSamplerMinMagFilter::Linear);
            desc.setMagFilter(MTLSamplerMinMagFilter::Linear);
            desc.setSAddressMode(MTLSamplerAddressMode::ClampToEdge);
            desc.setTAddressMode(MTLSamplerAddressMode::ClampToEdge);
            desc.setRAddressMode(MTLSamplerAddressMode::ClampToEdge);
            let sampler = g.device.newSamplerStateWithDescriptor(&desc).unwrap();
            let slot = Slot::sampler(rid(sampler.gpuResourceID()), 0.);
            samplers.push(sampler);
            slot
        } else {
            let data = words(&file);
            let expected = if r.write {
                words(&dir.join(format!("{name}.expected")))
            } else {
                data.clone()
            };
            assert_eq!(data.len(), expected.len());
            changed |= data != expected;
            if let Binding::Constants { offset, words } = r.binding {
                assert!(data[words as usize..].iter().all(|&v| v == 0));
                root.set_constants(l, param(offset), 0, &data[..words as usize]);
                continue;
            }
            if let ResourceKind::Texture2d { component } = r.kind {
                let format = match (component, r.atomic) {
                    (9, false) => MTLPixelFormat::RGBA32Float,
                    (5, false) => MTLPixelFormat::RG32Uint,
                    (4, true) => MTLPixelFormat::R32Sint,
                    (5, true) => MTLPixelFormat::R32Uint,
                    _ => panic!("unsupported case texture {:?}", r.kind),
                };
                let [w, h] = sizes(dir.join(format!("{name}.size")));
                let mut usage = MTLTextureUsage::empty();
                if r.read {
                    usage |= MTLTextureUsage::ShaderRead;
                }
                if r.write {
                    usage |= MTLTextureUsage::ShaderWrite;
                }
                if r.atomic {
                    usage |= MTLTextureUsage::ShaderAtomic;
                }
                let t = g.texture(format, w as usize, h as usize, usage);
                upload(&t, &data);
                let slot = Slot::texture(rid(t.gpuResourceID()), 0., 0);
                if r.atomic {
                    r.check_atomic_texture(&slot, &t, usage).unwrap();
                }
                if dynamic {
                    repeated.insert(name.clone(), (r.kind, slot));
                }
                textures.push((name, t, expected));
                slot
            } else if matches!(
                r.kind,
                ResourceKind::Texture2dArray { .. } | ResourceKind::Texture3d { .. }
            ) {
                let size = sizes(dir.join(format!("{name}.size")));
                let t = layers::upload(g, r, size, &data);
                let slot = Slot::texture(rid(t.gpuResourceID()), 0., 0);
                textures.push((name, t, expected));
                slot
            } else if let ResourceKind::TypedBuffer { component } = r.kind {
                let b = g.buffer(&bytes(&data));
                let (slot, view) = word_view(r, component, &b);
                views.push(view);
                buffers.push((name, b, expected));
                slot
            } else {
                match r.kind {
                    ResourceKind::Raw => (),
                    ResourceKind::Structured { stride } => {
                        assert_eq!((data.len() * 4) % stride as usize, 0)
                    }
                    ResourceKind::ConstantBuffer { bytes } => {
                        assert!(data.len() * 4 >= bytes as usize)
                    }
                    _ => panic!("unsupported case resource {:?}", r.kind),
                }
                let b = g.buffer(&bytes(&data));
                let slot = Slot::buffer(b.gpuAddress(), b.length() as u64);
                buffers.push((name, b, expected));
                slot
            }
        };
        if let Binding::Root { offset } = r.binding {
            assert_ne!(slot.gpu_va, 0);
            root.set_root_descriptor(l, param(offset), slot.gpu_va);
            continue;
        }
        let (Binding::Table { offset, index } | Binding::StaticSampler { offset, index }) =
            r.binding
        else {
            panic!("expected descriptor table")
        };
        if !(r.atomic && matches!(r.kind, ResourceKind::Texture2d { .. })) {
            r.check_descriptor(&slot).unwrap();
        }
        let end = index.checked_add(r.count.unwrap()).unwrap();
        assert!(end <= 1 << 20);
        let entries = tables.entry(offset).or_default();
        entries.resize(entries.len().max(end as usize), Slot::NULL);
        for entry in &mut entries[index as usize..end as usize] {
            assert!(*entry == Slot::NULL || (dynamic && *entry == slot));
            *entry = slot;
        }
    }
    assert_eq!(
        changed, expect_change,
        "only explicit unchanged controls may preserve all words"
    );
    let mut descriptors = vec![];
    for (offset, entries) in tables {
        let b = g.table(&entries);
        if l.static_samplers.is_some_and(|t| t.offset == offset) {
            root.set_static_sampler_table(l, b.gpuAddress());
        } else {
            root.set_descriptor_table(l, param(offset), b.gpuAddress());
        }
        descriptors.push(b);
    }
    let groups = sizes(dir.join("groups"));
    g.dispatch(
        k,
        &root.bytes,
        &descriptors
            .iter()
            .chain(buffers.iter().map(|(_, b, _)| b))
            .collect::<Vec<_>>(),
        &textures
            .iter()
            .map(|(_, t, _)| t)
            .chain(&views)
            .collect::<Vec<_>>(),
        groups,
    );
    for (name, b, expected) in &buffers {
        compare(name, expected, &read(b));
    }
    for (name, t, expected) in &textures {
        compare(name, expected, &layers::read(t));
    }
    eprintln!(
        "matched {groups:?} groups of {:?}, reference={}",
        k.threads, k.reference
    );
}

fn cases(kernels: impl Fn(&Gpu, &[u8], &RootSignature) -> Vec<Kernel>) {
    let manifest = PortablePsoManifest::load(
        std::env::var_os("PORT_NATIVE_DXIL_MANIFEST").expect("recipe directory"),
    )
    .unwrap();
    let dir = std::env::var_os("PORT_NATIVE_DXIL_CASES").expect("directory of trusted cases");
    let mut cases: Vec<_> = fs::read_dir(dir)
        .unwrap()
        .map(|e| e.unwrap().path())
        .filter(|f| f.is_dir())
        .collect();
    cases.sort();
    assert!(!cases.is_empty());
    let g = Gpu::new();
    for dir in cases {
        let hash = u128::from_str_radix(dir.file_name().unwrap().to_str().unwrap(), 16).unwrap();
        let roots: BTreeSet<_> = manifest
            .entries
            .iter()
            .filter_map(|e| match e.recipe {
                PsoRecipe::Compute {
                    cs_hash, rs_hash, ..
                } if cs_hash == hash => Some(rs_hash),
                _ => None,
            })
            .collect();
        assert_eq!(roots.len(), 1, "expected a unique original root");
        let root = *roots.first().unwrap();
        eprintln!("case {hash:032x}, root {root:032x}");
        let dxil = manifest.read_blob(hash).unwrap();
        let blob = manifest.read_blob(root).unwrap();
        let rs = RootSignature::new_deferred(RootSignatureDesc::from_blob(&blob).unwrap());
        let opts = CompileOptions::default();
        let translated = translate(&CompileRequest::new(&dxil, Some(&rs), &opts)).unwrap();
        // An unchanged case alone cannot prove dispatch. Require a positive
        // case with the same original kernel and root for every control.
        let controls = dir.join("unchanged");
        let mut unchanged = vec![];
        if controls.try_exists().unwrap() {
            for entry in fs::read_dir(&controls).unwrap() {
                let file = entry.unwrap().path();
                assert!(file.is_dir());
                unchanged.push(file);
            }
            assert!(!unchanged.is_empty());
            unchanged.sort();
        }
        for k in kernels(&g, &dxil, &rs) {
            ComputeWaveRequirement::from_dxil(&dxil)
                .unwrap()
                .check(k.pso.threadExecutionWidth())
                .unwrap();
            run(&g, &k, &rs, &translated.access, &dir, true);
            for control in &unchanged {
                eprintln!(
                    "unchanged control {}",
                    control.file_name().unwrap().to_string_lossy()
                );
                run(&g, &k, &rs, &translated.access, control, false);
            }
        }
    }
}

#[test]
#[ignore = "requires physical Metal 4, PORT_NATIVE_DXIL_MANIFEST and PORT_NATIVE_DXIL_CASES"]
fn dispatch_memory_cases() {
    cases(|g, dxil, rs| g.kernels(dxil, rs, false));
}

#[test]
#[ignore = "also requires the reference converter"]
fn compare_memory_cases() {
    cases(|g, dxil, rs| g.kernels(dxil, rs, true));
}

#[test]
#[ignore = "requires physical Metal 4, local cases and the memory-only native compiler"]
fn dispatch_compiled_memory_cases() {
    use crate::{
        cache::run_cache_only, hash::hash128, BackendKind, CompilerPolicy, ShaderPipeline,
        ShaderProducer, ShaderStage,
    };

    let p = ShaderPipeline::global().unwrap();
    assert_eq!(p.policy(), CompilerPolicy::Native);
    assert_eq!(p.backend(), BackendKind::InProcess);
    assert!(p.cache().config().disk_dir.is_none() && p.cache().fallback_dir().is_none());
    assert!(p.manifest().is_none());
    cases(|g, dxil, rs| {
        // Use the production library and its reflection. Report both keys
        // so the caller can match an independently linked native-coverage PSO.
        let opts = CompileOptions::default();
        let req = CompileRequest::new(dxil, Some(rs), &opts).stage(ShaderStage::Compute);
        let built = p.compile(&req).unwrap();
        assert_eq!(built.producer, ShaderProducer::NativeDxil);
        assert_eq!(built.key, req.cache_key(p.converter_fingerprint()));
        let hit = run_cache_only(|| p.compile(&req)).unwrap();
        assert_eq!(hit.producer, ShaderProducer::NativeDxil);
        assert_eq!(hit.key, built.key);
        assert!(
            hit.metallib == built.metallib,
            "cache hit changed the library"
        );
        eprintln!(
            "artifact_key={:032x} metallib_hash={:032x}",
            hit.key,
            hash128(&hit.metallib)
        );
        vec![g.metallib(&hit)]
    });
}
