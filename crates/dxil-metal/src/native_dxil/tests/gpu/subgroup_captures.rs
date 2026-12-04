//! Optional differential inputs. Supply a manifest and an explicit case list
//! only for inspected kernels with deterministic, fully written, finite outputs.
//! Never infer dispatch dimensions or resource contents from a recipe alone.
use super::*;
use crate::pso_manifest::{PortablePsoManifest, PsoRecipe};
use std::collections::{BTreeMap, BTreeSet};

#[test]
#[ignore = "requires original compute recipes, inspected dispatch cases, Metal 4 and the reference converter"]
fn dispatch_textures_against_reference() {
    let file =
        std::env::var_os("PORT_TEST_WAVE_TEXTURE_CASES").expect("set the inspected case list");
    let manifest = PortablePsoManifest::load(
        std::env::var_os("PORT_NATIVE_DXIL_MANIFEST")
            .expect("set the portable PSO manifest directory"),
    )
    .unwrap();
    assert!(manifest.clean_tail);
    let g = Gpu::new();
    let cases = std::fs::read_to_string(file).unwrap();
    let mut count = 0;
    for line in cases.lines().filter(|l| !l.trim().is_empty()) {
        let mut args = line.split_whitespace();
        let key = u128::from_str_radix(args.next().unwrap(), 16).unwrap();
        let groups = std::array::from_fn(|_| args.next().unwrap().parse::<u32>().unwrap());
        let sizes: [Vec<usize>; 2] = std::array::from_fn(|_| {
            args.next()
                .unwrap()
                .split(',')
                .map(|v| v.parse().unwrap())
                .collect()
        });
        assert!(args.next().is_none() && groups.iter().all(|&n| n > 0));
        let entry = manifest.entries.iter().find(|e| e.key == key).unwrap();
        let PsoRecipe::Compute {
            rs_hash, cs_hash, ..
        } = entry.recipe
        else {
            panic!("expected compute recipe")
        };
        let rs = RootSignature::new_deferred(
            RootSignatureDesc::from_blob(&manifest.read_blob(rs_hash).unwrap()).unwrap(),
        );
        let dxil = manifest.read_blob(cs_hash).unwrap();
        let opts = CompileOptions::default();
        let req = CompileRequest::new(&dxil, Some(&rs), &opts);
        let t = translate(&req).unwrap();
        let plain = translate_unoptimized(&req).unwrap();
        assert_eq!(
            plain.access, t.access,
            "both translations must use these bindings"
        );
        let kernels = [g.native(&plain), g.native(&t), g.reference(&req)];
        for k in &kernels {
            ComputeWaveRequirement::from_dxil(&dxil)
                .unwrap()
                .check(k.pso.threadExecutionWidth())
                .unwrap();
        }
        let mut resources = vec![];
        let mut tables = BTreeMap::<u32, Vec<Slot>>::new();
        let mut used = BTreeSet::new();
        for r in &t.access {
            assert_eq!(r.space, 0);
            assert_eq!(r.count, Some(1));
            assert!(r.index_value.is_none() && !r.atomic && !r.sampled);
            assert_eq!(r.kind, ResourceKind::Texture2d { component: 9 });
            let output = match r.class {
                Class::Srv => false,
                Class::Uav => true,
                _ => panic!("expected SRV inputs and UAV outputs"),
            };
            assert_eq!(r.write, output);
            let n = sizes[output as usize][r.register as usize];
            assert_ne!(n, 0);
            let texture = g.texture(
                MTLPixelFormat::RGBA32Float,
                n,
                n,
                if output {
                    MTLTextureUsage::ShaderRead | MTLTextureUsage::ShaderWrite
                } else {
                    MTLTextureUsage::ShaderRead
                },
            );
            let Binding::Table { offset, index } = r.binding else {
                panic!("expected table binding")
            };
            assert!(used.insert((offset, index)), "aliased table slot");
            let slots = tables.entry(offset).or_default();
            while slots.len() <= index as usize {
                slots.push(Slot::NULL);
            }
            slots[index as usize] = Slot::texture(rid(texture.gpuResourceID()), 0., 0);
            resources.push((texture, r));
        }
        let mut root = rs.layout().new_argument_buffer();
        let buffers: Vec<_> = tables
            .into_iter()
            .map(|(offset, slots)| {
                let b = g.table(&slots);
                root.bytes[offset as usize..][..8].copy_from_slice(&b.gpuAddress().to_le_bytes());
                b
            })
            .collect();
        let buffers: Vec<_> = buffers.iter().collect();
        let textures: Vec<_> = resources.iter().map(|(t, _)| t).collect();
        for varied in [false, true] {
            let images = kernels.each_ref().map(|k| {
                for (j, (t, r)) in resources.iter().enumerate() {
                    let pixels: Vec<_> = (0..4 * t.width() * t.height())
                        .map(|i| {
                            if r.write && r.texel_load {
                                // Some kernels accumulate at the destination.
                                0.375
                            } else if r.write {
                                f32::NAN
                            } else if varied {
                                1.0 + ((17 * i + 31 * j) % 127) as f32 / 4096.0
                            } else {
                                1.0
                            }
                            .to_bits()
                        })
                        .collect();
                    upload(t, &pixels);
                }
                g.dispatch(k, &root.bytes, &buffers, &textures, groups);
                resources
                    .iter()
                    .filter(|(_, r)| r.write)
                    .flat_map(|(t, r)| {
                        let image = read_texture(t);
                        if r.texel_load {
                            assert!(
                                image.chunks_exact(4).all(|p| p != [0.375f32.to_bits(); 4]),
                                "unchanged destination texel"
                            );
                        }
                        image
                    })
                    .collect::<Vec<_>>()
            });
            let [plain, optimized, reference] = images;
            assert!(!reference.is_empty());
            for (mode, native) in [("unoptimized", plain), ("optimized", optimized)] {
                assert_eq!(native.len(), reference.len());
                let mut worst = 0.0f32;
                let mut exact = 0;
                for (i, (&x, &y)) in native.iter().zip(&reference).enumerate() {
                    exact += usize::from(x == y);
                    let (x, y) = (f32::from_bits(x), f32::from_bits(y));
                    let delta = (x - y).abs();
                    assert!(
                    x.is_finite() && y.is_finite() && delta <= 1e-5 * y.abs().max(1.0),
                    "recipe {key:032x} {mode} varied={varied} word {i}: native {x}, reference {y}"
                );
                    worst = worst.max(delta);
                }
                eprintln!(
                "recipe {key:032x} {mode} varied={varied}: {exact}/{} exact, max absolute error {worst}",
                native.len()
            );
            }
        }
        count += 1;
    }
    assert_ne!(count, 0, "empty external case list");
}
