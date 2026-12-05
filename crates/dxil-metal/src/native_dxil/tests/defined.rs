use super::*;
use ir::{Data, Exit, Inst, Op, Shader, Value};
use memory::Access;

pub(super) const CARRY: &[u8] = include_bytes!("../fixtures/guard_carry.dxil");
pub(super) const PUBLISH: &[u8] = include_bytes!("../fixtures/guard_publish.dxil");
pub(super) const PICK: &[u8] = include_bytes!("../fixtures/guard_pick.dxil");
pub(super) const TINT: &[u8] = include_bytes!("../fixtures/guard_tint.dxil");
pub(super) const OPEN_FLAGS: &[u8] = include_bytes!("../fixtures/guard_open_flags.dxil");
pub(super) const OPEN_SELECTOR: &[u8] = include_bytes!("../fixtures/guard_open_selector.dxil");
pub(super) const EDGES: &[u8] = include_bytes!("../fixtures/guard_edges.dxil");
pub(super) const PRECISION: &[u8] = include_bytes!("../fixtures/guard_precision.dxil");
const VERTEX: &[u8] = include_bytes!("../fixtures/guard_stages.vs.dxil");
const HULL: &[u8] = include_bytes!("../fixtures/guard_stages.hs.dxil");
const MESH: &[u8] = include_bytes!("../fixtures/guard_stages.ms.dxil");

