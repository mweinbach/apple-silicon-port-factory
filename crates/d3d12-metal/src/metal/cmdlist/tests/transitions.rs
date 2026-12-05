use super::super::transitions::TransitionHistory;
use super::*;
use std::sync::atomic::Ordering::Relaxed;

// The history uses resource identities only. Check exactly which extra
// dependencies reach the Metal planner independently of GPU scheduling.
fn extra(h: &mut TransitionHistory, r: usize, from: u32, to: u32) -> Vec<(u32, u32)> {
    h.transition(r, from, to, false);
    let mut out = h
        .edges
        .drain(..)
        .map(|edge| match edge {
            Barrier::Transition(id, a, b) if id == r => (a, b),
            other => panic!("unexpected dependency {other:?}"),
        })
        .collect::<Vec<_>>();
    out.sort_unstable();
    out
}

#[test]
fn forwards_only_new_conflicting_destinations() {
    let mut h = TransitionHistory::default();
    let both = STATE_NON_PIXEL_SRV | STATE_PIXEL_SRV;
    assert!(extra(&mut h, 1, STATE_UAV, STATE_PIXEL_SRV).is_empty());
    assert!(extra(&mut h, 2, STATE_PIXEL_SRV, STATE_COPY_SOURCE).is_empty());
    assert_eq!(
        extra(&mut h, 1, STATE_PIXEL_SRV, both),
        [(STATE_UAV, STATE_NON_PIXEL_SRV)]
    );
    assert_eq!(
        extra(&mut h, 1, both, STATE_COPY_SOURCE),
        [(STATE_UAV, STATE_COPY_SOURCE)]
    );
    assert!(extra(&mut h, 1, STATE_COPY_SOURCE, STATE_PIXEL_SRV).is_empty());
    // Returning to UAV conflicts with the earlier write and the intervening
    // reads. The real transition already supplies the pixel read.
    assert_eq!(
        extra(&mut h, 1, STATE_PIXEL_SRV, STATE_UAV),
        [
            (STATE_UAV, STATE_UAV),
            (both, STATE_UAV),
            (STATE_COPY_SOURCE, STATE_UAV),
        ]
    );
}

#[test]
fn keeps_distinct_subresource_sources_and_unknown_resources() {
    let mut h = TransitionHistory::default();
    // Two subresources left different write states. Ordinary transitions
    // no longer have their indices here, so either could feed the next use.
    assert!(extra(&mut h, 1, STATE_RENDER_TARGET, STATE_PIXEL_SRV).is_empty());
    assert_eq!(
        extra(&mut h, 1, STATE_UAV, STATE_NON_PIXEL_SRV),
        [(STATE_RENDER_TARGET, STATE_NON_PIXEL_SRV)]
    );
    assert_eq!(
        extra(&mut h, 0, STATE_PIXEL_SRV, STATE_COPY_SOURCE),
        [
            (STATE_RENDER_TARGET, STATE_COPY_SOURCE),
            (STATE_UAV, STATE_COPY_SOURCE),
        ]
    );
    // A wait for one resource cannot retire the possible read on another.
    for r in [2, 3] {
        assert_eq!(
            extra(&mut h, r, STATE_COPY_SOURCE, STATE_COPY_DEST),
            [(STATE_PIXEL_SRV, STATE_COPY_DEST)]
        );
    }
    h.clear();
    assert!(extra(&mut h, 1, STATE_COPY_SOURCE, STATE_COPY_DEST).is_empty());
    assert_eq!(
        extra(&mut h, 1, STATE_COPY_DEST, STATE_COMMON),
        [(STATE_COPY_SOURCE, STATE_COMMON)]
    );
    assert!(extra(&mut h, 1, STATE_COMMON, STATE_UAV).is_empty());
}

fn id(r: &Resource) -> usize {
    r as *const Resource as usize
}

fn transition(r: &Resource, from: u32, to: u32) -> Barrier {
    Barrier::Transition(id(r), from, to)
}

fn begin(a: &CommandAllocator) -> CommandList {
    let mut l = CommandList::new(ListType::Direct).unwrap();
    l.begin(a).unwrap();
    l
}

