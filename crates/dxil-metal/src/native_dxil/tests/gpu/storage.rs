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
