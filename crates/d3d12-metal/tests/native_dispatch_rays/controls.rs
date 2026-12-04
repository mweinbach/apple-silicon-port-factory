use super::*;
use d3d12_metal::rt::native::{pipeline, validate_dispatch};

#[test]
fn checked_ranges_associations_and_stage_roles() {
    let mut dr = Tables::ranges(0x1000);
    validate_dispatch(&dr).unwrap();
    dr.Width = 1 << 30;
    dr.Height = 1;
    dr.Depth = 1;
    validate_dispatch(&dr).unwrap();
    dr.Depth = 2;
    assert!(validate_dispatch(&dr).unwrap_err().contains("invocations"));
    dr = Tables::ranges(0x1000);
    dr.MissShaderTable.StartAddress += 32;
    assert!(validate_dispatch(&dr).unwrap_err().contains("miss"));
    dr.MissShaderTable.SizeInBytes = 0;
    validate_dispatch(&dr).unwrap();
    for stride in [1, 16, 48, 4097, u64::MAX] {
        dr.CallableShaderTable.StrideInBytes = stride;
        assert!(validate_dispatch(&dr).unwrap_err().contains("callable"));
    }
    dr = Tables::ranges(0x1000);
    dr.RayGenerationShaderRecord.StartAddress = u64::MAX - 63;
    dr.RayGenerationShaderRecord.SizeInBytes = 64;
    assert!(validate_dispatch(&dr).unwrap_err().contains("generation"));

    let mut d = desc(2, 0);
    pipeline(&d).unwrap();
    d.hit_groups.get_mut("P").unwrap().any_hit = Some("Sky".into());
    assert!(pipeline(&d).err().unwrap().to_string().contains("AnyHit"));
    let mut d = desc(2, 0);
    d.export_local_rs
        .insert("P".into(), d.export_local_rs["Add"].clone());
    d.export_local_rs
        .insert("Bounds".into(), d.export_local_rs["Mix"].clone());
    assert!(pipeline(&d)
        .err()
        .unwrap()
        .to_string()
        .contains("incompatible local root"));
    let mut d = desc(2, 0);
    d.flags = 4;
    assert!(matches!(
        pipeline(&d),
        Err(dxil_metal::Error::Unsupported(_))
    ));
}

fn output(b: &Buffer) -> &[[u32; 4]] {
    // Test outputs are shared and read only before commit or after wait_idle.
    unsafe { std::slice::from_raw_parts(b.contents().as_ptr().cast(), LANES + 1) }
}

#[test]
#[ignore = "requires Metal 4 ray tracing and native shader policy"]
fn checked_submit_retry_and_gpu_written_records() {
    let alloc = CommandAllocator::new(ListType::Direct).unwrap();
    let mut list = CommandList::new(ListType::Direct).unwrap();
    let q = Queue::new(ListType::Direct, "checked ray submission").unwrap();
    let scene = scene(&alloc, &mut list);
    let state = Harness::new(desc(2, 0));
    let mut tables = Tables::new(&scene, |name| state.id(name), FIRST.tag);
    // The CPU bytes during admission have both a wrong identifier and a
    // foreign CBV. GPU copies preceding the launch fix them.
    let restore: Vec<_> = [24usize, 28, 552, 556]
        .map(|off| {
            let value = u32::from_le_bytes(tables.bytes[off..off + 4].try_into().unwrap());
            tables.bytes[off..off + 4].fill(0xff);
            (off, value)
        })
        .into();
    let sbt = shared(&tables.bytes);
    let out = shared(&[0xcc; 16 * (LANES + 1)]);
    let dr = Tables::ranges(sbt.gpuAddress());
    state.bind(&alloc, &mut list, &tables, &out, FIRST).unwrap();
    for (offset, value) in restore {
        list.write_buffer_u32(&sbt.0, offset as u64, value).unwrap();
    }
    list.barrier();
    list.dispatch_rays(&dr).unwrap();
    list.close().unwrap();
    assert!(state
        .0
        .check_dispatch_status()
        .unwrap_err()
        .contains("pending"));
    // A post-recording heap edit must fail admission before any writes, and
    // allow the same recording to retry with a repaired descriptor.
    put(
        &tables.heap,
        2,
        bytes_of(&[0x1000u64, 0, 0]).try_into().unwrap(),
    );
    let err = q.try_submit(&[&list.cb]).unwrap_err();
    assert!(err.contains("acceleration structure"), "{err}");
    assert!(output(&out).iter().all(|v| *v == [0xcccccccc; 4]));
    put(
        &tables.heap,
        2,
        bytes_of(&[scene.tlas_va, 0, 0]).try_into().unwrap(),
    );
    q.try_submit(&[&list.cb]).unwrap();
    q.wait_idle();
    state.0.check_dispatch_status().unwrap();
    for (i, &row) in output(&out)[..LANES].iter().enumerate() {
        assert_eq!(row, FIRST.expected(i as u32, 0));
    }
    assert_eq!(output(&out)[LANES], [0xcccccccc; 4]);

    // The final row fits, but the supplied range crosses the allocation.
    // Reject the entire declared range even if this shader would not touch it.
    let mut too_long = dr;
    too_long.CallableShaderTable.SizeInBytes = 257;
    state.bind(&alloc, &mut list, &tables, &out, FIRST).unwrap();
    list.dispatch_rays(&too_long).unwrap();
    list.close().unwrap();
    assert!(q
        .try_submit(&[&list.cb])
        .unwrap_err()
        .contains("callable shader table"));
}

