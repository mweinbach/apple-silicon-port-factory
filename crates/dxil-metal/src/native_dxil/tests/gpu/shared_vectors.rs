use super::super::{shared_vectors::EXCHANGE, storage::uav};
use super::*;

fn exchange(reference: bool) {
    const GROUPS: u32 = 17;
    const GUARD: u32 = 0xdeaf_bead;
    let g = Gpu::new();
    let rs = root(vec![uav(0)]);
    let layout = rs.layout();
    let opts = CompileOptions::default();
    let req = CompileRequest::new(EXCHANGE, Some(&rs), &opts);
    let mut kernels = vec![];
    for shared_vectors in [false, true] {
        let t = translate_with_passes(
            &req,
            Passes {
                shared_vectors,
                ..Passes::default()
            },
        )
        .unwrap();
        assert_eq!(t.msl.contains("threadgroup uint4"), shared_vectors);
        kernels.push(g.native(&t));
    }
    if reference {
        kernels.push(g.reference(&req));
    }
    let mut expected = Vec::new();
    for group in 0..GROUPS {
        for lane in 0..64 {
            let source = lane ^ 37;
            let word = (group * 64 + source).wrapping_mul(0x9e37_79b9);
            expected.extend([word, !word, word ^ 0x8000_0000, 0x7fc0_0001 + source]);
        }
    }
    expected.extend([GUARD; 19]);
    for k in kernels {
        let dst = g.buffer(&bytes(&vec![GUARD; expected.len()]));
        let mut root = layout.new_argument_buffer();
        root.set_root_descriptor(layout, 0, dst.gpuAddress());
        g.dispatch(&k, &root.bytes, &[&dst], &[], [GROUPS, 1, 1]);
        assert_eq!(read(&dst), expected);
    }
}

#[test]
#[ignore = "requires physical Metal 4"]
fn exchange_native() {
    exchange(false);
}

#[test]
#[ignore = "requires physical Metal 4 and the reference converter"]
fn exchange_reference() {
    exchange(true);
}
