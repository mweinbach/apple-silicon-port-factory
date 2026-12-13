use super::*;

pub(super) const CODE: &[u8] = include_bytes!("../fixtures/repeated_texels.dxil");

pub(super) fn layout() -> std::sync::Arc<RootSignature> {
    root(vec![Param::DescriptorTable(vec![
        range(Class::Srv, 0, 2, 1),
        range(Class::Uav, 0, 1, 3),
    ])])
}

#[test]
fn reuse_one_texel_and_preserve_every_rendezvous() {
    let opts = CompileOptions::default();
    let rs = layout();
    let req = CompileRequest::new(CODE, Some(&rs), &opts);
    for base in [Passes::NONE, Passes::default()] {
        let tr = |repeated_texels| {
            translate_with_passes(
                &req,
                Passes {
                    repeated_texels,
                    ..base
                },
            )
            .unwrap()
        };
        let control = tr(false);
        let mut selected = tr(true);
        let ops = |s: &str| {
            s.lines()
                .map(str::trim)
                .filter(|s| s.contains("barrier(") || s.contains(".write("))
                .map(str::to_owned)
                .collect::<Vec<_>>()
        };
        assert_eq!(ops(&selected.msl), ops(&control.msl));
        assert_eq!(selected.msl.matches("threadgroup_barrier(").count(), 2);
        for token in ["t.tex.read(", "is_null_texture(t.tex)"] {
            assert_eq!(control.msl.matches(token).count(), 6);
            assert_eq!(selected.msl.matches(token).count(), 5);
        }
        let before = selected.optimizations.len();
        selected
            .optimizations
            .retain(|c| c.pass != "repeated_texels");
        assert_eq!(selected.optimizations.len() + 1, before);
        selected.msl = control.msl.clone();
        assert_eq!(selected, control);
    }
}

#[test]
fn reuse_tracks_volatile_execution_handles_not_registers() {
    let mut desc = layout().desc().clone();
    desc.version = RootSignatureVersion::V1_0;
    desc.flags = 0;
    let rs = RootSignature::new_deferred(desc);
    let opts = CompileOptions::default();
    let req = CompileRequest::new(CODE, Some(&rs), &opts);
    let control = translate_with_passes(&req, Passes::NONE).unwrap();
    let trial = translate_with_passes(
        &req,
        Passes {
            repeated_texels: true,
            ..Passes::NONE
        },
    )
    .unwrap();
    assert_eq!(trial.access, control.access);
    assert!(trial.access.iter().any(|r| r.class == Class::Srv));
    for r in &trial.access {
        assert_eq!(
            r.flags,
            crate::root_signature::flags::RANGE_V1_0_DEFAULT_CBV_SRV_UAV
        );
    }
    assert_eq!(trial.msl.matches("t.tex.read(").count(), 5);

    // Redirect the second read to the neighbor's handle. It now defines
    // the neighbor's value and may no longer reuse the first read.
    let mut ir = imported(CODE);
    let initial = verify::prepare(&mut ir, Some(&rs)).unwrap();
    let sites: Vec<_> = ir.blocks[0]
        .code
        .iter()
        .enumerate()
        .filter(|(_, i)| matches!(i.op, ir::Op::Dx { opcode: 66, .. }))
        .map(|(n, i)| (n, i.result.unwrap(), i.args[0]))
        .collect();
    assert_eq!(sites.len(), 6);
    assert_ne!(sites[1].2, sites[4].2);
    let pairs = optimize::repeated_texels::derive(&ir, &initial).unwrap();
    assert_eq!(pairs.get(&sites[1].1), Some(&sites[0].1));
    ir.blocks[0].code[sites[1].0].args[0] = sites[4].2;
    let rebound = verify::check(&ir, Some(&rs)).unwrap();
    let pairs = optimize::repeated_texels::derive(&ir, &rebound).unwrap();
    assert_eq!(pairs.len(), 1);
    assert_eq!(pairs.get(&sites[4].1), Some(&sites[1].1));
}

#[test]
fn retain_disjoint_channels_across_an_actual_ssa_rewrite() {
    use ir::{Block, Exit, Op};
    let rs = layout();
    let mut ir = imported(CODE);
    let sites: Vec<_> = ir.blocks[0]
        .code
        .iter()
        .enumerate()
        .filter(|(_, i)| matches!(i.op, Op::Dx { opcode: 66, .. }))
        .map(|(n, i)| (n, i.result.unwrap()))
        .collect();
    let first = sites[0].1;
    let (at, second) = sites[1];
    // Make the first read alpha-only, and the second RGB-only.
    for i in &mut ir.blocks[0].code {
        if let Op::Extract(lane) = &mut i.op {
            if i.args[0] == first {
                *lane = 3;
            } else if i.args[0] == second && *lane == 3 {
                *lane = 0;
            }
        }
    }
    let mut tail = ir.blocks[0].code.split_off(at);
    for (n, i) in tail.iter_mut().enumerate() {
        i.loc.block = 1;
        i.loc.instruction = n;
    }
    ir.blocks[0].exit = Exit::Jump(1);
    ir.blocks.push(Block {
        code: tail,
        exit: Exit::Return,
    });
    let mut plan = verify::prepare(&mut ir, Some(&rs)).unwrap();
    let before = optimize::used_lanes(&ir);
    assert_eq!((before[first], before[second]), (8, 7));
    let changes = optimize::run(
        &mut ir,
        Some(&rs),
        &mut plan,
        Passes {
            repeated_texels: true,
            ..Passes::NONE
        },
    )
    .unwrap();
    assert_eq!(
        changes
            .iter()
            .filter(|o| o.pass == "repeated_texels")
            .count(),
        1
    );
    verify::check(&ir, Some(&rs)).unwrap();
    let after = optimize::used_lanes(&ir);
    assert_eq!((after[first], after[second]), (15, 0));
    assert!(ir.blocks[1]
        .code
        .iter()
        .any(|i| { matches!(i.op, Op::Extract(0)) && i.args == [first] }));
}

