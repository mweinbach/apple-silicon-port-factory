use super::*;

const UINT: &[u8] =
    include_bytes!("../../../dxil-metal/src/native_dxil/fixtures/typed_atomic_uint.dxil");
const SINT: &[u8] =
    include_bytes!("../../../dxil-metal/src/native_dxil/fixtures/typed_atomic_sint.dxil");
const ALIAS: &[u8] = include_bytes!("../../../dxil-metal/src/native_dxil/fixtures/alias.dxil");

pub(super) fn run(q: &Queue) {
    typed(q, UINT, 42, 0);
    typed(q, SINT, 43, 1);
    alias(q);
}

fn uav(r: &Resource, d: &[u32]) -> Entry {
    views::uav_entry(Some(r), Some(&desc(d))).unwrap()
}

fn record(
    cs: &[u8],
    range: DescriptorRange,
    root_reg: u32,
    report: &Resource,
    groups: u32,
) -> (CommandAllocator, CommandList, DescriptorHeap) {
    let rs = signature(
        vec![
            Param::DescriptorTable(vec![range]),
            root(RootDescriptorKind::Uav, root_reg),
        ],
        vec![],
    );
    let p = Arc::new(ComputePipeline::new(rs.clone(), cs, "native interlocked").unwrap());
    assert_eq!(p.shader.producer, ShaderProducer::NativeDxil);
    let heap = DescriptorHeap::new(heap_kind::CBV_SRV_UAV, 2, true, "atomic table").unwrap();
    let alloc = CommandAllocator::new(ListType::Direct).unwrap();
    let mut list = CommandList::new(ListType::Direct).unwrap();
    list.begin(&alloc).unwrap();
    list.set_compute_pipeline(p);
    list.set_descriptor_heaps(heap.gpu_base, 0);
    list.compute_root.set_root_signature(rs).unwrap();
    list.compute_root.set_table(0, heap.gpu_base).unwrap();
    list.compute_root.set_descriptor(1, report.gpu_va).unwrap();
    list.dispatch(groups, 1, 1).unwrap();
    list.close().unwrap();
    (alloc, list, heap)
}

fn tickets(words: impl Iterator<Item = u32>, start: u32) {
    let mut got = words.map(|x| x.wrapping_sub(start)).collect::<Vec<_>>();
    got.sort_unstable();
    assert_eq!(got, (0..64).collect::<Vec<_>>());
}

fn typed(q: &Queue, cs: &[u8], format: u32, first: u32) {
    let report = buffer(&[GUARD; 261]);
    let (_alloc, list, heap) = record(cs, range(Class::Uav, 2, 1, 1, 0), 1, &report, 1);
    let mut init = [GUARD; 14];
    let at = first as usize;
    init[at + 1] = 0xffffffe0;
    init[at + 8] = u32::MAX;
    init[at + 11] = 0;
    let cells = buffer(&init);
    let good = uav(&cells, &[format, 1, first, 0, 12]);
    let wrong = uav(
        &cells,
        &[if format == 42 { 43 } else { 42 }, 1, first, 0, 12],
    );
    put(&heap, 0, wrong);
    rejected(q, &list, "typed interlocked");
    let denied = Resource::new_committed_default(
        &ResourceDesc {
            Flags: 0,
            ..cells.desc
        },
        &HeapProperties {
            Type: heap_type::UPLOAD,
            ..Default::default()
        },
        "missing UAV permission",
    )
    .unwrap();
    put(&heap, 0, uav(&denied, &[format, 1, first, 0, 12]));
    rejected(q, &list, "writable R32");
    put(&heap, 0, good);
    q.try_submit(&[&list.cb]).unwrap();
    q.wait_idle();
    let got = read::<261>(&report);
    tickets(got[..256].chunks_exact(4).map(|p| p[0]), 0xffffffe0);
    assert!(got[..256].chunks_exact(4).all(|p| p[3] == 32));
    assert_eq!(got[256..], [42, 111, 111, 12, GUARD]);
    let after = read::<14>(&cells);
    assert_eq!(after[0], GUARD);
    assert_eq!(after[at + 11..=at + 12], [64, GUARD]);
}

// A root address and a differently based table view overlap. Both use
// relaxed atomic device words. Returning unique tickets requires both views.
fn alias(q: &Queue) {
    let words = buffer(&[GUARD; 81]);
    let (_alloc, list, heap) = record(ALIAS, range(Class::Uav, 1, 0, 1, 0), 0, &words, 1);
    put(&heap, 0, uav(&words, &[0, 1, 2, 0, 1, 8]));
    q.try_submit(&[&list.cb]).unwrap();
    q.wait_idle();
    let got = read::<81>(&words);
    tickets(got[16..80].iter().copied(), 0xffffffe0);
    assert_eq!(got[4..6], [32, 32 ^ 0xf1234567]);
    assert_eq!(got[80], GUARD);
}
