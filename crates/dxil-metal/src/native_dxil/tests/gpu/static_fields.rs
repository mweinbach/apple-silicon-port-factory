use super::*;

#[test]
#[ignore = "requires physical Metal 4 and the Metal compiler"]
fn static_fields_preserve_every_trailing_word_and_wrapped_index() {
    let g = Gpu::new();
    let rs = guard_root();
    let layout = rs.layout();
    let opts = CompileOptions::default();
    let req = CompileRequest::new(super::super::static_fields::CODE, Some(&rs), &opts);
    let input: Vec<_> = (1..=25u32).map(|i| i.wrapping_mul(0x9e37_79b9)).collect();
    let src = g.buffer(&bytes(&input));
    for static_fields in [false, true] {
        let t = translate_with_passes(
            &req,
            Passes {
                structured_words: true,
                record_reads: false,
                static_fields,
                ..Passes::default()
            },
        )
        .unwrap();
        assert_eq!(t.msl.contains("pf_partial_record("), static_fields);
        let k = g.native(&t);
        // Null pointers, partial final elements and unaligned byte limits
        // deliberately exercise the emitter beyond runtime admission.
        for (addr, limits) in [
            (0, vec![0, 20, 100, u32::MAX]),
            (src.gpuAddress(), (0..=21).chain(79..=100).collect()),
        ] {
            for size in limits {
                let dst = g.buffer(&[0xcd; 20 * 4]);
                let table = g.table(&[
                    Slot::buffer(addr, 0x917b_0000_0000_0000 | u64::from(size)),
                    Slot::buffer(dst.gpuAddress(), 64),
                ]);
                let mut root = layout.new_argument_buffer();
                root.set_descriptor_table(layout, 0, table.gpuAddress());
                g.dispatch(&k, &root.bytes, &[&src, &dst, &table], &[], [1, 1, 1]);
                let mut want = [0xcdcd_cdcd; 20];
                for (n, index) in [0u64, 4, 0x4000_0000, 0].into_iter().enumerate() {
                    for j in 0..4 {
                        let first = 20 * index + 4 + j as u64 * 4;
                        want[4 * n + j] = if addr != 0 && first + 4 <= u64::from(size) {
                            input[(first / 4) as usize]
                        } else {
                            0
                        };
                    }
                }
                assert_eq!(read(&dst), want, "addr={addr:#x} size={size}");
                assert_eq!(read(&src), input);
            }
        }
    }
}
