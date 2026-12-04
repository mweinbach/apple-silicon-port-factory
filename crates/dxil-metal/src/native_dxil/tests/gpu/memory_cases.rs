//! Explicit, local-only differential runs against original portable recipes.
//! Inputs, group counts and the independent expected images stay outside Git.
//! See NATIVE_DXIL_MEMORY.md. Only use trusted cases with valid root addresses.
use super::*;
use crate::pso_manifest::{PortablePsoManifest, PsoRecipe};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    path::{Path, PathBuf},
};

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

fn run(g: &Gpu, k: &Kernel, rs: &RootSignature, resources: &[ResourceAccess], dir: &Path) {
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
    let mut changed = false;
    for r in resources {
        assert_eq!(r.count, Some(1), "cases require singleton bindings");
        assert!(
            r.index_value.is_none(),
            "dynamic selections need per-slot images"
        );
        let c = match r.class {
            Class::Srv => "t",
            Class::Uav => "u",
            Class::Cbv => "b",
            Class::Sampler => "s",
        };
        let name = format!("{c}{}.{}", r.register, r.space);
        eprintln!("  {name} {:?} {:?}", r.kind, r.binding);
        let file = dir.join(&name);
        let slot = if r.class == Class::Sampler {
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
                textures.push((name, t, expected));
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
        assert!(index < 65536);
        let entries = tables.entry(offset).or_default();
        entries.resize(entries.len().max(index as usize + 1), Slot::NULL);
        assert_eq!(
            std::mem::replace(&mut entries[index as usize], slot),
            Slot::NULL
        );
    }
    assert!(changed, "at least one output must differ from its input");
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
        &textures.iter().map(|(_, t, _)| t).collect::<Vec<_>>(),
        groups,
    );
    for (name, b, expected) in &buffers {
        compare(name, expected, &read(b));
    }
    for (name, t, expected) in &textures {
        compare(name, expected, &read_texture(t));
    }
    eprintln!(
        "matched {groups:?} groups of {:?}, reference={}",
        k.threads, k.reference
    );
}

fn cases(reference: bool) {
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
        for k in g.kernels(&dxil, &rs, reference) {
            run(&g, &k, &rs, &translated.access, &dir);
        }
    }
}

#[test]
#[ignore = "requires physical Metal 4, PORT_NATIVE_DXIL_MANIFEST and PORT_NATIVE_DXIL_CASES"]
fn dispatch_memory_cases() {
    cases(false);
}

#[test]
#[ignore = "also requires the reference converter"]
fn compare_memory_cases() {
    cases(true);
}
