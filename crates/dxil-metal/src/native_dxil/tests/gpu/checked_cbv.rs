use super::super::checked_cbv::{layout, CODE};
use super::*;

fn check(reference: bool) {
    let g = Gpu::new();
    let rs = layout();
    let opts = CompileOptions::default();
    let req = CompileRequest::new(CODE, Some(&rs), &opts);
    let kernels = if reference {
        vec![g.reference(&req)]
    } else {
        [false, true]
            .into_iter()
            .map(|checked_cbv| {
                let t = translate_with_passes(
                    &req,
                    Passes {
                        checked_cbv,
                        ..Passes::default()
                    },
                )
                .unwrap();
                assert_eq!(
                    t.optimizations
                        .iter()
                        .filter(|o| o.pass == "checked_cbv")
                        .count(),
                    if checked_cbv { 2 } else { 0 }
                );
                g.native(&t)
            })
            .collect()
    };

    let mut salt = [0u32; 64];
    salt[0] = 0x7fff_ffff;
    let extra = g.buffer(&bytes(&salt));
    for count in [0, 1, 3, u32::MAX] {
        let mut params = [0u32; 64];
        params[..5].copy_from_slice(&[0x8000_0000, 0xbf80_0001, 0x4020_0002, count, 0xface_cafe]);
        let cb = g.buffer(&bytes(&params));
        // The reference sees only ordinary, full-size descriptors. Null
        // addresses and short metadata exercise native robustness with
        // nonzero poison in all the underlying, out-of-view words.
        let mut cases = vec![(true, 256, 256)];
        if !reference {
            cases.extend([(false, 256, 256), (true, 256, 0), (true, 16, 3)]);
            cases.extend((0..=20).map(|n| (true, n, 256)));
        }
        for (bound, size, extra_size) in cases {
            let slot = Slot::buffer(if bound { cb.gpuAddress() } else { 0 }, size);
            let table = g.table(&[slot, Slot::buffer(extra.gpuAddress(), extra_size)]);
            let load = |i: usize| {
                if bound && (i + 1) as u64 * 4 <= size {
                    params[i]
                } else {
                    0u32
                }
            };
            let mut expected = vec![0xcdcd_cdcdu32; 20];
            for lane in 0..8 {
                let mut result = lane;
                for i in 0..load(3).min(4) {
                    if (lane ^ i) & 1 != 0 {
                        result = result.wrapping_add(load(0) ^ load(1) ^ load(2));
                    } else {
                        let other = if extra_size >= 4 { salt[0] } else { 0 };
                        result ^= other.wrapping_add(load(4));
                    }
                }
                let start = 2 * lane as usize;
                expected[start..start + 2].copy_from_slice(&[result, load(1)]);
            }
            for k in &kernels {
                let dst = g.buffer(&bytes(&[0xcdcd_cdcd; 20]));
                let l = rs.layout();
                let mut root = l.new_argument_buffer();
                root.set_descriptor_table(l, 0, table.gpuAddress());
                root.set_root_descriptor(l, 1, dst.gpuAddress());
                g.dispatch(k, &root.bytes, &[&table, &cb, &extra, &dst], &[], [1, 1, 1]);
                assert_eq!(
                    read(&dst),
                    expected,
                    "count={count} bound={bound} sizes={size},{extra_size}"
                );
                assert_eq!(read(&cb), params);
                assert_eq!(read(&extra), salt);
            }
        }
    }
}

#[test]
#[ignore = "requires a physical Metal 4 device"]
fn dispatch_checked_cbv() {
    check(false);
}

#[test]
#[ignore = "requires a physical Metal 4 device and the reference converter"]
fn reference_checked_cbv() {
    check(true);
}
