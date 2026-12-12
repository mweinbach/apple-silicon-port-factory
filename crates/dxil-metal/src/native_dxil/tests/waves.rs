use super::*;
use ir::{Data, Op};

pub(super) const WAVES: &[u8] = include_bytes!("../fixtures/waves.dxil");

pub(super) fn wave_root() -> std::sync::Arc<RootSignature> {
    two_buffers(RootDescriptorKind::Srv)
}

pub(super) fn two_buffers(input: RootDescriptorKind) -> std::sync::Arc<RootSignature> {
    root(
        [input, RootDescriptorKind::Uav]
            .into_iter()
            .map(|kind| {
                Param::Descriptor(
                    kind,
                    RootDescriptor {
                        shader_register: 0,
                        register_space: 0,
                        flags: 0,
                    },
                )
            })
            .collect(),
    )
}

#[test]
fn original_waves_and_pipeline_width() {
    let rs = wave_root();
    let opts = CompileOptions::default();
    let req = CompileRequest::new(WAVES, Some(&rs), &opts);
    let t = crate::translate_native(&req).unwrap();
    assert_eq!(t.producer, crate::ShaderProducer::NativeDxil);
    assert!(t.msl.contains("[[thread_index_in_simdgroup]]"));
    assert!(t.msl.contains("[[threads_per_simdgroup]]"));
    assert!(t.msl.contains("simd_ballot"));
    assert!(!t.msl.contains("block_id"));
    let width = ComputeWaveRequirement::from_dxil(WAVES).unwrap();
    width.check(32).unwrap();
    for w in [0, 16, 64, 128] {
        assert!(width.check(w).unwrap_err().is_unsupported());
    }
    ComputeWaveRequirement::from_dxil(CONTROL)
        .unwrap()
        .check(16)
        .unwrap();
    // A cache hit must require the target width if either independent
    // source of evidence is missing, even for this otherwise unrestricted
    // shader. There is no need to decode bitcode to reconstruct admission.
    let c = dxbc::Container::parse(CONTROL).unwrap();
    for tag in [dxbc::FOURCC_PSV0, dxbc::FOURCC_SFI0] {
        let parts: Vec<_> = c
            .parts
            .iter()
            .filter(|p| p.fourcc != tag)
            .map(|p| (p.fourcc, p.data))
            .collect();
        let bytes = dxbc::build_container(&parts);
        let requirement = ComputeWaveRequirement::from_dxil(&bytes).unwrap();
        requirement.check(32).unwrap();
        assert!(requirement.check(16).unwrap_err().is_unsupported());
    }
}

#[test]
fn checked_wave_width_specializes_only_admitted_compute_queries() {
    assert!(!Passes::NONE.checked_wave_width);
    assert_eq!(
        Passes::default().checked_wave_width,
        cfg!(feature = "experimental-checked-wave-width")
    );
    let rs = wave_root();
    let opts = CompileOptions::default();
    let pixel = include_bytes!("../fixtures/pixel_waves.dxil");
    for bytes in [WAVES, WIDTH_SYNC, SINGLE_SYNC, pixel] {
        let req = CompileRequest::new(bytes, Some(&rs), &opts);
        let compile = |checked_wave_width| {
            translate_with_passes(
                &req,
                Passes {
                    checked_wave_width,
                    ..Passes::default()
                },
            )
            .unwrap()
        };
        let raw = compile(false);
        let opt = compile(true);
        assert_eq!(raw.reflection, opt.reflection);
        assert_eq!(raw.access, opt.access);
        let changed = bytes == WAVES || bytes == WIDTH_SYNC;
        assert_eq!(raw.msl != opt.msl, changed);
        assert!(!raw
            .optimizations
            .iter()
            .any(|c| c.pass == "checked_wave_width"));
        assert_eq!(
            opt.optimizations
                .iter()
                .filter(|c| c.pass == "checked_wave_width")
                .count(),
            usize::from(changed)
        );
        if changed {
            assert!(raw.msl.contains(" = pf_width;"));
            assert!(!opt.msl.contains(" = pf_width;"));
            let check = ComputeWaveRequirement::from_dxil(bytes).unwrap();
            check.check(32).unwrap();
            for width in [0, 16, 64, 128] {
                assert!(check.check(width).unwrap_err().is_unsupported());
            }
        }
        if bytes == WIDTH_SYNC {
            assert!(!opt.msl.contains("threads_per_simdgroup"));
            assert_eq!(opt.msl.matches("threadgroup_barrier(").count(), 1);
            assert!(opt
                .optimizations
                .iter()
                .any(|c| c.pass == "prune_control_flow"));
        }
        if bytes == WAVES {
            for op in ["simd_ballot(", "simd_broadcast_first(", " = pf_lane;"] {
                assert!(raw.msl.contains(op));
                assert_eq!(opt.msl.matches(op).count(), raw.msl.matches(op).count());
            }
        }
    }
}

