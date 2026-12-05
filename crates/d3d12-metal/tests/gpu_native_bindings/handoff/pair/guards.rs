//! Negative controls distinguish a rejected admission, an accepted pair
//! with a failed GPU report, and two independent mandatory-empty reports.
use super::*;
use d3d12_metal::{metal::heap::Heap, types::HeapDesc};

pub(super) fn named(f: &Case, r: &Resource) -> CommandList {
    let mut l = begin(&f.a);
    l.aliasing_barrier(None, Some(r));
    l.close().unwrap();
    l
}

pub(super) fn tail(f: &Case) -> Resource {
    let a = allocation_info(&f.old.desc).unwrap().0;
    let b = allocation_info(&f.new.desc).unwrap().0;
    let tiny = image(10, [1; 3], RT | UAV);
    let offset = a.max(b) - allocation_info(&tiny).unwrap().0;
    assert!(offset >= a.min(b));
    if a > b {
        assert!(offset > b, "leave a gap before the predecessor's last page");
    }
    Resource::new_placed_default(
        f.new.placed_in.as_ref().unwrap(),
        offset,
        &tiny,
        "last page of the larger allocation",
    )
    .unwrap()
}

fn placed_buffer(d: &ResourceDesc) -> Box<Resource> {
    let heap = Arc::new(
        Heap::new(
            &HeapDesc {
                SizeInBytes: allocation_info(d).unwrap().0.max(65536),
                Properties: HeapProperties {
                    Type: heap_type::DEFAULT,
                    ..Default::default()
                },
                ..Default::default()
            },
            "placed pair input",
        )
        .unwrap(),
    );
    Box::new(Resource::new_placed_default(&heap, 0, d, "placed pair input").unwrap())
}

fn protected(shrink: bool) {
    let q = &Queue::new(ListType::Direct, "joined protection").unwrap();
    let other = &Queue::new(ListType::Direct, "overlap probes").unwrap();
    let mut p = if shrink {
        Pair::with_sizes(q, WIDE, NEW, true)
    } else {
        Pair::new(q, LARGER, true)
    };
    p.f.args = placed_buffer(&p.f.args.desc);
    p.f.list = placed_buffer(&p.f.list.desc);
    list(&p.writer, &p.f.list, CAP);
    let idle = placed(
        if shrink {
            image(10, OLD, RT | UAV)
        } else {
            p.f.new.desc
        },
        Some(&p.f.new),
    );
    let prior = named(&p.f, &idle);
    q.try_submit(&[&prior.cb]).unwrap();
    q.wait_idle();
    let mut l = p.record(None);
    let color = snapshot(&mut l, &p.color, 8);
    l.close().unwrap();
    let gate = Gate::hold(q);
    let before = warnings();
    q.try_submit(&[&l.cb]).unwrap();
    // Allocate the tail alias only after publication. It overlaps none
    // of the smaller placement. Both complete spans must be reserved.
    let late = tail(&p.f);
    for r in [
        &late,
        &*idle,
        &*p.f.old,
        &*p.f.new,
        &*p.f.mirror,
        &*p.f.args,
        &*p.f.list,
        &*p.f.peer,
        &*p.color,
    ] {
        decline(other, &named(&p.f, r), "unordered submission");
    }
    let probe = named(&p.f, &late);
    assert_eq!(warnings(), before);
    // Drop the guest handles and the recording. The committed upload
    // sources used by unrelated ordinary copies stay alive on their own.
    drop((l, prior, idle));
    let _upload = p.f.release_bindings();
    drop((p.writer, p.reader, p.color, p.sampler, p.next, p.words));
    drop(gate);
    q.wait_idle();
    assert_eq!(q.take_submission_error(), None);
    assert_eq!(warnings(), before + 1);
    assert_eq!(color.read()[..8], pixel(ClearValue::Float([0.75; 4])));
    other.try_submit(&[&probe.cb]).unwrap();
    other.wait_idle();
    assert_eq!(other.take_submission_error(), None);
}

