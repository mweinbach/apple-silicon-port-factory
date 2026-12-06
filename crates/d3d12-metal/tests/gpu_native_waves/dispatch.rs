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

fn buffer(ty: u32, flags: u32, bytes: u64) -> Arc<Resource> {
    let desc = ResourceDesc {
        Dimension: dim::BUFFER,
        Width: bytes,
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
    // Group zero votes to exchange through shared memory. The other group
    // disagrees on parity, skips the barrier and writes its inputs in place.
    let input: [u32; 64] =
        std::array::from_fn(|i| if i < 32 { 8 * i as u32 + 2 } else { i as u32 });
    let mut expected = input;
    expected[..32].reverse();
    dispatch(DXIL, 2, input, expected);
}

pub(super) fn crossing_wave_arms() {
    const ITERATION: &[u8] =
        include_bytes!("../../../dxil-metal/src/native_dxil/fixtures/collective_iteration.dxil");
    // Each load is 16 bytes apart. Exercise skipped invocations, zero
    // iterations, wraparound and the case-0 fallthrough on different lanes.
    let mut input = [0xbad0_c0de; 128];
    let mut expected = [0u32; 64];
    for (lane, row) in input.chunks_exact_mut(4).enumerate() {
        row[0] = match lane {
            0 | 19 => 0,
            31 => u32::MAX,
            _ => 8 + lane as u32,
        };
        if row[0] == 0 {
            expected[2 * lane..2 * lane + 2].fill(SENTINEL);
        }
    }
    // Independent lane masks for each source iteration and each reduction.
    for k in 0..7u32 {
        let mut active = [None; 32];
        let (mut sum, mut highest) = (0u32, 0u32);
        for (lane, row) in input.chunks_exact(4).enumerate() {
            let x = row[0];
            if k >= (x & 7) {
                continue;
            }
            let term = match x.wrapping_add(k) & 3 {
                0 => x.wrapping_add(5) ^ (k + 7),
                1 => x ^ (k + 7),
                2 => x.wrapping_mul(2),
                _ => 37,
            };
            active[lane] = Some(term);
            sum = sum.wrapping_add(term);
            if term & 1 != 0 {
                highest = highest.max(x);
            }
        }
        for (words, term) in expected.chunks_exact_mut(2).zip(active) {
            if let Some(term) = term {
                words[0] = words[0].wrapping_add(sum);
                if term & 1 != 0 {
                    words[1] = words[1].wrapping_add(highest);
                }
            }
        }
    }
    dispatch(ITERATION, 1, input, expected);
}

const SENTINEL: u32 = 0x7acb_19f3;

fn dispatch<const N: usize>(dxil: &[u8], groups: u32, input: [u32; N], expected: [u32; 64]) {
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
    let pso = Arc::new(pipeline(rs.clone(), dxil, true, false));
    let src = buffer(heap_type::UPLOAD, 0, (N * 4) as u64);
    let dst = buffer(
        heap_type::DEFAULT,
        resource_flags::ALLOW_UNORDERED_ACCESS,
        BYTES,
    );
    let readback = buffer(heap_type::READBACK, 0, BYTES);
    let initial = buffer(heap_type::UPLOAD, 0, BYTES);
    // Both upload allocations hold the full arrays and are still CPU-owned.
    unsafe {
        src.cpu_ptr()
            .unwrap()
            .cast::<[u32; N]>()
            .write_unaligned(input);
        initial
            .cpu_ptr()
            .unwrap()
            .cast::<[u32; 64]>()
            .write_unaligned([SENTINEL; 64]);
    }

    let queue = Queue::new(ListType::Direct, "native wave dispatch").unwrap();
    let alloc = CommandAllocator::new(ListType::Direct).unwrap();
    let mut list = CommandList::new(ListType::Direct).unwrap();
    list.begin(&alloc).unwrap();
    const COPY_DST: u32 = 0x400;
    const UAV: u32 = 8;
    list.copy_buffer(&dst, 0, &initial, 0, BYTES).unwrap();
    list.barrier_list(&[Barrier::Transition(
        Arc::as_ptr(&dst) as usize,
        COPY_DST,
        UAV,
    )]);
    list.compute_root.set_root_signature(rs).unwrap();
    list.compute_root.set_descriptor(0, src.gpu_va).unwrap();
    list.compute_root.set_descriptor(1, dst.gpu_va).unwrap();
    list.set_compute_pipeline(pso);
    list.dispatch(groups, 1, 1).unwrap();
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
