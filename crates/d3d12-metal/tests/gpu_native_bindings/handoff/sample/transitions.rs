//! An ordinary committed UAV can be copied immediately after a chain of
//! transitions. No CPU wait or shader access separates the store and copy.
use super::*;

const SIZE: [u32; 3] = [127, 72, 1];
const WRITE: u32 = 8;
const NON_PIXEL: u32 = 0x40;
const PIXEL: u32 = 0x80;
const SRC: u32 = 0x800;
const DST: u32 = 0x400;

fn texture() -> Box<Resource> {
    Box::new(
        Resource::new_committed_default(
            &image(10, SIZE, UAV),
            &HeapProperties {
                Type: heap_type::DEFAULT,
                ..Default::default()
            },
            "transition test",
        )
        .unwrap(),
    )
}

#[test]
fn copy_after_transitions() {
    cached_images(
        "handoff::sample::transitions::copy_after_transitions",
        |q| {
            let a = CommandAllocator::new(ListType::Direct).unwrap();
            let input = texture();
            let peer = texture();
            let mut init = begin(&a);
            let _seed = Transfer::upload(&mut init, &input, &pixels(SIZE, |_, _| 1));
            let _peer = Transfer::upload(&mut init, &peer, &pixels(SIZE, |_, _| 3));
            init.barrier_list(&[
                transition(&input, DST, NON_PIXEL),
                transition(&peer, DST, SRC),
            ]);
            execute(q, init);

            #[derive(Debug, Clone, Copy, PartialEq)]
            enum Path {
                Direct,
                NonPixel,
                Pixel,
                Batch,
                Split,
                Partial,
                CopyResource,
            }
            use Path::*;
            for case in [Direct, NonPixel, Pixel, Batch, Split, Partial, CopyResource] {
                eprintln!("copy after {case:?}");
                let output = texture();
                let tr = |s, t| transition(&output, s, t);
                let store = dispatch(READ, false, &input, &output);
                let mut init = begin(&a);
                let _old = Transfer::upload(&mut init, &output, &pixels(SIZE, |_, _| 2));
                init.barrier_list(&[tr(DST, WRITE)]);
                execute(q, init);

                // The authored readBack entry loads and stores one texel per group.
                let [w, h, d] = SIZE;
                let written = if case == Partial { w / 2 } else { w };
                let mut l = begin(&a);
                store.run(&mut l, [written, h, d]);
                let mut other = None;
                match case {
                    Direct => l.barrier_list(&[tr(WRITE, SRC)]),
                    NonPixel | Partial | CopyResource => {
                        l.barrier_list(&[tr(WRITE, NON_PIXEL)]);
                        l.barrier_list(&[tr(NON_PIXEL, SRC)]);
                    }
                    Pixel => {
                        l.barrier_list(&[tr(WRITE, PIXEL)]);
                        l.barrier_list(&[tr(PIXEL, SRC)]);
                        // A disjoint blit must leave the output dependency live.
                        other = Some(Transfer::download(&mut l, &peer));
                    }
                    Batch => l.barrier_list(&[
                        tr(WRITE, NON_PIXEL),
                        tr(NON_PIXEL, PIXEL),
                        tr(PIXEL, SRC),
                    ]),
                    Split => {
                        let r = &*output as *const Resource as usize;
                        l.barrier_list(&[tr(WRITE, PIXEL)]);
                        l.barrier_list(&[Barrier::SplitBegin(r, 0, PIXEL, SRC)]);
                        l.barrier_list(&[Barrier::SplitEnd(r, 0, PIXEL, SRC)]);
                    }
                }
                let mirror;
                let copied = if case == CopyResource {
                    mirror = texture();
                    l.copy_resource(&mirror, &output).unwrap();
                    l.barrier_list(&[transition(&mirror, DST, SRC)]);
                    Transfer::download(&mut l, &mirror)
                } else {
                    Transfer::download(&mut l, &output)
                };
                execute(q, l);
                check(&copied, SIZE, |x, _| if x < written { 1 } else { 2 });
                if let Some(other) = other {
                    check(&other, SIZE, |_, _| 3);
                }
            }
        },
    );
}