fn fill(l: &mut CommandList, dst: &Resource, value: u32) {
    let mut raw = [0; 40];
    raw[0..4].copy_from_slice(&39u32.to_le_bytes()); // R32_TYPELESS
    raw[4..8].copy_from_slice(&1u32.to_le_bytes()); // BUFFER
    raw[16..20].copy_from_slice(&(dst.desc.Width as u32 / 4).to_le_bytes());
    raw[32..36].copy_from_slice(&1u32.to_le_bytes()); // RAW
    l.clear_uav(dst, Some(&raw), ClearValue::Uint([value; 4]), &[])
        .unwrap();
}

#[test]
fn unused_read_state_across_lists() {
    if crate::metal::device().is_none() {
        return;
    }
    let _guard = gpu_stats_lock();
    let q = Queue::new(ListType::Direct, "chained transition lists").unwrap();
    let a = CommandAllocator::new(ListType::Direct).unwrap();
    const BYTES: u64 = 1024 * 1024;

    // In submission order the middle list can register the lost Dispatch
    // stage with the narrowing guard. If a consumer already omitted it, the
    // middle list needs its own producer wait and must survive coalescing.
    let targets = [true, false].map(|first| {
        (
            first,
            test_buffer(
                BYTES,
                heap_type::DEFAULT,
                resource_flags::ALLOW_UNORDERED_ACCESS,
            ),
        )
    });
    for (consumer_first, dst) in &targets {
        let rb = test_buffer(BYTES, heap_type::READBACK, 0);
        let mut write = begin(&a);
        fill(&mut write, dst, 0x3141_5926);
        write.barrier_list(&[transition(dst, STATE_UAV, STATE_NON_PIXEL_SRV)]);
        write.close().unwrap();

        let read = || {
            let mut l = begin(&a);
            l.barrier_list(&[transition(dst, STATE_PIXEL_SRV, STATE_COPY_SOURCE)]);
            l.copy_buffer(&rb, 0, dst, 0, BYTES).unwrap();
            let waited = l.bar.enc_sync_after.contains(MTLStages::Dispatch);
            l.close().unwrap();
            (l, waited)
        };
        let early = consumer_first.then(read);
        let mut middle = begin(&a);
        middle.barrier_list(&[transition(dst, STATE_NON_PIXEL_SRV, STATE_PIXEL_SRV)]);
        middle.close().unwrap();
        let (mut copy, waited) = early.unwrap_or_else(read);
        let publish = middle.has_gpu_work_recorded();

        let include_middle =
            middle.has_commands() && (publish || !crate::metal::queue::submit_coalesce());
        let sent = q
            .try_execute_command_lists(&mut [&mut write, &mut middle, &mut copy])
            .unwrap();
        assert_eq!(sent.submitted_cbs, 2 + usize::from(include_middle));
        q.wait_idle();
        assert_eq!(q.take_submission_error(), None);
        let bad = buf_words(&rb, BYTES as usize / 4)
            .into_iter()
            .filter(|&x| x != 0x3141_5926)
            .count();
        eprintln!("consumer_first={consumer_first} waited={waited} publish={publish} submitted={} bad={bad}", sent.submitted_cbs);
        assert_eq!(
            bad, 0,
            "consumer_first={consumer_first} waited={waited} publish={publish}"
        );
        assert!(
            waited || publish,
            "missing Dispatch -> Blit dependency, consumer_first={consumer_first}"
        );
    }
}

#[test]
fn trailing_barrier_covers_open_and_prior_dispatches() {
    if crate::metal::device().is_none() {
        return;
    }
    let _guard = gpu_stats_lock();
    let q = Queue::new(ListType::Direct, "open and prior dispatch").unwrap();
    let a = CommandAllocator::new(ListType::Direct).unwrap();
    const BYTES: u64 = 1024 * 1024;
    let targets = [0x1254_7831, 0x4567_89ab].map(|value| {
        (
            value,
            test_buffer(
                BYTES,
                heap_type::DEFAULT,
                resource_flags::ALLOW_UNORDERED_ACCESS,
            ),
            test_buffer(BYTES, heap_type::READBACK, 0),
        )
    });
    let mut read = begin(&a);
    for (_, dst, rb) in &targets {
        read.barrier_list(&[transition(dst, STATE_PIXEL_SRV, STATE_COPY_SOURCE)]);
        read.copy_buffer(rb, 0, dst, 0, BYTES).unwrap();
    }
    read.close().unwrap();

    let mut write = begin(&a);
    fill(&mut write, &targets[0].1, targets[0].0);
    write.end_encoder();
    fill(&mut write, &targets[1].1, targets[1].0);
    for (_, dst, _) in &targets {
        write.barrier_list(&[transition(dst, STATE_UAV, STATE_PIXEL_SRV)]);
    }
    // Both dispatches precede this cut. A queue consumer wait recorded in
    // the open encoder would exclude its own dispatch.
    write.close().unwrap();
    q.try_execute_command_lists(&mut [&mut write, &mut read])
        .unwrap();
    q.wait_idle();
    assert_eq!(q.take_submission_error(), None);
    for (expected, _, rb) in &targets {
        let bad = buf_words(rb, BYTES as usize / 4)
            .into_iter()
            .filter(|x| x != expected)
            .count();
        assert_eq!(bad, 0, "expected {expected:#x}");
    }
}

