//! One shared input buffer supplies both CBVs and a typed RGB32 SRV.
//! Build the pipeline before creating that nonvolatile SRV to exercise lazy
//! respecialization on devices using the software RGB32 path.
use super::*;

pub fn shader() -> Vec<u8> {
    let mut bytes = include_bytes!("../fixtures/arrays.cs.dxil").to_vec();
    dxil_metal::dxbc::sign_container(&mut bytes).unwrap();
    bytes
}

pub fn root() -> RootSignatureDesc {
    let range = |range_type,
                 base_shader_register,
                 register_space,
                 num_descriptors,
                 offset_in_descriptors_from_table_start| DescriptorRange {
        range_type,
        base_shader_register,
        register_space,
        num_descriptors,
        offset_in_descriptors_from_table_start,
        flags: 0,
    };
    let append = u32::MAX;
    let root = RootDescriptor { shader_register: 0, register_space: 0, flags: 0 };
    let params = vec![
        Param::Descriptor(RootDescriptorKind::Cbv, root),
        Param::DescriptorTable(vec![
            range(Class::Srv, 4, 2, 2, 1),
            range(Class::Cbv, 2, 1, 1, append),
            range(Class::Srv, 8, 2, 1, append),
        ]),
        Param::Descriptor(RootDescriptorKind::Uav, root),
    ];
    RootSignatureDesc {
        version: RootSignatureVersion::V1_1,
        parameters: params.into_iter().map(|kind| RootParameter { kind, visibility: 0 }).collect(),
        static_samplers: vec![],
        flags: 0,
    }
}

pub fn expected(rebound: bool) -> Vec<u8> {
    let mut bytes = vec![0x5b; 128];
    for i in 0..4u32 {
        let slice = if rebound { 1 } else { 1 + i % 2 };
        let value = 100 * slice + i + 7 * (2 * i + 5) + 23;
        let off = GUARD + 4 * i as usize;
        bytes[off..off + 4].copy_from_slice(&value.to_le_bytes());
    }
    bytes
}

pub fn record(rebind: bool) -> Result<(), String> {
    let mut signature = root();
    if rebind {
        let Param::DescriptorTable(ranges) = &mut signature.parameters[1].kind else { unreachable!() };
        ranges[0].flags = 1; // DESCRIPTORS_VOLATILE
    }
    let rs = RootSignature::new_deferred(signature);
    let pso = Arc::new(ComputePipeline::new(rs.clone(), &shader(), "array fixture")?);
    let q = Queue::new(ListType::Compute, "array capture").unwrap();
    let a = CommandAllocator::new(ListType::Compute).unwrap();
    let mut l = CommandList::new_for_queue(ListType::Compute).unwrap();
    l.begin(&a).unwrap();
    l.set_compute_pipeline(pso);
    l.compute_root.set_root_signature(rs)?;
    let heap = DescriptorHeap::new(0, 8, true, "array inputs").unwrap();
    l.set_descriptor_heaps(heap.gpu_base, 0);
    let texture = resource(
        ResourceDesc {
            Dimension: dim::TEXTURE2D,
            Width: 4,
            Height: 1,
            DepthOrArraySize: 3,
            MipLevels: 1,
            Format: 42,
            SampleCount: 1,
            ..Default::default()
        },
        hp::DEFAULT,
    );
    let (levels, n) = copyable_footprints(&texture.desc, 0, 3, 0).unwrap();
    let mut pixels = vec![0; n as usize];
    for (slice, level) in levels.iter().enumerate() {
        for x in 0..4 {
            let off = level.footprint.offset as usize + 4 * x;
            pixels[off..off + 4].copy_from_slice(&((100 * slice + x) as u32).to_le_bytes());
        }
    }
    let texels = upload(&pixels);
    for (slice, level) in levels.iter().enumerate() {
        l.copy_texture_region(
            CopyLoc::Subresource(&texture, slice as u32),
            [0; 3],
            CopyLoc::Footprint(&texels, level.footprint),
            None,
        )
        .unwrap();
    }
    for slice in [1, 2] {
        let d = words(&[42, 5, 0x1688, 0, 0, 1, slice, 1]);
        write(&heap, 2 + slice as usize, views::srv_entry(Some(&texture), Some(&d))?);
    }
    let mut input = vec![0; 768];
    for i in 0..4 {
        let off = 12 * i + 4;
        input[off..off + 4].copy_from_slice(&((2 * i + 5) as u32).to_le_bytes());
    }
    input[256] = 7;
    input[512] = 23;
    let src = upload(&input);
    write(&heap, 5, views::cbv_entry(src.gpu_va + 512, 256));
    write(&heap, 6, views::srv_entry(Some(&src), Some(&words(&[7, 1, 0x1688, 0, 0, 0, 4])))?);
    let dst = buffer(128, hp::DEFAULT);
    let initial = upload(&[0x5b; 128]);
    let result = buffer(128, hp::READBACK);
    l.compute_root.set_descriptor(0, src.gpu_va + 256)?;
    l.compute_root.set_table(1, heap.gpu_base + 48)?;
    l.compute_root.set_descriptor(2, dst.gpu_va + GUARD as u64)?;
    for _ in 0..2 {
        l.copy_buffer(&dst, 0, &initial, 0, 128).unwrap();
        l.barrier();
        l.dispatch(1, 1, 1)?;
        l.barrier();
    }
    l.copy_buffer(&result, 0, &dst, 0, 128).unwrap();
    l.close().unwrap();
    if rebind {
        // Change only the last array element. The GPU must see the new slice,
        // and evidence for the earlier binding must prevent publication.
        let d = words(&[42, 5, 0x1688, 0, 0, 1, 1, 1]);
        write(&heap, 4, views::srv_entry(Some(&texture), Some(&d))?);
    }
    assert_eq!(q.try_execute_command_lists(&mut [&mut l])?.submitted_cbs, 1);
    q.wait_idle();
    if result.cpu_bytes(0, 128).unwrap() != expected(rebind) {
        return Err(format!("array runtime disagrees with CPU: {:?}", result.cpu_bytes(32, 16)));
    }
    Ok(())
}
