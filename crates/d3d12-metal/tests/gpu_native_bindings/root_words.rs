//! A two-slot sampler heap, an interior table pointer, an unbounded range
//! and a wrapping direct UAV index. Every descriptor is supplied late.
use super::*;
use arrays::raw;
use dxil_metal::root_signature::flags;

#[path = "root_words/mixed.rs"]
pub(crate) mod mixed;

const SHADER: &[u8] =
    include_bytes!("../../../dxil-metal/src/native_dxil/fixtures/root_slots66.dxil");

fn layout(n: u32) -> Arc<RootSignature> {
    let mut desc = signature(
        vec![
            Param::DescriptorTable(vec![range(Class::Srv, 5, 4, n, 2)]),
            Param::Constants {
                shader_register: 3,
                register_space: 2,
                num_32bit_values: 8,
            },
        ],
        vec![],
    )
    .desc()
    .clone();
    desc.flags = flags::CBV_SRV_UAV_HEAP_DIRECTLY_INDEXED | flags::SAMPLER_HEAP_DIRECTLY_INDEXED;
    RootSignature::new_deferred(desc)
}

fn pipeline(n: u32) -> (Arc<RootSignature>, Arc<ComputePipeline>) {
    let rs = layout(n);
    let p = Arc::new(ComputePipeline::new(rs.clone(), SHADER, "root selectors").unwrap());
    assert_eq!(p.shader.producer, ShaderProducer::NativeDxil);
    (rs, p)
}

fn patch(word: u32) -> IndirectLayout {
    IndirectLayout::new(
        16,
        &[(arg::CONSTANT, [1, word, 1]), (arg::DISPATCH, [0; 3])],
    )
    .unwrap()
}

fn check(out: &Resource, base: u32, red: f32, tag: u32) {
    for (i, words) in read::<16>(out).chunks_exact(4).enumerate() {
        assert_eq!(words, [base + i as u32, red.to_bits(), 0, tag]);
    }
}

