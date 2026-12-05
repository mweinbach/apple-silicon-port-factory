use super::*;

// Every failed batch must leave even its first command unsubmitted.
// Check warning publication independently of the admission error.
fn decline(q: &Queue, p: &Probe, lists: &mut [CommandList], why: &str) {
    for l in lists.iter_mut() {
        l.close().unwrap();
    }
    write(&p.output, &[GUARD; 37]);
    let warnings = WARNINGS.load(Ordering::Relaxed);
    let buffers: Vec<_> = lists.iter().map(|l| &*l.cb).collect();
    let error = q.try_submit(&buffers).unwrap_err();
    assert!(error.contains(why), "{error}");
    assert_eq!(WARNINGS.load(Ordering::Relaxed), warnings);
    assert_eq!(read::<37>(&p.output), [GUARD; 37]);
}

pub(super) fn negatives(q: &Queue, p: &Probe, old: &Resource, new: &Resource, other: &Resource) {
    let read_old = || {
        let mut l = begin(p);
        sample(&mut l, p, 0);
        l
    };
    let handoff = || {
        let mut l = read_old();
        clear(&mut l, new, NEW);
        l
    };
    let reject = |l| decline(q, p, &mut [l], OVERLAP);
    let parent = old.placed_in.as_ref().unwrap();
    let make =
        |desc| Box::new(Resource::new_placed_default(parent, 0, &desc, "rejected target").unwrap());
    let same = make(old.desc);
    let big = make(ResourceDesc {
        Width: 192,
        Height: 128,
        ..new.desc
    });
    assert!(allocation_info(&big.desc).unwrap().0 > 65536);
    let mips = make(ResourceDesc {
        MipLevels: 2,
        ..new.desc
    });
    for dst in [
        &same,
        &big,
        &mips,
        &make(ResourceDesc {
            Format: 34,
            ..new.desc
        }),
        &make(ResourceDesc {
            Flags: resource_flags::ALLOW_RENDER_TARGET,
            ..new.desc
        }),
    ] {
        let mut l = read_old();
        clear(&mut l, dst, NEW);
        reject(l);
    }

    // Each descriptor below normalizes to the same attachment. Its raw
    // arguments cannot certify an exact Texture2D clear.
    for words in [
        [26, 4, 65536, 0, 0, 0],
        [26, 4, 0, 65536, 0, 0],
        [26, 5, 0, 0, 2, 0],
        [26, 2, 0, 0, 0, 0],
    ] {
        let mut l = read_old();
        let view = TargetView::rtv(new, Some(&words)).unwrap();
        unsafe { l.clear_rtv(&view, NEW, &[]).unwrap() };
        reject(l);
    }
    let view = TargetView::rtv(new, None).unwrap();
    let mut unverified = view;
    unverified.invalidate_clear_proof();
    let mut l = read_old();
    unsafe { l.clear_rtv(&unverified, NEW, &[]).unwrap() };
    reject(l);
    for x in [f32::from_bits(1), f32::INFINITY, f32::NAN] {
        let mut l = read_old();
        clear(&mut l, new, [x, 0., 0., 0.]);
        reject(l);
    }
    for right in [0, WIDTH as i32 - 1, WIDTH as i32] {
        let mut l = read_old();
        let rect = Rect {
            left: 0,
            top: 0,
            right,
            bottom: HEIGHT as i32,
        };
        unsafe { l.clear_rtv(&view, NEW, &[rect]).unwrap() };
        reject(l);
    }
    let predicate = buffer(&[0, 0]);
    let mut l = read_old();
    l.set_predication(Some((predicate.gpu_va, 0)));
    clear(&mut l, new, NEW);
    reject(l);

    // An indirect operation or the same owner in a second slot cannot
    // supply the required single direct operand.
    let args = buffer(&[1, 1, 1]);
    let layout = IndirectLayout::new(12, &[(arg::DISPATCH, [0; 3])]).unwrap();
    let mut l = begin(p);
    l.compute_root.set_descriptor(0, p.output.gpu_va).unwrap();
    l.execute_indirect(&layout, 1, args.gpu_va, None, None)
        .unwrap();
    clear(&mut l, new, NEW);
    reject(l);
    let mut l = handoff();
    p.image(6, Some(new), &SRV);
    decline(
        q,
        p,
        std::slice::from_mut(&mut l),
        "overlapping placed allocations in one operation",
    );
    p.image(6, Some(old), &SRV);
    reject(handoff());
    p.image(6, Some(other), &SRV);

    // Full physical spans must match in both directions. A subview of
    // the old allocation and an untracked slot cannot grant a switch.
    for src in [&big, &mips] {
        p.image(2, Some(src), &SRV);
        reject(handoff());
    }
    p.image(2, Some(old), &SRV);
    let loose = DescriptorHeap::new(heap_kind::CBV_SRV_UAV, 7, true, "untracked").unwrap();
    for (i, r) in [(2, old), (6, other)] {
        put(
            &loose,
            i,
            views::srv_entry(Some(r), Some(&desc(&SRV))).unwrap(),
        );
    }
    let mut l = begin(p);
    l.set_descriptor_heaps(loose.gpu_base, p.samplers.gpu_base);
    l.compute_root.set_table(1, loose.gpu_base).unwrap();
    sample(&mut l, p, 0);
    clear(&mut l, new, NEW);
    reject(l);

    // An intervening standalone access consumes reader evidence even
    // when it still names the old owner. An explicit request cannot be
    // silently reversed or redirected. Earlier use in this Execute also
    // disqualifies the destination, even after a legal transfer back.
    let mut l = read_old();
    clear(&mut l, old, OLD);
    clear(&mut l, new, NEW);
    reject(l);
    for (a, b) in [(new, old), (&same, new), (old, &same), (old, other)] {
        let mut l = read_old();
        l.aliasing_barrier(Some(a), Some(b));
        clear(&mut l, new, NEW);
        reject(l);
    }
    let mut l = begin(p);
    clear(&mut l, new, OLD);
    l.aliasing_barrier(Some(new), Some(old));
    clear(&mut l, old, OLD);
    sample(&mut l, p, 0);
    clear(&mut l, new, NEW);
    reject(l);

    // Neither evidence nor grants from a successful compatibility
    // decision can admit a later conflicting access. The last list can
    // reject a provisional decision without leaking a warning.
    let mut l = handoff();
    sample(&mut l, p, 1);
    reject(l);
    let later = probe(old, other);
    let mut stale = begin(&later);
    sample(&mut stale, &later, 0);
    decline(q, p, &mut [handoff(), stale], OVERLAP);
    let unrelated = probe(other, other);
    let mut second = begin(&unrelated);
    sample(&mut second, &unrelated, 0);
    clear(&mut second, new, NEW);
    decline(q, p, &mut [read_old(), second], OVERLAP);

    // The target was alive while encoding. Its weak recording alone
    // cannot authorize Execute after final release.
    let retired = make(new.desc);
    let mut l = read_old();
    clear(&mut l, &retired, NEW);
    retired.retire_native_access();
    decline(q, p, &mut [l], "recorded resource is no longer live");
    eprintln!("declined unsupported views, clears, spans, operations, explicit conflicts, late uses and retirement");
}