#[test]
#[ignore = "requires the offline Metal compiler for Apple platforms"]
fn compile_repeated_texels_for_apple_targets() {
    use crate::spirv_metal::{MetalTarget, MetalToolchain};
    let opts = CompileOptions::default();
    let rs = layout();
    let req = CompileRequest::new(CODE, Some(&rs), &opts);
    let tr = translate_with_passes(
        &req,
        Passes {
            repeated_texels: true,
            ..Passes::default()
        },
    )
    .unwrap();
    assert_eq!(tr.msl.matches("t.tex.read(").count(), 5);
    for target in [
        MetalTarget::macos(26, 0),
        MetalTarget::ios(26, 0),
        MetalTarget::ios_simulator(26, 0),
    ] {
        let tool = MetalToolchain::discover(target).unwrap();
        assert!(tool.compile(&tr.msl).unwrap().starts_with(b"MTLB"));
    }
}

#[test]
fn reject_varying_guarded_and_writable_views() {
    use ir::Op;
    let rs = layout();
    let mut ir = imported(CODE);
    let mut plan = verify::prepare(&mut ir, Some(&rs)).unwrap();
    let load = ir.blocks[0]
        .code
        .iter()
        .find(|i| matches!(i.op, Op::Dx { opcode: 66, .. }))
        .unwrap();
    let index = plan.handles[&load.args[0]];
    let saved = plan.access[index].clone();
    let pairs = |p: &bindings::Plan| optimize::repeated_texels::derive(&ir, p).unwrap();
    assert_eq!(pairs(&plan).len(), 1);
    for mutation in 0..14 {
        let r = &mut plan.access[index];
        *r = saved.clone();
        match mutation {
            0 => r.count = Some(2),
            1 => r.index_value = Some(0),
            2 => r.nonuniform = true,
            3 => r.guarded_texture = true,
            4 => r.comparison = true,
            5 => r.raster_ordered = true,
            6 => r.globally_coherent = true,
            7 => r.atomic = true,
            8 => r.write = true,
            9 => r.class = Class::Uav,
            10 => r.binding = Binding::Root { offset: 0 },
            11 => r.read = false,
            12 => r.indexed_draw = Some(crate::ShaderStage::Fragment),
            13 => r.texel_load = false,
            _ => unreachable!(),
        }
        assert!(pairs(&plan).is_empty(), "mutation {mutation}");
    }
}

#[test]
fn preserve_the_device_scope_of_a_widened_rendezvous() {
    let rs = layout();
    let mut ir = imported(CODE);
    let mut plan = verify::prepare(&mut ir, Some(&rs)).unwrap();
    let count = |p: &bindings::Plan| optimize::repeated_texels::derive(&ir, p).unwrap().len();
    let uav = plan
        .access
        .iter()
        .position(|r| r.class == Class::Uav)
        .unwrap();
    assert_eq!(count(&plan), 1);
    // Simulate the plan of a signaling lane outside this read's path.
    plan.access[uav].atomic = true;
    assert_eq!(count(&plan), 1);
    plan.access[uav].globally_coherent = true;
    assert_eq!(count(&plan), 0);
}

#[test]
fn never_forward_from_a_sibling_or_through_a_dirty_join_or_loop() {
    use ir::{Block, Exit, Op};
    let rs = layout();
    let mut ir = imported(CODE);
    let plan = verify::prepare(&mut ir, Some(&rs)).unwrap();
    assert_eq!(ir.blocks.len(), 1);
    let mut code = std::mem::take(&mut ir.blocks[0].code);
    let second = code
        .iter()
        .enumerate()
        .filter(|(_, i)| matches!(i.op, Op::Dx { opcode: 66, .. }))
        .nth(1)
        .unwrap()
        .0;
    let mut tail = code.split_off(second);
    let device = tail
        .iter()
        .position(|i| matches!(i.op, Op::Dx { opcode: 80, .. }))
        .unwrap();
    let mut suffix = tail.split_off(device);
    let fence = suffix.remove(0);
    let first = code
        .iter()
        .position(|i| matches!(i.op, Op::Dx { opcode: 66, .. }))
        .unwrap();
    let site = code.split_off(first);
    let branch = Exit::Branch {
        cond: site[0].args[1],
        yes: 1,
        no: 2,
    };
    let jump = Exit::Jump(3);
    // Only the graph and the already verified texture sites enter this
    // analysis. The synthetic edges are never emitted as executable IR.
    ir.blocks = vec![
        Block { code, exit: branch },
        Block {
            code: site,
            exit: jump.clone(),
        },
        Block {
            code: vec![],
            exit: jump.clone(),
        },
        Block {
            code: tail,
            exit: Exit::Return,
        },
    ];
    let count = |ir: &ir::Shader| optimize::repeated_texels::derive(ir, &plan).unwrap().len();
    assert_eq!(count(&ir), 0);
    let first = std::mem::take(&mut ir.blocks[1].code);
    ir.blocks[0].code.extend(first);
    assert_eq!(count(&ir), 1);
    ir.blocks[2].code.push(fence);
    assert_eq!(count(&ir), 0);
    ir.blocks[2].code.clear();
    let write = suffix
        .into_iter()
        .find(|i| {
            matches!(
                i.op,
                Op::Dx {
                    opcode: 69 | 140,
                    ..
                }
            )
        })
        .unwrap();
    ir.blocks[3].code.push(write);
    assert_eq!(count(&ir), 1);
    ir.blocks[3].exit = Exit::Jump(1);
    assert_eq!(count(&ir), 0);
}
