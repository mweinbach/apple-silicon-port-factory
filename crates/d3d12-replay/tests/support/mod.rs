//! Project-owned GPU inputs shared by the executable example and integration test.
pub mod arrays;
#[cfg(test)]
#[allow(dead_code)]
pub mod anisotropy;
pub mod atomic_words;
#[cfg(test)]
#[allow(dead_code)] // The timing test also imports this shared fixture module.
pub mod counter;
pub mod depth;
#[cfg(test)]
#[allow(dead_code)]
pub mod indexed;
#[cfg(test)]
#[allow(dead_code)]
pub mod subset;
pub mod volume;
use d3d12_metal::{
    layout::copyable_footprints,
    metal::{
        cmdlist::{CommandAllocator, CommandList, CopyLoc},
        descriptor::{self, DescriptorHeap},
        heap::Heap,
        pipeline::ComputePipeline,
        queue::{ListType, Queue},
        resource::Resource,
        views::{self, SamplerDesc},
    },
    types::{dim, heap_type as hp, resource_flags, HeapDesc, HeapProperties, ResourceDesc},
};
use dxil_metal::{
    DescriptorRange, DescriptorRangeType as Class, RootDescriptor, RootDescriptorKind, RootParameter,
    RootParameterKind as Param, RootSignature, RootSignatureDesc, RootSignatureVersion, StaticSampler,
};
use std::sync::Arc;

const SAMPLERS: &[u8] = include_bytes!("../../../dxil-metal/tests/fixtures/static_samplers.cs.dxil");
const VIEWS: &[u8] = include_bytes!("../fixtures/views.cs.dxil");
pub const GUARD: usize = 32;
pub const TYPED_FIRST: u32 = 64;
const TEXELS: [[f32; 4]; 4] = [[1., 0., 0., 1.], [0., 2., 0., 1.], [0., 0., 3., 1.], [4., 4., 4., 1.]];

fn resource(d: ResourceDesc, kind: u32) -> Arc<Resource> {
    let r = Arc::new(
        Resource::new_committed_default(
            &d,
            &HeapProperties { Type: kind, ..Default::default() },
            "replay fixture",
        )
        .unwrap(),
    );
    r.register_ptr();
    r
}

fn buffer_desc(n: usize, kind: u32) -> ResourceDesc {
    ResourceDesc {
        Dimension: dim::BUFFER,
        Width: n as u64,
        Height: 1,
        DepthOrArraySize: 1,
        MipLevels: 1,
        SampleCount: 1,
        Layout: 1,
        Flags: if kind == hp::DEFAULT { resource_flags::ALLOW_UNORDERED_ACCESS } else { 0 },
        ..Default::default()
    }
}

fn buffer(n: usize, kind: u32) -> Arc<Resource> {
    resource(buffer_desc(n, kind), kind)
}

fn placed(heap: &Arc<Heap>, offset: u64, n: usize) -> Arc<Resource> {
    let r = Arc::new(
        Resource::new_placed_default(heap, offset, &buffer_desc(n, hp::DEFAULT), "placed output").unwrap(),
    );
    r.register_ptr();
    r
}

fn upload(bytes: &[u8]) -> Arc<Resource> {
    let b = buffer(bytes.len(), hp::UPLOAD);
    unsafe { std::ptr::copy_nonoverlapping(bytes.as_ptr(), b.cpu_ptr().unwrap(), bytes.len()) };
    b
}

fn write(heap: &DescriptorHeap, index: usize, entry: [u8; 24]) {
    assert!(index < heap.count as usize);
    unsafe { std::ptr::copy_nonoverlapping(entry.as_ptr(), (heap.cpu_base as *mut u8).add(24 * index), 24) };
    descriptor::bump_desc_heap_gen();
}

fn words(values: &[u32]) -> [u8; 40] {
    let mut b = [0; 40];
    for (i, n) in values.iter().enumerate() {
        b[i * 4..i * 4 + 4].copy_from_slice(&n.to_le_bytes());
    }
    b
}