#[test]
#[ignore = "requires Metal 4 ray tracing and native shader policy"]
fn observed_fault_precedes_queue_signals_and_survives_rejection() {
    use d3d12_metal::metal::fence::Fence;
    use std::{
        sync::{mpsc, Mutex},
        time::Duration,
    };

    let alloc = CommandAllocator::new(ListType::Direct).unwrap();
    let mut list = CommandList::new(ListType::Direct).unwrap();
    let q = Queue::new(ListType::Direct, "ordered ray diagnostics").unwrap();
    let scene = scene(&alloc, &mut list);
    let start = Fence::new(0).unwrap();
    let guest = Arc::new(Fence::new(0).unwrap());
    let drained = Fence::new(0).unwrap();
    let faults = Arc::new(Mutex::new(Vec::new()));
    for bad in [false, true] {
        let state = Harness::new(desc(2, 0));
        let mut t = Tables::new(&scene, |n| state.id(n), FIRST.tag);
        if bad {
            t.bytes[24] ^= 0x40;
        }
        let sbt = shared(&t.bytes);
        let out = shared(&[0xcc; 16 * (LANES + 1)]);
        state.bind(&alloc, &mut list, &t, &out, FIRST).unwrap();
        list.dispatch_rays(&Tables::ranges(sbt.gpuAddress()))
            .unwrap();
        list.close().unwrap();
        // Keep another ticket for the same pipeline live. Looking at the
        // aggregate status here would incorrectly reject the good dispatch.
        let spare = CommandAllocator::new(ListType::Direct).unwrap();
        let mut pending = CommandList::new(ListType::Direct).unwrap();
        state.bind(&spare, &mut pending, &t, &out, FIRST).unwrap();
        pending
            .dispatch_rays(&Tables::ranges(sbt.gpuAddress()))
            .unwrap();
        pending.close().unwrap();
        let submit = |list: &mut CommandList,
                      pause: Option<(mpsc::Sender<()>, mpsc::Receiver<()>)>| {
            let mut batch = q.begin_prepare(0);
            q.prepare_list(&mut batch, list, 0);
            let (errors, fence) = (faults.clone(), guest.clone());
            q.try_submit_prepared_with_ray_fault(batch, move |e| {
                errors.lock().unwrap().push(e);
                if let Some((entered, resume)) = pause {
                    let _ = entered.send(());
                    let _ = resume.recv_timeout(Duration::from_secs(10));
                }
                fence.signal_device_removed();
            })
        };
        put(&t.heap, 2, bytes_of(&[0x1000u64, 0, 0]).try_into().unwrap());
        assert!(submit(&mut list, None)
            .unwrap_err()
            .contains("acceleration structure"));
        put(
            &t.heap,
            2,
            bytes_of(&[scene.tlas_va, 0, 0]).try_into().unwrap(),
        );
        let v = if bad { 2 } else { 1 };
        q.wait(&start, v);
        let (report, reported) = mpsc::channel();
        let (ack, acknowledge) = mpsc::channel();
        let result = submit(&mut list, bad.then_some((report, acknowledge))).unwrap();
        q.signal(&guest, v);
        q.signal(&drained, v);
        q.flush_timeline();
        assert_eq!(guest.completed(), v - 1);
        // A normal listener can itself be waiting for later GPU work.
        // Hold it across this submission to detect any ordering cycle.
        let blocker = Fence::new(0).unwrap();
        let (entered, ready) = mpsc::channel();
        let (release, resume) = mpsc::channel();
        blocker.on_completion(
            1,
            Box::new(move || {
                let _ = entered.send(());
                let _ = resume.recv_timeout(Duration::from_secs(15));
            }),
        );
        blocker.signal_cpu(1);
        ready.recv_timeout(Duration::from_secs(5)).unwrap();
        start.signal_cpu(v);
        if bad {
            reported.recv_timeout(Duration::from_secs(5)).unwrap();
            assert!(q.timeline.ev.signaledValue() < result.timeline_value);
            assert_eq!(guest.ev.signaledValue(), v - 1);
            ack.send(()).unwrap();
        }
        assert!(guest.wait_cpu(v, 10_000));
        assert_eq!(guest.completed(), if bad { u64::MAX } else { v });
        assert!(q.timeline.wait_cpu(result.timeline_value, 10_000));
        assert!(drained.wait_cpu(v, 10_000));
        release.send(()).unwrap();
        q.wait_idle();
        spare.reset();
        if bad {
            // A CPU signal that was already in progress at removal can also
            // arrive late. It cannot lower the shared event or its cache.
            guest.signal_cpu(3);
            assert_eq!(guest.completed(), u64::MAX);
        }
        assert_eq!(guest.ev.signaledValue(), guest.completed());
        let errors = faults.lock().unwrap();
        if bad {
            assert_eq!(errors.len(), 1);
            assert!(errors[0].contains("identifier"));
            assert_eq!(state.0.check_dispatch_status().unwrap_err(), errors[0]);
        } else {
            assert!(errors.is_empty());
            state.0.check_dispatch_status().unwrap();
            assert_eq!(output(&out)[0], FIRST.expected(0, 0));
        }
    }
}