#[test]
fn disjoint_copy_preserves_wait_and_read_before_overwrite() {
    if crate::metal::device().is_none() {
        return;
    }
    let _guard = gpu_stats_lock();
    let q = Queue::new(ListType::Direct, "transition scope").unwrap();
    let a = CommandAllocator::new(ListType::Direct).unwrap();
    const BYTES: u64 = 64 * 1024;
    let input = test_buffer(BYTES * 2, heap_type::UPLOAD, 0);
    unsafe {
        let p = input.cpu_ptr().unwrap();
        p.write_bytes(0x57, BYTES as usize);
        p.add(BYTES as usize).write_bytes(0xb2, BYTES as usize);
    }
    let dst = test_buffer(BYTES, heap_type::DEFAULT, 0);
    let other = test_buffer(BYTES, heap_type::READBACK, 0);
    let first = test_buffer(BYTES, heap_type::READBACK, 0);
    let last = test_buffer(BYTES, heap_type::READBACK, 0);
    let mut l = begin(&a);
    l.copy_buffer(&dst, 0, &input, 0, BYTES).unwrap();
    let tr = |s, t| transition(&dst, s, t);
    l.barrier_list(&[
        tr(STATE_COPY_DEST, STATE_PIXEL_SRV),
        tr(STATE_PIXEL_SRV, STATE_COPY_SOURCE),
    ]);
    let before = stats::c::enc_barrier.load(Relaxed);
    l.copy_buffer(&other, 0, &input, BYTES, BYTES).unwrap();
    let disjoint = stats::c::enc_barrier.load(Relaxed) - before;
    l.copy_buffer(&first, 0, &dst, 0, BYTES).unwrap();
    let read = stats::c::enc_barrier.load(Relaxed) - before;
    l.barrier_list(&[tr(STATE_COPY_SOURCE, STATE_NON_PIXEL_SRV)]);
    l.barrier_list(&[tr(STATE_NON_PIXEL_SRV, STATE_COPY_DEST)]);
    l.copy_buffer(&dst, 0, &input, BYTES, BYTES).unwrap();
    let overwrite = stats::c::enc_barrier.load(Relaxed) - before;
    if barrier_masks() && !legacy_barriers() {
        assert_eq!([disjoint, read, overwrite], [0, 1, 2]);
    }
    l.barrier_list(&[tr(STATE_COPY_DEST, STATE_COPY_SOURCE)]);
    l.copy_buffer(&last, 0, &dst, 0, BYTES).unwrap();
    l.close().unwrap();
    q.try_submit(&[&l.cb]).unwrap();
    q.wait_idle();
    assert_eq!(q.take_submission_error(), None);
    for (r, value) in [
        (&other, 0xb2b2_b2b2),
        (&first, 0x5757_5757),
        (&last, 0xb2b2_b2b2),
    ] {
        assert!(buf_words(r, BYTES as usize / 4).iter().all(|&x| x == value));
    }
}

