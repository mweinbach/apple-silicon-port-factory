use super::*;
use ir::{Exit, Op};

#[test]
fn keep_the_read_fence_and_all_descriptor_checks() {
    assert!(!Passes::NONE.terminal_tiles);
    assert_eq!(
        Passes::default().terminal_tiles,
        cfg!(feature = "experimental-terminal-tiles")
    );
    let rs = texel_root();
    let opts = CompileOptions::default();
    let req = CompileRequest::new(TERMINAL_TILE, Some(&rs), &opts);
    for base in [Passes::NONE, Passes::default()] {
        let build = |terminal_texture_writes, terminal_tiles| {
            translate_with_passes(
                &req,
                Passes {
                    terminal_texture_writes,
                    terminal_tiles,
                    ..base
                },
            )
            .unwrap()
        };
        assert_eq!(build(false, true), build(false, false));
        let control = build(true, false);
        let mut tile = build(true, true);
        assert_eq!(control.msl.matches(".fence()").count(), 4);
        assert_eq!(tile.msl.matches(".fence()").count(), 1);
        assert!(tile.msl.find(".fence()").unwrap() < tile.msl.rfind("t.tex.read(").unwrap());
        assert_eq!(tile.msl.matches("t.tex.write(").count(), 5);
        let strip = |s: &str| {
            s.lines()
                .filter(|line| line.trim() != "t.tex.fence();")
                .collect::<Vec<_>>()
                .join("\n")
        };
        assert_eq!(strip(&tile.msl), strip(&control.msl));
        let count = tile.optimizations.len();
        tile.optimizations.retain(|o| o.pass != "terminal_tiles");
        assert_eq!(count - tile.optimizations.len(), 3);
        tile.msl.clone_from(&control.msl);
        assert_eq!(tile, control);
    }
}

#[test]
fn require_a_fixed_disjoint_tile_and_no_later_observer() {
    let rs = texel_root();
    for case in 0..22 {
        let mut ir = imported(TERMINAL_TILE);
        let mut plan = verify::check(&ir, Some(&rs)).unwrap();
        let code = &mut ir.blocks[0].code;
        let sites: Vec<_> = code
            .iter()
            .enumerate()
            .filter_map(|(n, i)| matches!(i.op, Op::Dx { opcode: 67, .. }).then_some(n))
            .collect();
        let [_, a, b, c, d] = sites[..] else {
            panic!("expected one update and four tile stores")
        };
        let handle = code[d].args[0];
        let r = &mut plan.access[plan.handles[&handle]];
        let x = code[a].args[1];
        let shift = code.iter().position(|i| i.result == Some(x)).unwrap();
        let other = code[shift].args[0];
        let read = code
            .iter()
            .rposition(|i| matches!(i.op, Op::Dx { opcode: 66, .. }))
            .unwrap();
        match case {
            0 => {}
            1 => code[b].args[1] = x,
            2 => code[shift].op = Op::Binary { code: 11, flags: 0 },
            3 => code[shift].args[1] = other,
            4 => code[shift].op = Op::Binary { code: 7, flags: 1 },
            5 => code[c].args[0] = other,
            6 => code[b].loc = code[c].loc,
            7 => code[d].loc = code[a].loc,
            8 => {
                let load = code.remove(read);
                code.push(load);
            }
            9 => {
                let load = code.remove(read);
                code.insert(c - 1, load);
            }
            10 => {
                code[c - 1].op = Op::Dx {
                    opcode: 80,
                    callee: handle,
                }
            }
            11 => ir.blocks[0].exit = Exit::Jump(0),
            12 => r.guarded_texture = true,
            13 => r.count = Some(2),
            14 => r.binding = bindings::Binding::Heap { index: 1 },
            15 => r.globally_coherent = true,
            16 => r.atomic = true,
            17 => r.raster_ordered = true,
            18 => r.index_value = Some(u32::try_from(other).unwrap()),
            19 => ir.disable_optimizations = true,
            20 => ir.wave = Default::default(),
            21 => {
                let load = code.remove(read);
                ir.blocks[0].exit = Exit::Branch {
                    cond: other,
                    yes: 1,
                    no: 2,
                };
                ir.blocks.push(ir::Block {
                    code: vec![load],
                    exit: Exit::Return,
                });
                ir.blocks.push(ir::Block {
                    code: vec![],
                    exit: Exit::Return,
                });
            }
            _ => unreachable!(),
        }
        let changes = optimize::run(
            &mut ir,
            Some(&rs),
            &mut plan,
            Passes {
                terminal_texture_writes: true,
                terminal_tiles: true,
                ..Passes::NONE
            },
        )
        .unwrap();
        assert_eq!(
            changes
                .iter()
                .filter(|o| o.pass == "terminal_tiles")
                .count(),
            if case == 0 { 3 } else { 0 },
            "case {case}"
        );
        if matches!(case, 8 | 11 | 21) {
            assert!(plan.terminal_texture_writes.is_empty());
        }
    }
}
