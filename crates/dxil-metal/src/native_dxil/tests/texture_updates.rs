use super::*;
use ir::{Exit, Op};

#[test]
fn share_only_the_checked_update_and_keep_all_existing_fences() {
    assert!(!Passes::NONE.texture_updates);
    assert_eq!(
        Passes::default().texture_updates,
        cfg!(feature = "experimental-texture-updates")
    );
    let rs = texel_root();
    let opts = CompileOptions::default();
    for base in [Passes::NONE, Passes::default()] {
        let build = |dxil, texture_updates| {
            translate_with_passes(
                &CompileRequest::new(dxil, Some(&rs), &opts),
                Passes {
                    texture_updates,
                    ..base
                },
            )
            .unwrap()
        };
        assert_eq!(build(TEXELS, true), build(TEXELS, false));
        let control = build(TERMINAL_STORE, false);
        let mut trial = build(TERMINAL_STORE, true);
        assert_eq!(control.msl.matches("!is_null_texture(").count(), 4);
        assert_eq!(trial.msl.matches("!is_null_texture(").count(), 2);
        assert_eq!(trial.msl.matches("checked UAV update").count(), 2);
        let operations = |s: &str| {
            s.lines()
                .map(str::trim)
                .filter(|x| x.contains("t.tex."))
                .map(str::to_owned)
                .collect::<Vec<_>>()
        };
        assert_eq!(operations(&control.msl), operations(&trial.msl));
        assert_eq!(trial.msl.matches("t.tex.read(").count(), 2);
        assert_eq!(trial.msl.matches("t.tex.write(").count(), 2);
        assert_eq!(
            trial.msl.matches("t.tex.fence()").count(),
            if base.terminal_texture_writes { 1 } else { 2 }
        );
        let before = trial.optimizations.len();
        trial.optimizations.retain(|o| o.pass != "texture_updates");
        assert_eq!(before - trial.optimizations.len(), 2);
        trial.msl.clone_from(&control.msl);
        assert_eq!(trial, control);
    }
}

#[test]
fn reject_unstable_slots_and_escaping_intermediates() {
    let rs = texel_root();
    for case in 0..20 {
        let mut ir = imported(TERMINAL_STORE);
        let mut plan = verify::check(&ir, Some(&rs)).unwrap();
        let mut changes = Vec::new();
        plan.texture_updates = texture::Updates::derive(&ir, &plan, &mut changes);
        assert_eq!(changes.len(), 2);
        plan.texture_updates.verify(&ir, &plan).unwrap();
        let block = ir
            .blocks
            .iter_mut()
            .find(|b| {
                b.code
                    .iter()
                    .any(|i| matches!(i.op, Op::Dx { opcode: 66, .. }))
            })
            .unwrap();
        let start = block
            .code
            .iter()
            .position(|i| matches!(i.op, Op::Dx { opcode: 66, .. }))
            .unwrap();
        let end = block
            .code
            .iter()
            .position(|i| matches!(i.op, Op::Dx { opcode: 67, .. }))
            .unwrap();
        let handle = block.code[start].args[0];
        let id = block.code[start].result.unwrap();
        let lane = block.code[start + 1].result.unwrap();
        let r = &mut plan.access[plan.handles[&handle]];
        match case {
            0 => r.atomic = true,
            1 => r.globally_coherent = true,
            2 => r.raster_ordered = true,
            3 => r.guarded_texture = true,
            4 => r.index_value = Some(0),
            5 => r.count = None,
            6 => r.count = Some(2),
            7 => r.nonuniform = true,
            8 => r.binding = bindings::Binding::Heap { index: 1 },
            9 => block.code[end].args[0] = id,
            10 => block.code[end].args.swap(1, 2),
            11 => {
                block.exit = Exit::Switch {
                    selector: lane,
                    default: 0,
                    cases: Vec::new(),
                }
            }
            12 => {
                block.code[start + 1].op = Op::Dx {
                    opcode: 80,
                    callee: lane,
                }
            }
            13 => {
                block.code[start + 1].op = Op::Dx {
                    opcode: 119,
                    callee: lane,
                }
            }
            14 => {
                plan.load_lanes.insert(id, 0);
            }
            15 => ir.disable_optimizations = true,
            16 => r.comparison = true,
            17 => {
                plan.load_lanes.insert(lane, 0);
            }
            18 => {
                plan.fusions
                    .insert(id, crate::native_dxil::fused::Action::Product);
            }
            19 => ir.wave = Default::default(),
            _ => unreachable!(),
        }
        assert!(
            plan.texture_updates.verify(&ir, &plan).is_err(),
            "case {case}"
        );
    }
}

#[test]
#[ignore = "requires the offline Metal toolchain"]
fn compile_for_apple_targets() {
    let rs = texel_root();
    let opts = CompileOptions::default();
    let t = translate_with_passes(
        &CompileRequest::new(TERMINAL_STORE, Some(&rs), &opts),
        Passes {
            texture_updates: true,
            ..Passes::default()
        },
    )
    .unwrap();
    assert_eq!(t.msl.matches("checked UAV update").count(), 2);
    compile_scalar_for_apple_targets(&t.msl);
}
