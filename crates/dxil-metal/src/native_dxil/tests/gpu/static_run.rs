use super::*;

#[test]
#[ignore = "requires physical Metal 4 and the Metal compiler"]
fn preserve_every_prefix_of_a_static_run() {
    let g = Gpu::new();
    let rs = guard_root();
    let layout = rs.layout();
    let opts = CompileOptions::default();
    let req = CompileRequest::new(super::super::static_run::CODE, Some(&rs), &opts);
    let input: Vec<_> = (0..32_u32)
        .map(|n| {
            if n % 4 == 0 {
                (0x3c00 + (n / 4) % 2 * 0x400) << 16 | n
            } else {
                0xf700_0000 | n * 0x101
            }
        })
        .collect();
    let src = g.buffer(&bytes(&input));
    for static_runs in [false, true] {
        let t = translate_with_passes(
            &req,
            Passes {
                structured_words: true,
                record_reads: true,
                static_fields: true,
                static_runs,
                ..Passes::NONE
            },
        )
        .unwrap();
        assert_eq!(t.msl.contains("static structured fields"), static_runs);
        let k = g.native(&t);
        for (addr, limits) in [
            (0, vec![0, 48, 112, 128, u32::MAX]),
            (src.gpuAddress(), (0..=128).collect()),
        ] {
            for size in limits {
                let dst = g.buffer(&[0xcd; 28 * 4]);
                let table = g.table(&[
                    Slot::buffer(addr, 0x517d_0000_0000_0000 | u64::from(size)),
                    Slot::buffer(dst.gpuAddress(), 96),
                ]);
                let mut root = layout.new_argument_buffer();
                root.set_descriptor_table(layout, 0, table.gpuAddress());
                g.dispatch(&k, &root.bytes, &[&src, &dst, &table], &[], [1, 1, 1]);
                let mut want = [0xcdcd_cdcd; 28];
                for (i, w) in want[..24].iter_mut().enumerate() {
                    let j = i + 8;
                    let raw = if addr != 0 && (j + 1) * 4 <= size as usize {
                        input[j]
                    } else {
                        0
                    };
                    *w = if i < 20 && i % 4 == 0 {
                        // The half arguments are 0, 1 or 2. Use the exact
                        // binary32 powers, independent of Metal's exp2.
                        match raw >> 16 {
                            0 => 1.0_f32,
                            0x3c00 => 2.0,
                            0x4000 => 4.0,
                            _ => unreachable!(),
                        }
                        .to_bits()
                    } else {
                        raw
                    };
                }
                assert_eq!(
                    read(&dst),
                    want,
                    "runs={static_runs} addr={addr:#x} size={size}"
                );
                assert_eq!(read(&src), input);
            }
        }
    }
}
