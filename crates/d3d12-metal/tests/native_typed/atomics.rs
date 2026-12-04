use super::*;

const UNSIGNED: &[u8] =
    include_bytes!("../../../dxil-metal/src/native_dxil/fixtures/typed_atomic_uint.dxil");
const SIGNED: &[u8] =
    include_bytes!("../../../dxil-metal/src/native_dxil/fixtures/typed_atomic_sint.dxil");
const COMPACT: &[u8] =
    include_bytes!("../../../dxil-metal/src/native_dxil/fixtures/typed_compact.dxil");

// Keep the guards inside the allocation so an unchecked negative index,
// exposed alignment prefix or one-past store changes an observed word.
fn dispatch(
    gpu: &Gpu,
    view: View,
    initial: &[u32],
    report_bytes: usize,
) -> (Vec<u32>, Vec<u32>, bool) {
    let start = view.first as usize * 4;
    let end = start + initial.len() * 4;
    assert_eq!(view.count as usize, initial.len());
    let mut dst = buffer(end + 32);
    bytes(&mut dst, 0, end + 32).fill(GUARD);
    for (i, value) in initial.iter().enumerate() {
        bytes(&mut dst, start + 4 * i, 4).copy_from_slice(&value.to_le_bytes());
    }
    let slot = view.entry(&dst, true);
    let access = gpu
        .access
        .iter()
        .find(|a| a.space == 1 && a.atomic)
        .unwrap();
    assert!(access.read && access.write);
    assert!(access
        .check_descriptor(&View::new(30, view.first, view.count).entry(&dst, true))
        .is_err());
    if slot.texture_view_id != 0 {
        assert!(access.check_descriptor(&view.entry(&dst, false)).is_err());
    }
    let report = gpu.dispatch(None, slot, 0, report_bytes);
    assert!(bytes(&mut dst, 0, start).iter().all(|&b| b == GUARD));
    assert_eq!(bytes(&mut dst, end, 32), [GUARD; 32]);
    let words = bytes(&mut dst, start, end - start)
        .chunks_exact(4)
        .map(|b| u32::from_le_bytes(b.try_into().unwrap()))
        .collect();
    (words, report, slot.texture_view_id == 0)
}

fn interlocked(gpu: &Gpu, view: View, signed: bool) -> Vec<u32> {
    let (initial_min, initial_max) = if signed {
        (i32::MAX as u32, i32::MIN as u32)
    } else {
        (u32::MAX, 0)
    };
    let initial = [
        17,
        0,
        !0,
        0,
        0,
        initial_min,
        initial_max,
        !0,
        !0,
        31,
        0,
        43,
        0,
    ];
    let (cells, report, software) = dispatch(gpu, view, &initial, 1040);
    let xor = (0..64).fold(0, |v, lane| v ^ (lane * 37));
    let (min, max) = if signed {
        ((-32i32) as u32, 31)
    } else {
        (0, u32::MAX)
    };
    assert_eq!(&cells[..7], &[17, 64, 0xffff0000, 0xffff, xor, min, max]);
    // MSC 4.0.1's software path leaves the compare-exchange target
    // unchanged. Recognize only that exact result. Native must always
    // pass the full CPU checks, including both returned values.
    let missed_exchange = gpu.pipeline.shader.producer == ShaderProducer::Msc
        && software
        && !strict_msc()
        && cells[8] == u32::MAX;
    if missed_exchange {
        eprintln!(
            "MSC software compare-exchange did not update DXGI {} values",
            view.dxgi
        );
        assert_eq!(&cells[9..], &[31, 42, 43, 64]);
        assert_eq!(&report[256..], &[42, 42, 42, 13]);
    } else {
        assert!(cells[8] < 64);
        assert_eq!(&cells[9..], &[31, 111, 43, 64]);
        assert_eq!(&report[256..], &[42, 111, 111, 13]);
    }

    // The order of modification is unspecified. Each ticket is issued
    // once. Exchanges return each previous value once, including the seed.
    // Exactly one compare-exchange succeeds and all others see its winner.
    let mut tickets = vec![];
    let mut previous = vec![cells[7]];
    for (lane, r) in report[..256].chunks_exact(4).enumerate() {
        tickets.push(r[0]);
        previous.push(r[1]);
        assert_eq!(
            r[2],
            if lane as u32 == cells[8] {
                u32::MAX
            } else {
                cells[8]
            }
        );
        assert_eq!(r[3], 64);
    }
    tickets.sort_unstable();
    previous.sort_unstable();
    assert_eq!(tickets, (0..64).collect::<Vec<u32>>());
    assert_eq!(previous, (0..64).chain([u32::MAX]).collect::<Vec<u32>>());
    // Compare successful exchange results across native-texture backends.
    // On software views the two compare-exchange cases are checked above.
    let mut common = [&cells[..7], &cells[11..], &tickets, &previous].concat();
    if !software {
        common.extend_from_slice(&report[256..]);
    }
    common
}

pub(super) fn exercise(producer: ShaderProducer) -> Vec<u8> {
    let mut output = vec![];
    for (shader, dxgi) in [(UNSIGNED, 42), (SIGNED, 43)] {
        let gpu = Gpu::new(shader, producer);
        for first in [16, 1] {
            output.extend(interlocked(&gpu, View::new(dxgi, first, 13), dxgi == 43));
        }
    }
    let gpu = Gpu::new(COMPACT, producer);
    for first in [16, 1] {
        let mut initial = [u32::MAX; 52];
        initial[0] = 0;
        let (mut cells, report, _) = dispatch(&gpu, View::new(42, first, 52), &initial, 256);
        assert_eq!(report, vec![24; 64]);
        assert_eq!(cells[0], 48);
        cells[1..49].sort_unstable();
        assert_eq!(
            cells[1..49],
            (0..64).filter(|x| x & 3 != 1).collect::<Vec<_>>()
        );
        assert_eq!(cells[49..], [u32::MAX; 3]);
        output.extend(cells);
    }
    output.into_iter().flat_map(u32::to_le_bytes).collect()
}