// A later positive report cannot rescue a conditional decision that was
// already needed while walking the suffix. Each restriction below must
// still admit two legal zeros. Include a different list and a real grant.
#[derive(Clone, Copy, Debug)]
enum Restriction {
    NoWrite,
    LateContact,
    OldAgain,
    NamedTarget,
    InputGrant,
    DifferentReader,
    LaterAlias,
    Tail,
    IdleUnknown,
    PendingRetired,
    Unordered,
    Gap,
    NamedOld,
    NamedTail,
    EmptyLater,
    ReleasedSibling,
    EquivalentSibling,
    ForeignSibling,
    PendingSibling,
    PendingPeer,
}

fn restricted(why: Restriction, work: bool, prior: [u32; 3], size: [u32; 3]) {
    let q = &Queue::new(ListType::Direct, "independent checks").unwrap();
    let other = &Queue::new(ListType::Direct, "earlier contacts").unwrap();
    let p = Pair::with_sizes(q, prior, size, !matches!(why, Restriction::NoWrite));
    let f = &p.f;
    let mut earlier = None;
    let mut later = None;
    let mut extra = None;
    let mut gate = None;
    let allocator = CommandAllocator::new(ListType::Direct).unwrap();
    let mut l = begin(&allocator);
    match why {
        Restriction::LateContact | Restriction::Unordered => {
            let prior = named(f, &f.new);
            let prior_queue = if matches!(why, Restriction::Unordered) {
                other
            } else {
                q
            };
            prior_queue.try_submit(&[&prior.cb]).unwrap();
            prior_queue.wait_idle();
            assert_eq!(prior_queue.take_submission_error(), None);
        }
        Restriction::InputGrant => {
            let alias = placed(p.color.desc, Some(&p.color));
            // Under the empty contract this real grant survives. A
            // consumer write would spend it and break the later access.
            clear(&mut l, &p.color, SEED);
            l.aliasing_barrier(Some(&p.color), Some(&alias));
            extra = Some(alias);
        }
        Restriction::DifferentReader => {
            let alias = placed(f.new.desc, Some(&f.new));
            p.reader.srv(1, &alias);
            extra = Some(alias);
        }
        Restriction::Tail => extra = Some(Box::new(tail(f))),
        Restriction::IdleUnknown => {
            extra = Some(placed(
                ResourceDesc {
                    Format: 16,
                    ..f.new.desc
                },
                Some(&f.new),
            ))
        }
        Restriction::PendingRetired => {
            let alias = tail(f);
            let touching = named(f, &alias);
            gate = Some(Gate::hold(q));
            q.try_submit(&[&touching.cb]).unwrap();
            earlier = Some(touching);
            drop(alias);
        }
        Restriction::PendingPeer => {
            // A named endpoint in an unordered pending batch needs
            // protection even when it touches only a side output.
            let touch = named(f, &f.peer);
            gate = Some(Gate::hold(other));
            other.try_submit(&[&touch.cb]).unwrap();
            earlier = Some(touch);
        }
        Restriction::ForeignSibling | Restriction::PendingSibling => {
            let alias = placed(image(10, OLD, RT | UAV), Some(&f.old));
            let touch = named(f, &alias);
            if matches!(why, Restriction::PendingSibling) {
                gate = Some(Gate::hold(q));
                q.try_submit(&[&touch.cb]).unwrap();
            } else {
                other.try_submit(&[&touch.cb]).unwrap();
                other.wait_idle();
                assert_eq!(other.take_submission_error(), None);
            }
            earlier = Some(touch);
            extra = Some(alias);
        }
        _ => (),
    }
    p.start(&mut l, None);
    if matches!(why, Restriction::Gap) {
        // The same descriptors and two conflicts separated by a real
        // unrelated access do not constitute an adjacent pair.
        clear(&mut l, &p.color, SEED);
    }
    p.dispatch(&mut l, &p.reader, &p.next);
    let old = match why {
        Restriction::OldAgain => Some(snapshot(&mut l, &f.old, 0x40)),
        Restriction::NamedTarget => {
            later = Some(named(f, &f.new));
            None
        }
        Restriction::NamedOld => {
            later = Some(named(f, &f.old));
            None
        }
        Restriction::NamedTail => {
            let alias = Box::new(tail(f));
            later = Some(named(f, &alias));
            extra = Some(alias);
            None
        }
        Restriction::EmptyLater => {
            // The old read is only possible, even in the later list.
            // A CPU guess about either argument cannot retire its span.
            write(&f.prior, &[0, 1, 1]);
            let mut next = begin(&f.a);
            next.barrier_list(&[transition(&f.mirror, 0x40, 8)]);
            f.reader(&mut next);
            next.close().unwrap();
            later = Some(next);
            None
        }
        Restriction::InputGrant => {
            clear(&mut l, extra.as_ref().unwrap(), CLEAR);
            None
        }
        Restriction::LaterAlias => {
            // Only the empty walk can make this the first contact.
            let alias = placed(p.color.desc, Some(&p.color));
            let mut next = begin(&f.a);
            clear(&mut next, &alias, CLEAR);
            next.close().unwrap();
            later = Some(next);
            extra = Some(alias);
            None
        }
        _ => None,
    };
    let peer = snapshot(&mut l, &f.peer, 8);
    l.close().unwrap();
    // Change only the live registrations after recording. A released
    // API owner can still have its physical backing and registry entry.
    match why {
        Restriction::ReleasedSibling => {
            let alias = placed(image(10, OLD, RT | UAV), Some(&f.old));
            alias.retire_native_access();
            extra = Some(alias);
        }
        Restriction::EquivalentSibling => extra = Some(placed(f.new.desc, Some(&f.new))),
        _ => (),
    }
    p.set(if work { [1; 3] } else { [0, 5, 1] }, &[0], [3, 0, 1]);
    let before = warnings();
    let mut cbs = vec![&*l.cb];
    if let Some(next) = &later {
        cbs.push(&*next.cb);
    }
    q.try_submit(&cbs).unwrap();
    drop(gate);
    other.wait_idle();
    assert_eq!(other.take_submission_error(), None);
    q.wait_idle();
    let error = q.take_submission_error();
    if work {
        let e = error.expect("unsafe positive path must stay closed");
        assert!(
            e.contains("Required an empty GPU dispatch")
                && e.contains("observed [1, 1, 1], launch [0, 0, 0]"),
            "{why:?}: {e}"
        );
        let reason = match why {
            Restriction::NamedOld | Restriction::EmptyLater => "later contact",
            Restriction::NamedTail => "another placement already contacted",
            Restriction::ReleasedSibling => "no longer live",
            Restriction::EquivalentSibling => "equivalent placement",
            Restriction::ForeignSibling => "idle history",
            Restriction::PendingSibling => "pending placement use",
            Restriction::PendingPeer => "unordered submission",
            Restriction::PendingRetired if prior == WIDE => "retired placement",
            Restriction::Tail if prior == WIDE => "protected gather range",
            _ => "Required an empty GPU dispatch",
        };
        assert!(e.contains(reason), "{why:?}: {e}");
        assert_eq!(warnings(), before);
    } else {
        assert_eq!(error, None, "{why:?}");
        let messages = WARNINGS.lock().unwrap();
        assert_eq!(messages.len(), before + 2, "{why:?}");
        assert!(messages[before..]
            .iter()
            .all(|m| m.contains("No shader access, initialization or alias transfer")));
    }
    check_equal(&peer.read(), &peer_bytes());
    if let Some(t) = old {
        check_equal(&t.read(), &pixel(CLEAR).repeat(count(prior)));
    }
    drop((extra, earlier));
}