#[test]
fn disabled_optimization_keeps_the_dynamic_width() {
    let rs = wave_root();
    let mut ir = imported(WIDTH_SYNC);
    ir.disable_optimizations = true;
    let mut plan = verify::check(&ir, Some(&rs)).unwrap();
    let changes = optimize::run(
        &mut ir,
        Some(&rs),
        &mut plan,
        Passes {
            checked_wave_width: true,
            ..Passes::default()
        },
    )
    .unwrap();
    assert!(changes.is_empty());
    let source = emit::source(&ir, &plan, "width").unwrap();
    assert!(source.contains(" = pf_width;"));
    assert_eq!(source.matches("threadgroup_barrier(").count(), 1);
}

#[test]
fn metadata_disagreement_is_invalid() {
    let opts = CompileOptions::default();
    let rs = wave_root();
    for (tag, offset, value, why) in [
        (dxbc::FOURCC_PSV0, 20, 16u32, "WaveSize disagree"),
        (dxbc::FOURCC_SFI0, 0, 0u32, "omits WaveOps"),
    ] {
        let mut bytes = WAVES.to_vec();
        let part = dxbc::Container::parse(&bytes).unwrap().part(tag).unwrap();
        let at = part.as_ptr() as usize - bytes.as_ptr() as usize + offset;
        bytes[at..at + 4].copy_from_slice(&value.to_le_bytes());
        let e = translate(&CompileRequest::new(&bytes, Some(&rs), &opts)).unwrap_err();
        assert!(!e.is_unsupported() && e.to_string().contains(why), "{e}");
    }
}

#[test]
fn verifier_checks_wave_signature_immediates_undef_and_mask_type() {
    let rs = wave_root();
    for change in 0..4 {
        let mut ir = imported(WAVES);
        let i = ir
            .blocks
            .iter_mut()
            .flat_map(|b| &mut b.code)
            .find(|i| matches!(i.op, Op::Dx { opcode: 119, .. }))
            .unwrap();
        let Op::Dx { callee, .. } = i.op else {
            unreachable!()
        };
        let why = match change {
            0 => {
                ir.values[callee].data = Data::Function("dx.op.waveActiveOp.f32".into());
                "expected dx.op.waveActiveOp"
            }
            1 => {
                // The original i8 is shared with a resource binding constant.
                i.args[2] = ir.values.len();
                ir.values.push(ir::Value {
                    ty: ir::BYTE,
                    data: Data::Bits(2),
                });
                "wave signedness"
            }
            2 => {
                i.args[0] = ir
                    .values
                    .iter()
                    .position(|v| v.ty == ir::UINT && matches!(v.data, Data::Undef))
                    .unwrap();
                "live undef"
            }
            _ => {
                let ballot = ir
                    .blocks
                    .iter()
                    .flat_map(|b| &b.code)
                    .find(|i| matches!(i.op, Op::Dx { opcode: 116, .. }))
                    .unwrap();
                ir.values[ballot.result.unwrap()].ty = ir::Ty::Dimensions;
                "expected dx.op.waveActiveBallot"
            }
        };
        let e = verify::check(&ir, Some(&rs))
            .err()
            .expect("bad wave accepted")
            .to_string();
        assert!(
            e.contains(why) && e.contains("block ") && e.contains("opcode "),
            "{e}"
        );
    }
}

