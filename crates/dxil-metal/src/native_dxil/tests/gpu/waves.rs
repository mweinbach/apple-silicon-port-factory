use super::super::waves::{wave_root, LINEAR, PARTIAL, PARTITIONS, SPATIAL, WAVES};
use super::*;
use std::collections::BTreeMap;

mod pixel;

const GUARD: u32 = 0xcdcd_cdcd;

pub(super) fn dispatch(
    g: &Gpu,
    k: &Kernel,
    rs: &RootSignature,
    data: &[u32],
    words: usize,
    groups: [u32; 3],
) -> Vec<u32> {
    let src = g.buffer(&bytes(data));
    let dst = g.buffer(&bytes(&vec![GUARD; words + 4]));
    let l = rs.layout();
    let mut root = l.new_argument_buffer();
    root.set_root_descriptor(l, 0, src.gpuAddress());
    root.set_root_descriptor(l, 1, dst.gpuAddress());
    g.dispatch(k, &root.bytes, &[&src, &dst], &[], groups);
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
        let got = dispatch(&g, &k, &rs, &data, data.len() * 36, [2, 1, 1]);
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

#[test]
#[ignore = "requires a physical Metal 4 device"]
fn dispatch_quads() {
    let g = Gpu::new();
    let rs = wave_root();
    for dxil in [SPATIAL, LINEAR, PARTIAL] {
        for k in g.kernels(dxil, &rs, false) {
            check_quads(&g, &rs, dxil, &k);
        }
    }
}

fn check_quads(g: &Gpu, rs: &RootSignature, dxil: &[u8], k: &Kernel) {
    ComputeWaveRequirement::from_dxil(dxil)
        .unwrap()
        .check(k.pso.threadExecutionWidth())
        .unwrap();
    let [w, h, d] = k.threads;
    let n = w * h * d;
    // Include negative zero, quiet NaN payloads, uniform and mixed votes.
    let data: Vec<_> = (0..8 * n)
        .map(|i| match i {
            0 => 0x8000_0000,
            1 => 0x7fc0_1235,
            _ if i >= 6 * n => i | 1,
            _ if i >= 4 * n => i & !1,
            _ => i.wrapping_mul(0x9e37_79b9),
        })
        .collect();
    let got = dispatch(g, k, rs, &data, data.len() * 16, [2, 2, 2]);
    for (i, row) in got.chunks_exact(16).enumerate() {
        let group = i as u32 / n;
        let j = i as u32 % n;
        let (x, y, z) = (j % w, j / w % h, j / (w * h));
        let (q, dy) = if h == 1 {
            (j & 3, 2usize)
        } else {
            ((x & 1) | ((y & 1) << 1), w as usize)
        };
        let base = i - (q & 1) as usize - (q >> 1) as usize * dy;
        let quad = [
            data[base],
            data[base + 1],
            data[base + dy],
            data[base + dy + 1],
        ];
        let neighbor = |xor: u32| quad[(q ^ xor) as usize];
        if dxil == PARTIAL {
            assert_eq!(row[3], !0);
        } else {
            assert!(row[3] < 32);
            assert_eq!(row[3] & 3, q);
        }
        assert_eq!(
            row,
            [
                x + (group & 1) * w,
                y + ((group >> 1) & 1) * h,
                z + (group >> 2) * d,
                row[3],
                x,
                y,
                z,
                j,
                neighbor(1),
                neighbor(2),
                neighbor(3),
                quad[(group & 3) as usize],
                quad.iter().any(|v| v & 1 != 0) as u32,
                quad.iter().all(|v| v & 1 != 0) as u32,
                neighbor(1) & 1,
                neighbor(3),
            ],
            "shape {:?}, group {group}, index {j}",
            k.threads
        );
    }
}

#[test]
#[ignore = "requires a physical Metal 4 device"]
fn dispatch_partitions_and_changing_masks() {
    let g = Gpu::new();
    let rs = wave_root();
    for k in g.kernels(PARTITIONS, &rs, false) {
        check_partitions(&g, &rs, &k);
    }
}

fn check_partitions(g: &Gpu, rs: &RootSignature, k: &Kernel) {
    ComputeWaveRequirement::from_dxil(PARTITIONS)
        .unwrap()
        .check(k.pso.threadExecutionWidth())
        .unwrap();
    let data: Vec<u32> = (0..111u32)
        .flat_map(|i| {
            // Interleave short chains, a single sparse chain longer than
            // sixteen lanes, then two uneven partitions with high bits set.
            let seed = i.wrapping_mul(0x9e37_79b9);
            let key = match i / 37 {
                0 => seed,
                1 => seed & !7,
                _ => (seed & !7) | u32::from(i % 11 == 0) | 0x8000_0000,
            };
            let bits = match i / 37 {
                0 => [0x7fc0_1234, 0xff80_0000, 0x7f80_0000, 0xbf80_0000][i as usize % 4],
                1 => (i & 1) << 31,
                _ => 0x7fc0_1234 + i,
            };
            [key, bits]
        })
        .collect();
    let got = dispatch(g, k, rs, &data, 111 * 32, [3, 1, 1]);
    let mut waves = BTreeMap::<u32, BTreeMap<u32, usize>>::new();
    for (i, row) in got.chunks_exact(32).enumerate() {
        assert!(row[0] < 32 && row[1] as usize / 37 == i / 37);
        assert!(waves.entry(row[1]).or_default().insert(row[0], i).is_none());
    }
    assert_eq!(waves.len(), 6);
    for (leader, members) in waves {
        assert_eq!(leader as usize, *members.first_key_value().unwrap().1);
        let ballot = |keep: &dyn Fn(u32, usize) -> bool| {
            members
                .iter()
                .fold(0u32, |mask, (&l, &i)| mask | (u32::from(keep(l, i)) << l))
        };
        let active: Vec<_> = members
            .iter()
            .filter(|(l, _)| **l & 3 != 0)
            .map(|(_, i)| *i)
            .collect();
        let values = active.iter().map(|i| data[2 * i]);
        let numbers = active
            .iter()
            .map(|i| f32::from_bits(data[2 * i + 1]))
            .filter(|f| !f.is_nan());
        let sign = |x: u32| if x & 8 != 0 { 1f32 } else { -1f32 };
        for (&lane, &i) in &members {
            let x = data[2 * i];
            let row = &got[32 * i..][..32];
            let mut want = [GUARD; 32];
            want[..2].copy_from_slice(&[lane, leader]);
            if lane & 3 != 0 {
                let peers = ballot(&|l, j| l & 3 != 0 && data[2 * j] & 7 == x & 7);
                want[4..8].copy_from_slice(&[peers, 0, 0, 0]);
                let prefix = members
                    .range(..lane)
                    .filter(|(l, _)| **l & 3 != 0)
                    .map(|(_, i)| data[2 * i]);
                let group = prefix.clone().filter(|v| *v & 7 == x & 7);
                // All float sums/products here are exactly representable.
                let sums = |it: Vec<u32>| {
                    let sum = it.iter().copied().map(sign).fold(0f32, |a, b| a + b);
                    let product = it.iter().copied().map(sign).product::<f32>();
                    [sum.to_bits(), product.to_bits()]
                };
                want[8..14].copy_from_slice(&[
                    group.clone().filter(|v| *v & 8 != 0).count() as u32,
                    group.clone().fold(0, u32::wrapping_add),
                    group.clone().fold(1, u32::wrapping_mul),
                    group.clone().fold(!0, |x, y| x & y),
                    group.clone().fold(0, |x, y| x | y),
                    group.clone().fold(0, |x, y| x ^ y),
                ]);
                want[14..16].copy_from_slice(&sums(group.collect()));
                for (slot, expected) in [
                    (16, numbers.clone().min_by(f32::total_cmp)),
                    (17, numbers.clone().max_by(f32::total_cmp)),
                ] {
                    want[slot] = if let Some(v) = expected {
                        v.to_bits()
                    } else {
                        assert!(f32::from_bits(row[slot]).is_nan());
                        row[slot]
                    };
                }
                want[18] = data[2 * active[0] + 1];
                want[19] = data[2 * i + 1];
                want[20..22].copy_from_slice(&sums(values.clone().collect()));
                want[22..24].copy_from_slice(&sums(prefix.collect()));
            }
            want[24] = (0..=(x & 15)).fold(0u32, |hash, j| {
                hash.wrapping_mul(31)
                    .wrapping_add(ballot(&|_, k| data[2 * k] & 15 >= j))
            });
            want[25] = ballot(&|_, _| true);
            assert_eq!(row, want, "index {i}, wave leader {leader}, lane {lane}");
        }
    }
}

#[test]
#[ignore = "requires a physical Metal 4 device"]
fn dispatch_crossing_forward_edges() {
    let g = Gpu::new();
    let rs = wave_root();
    let data: Vec<u32> = (0..32).map(|i| (i * 7) % 5).collect();
    for k in g.kernels(super::super::waves::FALLTHROUGH, &rs, false) {
        assert_eq!(k.pso.threadExecutionWidth(), 32);
        let got = dispatch(&g, &k, &rs, &data, 32 * 8, [1, 1, 1]);
        let mut observed: Vec<_> = got.chunks_exact(8).map(|r| r[0]).collect();
        let mask = |lo, hi| {
            observed.iter().enumerate().fold(0u32, |m, (l, &x)| {
                m | (u32::from((lo..=hi).contains(&x)) << l)
            })
        };
        for (lane, row) in got.chunks_exact(8).enumerate() {
            let mut want = [GUARD; 8];
            want[0] = row[0];
            if row[0] == 0 {
                want[1] = mask(0, 0);
            }
            match row[0] {
                0 | 1 => want[2] = mask(0, 1),
                2 => want[3] = mask(2, 2).trailing_zeros(),
                _ => want[4] = (mask(3, 4) & ((1 << lane) - 1)).count_ones(),
            }
            want[5] = !0;
            assert_eq!(row, want, "lane {lane}");
        }
        let mut expected = data.clone();
        expected.sort_unstable();
        observed.sort_unstable();
        assert_eq!(observed, expected);
    }
}

#[test]
#[ignore = "requires a physical Metal 4 device"]
fn dispatch_independent_loop_after_wave_prefix() {
    check_wave_prefix(false);
}

#[test]
#[ignore = "requires a physical Metal 4 device and Metal Shader Converter"]
fn dispatch_wave_prefix_against_reference() {
    check_wave_prefix(true);
}

fn check_wave_prefix(reference: bool) {
    let g = Gpu::new();
    let rs = wave_root();
    let opts = CompileOptions::default();
    let req = CompileRequest::new(super::super::waves::PREFIX_LOOP, Some(&rs), &opts);
    let mut kernels = Vec::new();
    for branch_regions in [false, true] {
        let t = translate_with_passes(
            &req,
            Passes {
                branch_regions,
                ..Passes::NONE
            },
        )
        .unwrap();
        kernels.push(g.native(&t));
    }
    if reference {
        kernels.push(g.reference(&req));
    }

    // The hardware may map thread indices to lanes differently. Use the
    // checked input permutation in the shader's own lane order for the
    // exclusive sum. Check untouched words even when every lane exits.
    for k in &kernels {
        assert_eq!(k.pso.threadExecutionWidth(), 32);
        for retired in [0u32, !0, 1, 0xaaaa_aaaa, 0x137c_a940, 0xffff_fffe] {
            let mut data: Vec<u32> = (0..32)
                .map(|i| (i * 13 % 32) + (((retired >> i) & 1) << 5))
                .collect();
            let got = dispatch(&g, k, &rs, &data, 32 * 8, [1, 1, 1]);
            let mut observed: Vec<_> = got.chunks_exact(8).map(|row| row[0]).collect();
            observed.sort_unstable();
            data.sort_unstable();
            assert_eq!(observed, data);
            let mask = got
                .chunks_exact(8)
                .enumerate()
                .fold(0u32, |m, (lane, row)| {
                    m | (u32::from(row[0] & 32 == 0) << lane)
                });
            let mut prefix = 0u32;
            for (lane, row) in got.chunks_exact(8).enumerate() {
                let x = row[0];
                let mut want = [GUARD; 8];
                want[0] = x;
                want[1] = !0;
                if x & 32 == 0 {
                    want[2] = mask;
                    want[3] = prefix;
                    want[4] = (0..(x & 15)).fold(x ^ prefix, |v, j| match (x + j) % 5 {
                        0 => v.wrapping_mul(37),
                        1 => v ^ j,
                        2 => v.wrapping_add(x),
                        3 => v >> 2,
                        _ => v.wrapping_sub(7),
                    });
                    prefix += x;
                }
                assert_eq!(row, want, "lane {lane}, retired indices {retired:#x}");
            }
        }
    }
}

#[test]
#[ignore = "requires a physical Metal 4 device"]
fn dispatch_after_divergent_selector_loop() {
    let g = Gpu::new();
    let rs = wave_root();
    let data: Vec<u32> = (0..32).map(|i| i * 13 % 32).collect();
    for k in g.kernels(super::super::waves::AFTER_LOOP, &rs, false) {
        assert_eq!(k.pso.threadExecutionWidth(), 32);
        let got = dispatch(&g, &k, &rs, &data, 32 * 8, [1, 1, 1]);
        let input: Vec<_> = got.chunks_exact(8).map(|r| r[0]).collect();
        let mut observed = input.clone();
        observed.sort_unstable();
        assert_eq!(observed, (0..32).collect::<Vec<_>>());
        let mut mask = 0u32;
        let mut sum = 0u32;
        let mut first = None;
        for (lane, &x) in input.iter().enumerate() {
            let value = (0..(x & 15)).fold(x, |v, j| match (x + j) % 5 {
                0 => v.wrapping_mul(37),
                1 => v ^ j,
                2 => v.wrapping_add(x),
                3 => v >> 2,
                _ => v.wrapping_sub(7),
            });
            assert_eq!(&got[lane * 8..][..3], &[x, !0, value]);
            if x & 16 == 0 {
                mask |= 1 << lane;
                sum = sum.wrapping_add(value);
                first.get_or_insert(value);
            }
        }
        for (lane, row) in got.chunks_exact(8).enumerate() {
            let mut want = [GUARD; 5];
            if mask & (1 << lane) != 0 {
                let rank = (mask & ((1 << lane) - 1)).count_ones();
                want[..4].copy_from_slice(&[mask, rank, first.unwrap(), sum]);
            }
            assert_eq!(row[3..], want, "lane {lane}");
        }
    }
}

fn append(reference: bool) {
    use super::super::waves::{CONDITIONAL, LEADER};
    let g = Gpu::new();
    let rs = wave_root();
    for (dxil, lists) in [(LEADER, 2), (CONDITIONAL, 1)] {
        for k in g.kernels(dxil, &rs, reference) {
            check_append(&g, &rs, &k, lists);
        }
    }
}

fn check_append(g: &Gpu, rs: &RootSignature, k: &Kernel, lists: usize) {
    let l = rs.layout();
    assert_eq!(k.pso.threadExecutionWidth(), 32);
    for pattern in 0..3 {
        let data: Vec<u32> = (0..94)
            .map(|i| match pattern {
                0 => i % 7, // holes, including the first physical lane
                1 => 1,     // every wave reserves zero selected entries
                _ => 3,     // both lists contain every invocation
            })
            .collect();
        let src = g.buffer(&bytes(&data));
        let mut want = vec![GUARD; 384];
        want[0] = 3;
        want[1] = 5;
        let dst = g.buffer(&bytes(&want));
        let mut root = l.new_argument_buffer();
        root.set_root_descriptor(l, 0, src.gpuAddress());
        root.set_root_descriptor(l, 1, dst.gpuAddress());
        g.dispatch(k, &root.bytes, &[&src, &dst], &[], [2, 1, 1]);
        assert_eq!(read(&src), data);
        let mut got = read(&dst);
        // Reservation order between waves is unspecified. Check each
        // counter, the exact multiset and every guard independently.
        for (counter, base, bits) in [(0, 4, 3), (1, 256, 1)].into_iter().take(lists) {
            let start = base + want[counter] as usize;
            for (i, &x) in data.iter().enumerate() {
                if x & bits == bits {
                    let slot = base + want[counter] as usize;
                    want[slot] = i as u32;
                    want[counter] += 1;
                }
            }
            got[start..base + want[counter] as usize].sort_unstable();
        }
        assert_eq!(got, want, "pattern {pattern}, reference {}", k.reference);
    }
}

#[test]
#[ignore = "requires a physical Metal 4 device"]
fn dispatch_leader_append() {
    append(false);
}

#[test]
#[ignore = "requires a physical Metal 4 device and the reference converter"]
fn dispatch_leader_append_against_reference() {
    append(true);
}

// A single wave has one reservation order. Index the input and payload by
// wave lane so the mapping of dispatch IDs to lanes does not affect the bytes.
fn weighted_append(reference: bool) {
    let g = Gpu::new();
    let rs = wave_root();
    let layout = rs.layout();
    let dxil = include_bytes!("../../fixtures/weighted_append.dxil");
    for k in g.kernels(dxil, &rs, reference) {
        assert_eq!(k.pso.threadExecutionWidth(), 32);
        let mut data = [1.0f32.to_bits(); 32];
        // The first surviving lane has a positive weight of 2^-24. It reserves
        // a slot even though its stored eight-bit weight rounds to zero.
        data[3] -= 1;
        data[7] = 0.5f32.to_bits();
        data[15] = 0.0f32.to_bits();
        data[18] = 2.0f32.to_bits();
        data[31] = 0.75f32.to_bits();
        let src = g.buffer(&bytes(&data));
        let mut expected = [GUARD; 40];
        expected[0] = 2;
        let dst = g.buffer(&bytes(&expected));
        let mut root = layout.new_argument_buffer();
        root.set_root_descriptor(layout, 0, src.gpuAddress());
        root.set_root_descriptor(layout, 1, dst.gpuAddress());
        g.dispatch(&k, &root.bytes, &[&src, &dst], &[], [1, 1, 1]);

        expected[0] = 6;
        expected[3..7].copy_from_slice(&[3 << 8, (7 << 8) | 128, (15 << 8) | 255, (31 << 8) | 64]);
        assert_eq!(read(&src), data);
        assert_eq!(read(&dst), expected, "reference {}", k.reference);
    }
}

#[test]
#[ignore = "requires a physical Metal 4 device"]
fn dispatch_weighted_append() {
    weighted_append(false);
}

#[test]
#[ignore = "requires a physical Metal 4 device and the reference converter"]
fn dispatch_weighted_append_against_reference() {
    weighted_append(true);
}

#[test]
#[ignore = "requires a physical Metal 4 device"]
fn dispatch_converged_group_barriers() {
    use super::super::waves::{SINGLE_SYNC, WIDTH_SYNC};
    let g = Gpu::new();
    let rs = wave_root();
    for k in g.kernels(SINGLE_SYNC, &rs, false) {
        ComputeWaveRequirement::from_dxil(SINGLE_SYNC)
            .unwrap()
            .check(k.pso.threadExecutionWidth())
            .unwrap();
        // Group zero takes the shared-memory path. The next two groups fail
        // different uniform predicates. The oracle is independent of which
        // invocation is assigned the first physical lane.
        let data: Vec<u32> = (0..96)
            .map(|i| match i / 32 {
                0 => 8 * i + 2,
                1 => i,
                _ => 8 * i + 7,
            })
            .collect();
        let mut want = data.clone();
        want[..32].reverse();
        assert_eq!(dispatch(&g, &k, &rs, &data, 96, [3, 1, 1]), want);
    }
    for k in g.kernels(WIDTH_SYNC, &rs, false) {
        ComputeWaveRequirement::from_dxil(WIDTH_SYNC)
            .unwrap()
            .check(k.pso.threadExecutionWidth())
            .unwrap();
        let data: Vec<u32> = (0..64).map(|i| i * 13 + 1).collect();
        let mut want = data.clone();
        want.rotate_left(32);
        assert_eq!(dispatch(&g, &k, &rs, &data, 64, [1, 1, 1]), want);
    }
}

fn counted_exit(reference: bool) {
    let g = Gpu::new();
    let rs = super::super::waves::two_buffers(RootDescriptorKind::Cbv);
    for k in g.kernels(super::super::waves::COUNTED_EXIT, &rs, reference) {
        assert_eq!(k.pso.threadExecutionWidth(), 32);
        for (rounds, bypass) in [(0usize, 0u32), (1, 0), (5, 0xa5a5_1010), (8, 0), (8, !0)] {
            let mut data = vec![0u32; 64];
            data[..3].copy_from_slice(&[rounds as u32, bypass, 37]);
            for j in 0..8 {
                data[4 + 4 * j] = 0x0101_0101u32 << j;
                data[5 + 4 * j] = 11 + j as u32;
            }
            let got = dispatch(&g, &k, &rs, &data, 32 * 4, [1, 1, 1]);
            // Derive lane ordering from the shader's saved group indices.
            let (mut seen, mut mask, mut sum) = (0u32, 0u32, 0u32);
            for (lane, row) in got.chunks_exact(4).enumerate() {
                let i = row[0];
                assert!(i < 32);
                seen |= 1 << i;
                let skip = bypass & (1 << i) != 0;
                if skip || (i % 8) >= rounds as u32 {
                    mask |= 1 << lane;
                    sum += i
                        + 37
                        + if skip {
                            0
                        } else {
                            (0..rounds as u32).map(|j| 11 + j).sum()
                        };
                }
            }
            assert_eq!(seen, !0);
            for (lane, row) in got.chunks_exact(4).enumerate() {
                let want = if mask & (1 << lane) != 0 {
                    [mask, (mask & ((1 << lane) - 1)).count_ones(), sum]
                } else {
                    [GUARD; 3]
                };
                assert_eq!(
                    row[1..],
                    want,
                    "rounds {rounds} bypass {bypass:#x} lane {lane}"
                );
            }
        }
    }
}

#[test]
#[ignore = "requires a physical Metal 4 device"]
fn dispatch_counted_exit() {
    counted_exit(false);
}

#[test]
#[ignore = "requires a physical Metal 4 device and MSC"]
fn dispatch_counted_exit_reference() {
    counted_exit(true);
}
