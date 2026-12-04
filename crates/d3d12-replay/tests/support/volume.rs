//! The selected mip of the compressed source is smaller than one block.
//! The destination has unmodified mips on either side of a read/write volume.
use super::*;

pub const BLOCK: [u8; 8] = [0x00, 0xf8, 0xe0, 0x07, 0x04, 0x01, 0, 0];

pub fn value(i: usize, passes: u32) -> [u8; 4] {
    let red = (i % 2 == (i / 2) % 2) as u32;
    // +X or -X of the first cube, +Z or -Z of the second cube.
    let sky = 1 + (i / 4) as u32;
    let probe = 11 + ((i / 2) % 2) as u32;
    (0x39393939u32 + passes * (1 + i as u32 + 100 * red + sky * 10 + probe * 1000)).to_le_bytes()
}

pub fn record() -> Result<(), String> {
    let mut dxil = include_bytes!("../fixtures/volume.cs.dxil").to_vec();
    dxil_metal::dxbc::sign_container(&mut dxil).unwrap();
    let rs = RootSignature::new_deferred(RootSignatureDesc {
        version: RootSignatureVersion::V1_1,
        flags: 0,
        static_samplers: vec![StaticSampler {
            address_u: 3,
            address_v: 3,
            address_w: 3,
            max_anisotropy: 1,
            comparison_func: 1,
            ..Default::default()
        }],
        parameters: vec![RootParameter {
            visibility: 0,
            kind: Param::DescriptorTable(vec![range(Class::Srv, 3, 0), range(Class::Uav, 1, 3)]),
        }],
    });
    let pso = Arc::new(ComputePipeline::new(rs.clone(), &dxil, "volume fixture")?);
    let q = Queue::new(ListType::Direct, "volume capture").unwrap();
    let a = CommandAllocator::new(ListType::Direct).unwrap();
    let mut l = CommandList::new_for_queue(ListType::Direct).unwrap();
    l.begin(&a).unwrap();
    l.set_compute_pipeline(pso);
    l.compute_root.set_root_signature(rs)?;
    let heap = DescriptorHeap::new(0, 4, true, "volume views").unwrap();
    l.set_descriptor_heaps(heap.gpu_base, 0);
    l.compute_root.set_table(0, heap.gpu_base)?;
    let tiles = resource(
        ResourceDesc {
            Dimension: dim::TEXTURE2D,
            Width: 4,
            Height: 4,
            DepthOrArraySize: 1,
            MipLevels: 2,
            Format: 71,
            SampleCount: 1,
            ..Default::default()
        },
        hp::DEFAULT,
    );
    let volume = resource(
        ResourceDesc {
            Dimension: dim::TEXTURE3D,
            Width: 5,
            Height: 5,
            DepthOrArraySize: 5,
            MipLevels: 3,
            Format: 42,
            SampleCount: 1,
            Flags: resource_flags::ALLOW_UNORDERED_ACCESS,
            ..Default::default()
        },
        hp::DEFAULT,
    );
    let _src = copy_texture(&mut l, &tiles, |data, off| data[off..off + 8].copy_from_slice(&BLOCK));
    let _dst = copy_texture(&mut l, &volume, |_, _| {});
    write(&heap, 0, views::srv_entry(Some(&tiles), Some(&words(&[71, 4, 0x1681, 0, 1, 1])))?);
    let sky = resource(
        ResourceDesc {
            Dimension: dim::TEXTURE2D,
            Width: 1,
            Height: 1,
            DepthOrArraySize: 12,
            MipLevels: 1,
            Format: 41,
            SampleCount: 1,
            ..Default::default()
        },
        hp::DEFAULT,
    );
    let _faces = copy_texture(&mut l, &sky, |data, stride| {
        for i in 0..12 {
            data[i * stride..i * stride + 4].copy_from_slice(&((i + 1) as f32).to_le_bytes());
        }
    });
    write(&heap, 1, views::srv_entry(Some(&sky), Some(&words(&[41, 9, 0x1688, 0, 0, 1])))?);
    write(&heap, 2, views::srv_entry(Some(&sky), Some(&words(&[41, 10, 0x1688, 0, 0, 1, 0, 2])))?);
    write(&heap, 3, views::uav_entry(Some(&volume), Some(&words(&[42, 8, 1, 0, 2])))?);
    for _ in 0..2 {
        l.barrier();
        l.dispatch(1, 1, 1)?;
    }
    l.barrier();
    let (levels, n) = copyable_footprints(&volume.desc, 1, 1, 0).unwrap();
    let dst = buffer(n as usize, hp::READBACK);
    let fp = levels[0].footprint;
    l.copy_texture_region(CopyLoc::Footprint(&dst, fp), [0; 3], CopyLoc::Subresource(&volume, 1), None)
        .unwrap();
    l.close().unwrap();
    assert_eq!(q.try_execute_command_lists(&mut [&mut l])?.submitted_cbs, 1);
    q.wait_idle();
    let bytes = dst.cpu_bytes(0, n as usize).unwrap();
    for i in 0..8 {
        let off = (i / 2) * fp.row_pitch as usize + (i % 2) * 4;
        if bytes[off..off + 4] != value(i, 2) {
            return Err(format!("volume runtime disagrees with CPU at voxel {i}"));
        }
    }
    Ok(())
}