#[test]
fn fragment_clear_reaches_compute_after_idle_pixel_state() {
    use crate::metal::descriptor::{heap_kind, DescriptorHeap};
    use crate::metal::views;
    if crate::metal::device().is_none() || !dxil_metal::converter_available() {
        return;
    }

    let _guard = gpu_stats_lock();
    let q = Queue::new(ListType::Direct, "clear to compute").unwrap();
    let a = CommandAllocator::new(ListType::Direct).unwrap();
    let (rs, pso) = sample_pipeline("clear to compute");
    for tight in [false, true] {
        for cuts in 0..=2 {
            let list = || {
                let mut l = CommandList::new(ListType::Direct).unwrap();
                l.opts.opt_list_barrier_tight = tight;
                l.begin(&a).unwrap();
                l
            };
            // No shader-write usage. The deferred clear must store the
            // render attachment before the compute shader can sample it.
            let tex = test_texture(1024, 512, 2, resource_flags::ALLOW_RENDER_TARGET);
            let view = TargetView::rtv(&tex, None).unwrap();
            let out = test_buffer(
                STATIC_SAMPLERS_OUTPUT_BYTES,
                heap_type::DEFAULT,
                resource_flags::ALLOW_UNORDERED_ACCESS,
            );
            let rb = test_buffer(STATIC_SAMPLERS_OUTPUT_BYTES, heap_type::READBACK, 0);
            for r in [&tex, &out, &rb] {
                r.register_ptr();
            }
            let heap = DescriptorHeap::new(heap_kind::CBV_SRV_UAV, 1, true, "clear SRV").unwrap();
            let srv = views::srv_entry(Some(&tex), None).unwrap();
            unsafe {
                std::ptr::copy_nonoverlapping(srv.as_ptr(), heap.cpu_base as *mut u8, srv.len())
            };

            let color = [
                0.25,
                0.5 + cuts as f32,
                if tight { 0.75 } else { 0.125 },
                1.0,
            ];
            let mut lists = vec![list()];
            let l = lists.last_mut().unwrap();
            unsafe { l.clear_rtv(&view, color, &[]).unwrap() };
            l.barrier_list(&[transition(&tex, STATE_RENDER_TARGET, STATE_PIXEL_SRV)]);
            if cuts >= 1 {
                l.close().unwrap();
                lists.push(list());
            }
            let l = lists.last_mut().unwrap();
            l.barrier_list(&[transition(&tex, STATE_PIXEL_SRV, STATE_NON_PIXEL_SRV)]);
            if cuts >= 2 {
                l.close().unwrap();
                lists.push(list());
            }
            let l = lists.last_mut().unwrap();
            l.set_descriptor_heaps(heap.gpu_base, 0);
            l.compute_root.set_root_signature(rs.clone()).unwrap();
            l.compute_root.set_table(0, heap.gpu_base).unwrap();
            l.compute_root.set_descriptor(1, out.gpu_va).unwrap();
            l.set_compute_pipeline(pso.clone());
            l.dispatch(1, 1, 1).unwrap();
            let waited = l.bar.enc_sync_after.contains(MTLStages::Fragment);
            // Consume the pending queue masks with a disjoint copy, then
            // switch encoders. The next copy still needs the open dispatch.
            let unrelated = test_buffer(4, heap_type::UPLOAD, 0);
            unsafe { unrelated.cpu_ptr().unwrap().write_bytes(0x65, 4) };
            let scratch = test_buffer(4, heap_type::READBACK, 0);
            l.barrier_list(&[transition(&out, STATE_UAV, STATE_PIXEL_SRV)]);
            l.barrier_list(&[transition(&out, STATE_PIXEL_SRV, STATE_COPY_SOURCE)]);
            let before = stats::c::enc_barrier.load(Relaxed);
            l.copy_buffer(&scratch, 0, &unrelated, 0, 4).unwrap();
            let intra = stats::c::enc_barrier.load(Relaxed) != before;
            l.end_encoder();
            l.copy_buffer(&rb, 0, &out, 0, STATIC_SAMPLERS_OUTPUT_BYTES)
                .unwrap();
            let after = l.bar.enc_cur_sync[STAGE_BLIT].gen[STAGE_DISPATCH];
            let issued = l.bar.stage_gen[STAGE_DISPATCH];
            eprintln!(
                "pass tight={tight} cuts={cuts} intra={intra} seen={after} required={issued}"
            );
            assert!(
                issued > 0 && after >= issued,
                "lost store at encoder boundary"
            );
            let tight_active = l.list_barrier_tight_active();
            l.close().unwrap();
            for l in &mut lists {
                q.try_execute_command_lists(&mut [l]).unwrap();
            }
            q.wait_idle();
            assert_eq!(q.take_submission_error(), None);
            assert_eq!(buf_words(&scratch, 1), [0x6565_6565]);
            for pixel in buf_words(&rb, STATIC_SAMPLERS_OUTPUT_BYTES as usize / 4).chunks_exact(4) {
                assert_eq!(
                    pixel,
                    color.map(f32::to_bits),
                    "tight={tight} cuts={cuts} waited={waited}"
                );
            }
            if tight_active && cuts == 1 {
                assert!(waited, "the initial tight compute wait omits Fragment");
            }
            if tight_active && cuts == 2 {
                assert!(
                    lists[1].has_gpu_work_recorded(),
                    "the middle list must publish Fragment -> Dispatch"
                );
            }
        }
    }
}

