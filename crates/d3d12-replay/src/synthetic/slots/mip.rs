//! A table copied after Close names a two-slice SRV covering the UAV mip.
//! The GPU reads the final LOD from a volatile CBV. Replay must preserve a
//! rejection even if a later upload already drained the released queue.
use super::*;

const TEX: u64 = 40;
const UP: u64 = 41;
const VA: u64 = 0x100000;
const CB: u64 = 2048;
const FORMAT: u32 = 2; // R32G32B32A32_FLOAT
const SOURCE: [[f32; 4]; 2] = [[1., 2., 3., 4.], [5., 6., 7., 8.]];
const INITIAL: [f32; 4] = [-4., -3., -2., -1.];

fn root() -> RootSignatureDesc {
    let range = |range_type, base_shader_register| DescriptorRange {
        range_type,
        base_shader_register,
        register_space: 0,
        num_descriptors: 1,
        flags: 1, // DESCRIPTORS_VOLATILE
        offset_in_descriptors_from_table_start: DESCRIPTOR_RANGE_OFFSET_APPEND,
    };
    let param = |kind| RootParameter {
        kind,
        visibility: 0,
    };
    RootSignatureDesc {
        version: RootSignatureVersion::V1_1,
        flags: 0,
        static_samplers: vec![],
        parameters: vec![
            param(RootParameterKind::Descriptor(
                RootDescriptorKind::Cbv,
                RootDescriptor {
                    shader_register: 1,
                    register_space: 0,
                    flags: 2,
                },
            )), // DATA_VOLATILE
            param(RootParameterKind::DescriptorTable(vec![
                range(DescriptorRangeType::Srv, 2),
                range(DescriptorRangeType::Uav, 1),
            ])),
            param(RootParameterKind::DescriptorTable(vec![range(
                DescriptorRangeType::Sampler,
                3,
            )])),
        ],
    }
}

fn footprint(resource: u64, offset: u64, size: u32) -> [u8; 48] {
    copy_loc_footprint(
        resource,
        PlacedFootprint {
            offset,
            format: FORMAT,
            width: size,
            height: size,
            depth: 1,
            row_pitch: 256,
            _pad: 0,
        },
    )
}

fn target_barrier(slice: u32, before: u32, after: u32) -> ResourceBarrier {
    let mut b = transition(TEX, before, after, 0);
    b.u[1] = (before as u64) << 32 | (3 * slice + 2) as u64;
    b
}