fn split_final_ballot(ir: &mut ir::Shader) -> (ir::Id, Vec<ir::Inst>) {
    let cond = ir
        .values
        .iter()
        .position(|v| v.ty == ir::BOOL && matches!(v.data, Data::Bits(_) | Data::Zero))
        .unwrap();
    let tail = ir.blocks.last_mut().unwrap();
    let ballot = tail
        .code
        .iter()
        .rposition(|i| matches!(i.op, Op::Dx { opcode: 116, .. }))
        .unwrap();
    (cond, tail.code.split_off(ballot))
}

#[test]
fn selector_waits_for_a_common_loop_exit_before_a_wave() {
    // Shape only. A wave on the side exit can observe the iteration it
    // left on. The selector emits that guard only once, after all visits.
    for two_entries in [false, true] {
        let rs = wave_root();
        let mut ir = imported(WAVES);
        let (cond, code) = split_final_ballot(&mut ir);
        let a = ir.blocks.len();
        let (b, side, join) = (a + 1, a + 2, a + 3);
        ir.blocks[a - 1].exit = if two_entries {
            ir::Exit::Branch {
                cond,
                yes: a,
                no: b,
            }
        } else {
            ir::Exit::Jump(a)
        };
        ir.blocks.extend([
            ir::Block {
                code: vec![],
                exit: ir::Exit::Branch {
                    cond,
                    yes: b,
                    no: join,
                },
            },
            ir::Block {
                code: vec![],
                exit: ir::Exit::Branch {
                    cond,
                    yes: a,
                    no: side,
                },
            },
            ir::Block {
                code,
                exit: ir::Exit::Jump(join),
            },
            ir::Block::default(),
        ]);
        let plan = verify::check(&ir, Some(&rs)).unwrap();
        let e = emit::source(&ir, &plan, "side").expect_err("deferred partial wave exit");
        assert!(
            e.is_unsupported() && e.to_string().contains("structured control flow"),
            "{e}"
        );

        ir.blocks[join].code = std::mem::take(&mut ir.blocks[side].code);
        let plan = verify::check(&ir, Some(&rs)).unwrap();
        let text = emit::source(&ir, &plan, "joined").unwrap();
        assert!(text.rfind("while (block_id").unwrap() < text.rfind("simd_ballot(").unwrap());
    }
}

#[test]
fn selector_cannot_split_or_rejoin_a_wave() {
    let rs = wave_root();
    let mut ir = imported(WAVES);
    // Put the final ballot inside a cycle with two entry edges. A plain
    // switch can be structured and is not evidence of lost convergence.
    let a = ir.blocks.len();
    let b = a + 1;
    let (cond, code) = split_final_ballot(&mut ir);
    ir.blocks[a - 1].exit = ir::Exit::Branch {
        cond,
        yes: a,
        no: b,
    };
    ir.blocks.push(ir::Block {
        code: vec![],
        exit: ir::Exit::Jump(b),
    });
    ir.blocks.push(ir::Block {
        code,
        exit: ir::Exit::Branch {
            cond,
            yes: a,
            no: b + 1,
        },
    });
    ir.blocks.push(ir::Block::default());
    let plan = verify::check(&ir, Some(&rs)).unwrap();
    let e = emit::source(&ir, &plan, "selector").unwrap_err();
    assert!(
        e.is_unsupported() && e.to_string().contains("structured control flow"),
        "{e}"
    );

    // Move the same calls back before that interval. Their guards now run
    // once, even though the later loop still needs a selector.
    let code = std::mem::take(&mut ir.blocks[b].code);
    ir.blocks[a - 1].code.extend(code);
    let plan = verify::check(&ir, Some(&rs)).unwrap();
    let text = emit::source(&ir, &plan, "selector").unwrap();
    assert!(text.contains("while (block_id"));

    // Enough additional intervals force the whole-function sweep. Now
    // even those earlier calls would be emitted inside a repeated guard.
    for _ in 0..64 {
        let last = ir.blocks.len() - 1;
        ir.blocks[last].exit = ir::Exit::Branch {
            cond,
            yes: last,
            no: last + 1,
        };
        ir.blocks.push(ir::Block::default());
    }
    let plan = verify::check(&ir, Some(&rs)).unwrap();
    let e = emit::source(&ir, &plan, "selector").unwrap_err();
    assert!(
        e.is_unsupported() && e.to_string().contains("structured control flow"),
        "{e}"
    );
}

