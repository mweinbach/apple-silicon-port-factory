use super::super::indexed_raw as guard;
use super::*;
use ir::{Inst, Op};

const SHADER: &[u8] = include_bytes!("../fixtures/indexed_raw.dxil");

fn layout(count: u32) -> std::sync::Arc<RootSignature> {
    root(vec![
        Param::DescriptorTable(vec![range(Class::Srv, 2, 1, 0), range(Class::Uav, 0, 1, 1)]),
        Param::DescriptorTable(vec![DescriptorRange {
            register_space: 3,
            flags: 3,
            ..range(Class::Srv, 7, count, 4)
        }]),
    ])
}

#[test]
fn retain_the_interval_and_check_the_actual_load() {
    let opts = CompileOptions::default();
    for count in [65, u32::MAX] {
        let rs = layout(count);
        let req = CompileRequest::new(SHADER, Some(&rs), &opts);
        for t in [
            translate(&req).unwrap(),
            translate_unoptimized(&req).unwrap(),
        ] {
            let a = t.access.iter().find(|r| r.space == 3).unwrap();
            assert_eq!(
                a.binding,
                Binding::Table {
                    offset: 8,
                    index: 4
                }
            );
            assert!(a.nonuniform);
            let checked = guard::contract(&t.access).unwrap();
            if count == u32::MAX {
                assert!(checked.is_none() && !t.msl.contains("PFRawDispatch"));
                assert!(a.descriptor_range(u32::MAX).is_err());
            } else {
                assert_eq!(checked, Some(a));
                assert_eq!(a.descriptor_range(69).unwrap(), 4..69);
                assert!(a.descriptor_range(68).is_err());
                let v = a.index_value.unwrap();
                let bounds = t
                    .msl
                    .find(&format!("if (v{v} < 7u || relative >= 65u)"))
                    .unwrap();
                assert!(
                    bounds
                        < t.msl
                            .find("if (!pf_raw_view(pf_raw, relative, view))")
                            .unwrap()
                );
                assert!(bounds < t.msl.find(&format!("4ul + ulong(v{v} - 7u)")).unwrap());
            }
        }
    }
}

#[test]
fn query_barrier_and_wave_consumers_keep_full_admission() {
    for op in [72, 80, 110] {
        let mut ir = imported(SHADER);
        let mut plan = verify::check(&ir, Some(&layout(65))).unwrap();
        // Exercise the proof on the checked handle map, changing only the
        // consumer. A second use must be covered even if the first is a load.
        let handle = *plan
            .handles
            .iter()
            .find(|(_, n)| plan.access[**n].space == 3)
            .unwrap()
            .0;
        let loc = ir.blocks[0].code[0].loc;
        ir.blocks[0].code.push(Inst {
            loc,
            result: None,
            op: Op::Dx {
                opcode: op,
                callee: 0,
            },
            args: if op == 72 { vec![handle] } else { vec![] },
        });
        guard::derive(&ir, &mut plan);
        assert!(plan.access.iter().all(|a| !a.guarded_raw));
    }
}
