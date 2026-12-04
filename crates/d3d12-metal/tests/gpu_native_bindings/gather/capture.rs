//! Optional, trusted compute recipes. See native_dxil/texture/GATHER.md
//! for the input layout. The same original bytecode runs in both children.
use super::*;
use dxil_metal::{
    native::NativeBindings,
    native_dxil::{Binding, ResourceKind as Kind},
    pso_manifest::{PortablePsoManifest, PsoRecipe},
    translate_native, CompileOptions, CompileRequest,
};
use std::path::PathBuf;

#[test]
#[ignore = "requires external gather cases and Metal Shader Converter"]
fn captured_converter() {
    let q = Queue::new(ListType::Direct, "gather converter control").unwrap();
    run(&q, ShaderProducer::Msc);
}

struct Case {
    dir: PathBuf,
    key: u128,
    cs_hash: u128,
    rs: Arc<RootSignature>,
    cs: Vec<u8>,
    pin_tg: bool,
    immut_opt: bool,
}

fn cases() -> Vec<Case> {
    let manifest =
        PortablePsoManifest::load(env::var_os("PORT_TEST_GATHER_MANIFEST").unwrap()).unwrap();
    assert!(manifest.clean_tail);
    let mut cases: Vec<_> = fs::read_dir(env::var_os("PORT_TEST_GATHER_CASES").unwrap())
        .unwrap()
        .map(|e| e.unwrap().path())
        .filter(|p| p.is_dir())
        .collect();
    assert!(!cases.is_empty());
    cases.sort();
    cases
        .into_iter()
        .map(|dir| {
            let key =
                u128::from_str_radix(fs::read_to_string(dir.join("recipe")).unwrap().trim(), 16)
                    .unwrap();
            let recipe = &manifest
                .entries
                .iter()
                .find(|e| e.key == key)
                .unwrap()
                .recipe;
            let PsoRecipe::Compute {
                rs_hash,
                cs_hash,
                pin_tg,
                immut_opt,
            } = *recipe
            else {
                panic!("expected compute recipe")
            };
            let rs = RootSignature::new_deferred(
                RootSignatureDesc::from_blob(&manifest.read_blob(rs_hash).unwrap()).unwrap(),
            );
            let cs = manifest.read_blob(cs_hash).unwrap();
            Case {
                dir,
                key,
                cs_hash,
                rs,
                cs,
                pin_tg,
                immut_opt,
            }
        })
        .collect()
}

#[test]
#[ignore = "requires external gather cases and all three Metal SDKs"]
fn captured_libraries() {
    use dxil_metal::spirv_metal::{MetalTarget, MetalToolchain};
    let mut seen = std::collections::HashSet::new();
    for c in cases() {
        if !seen.insert(c.key) {
            continue;
        }
        let t = dxil_metal::native_dxil::translate(&CompileRequest::new(
            &c.cs,
            Some(&c.rs),
            &CompileOptions::default(),
        ))
        .unwrap();
        for target in [
            MetalTarget::macos(26, 0),
            MetalTarget::ios(26, 0),
            MetalTarget::ios_simulator(26, 0),
        ] {
            let lib = MetalToolchain::discover(target)
                .unwrap()
                .compile(&t.msl)
                .unwrap();
            target.check_deployment(&lib).unwrap();
            eprintln!("checked {target:?} {:032x}", c.cs_hash);
        }
    }
}

pub(super) fn run(q: &Queue, producer: ShaderProducer) {
    for case in cases() {
        dispatch(q, producer, case);
    }
}

fn words(b: &[u8]) -> Vec<u32> {
    assert!(b.len().is_multiple_of(4));
    b.chunks_exact(4)
        .map(|w| u32::from_le_bytes(w.try_into().unwrap()))
        .collect()
}

fn image(w: u32, h: u32, format: u32, flags: u32) -> Resource {
    Resource::new_committed_default(
        &ResourceDesc {
            Dimension: dim::TEXTURE2D,
            Width: w.into(),
            Height: h,
            DepthOrArraySize: 1,
            MipLevels: 1,
            SampleCount: 1,
            Format: format,
            Flags: flags,
            ..Default::default()
        },
        &HeapProperties {
            Type: heap_type::DEFAULT,
            ..Default::default()
        },
        "captured gather",
    )
    .unwrap()
}

