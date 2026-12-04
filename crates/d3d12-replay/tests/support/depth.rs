//! Distinct data in every depth and stencil texel, including slices and
//! mips unused by the shader. The two-plane path also samples stencil.
use super::*;
use d3d12_metal::metal::dispatch_snapshot::slots;

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Case {
    Compare,
    Planes,
    Stencil,
}

impl Case {
    pub fn named(case: &str) -> Option<Self> {
        match case {
            "compare" => Some(Self::Compare),
            "planes" => Some(Self::Planes),
            "stencil" => Some(Self::Stencil),
            _ => None,
        }
    }

    fn srvs(self) -> u32 {
        match self {
            Self::Compare => 1,
            Self::Planes => 2,
            Self::Stencil => 4,
        }
    }
}

pub fn shader(case: Case) -> Vec<u8> {
    let mut bytes = match case {
        Case::Compare => include_bytes!("../fixtures/compare.cs.dxil").to_vec(),
        Case::Planes => include_bytes!("../fixtures/planes.cs.dxil").to_vec(),
        Case::Stencil => include_bytes!("../fixtures/stencil.cs.dxil").to_vec(),
    };
    dxil_metal::dxbc::sign_container(&mut bytes).unwrap();
    bytes
}

pub fn root(case: Case) -> RootSignatureDesc {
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
        table(Class::Srv, case.srvs()),
        Param::Descriptor(
            RootDescriptorKind::Uav,
            RootDescriptor { shader_register: 0, register_space: 0, flags: 0 },
        ),
    ];
    if case != Case::Planes {
        params.push(table(Class::Sampler, 1));
    }
    RootSignatureDesc {
        version: RootSignatureVersion::V1_1,
        parameters: params.into_iter().map(|kind| RootParameter { kind, visibility: 0 }).collect(),
        static_samplers: vec![],
        flags: 0,
    }
}

fn desc(case: Case) -> ResourceDesc {
    ResourceDesc {
        Dimension: dim::TEXTURE2D,
        Width: 16,
        Height: 2,
        DepthOrArraySize: 2,
        MipLevels: 2,
        Format: if case == Case::Compare { 39 } else { 19 },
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
pub fn data(case: Case) -> (Vec<u8>, Vec<u8>) {
    let d = desc(case);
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

pub fn stencil_answer(values: &[u8; 8]) -> Vec<u8> {
    let mut out = vec![];
    for (x, &s) in values.iter().enumerate() {
        let d = depth(3, x, 0);
        let cmp = if 0.5 < d { 1f32 } else { 0. };
        let s = u32::from(s);
        for words in [[d.to_bits(), cmp.to_bits(), s, 0xace], [0, s, 0, 1], [1, s, 1, s], [0, 0, 0, 1]] {
            out.extend(words.into_iter().flat_map(u32::to_le_bytes));
        }
    }
    out.extend([0x53; 32]);
    out
}

pub fn expected(case: Case) -> Vec<u8> {
    if case == Case::Stencil {
        return stencil_answer(&std::array::from_fn(|x| stencil(3, x, 0)));
    }
    let mut out = vec![0x53; 96];
    for x in 0..8 {
        let d = depth(3, x, 0);
        if case == Case::Compare {
            let v = if 0.5 < d { 1f32 } else { 0. };
            out[4 * x..4 * x + 4].copy_from_slice(&v.to_le_bytes());
        } else {
            out[8 * x..8 * x + 4].copy_from_slice(&d.to_le_bytes());
            out[8 * x + 4..8 * x + 8].copy_from_slice(&u32::from(stencil(3, x, 0)).to_le_bytes());
        }
    }
    out
}

pub fn record(case: Case) -> Result<(), String> {
    let rs = RootSignature::new_deferred(root(case));
    let pso = Arc::new(ComputePipeline::new(rs.clone(), &shader(case), "depth fixture")?);
    let q = Queue::new(ListType::Compute, "depth capture").unwrap();
    let a = CommandAllocator::new(ListType::Compute).unwrap();
    let mut l = CommandList::new_for_queue(ListType::Compute).unwrap();
    let heap = DescriptorHeap::new(0, case.srvs(), true, "depth inputs")?;
    let samplers = DescriptorHeap::new(1, 1, true, "comparison sampler")?;
    let tex = resource(desc(case), hp::DEFAULT);
    let (levels, _) = copyable_footprints(&tex.desc, 0, tex.desc.subresource_count(), 0).unwrap();
    let src = upload(&data(case).0);
    let answer = expected(case);
    let size = answer.len();
    let init = upload(&vec![0x53; size]);
    let dst = buffer(size, hp::DEFAULT);
    let readback = buffer(size, hp::READBACK);
    let srv = |fmt, plane, mapping| {
        views::srv_entry(Some(&tex), Some(&words(&[fmt, 5, mapping, 0, 1, 1, 1, 1, plane])))
    };
    write(&heap, 0, srv(if case == Case::Compare { 41 } else { 21 }, 0, 0x1688)?);
    if case != Case::Compare {
        write(&heap, 1, srv(22, 1, 0x1688)?);
    }
    if case == Case::Stencil {
        // A, G, forced one, G. The last register uses only identity G.
        write(&heap, 2, srv(22, 1, 0x134b)?);
        write(&heap, 3, srv(22, 1, 0x1688)?);
    }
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
    l.set_descriptor_heaps(heap.gpu_base, samplers.gpu_base);
    l.compute_root.set_table(0, heap.gpu_base)?;
    l.compute_root.set_descriptor(1, dst.gpu_va)?;
    if case != Case::Planes {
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
    }
    for _ in 0..2 {
        l.copy_buffer(&dst, 0, &init, 0, size as u64).unwrap();
        l.barrier();
        l.dispatch(1, 1, 1)?;
        l.barrier();
    }
    l.copy_buffer(&readback, 0, &dst, 0, size as u64).unwrap();
    l.close().unwrap();
    assert_eq!(q.try_execute_command_lists(&mut [&mut l])?.submitted_cbs, 1);
    q.wait_idle();
    assert_eq!(readback.cpu_bytes(0, size).unwrap(), answer);
    Ok(())
}
