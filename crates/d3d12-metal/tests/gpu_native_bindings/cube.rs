//! Compare an ordinary cube, a privately projected one-cube array, and the
//! same array as seen by a second root parameter, against decoded BC6H.
use super::*;
use descriptor::resource_heap as tracked;

const SHADER: &[u8] = include_bytes!("../fixtures/single_cube.cs.dxil");
const CUBE: &[u32] = &[95, 9, 0x1688, 0, 0, 6];
const ARRAY: &[u32] = &[95, 10, 0x1688, 0, 0, 6, 0, 1];
const SHIFTED: &[u32] = &[95, 10, 0x1a0a, 0, 1, u32::MAX, 6, 1];
const WORDS: usize = 6 * 6 * 8 + 2;

fn endpoints(i: u32) -> [u32; 3] {
    [400 + i, 480 + i, 560 + i]
}

fn expected(i: u32, bgr: bool) -> [u32; 4] {
    // BC6H unsigned, 10-bit interior endpoints, weight zero. Finish the
    // unsigned unquantization and widen these positive normal half values.
    let [r, g, b] = endpoints(i).map(|v| {
        let half = ((v * 64 + 32) * 31) >> 6;
        (half + (112 << 10)) << 13
    });
    if bgr {
        [b, g, r, 1f32.to_bits()]
    } else {
        [r, g, b, 1f32.to_bits()]
    }
}

fn placed(d: ResourceDesc, label: &str) -> Resource {
    use d3d12_metal::{
        metal::{heap::Heap, resource::allocation_info},
        types::HeapDesc,
    };
    let heap = Arc::new(
        Heap::new(
            &HeapDesc {
                SizeInBytes: allocation_info(&d).unwrap().0,
                Properties: HeapProperties {
                    Type: heap_type::DEFAULT,
                    ..Default::default()
                },
                ..Default::default()
            },
            "cube backing",
        )
        .unwrap(),
    );
    Resource::new_placed_default(&heap, 0, &d, label).unwrap()
}

fn image(q: &Queue) -> Resource {
    // Exercise placed backing in the live queue. Snapshot replay rebuilds
    // the same subresources as a committed texture.
    let d = ResourceDesc {
        Dimension: dim::TEXTURE2D,
        Width: 32,
        Height: 32,
        DepthOrArraySize: 12,
        MipLevels: 6,
        SampleCount: 1,
        Format: 95,
        ..Default::default()
    };
    let r = placed(d, "two BC6H cubes");
    let alloc = CommandAllocator::new(ListType::Direct).unwrap();
    let mut l = CommandList::new(ListType::Direct).unwrap();
    l.begin(&alloc).unwrap();
    let mut data = vec![];
    for i in 0..72 {
        // Mode 11, endpoint 0 RGB, zero second endpoint and indices.
        let [r, g, b] = endpoints(i).map(u64::from);
        let bits = 3 | (r << 5) | (g << 15) | (b << 25);
        data.extend([bits as u32, (bits >> 32) as u32, 0, 0].repeat(2048 / 16));
    }
    let upload = buffer(&data);
    for i in 0..72 {
        let size = 32 >> (i % 6);
        let fp = PlacedFootprint {
            offset: u64::from(i) * 2048,
            format: 95,
            ..footprint(size, size)
        };
        l.copy_texture_region(
            CopyLoc::Subresource(&r, i),
            [0; 3],
            CopyLoc::Footprint(&upload, fp),
            None,
        )
        .unwrap();
    }
    l.close().unwrap();
    submit(q, &l);
    r
}

fn submit(q: &Queue, l: &CommandList) {
    q.try_submit(&[&l.cb]).unwrap();
    q.wait_idle();
    assert_eq!(q.take_submission_error(), None);
}

fn overlapping(mut desc: RootSignatureDesc) -> Arc<RootSignature> {
    desc.parameters.pop();
    let Param::DescriptorTable(ranges) = &mut desc.parameters[1].kind else {
        unreachable!()
    };
    ranges.push(range(Class::Srv, 1, 1, 1, 1));
    RootSignature::new_deferred(desc)
}

enum Case {
    Native,
    Reference,
    RecordOnly,
    RecordArrayOnly { tracked: bool },
}

