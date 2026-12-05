//! Both directions at a nonzero heap offset. Read the actual destination
//! through the end of the larger image, including all row and end guards.
use super::*;

const WORDS: usize = 192 * 123 + 4;

fn checked_pixels(r: &Resource, result: &Resource, expected: u32) {
    let w = r.desc.Width as usize;
    let h = r.desc.Height as usize;
    let pitch = w.next_multiple_of(64);
    for (i, got) in read::<WORDS>(result).into_iter().enumerate() {
        let pixel = i / pitch < h && i % pitch < w;
        assert_eq!(got, if pixel { expected } else { GUARD }, "word {i}");
    }
}

pub(super) fn exercise(q: &Queue) {
    let heap = parent();
    let small = placed_at(&heap, 65536, 29, 19);
    let large = placed_at(&heap, 65536, 185, 123);
    let tail = placed_at(&heap, 131072, 31, 21);
    assert_eq!(allocation_info(&small.desc).unwrap().0, 65536);
    assert!(allocation_info(&large.desc).unwrap().0 >= 131072);
    assert_eq!(allocation_info(&tail.desc).unwrap().0, 65536);
    let other = image(q, dim::TEXTURE2D, [2, 1, 1], 1, |_, _, _, _, _| OTHER);
    let p = probe(&small, &other);
    let result = buffer(&[GUARD; WORDS]);
    let sample_from = |src: &Resource| {
        p.image(2, Some(src), &SRV);
        let mut l = begin(&p);
        clear(&mut l, src, OLD);
        l.barrier_list(&[transition(src, 4, 0x40)]);
        sample(&mut l, &p, 0);
        l.barrier_list(&[transition(src, 0x40, 4)]);
        l
    };
    let reject = |mut l| guards::decline(q, &p, std::slice::from_mut(&mut l), OVERLAP);
    for (src, dst) in [(&large, &small), (&small, &large)] {
        for explicit in [false, true] {
            let warnings = WARNINGS.load(Ordering::Relaxed);
            write(&result, &[GUARD; WORDS]);
            write(&p.output, &[GUARD; 37]);
            let mut l = sample_from(src);
            if explicit {
                l.aliasing_barrier(Some(src), Some(dst));
            }
            clear(&mut l, dst, NEW);
            copy(&mut l, dst, &result);
            l.close().unwrap();
            submit(q, &l);
            assert_eq!(
                WARNINGS.load(Ordering::Relaxed),
                warnings + usize::from(!explicit)
            );
            assert_eq!(read::<4>(&p.output), OLD.map(f32::to_bits));
            checked_pixels(dst, &result, WORD);
        }
        // Neither an occupied old suffix nor a newly acquired extension
        // can be reused independently without ordering.
        let mut l = sample_from(src);
        clear(&mut l, dst, NEW);
        clear(&mut l, &tail, NEW);
        reject(l);
    }

    // Overlap with a shifted base is insufficient in either direction.
    for (src, dst) in [(&large, &tail), (&tail, &large)] {
        let mut l = sample_from(src);
        clear(&mut l, dst, NEW);
        reject(l);
    }
    // A disjoint write after the read occupies the prospective extension.
    let mut l = sample_from(&small);
    clear(&mut l, &tail, OLD);
    clear(&mut l, &large, NEW);
    reject(l);

    // Only the real old owner can grant the suffix after a shrink.
    let mut l = sample_from(&large);
    clear(&mut l, &small, NEW);
    l.aliasing_barrier(Some(&small), Some(&tail));
    clear(&mut l, &tail, NEW);
    reject(l);
    let tail_result = buffer(&[GUARD; WORDS]);
    write(&result, &[GUARD; WORDS]);
    let warnings = WARNINGS.load(Ordering::Relaxed);
    let mut l = sample_from(&large);
    clear(&mut l, &small, NEW);
    l.aliasing_barrier(Some(&large), Some(&tail));
    // Different colors expose a store that corrupts the adjacent image.
    assert_eq!(color(OTHER), [1.; 4]);
    clear(&mut l, &tail, [1.; 4]);
    copy(&mut l, &tail, &tail_result);
    copy(&mut l, &small, &result);
    l.close().unwrap();
    submit(q, &l);
    assert_eq!(WARNINGS.load(Ordering::Relaxed), warnings + 1);
    assert_eq!(read::<4>(&p.output), OLD.map(f32::to_bits));
    checked_pixels(&small, &result, WORD);
    checked_pixels(&tail, &tail_result, OTHER);
}
