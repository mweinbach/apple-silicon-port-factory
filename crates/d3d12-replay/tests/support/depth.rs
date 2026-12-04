//! Distinct data in every depth and stencil texel, including slices and
//! mips unused by the shader. The two-plane path also samples stencil.
use super::*;
use d3d12_metal::metal::dispatch_snapshot::slots;

pub fn shader(compare: bool) -> Vec<u8> {
    let mut bytes = if compare {
        include_bytes!("../fixtures/compare.cs.dxil").to_vec()
    } else {
        include_bytes!("../fixtures/planes.cs.dxil").to_vec()
    };
    dxil_metal::dxbc::sign_container(&mut bytes).unwrap();
    bytes
}

pub fn root(compare: bool) -> RootSignatureDesc {
    let table = |range_type, num_descriptors| {
        Param::DescriptorTable(vec![DescriptorRange {
            range_type,
            base_shader_register: 0,
            register_space: 0,
            num_descriptors,
            offset_in_descriptors_from_table_start: 0,
            flags: 0,
        }])
    };
    let mut params = vec![
        table(Class::Srv, if compare { 1 } else { 2 }),
        Param::Descriptor(
            RootDescriptorKind::Uav,
            RootDescriptor { shader_register: 0, register_space: 0, flags: 0 },
        ),
    ];
    if compare {
        params.push(table(Class::Sampler, 1));
    }
    RootSignatureDesc {
        version: RootSignatureVersion::V1_1,
        parameters: params.into_iter().map(|kind| RootParameter { kind, visibility: 0 }).collect(),
        static_samplers: vec![],
        flags: 0,
    }
}

fn desc(compare: bool) -> ResourceDesc {
    ResourceDesc {
        Dimension: dim::TEXTURE2D,
        Width: 16,
        Height: 2,
        DepthOrArraySize: 2,
        MipLevels: 2,
        Format: if compare { 39 } else { 19 },
        SampleCount: 1,
        Flags: resource_flags::ALLOW_DEPTH_STENCIL,
        ..Default::default()
    }
}

fn depth(level: usize, x: usize, y: usize) -> f32 {
    ((3 * level + x + y) % 16) as f32 / 16.
}

fn stencil(level: usize, x: usize, y: usize) -> u8 {
    (48 * level + x + 16 * y + 7) as u8
}

// Build independent tightly packed bytes and pitched data for the original
// copy. D3D subresource order is mip, slice, then plane.
pub fn data(compare: bool) -> (Vec<u8>, Vec<u8>) {
    let d = desc(compare);
    let (levels, n) = copyable_footprints(&d, 0, d.subresource_count(), 0).unwrap();
    let mut src = vec![0xac; n as usize];
    let mut packed = vec![];
    for (i, level) in levels.iter().enumerate() {
        let fp = &level.footprint;
        for y in 0..fp.height as usize {
            let row = fp.offset as usize + y * fp.row_pitch as usize;
            for x in 0..fp.width as usize {
                if i < 4 {
                    let bytes = depth(i, x, y).to_le_bytes();
                    src[row + 4 * x..row + 4 * x + 4].copy_from_slice(&bytes);
                    packed.extend(bytes);
                } else {
                    let byte = stencil(i - 4, x, y);
                    src[row + x] = byte;
                    packed.push(byte);
                }
            }
        }
    }
    (src, packed)
}

pub fn expected(compare: bool) -> Vec<u8> {
    let mut out = vec![0x53; 96];
    for x in 0..8 {
        let d = depth(3, x, 0);
        if compare {
            let v = if 0.5 < d { 1f32 } else { 0. };
            out[4 * x..4 * x + 4].copy_from_slice(&v.to_le_bytes());
        } else {
            out[8 * x..8 * x + 4].copy_from_slice(&d.to_le_bytes());
            out[8 * x + 4..8 * x + 8].copy_from_slice(&u32::from(stencil(3, x, 0)).to_le_bytes());
        }
    }
    out
}

pub fn record(compare: bool) -> Result<(), String> {
    let rs = RootSignature::new_deferred(root(compare));
    let pso = Arc::new(ComputePipeline::new(rs.clone(), &shader(compare), "depth fixture")?);
    let q = Queue::new(ListType::Compute, "depth capture").unwrap();
    let a = CommandAllocator::new(ListType::Compute).unwrap();
    let mut l = CommandList::new_for_queue(ListType::Compute).unwrap();
    let heap = DescriptorHeap::new(0, 2, true, "depth inputs")?;
    let samplers = DescriptorHeap::new(1, 1, true, "comparison sampler")?;
    let tex = resource(desc(compare), hp::DEFAULT);
    let (levels, _) = copyable_footprints(&tex.desc, 0, tex.desc.subresource_count(), 0).unwrap();
    let src = upload(&data(compare).0);
    let init = upload(&[0x53; 96]);
    let dst = buffer(96, hp::DEFAULT);
    let readback = buffer(96, hp::READBACK);
    l.begin(&a).unwrap();
    l.set_compute_pipeline(pso);
    l.compute_root.set_root_signature(rs)?;
    for (i, level) in levels.iter().enumerate() {
        if i == 4 {
            l.barrier();
        }
        l.copy_texture_region(
            CopyLoc::Subresource(&tex, i as u32),
            [0; 3],
            CopyLoc::Footprint(&src, level.footprint),
            None,
        )
        .unwrap();
    }
    let srv =
        |fmt, plane| views::srv_entry(Some(&tex), Some(&words(&[fmt, 5, 0x1688, 0, 1, 1, 1, 1, plane])));
    write(&heap, 0, srv(if compare { 41 } else { 21 }, 0)?);
    l.set_descriptor_heaps(heap.gpu_base, samplers.gpu_base);
    l.compute_root.set_table(0, heap.gpu_base)?;
    l.compute_root.set_descriptor(1, dst.gpu_va)?;
    if compare {
        let desc = SamplerDesc {
            filter: 0x80,
            address: [3; 3],
            max_anisotropy: 1,
            comparison: 2,
            max_lod: f32::MAX,
            ..Default::default()
        };
        let entry = views::sampler_entry(&desc)?;
        write(&samplers, 0, entry);
        slots::sampler(samplers.cpu_base, &desc, Some(&entry));
        l.compute_root.set_table(2, samplers.gpu_base)?;
    } else {
        write(&heap, 1, srv(22, 1)?);
    }
    for _ in 0..2 {
        l.copy_buffer(&dst, 0, &init, 0, 96).unwrap();
        l.barrier();
        l.dispatch(1, 1, 1)?;
        l.barrier();
    }
    l.copy_buffer(&readback, 0, &dst, 0, 96).unwrap();
    l.close().unwrap();
    assert_eq!(q.try_execute_command_lists(&mut [&mut l])?.submitted_cbs, 1);
    q.wait_idle();
    assert_eq!(readback.cpu_bytes(0, 96).unwrap(), expected(compare));
    Ok(())
}
