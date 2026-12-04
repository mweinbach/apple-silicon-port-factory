use super::super::waves::{wave_root, WAVES};
use super::*;
use std::collections::BTreeMap;

const GUARD: u32 = 0xcdcd_cdcd;

fn dispatch(
    g: &Gpu,
    k: &Kernel,
    rs: &RootSignature,
    data: &[u32],
    words: usize,
    groups: u32,
) -> Vec<u32> {
    let src = g.buffer(&bytes(data));
    let dst = g.buffer(&bytes(&vec![GUARD; words + 4]));
    let l = rs.layout();
    let mut root = l.new_argument_buffer();
    root.set_root_descriptor(l, 0, src.gpuAddress());
    root.set_root_descriptor(l, 1, dst.gpuAddress());
    g.dispatch(k, &root.bytes, &[&src, &dst], &[], [groups, 1, 1]);
    assert_eq!(read(&src), data);
    let mut got = read(&dst);
    assert_eq!(got.split_off(words), [GUARD; 4]);
    got
}

fn compare(reference: bool) {
    let g = Gpu::new();
    let rs = wave_root();
    for k in g.kernels(WAVES, &rs, reference) {
        ComputeWaveRequirement::from_dxil(WAVES)
            .unwrap()
            .check(k.pso.threadExecutionWidth())
            .unwrap();
        let data: Vec<u32> = (0..90u32)
            .map(|i| {
                if i >= 45 {
                    7
                } else {
                    i.wrapping_mul(0x9e37_79b9) | 1
                }
            })
            .collect();
        let got = dispatch(&g, &k, &rs, &data, data.len() * 36, 2);
        // Wave assignment to group indices is implementation-defined. Recover
        // membership using the broadcast identity, then verify it and every
        // operation independently in lane order, including all untouched words.
        let mut waves = BTreeMap::<u32, BTreeMap<u32, usize>>::new();
        for (index, row) in got.chunks_exact(36).enumerate() {
            assert!(row[0] < 32 && row[1] == 32);
            assert_eq!(row[2] as usize / 45, index / 45);
            assert!(waves
                .entry(row[2])
                .or_default()
                .insert(row[0], index)
                .is_none());
        }
        assert_eq!(waves.len(), 4);
        for (leader, members) in waves {
            let first = *members.first_key_value().unwrap().1;
            assert_eq!(leader as usize, first);
            let active: BTreeMap<_, _> = members
                .iter()
                .filter(|(l, _)| **l & 3 != 0)
                .map(|(&l, &i)| (l, data[i]))
                .collect();
            let vote = |x: u32| x & 4 != 0;
            let mask = members.keys().fold(0u32, |m, l| m | (1 << l));
            let ballot = active
                .iter()
                .fold(0u32, |m, (l, &x)| m | (u32::from(vote(x)) << l));
            for (&lane, &index) in &members {
                let mut want = [GUARD; 36];
                want[..4].copy_from_slice(&[lane, 32, leader, (index == first) as u32]);
                if let Some(&x) = active.get(&lane) {
                    let (&head, &y) = active.first_key_value().unwrap();
                    let prior = active.range(..lane).map(|(_, x)| *x);
                    let all = active.values().copied();
                    want[4..28].copy_from_slice(&[
                        ballot,
                        0,
                        0,
                        0,
                        y,
                        *active.get(&(lane ^ 2)).unwrap_or(&x),
                        (lane == head) as u32,
                        vote(y) as u32,
                        all.clone().any(vote) as u32,
                        all.clone().all(vote) as u32,
                        all.clone().all(|v| v == x) as u32,
                        all.clone().all(|v| vote(v) == vote(x)) as u32,
                        ballot.count_ones(),
                        prior.clone().filter(|&v| vote(v)).count() as u32,
                        prior.clone().fold(0, u32::wrapping_add),
                        prior.fold(1, u32::wrapping_mul),
                        all.clone().fold(0, u32::wrapping_add),
                        all.clone().fold(1, u32::wrapping_mul),
                        all.clone().min().unwrap(),
                        all.clone().max().unwrap(),
                        all.clone().map(|v| v as i32).min().unwrap() as u32,
                        all.clone().map(|v| v as i32).max().unwrap() as u32,
                        all.clone().fold(!0, |x, y| x & y),
                        all.clone().fold(0, |x, y| x | y),
                    ]);
                    want[28] = all.fold(0, |x, y| x ^ y);
                }
                want[32..].copy_from_slice(&[mask, 0, 0, 0]);
                assert_eq!(
                    &got[index * 36..][..36],
                    want,
                    "index {index}, wave leader {leader}, lane {lane}"
                );
            }
        }
    }
}

#[test]
#[ignore = "requires a physical Metal 4 device"]
fn dispatch_waves() {
    compare(false);
}

#[test]
#[ignore = "requires a physical Metal 4 device and the reference converter"]
fn dispatch_waves_against_reference() {
    compare(true);
}
