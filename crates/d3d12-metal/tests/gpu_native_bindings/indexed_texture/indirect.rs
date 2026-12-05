//! Effective commands, selectors and predicates can all change after
//! admission. Keep both directories shared, but prove each command ran
//! or was actually empty and bind its own GPU-patched root.
use super::*;

pub(super) const SHADER: &[u8] =
    include_bytes!("../../../../dxil-metal/src/native_dxil/fixtures/indexed_indirect.dxil");

pub(super) fn plain(q: &Queue, f: &Fixture) {
    let mut bad = JOBS;
    bad[3] = [5, 1, 0, 0];
    let list = f.record(true);
    assert_eq!(
        f.submit_after(q, list, bad, || write(&f.indirect, &[1, 0, 1])),
        None
    );
    assert_eq!(read::<40>(&f.output), EMPTY);
    let list = f.record(true);
    let e = f
        .submit_after(q, list, bad, || write(&f.indirect, &[1; 3]))
        .unwrap();
    assert!(
        e.contains("indirect command 0") && e.contains("texture SRV t5 "),
        "{e}"
    );
    assert_eq!(read::<40>(&f.output), EMPTY);
    assert_eq!(f.submit(q, f.record(true), JOBS), None);
    assert_eq!(&read::<40>(&f.output)[8..12], &[73, 282, 0, 1]);
}

const REQUESTS: Jobs = [
    [0, 0, 0, 0],
    [64, 2, 0, 0],
    [3, 0, 0, 0],
    [5, 0, 0, 0],  // missing texture
    [0, 4, 0, 0],  // missing raw
    [65, 0, 0, 0], // real heap tail
    [31, 2, 0, 0],
    [u32::MAX, 2, 0, 0],
];

// Job and salt, dispatch dimensions, unused stride padding.
type Commands = [[u32; 6]; 5];
const COMMANDS: Commands = [
    [1, 101, 1, 1, 1, GUARD],
    [3, 102, 1, 0, 1, GUARD],
    [2, 103, 1, 1, 1, GUARD],
    [4, 104, 1, 1, 0, GUARD],
    [5, 105, 1, 1, 1, GUARD],
];

fn expected(jobs: &[(usize, u32)]) -> [u32; 40] {
    let mut words = EMPTY;
    for &(job, salt) in jobs {
        let (r, a, value): (f32, f32, u32) = match job {
            0 => (22., 1., 17),
            1 => (44., 1., 19),
            2 => (0., 0., 17),
            6 => (22., 1., 19),
            _ => panic!("no defined result for job {job}"),
        };
        words[4 + 4 * job..8 + 4 * job].copy_from_slice(&[r.to_bits(), a.to_bits(), value, salt]);
    }
    words
}

fn patched(q: &Queue, f: &Fixture, native: bool, commands: Commands, count: u32) -> Option<String> {
    let upload = buffer(&[0; 32]);
    let args = buffer(&[0; 32]);
    let clear = buffer(&[0; 32]);
    let layout =
        IndirectLayout::new(24, &[(arg::CONSTANT, [3, 0, 2]), (arg::DISPATCH, [0; 3])]).unwrap();
    let mut l = f.begin();
    l.copy_buffer(&args, 0, &upload, 0, 128).unwrap();
    l.barrier();
    l.compute_root.set_constants(3, 0, &[7, 999]).unwrap();
    l.execute_indirect(&layout, 5, args.gpu_va, None, Some(args.gpu_va + 120))
        .unwrap();
    l.barrier();
    // At completion the original count and dimensions are all zero.
    l.copy_buffer(&args, 0, &clear, 0, 128).unwrap();
    if native {
        // ExecuteIndirect resets the changed root constants. Restore the
        // ordinary state for a following direct operation without rebinding.
        l.dispatch(1, 1, 1).unwrap();
    }
    l.close().unwrap();
    f.srv(64, Some(&f.b), mip(1));
    let e = f.submit_after(q, l, REQUESTS, || {
        let mut words = [0; 32];
        words[..30].copy_from_slice(commands.as_flattened());
        words[30] = count;
        write(&upload, &words);
    });
    assert_eq!(read::<32>(&args), [0; 32]);
    e
}

fn predicated(q: &Queue, f: &Fixture) {
    let pred = buffer(&[0, 0]);
    for (job, op, high, skipped) in [
        (3, 0, 0, true),
        (3, 1, 1, true),
        (1, 0, 1, false),
        (2, 1, 0, false),
        (3, 0, 1, false),
    ] {
        let mut l = f.begin();
        l.compute_root.set_constants(3, 0, &[job, 23]).unwrap();
        l.set_predication(Some((pred.gpu_va, op)));
        l.dispatch(1, 1, 1).unwrap();
        l.close().unwrap();
        write(&pred, &[0, high ^ 1]);
        let e = f.submit_after(q, l, REQUESTS, || write(&pred, &[0, high]));
        if skipped {
            assert_eq!(e, None);
            assert_eq!(read::<40>(&f.output), EMPTY);
        } else if job == 3 {
            assert!(e.unwrap().contains("texture SRV t5 "));
            assert_eq!(read::<40>(&f.output), EMPTY);
        } else {
            assert_eq!(e, None);
            assert_eq!(read::<40>(&f.output), expected(&[(job as usize, 23)]));
        }
    }
}

pub(super) fn run(q: &Queue, native: bool) {
    let f = Fixture::with_shader(q, native, SHADER);
    assert_eq!(patched(q, &f, native, COMMANDS, 4), None);
    let mut active = vec![(1, 101), (2, 103)];
    if native {
        active.push((0, 0));
    }
    assert_eq!(read::<40>(&f.output), expected(&active));
    eprintln!("GPU-patched roots, zero dimensions, late count and overwritten arguments matched all 40 words");
    if !native {
        return;
    }
    assert_eq!(patched(q, &f, true, COMMANDS, 0), None);
    assert_eq!(read::<40>(&f.output), expected(&[(0, 0)]));
    let mut more = COMMANDS;
    more[4][0] = 6;
    assert_eq!(patched(q, &f, true, more, u32::MAX), None);
    active.push((6, 105));
    assert_eq!(read::<40>(&f.output), expected(&active));

    // The first failed command rejects a texture. The later raw fault must
    // not replace its report just because the raw directory comes first.
    let mut bad = COMMANDS;
    bad[1][3] = 1;
    bad[3][4] = 1;
    let mut raw_only = bad;
    raw_only[1][3] = 0;
    for (commands, command, reason) in [
        (COMMANDS, 4, "outside the checked range"),
        (bad, 1, "texture SRV t5 "),
        (raw_only, 3, "raw SRV t11 "),
    ] {
        let e = patched(q, &f, true, commands, 5).unwrap();
        assert!(
            e.contains(&format!("indirect command {command}:")) && e.contains(reason),
            "{e}"
        );
        eprintln!("{e}");
        assert_eq!(
            read::<40>(&f.output),
            expected(&[(0, 0), (1, 101), (2, 103)])
        );
    }
    predicated(q, &f);
}
