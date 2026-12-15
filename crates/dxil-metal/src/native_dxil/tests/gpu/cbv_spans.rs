use super::super::cbv_spans::{layout, options, CODE};
use super::*;

fn check(reference: bool) {
    let g = Gpu::new();
    let rs = layout();
    let l = rs.layout();
    let opts = CompileOptions::default();
    let req = CompileRequest::new(CODE, Some(&rs), &opts);
    let kernels = if reference {
        vec![g.reference(&req)]
    } else {
        [
            options(false),
            options(true),
            Passes {
                table_rows: true,
                narrow_reads: true,
                ..Passes::NONE
            },
        ]
        .into_iter()
        .map(|passes| {
            let t = translate_with_passes(&req, passes).unwrap();
            assert_eq!(
                t.optimizations
                    .iter()
                    .filter(|o| o.pass == "cbv_spans")
                    .count(),
                if passes.cbv_spans { 3 } else { 0 }
            );
            if passes.table_rows {
                assert_eq!(
                    t.optimizations
                        .iter()
                        .filter(|o| o.pass == "table_rows")
                        .count(),
                    4
                );
            }
            g.native(&t)
        })
        .collect()
    };
    // Leave nonzero poison past every metadata limit.
    let mut values = [0u32; 64];
    for (i, v) in values.iter_mut().enumerate() {
        *v = (i as u32 + 1).wrapping_mul(0x9e37_79b9);
    }
    values[4..7].copy_from_slice(&[0x8000_0000, 0xbf80_0001, 0x4020_0002]);
    let a = g.buffer(&bytes(&values));
    let other = [0x1234u32, 0x5678, 0x9abc, 0xdef0];
    let b = g.buffer(&bytes(&other));
    let mut cases = vec![(true, 256u64)];
    if !reference {
        cases.extend([(false, 0), (false, 256), (false, u32::MAX as u64)]);
        cases.extend((0..=65).map(|limit| (true, limit)));
    }
    for (bound, limit) in cases {
        let address = if bound { a.gpuAddress() } else { 0 };
        let meta = if reference {
            limit
        } else {
            limit | 0x9187_0000_0000_0000
        };
        let table = g.table(&[
            Slot::buffer(address, meta),
            Slot::buffer(b.gpuAddress(), 16),
        ]);
        let mut want = [0xcdcd_cdcd; 24];
        for i in [0, 1, 2, 3, 4, 5, 6, 8, 9, 13, 15] {
            let dst = match i {
                13 => 12,
                15 => 13,
                _ => i,
            };
            want[dst] = if bound && (i as u64 + 1) * 4 <= limit {
                values[i]
            } else {
                0
            };
        }
        want[16..20].copy_from_slice(&other);
        for k in &kernels {
            let out = g.buffer(&[0xcd; 96]);
            let mut root = l.new_argument_buffer();
            root.set_descriptor_table(l, 0, table.gpuAddress());
            root.set_root_descriptor(l, 1, out.gpuAddress());
            g.dispatch(k, &root.bytes, &[&table, &a, &b, &out], &[], [1, 1, 1]);
            assert_eq!(read(&out), want, "bound={bound} limit={limit}");
            assert_eq!(read(&a), values);
            assert_eq!(read(&b), other);
        }
    }
}

#[test]
#[ignore = "requires a physical Metal 4 device"]
fn dispatch_cbv_spans() {
    check(false);
}

#[test]
#[ignore = "requires a physical Metal 4 device and the reference converter"]
fn reference_cbv_spans() {
    check(true);
}
