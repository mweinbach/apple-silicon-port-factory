use super::super::indexed as guard;
use super::*;
use ir::{Inst, Op};

const SHADER: &[u8] = include_bytes!("../fixtures/indexed_raw.dxil");
const WAVE: &[u8] = include_bytes!("../fixtures/indexed_wave.dxil");
const GROUP: &[u8] = include_bytes!("../fixtures/indexed_group.dxil");
const NESTED: &[u8] = include_bytes!("../fixtures/indexed_nested.dxil");

fn layout(count: u32) -> std::sync::Arc<RootSignature> {
    root(vec![
        Param::DescriptorTable(vec![
            range(Class::Srv, 2, 1, 0),
            range(Class::Uav, 0, 1, 1),
            range(Class::Srv, 3, 1, 2),
            range(Class::Uav, 1, 1, 3),
        ]),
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
    for count in [1, 65, u32::MAX] {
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
                assert!(checked.is_none() && !t.msl.contains("PFIndexedDispatch"));
                assert!(a.descriptor_range(u32::MAX).is_err());
            } else {
                assert_eq!(checked, Some(a));
                let end = 4 + count;
                assert_eq!(a.descriptor_range(end).unwrap(), 4..end);
                assert!(a.descriptor_range(end - 1).is_err());
                let v = a.index_value.unwrap();
                let bounds = t
                    .msl
                    .find(&format!("if (v{v} < 7u || relative >= {count}u)"))
                    .unwrap();
                assert!(
                    bounds
                        < t.msl
                            .find("denied = !pf_raw_view(pf_indexed, relative, pf_selected)")
                            .unwrap()
                );
                assert!(bounds < t.msl.find(&format!("4ul + ulong(v{v} - 7u)")).unwrap());
            }
        }
    }
}

#[test]
fn query_barrier_and_quad_consumers_keep_full_admission() {
    for op in [72, 80, 122, 244, 245, 246] {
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

#[test]
fn parked_lanes_vote_in_loops_before_the_next_source_instruction() {
    let opts = CompileOptions::default();
    let rs = layout(65);
    for (bytes, any) in [
        (WAVE, "simd_any("),
        (NESTED, "simd_any("),
        (GROUP, "pf_group_any(&pf_vote, local_index, "),
    ] {
        let req = CompileRequest::new(bytes, Some(&rs), &opts);
        for t in [
            translate(&req).unwrap(),
            translate_unoptimized(&req).unwrap(),
        ] {
            assert!(guard::contract(&t.access).unwrap().is_some());
            let s = &t.msl;
            assert!(s.contains(&format!("while ({any}block_id == ")));
            let check = s.find("denied = !pf_raw_view").unwrap();
            let stop = s.find(&format!("if ({any}denied)) return;")).unwrap();
            let load = s.find("device uint* p = pf_selected.data").unwrap();
            assert!(check < stop && stop < load);
            assert!(s[stop..load].contains("if (pf_live)"));
        }
    }
}

#[test]
fn an_extra_exit_from_the_inner_loop_invalidates_the_nested_mask_proof() {
    use super::super::{cfg, emit};
    use ir::Exit;

    let mut ir = imported(NESTED);
    let mut plan = verify::check(&ir, Some(&layout(65))).unwrap();
    assert!(emit::can_mask(&ir));
    let order = cfg::order(&ir.blocks).unwrap();
    let pred = cfg::predecessors(&ir.blocks).unwrap();
    let loops = cfg::natural_loops(&ir.blocks, &order, &pred).unwrap();
    assert_eq!(loops.len(), 2);
    let inner = loops.values().min_by_key(|m| m.len()).unwrap();
    let ret = ir
        .blocks
        .iter()
        .position(|b| matches!(b.exit, Exit::Return))
        .unwrap();
    // Change just the graph inspected by the mask proof. One edge now
    // bypasses the enclosing wave operation from inside the nested loop.
    let (from, yes) = inner
        .iter()
        .find_map(|&b| match ir.blocks[b].exit {
            Exit::Jump(to) if inner.contains(&to) => Some((b, to)),
            _ => None,
        })
        .unwrap();
    ir.blocks[from].exit = Exit::Branch {
        cond: 0,
        yes,
        no: ret,
    };
    assert!(!emit::can_mask(&ir));
    guard::derive(&ir, &mut plan);
    assert!(plan.access.iter().all(|a| !a.guarded_raw));
}

#[test]
fn group_synchronization_and_exhausted_shared_storage_keep_full_admission() {
    let mut ir = imported(GROUP);
    let mut plan = verify::check(&ir, Some(&layout(65))).unwrap();
    plan.memory.group_sync = true;
    guard::derive(&ir, &mut plan);
    assert!(plan.access.iter().all(|a| !a.guarded_raw));
    plan.memory.group_sync = false;
    ir.globals
        .values_mut()
        .find(|g| g.initial.is_none())
        .unwrap()
        .words = 8192;
    guard::derive(&ir, &mut plan);
    assert!(plan.access.iter().all(|a| !a.guarded_raw));
}

#[cfg(target_os = "macos")]
#[test]
#[ignore = "requires the Xcode Metal tools and both SDKs"]
fn compile_indexed_raw_libraries() {
    use crate::spirv_metal::{MetalTarget, MetalToolchain};

    let opts = CompileOptions::default();
    for target in [MetalTarget::macos(27, 0), MetalTarget::ios(26, 0)] {
        let tools = MetalToolchain::discover(target).unwrap();
        for (bytes, count) in [
            (SHADER, 1),
            (SHADER, 65),
            (WAVE, 65),
            (GROUP, 65),
            (NESTED, 65),
        ] {
            let rs = layout(count);
            let t = translate(&CompileRequest::new(bytes, Some(&rs), &opts)).unwrap();
            assert!(guard::contract(&t.access).unwrap().is_some());
            tools.compile(&t.msl).unwrap();
        }
    }
}
