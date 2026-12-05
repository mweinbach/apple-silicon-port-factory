use super::*;
use descriptor::sampler_heap as managed;

/// Two D3D borders lower to the same fixed Metal color. The nonrepresentable
/// one must still fail, even if the driver interns the sampler IDs.
pub(super) fn run(q: &Queue) {
    let shader = include_bytes!("../../../dxil-metal/tests/fixtures/static_samplers.cs.dxil");
    let rs = signature(
        vec![
            Param::DescriptorTable(vec![range(Class::Srv, 0, 0, 1, 0)]),
            root(RootDescriptorKind::Uav, 0),
            Param::DescriptorTable(vec![range(Class::Sampler, 0, 0, 2, 0)]),
        ],
        vec![],
    );
    let p = Arc::new(ComputePipeline::new(rs.clone(), shader, "interned samplers").unwrap());
    let (tex, slot) = colors(q);
    let heap = DescriptorHeap::new(heap_kind::CBV_SRV_UAV, 1, true, "sampled texture").unwrap();
    put(&heap, 0, slot);
    visibility(q, &p, &rs, &heap);
    let src = managed::new(3, false, "CPU sampler descriptions").unwrap();
    let dst = managed::new(2, true, "visible sampler table").unwrap();
    let stride = src.descriptor_size() as usize;
    let at = |i: usize| src.cpu_base + i * stride;
    let good = views::SamplerDesc {
        address: [4, 3, 3],
        max_anisotropy: 1,
        comparison: 1,
        max_lod: f32::MAX,
        ..Default::default()
    };
    let clamp = views::SamplerDesc {
        address: [3; 3],
        ..good
    };
    let bad = views::SamplerDesc {
        border: [0.25, 0., 0., 0.],
        ..good
    };
    let interned = views::sampler_entry(&good).unwrap() == views::sampler_entry(&bad).unwrap();
    eprintln!("shared border sampler ID on this device: {interned}");
    unsafe {
        managed::write(at(0), &good).unwrap();
        managed::write(at(1), &clamp).unwrap();
        managed::write(at(2), &bad).unwrap();
        managed::copy(dst.cpu_base, at(0), 2);
    }
    let out = buffer(&[GUARD; 129]);
    let alloc = CommandAllocator::new(ListType::Direct).unwrap();
    let mut list = CommandList::new(ListType::Direct).unwrap();
    list.begin(&alloc).unwrap();
    list.set_compute_pipeline(p);
    list.set_descriptor_heaps(heap.gpu_base, dst.gpu_base);
    list.compute_root.set_root_signature(rs).unwrap();
    list.compute_root.set_table(0, heap.gpu_base).unwrap();
    list.compute_root.set_descriptor(1, out.gpu_va).unwrap();
    list.compute_root.set_table(2, dst.gpu_base).unwrap();
    list.dispatch(1, 1, 1).unwrap();
    list.close().unwrap();

    unsafe { managed::copy(dst.cpu_base, at(2), 1) };
    rejected(q, &list, "border color");
    unsafe { managed::failed_write(dst.cpu_base) };
    rejected(q, &list, "descriptor encoding for Sampler");
    // A final D3D release can precede the backing allocation's drop.
    // An older copy stays valid. The retired source cannot supply a new one.
    let retired = managed::new(1, false, "retired sampler source").unwrap();
    unsafe {
        managed::write(retired.cpu_base, &good).unwrap();
        managed::copy(dst.cpu_base, retired.cpu_base, 1);
    }
    retired.retire_native_access();
    unsafe { managed::copy(dst.cpu_base, retired.cpu_base, 1) };
    rejected(q, &list, "copied from a released descriptor heap");

    // Validate the source at copy time as well as the destination at
    // submission. Restoring the original bytes must not repair a bad copy.
    let saved = views::sampler_entry(&good).unwrap();
    put(&src, 0, views::sampler_entry(&clamp).unwrap());
    unsafe { managed::copy(dst.cpu_base, at(0), 1) };
    put(&dst, 0, saved);
    rejected(q, &list, "copied descriptor bytes disagree");
    unsafe { managed::write(at(0), &good).unwrap() };

    if interned {
        // Partial raw writes also invalidate a byte-identical tracked slot.
        unsafe { managed::copy(dst.cpu_base, at(0), 1) };
        descriptor::bump_desc_heap_range(dst.cpu_base + 5, 1);
        rejected(q, &list, "ambiguous Metal sampler encoding");

        // A copy from a raw heap cannot preserve the previous admission
        // result. Its bytes alone would identify either D3D description.
        let raw = DescriptorHeap::new(heap_kind::SAMPLER, 1, false, "raw source").unwrap();
        put(&raw, 0, views::sampler_entry(&good).unwrap());
        unsafe { managed::copy(dst.cpu_base, raw.cpu_base, 1) };
        rejected(q, &list, "ambiguous Metal sampler encoding");
    }
    assert_eq!(read::<129>(&out), [GUARD; 129]);
    unsafe { managed::copy(dst.cpu_base, at(0), 1) };
    src.retire_native_access();
    drop(src);
    q.try_submit(&[&list.cb]).unwrap();
    q.wait_idle();
    let got = read::<129>(&out);
    for (i, pair) in got[..128].chunks_exact(8).enumerate() {
        let u = -1.0 + (i as f32 + 0.5) * 3.0 / 16.0;
        let color = [if u < 0.5 { 11. } else { 22. }, 0., 0., 1.].map(f32::to_bits);
        assert_eq!(
            pair[..4],
            if (0.0..1.0).contains(&u) {
                color
            } else {
                [0; 4]
            }
        );
        assert_eq!(pair[4..], color);
    }
    assert_eq!(got[128], GUARD);

    // The same ambiguous bytes may also occur in an immutable table.
    // Its exact D3D declaration survives the unrelated rejected write.
    // An unsupported declaration must still fail its own checks.
    for invalid in [false, true] {
        let rs = signature(
            vec![
                Param::DescriptorTable(vec![range(Class::Srv, 0, 0, 1, 0)]),
                root(RootDescriptorKind::Uav, 0),
            ],
            vec![
                StaticSampler {
                    filter: if invalid { 0x55 } else { 0 },
                    address_u: 4,
                    address_v: 3,
                    address_w: 3,
                    max_anisotropy: if invalid { 3 } else { 1 },
                    ..Default::default()
                },
                StaticSampler {
                    shader_register: 1,
                    filter: 0,
                    address_u: 3,
                    address_v: 3,
                    address_w: 3,
                    ..Default::default()
                },
            ],
        );
        let p = Arc::new(ComputePipeline::new(rs.clone(), shader, "immutable samplers").unwrap());
        let mut commands = CommandList::new(ListType::Direct).unwrap();
        commands.begin(&alloc).unwrap();
        commands.set_compute_pipeline(p);
        commands.set_descriptor_heaps(heap.gpu_base, 0);
        commands.compute_root.set_root_signature(rs).unwrap();
        commands.compute_root.set_table(0, heap.gpu_base).unwrap();
        commands.compute_root.set_descriptor(1, out.gpu_va).unwrap();
        commands.dispatch(1, 1, 1).unwrap();
        commands.close().unwrap();
        write(&out, &[GUARD; 129]);
        if invalid {
            rejected(q, &commands, "MaxAnisotropy");
            assert_eq!(read::<129>(&out), [GUARD; 129]);
        } else {
            q.try_submit(&[&commands.cb]).unwrap();
            q.wait_idle();
            assert_eq!(q.take_submission_error(), None);
            assert_eq!(read::<129>(&out), got);
        }
    }
    drop(tex);
}