fn repaired(q: &Queue) {
    let p = Pair::new(q, SMALL, true);
    let f = &p.f;
    let dead = placed(f.new.desc, None);
    p.writer.uav(2, &dead);
    p.reader.srv(1, &dead);
    let mut l = p.record(None);
    l.close().unwrap();
    drop(dead);
    let before = q.last_submitted();
    let error = q.try_submit(&[&l.cb]).unwrap_err();
    assert!(error.contains("native descriptor admission"), "{error}");
    assert_eq!(q.last_submitted(), before);
    // The final UAV and SRV must be the identical live generation.
    p.writer.uav(2, &f.new);
    let stale = placed(f.new.desc, Some(&f.new));
    p.reader.srv(1, &stale);
    p.set([1; 3], &[0], [1; 3]);
    // Reject an unbarriered switch in a later list and retry the very
    // same recording. No stale pointer or result may survive the retry.
    let mut bad = begin(&f.a);
    clear(&mut bad, &f.old, CLEAR);
    clear(&mut bad, &f.new, CLEAR);
    bad.close().unwrap();
    let n = warnings();
    let e = q.try_submit(&[&l.cb, &bad.cb]).unwrap_err();
    assert!(e.contains(MISSING), "{e}");
    assert_eq!(q.last_submitted(), before);
    assert_eq!(warnings(), n);
    p.reader.srv(1, &f.new);
    q.try_submit(&[&l.cb]).unwrap();
    q.wait_idle();
    assert_eq!(q.take_submission_error(), None);
    assert_eq!(warnings(), n + 1);
    check_equal(
        &p.read(q, true)[0][..8],
        &pixel(ClearValue::Float([0.25; 4])),
    );
}

