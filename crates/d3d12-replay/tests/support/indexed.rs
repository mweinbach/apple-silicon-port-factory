//! An open shader array backed by a finite table. The last legal slot is
//! read from GPU data. The unused middle entries still need provenance.
use super::*;
use d3d12_metal::metal::descriptor::resource_heap;

pub const COUNT: u32 = 65_536;
pub const FIRST: u32 = 7;
pub const NULL: [u32; 10] = [0, 1, 0x1688, 0, 0, 0, 0, 4, 0, 0];
pub const DXIL: &[u8] =
    include_bytes!("../../../dxil-metal/src/native_dxil/fixtures/indexed_raw.dxil");
pub const REPEATED: &[u8] = include_bytes!("../fixtures/repeated_selector.cs.dxil");

pub fn root(count: u32) -> RootSignatureDesc {
    let first = DescriptorRange {
        base_shader_register: 2,
        ..range(Class::Srv, 1, 0)
    };
    let indexed = DescriptorRange {
        base_shader_register: FIRST,
        register_space: 3,
        ..range(Class::Srv, count, 4)
    };
    RootSignatureDesc {
        version: RootSignatureVersion::V1_1,
        parameters: [vec![first, range(Class::Uav, 1, 1)], vec![indexed]]
            .into_iter()
            .map(|ranges| RootParameter {
                kind: Param::DescriptorTable(ranges),
                visibility: 0,
            })
            .collect(),
        static_samplers: vec![],
        flags: 0,
    }
}

fn raw(n: u32) -> [u8; 40] {
    words(&[39, 1, 0x1688, 0, 0, 0, n, 0, 1])
}

pub fn record(case: &str) -> Result<(), String> {
    let rs = RootSignature::new_deferred(root(COUNT));
    let pso = Arc::new(ComputePipeline::new(
        rs.clone(),
        if case == "repeated" { REPEATED } else { DXIL },
        "finite indexed table",
    )?);
    let q = Queue::new(ListType::Compute, "indexed capture").unwrap();
    let alloc = CommandAllocator::new(ListType::Compute).unwrap();
    let mut l = CommandList::new_for_queue(ListType::Compute).unwrap();
    let mut jobs = [0u32; 32];
    jobs[..4].copy_from_slice(&[0, COUNT - 1, 2, 0]);
    let jobs = upload(
        &jobs
            .into_iter()
            .flat_map(u32::to_le_bytes)
            .collect::<Vec<_>>(),
    );
    let x = upload(&[1; 8]);
    let y = upload(&[2; 8]);
    let initial = upload(&[0xba; 128]);
    let output = buffer(128, hp::DEFAULT);
    let read = buffer(128, hp::READBACK);
    let heap = resource_heap::new(FIRST + COUNT, true, "indexed descriptors")?;
    let slot = |n: u32| heap.cpu_base + 24 * (FIRST + n) as usize;
    let stage = resource_heap::new(1, false, "CPU null")?;
    unsafe {
        resource_heap::write_srv(heap.cpu_base, Some(&jobs), Some(&raw(32)))?;
        resource_heap::write_uav(
            heap.cpu_base + 24,
            Some(&output),
            None,
            Some(&words(&[39, 1, 0, 0, 32, 0, 0, 0, 1])),
        )?;
        resource_heap::write_srv(slot(0), Some(&x), Some(&raw(2)))?;
        resource_heap::write_srv(stage.cpu_base, None, Some(&words(&NULL)))?;
        let end = if matches!(case, "sparse" | "repeated" | "filled") {
            2
        } else {
            COUNT - 1
        };
        for i in 1..end {
            resource_heap::copy(slot(i), stage.cpu_base, 1);
        }
        resource_heap::write_srv(slot(COUNT - 1), Some(&y), Some(&raw(2)))?;
    }
    drop(stage);
    if case == "unknown" {
        // Identical zero bytes with the D3D description invalidated.
        descriptor::bump_desc_heap_range(slot(1), 24);
    }
    l.begin(&alloc)?;
    l.copy_buffer(&output, 0, &initial, 0, 128)?;
    l.barrier();
    l.set_compute_pipeline(pso);
    l.set_descriptor_heaps(heap.gpu_base, 0);
    l.compute_root.set_root_signature(rs)?;
    l.compute_root.set_table(0, heap.gpu_base)?;
    l.compute_root.set_table(1, heap.gpu_base + 3 * 24)?;
    l.dispatch(1, 1, 1)?;
    l.barrier();
    l.copy_buffer(&read, 0, &output, 0, 128)?;
    l.close()?;
    if case == "filled" {
        // The bytes in the new null still match the original empty storage.
        unsafe { resource_heap::write_srv(slot(2), None, Some(&raw(1)))? };
    }
    if case == "replaced" {
        // Both writes are explicit nulls, with different descriptions.
        unsafe { resource_heap::write_srv(slot(1), None, Some(&raw(1)))? };
    }
    assert_eq!(q.try_execute_command_lists(&mut [&mut l])?.submitted_cbs, 1);
    q.wait_idle();
    let mut expected = [0xba; 128];
    expected[..8].fill(1);
    expected[8..16].fill(2);
    assert_eq!(read.cpu_bytes(0, 128).unwrap(), expected);
    Ok(())
}
