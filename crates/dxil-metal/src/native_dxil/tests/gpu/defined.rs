//! Compare both native paths and the compatibility producer independently
//! against every expected word, including skipped groups and trailing guards.
use super::super::defined::{CARRY, PICK, PUBLISH, TINT};
use super::*;

const SENTINEL: u32 = 0xcdcd_cdcd;

fn check(g: &Gpu, shader: &[u8], groups: u32, input: &[u32], expected: &[u32], reference: bool) {
    let rs = guard_root();
    let l = rs.layout();
    let src = g.buffer(&bytes(input));
    for k in g.kernels(shader, &rs, reference) {
        let out = g.buffer(&bytes(&vec![SENTINEL; expected.len() + 8]));
        let table = g.table(&[
            Slot::buffer(src.gpuAddress(), src.length() as u64),
            Slot::buffer(out.gpuAddress(), out.length() as u64),
        ]);
        let mut root = l.new_argument_buffer();
        root.set_descriptor_table(l, 0, table.gpuAddress());
        g.dispatch(&k, &root.bytes, &[&src, &out, &table], &[], [groups, 1, 1]);
        assert_eq!(read(&src), input);
        let got = read(&out);
        assert_eq!(&got[..expected.len()], expected);
        assert_eq!(got[expected.len()..], [SENTINEL; 8]);
    }
}

fn run(reference: bool) {
    let g = Gpu::new();
    // All sixteen patterns of skip/define through four loop iterations.
    let mut input = vec![0; 64];
    input.extend([0, u32::MAX, 0x8123_4567, 71]);
    let mut expected = vec![];
    for lane in 0..16 {
        let mut sum = 13u32;
        for i in 0..4 {
            let key = if lane & (1 << i) != 0 { 64 + i } else { 0 };
            input[4 * lane + i] = key as u32;
            expected.push(key as u32);
            if key != 0 {
                sum = sum.wrapping_mul(31).wrapping_add(input[key]);
            }
        }
        expected.push(sum);
    }
    check(&g, CARRY, 2, &input, &expected, reference);

    let input = [0, 6, 0, 7, 8, 0, 0, u32::MAX, 0x8456_7123];
    let mut expected = vec![SENTINEL; 6 * 64];
    for (group, &key) in input[..6].iter().enumerate() {
        if key != 0 {
            for lane in 0..64 {
                expected[group * 64 + lane] = input[key as usize] ^ lane as u32;
            }
        }
    }
    check(&g, PUBLISH, 6, &input, &expected, reference);

    let input = [0, 1, 2, 3, u32::MAX, 0x8000_0002, 5, 0x40, 37, 99, 71, 0];
    let expected = input[..8]
        .iter()
        .map(|n| input[8 + (*n as usize & 3)])
        .collect::<Vec<_>>();
    check(&g, PICK, 1, &input, &expected, reference);

    let mut input = (0..8).collect::<Vec<u32>>();
    input.extend([7, 7, 5, 5, 7, 7, 5, 5]);
    let colors = [-2., 0., 0.5, 0.25, 2., 3., -0.25, 1.];
    input.extend(colors.map(f32::to_bits));
    let mut expected = vec![];
    for (lane, x) in colors.into_iter().enumerate() {
        expected.push(lane as u32);
        expected.push(if lane % 2 == 0 {
            (x * 0.5 + 0.25).clamp(0., 1.).to_bits()
        } else {
            19
        });
    }
    check(&g, TINT, 1, &input, &expected, reference);
}

#[test]
#[ignore = "requires physical Metal 4"]
fn native() {
    run(false);
}

#[test]
#[ignore = "requires physical Metal 4 and the compatibility producer"]
fn against_reference() {
    run(true);
}
