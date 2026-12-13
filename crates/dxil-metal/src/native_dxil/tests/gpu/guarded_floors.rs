use super::super::guarded_floors::{layout, CODE};
use super::*;

fn check(g: &Gpu, k: &Kernel, rs: &RootSignature) {
    let mut words = vec![];
    let mut expected = vec![];
    let last = f32::from_bits(1.0f32.to_bits() - 1);
    let upper = 4294967296.0f32;
    let below = f32::from_bits(upper.to_bits() - 1);
    let mut cases = vec![
        ([0.0, 0.0, 0.0], [1, 1, 1]),
        ([-0.0, last, 0.5], [1, 1, 1]),
        ([below, 2147483648.0, 16777216.0], [u32::MAX; 3]),
        ([upper, 1., 1.], [u32::MAX; 3]),
        ([1., 2., 3.], [2, 3, 3]),
        ([1., -1., 1.], [4; 3]),
        ([0., 0., 0.], [0, 1, 1]),
        ([last / 3., 1. / 3., 2. / 3.], [1; 3]),
    ];
    // Ordered comparisons with nonfinite inputs exercise our checked path.
    // Do not impose results on an independent fast-math implementation.
    if !k.reference {
        for x in [f32::NAN, f32::INFINITY, f32::NEG_INFINITY, -0.25] {
            for d in 0..3 {
                let mut p = [0.5; 3];
                p[d] = x;
                cases.push((p, [u32::MAX; 3]));
            }
        }
    }
    // Traverse the same cells at every permitted loop length. Include
    // non-dyadic coordinates to exercise rounding at child boundaries.
    for i in 0..128u32 {
        let coord = |j: u32| ((i * 0x7149 + j * 0x7939) % 65537) as f32 / 1009.0;
        cases.push(([coord(1), coord(2), coord(3)], [65; 3]));
    }
    for (p, size) in cases {
        for steps in 0..16u32 {
            let bits = p.map(f32::to_bits);
            let marker = 0xacdc0000 | steps;
            words.extend(bits);
            words.push(marker);
            words.extend(size);
            words.push(u32::MAX);
            if !(0..3).all(|j| p[j] >= 0. && p[j] < size[j] as f32) {
                expected.extend(bits);
                expected.push(marker);
                expected.extend(size);
                expected.push(0);
                continue;
            }
            expected.extend(p.map(|x| x.floor() as u32));
            let mut residual = p.map(|x| x - x.floor());
            let mut mask = 0u32;
            for _ in 0..steps {
                let next = residual.map(|x| x * 3.);
                let [x, y, z] = next.map(|p| p.floor() as u32);
                let index = x + 3 * y + 9 * z;
                assert!(index <= 26);
                mask |= 1u32 << index;
                residual = next.map(|x| x - x.floor());
            }
            expected.push(mask);
            expected.extend(residual.map(f32::to_bits));
            expected.push(marker);
        }
    }
    let count = words.len() / 8;
    assert_eq!(count % 8, 0);
    let length = u64::try_from(words.len() * 4).unwrap();
    words.extend([0xfacefeed; 8]);
    expected.extend([0xfacefeed; 8]);
    let data = g.buffer(&bytes(&words));
    let table = g.table(&[Slot::buffer(data.gpuAddress(), length)]);
    let l = rs.layout();
    let mut root = l.new_argument_buffer();
    root.set_descriptor_table(l, 0, table.gpuAddress());
    g.dispatch(
        k,
        &root.bytes,
        &[&table, &data],
        &[],
        [u32::try_from(count / 8).unwrap(), 1, 1],
    );
    let result = read(&data);
    assert_eq!(result.len(), expected.len());
    for (i, (got, want)) in result
        .chunks_exact(8)
        .zip(expected.chunks_exact(8))
        .enumerate()
    {
        assert_eq!(
            got,
            want,
            "record {i}, source {:?}",
            &words[8 * i..8 * i + 8]
        );
    }
}

#[test]
#[ignore = "requires a physical Metal 4 device"]
fn dispatch_guarded_floors() {
    let g = Gpu::new();
    let opts = CompileOptions::default();
    let rs = layout();
    let req = CompileRequest::new(CODE, Some(&rs), &opts);
    for base in [
        Passes::NONE,
        Passes {
            branch_regions: true,
            predicated_scalars: true,
            ..Passes::default()
        },
    ] {
        for guarded_floors in [false, true] {
            let t = translate_with_passes(
                &req,
                Passes {
                    guarded_floors,
                    ..base
                },
            )
            .unwrap();
            assert_eq!(
                t.optimizations
                    .iter()
                    .filter(|o| o.pass == "guarded_floors")
                    .count(),
                if guarded_floors { 7 } else { 0 }
            );
            check(&g, &g.native(&t), &rs);
        }
    }
}

#[test]
#[ignore = "requires a physical Metal 4 device and the reference converter"]
fn reference_guarded_floors() {
    let g = Gpu::new();
    let opts = CompileOptions::default();
    let rs = layout();
    let req = CompileRequest::new(CODE, Some(&rs), &opts);
    check(&g, &g.reference(&req), &rs);
}
