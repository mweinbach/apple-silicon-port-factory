//! An independent fixed consumer reads one member of the checked interval.
//! That read has no GPU selector check. It must still have a valid binding.
use super::*;

const SHADER: &[u8] =
    include_bytes!("../../../../dxil-metal/src/native_dxil/fixtures/indexed_ordinary.dxil");
const PIXEL: [u32; 4] = [0xdead1234, 503, 7, 0x87654321];

fn uint_tile(q: &Queue, f: &Fixture) -> Resource {
    let tile = texture(3, 1, 1, 0);
    let upload = buffer(&[0; 128]);
    write(&upload, &PIXEL);
    let mut l = CommandList::new(ListType::Direct).unwrap();
    l.begin(&f.alloc).unwrap();
    let layout = PlacedFootprint {
        format: 3,
        ..footprint(4, 2)
    };
    l.copy_texture_region(
        CopyLoc::Subresource(&tile, 0),
        [0; 3],
        CopyLoc::Footprint(&upload, layout),
        None,
    )
    .unwrap();
    l.close().unwrap();
    q.try_submit(&[&l.cb]).unwrap();
    q.wait_idle();
    tile
}

fn expected(fixed: u32, live: [bool; 2]) -> [u32; 40] {
    let mut words = EMPTY;
    for (dst, present) in words[4..12].chunks_exact_mut(4).zip(live) {
        let pixel = if present {
            [PIXEL[0], PIXEL[3], 6, fixed]
        } else {
            [0, 0, 0, fixed]
        };
        dst.copy_from_slice(&pixel);
    }
    words
}

fn rebase(q: &Queue) {
    let f = Fixture::new(q, true, true);
    f.positive(q, true);
    let expected = read::<40>(&f.output);
    // Move ordinary t2 and both UAVs into each checked physical interval.
    // Their registers and root parameters differ from the marked ones.
    // None of the dynamic requests reaches the three overlapping slots.
    for base in [BASE + 8, EXTRA + 5] {
        let mut l = f.begin();
        l.compute_root
            .set_table(0, f.heap.gpu_base + (base * STEP) as u64)
            .unwrap();
        l.dispatch(1, 1, 1).unwrap();
        l.close().unwrap();
        f.fixed(base);
        let dst = f.heap.cpu_base + base * STEP;
        let hole = tracked::new(1, false, "missing fixed source").unwrap();
        unsafe { tracked::copy(dst, hole.cpu_base, 1) };
        rejected(q, &l, "missing write in checked SRV range");
        unsafe { tracked::write_srv(dst, None, Some(&null())).unwrap() };
        rejected(q, &l, "incompatible indexed raw null");
        f.fixed(base);
        assert_eq!(f.submit(q, l, JOBS), None);
        assert_eq!(read::<40>(&f.output), expected);
    }
}

pub(super) fn run(q: &Queue) {
    rebase(q);
    let mut f = Fixture::with_shader(q, true, SHADER);
    let tile = uint_tile(q, &f);
    let uint = desc(&[3, 4, 0x1688, 0, 0, 1]);
    let mut jobs = [[0; 4]; 8];
    jobs[0][0] = 8;
    jobs[1][0] = 9;
    let list = f.record(false);
    f.srv(8, Some(&tile), uint);
    f.srv(9, None, uint);
    // Neither lane selects t5 dynamically. Its ordinary read is mandatory.
    rejected(q, &list, "missing write in checked SRV range");
    f.srv(5, None, null());
    rejected(q, &list, "incompatible indexed texture null");
    f.srv(5, Some(&f.a), mip(1));
    rejected(q, &list, "numeric format");
    f.srv(5, Some(&tile), uint);
    assert_eq!(f.submit(q, list, jobs), None);
    assert_eq!(read::<40>(&f.output), expected(PIXEL[1], [true, false]));
    f.srv(5, None, uint);
    assert_eq!(f.submit(q, f.record(true), jobs), None);
    assert_eq!(read::<40>(&f.output), expected(0, [true, false]));

    // The same incompatible float view can remain dormant in a checked
    // slot. Selecting it denies the lane before its texture access.
    jobs[0][0] = 0;
    let e = f.submit(q, f.record(false), jobs).unwrap();
    assert!(e.contains("incompatible indexed texture format"), "{e}");
    let mut words = expected(0, [false; 2]);
    words[4..8].fill(GUARD);
    assert_eq!(read::<40>(&f.output), words);

    // A raw Rust heap supplies no null provenance. All candidates must
    // pass ordinary checks. An untyped zero cannot grant sparse access.
    let h = DescriptorHeap::new(heap_kind::CBV_SRV_UAV, (EXTRA + 9) as u32, true, "raw").unwrap();
    for i in 0..2 {
        let entry = unsafe { (f.heap.cpu_base as *const Entry).add(i).read_unaligned() };
        put(&h, i, entry);
    }
    let view = views::srv_entry(Some(&tile), Some(&uint)).unwrap();
    for i in 0..COUNT {
        put(&h, BASE + i, view);
    }
    f.heap = h;
    let list = f.record(true);
    put(&f.heap, BASE + 31, NULL);
    rejected(q, &list, "unproven null in checked SRV range");
    put(&f.heap, BASE + 31, view);
    assert_eq!(f.submit(q, list, jobs), None);
    assert_eq!(read::<40>(&f.output), expected(PIXEL[1], [true; 2]));
    eprintln!(
        "integer loads, explicit nulls, overlapping fixed reads and complete raw table matched"
    );
}
