use super::*;

enum View {
    Buffer(Buffer),
    Texture(Texture),
}

/// Filter the *input* first, so unsupported originals remain in the denominator.
/// This checks creation of native pipelines, without guessing dispatch bindings.
#[test]
#[ignore = "requires PORT_NATIVE_DXIL_MANIFEST and a physical Metal 4 device"]
fn compile_indexed_manifest() {
    let g = Gpu::new();
    let mut dynamic = 0;
    let mut varying = 0;
    let mut direct = 0;
    super::super::super::corpus::replay_selected(
        |bytes| {
            let c = dxbc::Container::parse(bytes).unwrap();
            c.feature_flags() & arrays::FEATURES != 0
                || c.psv_resources()
                    .is_some_and(|rs| rs.iter().any(|r| r.lower_bound != r.upper_bound))
        },
        |bytes, t| {
            objc2::rc::autoreleasepool(|_| {
                let k = g.native(t);
                assert!(
                    k.threads.into_iter().product::<u32>() as usize
                        <= k.pso.maxTotalThreadsPerThreadgroup()
                );
                ComputeWaveRequirement::from_dxil(bytes)
                    .unwrap()
                    .check(k.pso.threadExecutionWidth())
                    .unwrap();
                dynamic += usize::from(t.access.iter().any(|r| r.index_value.is_some()));
                varying += usize::from(t.access.iter().any(|r| r.nonuniform));
                direct += usize::from(
                    t.access
                        .iter()
                        .any(|r| matches!(r.binding, Binding::Heap { .. })),
                );
            })
        },
    );
    eprintln!("accepted pipelines with dynamic indexing {dynamic}, nonuniform {varying}, direct heaps {direct} (overlapping counts)");
}

