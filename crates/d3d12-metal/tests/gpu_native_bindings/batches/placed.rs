//! Fixed GPU addresses must keep their original meaning across Close.
//! A nested live VA can shadow a larger owner in a predecessor lookup.
use super::*;
use d3d12_metal::{
    metal::{cmdlist::Barrier, heap::Heap, resource::DEFAULT_ALIGNMENT},
    types::HeapDesc,
};

pub(super) fn roots(
    q: &Queue,
    p: &Arc<ComputePipeline>,
    rs: &Arc<RootSignature>,
    src: &Resource,
    expected: [u32; 16],
) {
    let stride = DEFAULT_ALIGNMENT;
    let parent = Arc::new(
        Heap::new(
            &HeapDesc {
                SizeInBytes: 2 * stride,
                Properties: HeapProperties {
                    Type: heap_type::DEFAULT,
                    ..Default::default()
                },
                ..Default::default()
            },
            "placed roots",
        )
        .unwrap(),
    );
    let at = |offset, width| {
        Resource::new_placed_default(
            &parent,
            offset,
            &ResourceDesc {
                Width: width,
                ..src.desc
            },
            "placed root",
        )
        .unwrap()
    };
    let alloc = CommandAllocator::new(ListType::Direct).unwrap();
    let out = buffer(&[GUARD; 17]);
    let record = |input: &Resource, output: &Resource| {
        let mut list = CommandList::new(ListType::Direct).unwrap();
        list.begin(&alloc).unwrap();
        list.set_compute_pipeline(p.clone());
        list.compute_root.set_root_signature(rs.clone()).unwrap();
        list.compute_root.set_descriptor(0, input.gpu_va).unwrap();
        list.compute_root.set_descriptor(1, output.gpu_va).unwrap();
        list.dispatch(1, 1, 1).unwrap();
        list.close().unwrap();
        list
    };
    let old = at(stride, src.desc.Width);
    let stale = record(&old, &out);
    let old_va = old.gpu_va;
    drop(old);
    let input = at(stride, src.desc.Width);
    let reused = old_va == input.gpu_va;
    rejected(
        q,
        &stale,
        if reused {
            "no matching live owner"
        } else {
            "buffer"
        },
    );

    let valid = record(&input, &out);
    // GPU address layout is an implementation choice. If the two Metal
    // addresses are distinct, the two placed objects still cannot be used
    // together. Only compare addresses to choose the expected diagnostic.
    let mut overlapping_va = 0;
    let mut deferred = Vec::new();
    for (offset, width) in [(stride, 128), (0, stride + 128)] {
        let alias = at(offset, width);
        let ambiguous = alias.gpu_va < input.gpu_va + input.desc.Width
            && input.gpu_va < alias.gpu_va + alias.desc.Width;
        let both = record(&input, &alias);
        if ambiguous {
            overlapping_va += 1;
            rejected(q, &both, "ambiguous buffer address");
            rejected(q, &valid, "ambiguous buffer address");
            let during = record(&input, &out);
            // Final API release ends the competing claim even while
            // deferred GPU destruction keeps the allocation alive.
            alias.retire_native_access();
            deferred.push(alias);
            rejected(q, &during, "no matching live owner");
        } else {
            rejected(q, &both, "overlapping placed allocations");
        }
    }
    assert_eq!(read::<17>(&out), [GUARD; 17]);

    // The latched optimizer hint survives both retirements. Only one
    // live buffer now covers this address. Retry the exact closed dispatch.
    assert!(input.may_alias_placed());
    let mut init = CommandList::new(ListType::Direct).unwrap();
    init.begin(&alloc).unwrap();
    init.copy_buffer(&input, 0, src, 0, src.desc.Width).unwrap();
    init.barrier_list(&[Barrier::Transition(
        &input as *const _ as usize,
        0x400,
        0x40,
    )]);
    init.close().unwrap();
    q.try_submit(&[&init.cb, &valid.cb]).unwrap();
    q.wait_idle();
    let got = read::<17>(&out);
    assert_eq!(got[..16], expected);
    assert_eq!(got[16], GUARD);
    drop(deferred);
    eprintln!("placed fixed roots passed, address reused={reused}, overlapping GPU address cases={overlapping_va}/2");
}
