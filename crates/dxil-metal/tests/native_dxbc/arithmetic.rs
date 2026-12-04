//! Feed runtime constant-buffer values so the host and Metal constant folders
//! cannot hide mistakes in the generated arithmetic or operand order.
use super::*;

const DST: u32 = 0x1000f2;
const SRC: u32 = 0x100e46;
const CB: u32 = 0x208e46;
const IMM: u32 = 0x4001;
const VEC: u32 = 0x4002;

#[test]
fn arithmetic_register_bits() {
    let Some(g) = Gpu::new() else { return };
    let rs = compute_root();
    let u = u32::MAX;
    let min = i32::MIN as u32;
    let max = i32::MAX as u32;
    let ints = [min, u, max, 0];
    let special = [0x7fc12345, f32::INFINITY.to_bits(), f32::NEG_INFINITY.to_bits(), (-3.5f32).to_bits()];
    let halves = [0x3f801fff, 65536f32.to_bits(), 0xb3800000, min];
    let tiny = [0x00800000, 0x00800000, 3f32.to_bits(), 9f32.to_bits()];
    let cb = g.buffer(&words(&[ints, special, halves, tiny].concat()));
    let mut b = vec![];
    let mut expected = vec![];
    let mut save = |b: &mut Vec<u32>, reg, want: [u32; 4]| {
        inst(b, 166, &[0x11e0f2, 0, IMM, expected.len() as u32 * 16, SRC, reg]);
        expected.push(want);
    };
    inst(&mut b, 0x406a, &[]);
    inst(&mut b, 89, &[CB, 0, 4]);
    inst(&mut b, 157, &[0x11e000, 0]);
    inst(&mut b, 104, &[2]);
    inst(&mut b, 155, &[1, 1, 1]);

    // The high result aliases a source. Both results must see its old bits.
    inst(&mut b, 54, &[DST, 0, CB, 0, 0]);
    inst(&mut b, 38, &[DST, 0, DST, 1, SRC, 0, IMM, 3]);
    save(&mut b, 0, ints.map(|v| ((i64::from(v as i32) * 3) >> 32) as u32));
    save(&mut b, 1, ints.map(|v| v.wrapping_mul(3)));
    inst(&mut b, 78, &[DST, 0, DST, 1, CB, 0, 0, VEC, 0, 3, 2, 1]);
    save(&mut b, 0, [u, u / 3, max / 2, 0]);
    save(&mut b, 1, [u, u % 3, max % 2, 0]);
    inst(&mut b, 54, &[0x100032, 0, 0x100b16, 0]); // r0.xy = r0.yx
    save(&mut b, 0, [u / 3, u, max / 2, 0]);
    inst(&mut b, 137, &[DST, 0, CB, 0, 0]);
    save(&mut b, 0, [1, u, 1, u]);
    inst(&mut b, 139, &[DST, 0, VEC, 9, 0, 4, 1, IMM, 30, CB, 0, 0]);
    save(&mut b, 0, [u - 1, 0, 1, 0]);

    // Raw moves preserve payloads. Arithmetic clamps out-of-range casts.
    inst(&mut b, 54, &[DST, 0, CB, 0, 1]);
    save(&mut b, 0, special);
    inst(&mut b, 27, &[DST, 0, CB, 0, 1]);
    save(&mut b, 0, [0, max, min, (-3i32) as u32]);
    inst(&mut b, 28, &[DST, 0, CB, 0, 1]);
    save(&mut b, 0, [0, u, 0, 0]);
    inst(&mut b, 0x2036, &[DST, 0, CB, 0, 1]); // mov_sat
    save(&mut b, 0, [0, 1f32.to_bits(), 0, 0]);

    // Round toward zero. Preserve half subnormals and the sign of zero.
    inst(&mut b, 130, &[DST, 0, CB, 0, 2]);
    save(&mut b, 0, [0x3c00, 0x7bff, 0x8001, 0x8000]);
    inst(&mut b, 60, &[DST, 0, SRC, 0, IMM, 0xdead0000]);
    inst(&mut b, 131, &[DST, 1, SRC, 0]);
    save(&mut b, 1, [1f32.to_bits(), 65504f32.to_bits(), 0xb3800000, min]);
    inst(&mut b, 131, &[DST, 1, 0x80000000 | SRC, 0xc1, 0]); // -abs
    save(&mut b, 1, [(-1f32).to_bits(), (-65504f32).to_bits(), 0xb3800000, min]);

    // Each product is subnormal. Adding before flushing would give a normal.
    inst(&mut b, 15, &[DST, 0, CB, 0, 3, IMM, 0.5f32.to_bits()]);
    save(&mut b, 0, [0; 4]);
    inst(&mut b, 16, &[DST, 0, CB, 0, 3, IMM, 1f32.to_bits()]);
    save(&mut b, 0, [3f32.to_bits(); 4]);
    // Reuse the unmodified vector even though its first use is -cb0[3].yxwz.
    inst(&mut b, 0, &[DST, 0, 0x80208b16, 0x41, 0, 3, CB, 0, 3]);
    save(&mut b, 0, [0, 0, (-6f32).to_bits(), 6f32.to_bits()]);
    inst(&mut b, 62, &[]);

    let bytes = shader(0x50050, &[], &[], &b);
    let t = run(&bytes, Some(&rs)).unwrap();
    assert_eq!(t.optimizations.reused_constant_loads, 1);
    let len = expected.len() * 16;
    let sink = g.buffer(&vec![0xcd; len + 16]);
    let mut entries = [Entry::NULL; 150];
    entries[0] = Entry::buffer(cb.gpuAddress(), cb.length() as u64);
    entries[142] = Entry::buffer(sink.gpuAddress(), len as u64);
    let table = g.table(&entries);
    let mut root = rs.layout().new_argument_buffer();
    root.set_descriptor_table(rs.layout(), 0, table.gpuAddress());
    g.dispatch(
        &g.native(&t),
        size(1, 1),
        &g.buffer(&root.bytes),
        &[Obj::from_ref(&*table), Obj::from_ref(&*cb), Obj::from_ref(&*sink)],
    );
    expected.push([0xcdcdcdcd; 4]);
    for (i, (got, want)) in read_words(&sink).chunks_exact(4).zip(expected).enumerate() {
        assert_eq!(got, want, "register snapshot {i}, got {got:x?}, want {want:x?}");
    }
}
