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
        for (scalar_identities, native_saturate) in
            [(false, false), (true, false), (false, true), (true, true)]
        {
            let t = translate_with_passes(
                &req,
                Passes {
                    scalar_identities,
                    native_saturate,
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
