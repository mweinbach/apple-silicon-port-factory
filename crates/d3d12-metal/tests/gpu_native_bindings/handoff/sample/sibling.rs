//! A completed clear of a different, smaller image can invalidate the
//! destination. Later contact with the reader does not itself prove a write.
//! The indirect reads here have zero work. Only the independent intermediate
//! and the fully overwritten destination have expected values.
use super::*;

const SMALL: [u32; 3] = [37, 21, 1];

fn clear_other(q: &Queue, f: &Case, r: &Resource, size: [u32; 3]) {
    let (l, got) = clear(f, r, 0x400, 0x400);
    q.try_submit(&[&l.cb]).unwrap();
    q.wait_idle();
    assert_eq!(q.take_submission_error(), None);
    half(&got, size);
}

fn touch(q: &Queue, f: &Case) {
    let mut l = begin(&f.a);
    f.read(&mut l, false);
    l.barrier_list(&[transition(&f.mid, 0x40, 8)]);
    execute(q, l);
}

fn check_pair(
    q: &Queue,
    f: &Case,
    l: &CommandList,
    mid: &Transfer,
    dst: &Transfer,
    explicit: bool,
) {
    let before = WARNINGS.lock().unwrap().len();
    after_feedback(|| q.try_submit(&[&l.cb]));
    q.wait_idle();
    assert_eq!(q.take_submission_error(), None);
    check(mid, INPUT, |_, _| 3);
    check(dst, f.new_size, |_, _| 3);
    let warnings = WARNINGS.lock().unwrap();
    let matches = warnings[before..]
        .iter()
        .filter(|s| s.contains("whole clear on a different placement"))
        .count();
    assert_eq!(matches, usize::from(!explicit), "{:?}", &warnings[before..]);
}

fn smaller(q: &Queue, explicit: bool) {
    let f = setup(q);
    let sibling = placed(image(10, SMALL, RT | UAV), Some(&f.old));
    clear_other(q, &f, &sibling, SMALL);

    // A new contact on the destination postdates that clear. The later
    // potential reader alone cannot establish that the destination is dead.
    clear_other(q, &f, &f.new, NEW);
    touch(q, &f);
    let (l, mid, dst) = pair(&f, explicit);
    if !explicit {
        decline(q, &l, NO_WRITE);
    }

    // Only a later physical clear on the distinct image supplies the missing
    // evidence. Exercise the same recording with the new facts at Execute.
    clear_other(q, &f, &sibling, SMALL);
    touch(q, &f);
    check_pair(q, &f, &l, &mid, &dst, explicit);
}

fn no_reader_write(q: &Queue) {
    let f = Case::new(q);
    let sibling = placed(image(10, SMALL, RT | UAV), Some(&f.old));
    clear_other(q, &f, &f.new, NEW);
    clear_other(q, &f, &sibling, SMALL);
    let mut l = begin(&f.a);
    l.barrier_list(&[transition(&f.old, 8, 0x40)]);
    execute(q, l);
    touch(q, &f);
    let (l, _mid, _dst) = pair(&f, false);
    decline(q, &l, NO_WRITE);
}

fn covering_clear(q: &Queue) {
    // These small images can share a heap even where their allocations
    // round to the same size. Test the logical extent checks separately.
    let f = cleared(q, NEW, SMALL);
    let larger = [62, 32, 1];
    let between = [47, 25, 1];
    let cover = placed(image(10, larger, RT | UAV), Some(&f.old));
    let other = placed(image(10, between, RT | UAV), Some(&f.old));
    clear_other(q, &f, &other, between);
    touch(q, &f);
    let (l, mid, dst) = pair(&f, false);
    decline(q, &l, NO_WRITE);

    clear_other(q, &f, &cover, larger);
    touch(q, &f);
    // The witness cannot also be a third participant in this Execute.
    let mut contact = barrier(&f, Some(&cover));
    contact.close().unwrap();
    let before = q.last_submitted();
    let warnings = WARNINGS.lock().unwrap().len();
    let error = q.try_submit(&[&l.cb, &contact.cb]).unwrap_err();
    assert!(error.contains(NO_WRITE), "{error}");
    assert_eq!(q.last_submitted(), before);
    assert_eq!(WARNINGS.lock().unwrap().len(), warnings);
    check_pair(q, &f, &l, &mid, &dst, false);
}

pub(super) fn run(q: &Queue) {
    smaller(q, true);
    smaller(q, false);
    covering_clear(q);
    no_reader_write(q);

    for retire in [false, true] {
        let f = setup(q);
        let sibling = placed(image(10, SMALL, RT | UAV), Some(&f.old));
        clear_other(q, &f, &sibling, SMALL);
        touch(q, &f);
        let (l, _mid, _dst) = pair(&f, false);
        if retire {
            drop(sibling);
        } else {
            // Even an opaque submission before the current Execute breaks
            // the proof, regardless of its apparent lack of memory effects.
            execute(q, begin(&f.a));
        }
        decline(q, &l, NO_WRITE);
    }
}