#[test]
#[ignore = "requires Metal 4 ray tracing and native shader policy"]
fn null_records_and_checked_dynamic_faults() {
    let alloc = CommandAllocator::new(ListType::Direct).unwrap();
    let mut list = CommandList::new(ListType::Direct).unwrap();
    let scene = scene(&alloc, &mut list);
    let state = Harness::new(desc(2, 0));
    let mut tables = Tables::new(&scene, |n| state.id(n), FIRST.tag);
    tables.bytes[64..96].fill(0);
    tables.bytes[512..544].fill(0);
    let words = state
        .dispatch(
            &alloc,
            &mut list,
            &tables,
            Case { mask: 0, ..FIRST },
            |_| {},
        )
        .unwrap();
    for (i, &word) in words[..LANES].iter().enumerate() {
        assert_eq!(word, [FIRST.tag + i as u32, 0, (-1f32).to_bits(), i as u32]);
    }
    assert_eq!(words[LANES], [0xcccccccc; 4]);

    // Each diagnostic is sticky only on the state responsible for it.
    for (fault, expected) in [
        ("stamp", "identifier"),
        ("role", "identifier"),
        ("short", "local root"),
        ("absent", "shader table bounds"),
        ("wide", "short payload"),
        ("depth", "recursion"),
        ("flags", "ray flags"),
        ("root", "descriptor"),
        ("table", "descriptor"),
        ("stride", "descriptor"),
    ] {
        let state = Harness::new(desc(if fault == "depth" { 1 } else { 2 }, 0));
        let mut t = Tables::new(&scene, |n| state.id(n), FIRST.tag);
        let mut case = FIRST;
        match fault {
            "stamp" => t.bytes[24] ^= 0x40,
            "role" => t.bytes[64..96].copy_from_slice(&state.id("Add")),
            "wide" => t.bytes[512..544].copy_from_slice(&state.id("Wide")),
            "depth" => case.bounce = 1,
            "flags" => case.flags = 3,
            "root" => t.bytes[552..560].copy_from_slice(&0x1000u64.to_le_bytes()),
            "table" => {
                case.call = 1;
                // Points at the last slot. The local range starts one past it.
                t.bytes[616..624].copy_from_slice(&(t.heap.gpu_base + 4 * 24).to_le_bytes());
            }
            "stride" => {
                case.call = 1;
                // Valid address and an integral number of four-byte words.
                // The registered eight-byte view disagrees with the shader.
                let bad = shared(&[0; 8]);
                let mut view = [0u8; 40];
                view[..32].copy_from_slice(bytes_of(&[0u32, 1, 0x1688, 0, 0, 0, 1, 8]));
                put(
                    &t.heap,
                    4,
                    views::srv_entry(Some(&bad.0), Some(&view)).unwrap(),
                );
                t._keep.push(bad);
            }
            _ => {}
        }
        let err = state
            .dispatch(&alloc, &mut list, &t, case, |d| match fault {
                "short" => d.RayGenerationShaderRecord.SizeInBytes = 32,
                "absent" => d.MissShaderTable = VaRangeAndStride::default(),
                _ => {}
            })
            .unwrap_err();
        assert!(err.contains(expected), "{fault}: {err}");
        alloc.reset();
        assert_eq!(state.0.check_dispatch_status().unwrap_err(), err);
    }
    state.0.check_dispatch_status().unwrap();
}

