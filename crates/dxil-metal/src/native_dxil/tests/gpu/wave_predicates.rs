use super::super::{wave_predicates::CODE, waves::wave_root};
use super::*;

fn check(reference: bool) {
    let g = Gpu::new();
    let opts = CompileOptions::default();
    let rs = wave_root();
    let req = CompileRequest::new(CODE, Some(&rs), &opts);
    let mut kernels = vec![];
    if reference {
        kernels.push(g.reference(&req));
    } else {
        for checked_wave_width in [false, true] {
            for wave_predicates in [false, true] {
                let t = translate_with_passes(
                    &req,
                    Passes {
                        checked_wave_width,
                        wave_predicates,
                        ..Passes::default()
                    },
                )
                .unwrap();
                assert_eq!(
                    t.optimizations.iter().any(|o| o.pass == "wave_predicates"),
                    wave_predicates
                );
                kernels.push(g.native(&t));
            }
        }
    }
    // Exercise uniform and mixed inputs, both full and partial waves, and
    // lanes excluded by the inner branch. The group barrier protects a
    // reverse-indexed read crossing the boundary between the two waves.
    let mut input = Vec::new();
    let mut expected = Vec::new();
    for group in 0..8u32 {
        let data: Vec<u32> = (0..45u32)
            .map(|i| match group {
                0 => 0,
                1 => u32::MAX,
                2 => {
                    if i & 3 == 0 {
                        64
                    } else {
                        128
                    }
                }
                3 => {
                    if i == 1 || i == 43 {
                        64
                    } else {
                        128
                    }
                }
                _ => (i * 137 + group * 47) ^ (i << group),
            })
            .collect();
        for i in 0..45 {
            let start = (i / 32) * 32;
            let active = (start..(start + 32).min(45)).filter(|j| j & 3 != 0);
            let any = active.clone().any(|j| data[j] & 64 != 0);
            let all = active.clone().all(|j| data[j] & 128 != 0);
            let mask = if i & 3 == 0 {
                0
            } else {
                u32::from(data[i] >= 29)
                    | (u32::from(data[i] < 113) << 1)
                    | (u32::from(any) << 2)
                    | (u32::from(all) << 3)
            };
            let x = data[44 - i];
            expected.extend([(x >> 2) & 1 | (u32::from(x < 42) << 1), mask]);
        }
        input.extend(data);
    }
    let wave = ComputeWaveRequirement::from_dxil(CODE).unwrap();
    for k in kernels {
        wave.check(k.pso.threadExecutionWidth()).unwrap();
        let result = super::waves::dispatch(&g, &k, &rs, &input, expected.len(), [8, 1, 1]);
        assert_eq!(result, expected);
    }
}

#[test]
#[ignore = "requires a physical Metal 4 device"]
fn dispatch_wave_predicates() {
    check(false);
}

#[test]
#[ignore = "requires a physical Metal 4 device and the reference converter"]
fn reference_wave_predicates() {
    check(true);
}