#[test]
#[ignore = "physical Metal 4 sampler provenance checks"]
fn immutable_after_ambiguous_write() {
    let q = Queue::new(ListType::Direct, "sampler provenance").unwrap();
    run(&q);
}

// Each dispatch can use states created up to that operation, including after
// Begin. The guest may fill the slots after Close. A state introduced between
// dispatches is usable only by the second until we record the first again.
fn visibility(q: &Queue, p: &Arc<ComputePipeline>, rs: &Arc<RootSignature>, heap: &DescriptorHeap) {
    let mirror = views::SamplerDesc {
        address: [2, 1, 2],
        max_anisotropy: 1,
        comparison: 1,
        max_lod: 7.25,
        ..Default::default()
    };
    let white = views::SamplerDesc {
        address: [4, 1, 2],
        border: [1.; 4],
        ..mirror
    };
    let dst = managed::new(4, true, "late sampler slots").unwrap();
    let stride = dst.descriptor_size() as usize;
    let write_slot = |i, d: &views::SamplerDesc| unsafe {
        managed::write(dst.cpu_base + i * stride, d).unwrap()
    };
    let output = [buffer(&[GUARD; 128]), buffer(&[GUARD; 128])];
    let alloc = CommandAllocator::new(ListType::Direct).unwrap();
    let record = || {
        let mut list = CommandList::new(ListType::Direct).unwrap();
        list.begin(&alloc).unwrap();
        list.set_compute_pipeline(p.clone());
        list.set_descriptor_heaps(heap.gpu_base, dst.gpu_base);
        list.compute_root.set_root_signature(rs.clone()).unwrap();
        list.compute_root.set_table(0, heap.gpu_base).unwrap();
        for (i, d) in [&mirror, &white].into_iter().enumerate() {
            views::sampler_entry(d).unwrap();
            list.compute_root
                .set_descriptor(1, output[i].gpu_va)
                .unwrap();
            list.compute_root
                .set_table(2, dst.gpu_base + (2 * i * stride) as u64)
                .unwrap();
            list.dispatch(1, 1, 1).unwrap();
        }
        list.close().unwrap();
        list
    };
    let list = record();
    for i in 0..4 {
        write_slot(i, &white);
    }
    rejected(q, &list, "sampler state first published after");
    for out in &output {
        assert_eq!(read::<128>(out), [GUARD; 128]);
    }
    write_slot(0, &mirror);
    write_slot(1, &mirror);
    q.try_submit(&[&list.cb]).unwrap();
    q.wait_idle();
    let check = |first_is_white| {
        for (i, out) in output.iter().enumerate() {
            for (x, pair) in read::<128>(out).chunks_exact(8).enumerate() {
                let u = -1.0 + (x as f32 + 0.5) * 3.0 / 16.0;
                let expected = if (first_is_white || i == 1) && !(0.0..1.0).contains(&u) {
                    [1.; 4]
                } else {
                    let mirrored = u.abs().min(2.0 - u);
                    [if mirrored < 0.5 { 11. } else { 22. }, 0., 0., 1.]
                }
                .map(f32::to_bits);
                assert_eq!(pair[..4], expected);
                assert_eq!(pair[4..], expected);
            }
        }
    };
    check(false);
    write_slot(0, &white);
    write_slot(1, &white);
    let again = record();
    q.try_submit(&[&again.cb]).unwrap();
    q.wait_idle();
    check(true);
}
