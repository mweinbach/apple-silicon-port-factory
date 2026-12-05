//! The only texture consumer is the vertex entry. A real second layer
//! distinguishes nearest-even sampling from forcing the layer to zero.
use super::*;

const IMAGE: &[u32] = &[28, 4, 0x1688, 0, 0, 2];
const ARRAY: &[u32] = &[28, 5, 0x1688, 0, 0, 2, 0, 1];
const TWO: &[u32] = &[28, 5, 0x1688, 0, 0, 2, 0, 2];
const AVERAGE: [u32; 4] = [48, 80, 112, 144];
const LEFT: [u32; 4] = [16, 48, 80, 112];

fn colors(q: &Queue, layers: u16) -> Box<Resource> {
    chains(q, 28, layers, 0, true, |i, data| {
        let width = 4 >> (i % 2);
        for row in data.chunks_exact_mut(64) {
            for (x, texel) in row[..width].iter_mut().enumerate() {
                let delta = i * 8 + if x < width / 2 { 0 } else { 64 };
                *texel = u32::from_le_bytes(LEFT.map(|c| (c + delta) as u8));
            }
        }
    })
}

pub(super) fn run(
    q: &Queue,
    native: bool,
    heap: &DescriptorHeap,
    out: &Resource,
    record: impl Fn([u32; 3], bool) -> CommandList,
) {
    let one = colors(q, 1);
    let two = colors(q, 2);
    let cpu = srv::new(1, false, "staged vertex SRV").unwrap();
    let address = heap.cpu_base + 2 * 24;
    let slot = || unsafe { (address as *const Entry).read_unaligned() };
    let set = |r: Option<&Resource>, w: &[u32]| unsafe {
        srv::write_srv(cpu.cpu_base, r, Some(&desc(w))).unwrap();
        srv::copy(address, cpu.cpu_base, 1);
    };
    let verify = |pixels: [[u32; 4]; 4]| {
        for row in read::<128>(out).chunks_exact(64) {
            assert_eq!(row[..16], pixels.concat());
            assert!(row[16..].iter().all(|&v| v == GUARD));
        }
    };
    let check = |l: &CommandList, pixels| {
        let before = slot();
        submit(q, l);
        assert_eq!(slot(), before);
        verify(pixels);
    };
    let words = [1, 0, 0.5f32.to_bits()];
    let missing = [AVERAGE, AVERAGE, [0; 4], DIMS];
    let second = [
        AVERAGE,
        AVERAGE.map(|v| v + 16),
        LEFT.map(|v| v + 16),
        [4, 2, 2, 2],
    ];
    set(Some(&two), TWO);
    check(&record(words, false), second);
    set(Some(&one), ARRAY);
    check(&record(words, false), missing);
    // Rebase mip one and map B, G, R, one. Use the matching array
    // description as an independent control on both compilers.
    let mapped = [
        [120, 88, 56, 255],
        [120, 88, 56, 255],
        [152, 120, 88, 255],
        [2, 1, 1, 1],
    ];
    set(Some(&one), &[28, 5, 0x1a0a, 0, 1, 1, 0, 1]);
    check(&record([0; 3], false), mapped);
    // A missing layer zeros stored channels. R8 has implicit alpha one.
    let red = chains(q, 61, 1, 0, false, |_, data| {
        data.fill(u32::from_le_bytes([37; 4]));
    });
    let red_missing = [[37, 0, 0, 255], [37, 0, 0, 255], [0, 0, 0, 255], DIMS];
    set(Some(&red), &[61, 5, 0x1688, 0, 0, 2, 0, 1]);
    check(&record(words, false), red_missing);
    if !native {
        return;
    }

    set(Some(&red), &[61, 4, 0x1688, 0, 0, 2]);
    check(&record(words, false), red_missing);
    let late = record([0; 3], false);
    set(Some(&one), &[28, 4, 0x1a0a, 0, 1, 1]);
    check(&late, mapped);
    set(Some(&one), IMAGE);
    check(&record([0; 3], false), [AVERAGE, AVERAGE, LEFT, DIMS]);
    // The GPU patches the integer load layer to one. Both samples
    // still see layer zero. Test signed and large indices separately.
    check(&record([0; 3], true), missing);
    for (layer, mip, z) in [(-1i32, 0, -4f32), (65536, 0, 65536.), (0, 2, 0.5)] {
        check(&record([layer as u32, mip, z.to_bits()], false), missing);
    }

    let retry = record(words, false);
    let refuse = |reason| {
        let before = slot();
        rejected(q, &retry, reason);
        assert_eq!(slot(), before);
        assert_eq!(read::<128>(out), [GUARD; 128]);
    };
    // A 2D view into a larger array and an untracked ID are both
    // insufficient, even after the same sibling was cached.
    set(Some(&two), IMAGE);
    refuse("incompatible live view");
    set(Some(&one), IMAGE);
    descriptor::bump_desc_heap_range(address, 24);
    refuse("incompatible live view");
    // R32_UINT supports loads. The sampled row also requires filtering.
    let wrong = image(q, 1, 37, false);
    set(Some(&wrong), super::IMAGE);
    refuse("incompatible live view");
    set(Some(&one), IMAGE);
    // Copy to an alias before the draw (which ends with a full barrier).
    // Both lists must be rejected without an intervening handoff.
    {
        let alias = Box::new(
            Resource::new_placed_default(one.placed_in.as_ref().unwrap(), 0, &one.desc, "alias")
                .unwrap(),
        );
        let alloc = CommandAllocator::new(ListType::Direct).unwrap();
        let mut copy = CommandList::new(ListType::Direct).unwrap();
        copy.begin(&alloc).unwrap();
        copy.copy_texture_region(
            CopyLoc::Subresource(&alias, 0),
            [0; 3],
            CopyLoc::Subresource(&two, 0),
            None,
        )
        .unwrap();
        copy.close().unwrap();
        let before = slot();
        let error = q.try_submit(&[&copy.cb, &retry.cb]).unwrap_err();
        assert!(
            error.contains("Srv7 space 0") && error.contains("overlapping placed allocations"),
            "{error}"
        );
        assert_eq!(slot(), before);
        assert_eq!(read::<128>(out), [GUARD; 128]);
    }
    assert!(q
        .try_submit(&[&retry.cb, &retry.cb])
        .unwrap_err()
        .contains("repeated"));
    set(Some(&two), TWO);
    check(&retry, second);

    let null = record(words, false);
    set(None, ARRAY);
    check(&null, [[0; 4]; 4]);
    let stale = record(words, false);
    let last = record(words, false);
    set(Some(&one), IMAGE);
    let before = slot();
    let gate = Fence::new(0).unwrap();
    q.wait(&gate, 1);
    let accepted = q.try_submit(&[&last.cb]);
    q.flush_timeline();
    one.retire_native_access();
    let retired = q.try_submit(&[&stale.cb]);
    drop((last, stale, one, cpu));
    gate.signal_cpu(1);
    accepted.unwrap();
    let error = retired.unwrap_err();
    assert!(
        error.contains("no matching live view")
            || error.contains("no longer live")
            || error.contains("released"),
        "{error}"
    );
    q.wait_idle();
    assert_eq!(q.take_submission_error(), None);
    assert_eq!(slot(), before);
    verify(missing);
}
