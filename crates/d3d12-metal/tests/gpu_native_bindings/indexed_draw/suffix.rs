//! Verify two lists in one submission with overlapping managed texture
//! ranges. Every original shader still sees its own zero-based registers.
use super::*;

const CUT: usize = 31;
const SHIFT: usize = TILE - 1 + CUT;

fn submit(
    q: &Queue,
    wide: &Draw,
    narrow: &Draw,
    mesh: bool,
    bias: u32,
    reverse: bool,
    expected: Option<&str>,
) {
    let mut a = wide.direct(mesh, 4, [0, 0, 32, 1]);
    let mut b = narrow.begin(!mesh, 4, [0, bias, 0, 0]);
    // The same texture heap ends at slot 64 for both lists. The second
    // list sees slots 31..=64 through a 34-entry range.
    b.set_descriptor_heaps(wide.heap.gpu_base, narrow.samplers.gpu_base);
    for (param, index) in [(1, 0), (2, RAW - 2), (3, SHIFT)] {
        b.gfx_root
            .set_table(
                param,
                wide.heap.gpu_base + (index * size_of::<Entry>()) as u64,
            )
            .unwrap();
    }
    b.gfx_root.set_table(4, narrow.samplers.gpu_base).unwrap();
    if mesh {
        b.draw(3, 1, 0, 0).unwrap();
    } else {
        b.dispatch_mesh(1, 1, 1).unwrap();
    }
    let mut b = narrow.end(b);
    let mut batch = q.begin_prepare(0);
    let (first, second) = if reverse {
        (&mut b, &mut a)
    } else {
        (&mut a, &mut b)
    };
    q.prepare_list(&mut batch, first, 0);
    q.prepare_list(&mut batch, second, 1);
    let (tx, rx) = std::sync::mpsc::channel();
    let end = Fence::new(0).unwrap();
    q.try_submit_prepared_with_native_fault(batch, move |e| {
        let _ = tx.send(e);
    })
    .unwrap();
    q.signal(&end, 1);
    assert!(end.wait_cpu(1, 30000));
    match (expected, rx.try_recv().ok()) {
        (None, None) => (),
        (Some(why), Some(e)) if e.contains(why) => eprintln!("{e}"),
        pair => panic!("expected and observed suffix fault {pair:?}"),
    }
    q.wait_idle();
    assert_eq!(q.take_submission_error(), None);
}

pub(super) fn run(q: &Queue) {
    let wide = Draw::with(q, VS, REPEATED);
    let narrow = Draw::with_texture_count(
        q,
        VS,
        REPEATED,
        0,
        Param::Constants {
            shader_register: 0,
            register_space: 0,
            num_32bit_values: 4,
        },
        (65 - CUT) as u32,
    );
    wide.sampler();
    narrow.sampler();
    wide.write(TILE + 32, Some(&wide.b), mip(1));
    write(&wide.jobs, &[7, 8]);
    let left = [11., 22., 22., 57.];
    let right = [33., 44., 22., 46.];
    let color = [33., 44., -33., 68.];
    let null = [0., 0., -33., 0.];
    for mesh in [false, true] {
        for reverse in [false, true] {
            submit(q, &wide, &narrow, mesh, 1, reverse, None);
            wide.expect([left, right, left, right]);
            narrow.expect([color, null, color, null]);
            // Physical slot 62 is missing. The report must name the
            // consumer's register and table slot, including its own offset.
            submit(
                q,
                &wide,
                &narrow,
                mesh,
                0,
                reverse,
                Some("texture SRV t31 space 1, table slot 32"),
            );
        }
    }
    wide.write(TILE + 62, Some(&wide.a), mip(1));
    submit(q, &wide, &narrow, true, 0, false, None);
    let a = [11., 22., 22., 24.];
    let b = [33., 44., 22., 68.];
    narrow.expect([a, b, a, b]);
    // Replacing the new view by an incompatible explicit null requires
    // a fresh decision. A previous submission cannot authorize this one.
    wide.write(TILE + 62, None, desc(&[42, 4, 0x1688, 0, 0, 1]));
    submit(q, &wide, &narrow, false, 0, false, Some("compatible null"));
}