pub(super) fn run(q: &Queue, native: bool) {
    exercise(
        q,
        if native {
            Case::Native
        } else {
            Case::Reference
        },
    );
    draw::run(q, native);
    indexed::run(q, native);
    array::run(q, native);
}

fn exercise(q: &Queue, case: Case) {
    let native = matches!(case, Case::Native);
    let rs = signature(
        vec![
            Param::Constants {
                shader_register: 0,
                register_space: 0,
                num_32bit_values: 1,
            },
            Param::DescriptorTable(vec![
                range(Class::Srv, 0, 1, 1, 1),
                range(Class::Uav, 0, 0, 1, 4),
            ]),
            Param::DescriptorTable(vec![range(Class::Srv, 1, 1, 1, 0)]),
        ],
        vec![StaticSampler {
            filter: 0,
            address_u: 3,
            address_v: 3,
            address_w: 3,
            ..Default::default()
        }],
    );
    let pso = Arc::new(ComputePipeline::new(rs.clone(), SHADER, "cube and array").unwrap());
    assert_eq!(pso.shader.producer == ShaderProducer::NativeDxil, native);
    let texture = image(q);
    let out = buffer(&[GUARD; WORDS]);
    let heap = tracked::new(5, true, "volatile cube and output").unwrap();
    let cpu = tracked::new(1, false, "copied source").unwrap();
    let srv = |i: usize, words: &[u32]| unsafe {
        tracked::write_srv(cpu.cpu_base, Some(&texture), Some(&desc(words))).unwrap();
        tracked::copy(heap.cpu_base + 24 * i, cpu.cpu_base, 1);
    };
    srv(0, ARRAY);
    srv(1, CUBE);
    unsafe {
        tracked::write_uav(
            heap.cpu_base + 4 * 24,
            Some(&out),
            None,
            Some(&desc(&[39, 1, 1, 0, (WORDS - 2) as u32, 0, 0, 0, 1])),
        )
        .unwrap()
    };
    let alloc = CommandAllocator::new(ListType::Direct).unwrap();
    let begin = |pso: &Arc<ComputePipeline>, second: Option<u64>| {
        write(&out, &[GUARD; WORDS]);
        let mut l = CommandList::new(ListType::Direct).unwrap();
        l.begin(&alloc).unwrap();
        l.set_compute_pipeline(pso.clone());
        l.set_descriptor_heaps(heap.gpu_base, 0);
        l.compute_root.set_root_signature(pso.rs.clone()).unwrap();
        l.compute_root.set_constants(0, 0, &[6]).unwrap();
        l.compute_root.set_table(1, heap.gpu_base).unwrap();
        if let Some(offset) = second {
            l.compute_root.set_table(2, heap.gpu_base + offset).unwrap();
        }
        l
    };
    let make = |pso: &Arc<ComputePipeline>, second, indirect: Option<&Resource>| {
        let mut l = begin(pso, second);
        if let Some(args) = indirect {
            let layout = IndirectLayout::new(12, &[(arg::DISPATCH, [0; 3])]).unwrap();
            l.execute_indirect(&layout, 1, args.gpu_va, None, None)
                .unwrap();
        } else {
            l.dispatch(1, 6, 1).unwrap();
        }
        l.close().unwrap();
        l
    };
    let record = |same: bool| make(&pso, Some(if same { 24 } else { 0 }), None);
    if let Case::RecordOnly | Case::RecordArrayOnly { .. } = case {
        // Let the stock observer see the mismatch. Reset the recording
        // before submission so the reference kernel never executes it.
        match case {
            Case::RecordOnly => srv(1, ARRAY),
            Case::RecordArrayOnly { tracked: false } => {
                descriptor::bump_desc_heap_range(heap.cpu_base + 24, 24);
            }
            _ => {}
        }
        let mut l = record(true);
        l.begin(&alloc).unwrap();
        l.close().unwrap();
        assert_eq!(read::<WORDS>(&out), [GUARD; WORDS]);
        return;
    }
    let verify = |shifted: bool, faces: u32| {
        let result = read::<WORDS>(&out);
        assert_eq!((result[0], result[WORDS - 1]), (GUARD, GUARD));
        for mip in 0..6 {
            for face in 0..6 {
                let i = if shifted {
                    6 * (6 + face) + (1 + mip).min(5)
                } else {
                    6 * face + mip
                };
                let want = if face < faces {
                    expected(i, shifted)
                } else {
                    [GUARD; 4]
                };
                let start = 1 + (mip * 6 + face) as usize * 8;
                assert_eq!(
                    result[start..start + 4],
                    want,
                    "cube face {face}, level {mip}"
                );
                assert_eq!(
                    result[start + 4..start + 8],
                    want,
                    "array face {face}, level {mip}"
                );
            }
        }
    };
    let check = |l: &CommandList, shifted: bool| {
        let slots = || {
            [0, 1, 4]
                .map(|i| unsafe { ((heap.cpu_base + i * 24) as *const Entry).read_unaligned() })
        };
        let before = slots();
        submit(q, l);
        assert_eq!(slots(), before, "guest descriptors changed");
        verify(shifted, 6);
    };
    // This pair uses the declared D3D dimensions on both producers.
    check(&record(false), false);
    if !native {
        return;
    }
    // Both roots now point at an ordinary cube. Only the array reader
    // gets a private one-element array. Resolve it after Close, including
    // a retry whose bytes match but whose tracked write was invalidated.
    let l = record(true);
    descriptor::bump_desc_heap_range(heap.cpu_base + 24, 24);
    rejected(q, &l, "incompatible live view");
    srv(1, CUBE);
    check(&l, false);
    let l = record(true);
    srv(1, ARRAY);
    check(&l, false);
    let l = record(true);
    srv(1, SHIFTED);
    check(&l, true);

    let l = record(false);
    for wrong in [
        &[95, 10, 0x1688, 0, 0, 6, 0, 2][..], // two cubes
        &[95, 5, 0x1688, 0, 0, 6, 0, 6],      // six unrelated slices
    ] {
        srv(1, wrong);
        rejected(q, &l, "incompatible live view");
    }
    srv(1, ARRAY);
    // Identical Metal bytes without an exact tracked D3D write are insufficient.
    descriptor::bump_desc_heap_range(heap.cpu_base + 24, 24);
    rejected(q, &l, "incompatible live view");
    srv(1, SHIFTED);
    assert!(q
        .try_submit(&[&l.cb, &l.cb])
        .unwrap_err()
        .contains("repeated"));
    assert_eq!(read::<WORDS>(&out), [GUARD; WORDS]);
    // A rejected batch may already have populated the private table. A
    // retry with an ordinary cube must see the current volatile binding.
    srv(1, CUBE);
    check(&l, false);

    // No expansion. Resolve the last write on every attempt, including
    // when a second root parameter independently reads the same slot.
    let args = buffer(&[1, 6, 1]);
    check(&make(&pso, Some(0), Some(&args)), false);
    check(&make(&pso, Some(24), Some(&args)), false);
    let indirect = make(&pso, Some(24), Some(&args));
    srv(1, &[95, 10, 0x1688, 0, 0, 6, 0, 2]);
    rejected(q, &indirect, "incompatible live view");
    srv(1, SHIFTED);
    descriptor::bump_desc_heap_range(heap.cpu_base + 24, 24);
    rejected(q, &indirect, "incompatible live view");
    assert_eq!(read::<WORDS>(&out), [GUARD; WORDS]);
    srv(1, SHIFTED);
    check(&indirect, true);

    // A private SRV table still names the original UAV bytes. They
    // cannot also supply the arguments read by this dispatch.
    let mut alias = begin(&pso, Some(24));
    let work = IndirectLayout::new(12, &[(arg::DISPATCH, [0; 3])]).unwrap();
    alias
        .execute_indirect(&work, 1, out.gpu_va + 4, None, None)
        .unwrap();
    alias.close().unwrap();
    let mut original = [GUARD; WORDS];
    original[1..4].copy_from_slice(&[1, 6, 1]);
    write(&out, &original);
    rejected(q, &alias, "incompatible overlapping buffer");
    assert_eq!(read::<WORDS>(&out), original);
    drop(alias);

    // Only the GPU sees the new count and patch. The first command
    // writes three faces, the second is suppressed, and the following
    // direct dispatch inherits a reset (zero) face count.
    let commands = buffer(&[0; 10]);
    let upload = buffer(&[3, 1, 6, 1, GUARD, 6, 1, 6, 1, 1]);
    let layout =
        IndirectLayout::new(20, &[(arg::CONSTANT, [0, 0, 1]), (arg::DISPATCH, [0; 3])]).unwrap();
    let mut patched = begin(&pso, Some(24));
    patched.copy_buffer(&commands, 0, &upload, 0, 40).unwrap();
    patched.barrier();
    patched
        .execute_indirect(
            &layout,
            2,
            commands.gpu_va,
            None,
            Some(commands.gpu_va + 36),
        )
        .unwrap();
    patched.barrier();
    patched.dispatch(1, 6, 1).unwrap();
    patched.close().unwrap();
    assert!(q
        .try_submit(&[&patched.cb, &patched.cb])
        .unwrap_err()
        .contains("repeated"));
    assert_eq!(read::<10>(&commands), [0; 10]);
    srv(1, ARRAY);
    submit(q, &patched);
    assert_eq!(read::<10>(&commands), read::<10>(&upload));
    verify(false, 3);

    // Predicated Dispatch also uses the expander. Even a currently
    // false predicate cannot excuse a conflicting or untracked view.
    let predicate = buffer(&[0, 0]);
    for (op, faces) in [(0, 6), (1, 0)] {
        write(&predicate, &[0, 0]);
        let mut predicated = begin(&pso, Some(24));
        predicated.set_predication(Some((predicate.gpu_va, op)));
        predicated.dispatch(1, 6, 1).unwrap();
        predicated.close().unwrap();
        write(&predicate, &[0, 1]);
        srv(1, &[95, 5, 0x1688, 0, 0, 6, 0, 6]);
        rejected(q, &predicated, "incompatible live view");
        srv(1, SHIFTED);
        submit(q, &predicated);
        verify(true, faces);
    }
    srv(1, ARRAY);

    // Two consumers of the same *root slot* cannot have different types,
    // even though distinct root parameters may share a guest heap slot.
    let shared = overlapping(rs.desc().clone());
    let both = Arc::new(ComputePipeline::new(shared, SHADER, "one slot").unwrap());
    rejected(
        q,
        &make(&both, None, None),
        "requires the original cube-array slot",
    );
    rejected(
        q,
        &make(&both, None, Some(&args)),
        "requires the original cube-array slot",
    );
    srv(1, CUBE);
    rejected(
        q,
        &make(&both, None, None),
        "requires the original cube slot",
    );
    srv(1, ARRAY);
    assert_eq!(read::<WORDS>(&out), [GUARD; WORDS]);

    // Release every input while the accepted projection waits behind a fence.
    let last = make(&pso, Some(24), Some(&args));
    let gate = Fence::new(0).unwrap();
    q.wait(&gate, 1);
    let accepted = q.try_submit(&[&last.cb]);
    q.flush_timeline();
    drop((last, args, indirect, patched, l, texture, cpu, heap));
    gate.signal_cpu(1);
    accepted.unwrap();
    q.wait_idle();
    assert_eq!(q.take_submission_error(), None);
    verify(false, 6);
}

#[test]
#[ignore = "focused physical check with PORT_SHADER_COMPILER=native or msc"]
fn physical() {
    let q = Queue::new(ListType::Direct, "cube checks").unwrap();
    let native = env::var("PORT_SHADER_COMPILER").as_deref() != Ok("msc");
    run(&q, native);
    if native {
        converters::assert_no_converters();
        let p = ShaderPipeline::global().unwrap();
        let s = p.stats();
        eprintln!(
            "namespace {} conversions {} disk hits {}",
            p.converter_fingerprint(),
            s.compiles,
            s.disk_hits
        );
        if env::var("PORT_SHADER_BACKEND").as_deref() == Ok("cache-only") {
            assert_eq!(s.compiles, 0);
            assert!(s.disk_hits > 0);
        }
    }
}

#[path = "cube/array.rs"]
mod array;
#[path = "cube/draw.rs"]
mod draw;
#[path = "cube/indexed.rs"]
pub(super) mod indexed;
#[path = "cube/precision.rs"]
mod precision;
#[path = "cube/replay.rs"]
mod replay;
