use super::*;
use ir::Op;

pub(super) const FAST: &[u8] = include_bytes!("../fixtures/ratio_residual.dxil");
pub(super) const STRICT: &[u8] = include_bytes!("../fixtures/ratio_residual.precise.dxil");

#[test]
fn reassociate_only_fast_ratios_with_permission() {
    assert!(!Passes::NONE.ratio_residuals);
    assert_eq!(
        Passes::default().ratio_residuals,
        cfg!(feature = "experimental-ratio-residuals")
    );
    let rs = waves::two_buffers(RootDescriptorKind::Srv);
    for base in [Passes::NONE, Passes::default()] {
        for compatibility_flags in [0, crate::compat::DISABLE_NAN_INF_OPTIMIZATION] {
            let opts = CompileOptions {
                compatibility_flags,
                ..Default::default()
            };
            for dxil in [FAST, STRICT] {
                let req = CompileRequest::new(dxil, Some(&rs), &opts);
                let compile = |ratio_residuals| {
                    translate_with_passes(
                        &req,
                        Passes {
                            ratio_residuals,
                            ..base
                        },
                    )
                    .unwrap()
                };
                let a = compile(false);
                let mut b = compile(true);
                if dxil == STRICT || compatibility_flags != 0 {
                    assert_eq!(a, b);
                    continue;
                }
                assert_ne!(a.msl, b.msl);
                let count = b.optimizations.len();
                b.optimizations.retain(|o| o.pass != "ratio_residuals");
                assert_eq!(count - b.optimizations.len(), 1);
                b.msl.clone_from(&a.msl);
                assert_eq!(a, b);
            }
        }
    }
}

#[test]
fn reject_shared_partial_different_divisor_and_partial_fast_flags() {
    let root = waves::two_buffers(RootDescriptorKind::Srv);
    for case in 0..10 {
        let mut ir = imported(FAST);
        let mut plan = verify::check(&ir, Some(&root)).unwrap();
        let code = &mut ir.blocks[0].code;
        let n = code
            .iter()
            .position(|i| {
                matches!(i.op, Op::Binary { code: 1, .. })
                    && ir.values[i.result.unwrap()].ty == ir::FLOAT
            })
            .unwrap();
        let partial = code[n].result.unwrap();
        let x = code[n].args[1];
        let y = code[n + 1].args[1];
        let div = code.iter().position(|i| i.result == Some(y)).unwrap();
        match case {
            0 => {}
            1 => ir.can_refactor_float = false,
            2 => ir.disable_optimizations = true,
            3 => code[n].op = Op::Binary { code: 1, flags: 0 },
            4 => code[n + 1].op = Op::Binary { code: 1, flags: 2 },
            5 => code[div].op = Op::Binary { code: 4, flags: 0 },
            6 => code[div].args[1] = code[div].args[0],
            7 => code[n].args[0] = x,
            8 => code[n + 1].args[1] = x,
            9 => {
                let consumer = code[n + 2..]
                    .iter_mut()
                    .find(|i| i.args.contains(&x))
                    .unwrap();
                let ix = consumer.args.iter().position(|&a| a == x).unwrap();
                consumer.args[ix] = partial;
            }
            _ => unreachable!(),
        }
        let changes = optimize::run(
            &mut ir,
            Some(&root),
            &mut plan,
            Passes {
                ratio_residuals: true,
                ..Passes::NONE
            },
        )
        .unwrap();
        assert_eq!(changes.len(), usize::from(case == 0), "case {case}");
    }
}