fn range(class: Class, count: u32, offset: u32) -> DescriptorRange {
    DescriptorRange {
        range_type: class,
        num_descriptors: count,
        base_shader_register: 0,
        register_space: 0,
        flags: 1,
        offset_in_descriptors_from_table_start: offset,
    }
}

pub fn signature(static_samplers: bool, views: bool) -> RootSignatureDesc {
    let mut samplers = vec![];
    let params = if views {
        vec![
            Param::Constants { shader_register: 2, register_space: 1, num_32bit_values: 3 },
            Param::DescriptorTable(vec![range(Class::Srv, 2, 1), range(Class::Uav, 2, 5)]),
        ]
    } else {
        let mut params = vec![
            Param::DescriptorTable(vec![range(Class::Srv, 1, 0)]),
            Param::Descriptor(
                RootDescriptorKind::Uav,
                RootDescriptor { shader_register: 0, register_space: 0, flags: 0 },
            ),
        ];
        if static_samplers {
            for (shader_register, address) in [(1, 3), (0, 2)] {
                samplers.push(StaticSampler {
                    filter: 0,
                    address_u: address,
                    address_v: address,
                    address_w: address,
                    shader_register,
                    ..Default::default()
                });
            }
        } else {
            params.push(Param::DescriptorTable(vec![range(Class::Sampler, 2, 0)]));
        }
        params
    };
    RootSignatureDesc {
        version: RootSignatureVersion::V1_1,
        parameters: params.into_iter().map(|kind| RootParameter { kind, visibility: 0 }).collect(),
        static_samplers: samplers,
        flags: 0,
    }
}

pub fn dxil(views: bool) -> Vec<u8> {
    let mut bytes = if views { VIEWS } else { SAMPLERS }.to_vec();
    dxil_metal::dxbc::sign_container(&mut bytes).unwrap();
    bytes
}

fn sampler(address: u32) -> [u8; 24] {
    views::sampler_entry(&SamplerDesc {
        address: [address; 3],
        max_anisotropy: 1,
        comparison: 1,
        max_lod: f32::MAX,
        ..Default::default()
    })
    .unwrap()
}

pub fn sampler_answer(reversed: bool) -> Vec<u8> {
    let mut bytes = vec![0xab; GUARD];
    for i in 0..16 {
        let u = -1.0 + (i as f32 + 0.5) / 16.0 * 3.0;
        let mirrored = 1.0 - (1.0 - u.rem_euclid(2.)).abs();
        for x in if reversed { [u, mirrored] } else { [mirrored, u] } {
            for f in TEXELS[(x * 4.).floor().clamp(0., 3.) as usize] {
                bytes.extend(f.to_le_bytes());
            }
        }
    }
    bytes.extend([0xab; GUARD]);
    bytes
}

fn copy_texture(l: &mut CommandList, t: &Resource, fill: impl FnOnce(&mut [u8], usize)) -> Arc<Resource> {
    let (levels, len) = copyable_footprints(&t.desc, 0, t.desc.subresource_count(), 0).unwrap();
    let mut data = vec![0x39; len as usize];
    fill(&mut data, levels[1].footprint.offset as usize);
    let up = upload(&data);
    for (i, level) in levels.iter().enumerate() {
        l.copy_texture_region(
            CopyLoc::Subresource(t, i as u32),
            [0; 3],
            CopyLoc::Footprint(&up, level.footprint),
            None,
        )
        .unwrap();
    }
    up
}

/// Submit a real runtime command list. Select the second direct dispatch.
/// The input texture and guard bytes arrive via earlier GPU copies. A later
/// copy overwrites the selected output, ruling out end-of-list snapshots.
pub fn record(case: &str) -> Result<(), String> {
    record_with_trigger(case, || {})
}

