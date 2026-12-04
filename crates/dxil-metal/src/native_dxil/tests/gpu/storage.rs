use super::super::storage::{uav, STORAGE};
use super::*;

fn storage(g: &Gpu, reference: bool) {
    let rs = root(vec![uav(0)]);
    let l = rs.layout();
    let weights = [-0.0f32, 0.5, -2.0, 13.25, 4.0].map(f32::to_bits);
    let mut expected = vec![0xcdcd_cdcd; 3 * 64 + 7];
    for (id, out) in expected[..3 * 64].iter_mut().enumerate() {
        let local = [id as u32 + 17, id as u32 ^ 0xf012_3456, weights[id % 5]];
        *out = local[(id + usize::from(id % 2 == 0)) % 3];
        if id % 64 == 0 {
            *out ^= local[id % 3];
        }
    }
    for k in g.kernels(STORAGE, &rs, reference) {
        let out = g.buffer(&vec![0xcd; expected.len() * 4]);
        let mut root = l.new_argument_buffer();
        root.set_root_descriptor(l, 0, out.gpuAddress());
        g.dispatch(&k, &root.bytes, &[&out], &[], [3, 1, 1]);
        assert_eq!(read(&out), expected);
    }
}

#[test]
#[ignore = "requires a physical Metal 4 device"]
fn dispatch_storage_native() {
    storage(&Gpu::new(), false);
}

#[test]
#[ignore = "requires a physical Metal 4 device and the reference converter"]
fn dispatch_storage_reference() {
    storage(&Gpu::new(), true);
}

pub(super) fn checked_output(g: &Gpu, dxil: &[u8], reference: bool, groups: [u32; 3], expected: &[u32]) {
    let rs = root(vec![uav(0)]);
    let l = rs.layout();
    for k in g.kernels(dxil, &rs, reference) {
        let out = g.buffer(&vec![0xcd; expected.len() * 4]);
        let mut root = l.new_argument_buffer();
        root.set_root_descriptor(l, 0, out.gpuAddress());
        g.dispatch(&k, &root.bytes, &[&out], &[], groups);
        assert_eq!(read(&out), expected);
    }
}

fn reduction(g: &Gpu, reference: bool) {
    let mut expected = vec![0xcdcd_cdcd; 6 * 68 + 5];
    for (group, row) in expected.chunks_exact_mut(68).enumerate() {
        let mut total = 0u32;
        for (lane, slot) in row[..64].iter_mut().enumerate() {
            *slot = (group as u32 + 1) * 0x107ff123 + lane as u32;
            total = total.wrapping_add(*slot);
        }
        row[64] = total ^ if group % 3 == 1 { 0xbeef } else { 0 };
    }
    checked_output(
        g,
        super::super::storage::REDUCE,
        reference,
        [3, 2, 1],
        &expected,
    );
}

#[test]
#[ignore = "requires a physical Metal 4 device"]
fn dispatch_barriers_native() {
    let g = Gpu::new();
    reduction(&g, false);
    let mut expected = vec![0xcdcd_cdcd; 3 * 128 + 7];
    for (group, row) in expected.chunks_exact_mut(128).enumerate() {
        for lane in 0..64 {
            row[lane] = (63 - lane) as u32 ^ (group as u32 * 257);
            row[64 + lane] = (63 - (lane ^ 32)) as u32 ^ (group as u32 * 257);
        }
    }
    checked_output(
        &g,
        super::super::storage::SCOPED,
        false,
        [3, 1, 1],
        &expected,
    );
}

#[test]
#[ignore = "requires a physical Metal 4 device and the reference converter"]
fn dispatch_barriers_reference() {
    reduction(&Gpu::new(), true);
}