pub(super) const SPATIAL: &[u8] = include_bytes!("../fixtures/spatial.dxil");
pub(super) const LINEAR: &[u8] = include_bytes!("../fixtures/linear.dxil");
pub(super) const PARTIAL: &[u8] = include_bytes!("../fixtures/partial.dxil");
pub(super) const PARTITIONS: &[u8] = include_bytes!("../fixtures/partitions.dxil");

#[test]
fn original_quads_partitions_and_width_without_calls() {
    let rs = wave_root();
    let opts = CompileOptions::default();
    for (bytes, marker) in [
        (SPATIAL, "pf_simd"),
        (LINEAR, "pf_simd"),
        (PARTIAL, "quad_shuffle"),
        (PARTITIONS, "simd_broadcast("),
    ] {
        let t = translate(&CompileRequest::new(bytes, Some(&rs), &opts)).unwrap();
        assert!(t.msl.contains(marker));
        let req = ComputeWaveRequirement::from_dxil(bytes).unwrap();
        req.check(32).unwrap();
        assert!(req.check(64).is_err());
    }
    let wide = include_bytes!("../fixtures/wide.dxil");
    let e = translate(&CompileRequest::new(wide, Some(&rs), &opts)).unwrap_err();
    assert!(
        e.is_unsupported() && e.to_string().contains("64..=64 excludes"),
        "{e}"
    );
}

#[test]
fn decline_unproven_quad_layouts() {
    let rs = wave_root();
    for (shape, why) in [
        ([3, 8, 1], "quad layout"),
        ([4, 2, 1], "complete SIMD groups"),
    ] {
        let mut ir = imported(SPATIAL);
        ir.threads = shape;
        let e = verify::check(&ir, Some(&rs))
            .err()
            .expect("bad layout accepted");
        assert!(e.is_unsupported() && e.to_string().contains(why), "{e}");
    }
}

#[test]
fn check_quad_and_partition_immediates() {
    let rs = wave_root();
    for (bytes, op, arg, why) in [
        (SPATIAL, 122, 1, "quad lane"),
        (SPATIAL, 123, 1, "quad direction"),
        (SPATIAL, 222, 1, "quad vote kind"),
        (PARTITIONS, 166, 5, "multi-prefix kind"),
        (PARTITIONS, 166, 6, "multi-prefix signedness"),
    ] {
        let mut ir = imported(bytes);
        let i = ir
            .blocks
            .iter_mut()
            .flat_map(|b| &mut b.code)
            .find(|i| matches!(i.op, Op::Dx { opcode, .. } if opcode == op))
            .unwrap();
        let ty = ir.values[i.args[arg]].ty;
        i.args[arg] = ir.values.len();
        ir.values.push(ir::Value {
            ty,
            data: Data::Bits(9),
        });
        let e = verify::check(&ir, Some(&rs))
            .err()
            .expect("bad operand accepted");
        assert!(!e.is_unsupported() && e.to_string().contains(why), "{e}");
    }
}