fn trace(lod: f32) -> Vec<u8> {
    let mut w = compute(
        &root(),
        include_bytes!("../../../../dxil-metal/src/native_dxil/fixtures/mip.dxil"),
    );
    let mut emit = |c: Call<'_>| w.write(&c, 0).unwrap();
    let tex = ResourceDesc {
        DepthOrArraySize: 2,
        MipLevels: 3,
        ..tex2d_desc(4, 4, FORMAT, 1, resource_flags::ALLOW_UNORDERED_ACCESS)
    };
    for (resource, kind, desc, initial_state, gpu_va) in [
        (TEX, heap_type::DEFAULT, tex, 0x400, 0),
        (UP, heap_type::UPLOAD, buffer_desc(CB + 256, 0), 0xac3, VA),
        (
            READ,
            heap_type::READBACK,
            buffer_desc(1024, 0),
            0x400,
            VA + 0x10000,
        ),
    ] {
        emit(Call::CreateCommittedResource {
            device: DEV,
            resource,
            heap_properties: bytes_of(&HeapProperties {
                Type: kind,
                ..Default::default()
            }),
            heap_flags: 0,
            desc: bytes_of(&desc),
            initial_state,
            clear_value: None,
            gpu_va,
        });
    }
    for (heap, cpu_start, gpu_start, kind, count) in [
        (20, 0x10000, 0, 0, 2),
        (21, 0x20000, 0x30000, 0, 2),
        (22, 0x40000, 0x50000, heap_kind::SAMPLER, 1),
    ] {
        let d = DescriptorHeapDesc {
            Type: kind,
            NumDescriptors: count,
            Flags: u32::from(gpu_start != 0),
            NodeMask: 0,
        };
        emit(Call::CreateDescriptorHeap {
            device: DEV,
            heap,
            desc: bytes_of(&d),
            cpu_start,
            gpu_start,
        });
    }
    let sampler = SamplerDesc {
        filter: 0x15,
        address: [3; 3],
        max_anisotropy: 1,
        comparison: 1,
        max_lod: f32::MAX,
        ..Default::default()
    };
    emit(Call::CreateSampler {
        desc: bytes_of(&sampler),
        dest: 0x40000,
    });
    emit(Call::CreateShaderResourceView {
        resource: TEX,
        desc: Some(bytes_of(&[FORMAT, 5, 0x1688, 0, 0, 3, 0, 2, 0, 0])),
        dest: 0x10000,
    });
    emit(Call::CreateUnorderedAccessView {
        resource: TEX,
        counter: 0,
        desc: Some(bytes_of(&[FORMAT, 5, 2, 0, 2, 0, 0, 0, 0, 0])),
        dest: 0x10000 + RESOURCE_DESCRIPTOR_SIZE as u64,
    });
    emit(Call::CreateCommandList {
        device: DEV,
        list: LIST,
        list_type: 0,
        allocator: ALLOC,
        initial_pso: PSO,
    });
    for slice in 0..2 {
        let base = u64::from(slice) * 1024;
        for row in [0, 256] {
            emit(Call::WriteResource {
                resource: UP,
                subresource: 0,
                offset: base + row,
                data: bytes_of(&[SOURCE[slice as usize]; 2]),
            });
        }
        emit(Call::WriteResource {
            resource: UP,
            subresource: 0,
            offset: base + 512,
            data: bytes_of(&INITIAL),
        });
        for (mip, offset, size) in [(1, base, 2), (2, base + 512, 1)] {
            emit(Call::CopyTextureRegion {
                list: LIST,
                dst: &copy_loc_subresource(TEX, 3 * slice + mip),
                dst_x: 0,
                dst_y: 0,
                dst_z: 0,
                src: &footprint(UP, offset, size),
                src_box: None,
            });
        }
    }
    emit(Call::ResourceBarrier {
        list: LIST,
        barriers: bytes_of(&[
            transition(TEX, 0x400, 0x40, 0),
            target_barrier(0, 0x40, 8),
            target_barrier(1, 0x40, 8),
        ]),
    });
    emit(Call::SetDescriptorHeaps {
        list: LIST,
        heaps: U64s::from_slice(&[21, 22]),
    });
    emit(Call::SetComputeRootSignature {
        list: LIST,
        root_signature: RS,
    });
    emit(Call::SetRootView {
        list: LIST,
        compute: true,
        param: 0,
        kind: 0,
        gpu_va: VA + CB,
    });
    for (param, gpu_handle) in [(1, 0x30000), (2, 0x50000)] {
        emit(Call::SetRootDescriptorTable {
            list: LIST,
            compute: true,
            param,
            gpu_handle,
        });
    }
    emit(Call::Dispatch {
        list: LIST,
        x: 1,
        y: 1,
        z: 1,
    });
    for slice in 0..2 {
        emit(Call::ResourceBarrier {
            list: LIST,
            barriers: bytes_of(&target_barrier(slice, 8, 0x800)),
        });
        emit(Call::CopyTextureRegion {
            list: LIST,
            dst: &footprint(READ, u64::from(slice) * 512, 1),
            dst_x: 0,
            dst_y: 0,
            dst_z: 0,
            src: &copy_loc_subresource(TEX, 3 * slice + 2),
            src_box: None,
        });
    }
    emit(Call::Close { list: LIST });
    emit(Call::CopyDescriptorsSimple {
        count: 2,
        dest: 0x20000,
        src: 0x10000,
        heap_type: 0,
    });
    emit(Call::Release { object: 20 });
    emit(Call::WriteResource {
        resource: UP,
        subresource: 0,
        offset: CB + 24,
        data: bytes_of(&lod),
    });
    emit(Call::ExecuteCommandLists {
        queue: QUEUE,
        lists: U64s::from_slice(&[LIST]),
    });
    emit(Call::Release { object: QUEUE });
    // Forces an intermediate drain. The diagnostic must survive until finish.
    emit(Call::WriteResource {
        resource: UP,
        subresource: 0,
        offset: CB + 24,
        data: bytes_of(&1f32),
    });
    w.into_inner()
}

pub(super) fn exercise() {
    for lod in [1., 2.] {
        let mut backend = MetalBackend::new().unwrap();
        let report = replay::replay(&trace(lod), &mut backend, None, 10).unwrap();
        assert!(!report.truncated && report.skipped.is_empty(), "{report}");
        assert_eq!(
            report.decode_errors.total + report.warnings.total,
            0,
            "{report}"
        );
        let expected = if lod == 1. {
            assert_eq!(report.failed.total, 0, "{report}");
            [SOURCE[1], SOURCE[0]]
        } else {
            assert_eq!(report.failed.total, 1, "{report}");
            let e = &report.failed.items[0].1;
            assert!(
                e.starts_with("finish: queue ") && e.contains("rejected SampleLevel LOD 2"),
                "{report}"
            );
            // Overlap is rejected. Only check that the guard prevented writes.
            [INITIAL; 2]
        };
        let read = backend.resource(READ).unwrap();
        for (i, value) in expected.iter().enumerate() {
            assert_eq!(
                read.shared_slice(i as u64 * 512, 16).unwrap(),
                bytes_of(value),
                "LOD {lod}, slice {i}"
            );
        }
        eprintln!("native descriptor trace LOD {lod} matched both slices and queue result");
    }
}