pub(super) fn run(q: &Queue) {
    let unbounded = pipeline(u32::MAX);
    let finite = pipeline(5);
    let heap = DescriptorHeap::new(heap_kind::CBV_SRV_UAV, 8, true, "root resources").unwrap();
    let samplers = DescriptorHeap::new(heap_kind::SAMPLER, 2, true, "root samplers").unwrap();
    let alloc = CommandAllocator::new(ListType::Direct).unwrap();
    let begin = |(rs, p): &(Arc<RootSignature>, Arc<ComputePipeline>)| {
        let mut l = CommandList::new(ListType::Direct).unwrap();
        l.begin(&alloc).unwrap();
        l.set_compute_pipeline(p.clone());
        l.set_descriptor_heaps(heap.gpu_base, samplers.gpu_base);
        l.compute_root.set_root_signature(rs.clone()).unwrap();
        l.compute_root.set_table(0, heap.gpu_base + 24).unwrap();
        l
    };
    let (_tex, srv) = colors(q);
    let input = [buffer(&[10, 11, 12, 13]), buffer(&[20, 21, 22, 23])];
    let out = [(); 2].map(|_| buffer(&[GUARD; 16]));
    let args = buffer(&[33, 1, 1, 1]);
    let first = [0, 4, u32::MAX, 11];
    let second = [2, (1 << 16) | 3, u32::MAX - 1, 22];
    let mut list = begin(&unbounded);
    list.compute_root.set_constants(1, 5, &first[1..]).unwrap();
    // A zero-filled image is insufficient. An explicit zero
    // is valid. The same root signature keeps that write.
    let e = list.dispatch(1, 1, 1).unwrap_err();
    assert!(e.contains("uninitialized") && e.contains("word 4"), "{e}");
    list.compute_root.set_constants(1, 4, &[0]).unwrap();
    list.compute_root
        .set_root_signature(unbounded.0.clone())
        .unwrap();
    // Patching the table index removes the proof. Patching just the final
    // output data word leaves every selector immutable.
    let e = list
        .execute_indirect(&patch(4), 1, args.gpu_va, None, None)
        .unwrap_err();
    assert!(e.contains("unbounded"), "{e}");
    let sampler = |u| {
        views::sampler_entry(&views::SamplerDesc {
            address: [u, 1, 1],
            max_lod: f32::MAX,
            ..Default::default()
        })
        .unwrap()
    };
    // Create the Metal states now. Both heap slots are still filled after Close.
    let (wrap, clamp) = (sampler(1), sampler(3));
    list.dispatch(1, 1, 1).unwrap();
    list.compute_root.set_constants(1, 4, &second).unwrap();
    list.execute_indirect(&patch(7), 1, args.gpu_va, None, None)
        .unwrap();
    list.compute_root.set_constants(1, 4, &[99; 4]).unwrap();
    list.close().unwrap();

    put(&heap, 1, raw(&out[1], true));
    put(&heap, 2, raw(&out[0], true));
    put(&heap, 3, srv);
    put(&heap, 4, srv);
    put(&heap, 5, raw(&input[0], false));
    put(&heap, 6, [0xff; 24]); // Unselected even though it lies between the two slots.
    put(&heap, 7, srv); // Wrong view for the second command's table SRV.
    put(&samplers, 0, wrap);
    put(&samplers, 1, clamp);
    rejected(q, &list, "slot 6"); // Diagnostics are relative to the interior table.
    put(&heap, 7, raw(&input[1], false));
    put(&samplers, 0, NULL);
    rejected(q, &list, "slot 0");
    assert_eq!(read::<16>(&out[0]), [GUARD; 16]);
    put(&samplers, 0, wrap);
    q.try_submit(&[&list.cb]).unwrap();
    q.wait_idle();
    check(&out[0], 10, 11., 11);
    check(&out[1], 20, 22., 33);

    // The table starts one slot into the resource heap. Both heap kinds
    // and the interior table must reject their first out-of-range selection.
    for (word, value) in [(4, 3), (5, (2 << 16) | 4), (6, 5)] {
        let mut list = begin(&unbounded);
        list.compute_root.set_constants(1, 4, &first).unwrap();
        list.compute_root.set_constants(1, word, &[value]).unwrap();
        list.dispatch(1, 1, 1).unwrap();
        list.close().unwrap();
        rejected(q, &list, "exceeds");
    }

    let mut list = begin(&unbounded);
    list.compute_root.set_constants(1, 4, &first).unwrap();
    list.compute_root
        .set_root_signature(finite.0.clone())
        .unwrap();
    list.compute_root
        .set_root_signature(unbounded.0.clone())
        .unwrap();
    list.compute_root.set_table(0, heap.gpu_base + 24).unwrap();
    assert!(list
        .dispatch(1, 1, 1)
        .unwrap_err()
        .contains("uninitialized"));
    list.close().unwrap();

    // A patch to the packed selector requires both full 65536-slot ranges.
    // Even a valid CPU-visible argument cannot discharge that requirement.
    write(&args, &[4, 1, 1, 1]);
    let mut list = begin(&unbounded);
    list.compute_root.set_constants(1, 4, &first).unwrap();
    list.execute_indirect(&patch(5), 1, args.gpu_va, None, None)
        .unwrap();
    list.close().unwrap();
    rejected(q, &list, "exceeds");

    // In a finite table the entire possible span can instead be checked.
    // The final argument selects the last slot, after recording.
    let mut list = begin(&finite);
    list.compute_root.set_constants(1, 4, &first).unwrap();
    list.compute_root.set_constants(1, 4, &[3]).unwrap();
    let e = list.dispatch(1, 1, 1).unwrap_err();
    assert!(e.contains("outside the descriptor span"), "{e}");
    list.compute_root.set_constants(1, 4, &[1]).unwrap();
    write(&args, &[0, 1, 1, 1]);
    list.execute_indirect(&patch(4), 1, args.gpu_va, None, None)
        .unwrap();
    // The next dispatch must see zero in the patched word. Its other
    // selectors retain their values without an explicit rebind.
    list.compute_root.set_constants(1, 6, &[second[2]]).unwrap();
    list.dispatch(1, 1, 1).unwrap();
    list.close().unwrap();
    rejected(q, &list, "slot 5");
    put(&heap, 6, raw(&input[1], false));
    write(&args, &[2, 1, 1, 1]);
    q.try_submit(&[&list.cb]).unwrap();
    q.wait_idle();
    check(&out[0], 20, 11., 11);
    check(&out[1], 10, 11., 11);
}
