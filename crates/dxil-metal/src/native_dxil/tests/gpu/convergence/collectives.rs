use super::*;
use crate::native_dxil::tests::convergence::collectives::*;

fn iterations(g: &Gpu, reference: bool) {
    // One full wave per group. No dependence on its physical lane order.
    let values: Vec<u32> = (0..128)
        .map(|p| match p / 32 {
            0 => 0,
            1 => 1 + 8 * p,
            2 => p % 11,
            _ => p ^ 15,
        })
        .collect();
    let mut expected = vec![];
    for group in values.chunks_exact(32) {
        let mut out = [[0u32; 2]; 32];
        for k in 0..7 {
            let terms: Vec<_> = group
                .iter()
                .enumerate()
                .filter(|(_, x)| (**x & 7) > k)
                .map(|(lane, &x)| {
                    let t = match (x + k) & 3 {
                        0 => (x + 5) ^ (k + 7),
                        1 => x ^ (k + 7),
                        2 => x * 2,
                        _ => 37,
                    };
                    (lane, t)
                })
                .collect();
            let sum: u32 = terms.iter().map(|(_, t)| t).sum();
            let max = terms
                .iter()
                .filter(|(_, t)| t & 1 != 0)
                .map(|&(lane, _)| group[lane])
                .max();
            for (lane, t) in terms {
                out[lane][0] += sum;
                if t & 1 != 0 {
                    out[lane][1] += max.unwrap();
                }
            }
        }
        for (lane, &x) in group.iter().enumerate() {
            expected.extend(if x == 0 { [GUARD; 2] } else { out[lane] });
        }
    }
    compute(g, ITERATION, &values, &expected, reference);
}

fn bypass(g: &Gpu, reference: bool, partial: bool) {
    // Partial participation has no D3D oracle. Exercise the native guard
    // separately with symmetric lane pairs so every actual read has a writer.
    let values: Vec<u32> = (0..256)
        .map(|p| {
            if p / 64 == 1 || (partial && (p ^ (p >> 1)) & 1 == 0) {
                0
            } else {
                p + 7
            }
        })
        .collect();
    let expected: Vec<_> = values
        .iter()
        .enumerate()
        .flat_map(|(p, &x)| {
            if x == 0 {
                [GUARD; 2]
            } else {
                [
                    values[p ^ 63] + (63 - p as u32 % 64),
                    GUARD.wrapping_add(x + 1),
                ]
            }
        })
        .collect();
    compute(g, BYPASS, &values, &expected, reference);
}

fn phases(g: &Gpu, reference: bool) {
    // Only the last wave sets the first flag. Only the first wave sets
    // the second. The whole group must exit together or exchange across
    // the wave boundary. Compare identical concurrent stores as an
    // observed result, without assuming they are race-free in the input.
    let values: Vec<u32> = (0..256)
        .map(|p| {
            let bits = if p % 64 < 32 { 2 } else { 1 };
            4 * p + (bits & (p / 64))
        })
        .collect();
    let expected: Vec<_> = values
        .iter()
        .enumerate()
        .flat_map(|(p, &x)| {
            if p / 64 == 3 {
                [values[p ^ 32], x]
            } else {
                [GUARD; 2]
            }
        })
        .collect();
    compute(g, REPUBLISH, &values, &expected, reference);
}

fn append(g: &Gpu, reference: bool) {
    let values: Vec<u32> = (0..256)
        .map(|p| {
            if p % 64 < [0, 1, 37, 64][p as usize / 64] {
                p + 1
            } else {
                0
            }
        })
        .collect();
    let mut expected = vec![GUARD; 512];
    for (n, group) in values.chunks_exact(64).enumerate() {
        expected[128 * n] = group.iter().filter(|&&x| x != 0).count() as u32;
        expected[128 * n + 1] = group.iter().sum();
    }
    compute(g, INITIALIZED, &values, &expected, reference);
    // The source of APPEND does not specify the first ticket. Check our
    // chosen representation against the initialized control. Running a
    // different compiler on uninitialized storage would not be an oracle.
    if !reference {
        compute(g, APPEND, &values, &expected, false);
    }
}

#[test]
#[ignore = "requires physical Metal 4"]
fn dispatch_collectives() {
    let g = Gpu::new();
    iterations(&g, false);
    bypass(&g, false, false);
    bypass(&g, false, true);
    phases(&g, false);
    append(&g, false);
}

#[test]
#[ignore = "requires physical Metal 4 and the reference converter"]
fn compare_collectives() {
    let g = Gpu::new();
    iterations(&g, true);
    bypass(&g, true, false);
    phases(&g, true);
    append(&g, true);
}
