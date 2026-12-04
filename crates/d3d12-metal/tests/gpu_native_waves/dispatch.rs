use super::*;
use d3d12_metal::{
    metal::{
        cmdlist::{Barrier, CommandAllocator, CommandList},
        queue::{ListType, Queue},
        resource::Resource,
    },
    types::{dim, heap_type, resource_flags, HeapProperties, ResourceDesc},
};
use dxil_metal::{
    RootDescriptor, RootDescriptorKind, RootParameter, RootParameterKind, RootSignatureVersion,
};

const DXIL: &[u8] = include_bytes!("../../../dxil-metal/src/native_dxil/fixtures/single_sync.dxil");
const BYTES: u64 = 64 * 4;

fn buffer(ty: u32, flags: u32) -> Arc<Resource> {
    let desc = ResourceDesc {
        Dimension: dim::BUFFER,
        Width: BYTES,
        Height: 1,
        DepthOrArraySize: 1,
        MipLevels: 1,
        SampleCount: 1,
        Layout: 1,
        Flags: flags,
        ..Default::default()
    };
    let heap = HeapProperties {
        Type: ty,
        ..Default::default()
    };
    let b = Arc::new(Resource::new_committed_default(&desc, &heap, "wave exchange").unwrap());
    b.register_ptr();
    b
}

pub(super) fn synchronized_groups() {
    let parameters = [RootDescriptorKind::Srv, RootDescriptorKind::Uav]
        .map(|kind| RootParameter {
            visibility: 0,
            kind: RootParameterKind::Descriptor(
                kind,
                RootDescriptor {
                    shader_register: 0,
                    register_space: 0,
                    flags: 0,
                },
            ),
        })
        .to_vec();
    let rs = RootSignature::new_deferred(RootSignatureDesc {
        version: RootSignatureVersion::V1_1,
        parameters,
        static_samplers: vec![],
        flags: 0,
    });
    let pso = Arc::new(pipeline(rs.clone(), DXIL, true, false));
    let src = buffer(heap_type::UPLOAD, 0);
    let dst = buffer(heap_type::DEFAULT, resource_flags::ALLOW_UNORDERED_ACCESS);
    let readback = buffer(heap_type::READBACK, 0);
    // Group zero votes to exchange through shared memory. The other group
    // disagrees on parity, skips the barrier and writes its inputs in place.
    let mut expected: [u32; 64] =
        std::array::from_fn(|i| if i < 32 { 8 * i as u32 + 2 } else { i as u32 });
    // The upload allocation holds the full array and is still CPU-owned.
    unsafe {
        src.cpu_ptr()
            .unwrap()
            .cast::<[u32; 64]>()
            .write_unaligned(expected)
    };
    expected[..32].reverse();

    let queue = Queue::new(ListType::Direct, "native wave dispatch").unwrap();
    let alloc = CommandAllocator::new(ListType::Direct).unwrap();
    let mut list = CommandList::new(ListType::Direct).unwrap();
    list.begin(&alloc).unwrap();
    list.compute_root.set_root_signature(rs).unwrap();
    list.compute_root.set_descriptor(0, src.gpu_va).unwrap();
    list.compute_root.set_descriptor(1, dst.gpu_va).unwrap();
    list.set_compute_pipeline(pso);
    list.dispatch(2, 1, 1).unwrap();
    const UAV: u32 = 8;
    const COPY_SRC: u32 = 0x800;
    list.barrier_list(&[Barrier::Transition(
        Arc::as_ptr(&dst) as usize,
        UAV,
        COPY_SRC,
    )]);
    list.copy_buffer(&readback, 0, &dst, 0, BYTES).unwrap();
    list.close().unwrap();
    queue.submit(&[&list.cb]);
    queue.wait_idle();
    // The copy covers the entire array and has completed.
    let got = unsafe {
        readback
            .cpu_ptr()
            .unwrap()
            .cast::<[u32; 64]>()
            .read_unaligned()
    };
    assert_eq!(got, expected);
}
