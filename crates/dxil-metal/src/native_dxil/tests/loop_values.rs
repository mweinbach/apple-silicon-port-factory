use super::*;
use ir::{Block, Data, Exit, Id, Inst, Location, Op, Shader, Ty, Value, BOOL, FLOAT, UINT};

fn id(ir: &mut Shader, ty: Ty, data: Data) -> Id {
    let id = ir.values.len();
    ir.values.push(Value { ty, data });
    id
}

// Start from the fixture's verified texture and barrier signatures. Build
// a test-only loop between the first texture load and its old consumers.
// Only scalar calculations execute inside the loop. All original loads,
// barriers and stores retain their order, including the second identical read.
fn fixture() -> (Shader, bindings::Plan) {
    let mut ir = imported(repeated_texels::CODE);
    let first = ir.blocks[0]
        .code
        .iter()
        .position(|i| matches!(i.op, Op::Dx { opcode: 66, .. }))
        .unwrap();
    let src = ir.blocks[0].code[first].result.unwrap();
    let mut tail = ir.blocks[0].code.split_off(first + 1);
    let index = tail
        .iter()
        .position(|i| matches!(i.op, Op::Extract(0)) && i.args == [src])
        .unwrap();
    let out = tail.remove(index).result.unwrap();
    let zero = id(&mut ir, UINT, Data::Zero);
    let one = id(&mut ir, UINT, Data::Bits(1));
    let two = id(&mut ir, UINT, Data::Bits(2));
    let scale = id(&mut ir, FLOAT, Data::Bits(0x4000_0000));
    let counter = id(&mut ir, UINT, Data::Result);
    let next = id(&mut ir, UINT, Data::Result);
    let cond = id(&mut ir, BOOL, Data::Result);
    let mut code = Vec::new();
    let mut push = |result, op, args| {
        code.push(Inst {
            loc: Location {
                block: 1,
                instruction: code.len(),
            },
            result: Some(result),
            op,
            args,
        });
    };
    push(counter, Op::Phi(vec![0, 1]), vec![zero, next]);
    let mut x = id(&mut ir, FLOAT, Data::Result);
    let y = id(&mut ir, FLOAT, Data::Result);
    push(x, Op::Extract(0), vec![src]);
    push(y, Op::Extract(1), vec![src]);
    for step in 0..14 {
        let v = if step == 13 {
            out
        } else {
            id(&mut ir, FLOAT, Data::Result)
        };
        let (op, arg) = if step >= 12 {
            (4, scale)
        } else if step % 2 == 0 {
            (2, scale)
        } else {
            (0, y)
        };
        push(v, Op::Binary { code: op, flags: 0 }, vec![x, arg]);
        x = v;
    }
    push(next, Op::Binary { code: 0, flags: 0 }, vec![counter, one]);
    push(
        cond,
        Op::Compare {
            predicate: 36,
            flags: 0,
        },
        vec![next, two],
    );
    ir.blocks[0].exit = Exit::Jump(1);
    ir.blocks.push(Block {
        code,
        exit: Exit::Branch {
            cond,
            yes: 1,
            no: 2,
        },
    });
    for (n, i) in tail.iter_mut().enumerate() {
        i.loc = Location {
            block: 2,
            instruction: n,
        };
    }
    ir.blocks.push(Block {
        code: tail,
        exit: Exit::Return,
    });
    let plan = verify::check(&ir, Some(&repeated_texels::layout())).unwrap();
    (ir, plan)
}

#[test]
fn only_reuse_the_scalar_values_after_the_first_visit() {
    assert!(!Passes::NONE.loop_values);
    assert_eq!(
        Passes::default().loop_values,
        cfg!(feature = "experimental-loop-values")
    );
    let (ir, mut plan) = fixture();
    let before = emit::source(&ir, &plan, "entry").unwrap();
    let mut log = Vec::new();
    plan.loop_values = optimize::LoopValues::derive(&ir, &plan, &mut log);
    assert_eq!(log.len(), 1);
    assert_eq!(log[0].pass, "loop_values");
    let first = ir.blocks[1].code[1].result.unwrap();
    let last = ir.blocks[1].code[16].result.unwrap();
    let after = emit::source(&ir, &plan, "entry").unwrap();
    let (prefix, body) = after
        .split_once(&format!("if (!pf_ready{first}) {{"))
        .unwrap();
    assert!(prefix.contains(&format!("bool pf_ready{first} = false;")));
    let (body, _) = body
        .split_once(&format!("pf_ready{first} = true;"))
        .unwrap();
    assert!(body.contains(&format!("v{first} = ")));
    assert!(body.contains(&format!("v{last} = ")));
    assert_eq!(body.matches(" / ").count(), 2);
    assert_eq!(body.lines().filter(|l| l.contains(" = ")).count(), 16);
    let lines = |s: &str| {
        s.lines()
            .map(str::trim)
            .filter(|l| l.contains(" = ") && !l.contains("pf_ready") || l.contains("barrier("))
            .map(str::to_owned)
            .collect::<Vec<_>>()
    };
    assert_eq!(lines(&before), lines(&after));
    assert_eq!(before.matches("threadgroup_barrier(").count(), 2);
    assert_eq!(after.matches("t.tex.read(").count(), 6);
}

#[test]
fn reject_reloaded_values_recurrences_and_sensitive_schedules() {
    for case in 0..13 {
        let (mut ir, mut plan) = fixture();
        let mut log = Vec::new();
        plan.loop_values = optimize::LoopValues::derive(&ir, &plan, &mut log);
        assert_eq!(log.len(), 1);
        assert!(plan
            .loop_values
            .declare(&mut String::new(), &ir, &plan, true)
            .is_err());
        let counter = ir.blocks[1].code[0].result.unwrap();
        let first = ir.blocks[1].code[1].result.unwrap();
        let handle = ir.blocks[0].code.last().unwrap().args[0];
        let access = plan.handles[&handle];
        match case {
            0 => ir.disable_optimizations = true,
            1 => ir.blocks[1].exit = Exit::Jump(2),
            2 => ir.blocks[1].code[4].args[1] = counter,
            3 => {
                let load = ir.blocks[0].code.pop().unwrap();
                ir.blocks[1].code.insert(1, load);
            }
            4 => plan.access[access].globally_coherent = true,
            5 => plan.access[access].guarded_texture = true,
            6 => plan.memory.masked_sync = Some((1, 0)),
            7 => {
                plan.fusions
                    .insert(first, crate::native_dxil::fused::Action::Product);
            }
            8 => ir.blocks[1].code[15].op = Op::Binary { code: 2, flags: 0 },
            _ => {
                let opcode = [80, 110, 83, 245][case - 9];
                ir.blocks[1].code.last_mut().unwrap().op = Op::Dx { opcode, callee: 0 };
            }
        }
        log.clear();
        optimize::LoopValues::derive(&ir, &plan, &mut log);
        assert!(log.is_empty(), "case {case}");
        assert!(
            plan.loop_values
                .declare(&mut String::new(), &ir, &plan, false)
                .is_err(),
            "case {case}"
        );
    }
}

#[test]
fn no_loop_keeps_the_original_program_and_log() {
    let rs = repeated_texels::layout();
    let opts = CompileOptions::default();
    let req = CompileRequest::new(repeated_texels::CODE, Some(&rs), &opts);
    let lower = |loop_values| {
        inspect(
            &req,
            Passes {
                loop_values,
                repeated_texels: true,
                ..Passes::NONE
            },
        )
        .unwrap()
    };
    assert_eq!(lower(false), lower(true));
}