// The unrelated mandatory transfer fails its final history check after
// publication has had the opportunity to install the two roles. Repair the
// same recording to ordinary use. A stale role would discard the fill.
fn retry_after_publication_check(q: &Queue) {
    let p = Pair::new(q, SMALL, true);
    let bad = Case::new(q, PAINT, false);
    let mut first = p.record(None);
    let mut second = bad.pair();
    first.close().unwrap();
    second.close().unwrap();
    let n = warnings();
    let last = q.last_submitted();
    let e = q.try_submit(&[&first.cb, &second.cb]).unwrap_err();
    assert!(e.contains(NO_WRITE), "{e}");
    assert_eq!(q.last_submitted(), last);
    assert_eq!(warnings(), n);
    let fresh = placed(p.f.new.desc, None);
    let mut init = begin(&p.f.a);
    initialize(&mut init, &fresh, 0, SEED);
    execute(q, init);
    p.writer.uav(2, &fresh);
    p.reader.srv(1, &fresh);
    p.set([1; 3], &[0], [1; 3]);
    q.try_submit(&[&first.cb]).unwrap();
    let mut l = begin(&p.f.a);
    let target = snapshot(&mut l, &fresh, 0x40);
    let output = snapshot(&mut l, &p.color, 8);
    execute(q, l);
    assert_eq!(warnings(), n);
    let got = target.read();
    check_equal(&got[..8], &pixel(ClearValue::Float([0.25; 4])));
    check_equal(&got[8 * 8..9 * 8], &pixel(SEED));
    check_equal(&output.read()[..8], &pixel(ClearValue::Float([0.75; 4])));
}