#[test]
#[ignore = "requires Metal 4, the reference converter and PORT_SHADER_COMPILER=prefer-native"]
fn mixed_requires_barrier() {
    assert_eq!(env::var("PORT_SHADER_COMPILER").unwrap(), "prefer-native");
    let q = Queue::new(ListType::Direct, "mixed placement").unwrap();
    let heap = parent();
    let old = placed(&heap, 37, 23);
    let new = placed(&heap, WIDTH as u32, HEIGHT as u32);
    let other = image(&q, dim::TEXTURE2D, [2, 1, 1], 1, |_, _, _, _, _| OTHER);
    let p = probe(&old, &other);
    // The shared sampler layout cannot prove packed filtering. Preserve
    // that earlier failure even with a correct explicit barrier.
    for explicit in [false, true] {
        let mut l = begin(&p);
        sample(&mut l, &p, 0);
        if explicit {
            l.aliasing_barrier(Some(&old), Some(&new));
        }
        clear(&mut l, &new, NEW);
        decline(
            &q,
            &p,
            &mut [l],
            "packed texture filtering requires checked native",
        );
    }
    let mut l = begin(&p);
    clear(&mut l, &old, OLD);
    clear(&mut l, &new, NEW);
    decline(&q, &p, &mut [l], OVERLAP);
    let mut l = begin(&p);
    clear(&mut l, &old, OLD);
    l.aliasing_barrier(Some(&old), Some(&new));
    clear(&mut l, &new, NEW);
    let result = buffer(&[GUARD; SIZE]);
    copy(&mut l, &new, &result);
    l.close().unwrap();
    submit(&q, &l);
    assert_eq!(read::<1>(&result), [WORD]);
}