#[test]
fn pixel_waves_and_helper_contracts() {
    let opts = CompileOptions::default();
    let pixel = include_bytes!("../fixtures/pixel_waves.dxil");
    let t = translate(&CompileRequest::new(pixel, None, &opts)).unwrap();
    assert!(t.msl.contains("if (!simd_is_helper_thread())"));
    assert!(t.msl.contains("quad_shuffle"));
    let helper = include_bytes!("../fixtures/helper.dxil");
    let t = translate(&CompileRequest::new(helper, None, &opts)).unwrap();
    assert!(t.msl.contains("simd_is_helper_thread()"));
    let include = include_bytes!("../fixtures/include_helpers.dxil");
    let e = translate(&CompileRequest::new(include, None, &opts)).unwrap_err();
    assert!(
        e.is_unsupported() && e.to_string().contains("WaveOpsIncludeHelperLanes"),
        "{e}"
    );
}

#[test]
fn decline_unproven_float_equality_and_vertex_waves() {
    let rs = wave_root();
    let opts = CompileOptions::default();
    for (bytes, why) in [
        (
            &include_bytes!("../fixtures/equal.dxil")[..],
            "floating wave equality",
        ),
        (
            include_bytes!("../fixtures/match.dxil"),
            "floating WaveMatch",
        ),
        (
            include_bytes!("../fixtures/vertex_wave.dxil"),
            "wave semantics for Vertex",
        ),
    ] {
        let e = translate(&CompileRequest::new(bytes, Some(&rs), &opts)).unwrap_err();
        assert!(e.is_unsupported() && e.to_string().contains(why), "{e}");
    }
}

#[cfg(target_os = "macos")]
#[test]
#[ignore = "requires the macOS, iOS and iOS Simulator Metal toolchains"]
fn compile_waves_for_apple_targets() {
    use crate::spirv_metal::{MetalTarget, MetalToolchain};
    let rs = wave_root();
    let opts = CompileOptions::default();
    for target in [
        MetalTarget::macos(26, 0),
        MetalTarget::ios(26, 0),
        MetalTarget::ios_simulator(26, 0),
    ] {
        let tools = MetalToolchain::discover(target).unwrap();
        let rs_cb = two_buffers(RootDescriptorKind::Cbv);
        let t = translate(&CompileRequest::new(COUNTED_EXIT, Some(&rs_cb), &opts)).unwrap();
        assert!(tools.compile(&t.msl).unwrap().starts_with(b"MTLB"));
        for dxil in [
            WAVES,
            SPATIAL,
            LINEAR,
            PARTIAL,
            PARTITIONS,
            LEADER,
            CONDITIONAL,
            FALLTHROUGH,
            AFTER_LOOP,
            PREFIX_LOOP,
            SINGLE_SYNC,
            WIDTH_SYNC,
            include_bytes!("../fixtures/pixel_waves.dxil"),
            include_bytes!("../fixtures/helper.dxil"),
        ] {
            let t = translate(&CompileRequest::new(dxil, Some(&rs), &opts)).unwrap();
            let lib = tools
                .compile(&t.msl)
                .unwrap_or_else(|e| panic!("{target:?} {}: {e}", t.source_entry));
            assert!(lib.starts_with(b"MTLB"));
        }
    }
}

pub(super) const LEADER: &[u8] = include_bytes!("../fixtures/leader.dxil");
pub(super) const CONDITIONAL: &[u8] = include_bytes!("../fixtures/conditional.dxil");
pub(super) const FALLTHROUGH: &[u8] = include_bytes!("../fixtures/fallthrough.dxil");
pub(super) const AFTER_LOOP: &[u8] = include_bytes!("../fixtures/after_loop.dxil");
pub(super) const PREFIX_LOOP: &[u8] = include_bytes!("../fixtures/prefix_loop.dxil");