// A direct dispatch reads prior and tags its output. A later direct switch
// can rely on that connection only while the same tag survives. An actual
// intervening consumer write would break it without changing the owner.
fn conditional_link(work: bool) {
    let q = &Queue::new(ListType::Direct, "conditional input tag").unwrap();
    let p = Pair::new(q, LARGER, true);
    let prior = placed(image(10, [28, 20, 1], RT | UAV), None);
    let returning = placed(image(10, NEW, RT | UAV), Some(&prior));
    let direct = |src: &Resource, dst: &Resource| {
        let d = Dispatch {
            p: p.f.read.p.clone(),
            h: heap::new(2, true, "direct tag").unwrap(),
        };
        d.srv(0, src);
        d.uav(1, dst);
        d
    };
    let first = direct(&prior, &p.color);
    let last = direct(&p.color, &returning);
    let mut init = begin(&p.f.a);
    initialize(&mut init, &prior, 0, CLEAR);
    init.barrier_list(&[transition(&prior, 8, 0x40)]);
    execute(q, init);
    let mut l = begin(&p.f.a);
    first.run(&mut l, PEER);
    l.barrier_list(&[transition(&p.color, 8, 0x40), transition(&p.color, 0x40, 8)]);
    p.start(&mut l, None);
    p.dispatch(&mut l, &p.reader, &p.next);
    l.barrier_list(&[transition(&p.color, 8, 0x40), transition(&returning, 0, 8)]);
    last.run(&mut l, NEW);
    let got = snapshot(&mut l, &returning, 8);
    l.close().unwrap();
    let grid = [u32::from(work); 3];
    p.set(grid, &[0], grid);
    let n = warnings();
    q.try_submit(&[&l.cb]).unwrap();
    q.wait_idle();
    let e = q.take_submission_error();
    if work {
        let e = e.expect("a positive path could have consumed the input tag");
        assert!(
            e.contains("Required an empty GPU dispatch")
                && e.contains("later transfer could depend on a conditional input tag"),
            "{e}"
        );
    } else {
        assert_eq!(e, None);
    }
    let messages = WARNINGS.lock().unwrap()[n..].to_vec();
    assert_eq!(messages.len(), if work { 1 } else { 3 });
    assert!(messages[0].contains("compatibility placed image handoff"));
    assert!(messages.iter().all(|m| !m.contains("Ordered GPU grids")));
    check_equal(&got.read(), &pixel(CLEAR).repeat(count(NEW)));
}

fn reader_miss(q: &Queue) {
    let p = Pair::new(q, SMALL, true);
    // The independent reader is a real positive dispatch. It needs no
    // in-range store of its own, even when all its coordinates miss.
    write(&p.words, &[0, u32::MAX, 0, 0, 0]);
    p.set([1; 3], &[0], [1; 3]);
    let n = warnings();
    execute(q, p.record(None));
    let messages = WARNINGS.lock().unwrap()[n..].to_vec();
    assert_eq!(messages.len(), 1);
    assert!(messages[0].contains("then [1, 1, 1] (status 5"));
    let got = p.read(q, true);
    check_equal(&got[0][..8], &pixel(ClearValue::Float([0.25; 4])));
    check_equal(&got[1], &pixel(SEED).repeat(count(PEER)));
    check_equal(&got[2], &peer_bytes());
}

fn unchanged(q: &Queue, explicit: bool) {
    let p = Pair::new(q, SMALL, true);
    // The earlier possible read is actually empty. The only writer tile
    // clips to (24,16). The gather exactly cancels that pixel's XY payload.
    // A distinct explicit fill makes the same all-black store observable.
    write(&p.f.prior, &[0, 1, 1]);
    let data = pixels(OLD, |x, y| {
        let red = match (x, y) {
            (12, 7) => -24.,
            (11, 7) => -16.,
            _ => 0.,
        };
        ClearValue::Float([red, 0., 0., 1.])
    });
    let mut init = begin(&p.f.a);
    init.barrier_list(&[transition(&p.f.mirror, 8, 0x400)]);
    let _upload = Transfer::upload(&mut init, &p.f.mirror, &data);
    init.barrier_list(&[transition(&p.f.mirror, 0x400, 8)]);
    execute(q, init);
    let n = warnings();
    p.set([1; 3], &[PEER_ONLY], [0; 3]);
    execute(q, p.record(explicit.then_some(SEED)));
    assert_eq!(warnings(), n + usize::from(!explicit));
    let got = p.read(q, true);
    check_equal(&got[3], &data);
    let mut expected = pixel(if explicit { SEED } else { BLACK }).repeat(count(SMALL));
    let end = expected.len();
    expected[end - 8..].fill(0);
    check_equal(&got[0], &expected);
}

