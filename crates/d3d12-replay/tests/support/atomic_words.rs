//! Signed and unsigned typed UAV atomics at nonzero byte offsets.
//! The same views run in the original D3D list and through checked replay.
use super::*;

const LEN: usize = 384;
pub const FIRST: [u32; 2] = [64, 1];

pub fn shader() -> Vec<u8> {
    let mut bytes = include_bytes!("../fixtures/words.cs.dxil").to_vec();
    dxil_metal::dxbc::sign_container(&mut bytes).unwrap();
    bytes
}

pub fn root() -> RootSignatureDesc {
    RootSignatureDesc {
        version: RootSignatureVersion::V1_1,
        parameters: vec![RootParameter {
            kind: Param::DescriptorTable(vec![DescriptorRange {
                range_type: Class::Uav,
                base_shader_register: 0,
                register_space: 0,
                num_descriptors: 2,
                offset_in_descriptors_from_table_start: 0,
                flags: 0,
            }]),
            visibility: 0,
        }],
        static_samplers: vec![],
        flags: 0,
    }
}

pub fn expected(slot: usize, passes: i32) -> Vec<u8> {
    let mut bytes = vec![0x5b; LEN];
    for lane in 0..8i32 {
        let count = |n: i32| 17 + lane + n * (lane + 1);
        let v = match slot {
            0 => count(passes),
            _ if passes == 0 => lane + 3,
            _ => -count(passes - 1),
        };
        let off = (FIRST[slot] as usize + lane as usize) * 4;
        bytes[off..off + 4].copy_from_slice(&v.to_le_bytes());
    }
    bytes
}

pub fn record() -> Result<(), String> {
    let rs = RootSignature::new_deferred(root());
    let pso = Arc::new(ComputePipeline::new(rs.clone(), &shader(), "typed atomics fixture")?);
    let q = Queue::new(ListType::Compute, "typed atomics").unwrap();
    let alloc = CommandAllocator::new(ListType::Compute).unwrap();
    let mut list = CommandList::new_for_queue(ListType::Compute).unwrap();
    let heap = DescriptorHeap::new(0, 2, true, "typed outputs")?;
    let init = [upload(&expected(0, 0)), upload(&expected(1, 0))];
    let dst = FIRST.map(|_| buffer(LEN, hp::DEFAULT));
    let result = FIRST.map(|_| buffer(LEN, hp::READBACK));
    list.begin(&alloc).unwrap();
    list.set_compute_pipeline(pso);
    list.compute_root.set_root_signature(rs)?;
    for (i, format) in [42, 43].into_iter().enumerate() {
        let d = words(&[format, 1, FIRST[i], 0, 8]);
        write(&heap, i, views::uav_entry(Some(&dst[i]), Some(&d))?);
        list.copy_buffer(&dst[i], 0, &init[i], 0, LEN as u64).unwrap();
    }
    list.set_descriptor_heaps(heap.gpu_base, 0);
    list.compute_root.set_table(0, heap.gpu_base)?;
    list.barrier();
    for _ in 0..2 {
        list.dispatch(1, 1, 1)?;
        list.barrier();
    }
    for i in 0..2 {
        list.copy_buffer(&result[i], 0, &dst[i], 0, LEN as u64).unwrap();
    }
    list.close().unwrap();
    assert_eq!(q.try_execute_command_lists(&mut [&mut list])?.submitted_cbs, 1);
    q.wait_idle();
    for (i, b) in result.iter().enumerate() {
        assert_eq!(b.cpu_bytes(0, LEN).unwrap(), expected(i, 2));
    }
    Ok(())
}
