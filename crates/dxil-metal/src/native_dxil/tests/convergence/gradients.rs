use super::*;

pub(in super::super) const VS: &[u8] = include_bytes!("../../fixtures/masked_vs.dxil");
pub(in super::super) const MASKED: &[u8] = include_bytes!("../../fixtures/masked_ps.dxil");
pub(in super::super) const COMPUTED: &[u8] = include_bytes!("../../fixtures/computed_ps.dxil");
pub(in super::super) const HEAP: &[u8] = include_bytes!("../../fixtures/heap_gradients_ps.dxil");
pub(in super::super) const LOOPS: &[u8] = include_bytes!("../../fixtures/quad_loops.dxil");

pub(in super::super) fn bindings() -> std::sync::Arc<RootSignature> {
    let rs = root(vec![
        Param::Constants {
            shader_register: 0,
            register_space: 0,
            num_32bit_values: 4,
        },
        Param::DescriptorTable(vec![range(Class::Srv, 3, 2, 1), range(Class::Uav, 0, 1, 3)]),
        Param::DescriptorTable(vec![range(Class::Sampler, 1, 2, 1)]),
    ]);
    let mut desc = rs.desc().clone();
    desc.flags |= crate::root_signature::flags::SAMPLER_HEAP_DIRECTLY_INDEXED;
    RootSignature::new_deferred(desc)
}

#[test]
fn only_the_gradient_loop_needs_parked_neighbors() {
    let rs = bindings();
    let opts = CompileOptions::default();
    let req = CompileRequest::new(LOOPS, Some(&rs), &opts);
    let raw = translate_unoptimized(&req).unwrap();
    let opt = translate(&req).unwrap();
    check_sites(&req, &raw, &opt);
    assert_eq!(raw.access, opt.access);
    assert_eq!(raw.reflection, opt.reflection);
    for t in [&raw, &opt] {
        assert_eq!(t.fragment_gradients.len(), 2);
        assert!(t
            .fragment_gradients
            .iter()
            .all(|s| s.masked && !s.temporary));
        assert_eq!(t.msl.matches("while (quad_any(block_id == ").count(), 1);
        assert_eq!(t.msl.matches("while (true) {").count(), 2);
        assert_eq!(t.msl.matches("return pf_out;").count(), 1);
    }
}

#[test]
fn masked_sites_keep_effects_and_report_only_partial_temporary_gradients() {
    let rs = bindings();
    let opts = CompileOptions::default();
    for dxil in [VS, MASKED, COMPUTED, HEAP] {
        let req = CompileRequest::new(dxil, Some(&rs), &opts);
        let raw = translate_unoptimized(&req).unwrap();
        let opt = translate(&req).unwrap();
        assert_eq!(raw.reflection, opt.reflection);
        assert_eq!(raw.access, opt.access);
        assert_eq!(raw.fragment_gradients, opt.fragment_gradients);
        let dispatch = crate::native::translate_for_dispatch(&req).unwrap();
        assert_eq!(dispatch.fragment_gradients, opt.fragment_gradients);
        check_sites(&req, &raw, &opt);
        for t in [&raw, &opt] {
            let s = &t.msl;
            let sites = &t.fragment_gradients;
            assert_eq!(sites.len(), s.matches("// PF_QUAD_GRADIENT").count());
            assert!(sites.iter().all(|site| !site.unmarked_index));
            if dxil == VS {
                assert!(sites.is_empty());
                continue;
            }
            if dxil == HEAP {
                assert_eq!(
                    sites.iter().map(|site| site.opcode).collect::<Vec<_>>(),
                    [60, 64]
                );
                assert!(sites
                    .iter()
                    .all(|site| site.indexed && !site.masked && !site.temporary));
                assert!(!s.contains("pf_live"));
                assert!(s.contains(".sample_compare("));
                continue;
            }
            assert!(sites
                .iter()
                .all(|site| site.masked && site.temporary == (dxil == COMPUTED)));
            assert_eq!(s.matches("PF_QUAD_GRADIENT masked=1").count(), 4);
            assert_eq!(s.matches("discard_fragment(").count(), 1);
            assert_eq!(s.matches("return pf_out;").count(), 1);
            if dxil == MASKED {
                assert_eq!(s.matches("temporary=1").count(), 0);
                assert_eq!(s.matches("indexed=1").count(), 2);
                assert_eq!(s.matches("quad_broadcast(key").count(), 4);
                assert!(s.contains("while (quad_any(block_id == "));
                assert!(s.contains("int2(1, -1)"));
                // Each lookup retains its hardware path and one explicit
                // fetch lambda for the checked native sampler layout.
                assert_eq!(s.matches(".sample(").count(), 4);
                assert_eq!(s.matches("auto pf_fetch =").count(), 2);
                assert_eq!(s.matches("is_null_texture(").count(), 2);
                assert_eq!(t.access.iter().filter(|a| a.nonuniform).count(), 2);
                assert!(t.access.iter().any(|a| a.atomic && a.write));
            } else {
                assert_eq!(s.matches("temporary=1").count(), 4);
                assert!(!s.contains("indexed=1"));
                assert!(s.contains("quad_broadcast_first(dfdx("));
                assert!(s.contains("quad_broadcast(pf_live ?"));
            }
        }
    }
}