#[test]
fn copy_waits_for_the_stage_that_encoded_a_clear() {
    if crate::metal::device().is_none() {
        return;
    }
    let _guard = gpu_stats_lock();
    let q = Queue::new(ListType::Direct, "clear stage").unwrap();
    let a = CommandAllocator::new(ListType::Direct).unwrap();
    let fp = PlacedFootprint {
        offset: 0,
        format: R32_FLOAT,
        width: 512,
        height: 512,
        depth: 1,
        row_pitch: 2048,
        _pad: 0,
    };
    let image = || {
        test_texture(
            512,
            512,
            R32_FLOAT,
            resource_flags::ALLOW_RENDER_TARGET | resource_flags::ALLOW_UNORDERED_ACCESS,
        )
    };
    for (state, stage, bits) in [
        (
            STATE_RENDER_TARGET,
            if legacy_barriers() {
                MTLStages::Fragment
            } else {
                MTLStages::Dispatch
            },
            0.75f32.to_bits(),
        ),
        // ClearUnorderedAccessViewUint writes channel bits. This payload
        // selects the raw copy path. No floating-point operation reads it.
        (STATE_UAV, MTLStages::Blit, 0x7fc1_2345),
    ] {
        let (src, dst) = (image(), image());
        let rb = test_buffer(512 * 2048, heap_type::READBACK, 0);
        let mut read = begin(&a);
        read.barrier_list(&[
            transition(&src, STATE_PIXEL_SRV, STATE_COPY_SOURCE),
            transition(&dst, STATE_PIXEL_SRV, STATE_COPY_DEST),
        ]);
        read.copy_resource(&dst, &src).unwrap();
        let waited = read.bar.enc_sync_after.contains(stage);
        read.barrier_list(&[transition(&dst, STATE_COPY_DEST, STATE_COPY_SOURCE)]);
        read.copy_texture_region(
            CopyLoc::Footprint(&rb, fp),
            [0; 3],
            CopyLoc::Subresource(&dst, 0),
            None,
        )
        .unwrap();
        read.close().unwrap();

        let mut write = begin(&a);
        if state == STATE_RENDER_TARGET {
            let view = TargetView::rtv(&src, None).unwrap();
            unsafe {
                write
                    .clear_rtv(&view, [f32::from_bits(bits); 4], &[])
                    .unwrap()
            };
            assert_eq!(
                write.clears.pending_clears.len(),
                usize::from(!legacy_barriers())
            );
        } else {
            write
                .clear_uav(&src, None, ClearValue::Uint([bits; 4]), &[])
                .unwrap();
        }
        write.barrier_list(&[transition(&src, state, STATE_PIXEL_SRV)]);
        assert!(
            write.bar.enc_ran_stages.contains(stage)
                || STAGE_BITS
                    .iter()
                    .enumerate()
                    .any(|(i, &s)| s == stage && write.bar.stage_gen[i] != 0)
        );
        let carried = write
            .bar
            .trail_narrow_items
            .iter()
            .any(|&(r, lost, _, _)| r == id(&src) && lost.contains(stage));
        write.close().unwrap();
        q.try_execute_command_lists(&mut [&mut write, &mut read])
            .unwrap();
        q.wait_idle();
        assert_eq!(q.take_submission_error(), None);
        let bad = buf_words(&rb, 512 * 512)
            .into_iter()
            .filter(|&x| x != bits)
            .count();
        eprintln!("clear stage={stage:?} waited={waited} carried={carried} bad={bad}");
        assert_eq!(bad, 0);
        assert!(waited || carried);
    }
}