fn repeated_zeros(q: &Queue) {
    let p = Pair::new(q, SMALL, true);
    // Reuse one live argument address. Both checks must execute. The first
    // admission conservatively contacts the incoming generation, so the
    // next pair has no surviving invalidation and must qualify independently.
    for i in 0..2 {
        let mut l = begin(&p.f.a);
        if i != 0 {
            l.barrier_list(&[
                transition(&p.f.mirror, 0x40, 8),
                transition(&p.f.new, 0x40, 8),
                transition(&p.f.args, 0x200, 0x400),
                transition(&p.f.list, 0x40, 0x400),
            ]);
        }
        p.start(&mut l, None);
        p.dispatch(&mut l, &p.reader, &p.f.args);
        p.set([1, 0, 1], &[0], [1; 3]);
        let n = warnings();
        execute(q, l);
        assert_eq!(warnings(), n + 1 + i);
    }
}

fn neighbors(fault: bool) {
    let q = &Queue::new(ListType::Direct, "neighboring compatibility decisions").unwrap();
    let p = Pair::new(q, LARGER, true);
    p.set(if fault { [0, 1, 1] } else { [1; 3] }, &[0], [1; 3]);
    clear_growth::with_ordered_neighbors(
        q,
        |l| {
            p.start(l, None);
            p.dispatch(l, &p.reader, &p.next);
        },
        fault,
    );
}

// The first writer and reader both run. A separate ordered denial in a
// second recording must withhold even that pair's otherwise valid report.
fn later_failure() {
    let q = &Queue::new(ListType::Direct, "joined reports").unwrap();
    let p = Pair::new(q, LARGER, true);
    let other = Pair::new(q, SMALL, false);
    p.set([1; 3], &[0], [1; 3]);
    other.set([1; 3], &[0], [0; 3]);
    let mut first = p.record(None);
    let color = snapshot(&mut first, &p.color, 8);
    first.close().unwrap();
    let mut second = other.record(None);
    second.close().unwrap();
    let n = warnings();
    q.try_submit(&[&first.cb, &second.cb]).unwrap();
    q.wait_idle();
    let e = q.take_submission_error().expect("unrelated ordered denial");
    assert!(
        e.contains(&format!(
            "Required an empty GPU dispatch at {:#x}, observed [1, 1, 1]",
            other.f.args.gpu_va + 4
        )),
        "{e}"
    );
    assert_eq!(warnings(), n);
    check_equal(&color.read()[..8], &pixel(ClearValue::Float([0.75; 4])));
    let probe = Queue::new(ListType::Direct, "failed first placement").unwrap();
    decline(&probe, &named(&p.f, &p.f.new), "failed protected placement");
}

pub(super) fn run(q: &Queue) {
    protected(false);
    protected(true);
    repaired(q);
    retry_after_publication_check(q);
    conditional_link(false);
    conditional_link(true);
    reader_miss(q);
    repeated_zeros(q);
    unchanged(q, true);
    unchanged(q, false);
    for why in [
        Restriction::NoWrite,
        Restriction::LateContact,
        Restriction::OldAgain,
        Restriction::NamedTarget,
        Restriction::InputGrant,
        Restriction::DifferentReader,
        Restriction::LaterAlias,
        Restriction::Tail,
        Restriction::IdleUnknown,
        Restriction::PendingRetired,
        Restriction::Unordered,
        Restriction::Gap,
    ] {
        for work in [false, true] {
            restricted(why, work, OLD, LARGER);
            restricted(why, work, WIDE, NEW);
        }
    }
    for why in [
        Restriction::NamedOld,
        Restriction::NamedTail,
        Restriction::EmptyLater,
        Restriction::ReleasedSibling,
        Restriction::EquivalentSibling,
        Restriction::ForeignSibling,
        Restriction::PendingSibling,
        Restriction::PendingPeer,
    ] {
        for work in [false, true] {
            restricted(why, work, WIDE, NEW);
        }
    }
    // With equal rounded sizes there is no extension to inspect. Shrink
    // still requires the complete live set, including equivalent aliases.
    for work in [false, true] {
        restricted(Restriction::EquivalentSibling, work, OLD, NEW);
    }
    neighbors(false);
    neighbors(true);
    later_failure();
}