fn stage_requests() -> [(&'static [u8], CompileOptions); 5] {
    [
        (VERTEX, CompileOptions::default()),
        (
            VERTEX,
            CompileOptions {
                geometry_tessellation_emulation: true,
                metal_function_name: Some(geometry::OBJECT_ENTRY.into()),
                ..Default::default()
            },
        ),
        (VERTEX, tessellation::stage_options(ShaderStage::Vertex)),
        (HULL, tessellation::stage_options(ShaderStage::Hull)),
        (MESH, CompileOptions::default()),
    ]
}

fn declined(ir: &Shader) {
    match verify::check(ir, Some(&guard_root())) {
        Err(Error::Unsupported(e)) if e.contains("possibly live undef") => (),
        Err(e) => panic!("unexpected diagnostic: {e}"),
        Ok(_) => panic!("accepted an observable or unproved phi"),
    }
}

fn cannot_refine(mut ir: Shader, why: &str) {
    match verify::prepare(&mut ir, Some(&guard_root())) {
        Err(e) if e.to_string().contains(why) => (),
        Err(e) => panic!("expected {why}, got {e}"),
        Ok(_) => panic!("missed {why}"),
    }
    assert!(ir.refined.is_empty());
}

fn find(ir: &mut Shader, f: impl Fn(&Inst) -> bool) -> &mut Inst {
    ir.blocks
        .iter_mut()
        .flat_map(|b| &mut b.code)
        .find(|i| f(i))
        .unwrap()
}

#[test]
fn codegen_uses_the_proof_on_both_paths() {
    let rs = guard_root();
    let opts = CompileOptions::default();
    for bytes in [CARRY, PUBLISH, PICK, TINT] {
        let req = CompileRequest::new(bytes, Some(&rs), &opts);
        assert!(translate_strict(&req).unwrap().phi_refinements.is_empty());
        for t in [
            translate_unoptimized(&req).unwrap(),
            translate(&req).unwrap(),
        ] {
            assert!(t.msl.contains("unobserved on this edge"));
            assert_eq!(
                t.msl.matches("unobserved phi copies").count(),
                usize::from(bytes == CARRY || bytes == TINT)
            );
            assert_eq!(
                t.msl.matches("!= 0u) { // guarded shared store").count(),
                usize::from(bytes == PUBLISH)
            );
            if bytes == PUBLISH {
                assert_eq!(t.msl.matches("threadgroup_barrier(").count(), 1);
            }
        }
    }
}

#[cfg(target_os = "macos")]
#[test]
#[ignore = "requires the Xcode Metal tools and macOS and iOS SDKs"]
fn compile_guarded_libraries() {
    use crate::spirv_metal::{MetalTarget, MetalToolchain};
    let rs = guard_root();
    let opts = CompileOptions::default();
    for target in [MetalTarget::macos(27, 0), MetalTarget::ios(26, 0)] {
        let tools = MetalToolchain::discover(target).unwrap();
        for bytes in [
            CARRY,
            PUBLISH,
            PICK,
            TINT,
            OPEN_FLAGS,
            OPEN_SELECTOR,
            EDGES,
            PRECISION,
        ] {
            let req = CompileRequest::new(bytes, Some(&rs), &opts);
            for t in [
                translate_unoptimized(&req).unwrap(),
                translate(&req).unwrap(),
            ] {
                let lib = tools.compile(&t.msl).unwrap();
                target.check_deployment(&lib).unwrap();
            }
        }
        for (bytes, opts) in stage_requests() {
            let req = CompileRequest::new(bytes, Some(&rs), &opts);
            for t in [
                translate_unoptimized(&req).unwrap(),
                translate(&req).unwrap(),
            ] {
                let lib = tools.compile(&t.msl).unwrap();
                target.check_deployment(&lib).unwrap();
            }
        }
    }
}

#[test]
fn linked_requests_keep_each_original_body_and_check_cross_body_accesses() {
    let rs = guard_root();
    for (bytes, opts) in stage_requests() {
        let req = CompileRequest::new(bytes, Some(&rs), &opts);
        let choices = phi_refinements(&req).unwrap();
        assert_eq!(choices.len(), if bytes == HULL { 2 } else { 1 });
        if bytes == HULL {
            assert_eq!(choices[0].entry, "HS");
            assert!(choices[1].entry.contains("constants"));
            assert!(choices[1].reason.contains("storePatchConstant"));
        }
        if bytes == VERTEX {
            assert_eq!(
                geometry::vertex_helper(&req).unwrap().phi_refinements,
                choices
            );
        }
        assert!(translate_strict(&req).is_err());
        assert_eq!(
            crate::native::translate_for_dispatch(&req)
                .unwrap()
                .phi_refinements,
            choices
        );
        for t in [
            translate_unoptimized(&req).unwrap(),
            translate(&req).unwrap(),
        ] {
            assert_eq!(t.phi_refinements, choices);
            assert_eq!(t.msl.matches("// Explicit undef").count(), choices.len());
        }
    }

    // The patch function's dynamic index comes from an output control
    // point. Checking each function in isolation would miss this access.
    let rs = root(vec![Param::Descriptor(
        RootDescriptorKind::Srv,
        RootDescriptor {
            shader_register: 0,
            register_space: 0,
            flags: 0,
        },
    )]);
    let opts = tessellation::stage_options(ShaderStage::Hull);
    let req = CompileRequest::new(HULL, Some(&rs), &opts);
    assert!(matches!(translate(&req), Err(Error::Unsupported(e))
        if e.contains("patch constant") && e.contains("unchecked root buffer address")));
}

#[test]
fn back_edges_have_typed_copies_and_keep_the_original_range_contract() {
    let rs = guard_root();
    let opts = CompileOptions::default();
    let req = CompileRequest::new(EDGES, Some(&rs), &opts);
    let choices = phi_refinements(&req).unwrap();
    assert_eq!(choices.len(), 3);
    assert!(translate_strict(&req).is_err());
    for t in [
        translate_unoptimized(&req).unwrap(),
        translate(&req).unwrap(),
    ] {
        assert_eq!(t.phi_refinements, choices);
        for (ty, rhs) in [
            ("i1", "false"),
            ("i32", "0u"),
            ("i64", "0x0000000000000000ul"),
        ] {
            let choice = choices.iter().find(|c| c.ty == ty).unwrap();
            assert_eq!(choice.entry, "Edges");
            assert_eq!(choice.bits, 0);
            assert!(t
                .msl
                .contains(&format!("const auto next{} = {rhs};", choice.phi)));
        }
        assert!(t.msl.contains("0x000000a700000000ul"));
        assert!(t.msl.contains("uint block_id = 0u;"));
        assert_eq!(t.access.len(), 2);
    }

    // The missing flag decides which store to execute. A bare GPU address
    // has no length. The same conditional stores need a bounded view.
    let rs = root(vec![
        Param::DescriptorTable(vec![range(Class::Srv, 0, 1, 0)]),
        Param::Descriptor(
            RootDescriptorKind::Uav,
            RootDescriptor {
                shader_register: 0,
                register_space: 0,
                flags: 0,
            },
        ),
    ]);
    let req = CompileRequest::new(EDGES, Some(&rs), &opts);
    assert!(matches!(phi_refinements(&req),
        Err(Error::Unsupported(e)) if e.contains("unchecked root buffer address")));
}

#[test]
fn affected_private_load_needs_every_word_even_if_the_chosen_index_is_zero() {
    let mut ir = imported(EDGES);
    let mut stores = ir.blocks[0]
        .code
        .iter_mut()
        .filter(|i| matches!(i.op, Op::Memory(Access::Store)));
    let first = stores.next().unwrap().args[0];
    // A second write through the same alias cannot initialize the other word.
    stores.next().unwrap().args[0] = first;
    cannot_refine(ir, "uninitialized private storage");
}

#[test]
fn conditional_lifetime_can_invalidate_an_unconditional_load() {
    use ir::{Scalar, Ty};

    // A separate allocation has exactly one fixed store at entry and a
    // fixed load at exit. Only the lifetime marker depends on the PHI.
    let mut ir = imported(EDGES);
    let Exit::Branch { yes, .. } = ir.blocks[1].exit else {
        panic!()
    };
    let exit = ir.blocks.len() - 1;
    let value = find(&mut ir, |i| matches!(i.op, Op::Memory(Access::Store))).args[1];
    let size = ir.values.len();
    ir.values.push(Value {
        ty: ir::ULONG,
        data: Data::Bits(4),
    });
    let ptr = |s| Ty::Pointer {
        space: memory::PRIVATE,
        scalar: Some(s),
    };
    let mut append = |block: usize, op, args, ty| {
        let result = (ty != Ty::Void).then(|| {
            ir.values.push(Value {
                ty,
                data: Data::Result,
            });
            ir.values.len() - 1
        });
        let code = &mut ir.blocks[block].code;
        code.push(Inst {
            loc: ir::Location {
                block,
                instruction: code.len(),
            },
            result,
            op: Op::Memory(op),
            args,
        });
        result
    };
    let cell = append(0, Access::Alloca { words: 1 }, vec![], ptr(Scalar::U32)).unwrap();
    append(0, Access::Store, vec![cell, value], Ty::Void);
    let bytes = append(yes, Access::Bitcast, vec![cell], ptr(Scalar::U8)).unwrap();
    append(yes, Access::Lifetime, vec![size, bytes], Ty::Void);
    append(exit, Access::Load, vec![cell], ir::UINT);
    append(yes, Access::Store, vec![cell, value], Ty::Void);
    let rewrite = ir.blocks[yes].code.pop().unwrap();
    assert!(matches!(verify::prepare(&mut ir, Some(&guard_root())),
        Err(Error::Unsupported(e)) if e.contains("uninitialized private storage")));
    ir.blocks[yes].code.push(rewrite);
    verify::prepare(&mut ir, Some(&guard_root())).unwrap();
}

fn edge_payload(ir: &Shader) -> usize {
    ir.blocks[1]
        .code
        .iter()
        .find(|i| {
            matches!(i.op, Op::Phi(_))
                && ir.ty(i.result.unwrap()) == Ok(ir::UINT)
                && i.args.iter().any(|&v| ir.undef(v))
        })
        .unwrap()
        .result
        .unwrap()
}

#[test]
fn every_missing_root_of_a_shared_loop_copy_gets_its_own_operand() {
    let mut ir = imported(EDGES);
    let x = edge_payload(&ir);
    let previous = find(&mut ir, |i| {
        matches!(i.op, Op::Phi(_)) && i.args.contains(&x)
    })
    .result
    .unwrap();
    // Both the entry and the missing back edge now share one constant.
    // Their only uses of x are copies into the sibling on a later visit.
    let (missing, keep) = {
        let i = find(&mut ir, |i| i.result == Some(x));
        i.args[0] = i.args[2];
        (i.args[2], i.args[1])
    };
    for i in ir.blocks.iter_mut().flat_map(|b| &mut b.code) {
        if !matches!(i.op, Op::Phi(_)) {
            for v in &mut i.args {
                if *v == x {
                    *v = previous;
                }
            }
        }
    }
    verify::prepare(&mut ir, Some(&guard_root())).unwrap();
    let inputs = find(&mut ir, |i| i.result == Some(x)).args.clone();
    assert_eq!(inputs[1], keep);
    assert_ne!(inputs[0], inputs[2]);
    assert!(ir.undef(missing) && !ir.refined.contains_key(&missing));
    for id in [inputs[0], inputs[2]] {
        assert_eq!(ir.refined[&id].phi, x);
        assert!(ir.refined[&id]
            .reason
            .contains(&format!("via phi %{previous}")));
    }
}

#[test]
fn a_chosen_operand_is_never_a_descriptor_bound() {
    let mut ir = imported(EDGES);
    let x = edge_payload(&ir);
    let dst = find(&mut ir, |i| matches!(i.op, Op::Dx { opcode: 140, .. })).args[0];
    let mut take = |id| {
        let code = &mut ir.blocks[0].code;
        code.remove(code.iter().position(|i| i.result == Some(id)).unwrap())
    };
    let annotate = take(dst);
    let mut create = take(annotate.args[0]);
    assert!(matches!(create.op, Op::Dx { opcode: 217, .. }));
    create.args[1] = x;
    let body = &mut ir.blocks[1].code;
    let after = body
        .iter()
        .take_while(|i| matches!(i.op, Op::Phi(_)))
        .count();
    body.splice(after..after, [create, annotate]);
    cannot_refine(ir, "descriptor selection");
}

#[test]
fn conditional_dereference_checks_the_unclipped_range_of_an_earlier_handle() {
    let make = |bounded: bool| {
        let mut ir = imported(EDGES);
        let code = &mut ir.blocks[0].code;
        let lane = code.remove(
            code.iter()
                .position(|i| matches!(i.op, Op::Dx { opcode: 93, .. }))
                .unwrap(),
        );
        let input = lane.result.unwrap();
        code.insert(0, lane);
        let index = if bounded {
            let zero = ir.values.len();
            ir.values.push(Value {
                ty: ir::UINT,
                data: Data::Zero,
            });
            ir.values.push(Value {
                ty: ir::UINT,
                data: Data::Result,
            });
            code.insert(
                1,
                Inst {
                    loc: ir::Location {
                        block: 0,
                        instruction: 1,
                    },
                    result: Some(zero + 1),
                    op: Op::Binary { code: 10, flags: 0 },
                    args: vec![input, zero],
                },
            );
            zero + 1
        } else {
            input
        };
        let dst = find(&mut ir, |i| matches!(i.op, Op::Dx { opcode: 140, .. })).args[0];
        let raw = find(&mut ir, |i| i.result == Some(dst)).args[0];
        find(&mut ir, |i| i.result == Some(raw)).args[1] = index;
        ir
    };
    cannot_refine(make(false), "clipped descriptor selection");
    let mut ir = make(true);
    let plan = verify::prepare(&mut ir, Some(&guard_root())).unwrap();
    let dst = plan.access.iter().find(|r| r.write).unwrap();
    assert!(dst.index_value.is_some());
    assert_eq!(dst.descriptor_range(2).unwrap(), 1..2);
    assert!(dst.descriptor_range(1).is_err());
}

#[test]
fn scoped_copies_keep_convergence_checks() {
    fn with_barrier(block: usize) -> Shader {
        let mut ir = imported(EDGES);
        let callee = ir.values.len();
        ir.values.push(Value {
            ty: ir::Ty::Other,
            data: Data::Function("dx.op.barrier".into()),
        });
        ir.values.push(Value {
            ty: ir::UINT,
            data: Data::Bits(9),
        });
        let code = &mut ir.blocks[block].code;
        code.push(Inst {
            loc: ir::Location {
                block,
                instruction: code.len(),
            },
            result: None,
            op: Op::Dx { opcode: 80, callee },
            args: vec![callee + 1],
        });
        ir
    }
    let mut ir = with_barrier(0);
    let plan = verify::prepare(&mut ir, Some(&guard_root())).unwrap();
    let mut text = String::new();
    assert_eq!(
        emit::body(&mut text, &ir, &plan, "return;").unwrap(),
        emit::ControlFlow::Scoped
    );
    assert_eq!(text.matches("// Explicit undef").count(), 3);
    assert_eq!(text.matches("threadgroup_barrier(").count(), 1);
    // Moving that barrier into the arm selected by the possibly missing
    // flag would let a chosen constant hide a group convergence violation.
    let Exit::Branch { yes, .. } = ir.blocks[1].exit else {
        panic!()
    };
    cannot_refine(with_barrier(yes), "nonuniform");
}

#[test]
fn open_input_domains_record_the_choice_in_both_modes() {
    // Flags 3 and mode 3 are ordinary inputs. Only their explicit missing
    // operands permit a choice. Strict analysis must still diagnose them.
    let rs = guard_root();
    let opts = CompileOptions::default();
    for bytes in [OPEN_FLAGS, OPEN_SELECTOR] {
        let req = CompileRequest::new(bytes, Some(&rs), &opts);
        let report = phi_refinements(&req).unwrap();
        assert_eq!(report.len(), 1);
        let edge = &report[0];
        assert_eq!((edge.ty, edge.bits), ("float", 0));
        assert!(edge.reason.contains("may reach dx.op.rawBufferStore"));
        assert_eq!(
            crate::native::translate_for_dispatch(&req)
                .unwrap()
                .phi_refinements,
            report
        );
        assert!(matches!(translate_strict(&req), Err(Error::Unsupported(e))
            if e.contains("possibly live undef") && e.contains(&edge.reason)));
        for t in [
            translate_unoptimized(&req).unwrap(),
            translate(&req).unwrap(),
        ] {
            assert_eq!(t.phi_refinements, report);
            assert_eq!(t.source_entry, edge.entry);
            assert!(t.msl.contains(&format!(
                "const auto next{} = as_type<float>(0x00000000u);",
                edge.phi
            )));
            assert!(t.msl.contains("pf_store("));
        }
    }
}

#[test]
fn precision_choices_keep_the_source_types_and_their_storage_widths() {
    let rs = guard_root();
    let opts = CompileOptions::default();
    let req = CompileRequest::new(PRECISION, Some(&rs), &opts);
    let choices = phi_refinements(&req).unwrap();
    let [wide, narrow] = choices.as_slice() else {
        panic!("expected both inputs, got {choices:?}");
    };
    assert_eq!((wide.ty, wide.bits), ("double", 0));
    assert_eq!((narrow.ty, narrow.bits), ("half", 0));
    assert_ne!(wide.predecessor, narrow.predecessor);
    assert!(matches!(translate_strict(&req), Err(Error::Unsupported(_))));
    let t = crate::native::translate_for_dispatch(&req).unwrap();
    assert_eq!(
        t.source_notes(),
        choices
            .iter()
            .cloned()
            .map(crate::native::SourceNote::UndefPhi)
            .collect::<Vec<_>>()
    );
    for t in [
        translate_unoptimized(&req).unwrap(),
        translate(&req).unwrap(),
    ] {
        assert_eq!(t.phi_refinements, choices);
        for (choice, literal) in [
            (wide, "0x0000000000000000ul"),
            (narrow, "as_type<float>(0x00000000u)"),
        ] {
            assert!(t
                .msl
                .contains(&format!("const auto next{} = {literal};", choice.phi)));
        }
    }
}

#[test]
fn refinement_requires_an_explicit_well_typed_phi() {
    let mut ir = imported(OPEN_SELECTOR);
    let undef = ir.values.len();
    ir.values.push(Value {
        ty: ir::FLOAT,
        data: Data::Undef,
    });
    find(&mut ir, |i| matches!(i.op, Op::Binary { code: 2, .. })).args[0] = undef;
    cannot_refine(ir, "live undef");

    let mut ir = imported(OPEN_SELECTOR);
    let bad = ir.values.len();
    ir.values.push(Value {
        ty: ir::UINT,
        data: Data::Undef,
    });
    find(&mut ir, |i| matches!(i.op, Op::Phi(_))).args[0] = bad;
    cannot_refine(ir, "operand type mismatch");

    let mut ir = imported(GUARD);
    let bad = ir.values.len();
    ir.values.push(Value {
        ty: ir::BOOL,
        data: Data::Undef,
    });
    let Exit::Branch { cond, .. } = &mut ir.blocks[0].exit else {
        panic!()
    };
    *cond = bad;
    cannot_refine(ir, "live undef");
}

#[test]
fn handles_pointers_and_required_intrinsic_operands_cannot_take_a_choice() {
    for handle in [true, false] {
        let mut ir = imported(EDGES);
        let value = if handle {
            find(&mut ir, |i| matches!(i.op, Op::Dx { opcode: 140, .. })).args[0]
        } else {
            find(&mut ir, |i| {
                matches!(i.op, Op::Memory(Access::Alloca { .. }))
            })
            .result
            .unwrap()
        };
        let ty = ir.ty(value).unwrap();
        let missing = ir.values.len();
        ir.values.push(Value {
            ty,
            data: Data::Undef,
        });
        ir.values.push(Value {
            ty,
            data: Data::Result,
        });
        let Op::Phi(from) = &ir.blocks[1].code[0].op else {
            panic!()
        };
        let op = Op::Phi(from.clone());
        let loc = ir.blocks[1].code[0].loc;
        // Even a dead copy is checked before optional elimination.
        ir.blocks[1].code.insert(
            0,
            Inst {
                loc,
                op,
                result: Some(missing + 1),
                args: vec![value, value, missing],
            },
        );
        cannot_refine(
            ir,
            if handle {
                "phi on Handle"
            } else {
                "without a known allocation"
            },
        );
    }

    for (n, ty, why) in [
        (0, ir::Ty::Handle, "unresolved handle"),
        (3, ir::UINT, "live undef"),
    ] {
        let mut ir = imported(EDGES);
        let missing = ir.values.len();
        ir.values.push(Value {
            ty,
            data: Data::Undef,
        });
        find(&mut ir, |i| matches!(i.op, Op::Dx { opcode: 140, .. })).args[n] = missing;
        cannot_refine(ir, why);
    }
}

#[test]
fn pixel_masks_prove_only_the_bits_fixed_on_this_edge() {
    const MASKED: &[u8] = include_bytes!("../../../tests/fixtures/guard_masked.ps.dxil");
    const OPEN: &[u8] = include_bytes!("../../../tests/fixtures/guard_open.ps.dxil");
    let mut srv = range(Class::Srv, 3, 1, 0);
    srv.register_space = 1;
    let rs = root(vec![Param::DescriptorTable(vec![srv])]);
    let opts = CompileOptions {
        int_rt_mask: 2,
        ..Default::default()
    };
    for translate in [translate_unoptimized, translate] {
        let t = translate(&CompileRequest::new(MASKED, Some(&rs), &opts)).unwrap();
        assert!(t.msl.contains("unobserved phi copies"));
        // x == 7 skips the load but selects its value using an independent bit.
        assert!(t.phi_refinements.is_empty());
        let req = CompileRequest::new(OPEN, Some(&rs), &opts);
        assert!(matches!(translate_strict(&req),
            Err(Error::Unsupported(e)) if e.contains("possibly live undef") && e.contains("may reach dx.op.storeOutput")));
        let t = translate(&req).unwrap();
        assert_eq!(t.phi_refinements.len(), 1);
        assert!(t.msl.contains("Explicit undef"));
    }
}

#[test]
fn masked_edge_proofs_match_the_three_bit_truth_table() {
    // Keep the actual DXC graph and vary its two masks and predicates.
    // Skip the load on (x & a) == b or (x & a) != 0. Observe the payload
    // when (x & c) is zero or nonzero. All higher bits are irrelevant.
    let mut ir = imported(include_bytes!(
        "../../../tests/fixtures/guard_masked.ps.dxil"
    ));
    let Exit::Branch { cond, .. } = ir.blocks[0].exit else {
        panic!()
    };
    let select = find(&mut ir, |i| matches!(i.op, Op::Select)).args[0];
    let operand = |ir: &mut Shader, id| find(ir, |i| i.result == Some(id)).args[0];
    let (skip_mask, use_mask) = (operand(&mut ir, cond), operand(&mut ir, select));
    let first = ir.values.len();
    ir.values.extend((0..8).map(|n| Value {
        ty: ir::UINT,
        data: Data::Bits(n),
    }));
    let cmp = |same| Op::Compare {
        predicate: if same { 32 } else { 33 },
        flags: 0,
    };
    for a in 1..8 {
        find(&mut ir, |i| i.result == Some(skip_mask)).args[1] = first + a;
        for (b, eq) in (0..8)
            .filter(|b| b & !a == 0)
            .map(|b| (b, true))
            .chain([(0, false)])
        {
            let test = find(&mut ir, |i| i.result == Some(cond));
            test.args[1] = first + b;
            test.op = cmp(eq);
            for c in 1..8 {
                find(&mut ir, |i| i.result == Some(use_mask)).args[1] = first + c;
                for zero in [true, false] {
                    find(&mut ir, |i| i.result == Some(select)).op = cmp(zero);
                    let observed = (0..8).any(|x| ((x & a == b) == eq) && ((x & c == 0) == zero));
                    let accepted = match guards::verify(&ir) {
                        Ok(_) => true,
                        Err(Error::Unsupported(e)) if e.contains("possibly live undef") => false,
                        Err(e) => panic!("unexpected diagnostic: {e}"),
                    };
                    assert_eq!(accepted, !observed, "a={a} b={b} eq={eq} c={c} zero={zero}");
                }
            }
        }
    }
}

#[test]
fn reprove_each_iteration_and_every_observation() {
    // Reading the previous payload when the current key is valid leaks an
    // earlier skipped iteration. The key load is a new value each time.
    let mut ir = imported(CARRY);
    let old = ir
        .blocks
        .iter()
        .flat_map(|b| &b.code)
        .find(|i| matches!(i.op, Op::Phi(_)) && i.args.iter().any(|&v| ir.undef(v)))
        .unwrap()
        .result
        .unwrap();
    let add = find(&mut ir, |i| matches!(i.op, Op::Select)).args[1];
    find(&mut ir, |i| i.result == Some(add)).args[0] = old;
    declined(&ir);

    // A parallel copy into the next iteration's running sum can also
    // observe the skipped payload, even when this iteration did not.
    let mut ir = imported(CARRY);
    let sum = find(&mut ir, |i| matches!(i.op, Op::Select)).args[2];
    let phi = find(&mut ir, |i| i.result == Some(sum));
    let Op::Phi(pred) = &phi.op else { panic!() };
    phi.args[pred.iter().position(|&p| p != 0).unwrap()] = old;
    declined(&ir);

    // An eager read by an operation that is not total must fail even if
    // the resulting value is consumed only by an unselected arm.
    for code in [3, 7] {
        let mut ir = imported(CARRY);
        let op = find(&mut ir, |i| i.result == Some(add));
        op.op = Op::Binary { code, flags: 0 };
        op.args[1] = old;
        declined(&ir);
        cannot_refine(
            ir,
            if code == 3 {
                "unsafe integer division"
            } else {
                "unbounded shift"
            },
        );
    }
    let mut ir = imported(CARRY);
    find(&mut ir, |i| matches!(i.op, Op::Select))
        .args
        .swap(1, 2);
    declined(&ir);

    // A branch is itself an observation.
    let mut ir = imported(CARRY);
    let cmp = find(&mut ir, |i| {
        matches!(i.op, Op::Compare { predicate: 32, .. })
    });
    cmp.args[0] = old;
    declined(&ir);
}

#[test]
fn inner_loop_and_parallel_self_copies_use_the_previous_iteration() {
    // Insert a two-iteration loop between Guard's missing input and its
    // conditional store. On the second visit, "again" is false, but an
    // edge copying it into "observe" must read the previous true value.
    let mut ir = imported(GUARD);
    let Exit::Branch { yes: join, .. } = ir.blocks[0].exit else {
        panic!()
    };
    let payload = ir.blocks[join].code[0].result.unwrap();
    let Exit::Branch { cond, yes, no } = ir.blocks[join].exit else {
        panic!()
    };
    let header = ir.blocks.len();
    let mut value = |ty, data| {
        ir.values.push(Value { ty, data });
        ir.values.len() - 1
    };
    let off = value(ir::BOOL, Data::Zero);
    let on = value(ir::BOOL, Data::Bits(1));
    let again = value(ir::BOOL, Data::Result);
    let observe = value(ir::BOOL, Data::Result);
    let copy = value(ir::UINT, Data::Result);
    let phi = |instruction, id, first, next| Inst {
        loc: ir::Location {
            block: header,
            instruction,
        },
        result: Some(id),
        op: Op::Phi(vec![join, header]),
        args: vec![first, next],
    };
    ir.blocks[join].exit = Exit::Jump(header);
    ir.blocks.push(ir::Block {
        code: vec![
            phi(0, again, on, off),
            phi(1, observe, cond, off),
            phi(2, copy, payload, copy),
        ],
        exit: Exit::Branch {
            cond: again,
            yes: header,
            no: header + 1,
        },
    });
    ir.blocks.push(ir::Block {
        code: vec![],
        exit: Exit::Branch {
            cond: observe,
            yes,
            no,
        },
    });

    // Check both the direct use (which needs an inner back edge) and
    // the loop-carried use (which needs a fresh proof on the self copy).
    for src in [payload, copy] {
        let square = find(&mut ir, |i| matches!(i.op, Op::Binary { code: 2, .. }));
        square.args = vec![src, src];
        ir.blocks[header].code[1].args[1] = off;
        verify::check(&ir, Some(&guard_root())).unwrap();
        ir.blocks[header].code[1].args[1] = again;
        declined(&ir);
    }
}

#[test]
fn a_switch_must_cover_the_entire_proved_domain() {
    let mut ir = imported(PICK);
    // External inputs have no trusted bounds.
    let unmasked = find(&mut ir, |i| matches!(i.op, Op::Binary { code: 10, .. })).args[0];
    let Exit::Switch { selector, .. } = &mut ir.blocks[0].exit else {
        panic!()
    };
    *selector = unmasked;
    declined(&ir);

    let mut ir = imported(PICK);
    let Exit::Switch { cases, .. } = &mut ir.blocks[0].exit else {
        panic!()
    };
    cases[0].0 = 4; // same count, with a hole at zero
    declined(&ir);

    // Even when the default is impossible a reachable case can enter
    // that block. LLVM repeats its (identical) incoming phi operand.
    let Exit::Switch { cases, default, .. } = &mut ir.blocks[0].exit else {
        panic!()
    };
    cases.push((0, *default));
    let target = *default;
    let i = &mut ir.blocks[target].code[0];
    let Op::Phi(pred) = &mut i.op else { panic!() };
    i.args
        .push(i.args[pred.iter().position(|&p| p == 0).unwrap()]);
    pred.push(0);
    declined(&ir);
    verify::prepare(&mut ir, Some(&guard_root())).unwrap();
    assert_eq!(ir.refined.len(), 1);
    let i = &ir.blocks[target].code[0];
    let Op::Phi(pred) = &i.op else { panic!() };
    assert_eq!(
        i.args[pred.iter().position(|&p| p == 0).unwrap()],
        *i.args.last().unwrap()
    );
}

#[test]
fn publication_needs_one_writer_a_rendezvous_and_guarded_readers() {
    let mut ir = imported(PUBLISH);
    ir.threads[1] = 2; // local_id.x == 0 now elects two writers
    declined(&ir);

    let mut ir = imported(PUBLISH);
    for b in &mut ir.blocks {
        b.code
            .retain(|i| !matches!(i.op, Op::Dx { opcode: 80, .. }));
    }
    declined(&ir);

    let mut ir = imported(PUBLISH);
    let join = find(&mut ir, |i| matches!(i.op, Op::Dx { opcode: 80, .. }))
        .loc
        .block;
    let Exit::Branch { yes, no, .. } = &mut ir.blocks[join].exit else {
        panic!()
    };
    std::mem::swap(yes, no);
    declined(&ir);

    // Invert the published flag too. The zero arm now owns the payload.
    let addr = ir.blocks[join]
        .code
        .iter()
        .find(|i| matches!(i.op, Op::Memory(Access::Load)))
        .unwrap()
        .args[0];
    let flag = find(&mut ir, |i| {
        matches!(i.op, Op::Memory(Access::Store)) && i.args[0] == addr
    })
    .args[1];
    find(&mut ir, |i| i.result == Some(flag)).args.swap(0, 1);
    let plan = verify::check(&ir, Some(&guard_root())).unwrap();
    let mut msl = String::new();
    emit::body(&mut msl, &ir, &plan, "return;").unwrap();
    assert!(msl.contains("== 0u) { // guarded shared store"));

    // A second reader outside the conditional invalidates the proof,
    // even when an optimizer might subsequently delete that load.
    let base = find(&mut ir, |i| matches!(i.op, Op::Memory(Access::Store))).args[0];
    let id = ir.values.len();
    ir.values.push(Value {
        ty: ir::UINT,
        data: Data::Result,
    });
    let loc = ir.blocks[join].code[0].loc;
    ir.blocks[join].code.push(Inst {
        op: Op::Memory(Access::Load),
        result: Some(id),
        args: vec![base],
        loc,
    });
    declined(&ir);

    let mut ir = imported(PUBLISH);
    let store = find(&mut ir, |i| matches!(i.op, Op::Memory(Access::Store)));
    let (base, writer, args, loc) = (
        store.args[0],
        store.loc.block,
        store.args.clone(),
        store.loc,
    );
    ir.blocks[writer].code.push(Inst {
        op: Op::Memory(Access::Store),
        result: None,
        args,
        loc,
    });
    declined(&ir);
    ir.blocks[writer].code.pop();
    ir.values.push(Value {
        ty: ir.values[base].ty,
        data: Data::Address { base, bytes: 0 },
    });
    declined(&ir);
}