fn dispatch(q: &Queue, producer: ShaderProducer, case: Case) {
    let Case {
        dir,
        key,
        cs_hash,
        rs,
        cs,
        pin_tg,
        immut_opt,
    } = case;
    let bytes = |name| fs::read(dir.join(name)).unwrap();
    let p = Arc::new(
        ComputePipeline::new_with_all_opts(rs.clone(), &cs, "captured gather", pin_tg, immut_opt)
            .unwrap(),
    );
    assert_eq!(p.shader.producer, producer);
    eprintln!(
        "{producer:?} linked {cs_hash:032x}, recipe {key:032x}, {}",
        dir.file_name().unwrap().to_string_lossy()
    );

    // Use the persisted requirements on replay. MSC supplies no native
    // contract, so decode only the slot locations for its independent run.
    let decoded;
    let bindings = if producer == ShaderProducer::Msc {
        decoded = translate_native(&CompileRequest::new(
            &cs,
            Some(&rs),
            &CompileOptions::default(),
        ))
        .unwrap();
        &decoded.bindings
    } else {
        p.shader.native_bindings.as_ref().unwrap()
    };
    let NativeBindings::Dxil(access) = bindings else {
        panic!("expected DXIL")
    };
    let [gx, gy, w, h, ow, oh]: [u32; 6] = fs::read_to_string(dir.join("shape"))
        .unwrap()
        .split_whitespace()
        .map(|v| v.parse().unwrap())
        .collect::<Vec<_>>()
        .try_into()
        .unwrap();
    assert!(gx > 0 && gy > 0 && w > 0 && w <= 64 && h > 0 && ow <= 256);
    assert_eq!(ow == 0, oh == 0);
    let constants = words(&bytes("cbv"));
    assert_eq!(constants.len(), 64);
    let cb = buffer(&constants);
    let pixels = words(&bytes("srv"));
    assert_eq!(pixels.len(), (w * h) as usize);
    let mut rows = vec![GUARD; h as usize * 64];
    for (dst, src) in rows
        .chunks_exact_mut(64)
        .zip(pixels.chunks_exact(w as usize))
    {
        dst[..w as usize].copy_from_slice(src);
    }
    let src = buffer(&rows);
    let input = image(w, h, 41, 0);
    let output = (ow != 0).then(|| image(ow, oh, 61, resource_flags::ALLOW_UNORDERED_ACCESS));
    let rb = buffer(&vec![0xcdcdcdcd; oh.max(1) as usize * 64]);
    let dst = PlacedFootprint {
        format: 61,
        ..footprint(ow, oh)
    };
    const MAX: usize = 1024;
    let append = dir.join("append").is_file();
    let data = buffer(&[GUARD; MAX + 2]);
    let count = buffer(&[0, GUARD, GUARD]);
    assert!(output.is_some() || append);
    assert!(
        !append
            || u64::from(gx) * u64::from(gy) * p.threadgroup.map(u64::from).iter().product::<u64>()
                <= MAX as u64
    );

    let alloc = CommandAllocator::new(ListType::Direct).unwrap();
    let mut list = CommandList::new(ListType::Direct).unwrap();
    list.begin(&alloc).unwrap();
    list.copy_texture_region(
        CopyLoc::Subresource(&input, 0),
        [0; 3],
        CopyLoc::Footprint(
            &src,
            PlacedFootprint {
                format: 41,
                ..footprint(w, h)
            },
        ),
        None,
    )
    .unwrap();
    if let Some(t) = &output {
        list.copy_texture_region(
            CopyLoc::Subresource(t, 0),
            [0; 3],
            CopyLoc::Footprint(&rb, dst),
            None,
        )
        .unwrap();
    }
    list.barrier();
    // Reserve a disjoint region per table, including unused descriptor holes.
    const STRIDE: usize = 128;
    let params = &rs.layout().parameters;
    let n = (params.len() * STRIDE) as u32;
    let heap = DescriptorHeap::new(heap_kind::CBV_SRV_UAV, n, true, "gather views").unwrap();
    let samplers = DescriptorHeap::new(heap_kind::SAMPLER, n, true, "gather samplers").unwrap();
    list.set_compute_pipeline(p.clone());
    list.set_descriptor_heaps(heap.gpu_base, samplers.gpu_base);
    list.compute_root.set_root_signature(rs.clone()).unwrap();
    let mut seen = [false; 5];
    for a in access {
        assert_eq!(a.count, Some(1));
        let Binding::Table { offset, index } = a.binding else {
            panic!("expected a table")
        };
        assert!((index as usize) < STRIDE);
        let param = params.iter().position(|x| x.offset == offset).unwrap();
        let table = if a.class == Class::Sampler {
            &samplers
        } else {
            &heap
        };
        let start = param * STRIDE;
        list.compute_root
            .set_table(
                param as u32,
                table.gpu_base + (start * std::mem::size_of::<Entry>()) as u64,
            )
            .unwrap();
        let (id, slot) = match (a.class, a.kind) {
            (Class::Cbv, Kind::ConstantBuffer { bytes }) if bytes <= 256 => {
                (0, views::cbv_entry(cb.gpu_va, 256))
            }
            (Class::Sampler, Kind::Sampler) => (
                1,
                views::sampler_entry(&views::SamplerDesc {
                    address: [3; 3],
                    max_lod: f32::MAX,
                    max_anisotropy: 1,
                    ..Default::default()
                })
                .unwrap(),
            ),
            (Class::Srv, Kind::Texture2d { component: 9 }) if a.sampled => {
                (2, views::srv_entry(Some(&input), None).unwrap())
            }
            (Class::Uav, Kind::Texture2d { component: 14 }) if a.write => (
                3,
                views::uav_entry(Some(output.as_ref().unwrap()), None).unwrap(),
            ),
            (Class::Uav, Kind::Structured { stride: 4 }) if a.counter => (
                4,
                views::uav_entry_with_counter(
                    Some(&data),
                    Some((&count, 0)),
                    Some(&desc(&[0, 1, 1, 0, MAX as u32, 4, 0, 0])),
                )
                .unwrap(),
            ),
            _ => panic!("unexpected access {a:?}"),
        };
        assert!(!seen[id]);
        seen[id] = true;
        put(table, start + index as usize, slot);
    }
    assert_eq!(seen, [true, true, true, output.is_some(), append]);
    list.dispatch(gx, gy, 1).unwrap();
    if let Some(t) = &output {
        list.barrier();
        list.copy_texture_region(
            CopyLoc::Footprint(&rb, dst),
            [0; 3],
            CopyLoc::Subresource(t, 0),
            None,
        )
        .unwrap();
    }
    list.close().unwrap();
    q.try_submit(&[&list.cb]).unwrap();
    q.wait_idle();
    if output.is_some() {
        let expected = bytes("expected");
        assert_eq!(expected.len(), (ow * oh) as usize);
        // The completed copy filled oh rows of the shared allocation.
        let rows = unsafe { std::slice::from_raw_parts(rb.cpu_ptr().unwrap(), oh as usize * 256) };
        for (y, (row, want)) in rows
            .chunks_exact(256)
            .zip(expected.chunks_exact(ow as usize))
            .enumerate()
        {
            assert_eq!(&row[..ow as usize], want, "output row {y}");
        }
        eprintln!("checked {ow}x{oh} output");
    }
    if append {
        let mut expected = words(&bytes("append"));
        expected.sort_unstable();
        let n = expected.len();
        assert!(n <= MAX);
        assert_eq!(
            read::<3>(&count),
            [n as u32, GUARD, GUARD],
            "counter and guard"
        );
        let mut got = read::<{ MAX + 2 }>(&data);
        assert_eq!(got[0], GUARD);
        assert!(got[n + 1..].iter().all(|&x| x == GUARD));
        got[1..n + 1].sort_unstable();
        assert_eq!(&got[1..n + 1], expected, "appended words");
        eprintln!("checked {n} appends and guards");
    }
    eprintln!("checked {gx}x{gy} groups");
}
