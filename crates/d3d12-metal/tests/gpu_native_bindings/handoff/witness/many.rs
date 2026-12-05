//! Two independent bits from different components of the same texture.
//! The unconditional sibling comes first and must stay closed too.
use super::*;

const CODE: &[u8] =
    include_bytes!("../../../../../dxil-metal/tests/fixtures/image_witness_many.cs.dxil");
const BOTH: [u16; 4] = [0, ONE, 0xbc00, ONE];

pub(super) fn run(q: &Queue) {
    for choice in [BOTH, [0, 0, 0xbc00, ONE], [0, ONE, 0, ONE]] {
        let a = CommandAllocator::new(ListType::Direct).unwrap();
        let make = |size| placed(image(10, size, RT | UAV), None);
        let src = [OLD; 3].map(make);
        let old = [OLD; 3].map(make);
        let mid = [NEW; 3].map(make);
        let dst = old
            .each_ref()
            .map(|r| placed(image(10, NEW, RT | UAV), Some(r)));
        let selector = make([1, 1, 1]);
        fn refs(images: &[Box<Resource>; 3]) -> [&Resource; 3] {
            images.each_ref().map(Box::as_ref)
        }
        let history = Dispatch::new(CODE, &refs(&src), &refs(&old), None);
        let prior = Dispatch::new(CODE, &refs(&old), &refs(&mid), None);
        let current = Dispatch::new(CODE, &[&selector, &mid[1], &mid[2]], &refs(&dst), None);
        let expected = |i, size| match i {
            0 => pixels(size, |_, _| BOTH.to_vec()),
            1 => pixels(size, color),
            _ => pixels(size, |x, y| color(y, x)),
        };
        setup(q, &a, &old);
        setup(q, &a, &dst);
        let mut l = begin(&a);
        let mut uploads = Vec::new();
        for i in 0..3 {
            uploads.push(Transfer::upload(&mut l, &src[i], &expected(i, OLD)));
            l.discard_resource(&old[i], None);
            l.barrier_list(&[transition(&src[i], 0x400, 0x40), transition(&old[i], 4, 8)]);
        }
        history.run(&mut l, GRID);
        l.barrier_list(&old.each_ref().map(|r| transition(r, 8, 0x40)));
        execute(q, l);
        let mut l = begin(&a);
        l.barrier_list(&mid.each_ref().map(|r| transition(r, 4, 8)));
        prior.run(&mut l, GRID);
        uploads.push(Transfer::upload(
            &mut l,
            &selector,
            &pixels([1; 3], |_, _| choice.to_vec()),
        ));
        l.barrier_list(&[transition(&selector, 0x400, 0x40)]);
        l.barrier_list(&mid.each_ref().map(|r| transition(r, 8, 0x40)));
        l.barrier_list(&dst.each_ref().map(|r| transition(r, 4, 8)));
        current.run(&mut l, GRID);
        l.close().unwrap();
        submit(q, &l);
        q.wait_idle();
        if choice == BOTH {
            assert_eq!(q.take_submission_error(), None);
            for (i, r) in dst.iter().enumerate() {
                assert_eq!(read(q, &a, r, 8), expected(i, NEW));
            }
        } else {
            let e = q.take_submission_error().unwrap();
            let seen = if choice[1] == ONE {
                "observed 0x2"
            } else {
                "observed 0x4"
            };
            assert!(
                e.contains("required 0x6")
                    && e.contains(seen)
                    && e.contains("dispatched [0, 0, 0]")
                    && e.contains("discards [[0, 0, 0], [0, 0, 0], [0, 0, 0]]"),
                "{e}"
            );
            for (i, r) in old.iter().enumerate() {
                assert_eq!(read(q, &a, r, 0x40), expected(i, OLD));
            }
        }
    }
}