/// DXC normally hoists both interpolant reads and unifies the returns.
/// Exercise the equivalent checked graph with two actual returns and
/// both loads first evaluated inside the loop. Bypassing lanes have the
/// raster values but never initialize those SSA slots.
pub(in super::super) fn late_inputs(passes: Passes) -> Translation {
    let rs = bindings();
    let opts = CompileOptions::default();
    let req = CompileRequest::new(MASKED, Some(&rs), &opts);
    let mut ir = imported(MASKED);
    let early = ir
        .blocks
        .iter()
        .position(|b| {
            b.code
                .iter()
                .any(|i| matches!(i.op, Op::Dx { opcode: 5, .. }))
        })
        .unwrap();
    let Exit::Jump(end) = ir.blocks[early].exit else {
        unreachable!()
    };
    assert!(ir.blocks[end].code.is_empty() && matches!(ir.blocks[end].exit, Exit::Return));
    ir.blocks[early].exit = Exit::Return;
    let entry = std::mem::take(&mut ir.blocks[0].code);
    let (loads, rest): (Vec<_>, Vec<_>) = entry
        .into_iter()
        .partition(|i| matches!(i.op, Op::Dx { opcode: 4, .. }) && ir.uint(i.args[0]) == Ok(1));
    assert_eq!(loads.len(), 2);
    ir.blocks[0].code = rest;
    let (code, n) = ir
        .blocks
        .iter_mut()
        .find_map(|b| {
            let n = b
                .code
                .iter()
                .position(|i| matches!(i.op, Op::Dx { opcode: 61, .. }))?;
            Some((&mut b.code, n))
        })
        .unwrap();
    code.splice(n..n, loads);
    let (mut plan, changes) = lower(&mut ir, &req, passes, None).unwrap();
    packed_filter::derive(&ir, &mut plan);
    let mut t = translate_with_passes(&req, passes).unwrap();
    assert_eq!(t.access, plan.access);
    (t.msl, t.fragment_gradients) =
        emit::source_with_gradients(&ir, &plan, &t.reflection.function_name, false).unwrap();
    t.optimizations = changes;
    t
}

#[test]
fn a_branch_local_load_reads_the_pixel_input_on_returned_neighbors() {
    for passes in [Passes::NONE, Passes::default()] {
        let t = late_inputs(passes);
        assert_eq!(t.msl.matches("block_id = ~0u;").count(), 2);
        assert_eq!(t.msl.matches("return pf_out;").count(), 1);
        assert_eq!(t.fragment_gradients.len(), 4);
        assert!(t
            .fragment_gradients
            .iter()
            .all(|s| s.masked && !s.temporary));
        // The two samples each use both interpolants. The two explicit
        // derivatives use one each. Only the loop bias needs a donor.
        assert_eq!(t.msl.matches(" : pf_in.").count(), 6);
    }
}

