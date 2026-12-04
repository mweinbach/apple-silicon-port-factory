use super::super::unsigned64 as ops;
use super::*;
use ir::*;

const DXIL: &[u8] = include_bytes!("../fixtures/unsigned64.dxil");

#[test]
fn original_high_bits_and_required_features() {
    let rs = root(vec![storage::uav(0)]);
    let opts = CompileOptions::default();
    let t = translate(&CompileRequest::new(DXIL, Some(&rs), &opts)).unwrap();
    assert!(t.msl.contains("0xd6e8feb86659fd93ul"));
    assert!(t.msl.contains("ulong v"));
    let c = dxbc::Container::parse(DXIL).unwrap();
    let e = ops::check_profile(&imported(DXIL), &c, 0).unwrap_err();
    assert!(matches!(e, Error::Invalid(ref s) if s.contains("entry omits Int64Ops")));
    let part = c.part(dxbc::FOURCC_SFI0).unwrap();
    let at = part.as_ptr() as usize - DXIL.as_ptr() as usize;
    let mut bytes = DXIL.to_vec();
    bytes[at..at + 8].fill(0);
    let e = translate(&CompileRequest::new(&bytes, Some(&rs), &opts)).unwrap_err();
    assert!(matches!(e, Error::Invalid(ref s) if s.contains("SFI0 omits Int64Ops")));
}

#[test]
fn refuses_signed_or_flagged_operations_before_optimization() {
    let rs = root(vec![storage::uav(0)]);
    for op in [
        Op::Binary { code: 4, flags: 0 },
        Op::Binary { code: 6, flags: 0 },
        Op::Binary { code: 9, flags: 0 },
        Op::Binary { code: 8, flags: 2 },
        Op::Binary { code: 10, flags: 1 },
        Op::Compare {
            predicate: 38,
            flags: 0,
        },
        Op::Compare {
            predicate: 32,
            flags: 1,
        },
        Op::Cast(2),
    ] {
        let mut ir = imported(DXIL);
        let i = ir
            .blocks
            .iter_mut()
            .flat_map(|b| &mut b.code)
            .find(|i| match op {
                Op::Compare { .. } => {
                    matches!(i.op, Op::Compare { .. }) && ir.values[i.args[0]].ty == ULONG
                }
                Op::Cast(_) => {
                    matches!(i.op, Op::Cast(1)) && ir.values[i.result.unwrap()].ty == ULONG
                }
                _ => matches!(i.op, Op::Binary { .. }) && ir.values[i.result.unwrap()].ty == ULONG,
            })
            .unwrap();
        i.op = op;
        let e = verify::check(&ir, Some(&rs))
            .err()
            .expect("unexpected acceptance");
        assert!(e.is_unsupported() && e.to_string().contains("U64"), "{e}");
    }
}

#[test]
fn folds_without_losing_high_bits_or_defining_poison() {
    let fold = |x, y, ty, op| {
        let values = [
            Value {
                ty: ULONG,
                data: Data::Bits(x),
            },
            Value {
                ty: ULONG,
                data: Data::Bits(y),
            },
            Value {
                ty,
                data: Data::Result,
            },
        ];
        let args = if matches!(op, Op::Cast(_)) {
            vec![0]
        } else {
            vec![0, 1]
        };
        let i = Inst {
            loc: Location {
                block: 0,
                instruction: 0,
            },
            result: Some(2),
            op,
            args,
        };
        ops::fold(&values, 2, &i)
    };
    let bin = |x, y, code| fold(x, y, ULONG, Op::Binary { code, flags: 0 });
    assert_eq!(bin(u64::MAX, 1, 0), Some(0));
    assert_eq!(bin(1, 63, 7), Some(1 << 63));
    assert_eq!(bin(u64::MAX, 0, 3), None);
    assert_eq!(bin(u64::MAX, 0, 5), None);
    assert_eq!(bin(7, 64, 8), None);
    assert_eq!(bin(7, 1 << 32, 7), None);
    assert_eq!(
        fold(u64::MAX, 1, ULONG, Op::Binary { code: 0, flags: 1 }),
        None
    );
    assert_eq!(
        fold(
            1 << 63,
            2,
            BOOL,
            Op::Compare {
                predicate: 34,
                flags: 0
            }
        ),
        Some(1)
    );
    assert_eq!(fold(u64::MAX - 1, 0, BOOL, Op::Cast(0)), Some(0));
    assert_eq!(fold(u64::MAX, 0, UINT, Op::Cast(0)), Some(u32::MAX.into()));
}
