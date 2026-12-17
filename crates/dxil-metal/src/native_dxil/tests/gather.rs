use super::*;
use crate::runtime::DescriptorTableEntry as Slot;
use ir::{Data, Inst, Op, Shader, Value, UINT};

pub(super) const COLOR: &[u8] = include_bytes!("../fixtures/gather.dxil");
pub(super) const RUN: &[u8] = include_bytes!("../fixtures/gather_run.dxil");

#[test]
fn gather_snap_preserves_contract_and_only_changes_compute_coordinates() {
    let rs = signature();
    let opts = CompileOptions::default();
    for bytes in [RUN, COLOR, INTEGER, PIXEL] {
        let req = CompileRequest::new(bytes, Some(&rs), &opts);
        for gather_runs in [false, true] {
            let tr = |gather_snap| {
                translate_with_passes(
                    &req,
                    Passes {
                        gather_snap,
                        gather_runs,
                        ..Passes::NONE
                    },
                )
                .unwrap()
            };
            let before = tr(false);
            let mut after = tr(true);
            if bytes == PIXEL {
                assert_eq!(after, before);
                continue;
            }
            let count = after.optimizations.len();
            after.optimizations.retain(|o| o.pass != "gather_snap");
            assert_eq!(after.optimizations.len() + 1, count);
            let snap = include_str!("../texture/gather_snap.metal");
            let cell = include_str!("../texture/gather_cell.metal");
            assert_eq!(after.msl.matches(snap).count(), 1);
            after.msl = after.msl.replace(snap, cell);
            assert_eq!(after, before);
        }
    }
}

#[test]
fn gather_runs_preserve_slots_offsets_and_components() {
    let rs = signature();
    let opts = CompileOptions::default();
    for bytes in [RUN, COLOR, INTEGER, PIXEL] {
        let req = CompileRequest::new(bytes, Some(&rs), &opts);
        let tr = |gather_runs| {
            translate_with_passes(
                &req,
                Passes {
                    gather_runs,
                    ..Passes::NONE
                },
            )
            .unwrap()
        };
        let before = tr(false);
        let mut after = tr(true);
        if bytes != RUN {
            assert_eq!(before, after);
            continue;
        }
        assert_eq!(after.msl.matches("pf_gather_coord(float2(").count(), 2);
        assert_eq!(after.msl.matches("if (!is_null_texture(t.tex))").count(), 1);
        assert_eq!(after.msl.matches(".gather(").count(), 4);
        for c in ["x", "y", "z", "w"] {
            assert_eq!(after.msl.matches(&format!("component::{c}")).count(), 1);
        }
        assert_eq!(
            after
                .optimizations
                .iter()
                .filter(|o| o.pass == "gather_runs")
                .count(),
            1
        );
        after.optimizations.retain(|o| o.pass != "gather_runs");
        after.msl = before.msl.clone();
        assert_eq!(before, after);
    }
}

#[test]
fn gather_runs_stop_at_dependent_coordinates() {
    let rs = signature();
    let mut shader = imported(RUN);
    let mut plan = verify::prepare(&mut shader, Some(&rs)).unwrap();
    link_access(&mut shader, Some(&rs), &mut plan, Some(Passes::NONE)).unwrap();
    compute_guards(&shader, &mut plan);
    let runs = |ir: &Shader| {
        let mut changes = Vec::new();
        emit::GatherRuns::derive(ir, &plan, &mut changes);
        changes.len()
    };
    assert_eq!(runs(&shader), 1);
    let code = &mut shader.blocks[0].code;
    let sites: Vec<_> = code
        .iter()
        .enumerate()
        .filter_map(|(j, i)| matches!(i.op, Op::Dx { opcode: 73, .. }).then_some(j))
        .collect();
    let first = code[sites[0]].result.unwrap();
    let lane = code[sites[0] + 1..sites[1]]
        .iter()
        .find(|i| matches!(i.op, Op::Extract(0)) && i.args == [first])
        .unwrap()
        .result
        .unwrap();
    code[sites[2]].args[2] = lane;
    assert_eq!(runs(&shader), 0);
}

