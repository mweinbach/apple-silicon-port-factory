use super::super::identities::{PRECISE, SAT};
use super::*;

fn run(reference: bool) {
    let g = Gpu::new();
    let rs = super::super::waves::two_buffers(RootDescriptorKind::Srv);
    let opts = CompileOptions::default();
    // Repeat the corpus in each component. Include both NaN classes and
    // signs, both zeros, and the words next to the saturation bounds.
    let mut data = Vec::new();
    for sign in [0u32, 0x8000_0000] {
        for word in [
            0,
            0x0080_0000,
            0x3e00_0000,
            0x3f7f_ffff,
            0x3f80_0000,
            0x3f80_0001,
            0x7f7f_ffff,
            0x7f80_0000,
            0x7fc0_0123,
            0x7fa0_0123,
        ] {
            data.extend([sign | word; 4]);
        }
    }
    let expected: Vec<_> = data
        .iter()
        .map(|&bits| {
            if bits > 0x7f80_0000 {
                0
            } else {
                bits.min(0x3f80_0000)
            }
        })
        .collect();
    let dispatch = |k: &Kernel| {
        super::waves::dispatch(
            &g,
            k,
            &rs,
            &data,
            data.len(),
            [(data.len() / 4).try_into().unwrap(), 1, 1],
        )
    };
    for code in [SAT, PRECISE] {
        let req = CompileRequest::new(code, Some(&rs), &opts);
        for (scalar_identities, native_saturate, ordered_saturate) in [
            (false, false, false),
            (true, false, false),
            (false, true, false),
            (true, true, false),
            (false, false, true),
            (true, false, true),
        ] {
            let t = translate_with_passes(
                &req,
                Passes {
                    scalar_identities,
                    native_saturate,
                    ordered_saturate,
                    ..Passes::default()
                },
            )
            .unwrap();
            assert_eq!(dispatch(&g.native(&t)), expected);
        }
        if reference {
            assert_eq!(dispatch(&g.reference(&req)), expected);
        }
    }
}

#[test]
#[ignore = "requires physical Metal 4 and the Metal compiler"]
fn saturate_special_words() {
    run(false)
}

#[test]
#[ignore = "requires physical Metal 4 and the reference converter"]
fn compare_saturate_special_words() {
    run(true)
}

#[test]
#[ignore = "requires physical Metal 4 and the Metal compiler"]
fn reversed_min_max_preserves_the_nan_result() {
    use super::super::identities::CLAMPS;
    let g = Gpu::new();
    let rs = super::super::waves::two_buffers(RootDescriptorKind::Srv);
    let opts = CompileOptions::default();
    let mut data = Vec::new();
    let mut expected = Vec::new();
    const ONE: u32 = 0x3f80_0000;
    for sign in [0, 0x8000_0000] {
        for word in [
            0,
            0x0080_0000,
            0x3f7f_ffff,
            ONE,
            0x3f80_0001,
            0x7f7f_ffff,
            0x7f80_0000,
            0x7f80_0001,
            0x7fbf_ffff,
            0x7fc0_0000,
            0x7fff_ffff,
        ] {
            let x = sign | word;
            data.extend([x, 0xcccc_cccc, 0xdddd_dddd, 0xeeee_eeee]);
            // Use integer encodings so the CPU never converts or quiets
            // signaling NaNs. The two nested clamps differ on every NaN.
            let (upper, lower, high, low) = if word > 0x7f80_0000 {
                (ONE, 0, ONE, 0)
            } else if sign != 0 {
                (x, 0, 0, 0)
            } else {
                (word.min(ONE), word, word.min(ONE), word.min(ONE))
            };
            expected.extend([high, low, upper, lower]);
        }
    }
    for (ordered_saturate, native_saturate) in [(false, false), (true, false), (false, true)] {
        let t = translate_with_passes(
            &CompileRequest::new(CLAMPS, Some(&rs), &opts),
            Passes {
                ordered_saturate,
                native_saturate,
                scalar_identities: true,
                ..Passes::default()
            },
        )
        .unwrap();
        assert_eq!(
            super::waves::dispatch(
                &g,
                &g.native(&t),
                &rs,
                &data,
                data.len(),
                [(data.len() / 4).try_into().unwrap(), 1, 1]
            ),
            expected
        );
    }
}