/// Supply a trusted, independently prepared one-group case. Inputs and full
/// expected outputs live outside the tree. See arrays/README.md for the format.
#[test]
#[ignore = "requires a trusted PORT_NATIVE_DXIL_CASE, manifest, physical Metal 4 and converter"]
fn compare_indexed_capture() {
    use std::{collections::BTreeMap, fs, path::PathBuf};
    let dir = PathBuf::from(std::env::var_os("PORT_NATIVE_DXIL_CASE").expect("case directory"));
    let hash =
        u128::from_str_radix(fs::read_to_string(dir.join("shader")).unwrap().trim(), 16).unwrap();
    let (dxil, rs) = original_compute(hash);
    let t = translate(&CompileRequest::new(
        &dxil,
        Some(&rs),
        &CompileOptions::default(),
    ))
    .unwrap();
    assert!(
        t.access.iter().any(|r| r.index_value.is_some()),
        "expected indexed access"
    );
    let l = rs.layout();
    let g = Gpu::new();
    for k in g.kernels(&dxil, &rs, true) {
        ComputeWaveRequirement::from_dxil(&dxil)
            .unwrap()
            .check(k.pso.threadExecutionWidth())
            .unwrap();
        let mut root = l.new_argument_buffer();
        let mut tables = BTreeMap::<u32, Vec<Slot>>::new();
        let mut buffers = vec![];
        let mut textures = vec![];
        let mut outputs = vec![];
        for r in &t.access {
            let (offset, first) = match r.binding {
                Binding::Root { offset } => (offset, 0),
                Binding::Table { offset, index } => (offset, index),
                _ => panic!("expected table or root descriptor, got {r:?}"),
            };
            let n = r.count.expect("case needs a finite physical range");
            for j in 0..n {
                let name = format!("{:?}-{}-{}", r.class, r.space, r.register + j);
                if dir.join(format!("{name}.repeat-tail")).is_file() {
                    assert!(j > 0 && !r.write && matches!(r.binding, Binding::Table { .. }));
                    let slots = tables.entry(offset).or_default();
                    let end = (first + n) as usize;
                    slots.resize(slots.len().max(end), Slot::NULL);
                    assert!(slots[(first + j) as usize..end]
                        .iter()
                        .all(|s| *s == Slot::NULL));
                    let at = (first + j) as usize;
                    let last = slots[at - 1];
                    slots[at..end].fill(last);
                    break;
                }
                let input = fs::read(dir.join(&name)).unwrap_or_else(|e| panic!("{name}: {e}"));
                let (slot, view) = match r.kind {
                    ResourceKind::Texture2d { component: 9 } => {
                        let mut usage = MTLTextureUsage::ShaderRead;
                        if r.write {
                            usage |= MTLTextureUsage::ShaderWrite;
                        }
                        let tex = g.texture(
                            MTLPixelFormat::RGBA32Float,
                            k.threads[0] as usize + 1,
                            k.threads[1] as usize + 1,
                            usage,
                        );
                        assert_eq!(input.len(), tex.width() * tex.height() * 16);
                        upload(
                            &tex,
                            &input
                                .chunks_exact(4)
                                .map(|w| u32::from_le_bytes(w.try_into().unwrap()))
                                .collect::<Vec<_>>(),
                        );
                        let slot = Slot::texture(rid(tex.gpuResourceID()), 0., 0);
                        textures.push(tex.clone());
                        (slot, View::Texture(tex))
                    }
                    ResourceKind::Raw
                    | ResourceKind::Structured { .. }
                    | ResourceKind::ConstantBuffer { .. } => {
                        if let ResourceKind::ConstantBuffer { bytes } = r.kind {
                            assert!(input.len() >= bytes as usize && input.len() % 256 == 0);
                        }
                        let b = g.buffer(&input);
                        let slot = Slot::buffer(b.gpuAddress(), b.length() as u64);
                        buffers.push(b.clone());
                        (slot, View::Buffer(b))
                    }
                    _ => panic!("unsupported case view {r:?}"),
                };
                if r.write {
                    let expected = fs::read(dir.join(format!("{name}.expected"))).unwrap();
                    assert_eq!(expected.len(), input.len());
                    assert_ne!(expected, input, "case must exercise {name}");
                    outputs.push((name, expected, view));
                }
                if matches!(r.binding, Binding::Root { .. }) {
                    let p = l
                        .parameters
                        .iter()
                        .position(|p| p.offset == offset)
                        .unwrap();
                    root.set_root_descriptor(l, p, slot.gpu_va);
                } else {
                    r.check_descriptor(&slot).unwrap();
                    let slots = tables.entry(offset).or_default();
                    let at = (first + j) as usize;
                    slots.resize(slots.len().max(at + 1), Slot::NULL);
                    assert_eq!(std::mem::replace(&mut slots[at], slot), Slot::NULL);
                }
            }
        }
        assert!(!outputs.is_empty());
        for (offset, mut slots) in tables {
            let p = l
                .parameters
                .iter()
                .position(|p| p.offset == offset)
                .unwrap();
            let crate::RootParameterLayoutKind::DescriptorTable { ranges, .. } =
                &l.parameters[p].kind
            else {
                panic!()
            };
            for range in ranges {
                if let Some(n) = range.num_descriptors {
                    let end = range.descriptor_offset.checked_add(n).unwrap();
                    slots.resize(slots.len().max(end as usize), Slot::NULL);
                }
            }
            let table = g.table(&slots);
            root.set_descriptor_table(l, p, table.gpuAddress());
            buffers.push(table);
        }
        g.dispatch(
            &k,
            &root.bytes,
            &buffers.iter().collect::<Vec<_>>(),
            &textures.iter().collect::<Vec<_>>(),
            [1, 1, 1],
        );
        for (name, expected, view) in outputs {
            let got = match view {
                View::Texture(t) => read_texture(&t),
                View::Buffer(b) => read(&b),
            };
            assert_eq!(
                bytes(&got),
                expected,
                "{hash:032x} {name}, reference={}",
                k.reference
            );
            eprintln!(
                "{hash:032x} {name} matched {} bytes, reference={}",
                expected.len(),
                k.reference
            );
        }
    }
}