const DEPTH: &[u8] = include_bytes!("../fixtures/gather_depth.dxil");
const RAW: &[u8] = include_bytes!("../fixtures/gather_raw.dxil");
pub(super) const INTEGER: &[u8] = include_bytes!("../fixtures/gather_int.dxil");
const PIXEL: &[u8] = include_bytes!("../fixtures/gather_pixel.dxil");

pub(super) fn signature() -> std::sync::Arc<RootSignature> {
    root(vec![
        Param::DescriptorTable(vec![range(Class::Srv, 0, 3, 0), range(Class::Uav, 0, 1, 3)]),
        Param::DescriptorTable(vec![range(Class::Sampler, 0, 2, 0)]),
    ])
}

#[test]
fn gather_contract_survives_optimization() {
    let rs = signature();
    let opts = CompileOptions::default();
    for bytes in [COLOR, INTEGER, PIXEL] {
        let req = CompileRequest::new(bytes, Some(&rs), &opts);
        let t = translate(&req).unwrap();
        // An optimized selector can have a different diagnostic SSA number.
        // Its interval, uniformity and all submission requirements must agree.
        let contracts = |mut access: Vec<ResourceAccess>| {
            for r in &mut access {
                r.index_value = r.index_value.map(|_| 0);
            }
            access
        };
        assert_eq!(
            contracts(t.access.clone()),
            contracts(translate_unoptimized(&req).unwrap().access)
        );
        assert!(t.msl.contains(".gather(") && t.msl.contains("pf_gather_coord(float2("));
        assert_eq!(t.msl.matches("const auto pf_gather_coord").count(), 1);
        for r in &t.access {
            if r.kind.texture_component().is_some() {
                assert!(r.sampled && r.read && !r.write && !r.texel_load);
                assert!(!r.comparison);
                assert_eq!(r.nonuniform, bytes == PIXEL);
                r.check_descriptor(&Slot::NULL).unwrap();
                assert!(r.check_descriptor(&Slot::texture(1, 1., 0)).is_err());
            }
            if r.kind == ResourceKind::Sampler {
                assert!(r.read && !r.zero_bias);
                assert!(!r.comparison);
                assert!(r.check_descriptor(&Slot::NULL).is_err());
            }
        }
    }
}

fn call(ir: &mut Shader, opcode: u32) -> &mut Inst {
    ir.blocks
        .iter_mut()
        .flat_map(|b| &mut b.code)
        .find(|i| matches!(i.op, Op::Dx { opcode: op, .. } if op == opcode))
        .unwrap()
}

fn word(ir: &mut Shader, data: Data) -> usize {
    let id = ir.values.len();
    ir.values.push(Value { ty: UINT, data });
    id
}

fn rejects(ir: &Shader, why: &str, capability: bool) {
    let e = verify::check(ir, Some(&signature())).err().unwrap();
    assert_eq!(e.is_unsupported(), capability, "{e}");
    let message = e.to_string();
    assert!(
        message.contains(why) && message.contains("instruction"),
        "{e}"
    );
}

#[test]
fn gather_checks_offsets_and_coordinates_separately() {
    let mut ir = imported(COLOR);
    let undef = word(&mut ir, Data::Undef);
    call(&mut ir, 73).args[7] = undef;
    rejects(&ir, "live undef", true);
    call(&mut ir, 73).args[6] = undef;
    verify::check(&ir, Some(&signature())).unwrap(); // omitted pair
    let g = call(&mut ir, 73);
    g.args[4] = g.args[2];
    rejects(&ir, "unexpected coordinate", false);

    let mut ir = imported(CUBES);
    let zero = word(&mut ir, Data::Zero);
    call(&mut ir, 73).args[6] = zero;
    rejects(&ir, "unexpected coordinate, offset or mip", false);

    for kind in [
        ResourceKind::Texture1d { component: 4 },
        ResourceKind::Texture3d { component: 4 },
    ] {
        let mut ir = imported(INTEGER);
        ir.resources
            .iter_mut()
            .find(|r| r.class == Class::Srv && r.register == 0)
            .unwrap()
            .kind = kind;
        rejects(&ir, "requires a 2D or cube texture", false);
    }
}

