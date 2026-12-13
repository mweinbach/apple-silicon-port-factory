//! Execute both paths on the same buffers. Deliberately short descriptors are
//! emitter fault injections, separate from the runtime's whole-record checks.
use super::*;

fn word_kernels(g: &Gpu, shader: &[u8], rs: &RootSignature) -> Vec<Kernel> {
    let opts = CompileOptions::default();
    let req = CompileRequest::new(shader, Some(rs), &opts);
    [(false, false), (true, false), (true, true)]
        .into_iter()
        .filter(|&(_, limits)| !limits || shader == GUARD)
        .map(|(structured_words, record_limits)| {
            let t = translate_with_passes(
                &req,
                Passes {
                    structured_words,
                    record_limits,
                    ..Passes::default()
                },
            )
            .unwrap();
            assert_eq!(
                t.msl.contains("uint pf_base = min("),
                structured_words && !record_limits
            );
            assert_eq!(t.msl.contains("uint pf_base = v"), record_limits);
            g.native(&t)
        })
        .collect()
}

#[test]
#[ignore = "requires physical Metal 4"]
fn structured_words_preserve_null_partial_and_wrapped_indices() {
    let g = Gpu::new();
    let rs = guard_root();
    let layout = rs.layout();
    // The first three oversized keys would read the nonzero word at
    // index one if byte addressing wrapped at 32 bits.
    let kernels = word_kernels(&g, GUARD, &rs);
    for input in [
        [7, 0x4000_0001, 0, 0x8000_0001, 8, 0xc000_0001, 1, u32::MAX],
        [7, 0, 2, 5, 8, 7, 1, 6],
    ] {
        let src = g.buffer(&bytes(&input));
        for k in &kernels {
            for (addr, limit) in [
                (0, 32),
                (src.gpuAddress(), 0),
                (src.gpuAddress(), 31),
                (src.gpuAddress(), 32),
            ] {
                let dst = g.buffer(&[0xcd; 18 * 4]);
                let table = g.table(&[
                    Slot::buffer(addr, 0xabcd_0101_0000_0000 | limit),
                    Slot::buffer(dst.gpuAddress(), 64),
                ]);
                let mut root = layout.new_argument_buffer();
                root.set_descriptor_table(layout, 0, table.gpuAddress());
                g.dispatch(k, &root.bytes, &[&src, &dst, &table], &[], [1, 1, 1]);
                let fetch = |i: u32| {
                    if addr != 0 && 4 * u64::from(i) + 4 <= limit {
                        input[i as usize]
                    } else {
                        0
                    }
                };
                let mut expected = [0xcdcd_cdcd; 18];
                for lane in 0..8 {
                    let key = fetch(lane as u32);
                    expected[2 * lane] = u32::from(key != 0);
                    if key != 0 && lane & 1 != 0 {
                        expected[2 * lane + 1] = fetch(key).wrapping_pow(2);
                    }
                }
                assert_eq!(read(&dst), expected, "addr={addr:#x} limit={limit}");
            }
        }
    }
}

#[test]
#[ignore = "requires physical Metal 4"]
fn structured_words_check_each_lane_against_the_byte_limit() {
    let g = Gpu::new();
    let rs = control_root();
    let layout = rs.layout();
    let input: Vec<u32> = (0..16).map(|i| 0x7fc0_0100 + i).collect();
    let src = g.buffer(&bytes(&input));
    let salt = 0xfedc_ba98u32;
    for k in word_kernels(&g, CONTROL, &rs) {
        for limit in [0, 1, 3, 4, 5, 6, 7, 8, 11, 12, 15, 16, 59, 60, 63, 64] {
            let dst = g.buffer(&[0xcd; 34 * 4]);
            let mut slots = [Slot::NULL; 5];
            slots[3] = Slot::buffer(src.gpuAddress(), 0x1234_5678_0000_0000 | limit);
            slots[4] = Slot::buffer(dst.gpuAddress(), 128);
            let table = g.table(&slots);
            let mut root = layout.new_argument_buffer();
            root.set_constants(layout, 0, 0, &[8, 0, salt]);
            root.set_descriptor_table(layout, 1, table.gpuAddress());
            g.dispatch(&k, &root.bytes, &[&src, &dst, &table], &[], [1, 1, 1]);
            let fetch = |i: usize| {
                if i * 4 + 4 <= limit as usize {
                    input[i]
                } else {
                    0
                }
            };
            let mut expected = [0xcdcd_cdcd; 34];
            for lane in 0..8 {
                let x = fetch(2 * lane);
                let y = fetch(2 * lane + 1);
                let record = if lane & 1 == 0 {
                    [x, y, salt]
                } else {
                    [y, x, salt.wrapping_mul(33) ^ x]
                };
                expected[4 * lane..4 * lane + 3].copy_from_slice(&record);
            }
            assert_eq!(read(&dst), expected, "limit={limit}");
        }
    }
}

#[test]
#[ignore = "requires physical Metal 4"]
fn grouped_compute_records_preserve_partial_words_and_skip_wrapped_indices() {
    let g = Gpu::new();
    let rs = guard_root();
    let opts = CompileOptions::default();
    let req = CompileRequest::new(super::super::structured_words::RECORD, Some(&rs), &opts);
    let layout = rs.layout();
    let input: Vec<u32> = (0u32..120)
        .map(|i| i.wrapping_mul(0x9e37_79b9) ^ 0x7fc0_0101)
        .collect();
    let src = g.buffer(&bytes(&input));
    for (structured_words, record_reads, record_tails) in [
        (false, false, false),
        (true, false, false),
        (true, true, false),
        (true, true, true),
    ] {
        let t = translate_with_passes(
            &req,
            Passes {
                structured_words,
                record_reads,
                record_tails,
                ..Passes::default()
            },
        )
        .unwrap();
        assert_eq!(t.msl.contains("pf_partial_record("), record_reads);
        assert_eq!(
            t.optimizations.iter().any(|o| o.pass == "record_tails"),
            record_tails
        );
        let k = g.native(&t);
        for (addr, limits) in [
            (0, vec![0, 40, 480, u32::MAX]),
            (
                src.gpuAddress(),
                (0..=43)
                    .chain([79, 80, 81, 439, 440, 441, 476, 479, 480])
                    .collect(),
            ),
        ] {
            for limit in limits {
                let dst = g.buffer(&[0xcd; 194 * 4]);
                let table = g.table(&[
                    Slot::buffer(addr, 0xabcd_0101_0000_0000 | u64::from(limit)),
                    Slot::buffer(dst.gpuAddress(), 192 * 4),
                ]);
                let mut root = layout.new_argument_buffer();
                root.set_descriptor_table(layout, 0, table.gpuAddress());
                g.dispatch(&k, &root.bytes, &[&src, &dst, &table], &[], [1, 1, 1]);
                let mut expected = [0xcdcd_cdcd; 194];
                for lane in 0..16 {
                    let index = if lane < 12 {
                        lane as u64
                    } else {
                        [0xffff_ffff, 0x2000_0000, 107374183, 0x8000_0000][lane - 12]
                    };
                    for field in 0..10 {
                        let word = index * 10 + field as u64;
                        expected[lane * 12 + field] =
                            if addr != 0 && word * 4 + 4 <= u64::from(limit) {
                                input[word as usize]
                            } else {
                                0
                            };
                    }
                }
                assert_eq!(read(&src), input);
                assert_eq!(read(&dst), expected, "addr={addr:#x} limit={limit}");
            }
        }
    }
}