pub fn record_with_trigger(case: &str, after_first: impl FnOnce()) -> Result<(), String> {
    if case == "words" {
        return atomic_words::record();
    }
    if let Some(case) = depth::Case::named(case) {
        return depth::record(case);
    }
    if matches!(case, "arrays" | "late-array" | "late-origin" | "raw-origin") {
        return arrays::record(case);
    }
    if case == "volume" {
        return volume::record();
    }
    let view_test = matches!(case, "views" | "views-offset");
    let first = if case == "views-offset" { 1 } else { TYPED_FIRST };
    let stat = case == "static";
    let rs = RootSignature::new_deferred(signature(stat, view_test));
    let pso = Arc::new(ComputePipeline::new(rs.clone(), &dxil(view_test), "replay fixture").unwrap());
    if case == "native-live" {
        assert_eq!(pso.shader.producer, dxil_metal::ShaderProducer::NativeDxil);
    }
    let q = Queue::new(ListType::Direct, "capture fixture").unwrap();
    let a = CommandAllocator::new(ListType::Direct).unwrap();
    let mut l = CommandList::new_for_queue(ListType::Direct).unwrap();
    l.begin(&a).unwrap();
    l.set_compute_pipeline(pso);
    l.compute_root.set_root_signature(rs).unwrap();
    let heap = DescriptorHeap::new(0, 12, true, "fixture resource heap").unwrap();
    let samplers = DescriptorHeap::new(1, 6, true, "fixture sampler heap").unwrap();
    l.set_descriptor_heaps(heap.gpu_base, if stat || view_test { 0 } else { samplers.gpu_base });
    let texture = resource(
        ResourceDesc {
            Dimension: dim::TEXTURE2D,
            Width: if view_test { 19 } else { 8 },
            Height: if view_test { 7 } else { 2 },
            DepthOrArraySize: 1,
            MipLevels: 2,
            Format: if view_test { 42 } else { 2 },
            SampleCount: 1,
            Flags: if view_test { resource_flags::ALLOW_UNORDERED_ACCESS } else { 0 },
            ..Default::default()
        },
        hp::DEFAULT,
    );
    let _tex_upload = copy_texture(&mut l, &texture, |data, mut off| {
        if !view_test {
            for f in TEXELS.into_iter().flatten() {
                data[off..off + 4].copy_from_slice(&f.to_le_bytes());
                off += 4;
            }
        }
    });
    let n = GUARD * 2 + 512;
    let placements = view_test.then(|| {
        Arc::new(
            Heap::new(
                &HeapDesc {
                    SizeInBytes: 3 * 65536,
                    Properties: HeapProperties { Type: hp::DEFAULT, ..Default::default() },
                    ..Default::default()
                },
                "fixture outputs",
            )
            .unwrap(),
        )
    });
    let out = placements.as_ref().map_or_else(|| buffer(n, hp::DEFAULT), |h| placed(h, 65536, n));
    let init = upload(&vec![0xab; n]);
    let overwrite = upload(&vec![0x55; n]);
    let readback = buffer(n, hp::READBACK);
    let mut replaced = matches!(case, "release" | "deferred-release").then(|| resource(texture.desc, hp::DEFAULT));
    let mut keep = vec![];
    let groups = if view_test {
        let src = upload(&(0u32..128).flat_map(u32::to_le_bytes).collect::<Vec<_>>());
        let counter = placed(placements.as_ref().unwrap(), 2 * 65536, 4096);
        let zero = upload(&[0; 4096]);
        l.copy_buffer(&counter, 0, &zero, 0, 4096).unwrap();
        // Two views of one allocation. A typed view starting at byte four
        // must preserve that exact start even on a device requiring alignment.
        let raw = words(&[39, 1, 0x1688, 0, 4, 0, 7, 0, 1]);
        let structured = words(&[0, 1, 0x1688, 0, 4, 0, 7, 4]);
        let entry = views::srv_entry(Some(&src), Some(&raw))?;
        assert_eq!(entry, views::srv_entry(Some(&src), Some(&structured))?);
        write(&heap, 3, entry);
        d3d12_metal::metal::dispatch_snapshot::slots::view(
            heap.cpu_base + 3 * 24,
            Some(&src),
            false,
            Some(&raw),
            Some(&entry),
        );
        write(
            &heap,
            4,
            views::srv_entry(Some(&src), Some(&words(&[42, 1, 0x1688, 0, first, 0, 7]))).unwrap(),
        );
        write(&heap, 7, views::uav_entry(Some(&texture), Some(&words(&[42, 4, 1]))).unwrap());
        write(
            &heap,
            8,
            views::uav_entry_with_counter(
                Some(&out),
                Some((&counter, 0)),
                Some(&words(&[0, 1, GUARD as u32 / 4, 0, 7, 4])),
            )
            .unwrap(),
        );
        keep.extend([src, counter, zero]);
        l.compute_root.set_constants(0, 0, &[5, 7, 0x41]).unwrap();
        l.compute_root.set_table(1, heap.gpu_base + 2 * 24).unwrap();
        2
    } else {
        write(
            &heap,
            3,
            views::srv_entry(
                Some(replaced.as_ref().unwrap_or(&texture)),
                Some(&words(&[2, 4, 0x1688, 0, 1, 1])),
            )
            .unwrap(),
        );
        l.compute_root.set_table(0, heap.gpu_base + 3 * 24).unwrap();
        l.compute_root.set_descriptor(1, out.gpu_va + GUARD as u64).unwrap();
        if !stat {
            write(&samplers, 2, sampler(2));
            write(&samplers, 3, sampler(3));
            l.compute_root.set_table(2, samplers.gpu_base + 2 * 24).unwrap();
        }
        1
    };
    l.copy_buffer(&out, 0, &init, 0, n as u64).unwrap();
    l.barrier();
    l.dispatch(0, 1, 1).unwrap();
    // The views shader bounds checks each lane. An extra group changes the
    // grid without changing the seven writes or the counter before capture.
    let first_groups = if case == "views-offset" { groups + 1 } else { groups };
    l.dispatch(first_groups, 1, 1).unwrap();
    after_first();
    l.barrier();
    l.copy_buffer(&out, 0, &init, 0, n as u64).unwrap();
    if view_test {
        l.compute_root.set_constants(0, 0, &[11]).unwrap();
    }
    if case == "missing" {
        // Only encode this invalid root, never submit it to Metal.
        l.compute_root.set_descriptor(1, 0x1000).unwrap();
    }
    l.barrier();
    l.dispatch(groups, 1, 1).unwrap();
    l.barrier();
    l.copy_buffer(&readback, 0, &out, 0, n as u64).unwrap();
    l.barrier();
    l.copy_buffer(&out, 0, &overwrite, 0, n as u64).unwrap();
    l.close().unwrap();
    if let Some(old) = &replaced {
        // The volatile texture can legally be rebound and released before
        // submission. The added blits must stay resident even on rejection.
        write(&heap, 3, views::srv_entry(Some(&texture), Some(&words(&[2, 4, 0x1688, 0, 1, 1]))).unwrap());
        if case == "deferred-release" {
            old.retire_native_access();
        } else {
            drop(replaced.take());
        }
    }
    if case == "mutate" {
        // DESCRIPTORS_VOLATILE permits this update before submission. The
        // command must still see it, and capture must decline the stale graph.
        write(&samplers, 2, sampler(3));
        write(&samplers, 3, sampler(2));
    }
    if matches!(case, "discard" | "missing") {
        l.begin(&a).unwrap();
        l.close().unwrap();
        return Ok(());
    }
    assert_eq!(q.try_execute_command_lists(&mut [&mut l])?.submitted_cbs, 1);
    q.wait_idle();
    drop(replaced);
    let got = readback.cpu_bytes(0, n).unwrap();
    let expected = if view_test {
        let mut expected = vec![0xab; n];
        for i in 0..7 {
            let off = GUARD + i * 4;
            expected[off..off + 4].copy_from_slice(&(view_value(i, first, 11) + 1).to_le_bytes());
        }
        expected
    } else {
        sampler_answer(case == "mutate")
    };
    if let Some(i) = got.iter().zip(&expected).position(|(a, b)| a != b) {
        return Err(format!(
            "runtime disagrees with CPU at byte {i}: expected {}, got {}",
            expected[i], got[i]
        ));
    }
    Ok(())
}

pub fn view_value(i: usize, first: u32, bias: u32) -> u32 {
    ((i as u32 + 4) + (i as u32 + first) + bias) ^ 0x41
}