#[test]
fn gather_does_not_widen_sample_or_load_offsets() {
    for (op, first) in [(62, 6), (66, 5)] {
        let mut ir = imported(LAYERS);
        let wide = word(&mut ir, Data::Bits(8));
        let zero = word(&mut ir, Data::Zero);
        call(&mut ir, op).args[first..first + 2].copy_from_slice(&[wide, zero]);
        let err = verify::check(&ir, Some(&image_root(3))).err().unwrap();
        assert!(
            err.is_unsupported() && err.to_string().contains("outside Metal range"),
            "{err}"
        );
        let dynamic = call(&mut ir, 66).args[2];
        call(&mut ir, op).args[first] = dynamic;
        let err = verify::check(&ir, Some(&image_root(3))).err().unwrap();
        assert!(
            err.is_unsupported() && err.to_string().contains("dynamic texture offset"),
            "{err}"
        );
    }
}

#[test]
fn distinct_gather_instructions_decline_before_and_after_optimization() {
    let rs = signature();
    let opts = CompileOptions::default();
    for (bytes, why) in [
        (DEPTH, "comparison gather requires D3D denormal handling"),
        (RAW, "AdvancedTextureOps"),
    ] {
        let req = CompileRequest::new(bytes, Some(&rs), &opts);
        for result in [translate(&req), translate_unoptimized(&req)] {
            let e = result.unwrap_err();
            assert!(e.is_unsupported() && e.to_string().contains(why), "{e}");
            if bytes == DEPTH {
                assert!(e.to_string().contains("instruction"), "{e}");
            }
        }
    }
}

#[test]
fn gather_rejects_wrong_sampler_channel_status_and_signature() {
    let mut ir = imported(DEPTH);
    let Op::Dx { callee, .. } = call(&mut ir, 73).op else {
        unreachable!()
    };
    let g = call(&mut ir, 74);
    g.op = Op::Dx { opcode: 73, callee };
    g.args.pop(); // An ordinary gather using the comparison sampler.
    rejects(&ir, "ordinary sampler", false);

    let mut ir = imported(COLOR);
    let bad = word(&mut ir, Data::Bits(4));
    call(&mut ir, 73).args[8] = bad;
    rejects(&ir, "gather channel", false);
    let g = call(&mut ir, 73);
    g.args[8] = g.args[6];
    rejects(&ir, "expected constant", false);

    let mut ir = imported(COLOR);
    let result = call(&mut ir, 73).result.unwrap();
    let extract = ir
        .blocks
        .iter_mut()
        .flat_map(|b| &mut b.code)
        .find(|i| matches!(i.op, Op::Extract(_)) && i.args[0] == result)
        .unwrap();
    extract.op = Op::Extract(4);
    rejects(&ir, "residency status", true);
    let mut ir = imported(COLOR);
    call(&mut ir, 73).args.pop();
    rejects(&ir, "expected dx.op.textureGather", false);
}

#[cfg(target_os = "macos")]
#[test]
#[ignore = "requires the macOS, iOS and iOS Simulator Metal toolchains"]
fn gather_libraries() {
    use crate::spirv_metal::{MetalTarget, MetalToolchain};
    let rs = signature();
    let opts = CompileOptions::default();
    for target in [
        MetalTarget::macos(26, 0),
        MetalTarget::ios(26, 0),
        MetalTarget::ios_simulator(26, 0),
    ] {
        let tools = MetalToolchain::discover(target).unwrap();
        for bytes in [COLOR, INTEGER, PIXEL] {
            let t = translate(&CompileRequest::new(bytes, Some(&rs), &opts)).unwrap();
            let lib = tools
                .compile(&t.msl)
                .unwrap_or_else(|e| panic!("{target:?} {}: {e}", t.source_entry));
            target.check_deployment(&lib).unwrap();
        }
    }
}

