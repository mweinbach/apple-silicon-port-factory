//! Exercise sparse growth across a real extension. Keep both the last
//! tile and the independently defined peer observable after the guard.
use super::*;
use d3d12_metal::metal::resource::allocation_info;

fn larger(q: &Queue, clear: bool) -> Case {
    let f = Case::sized(q, PAINT, clear, None, LARGER);
    assert!(allocation_info(&f.old.desc).unwrap().0 < allocation_info(&f.new.desc).unwrap().0);
    f
}

fn named(f: &Case, r: &Resource) -> CommandList {
    let mut l = begin(&f.a);
    l.aliasing_barrier(None, Some(r));
    l.close().unwrap();
    l
}

fn sparse(deny: bool) {
    let q = &Queue::new(ListType::Direct, "growing tile").unwrap();
    let other = Queue::new(ListType::Direct, "other placement queue").unwrap();
    let f = larger(q, true);
    let dormant = || placed(f.new.desc, Some(&f.new));
    let untouched = dormant();
    let fresh = dormant();
    let ordered = dormant();
    let prior = named(&f, &ordered);
    q.try_submit(&[&prior.cb]).unwrap();
    q.wait_idle();
    assert_eq!(q.take_submission_error(), None);

    let mut l = f.pair();
    let peer = snapshot(&mut l, &f.peer, 8);
    let mirror = snapshot(&mut l, &f.mirror, 8);
    let result = if deny {
        l.aliasing_barrier(Some(&f.new), Some(&f.old));
        snapshot(&mut l, &f.old, 0x40)
    } else {
        snapshot(&mut l, &f.new, 8)
    };
    l.close().unwrap();
    let before = warnings();
    if !deny {
        // Same base and no published view are insufficient. This live
        // render target lacks a tracked UAV image history.
        let untracked = placed(
            ResourceDesc {
                Format: 16, // RG32_FLOAT has the same texel size.
                ..f.new.desc
            },
            Some(&f.new),
        );
        assert!(
            allocation_info(&untracked.desc).unwrap().0 > allocation_info(&f.old.desc).unwrap().0
        );
        decline(q, &l, "idle history");
        drop(untracked);

        // Inspecting an idle sibling gives no subsequent alias grant.
        let mut next = begin(&f.a);
        next.barrier_list(&[transition(&untouched, 0, 8)]);
        next.clear_uav(&untouched, Some(&desc(&[10, 4])), CLEAR, &[])
            .unwrap();
        next.close().unwrap();
        let error = q.try_submit(&[&l.cb, &next.cb]).unwrap_err();
        assert!(error.contains(MISSING), "{error}");

        // Neither a prior foreign contact nor a later contact in this
        // Execute qualifies an idle alias. Retry after removing just it.
        let foreign = dormant();
        let touch = named(&f, &foreign);
        other.try_submit(&[&touch.cb]).unwrap();
        other.wait_idle();
        assert_eq!(other.take_submission_error(), None);
        decline(q, &l, "idle history");
        drop((touch, foreign));
        let touch = named(&f, &fresh);
        let error = q.try_submit(&[&l.cb, &touch.cb]).unwrap_err();
        assert!(error.contains("idle history"), "{error}");
        let gate = Gate::hold(q);
        q.try_submit(&[&touch.cb]).unwrap();
        decline(q, &l, "pending placement use");
        drop(gate);
        q.wait_idle();
        assert_eq!(q.take_submission_error(), None);
    }

    let gate = Gate::hold(q);
    f.set(if deny { [1; 3] } else { [0; 3] }, &[0]);
    after_feedback(|| q.try_submit(&[&l.cb]).map(|_| ())).unwrap();
    assert_eq!(warnings(), before);
    // Release a dormant generation and create a new one over the same
    // bytes after publication. The physical reservation covers either.
    decline(&other, &named(&f, &ordered), "unordered submission");
    drop((prior, ordered));
    let late = dormant();
    decline(&other, &named(&f, &late), "unordered submission");
    let words = [PEER_ONLY, 0, 2 | (49 << 16)];
    f.set([if deny { 1 } else { 3 }, 1, 1], &words);
    drop(gate);
    q.wait_idle();
    let old = encode_element(10, CLEAR).unwrap().repeat(count(OLD));
    assert_eq!(mirror.read(), old);
    if deny {
        let e = q.take_submission_error().unwrap();
        assert!(
            e.contains("GPU tile check") && e.contains("discard [0, 0, 0], dispatch [0, 0, 0]"),
            "{e}"
        );
        assert_eq!(result.read(), old);
        assert_eq!(peer.read(), peer_bytes());
        assert_eq!(warnings(), before);
        decline(&other, &named(&f, &late), "failed protected placement");
    } else {
        assert_eq!(q.take_submission_error(), None);
        assert_eq!(warnings(), before + 1);
        let (expected, other_bytes) = tile_bytes(LARGER, 0, &words);
        assert!(
            result.read() == expected,
            "growing tile values or discard holes"
        );
        assert_eq!(peer.read(), other_bytes);
        // The successful transfer spent the old invalidation.
        reject(q, f.pair(), "no confirmed ordered invalidation");
        idle_is_not_a_contact(q, &f, &untouched, &expected);
    }
    drop(fresh);
}

fn idle_is_not_a_contact(q: &Queue, f: &Case, idle: &Resource, expected: &[u8]) {
    let clear_old = |before: Option<&Resource>| {
        let mut l = begin(&f.a);
        l.aliasing_barrier(before, Some(&f.old));
        l.barrier_list(&[transition(&f.old, 0x40, 8)]);
        l.clear_uav(&f.old, Some(&desc(&[10, 4])), CLEAR, &[])
            .unwrap();
        l.barrier_list(&[transition(&f.old, 8, 0x40)]);
        execute(q, l);
    };
    // If publication had counted the idle registration as a use, this
    // subsequent confirmed clear could now satisfy the tiled demand.
    clear_old(Some(&f.new));
    f.paint.uav(1, idle);
    let mut l = begin(&f.a);
    l.barrier_list(&[
        transition(&f.args, 0x200, 0x400),
        transition(&f.list, 0x40, 0x400),
    ]);
    f.reader(&mut l);
    l.barrier_list(&[transition(idle, 0, 8)]);
    f.writer(&mut l);
    let got = snapshot(&mut l, idle, 8);
    l.close().unwrap();
    decline(q, &l, NO_WRITE);

    // A named endpoint in the clearing submission is itself a contact.
    // Only a strictly later clear can qualify this actual use.
    let mut init = begin(&f.a);
    init.aliasing_barrier(Some(&f.old), Some(idle));
    init.barrier_list(&[transition(idle, 0, 8)]);
    init.clear_uav(idle, Some(&desc(&[10, 4])), CLEAR, &[])
        .unwrap();
    init.barrier_list(&[transition(idle, 8, 0)]);
    execute(q, init);
    clear_old(Some(idle));
    decline(q, &l, NO_WRITE);
    clear_old(None);
    after_feedback(|| q.try_submit(&[&l.cb]).map(|_| ())).unwrap();
    q.wait_idle();
    assert_eq!(q.take_submission_error(), None);
    assert!(got.read() == expected);
}

pub(super) fn run(q: &Queue) {
    let f = larger(q, false);
    reject(q, f.pair(), "no confirmed ordered invalidation");
    sparse(false);
    sparse(true);
}