#[test]
fn a_widened_sample_needs_sampler_limits_for_an_instruction_clamp() {
    let rs = bindings();
    for (dxil, op) in [(MASKED, 60), (MASKED, 61), (HEAP, 60)] {
        let mut ir = imported(dxil);
        let sample = ir
            .blocks
            .iter_mut()
            .flat_map(|b| &mut b.code)
            .find(|i| matches!(i.op, Op::Dx { opcode, .. } if opcode == op))
            .unwrap();
        *sample.args.last_mut().unwrap() = sample.args[2];
        let plan = verify::check(&ir, Some(&rs)).unwrap();
        let source = emit::source(&ir, &plan, "clamped").unwrap();
        assert!(plan
            .access
            .iter()
            .any(|r| r.instruction_clamp == Some(true)));
        assert!(source.contains("pf_empty") && source.contains("pf_filter_lod("));
    }
}

#[test]
fn a_mask_does_not_authorize_an_undefined_source_or_multiple_entry_loop() {
    let rs = bindings();
    let mut ir = imported(MASKED);
    let sample = ir
        .blocks
        .iter_mut()
        .flat_map(|b| &mut b.code)
        .find(|i| matches!(i.op, Op::Dx { opcode: 60, .. }))
        .unwrap();
    sample.args[2] = sample.args[4];
    rejected(&ir, &rs, "live undef");

    let mut ir = imported(HEAP);
    let compare = ir
        .blocks
        .iter_mut()
        .flat_map(|b| &mut b.code)
        .find(|i| matches!(i.op, Op::Dx { opcode: 64, .. }))
        .unwrap();
    compare.args[10] = compare.args[9];
    rejected(&ir, &rs, "SampleCmp with per-sample LOD clamp");

    let mut ir = imported(COMPUTED);
    let Exit::Branch { cond, yes, no } = ir.blocks[0].exit else {
        unreachable!()
    };
    assert!(matches!(ir.blocks[yes].exit, Exit::Jump(b) if b == no));
    // Enter at either yes or no. Loop back from no through yes, without
    // changing the reachability or dominance of the gradient operands.
    let tail = ir.blocks.len();
    let mut rest = std::mem::take(&mut ir.blocks[no]);
    for b in &mut ir.blocks {
        for i in &mut b.code {
            if let Op::Phi(pred) = &mut i.op {
                for p in pred.iter_mut().filter(|p| **p == no) {
                    *p = tail;
                }
            }
        }
    }
    ir.blocks[no].exit = Exit::Branch {
        cond,
        yes,
        no: tail,
    };
    for i in &mut rest.code {
        i.loc.block = tail;
    }
    ir.blocks.push(rest);
    let plan = verify::check(&ir, Some(&rs)).unwrap();
    let e = emit::source(&ir, &plan, "cycle").unwrap_err();
    assert!(
        e.is_unsupported() && e.to_string().contains("reducible"),
        "{e}"
    );
}

#[cfg(target_os = "macos")]
#[test]
#[ignore = "requires the Xcode macOS and iPhoneOS Metal toolchains"]
fn offline_fragment_targets() {
    use crate::spirv_metal::{MetalTarget, MetalToolchain};
    let rs = bindings();
    let heap = super::super::selections::direct_root();
    let opts = CompileOptions::default();
    for target in [MetalTarget::macos(26, 0), MetalTarget::ios(26, 0)] {
        let tools = MetalToolchain::discover(target).unwrap();
        for (dxil, root) in [
            (VS, &rs),
            (MASKED, &rs),
            (COMPUTED, &rs),
            (HEAP, &rs),
            (LOOPS, &rs),
            (
                include_bytes!("../../fixtures/implicit66.dxil").as_slice(),
                &heap,
            ),
        ] {
            let req = CompileRequest::new(dxil, Some(root), &opts);
            for passes in [Passes::NONE, Passes::default()] {
                let t = translate_with_passes(&req, passes).unwrap();
                let bytes = tools
                    .compile(&t.msl)
                    .unwrap_or_else(|e| panic!("{target:?} {}: {e}", t.source_entry));
                assert!(bytes.starts_with(b"MTLB"));
            }
        }
    }
}
