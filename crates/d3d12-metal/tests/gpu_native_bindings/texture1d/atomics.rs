//! Exercise atomic return values, discarded writes and guard subresources.
use super::*;
use d3d12_metal::{
    metal::{clear::ClearValue, heap::Heap, resource::allocation_info},
    types::{HeapDesc, Rect},
};

pub(super) fn run(q: &Queue) {
    let uav = resource_flags::ALLOW_UNORDERED_ACCESS;
    let line = image(43, 4, 1, 1, uav);
    let d = ResourceDesc {
        Width: 4,
        DepthOrArraySize: 5,
        MipLevels: 2,
        Format: 42,
        ..line.desc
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
            "placed 1D array",
        )
        .unwrap(),
    );
    let array = Resource::new_placed_default(&parent, 0, &d, "1D atomic array").unwrap();
    let array_view = desc(&[42, 3, 1, 1, 3]);
    transfer(q, &array, &pixels(&array, |_, _, _| GUARD), true);

    // A floating NaN payload takes the byte-preserving blit path. Its
    // Metal row pitch must follow the physical 2D array representation.
    let raw = image(41, 4, 3, 2, uav);
    transfer(q, &raw, &pixels(&raw, |_, _, _| GUARD), true);
    let nan = 0x7fc01234;
    commands(q, |list| {
        list.clear_uav(&line, None, ClearValue::Uint([17; 4]), &[])
            .unwrap();
        list.clear_uav(&array, Some(&array_view), ClearValue::Uint([99; 4]), &[])
            .unwrap();
        list.clear_uav(
            &raw,
            Some(&desc(&[41, 3, 1, 1, u32::MAX])),
            ClearValue::Uint([nan; 4]),
            &[
                Rect {
                    left: 1,
                    top: 0,
                    right: 2,
                    bottom: 1,
                },
                // An empty rectangle must leave the first texel alone.
                Rect {
                    left: 0,
                    top: 0,
                    right: 1,
                    bottom: 0,
                },
            ],
        )
        .unwrap();
    });
    transfer(
        q,
        &raw,
        &pixels(&raw, |l, m, x| {
            if m == 1 && l > 0 && x == 1 {
                nan
            } else {
                GUARD
            }
        }),
        false,
    );

    let rs = signature(
        vec![
            Param::DescriptorTable(vec![range(Class::Uav, 0, 0, 2, 0)]),
            root(RootDescriptorKind::Uav, 2),
        ],
        vec![],
    );
    let shader =
        include_bytes!("../../../../dxil-metal/src/native_dxil/fixtures/lines_atomic.dxil");
    let p = Arc::new(ComputePipeline::new(rs.clone(), shader, "native 1D atomics").unwrap());
    assert_eq!(p.shader.producer, ShaderProducer::NativeDxil);
    let heap = DescriptorHeap::new(heap_kind::CBV_SRV_UAV, 2, true, "atomic lines").unwrap();
    let alloc = CommandAllocator::new(ListType::Direct).unwrap();
    let mut list = CommandList::new(ListType::Direct).unwrap();
    let out = buffer(&[GUARD; 17]);
    list.begin(&alloc).unwrap();
    list.set_compute_pipeline(p);
    list.set_descriptor_heaps(heap.gpu_base, 0);
    list.compute_root.set_root_signature(rs).unwrap();
    list.compute_root.set_table(0, heap.gpu_base).unwrap();
    list.compute_root.set_descriptor(1, out.gpu_va).unwrap();
    list.dispatch(1, 1, 1).unwrap();
    list.close().unwrap();

    let wrong = image(42, 4, 1, 1, uav);
    put(&heap, 0, views::uav_entry(Some(&wrong), None).unwrap());
    put(
        &heap,
        1,
        views::uav_entry(Some(&array), Some(&array_view)).unwrap(),
    );
    rejected(q, &list, "R32 view");
    put(&heap, 0, views::uav_entry(Some(&line), None).unwrap());
    q.try_submit(&[&list.cb]).unwrap();
    q.wait_idle();
    let actual = read::<17>(&out);
    for i in 0..8 {
        assert_eq!(actual[2 * i], if i < 4 { 17 } else { 0 });
        assert_eq!(actual[2 * i + 1], if i < 3 { 99 } else { 0 });
    }
    assert_eq!(actual[16], GUARD);
    transfer(
        q,
        &line,
        &pixels(&line, |_, _, x| (-10i32 - x as i32) as u32),
        false,
    );
    transfer(
        q,
        &array,
        &pixels(&array, |l, m, x| {
            if m != 1 || !(1..=3).contains(&l) {
                GUARD
            } else if x == 1 {
                19 + l
            } else {
                99
            }
        }),
        false,
    );
}
