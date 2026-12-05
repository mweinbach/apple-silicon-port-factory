//! A large open texture array, a fixed user inside it and a second declaration
//! aliasing one physical entry through another root table. The shader actually
//! reads the last descriptor, even when the recorder was told to retain none.
use super::*;
use d3d12_metal::metal::descriptor::{resource_heap, sampler_heap};

pub const COUNT: u32 = 1 << 18;
pub const FIRST: u32 = 7;
pub const BASE: u32 = 11;
pub const NULL: [u32; 10] = [87, 4, 0x1688, 0, 0, 1, 0, 0, 0, 0];

pub fn shader() -> Vec<u8> {
    let mut dxil = include_bytes!("../fixtures/subset.cs.dxil").to_vec();
    dxil_metal::dxbc::sign_container(&mut dxil).unwrap();
    dxil
}

pub fn root(count: u32) -> RootSignatureDesc {
    let ordinary = DescriptorRange {
        base_shader_register: 1,
        ..range(Class::Srv, 1, BASE + 2)
    };
    let array = DescriptorRange {
        base_shader_register: FIRST,
        register_space: 3,
        ..range(Class::Srv, count, 4)
    };
    RootSignatureDesc {
        version: RootSignatureVersion::V1_1,
        parameters: [
            vec![range(Class::Srv, 1, 0), range(Class::Uav, 1, 1), ordinary],
            vec![array],
            vec![range(Class::Sampler, 1, 0)],
        ]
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

pub fn expected() -> Vec<u8> {
    let mut result = vec![0xba; 64];
    for (dst, x) in result.chunks_exact_mut(12).zip([17f32, 29., 17., 29.]) {
        for (word, f) in dst.chunks_exact_mut(4).zip([x, 3., 5.]) {
            word.copy_from_slice(&f.to_le_bytes());
        }
    }
    result
}

pub fn record(case: &str) -> Result<(), String> {
    let mixed = matches!(case, "mixed" | "missing-second");
    let mut desc = root(COUNT);
    let program = if mixed {
        // Eight raw SRVs in the ordinary table, before the texture array.
        let Param::DescriptorTable(ranges) = &mut desc.parameters[0].kind else {
            unreachable!()
        };
        ranges.push(DescriptorRange {
            base_shader_register: 9,
            register_space: 4,
            ..range(Class::Srv, 8, 2)
        });
        let mut dxil = include_bytes!("../fixtures/subset_mixed.cs.dxil").to_vec();
        dxil_metal::dxbc::sign_container(&mut dxil).unwrap();
        dxil
    } else {
        shader()
    };
    let rs = RootSignature::new_deferred(desc);
    let pso = Arc::new(ComputePipeline::new(
        rs.clone(),
        &program,
        "texture subset",
    )?);
    let q = Queue::new(ListType::Compute, "texture capture").unwrap();
    let alloc = CommandAllocator::new(ListType::Compute).unwrap();
    let mut l = CommandList::new_for_queue(ListType::Compute).unwrap();
    l.begin(&alloc)?;
    let heap = resource_heap::new(BASE + COUNT, true, "open texture table")?;
    let stage = resource_heap::new(1, false, "CPU SRV")?;
    let slot = |n: u32| heap.cpu_base + 24 * (BASE + n) as usize;
    let mut textures = Vec::new();
    for (n, value) in [(1, 3f32), (2, 5.), (4, 17.), (COUNT - 1, 29.)] {
        let t = resource(
            ResourceDesc {
                Dimension: dim::TEXTURE2D,
                Width: 2,
                Height: 1,
                DepthOrArraySize: 1,
                MipLevels: 2,
                Format: 2,
                SampleCount: 1,
                ..Default::default()
            },
            hp::DEFAULT,
        );
        let src = copy_texture(&mut l, &t, |data, off| {
            data[..32].fill(0);
            data[off..off + 16].fill(0);
            data[off..off + 4].copy_from_slice(&value.to_le_bytes());
        });
        unsafe {
            resource_heap::write_srv(
                stage.cpu_base,
                Some(&t),
                Some(&words(&[2, 4, 0x1688, 0, 1, 1])),
            )?;
            resource_heap::copy(slot(n), stage.cpu_base, 1);
        }
        textures.push((t, src));
    }
    let mut indices = vec![4, COUNT - 1, 4, COUNT - 1];
    let mut result = expected();
    if mixed {
        indices.extend([4, 7, 4, 7]);
        let first = 3f32.to_bits() ^ 4;
        let last = 29f32.to_bits() ^ (COUNT - 1);
        for (word, x) in result[48..]
            .chunks_exact_mut(4)
            .zip([first, last, first, last])
        {
            word.copy_from_slice(&x.to_le_bytes());
        }
    }
    let count = indices.len() as u32;
    let bytes = u64::from(count) * 4;
    let jobs = buffer(bytes as usize, hp::DEFAULT);
    let inputs = upload(
        &indices
            .into_iter()
            .flat_map(u32::to_le_bytes)
            .collect::<Vec<_>>(),
    );
    let output = buffer(64, hp::DEFAULT);
    let init = upload(&[0xba; 64]);
    let read = buffer(64, hp::READBACK);
    let samplers = sampler_heap::new(1, true, "texture sampler")?;
    unsafe {
        resource_heap::write_srv(
            heap.cpu_base,
            Some(&jobs),
            Some(&words(&[39, 1, 0x1688, 0, 0, 0, count, 0, 1])),
        )?;
        if mixed {
            // The second texture selector alone reads slot 12. Keep the
            // ordinary alias of this allocation even when slot 12 is omitted.
            resource_heap::copy(slot(12), slot(1), 1);
            for k in [4, 7] {
                resource_heap::copy(heap.cpu_base + 24 * (2 + k), heap.cpu_base, 1);
            }
        }
        resource_heap::write_uav(
            heap.cpu_base + 24,
            Some(&output),
            None,
            Some(&words(&[39, 1, 0, 0, 16, 0, 0, 0, 1])),
        )?;
        resource_heap::write_srv(stage.cpu_base, None, Some(&words(&NULL)))?;
        resource_heap::copy(slot(5), stage.cpu_base, 1);
        sampler_heap::write(
            samplers.cpu_base,
            &SamplerDesc {
                filter: 0x55,
                address: [1; 3],
                max_anisotropy: 2,
                comparison: 1,
                mip_lod_bias: -0.375,
                max_lod: f32::MAX,
                ..Default::default()
            },
        )?;
    }
    drop(stage);
    if case == "unknown" {
        descriptor::bump_desc_heap_range(slot(5), 24);
    }
    l.copy_buffer(&jobs, 0, &inputs, 0, bytes)?;
    l.copy_buffer(&output, 0, &init, 0, 64)?;
    l.barrier();
    l.set_compute_pipeline(pso);
    l.set_descriptor_heaps(heap.gpu_base, samplers.gpu_base);
    l.compute_root.set_root_signature(rs)?;
    l.compute_root.set_table(0, heap.gpu_base)?;
    l.compute_root
        .set_table(1, heap.gpu_base + u64::from(BASE - 4) * 24)?;
    l.compute_root.set_table(2, samplers.gpu_base)?;
    l.dispatch(1, 1, 1)?;
    l.barrier();
    l.copy_buffer(&read, 0, &output, 0, 64)?;
    // A capture at command completion would see these different bytes.
    l.barrier();
    l.copy_buffer(&output, 0, &init, 0, 64)?;
    l.close()?;
    if case == "filled" {
        // Same zero bytes, different provenance before submission.
        unsafe { resource_heap::write_srv(slot(6), None, Some(&words(&NULL)))? };
    }
    if case == "changed" {
        let mut other = NULL;
        other[0] = 28;
        unsafe { resource_heap::write_srv(slot(5), None, Some(&words(&other)))? };
    }
    if case == "bytes" {
        // Change an unused retained slot without updating the CPU mirror.
        // Only the actual GPU evidence can detect this change.
        unsafe { std::ptr::copy_nonoverlapping(slot(4) as *const u8, slot(5) as *mut u8, 24) };
    }
    assert_eq!(q.try_execute_command_lists(&mut [&mut l])?.submitted_cbs, 1);
    q.wait_idle();
    assert_eq!(read.cpu_bytes(0, 64).unwrap(), result);
    Ok(())
}
