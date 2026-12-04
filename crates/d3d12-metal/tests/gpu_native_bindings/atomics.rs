use super::*;
use d3d12_metal::{
    metal::{heap::Heap, resource::allocation_info},
    types::HeapDesc,
};
use objc2_metal::MTLTextureUsage as Usage;

const TEXTURE: &[u8] =
    include_bytes!("../../../dxil-metal/src/native_dxil/fixtures/texture_atomic.dxil");
const LAYERS: &[u8] =
    include_bytes!("../../../dxil-metal/src/native_dxil/fixtures/layers_atomic.dxil");
const UINT: &[u8] =
    include_bytes!("../../../dxil-metal/src/native_dxil/fixtures/typed_atomic_uint.dxil");
const SINT: &[u8] =
    include_bytes!("../../../dxil-metal/src/native_dxil/fixtures/typed_atomic_sint.dxil");
const ALIAS: &[u8] = include_bytes!("../../../dxil-metal/src/native_dxil/fixtures/alias.dxil");
const UAV: u32 = resource_flags::ALLOW_UNORDERED_ACCESS;

pub(super) fn run(q: &Queue) {
    typed(q, UINT, 42, 0);
    typed(q, SINT, 43, 1);
    alias(q);
    textures(q);
    layers(q);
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

fn textures(q: &Queue) {
    // Check both committed storage and a placed allocation with a one-mip
    // view. Only the original allocation descriptor proves ShaderAtomic.
    let d = ResourceDesc {
        Dimension: dim::TEXTURE2D,
        Width: 16,
        Height: 2,
        DepthOrArraySize: 1,
        MipLevels: 2,
        SampleCount: 1,
        Format: 42,
        Flags: UAV,
        ..Default::default()
    };
    let parent = Arc::new(
        Heap::new(
            &HeapDesc {
                SizeInBytes: allocation_info(&d).unwrap().0,
                Properties: HeapProperties {
                    Type: heap_type::DEFAULT,
                    ..Default::default()
                },
                ..Default::default()
            },
            "atomic placement",
        )
        .unwrap(),
    );
    let counters =
        Resource::new_placed(&parent, 0, &d, Usage::PixelFormatView, "atomic mip").unwrap();
    let extrema = texture(43, 1, 1, UAV);
    let report = buffer(&[GUARD; 257]);
    let (_alloc, list, heap) = record(TEXTURE, range(Class::Uav, 0, 0, 2, 0), 2, &report, 1);
    let unsigned = uav(&counters, &[42, 4, 1, 0]);
    let signed = uav(&extrema, &[43, 4, 0, 0]);
    put(&heap, 0, signed);
    put(&heap, 1, signed);
    rejected(q, &list, "R32 view");
    // A matching R32_UINT view of typeless storage does not establish the
    // allocation usage. Only typed R32 integer allocations request atomics.
    let ordinary = Resource::new_committed(
        &ResourceDesc { Format: 39, ..d },
        &parent.desc.Properties,
        Usage::PixelFormatView,
        "R32 view without atomic usage",
    )
    .unwrap();
    put(&heap, 0, uav(&ordinary, &[42, 4, 1, 0]));
    rejected(q, &list, "ShaderAtomic allocation");
    put(&heap, 0, unsigned);
    put(&heap, 1, uav(&counters, &[43, 4, 1, 0]));
    rejected(q, &list, "overlapping texture");
    put(&heap, 1, signed);
    q.try_submit(&[&list.cb]).unwrap();
    drop((counters, parent, extrema, heap));
    q.wait_idle();
    let got = read::<257>(&report);
    tickets(got[..256].chunks_exact(4).map(|v| v[0]), 0xffffffe0);
    assert!(got[..256].chunks_exact(4).all(|v| v[3] == 32));
    assert_eq!(got[256], GUARD);

    let (_alloc, list, heap) = record(TEXTURE, range(Class::Uav, 0, 0, 2, 0), 2, &report, 1);
    put(&heap, 0, NULL);
    put(&heap, 1, NULL);
    q.try_submit(&[&list.cb]).unwrap();
    q.wait_idle();
    // Only the ordinary load from a null resource has a defined result here.
    let got = read::<257>(&report);
    assert!(got[..256].chunks_exact(4).all(|v| v[3] == 0));
    assert_eq!(got[256], GUARD);
}

fn layers(q: &Queue) {
    let array = texture(42, 4, 1, UAV);
    let volume = Resource::new_committed_default(
        &ResourceDesc {
            Dimension: dim::TEXTURE3D,
            DepthOrArraySize: 3,
            ..array.desc
        },
        &HeapProperties {
            Type: heap_type::DEFAULT,
            ..Default::default()
        },
        "atomic volume",
    )
    .unwrap();
    let report = buffer(&[GUARD; 769]);
    let (_alloc, list, heap) = record(LAYERS, range(Class::Uav, 0, 0, 2, 0), 2, &report, 3);
    put(&heap, 0, uav(&array, &[42, 5, 0, 1, 3, 0]));
    let partial = Resource::new_committed_default(
        &volume.desc,
        &HeapProperties {
            Type: heap_type::DEFAULT,
            ..Default::default()
        },
        "partial W range",
    )
    .unwrap();
    put(&heap, 1, uav(&partial, &[42, 8, 0, 1, 2]));
    rejected(q, &list, "partial 3D UAV");
    put(&heap, 1, uav(&volume, &[42, 8, 0, 0, 3]));
    q.try_submit(&[&list.cb]).unwrap();
    q.wait_idle();
    let got = read::<769>(&report);
    for (z, group) in got.chunks_exact(256).enumerate() {
        tickets(group.chunks_exact(4).map(|v| v[1]), 0xffffffe0 + z as u32);
        let winner = group[2];
        assert!(winner < 64);
        assert_eq!(group[winner as usize * 4], u32::MAX);
        assert!(group
            .chunks_exact(4)
            .all(|v| v[2] == winner && v[3] == 32 + z as u32));
    }
    assert_eq!(got[768], GUARD);
}