#[test]
#[ignore = "requires Metal 4 ray tracing and native shader policy"]
fn local_buffer_permissions_and_dynamic_extent() {
    let alloc = CommandAllocator::new(ListType::Direct).unwrap();
    let mut list = CommandList::new(ListType::Direct).unwrap();
    let scene = scene(&alloc, &mut list);
    let case = Case {
        call: 1,
        mask: 0,
        ..FIRST
    };
    let uav = resource_flags::ALLOW_UNORDERED_ACCESS;
    let deny = resource_flags::DENY_SHADER_RESOURCE;
    for (store, flags, offset, valid) in [
        (false, 0, 0, true),
        (false, deny, 0, false),
        (true, uav, 0, true),
        (true, 0, 0, false),
        // Only lane zero fits in the last word. The initial address is live.
        (true, uav, 252, false),
    ] {
        let mut d = desc(1, 0);
        let mut params = d.export_local_rs["Mix"].desc().clone();
        params.parameters[1].kind = RootParameterKind::Descriptor(
            RootDescriptorKind::Srv,
            RootDescriptor {
                shader_register: 4,
                register_space: 2,
                flags: 0,
            },
        );
        d.export_local_rs
            .insert("Mix".into(), RootSignature::new_deferred(params));
        let state = Harness::new(d);
        let mut t = Tables::new(&scene, |name| state.id(name), case.tag);
        let buf = shared_with_flags(bytes_of(&[3u32; 64]), flags);
        let arg = if store {
            t.bytes[576..608].copy_from_slice(&state.id("Store"));
            608
        } else {
            616
        };
        t.bytes[arg..arg + 8].copy_from_slice(&(buf.gpuAddress() + offset).to_le_bytes());
        let result = state.dispatch(&alloc, &mut list, &t, case, |_| {});
        // SAFETY: dispatch collected the queue and the shared buffer has 64 words.
        let actual =
            unsafe { std::slice::from_raw_parts(buf.contents().as_ptr().cast::<u32>(), 64) };
        if valid && store {
            result.unwrap();
            for (i, &word) in actual[..LANES].iter().enumerate() {
                assert_eq!(word, case.tag + i as u32 + 17);
            }
            assert_eq!(actual[LANES], 3);
        } else if valid {
            for (lane, &word) in result.unwrap()[..LANES].iter().enumerate() {
                assert_eq!(word, case.expected(lane as u32, 0));
            }
        } else {
            let err = result.unwrap_err();
            assert!(err.contains("descriptor"), "{err}");
            if offset == 0 {
                assert_eq!(actual, [3u32; 64]);
            }
        }
    }
}