#[test]
fn an_empty_election_requires_guarded_uses() {
    let rs = wave_root();
    let opts = CompileOptions::default();
    let req = CompileRequest::new(CONDITIONAL, Some(&rs), &opts);
    for t in [
        translate(&req).unwrap(),
        translate_unoptimized(&req).unwrap(),
    ] {
        assert_eq!(t.msl.matches("leader-only phi").count(), 1);
    }
    for change in 0..3 {
        let mut ir = imported(CONDITIONAL);
        let join = ir
            .blocks
            .iter()
            .position(|b| {
                b.code
                    .iter()
                    .any(|i| matches!(i.op, Op::Dx { opcode: 118, .. }))
            })
            .unwrap();
        let ir::Exit::Branch { yes, .. } = ir.blocks[join].exit else {
            unreachable!()
        };
        // Some compilers put the wrapping index addition before the keep
        // branch. Its result must obey the same restriction as the broadcast.
        let add = ir.blocks[yes].code.remove(0);
        assert!(matches!(add.op, Op::Binary { code: 0, .. }));
        ir.blocks[join].code.push(add);
        verify::check(&ir, Some(&rs)).unwrap();

        match change {
            0 => {
                // The store would execute when no reservation was made.
                let ir::Exit::Branch { yes, no, .. } = &mut ir.blocks[join].exit else {
                    unreachable!()
                };
                std::mem::swap(yes, no);
            }
            1 => {
                // A count of a different predicate cannot protect this use.
                let ir::Exit::Branch { cond, .. } = ir.blocks[0].exit else {
                    unreachable!()
                };
                let count = ir
                    .blocks
                    .iter_mut()
                    .flat_map(|b| &mut b.code)
                    .find(|i| matches!(i.op, Op::Dx { opcode: 135, .. }))
                    .unwrap();
                count.args[0] = cond;
            }
            _ => {
                // The derived index now escapes to another operation in
                // the unguarded join. Only wrapping addition is proven.
                let shift = ir.blocks[yes].code.remove(0);
                assert!(matches!(shift.op, Op::Binary { code: 7, .. }));
                ir.blocks[join].code.push(shift);
            }
        }
        let e = verify::check(&ir, Some(&rs))
            .err()
            .expect("unguarded broadcast");
        assert!(
            e.is_unsupported() && e.to_string().contains("possibly live undef"),
            "{change}: {e}"
        );
    }
}

#[test]
fn prove_only_immediate_first_lane_broadcasts() {
    let rs = wave_root();
    let opts = CompileOptions::default();
    let req = CompileRequest::new(LEADER, Some(&rs), &opts);
    for t in [
        translate(&req).unwrap(),
        translate_unoptimized(&req).unwrap(),
    ] {
        assert_eq!(t.msl.matches("leader-only phi").count(), 2);
    }
    for change in 0..4 {
        let mut ir = imported(LEADER);
        let ids: Vec<_> = ir
            .blocks
            .iter()
            .enumerate()
            .filter_map(|(b, block)| {
                let phi = block.code.first()?;
                matches!(phi.op, Op::Phi(_)).then_some((b, phi.result.unwrap()))
            })
            .collect();
        assert_eq!(ids.len(), 2);
        let (join, id) = ids[0];
        let from = ir
            .blocks
            .iter()
            .position(|b| {
                b.code
                    .iter()
                    .any(|i| matches!(i.op, Op::Dx { opcode: 110, .. }))
            })
            .unwrap();
        match change {
            0 => {
                // Only the other lanes execute the atomic.
                let ir::Exit::Branch { yes, no, .. } = &mut ir.blocks[from].exit else {
                    unreachable!()
                };
                std::mem::swap(yes, no);
            }
            1 => {
                // A later broadcast can have a different first active lane.
                let later = ir.blocks[ids[1].0]
                    .code
                    .iter_mut()
                    .find(|i| matches!(i.op, Op::Dx { opcode: 118, .. }))
                    .unwrap();
                later.args[0] = id;
            }
            2 => {
                // An ordinary same-lane use also makes the undef observable.
                let broadcast = ir.blocks[join]
                    .code
                    .iter()
                    .find(|i| matches!(i.op, Op::Dx { opcode: 118, .. }))
                    .unwrap()
                    .result
                    .unwrap();
                let arg = ir
                    .blocks
                    .iter_mut()
                    .flat_map(|b| &mut b.code)
                    .flat_map(|i| &mut i.args)
                    .find(|v| **v == broadcast)
                    .unwrap();
                *arg = id;
            }
            _ => {
                // A nonzero prefix excludes the first active lane.
                let b = ir
                    .blocks
                    .iter_mut()
                    .find(|b| matches!(b.exit,ir::Exit::Branch{no,..} if no==ids[1].0))
                    .unwrap();
                let ir::Exit::Branch { yes, no, .. } = &mut b.exit else {
                    unreachable!()
                };
                std::mem::swap(yes, no);
            }
        }
        let e = verify::check(&ir, Some(&rs))
            .err()
            .expect("unproven leader accepted");
        assert!(
            e.is_unsupported() && e.to_string().contains("possibly live undef"),
            "{change}: {e}"
        );
    }
}

