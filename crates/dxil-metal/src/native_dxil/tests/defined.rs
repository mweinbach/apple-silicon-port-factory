use super::*;
use ir::{Data, Exit, Inst, Op, Shader, Value};
use memory::Access;

pub(super) const CARRY: &[u8] = include_bytes!("../fixtures/guard_carry.dxil");
pub(super) const PUBLISH: &[u8] = include_bytes!("../fixtures/guard_publish.dxil");
pub(super) const PICK: &[u8] = include_bytes!("../fixtures/guard_pick.dxil");
pub(super) const TINT: &[u8] = include_bytes!("../fixtures/guard_tint.dxil");

fn declined(ir: &Shader) {
    match verify::check(ir, Some(&guard_root())) {
        Err(Error::Unsupported(e)) if e.contains("possibly live undef") => (),
        Err(e) => panic!("unexpected diagnostic: {e}"),
        Ok(_) => panic!("accepted an observable or unproved phi"),
    }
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
        for bytes in [CARRY, PUBLISH, PICK, TINT] {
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
fn open_input_domains_decline_in_both_modes_at_the_observation() {
    // flags == 3 and mode == 3.0 are each ordinary inputs. Neither shape
    // admits a default value, even when an application usually avoids it.
    let rs = guard_root();
    let opts = CompileOptions::default();
    for bytes in [
        &include_bytes!("../fixtures/guard_open_flags.dxil")[..],
        &include_bytes!("../fixtures/guard_open_selector.dxil")[..],
    ] {
        let req = CompileRequest::new(bytes, Some(&rs), &opts);
        for t in [translate_unoptimized(&req), translate(&req)] {
            assert!(matches!(t, Err(Error::Unsupported(e))
                if e.contains("possibly live undef") && e.contains("may reach dx.op.rawBufferStore")));
        }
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
        assert!(
            matches!(translate(&CompileRequest::new(OPEN, Some(&rs), &opts)),
            Err(Error::Unsupported(e)) if e.contains("possibly live undef") && e.contains("may reach dx.op.storeOutput"))
        );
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
        find(&mut ir, |i| i.result == Some(add)).op = Op::Binary { code, flags: 0 };
        declined(&ir);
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
