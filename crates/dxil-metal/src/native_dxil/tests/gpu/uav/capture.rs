//! Caller-selected, inspected inputs. The PSO manifest does not encode
//! dispatch sizes, descriptor contents, or the correct output multiset.
use super::*;
use crate::pso_manifest::{PortablePsoManifest, PsoRecipe};
use std::collections::BTreeMap;

#[test]
#[ignore = "requires PORT_NATIVE_DXIL_MANIFEST and Metal 4"]
fn link_extended_uavs() {
    let gpu = Gpu::new();
    let (mut counters, mut coherent) = (0, 0);
    super::super::super::corpus::replay(|t| {
        let counter = t.access.iter().any(|a| a.counter);
        let device = t.access.iter().any(|a| a.globally_coherent);
        if counter || device {
            gpu.native(t);
            counters += usize::from(counter);
            coherent += usize::from(device);
            eprintln!("linked extended UAV kernel counter={counter} coherent={device}");
        }
    });
    eprintln!("Metal PSOs linked with counters {counters}, device coherence {coherent}");
}

#[test]
#[ignore = "requires an inspected append recipe, expected output, Metal 4 and the reference converter"]
fn compare_captured_append() {
    let manifest =
        PortablePsoManifest::load(std::env::var_os("PORT_NATIVE_DXIL_MANIFEST").unwrap()).unwrap();
    assert!(manifest.clean_tail);
    let hash = u128::from_str_radix(&std::env::var("PORT_TEST_COUNTER_CS").unwrap(), 16).unwrap();
    let mut expected: Vec<u32> = std::env::var("PORT_TEST_COUNTER_WORDS")
        .unwrap()
        .split(',')
        .map(|w| w.parse().unwrap())
        .collect();
    assert!(!expected.is_empty() && expected.len() <= 256);
    expected.sort_unstable();
    let g = Gpu::new();
    let mut count = 0;
    for entry in &manifest.entries {
        let PsoRecipe::Compute {
            cs_hash, rs_hash, ..
        } = entry.recipe
        else {
            continue;
        };
        if cs_hash != hash {
            continue;
        }
        let rs = RootSignature::new_deferred(
            RootSignatureDesc::from_blob(&manifest.read_blob(rs_hash).unwrap()).unwrap(),
        );
        let dxil = manifest.read_blob(cs_hash).unwrap();
        let opts = CompileOptions::default();
        let req = CompileRequest::new(&dxil, Some(&rs), &opts);
        let t = translate(&req).unwrap();
        assert_eq!(t.access, translate_unoptimized(&req).unwrap().access);
        assert_eq!(t.access.len(), 2);
        assert_eq!(
            t.reflection.info,
            StageInfo::Compute {
                threadgroup_size: [8, 8, 1]
            }
        );
        let input = g.texture(
            MTLPixelFormat::RGBA32Float,
            16,
            16,
            MTLTextureUsage::ShaderRead,
        );
        let pixels: Vec<_> = (0..256)
            .flat_map(|i| {
                let x = i % 16;
                let y = i / 16;
                [((3 * x + 5 * y) % 4) as f32 * 0.25, 0., 0., 1.].map(f32::to_bits)
            })
            .collect();
        upload(&input, &pixels);
        for k in g.kernels(&dxil, &rs, true) {
            let output = g.buffer(&bytes(&[GUARD; 258]));
            let words = g.buffer(&bytes(&[0, GUARD, GUARD]));
            let (texture, view) = counter_texture(&words, 0, 1);
            let mut tables = BTreeMap::<u32, Vec<Slot>>::new();
            let (mut src, mut dst) = (false, false);
            for a in &t.access {
                assert_eq!(a.count, Some(1));
                let Binding::Table { offset, index } = a.binding else {
                    panic!("expected table")
                };
                let slots = tables.entry(offset).or_default();
                while slots.len() <= index as usize {
                    slots.push(Slot::NULL);
                }
                let slot = &mut slots[index as usize];
                assert_eq!(*slot, Slot::NULL);
                *slot = match (a.class, a.kind) {
                    (Class::Srv, ResourceKind::Texture2d { component: 9 }) => {
                        src = true;
                        Slot::texture(rid(input.gpuResourceID()), 0., 0)
                    }
                    (Class::Uav, ResourceKind::Structured { stride: 4 }) if a.counter => {
                        dst = true;
                        let s = counter_slot(&output, 1, 256, &texture, 0);
                        assert_eq!(
                            a.check_counter_descriptor(&s, view).unwrap(),
                            words.gpuAddress()
                        );
                        s
                    }
                    _ => panic!("unexpected access {a:?}"),
                };
            }
            assert!(src && dst);
            let mut root = rs.layout().new_argument_buffer();
            let mut buffers = vec![];
            for (offset, slots) in tables {
                let b = g.table(&slots);
                root.bytes[offset as usize..][..8].copy_from_slice(&b.gpuAddress().to_le_bytes());
                buffers.push(b);
            }
            let mut resident: Vec<_> = buffers.iter().collect();
            resident.extend([&output, &words]);
            g.dispatch(&k, &root.bytes, &resident, &[&input], [2, 2, 1]);
            assert_eq!(read(&words), [expected.len() as u32, GUARD, GUARD]);
            let mut data = read(&output);
            assert_eq!(data[0], GUARD);
            assert!(data[expected.len() + 1..].iter().all(|&v| v == GUARD));
            data[1..=expected.len()].sort_unstable();
            assert_eq!(&data[1..=expected.len()], expected);
        }
        eprintln!(
            "verified {} appended words for {cs_hash:032x} root {rs_hash:032x}",
            expected.len()
        );
        count += 1;
    }
    assert!(count > 0, "no matching compute recipe");
}