pub(super) const SWITCH: &[u8] = include_bytes!("../fixtures/gather_switch.dxil");

#[test]
fn gather_switch_retains_fixed_bindings_and_default() {
    let rs = signature();
    let opts = CompileOptions::default();
    let req = CompileRequest::new(SWITCH, Some(&rs), &opts);
    for gather_runs in [false, true] {
        let lower = |gather_switch| {
            translate_with_passes(
                &req,
                Passes {
                    gather_runs,
                    gather_switch,
                    ..Passes::NONE
                },
            )
            .unwrap()
        };
        let before = lower(false);
        let after = lower(true);
        if !gather_runs {
            assert_eq!(after, before);
            continue;
        }
        assert_eq!(
            after
                .optimizations
                .iter()
                .filter(|o| o.pass == "gather_switch")
                .count(),
            1
        );
        assert_eq!(before.msl.matches(".gather(").count(), 9);
        assert_eq!(after.msl.matches(".gather(").count(), 3);
        assert_eq!(after.msl.matches("is_null_texture(t.tex)").count(), 1);
        assert!(after.msl.contains("->slots[0u + v"));
        assert!(after.msl.contains(" < 3u) {"));
        assert_eq!(before.access, after.access);
        assert_eq!(before.reflection, after.reflection);
    }
}

#[test]
fn gather_switch_requires_equivalent_arms_and_uniform_selection() {
    for change in 0..6 {
        let rs = signature();
        let mut ir = imported(SWITCH);
        let mut plan = verify::prepare(&mut ir, Some(&rs)).unwrap();
        link_access(&mut ir, Some(&rs), &mut plan, Some(Passes::NONE)).unwrap();
        compute_guards(&ir, &mut plan);
        let ir::Exit::Switch { cases, .. } = &mut ir.blocks[0].exit else {
            panic!()
        };
        let arm = cases[1].1;
        if change == 1 {
            cases[2].0 = 4;
        }
        if change == 2 {
            ir.threads[2] = 2;
        }
        let code = &mut ir.blocks[arm].code;
        match change {
            3 => {
                let extract = code
                    .iter_mut()
                    .find(|i| matches!(i.op, Op::Extract(0)))
                    .unwrap();
                extract.op = Op::Extract(1);
            }
            4 => {
                for i in code {
                    if matches!(i.op, Op::Dx { opcode: 73, .. }) {
                        i.args.swap(2, 3);
                    }
                }
            }
            5 => {
                let image = code
                    .iter()
                    .find(|i| matches!(i.op, Op::Dx { opcode: 73, .. }))
                    .unwrap()
                    .args[0];
                let Binding::Table { index, .. } = &mut plan.access[plan.handles[&image]].binding
                else {
                    panic!()
                };
                *index = 0;
            }
            _ => {}
        }
        plan.gather_runs = emit::GatherRuns::derive(&ir, &plan, &mut vec![]);
        plan.gather_switch = true;
        let text = emit::source(&ir, &plan, "checked").unwrap();
        let ir::Exit::Switch { cases, .. } = &ir.blocks[0].exit else {
            unreachable!()
        };
        for (index, &(_, block)) in cases.iter().enumerate() {
            for i in &ir.blocks[block].code {
                let (ty, retained) = match i.op {
                    Op::Dx { opcode: 73, .. } => ("float4", index == 0),
                    Op::Extract(_) => ("float", false),
                    _ => continue,
                };
                let id = i.result.unwrap();
                let declaration = format!("  {ty} v{id};");
                assert_eq!(
                    text.lines().any(|line| line == declaration),
                    change != 0 || retained,
                    "declaration {declaration}, change {change}"
                );
            }
        }
        assert_eq!(
            text.matches(".gather(").count(),
            if change == 0 { 3 } else { 9 },
            "change {change}"
        );
    }
}