#[test]
fn crossing_forward_edges_have_no_selector_iterations() {
    let rs = wave_root();
    let opts = CompileOptions::default();
    let req = CompileRequest::new(FALLTHROUGH, Some(&rs), &opts);
    for t in [
        translate(&req).unwrap(),
        translate_unoptimized(&req).unwrap(),
    ] {
        assert!(t.msl.contains("block_id"));
        assert!(!t.msl.contains("while (block_id"));
    }
}

pub(super) const COUNTED_EXIT: &[u8] = include_bytes!("../fixtures/counted_exit.dxil");

#[test]
fn counted_exit_requires_a_uniform_latch() {
    let rs = two_buffers(RootDescriptorKind::Cbv);
    let opts = CompileOptions::default();
    let req = CompileRequest::new(COUNTED_EXIT, Some(&rs), &opts);
    for t in [
        translate(&req).unwrap(),
        translate_unoptimized(&req).unwrap(),
    ] {
        assert!(t.msl.find("simd_ballot(").unwrap() > t.msl.rfind("while (block_id").unwrap());
    }

    // The same graph would merge different iterations if the latch compared
    // the counter with a lane-dependent limit instead of the shared CBV word.
    let mut ir = imported(COUNTED_EXIT);
    let lane = ir
        .blocks
        .iter()
        .flat_map(|b| &b.code)
        .find(|i| matches!(i.op, Op::Dx { opcode: 111, .. }))
        .unwrap()
        .result
        .unwrap();
    let reject = |ir: &ir::Shader| {
        let plan = verify::check(ir, Some(&rs)).unwrap();
        let e = emit::source(ir, &plan, "varying").expect_err("different exit iterations");
        assert!(
            e.is_unsupported() && e.to_string().contains("structured control flow"),
            "{e}"
        );
    };
    let cmp = ir
        .blocks
        .iter_mut()
        .flat_map(|b| &mut b.code)
        .find(|i| matches!(i.op, Op::Compare { predicate: 36, .. }))
        .unwrap();
    cmp.args[1] = lane;
    reject(&ir);

    // A shared limit is also insufficient when lanes start at different steps.
    let mut ir = imported(COUNTED_EXIT);
    let start = ir
        .blocks
        .iter_mut()
        .flat_map(|b| &mut b.code)
        .filter(|i| matches!(i.op, Op::Phi(_)))
        .flat_map(|i| &mut i.args)
        .find(|id| matches!(ir.values[**id].data, Data::Zero | Data::Bits(0)))
        .unwrap();
    *start = lane;
    reject(&ir);
}

