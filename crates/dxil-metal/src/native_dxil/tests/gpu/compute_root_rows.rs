use super::super::{compute_root_rows::ROWS, waves::two_buffers};
use super::*;

#[test]
#[ignore = "requires physical Metal 4 and the Metal compiler"]
fn static_compute_root_rows_preserve_words_and_collectives() {
    let g = Gpu::new();
    let rs = two_buffers(RootDescriptorKind::Cbv);
    let opts = CompileOptions::default();
    let req = CompileRequest::new(ROWS, Some(&rs), &opts);
    let kernels = [false, true].map(|compute_root_rows| {
        let t = translate_with_passes(
            &req,
            Passes {
                compute_root_rows,
                ..Passes::default()
            },
        )
        .unwrap();
        assert_eq!(t.msl.contains("pf_zero_root[512]"), compute_root_rows);
        let k = g.native(&t);
        assert_eq!(k.pso.threadExecutionWidth(), 32);
        k
    });
    check_words(&g, &rs, &kernels);
}

#[test]
#[ignore = "requires a physical Metal 4 device and the reference converter"]
fn reference_static_compute_root_rows() {
    let g = Gpu::new();
    let rs = two_buffers(RootDescriptorKind::Cbv);
    let opts = CompileOptions::default();
    let req = CompileRequest::new(ROWS, Some(&rs), &opts);
    let kernel = g.reference(&req);
    assert_eq!(kernel.pso.threadExecutionWidth(), 32);
    check_words(&g, &rs, &[kernel]);
}

fn check_words(g: &Gpu, rs: &RootSignature, kernels: &[Kernel]) {
    let layout = rs.layout();
    // The root ends after tail.y. Include nonzero data in all holes.
    let mut data: Vec<_> = (1u32..=510).map(|i| i.wrapping_mul(0x9e37_79b9)).collect();
    data[65] = 0x8000_0000;
    data[67] = 0x7fc0_0123;
    data[504] = 0x0000_0001;
    data[506] = 0xff80_0000;
    let src = g.buffer(&bytes(&data));
    for k in kernels {
        // A null root is an emitter fault injection only. Runtime admission
        // still rejects null and insufficiently backed root descriptors.
        for va in [src.gpuAddress(), 0] {
            if k.reference && va == 0 {
                continue;
            }
            let dst = g.buffer(&[0xcd; 132 * 4]);
            let mut root = layout.new_argument_buffer();
            root.set_root_descriptor(layout, 0, va);
            root.set_root_descriptor(layout, 1, dst.gpuAddress());
            g.dispatch(k, &root.bytes, &[&src, &dst], &[], [1, 1, 1]);
            let word = |j: usize| if va == 0 { 0 } else { data[j] };
            let fields = |i: usize| {
                if i & 1 == 0 {
                    [word(65), word(67)]
                } else {
                    [word(504), word(506)]
                }
            };
            let sum = 496 + 16 * ((word(67) & 255) + (word(506) & 255));
            let mut expected = [0xcdcd_cdcd; 132];
            for i in 0..32 {
                let [x, y] = fields(i);
                let peer = 31 - i;
                let exchange = peer as u32 ^ fields(peer)[0] ^ word(509);
                expected[4 * i..4 * i + 4].copy_from_slice(&[x, y, exchange, sum ^ word(508)]);
            }
            assert_eq!(read(&dst), expected, "root={va:#x}");
            assert_eq!(read(&src), data);
        }
    }
}