#[test]
fn only_an_independent_suffix_can_leave_the_wave_selector() {
    let rs = wave_root();
    let opts = CompileOptions::default();
    let compile = |dxil, branch_regions| {
        translate_with_passes(
            &CompileRequest::new(dxil, Some(&rs), &opts),
            Passes {
                branch_regions,
                ..Passes::NONE
            },
        )
        .unwrap()
    };
    let before = compile(PREFIX_LOOP, false);
    let after = compile(PREFIX_LOOP, true);
    let vote = "simd_prefix_exclusive_sum(";
    let (prefix, _) = before.msl.split_once(vote).unwrap();
    assert_eq!(prefix.matches("simd_ballot(").count(), 2);
    assert!(after.msl.starts_with(prefix));
    assert_eq!(after.msl.matches(vote).count(), 1);
    assert_eq!(after.msl.matches("simd_ballot(").count(), 2);
    assert_eq!(after.msl.matches("while (block_id").count(), 1);
    assert!(after.msl.matches("if (block_id").count() < before.msl.matches("if (block_id").count());
    assert_eq!(after.access, before.access);
    assert_eq!(after.reflection, before.reflection);
    assert_eq!(after.uav_ordering, before.uav_ordering);
    assert_eq!(after.phi_refinements, before.phi_refinements);
    // An additional vote after the loop must retain the old schedule.
    assert_eq!(compile(AFTER_LOOP, false), compile(AFTER_LOOP, true));
}

#[test]
fn waves_can_surround_a_repeated_selector() {
    let rs = wave_root();
    let opts = CompileOptions::default();
    let req = CompileRequest::new(AFTER_LOOP, Some(&rs), &opts);
    for t in [
        translate(&req).unwrap(),
        translate_unoptimized(&req).unwrap(),
    ] {
        let first = t.msl.find("simd_ballot(").unwrap();
        let start = t.msl.find("do {").unwrap();
        let end = t.msl.rfind("while (block_id").unwrap();
        let last = t.msl.rfind("simd_ballot(").unwrap();
        assert!(first < start && start < end && end < last);
    }
}

pub(super) const SINGLE_SYNC: &[u8] = include_bytes!("../fixtures/single_sync.dxil");
pub(super) const WIDTH_SYNC: &[u8] = include_bytes!("../fixtures/width_sync.dxil");

#[test]
fn group_convergence_needs_the_right_width_and_active_set() {
    let rs = wave_root();
    let opts = CompileOptions::default();
    for bytes in [SINGLE_SYNC, WIDTH_SYNC] {
        let req = CompileRequest::new(bytes, Some(&rs), &opts);
        let raw = translate_unoptimized(&req).unwrap();
        assert!(raw.msl.contains("threadgroup_barrier("));
        assert!(raw.msl.contains("threads_per_simdgroup"));
        let t = translate(&req).unwrap();
        assert!(t.msl.contains("threadgroup_barrier("));
        assert_eq!(
            t.msl.contains("threads_per_simdgroup"),
            bytes != WIDTH_SYNC || !Passes::default().checked_wave_width
        );
        assert!(ComputeWaveRequirement::from_dxil(bytes)
            .unwrap()
            .check(16)
            .is_err());
    }
    let decline = |ir: &ir::Shader| {
        let e = verify::check(ir, Some(&rs))
            .err()
            .expect("unproved group synchronization accepted");
        assert!(
            e.is_unsupported() && e.to_string().contains("nonuniform"),
            "{e}"
        );
    };
    let mut two = imported(SINGLE_SYNC);
    two.threads = [8, 8, 1];
    decline(&two);
    decline(&imported(include_bytes!("../fixtures/split_sync.dxil")));

    // A lane query has the same DXIL result and argument types as a width
    // query, but it can split even a single group.
    let mut lane = imported(WIDTH_SYNC);
    lane.threads = [32, 1, 1];
    let i = lane
        .blocks
        .iter_mut()
        .flat_map(|b| &mut b.code)
        .find(|i| matches!(i.op, Op::Dx { opcode: 112, .. }))
        .unwrap();
    let Op::Dx { opcode, callee } = &mut i.op else {
        unreachable!()
    };
    *opcode = 111;
    lane.values[*callee].data = Data::Function("dx.op.waveGetLaneIndex".into());
    decline(&lane);
}
