use super::*;

#[test]
fn narrow_only_ordinary_compute_srv_fields() {
    assert!(!Passes::NONE.structured_words);
    assert_eq!(
        Passes::default().structured_words,
        cfg!(feature = "experimental-structured-words")
    );
    let unbounded = root(vec![
        Param::Descriptor(
            RootDescriptorKind::Srv,
            RootDescriptor {
                shader_register: 0,
                register_space: 0,
                flags: 0,
            },
        ),
        Param::DescriptorTable(vec![range(Class::Uav, 0, 1, 0)]),
    ]);
    let opts = CompileOptions::default();
    for (shader, rs, sites, lanes) in [
        (GUARD, guard_root(), 2, 2),
        (CONTROL, control_root(), 1, 2),
        (GUARD, unbounded, 0, 0),
        (NUMERIC, numeric_root(false), 0, 0),
    ] {
        let req = CompileRequest::new(shader, Some(&rs), &opts);
        for base in [Passes::NONE, Passes::default()] {
            let compile = |structured_words| {
                translate_with_passes(
                    &req,
                    Passes {
                        structured_words,
                        record_limits: false,
                        ..base
                    },
                )
                .unwrap()
            };
            let old = compile(false);
            let new = compile(true);
            assert_eq!(old.reflection, new.reflection);
            assert_eq!(old.access, new.access);
            assert_eq!(old.group_refinements, new.group_refinements);
            assert_eq!(old.msl.matches("uint pf_base = min(").count(), 0);
            assert_eq!(new.msl.matches("uint pf_base = min(").count(), sites);
            assert_eq!(
                new.optimizations
                    .iter()
                    .filter(|o| o.pass == "structured_words")
                    .count(),
                sites
            );
            assert_eq!(new.msl.matches(" < (uint(size) >> 2)").count(), lanes);
            assert_eq!(
                old.msl.matches("pf_load(p,").count(),
                new.msl.matches("pf_load(p,").count() + lanes
            );
            assert_eq!(
                old.msl.matches("pf_store(p,").count(),
                new.msl.matches("pf_store(p,").count()
            );
            if sites == 0 {
                assert_eq!(old, new);
            }
        }
    }
}

#[test]
fn reject_unproven_fields_and_aliases() {
    let rs = guard_root();
    let mut ir = imported(GUARD);
    let mut plan = verify::check(&ir, Some(&rs)).unwrap();
    let count = |ir: &ir::Shader, plan: &bindings::Plan| {
        let mut changes = Vec::new();
        let sites = emit::StructuredWords::derive(ir, plan, &mut changes);
        assert_eq!(sites.len(), changes.len());
        sites.len()
    };
    assert_eq!(count(&ir, &plan), 2);
    ir.disable_optimizations = true;
    assert_eq!(count(&ir, &plan), 0);
    ir.disable_optimizations = false;
    let srv = plan
        .access
        .iter()
        .position(|r| r.class == Class::Srv)
        .unwrap();
    let uav = plan
        .access
        .iter()
        .position(|r| r.class == Class::Uav)
        .unwrap();
    let original = plan.access[srv].clone();
    for change in [
        |r: &mut bindings::ResourceAccess| r.index_value = Some(0),
        |r: &mut bindings::ResourceAccess| r.count = None,
        |r: &mut bindings::ResourceAccess| r.globally_coherent = true,
        |r: &mut bindings::ResourceAccess| r.raster_ordered = true,
        |r: &mut bindings::ResourceAccess| r.guarded_raw = true,
        |r: &mut bindings::ResourceAccess| r.write = true,
    ] {
        change(&mut plan.access[srv]);
        assert_eq!(count(&ir, &plan), 0);
        plan.access[srv] = original.clone();
    }
    plan.access[uav].atomic = true;
    assert_eq!(count(&ir, &plan), 0);
    plan.access[uav].atomic = false;
    for i in ir.blocks.iter_mut().flat_map(|b| &mut b.code) {
        if matches!(
            i.op,
            ir::Op::Dx {
                opcode: 68 | 139,
                ..
            }
        ) {
            i.args[2] = i.args[1];
        }
    }
    assert_eq!(count(&ir, &plan), 0);
}

pub(super) const RECORD: &[u8] = include_bytes!("../fixtures/read_record.dxil");

#[test]
fn compute_records_require_both_the_layout_and_the_group() {
    let rs = guard_root();
    let opts = CompileOptions::default();
    for shader in [RECORD, GUARD] {
        let req = CompileRequest::new(shader, Some(&rs), &opts);
        let compile = |structured_words, record_reads| {
            translate_with_passes(
                &req,
                Passes {
                    structured_words,
                    record_reads,
                    ..Passes::default()
                },
            )
            .unwrap()
        };
        assert_eq!(compile(false, true), compile(false, false));
        let before = compile(true, false);
        let after = compile(true, true);
        let batches = after
            .optimizations
            .iter()
            .filter(|change| change.pass == "record_reads")
            .count();
        assert!(!before.msl.contains("pf_partial_record("));
        if shader == GUARD {
            // Two separate visits with a different index and control flow.
            assert_eq!(batches, 0);
            assert_eq!(before, after);
        } else {
            assert_eq!(batches, 1);
            assert_eq!(after.msl.matches("uint pf_record = min(").count(), 1);
            assert!(after.msl.contains("pf_record + 10u <= pf_words"));
            assert!(after
                .msl
                .contains("pf_partial_record(p, pf_words, pf_record"));
            let (before_guard, body) = after.msl.split_once("pf_record + 10u <= pf_words").unwrap();
            assert!(!before_guard.contains("p + pf_record;"));
            assert_eq!(
                body.matches("constant uint* pf_start = p + pf_record;")
                    .count(),
                1
            );
            assert!(body.contains("pf_start[9u]"));
            assert_eq!(body.matches("pf_start[").count(), 10);
            for change in &after.optimizations {
                if change.pass == "structured_words" {
                    assert!(after
                        .msl
                        .contains(&format!(" v{}[4];", change.value.unwrap())));
                }
            }
            assert_eq!(after.access, before.access);
            assert_eq!(after.reflection, before.reflection);
            assert_eq!(after.uav_ordering, before.uav_ordering);
            assert_eq!(after.group_refinements, before.group_refinements);
            assert_eq!(after.phi_refinements, before.phi_refinements);
        }
    }
}

#[test]
fn losing_a_word_proof_cannot_silently_enlarge_a_batch() {
    let rs = guard_root();
    let ir = imported(RECORD);
    let mut plan = verify::check(&ir, Some(&rs)).unwrap();
    plan.structured_words = emit::StructuredWords::derive(&ir, &plan, &mut Vec::new());
    assert!(plan.structured_words.len() >= 2);
    let groups = |plan: &bindings::Plan| {
        let mut changes = Vec::new();
        emit::RecordReads::derive(&ir, plan, &mut changes);
        changes.len()
    };
    assert_eq!(groups(&plan), 1);
    let ids: Vec<_> = plan.structured_words.keys().copied().collect();
    for &only in &ids {
        let mut all = plan.structured_words.clone();
        plan.structured_words.retain(|&id, _| id == only);
        assert_eq!(groups(&plan), 0);
        std::mem::swap(&mut all, &mut plan.structured_words);
    }
    plan.structured_words.clear();
    assert_eq!(groups(&plan), 0);
}

#[test]
#[ignore = "requires the offline Metal toolchain"]
fn compile_compute_record_fields_for_apple_targets() {
    use crate::spirv_metal::{MetalTarget, MetalToolchain};
    let rs = guard_root();
    let opts = CompileOptions::default();
    let req = CompileRequest::new(RECORD, Some(&rs), &opts);
    let t = translate_with_passes(
        &req,
        Passes {
            structured_words: true,
            record_reads: true,
            ..Passes::default()
        },
    )
    .unwrap();
    assert!(t.msl.contains("pf_partial_record(p, pf_words, pf_record"));
    for target in [
        MetalTarget::macos(26, 0),
        MetalTarget::ios(26, 0),
        MetalTarget::ios_simulator(26, 0),
    ] {
        let tool = MetalToolchain::discover(target).unwrap();
        let lib = tool.compile(&t.msl).unwrap();
        assert!(lib.starts_with(b"MTLB"));
    }
}

#[test]
fn record_limits_and_tails_are_independent_and_opt_in() {
    assert!(!Passes::NONE.record_limits && !Passes::NONE.record_tails);
    assert_eq!(
        Passes::default().record_limits,
        cfg!(feature = "experimental-record-limits")
    );
    assert_eq!(
        Passes::default().record_tails,
        cfg!(feature = "experimental-record-tails")
    );
    let rs = guard_root();
    let opts = CompileOptions::default();
    for shader in [GUARD, RECORD] {
        let req = CompileRequest::new(shader, Some(&rs), &opts);
        let compile = |structured_words, record_reads, record_limits, record_tails| {
            inspect(
                &req,
                Passes {
                    structured_words,
                    record_reads,
                    record_limits,
                    record_tails,
                    ..Passes::NONE
                },
            )
            .unwrap()
        };
        assert_eq!(
            compile(false, true, false, false),
            compile(false, true, true, true)
        );
        assert_eq!(
            compile(true, false, false, false),
            compile(true, false, false, true)
        );
        let before = compile(true, true, false, false);
        let mut after = compile(true, true, true, true);
        let (src, dst) = (&before.translation.msl, &after.translation.msl);
        let (pass, count) = if shader == GUARD {
            assert_eq!(before, compile(true, true, false, true));
            assert_eq!(after, compile(true, true, true, false));
            assert_eq!(src.matches("uint pf_base = min(").count(), 2);
            assert_eq!(dst.matches("uint pf_base = v").count(), 2);
            assert_eq!(dst.matches("(pf_base + 0u) < (uint(size) >> 2)").count(), 2);
            ("record_limits", 2)
        } else {
            // 40-byte stride, mixed float3 and uint neighbors. No power-of-two shortcut.
            assert_eq!(before, compile(true, true, true, false));
            assert_eq!(after, compile(true, true, false, true));
            let partial = "pf_partial_record(p, pf_words, pf_record + ";
            assert_eq!(src.matches(partial).count(), 4);
            assert_eq!(dst.matches(partial).count(), 3);
            assert!(dst.contains("pf_record + 4u, 15u)"));
            assert_eq!(
                src.split_once(partial).unwrap().0,
                dst.split_once(partial).unwrap().0
            );
            assert_eq!(dst.matches("pf_start[").count(), 10);
            ("record_tails", 1)
        };
        let log = &mut after.translation.optimizations;
        assert_eq!(log.iter().filter(|o| o.pass == pass).count(), count);
        log.retain(|o| o.pass != pass);
        after.translation.msl.clone_from(&before.translation.msl);
        assert_eq!(before, after);
    }
}

#[test]
fn projected_power_of_two_record_requires_a_current_layout() {
    let rs = guard_root();
    // Test-only IR with an unused 24-byte suffix after the last live field.
    let mut ir = imported(RECORD);
    ir.resources
        .iter_mut()
        .find(|r| r.class == Class::Srv)
        .unwrap()
        .kind = ResourceKind::Structured { stride: 64 };
    let passes = Passes {
        structured_words: true,
        record_reads: true,
        record_limits: true,
        record_tails: true,
        ..Passes::NONE
    };
    for change in 0..5 {
        let mut plan = verify::check(&ir, Some(&rs)).unwrap();
        let mut log = Vec::new();
        plan.structured_words = emit::StructuredWords::derive(&ir, &plan, &mut log);
        plan.record_reads = emit::RecordReads::derive(&ir, &plan, &mut log);
        emit::RecordReads::refine_compute(&ir, &mut plan, passes, &mut log);
        assert_eq!(log.iter().filter(|o| o.pass == "record_limits").count(), 1);
        assert_eq!(log.iter().filter(|o| o.pass == "record_tails").count(), 1);
        let src = emit::source(&ir, &plan, "issued").unwrap();
        let (before, after) = src.split_once("< ((pf_words + 6u) >> 4)").unwrap();
        assert!(!before.contains("pf_record = min("));
        assert!(after.find("pf_start = p + (").unwrap() < after.find("pf_record = min(").unwrap());
        let srv = plan
            .access
            .iter()
            .position(|r| r.class == Class::Srv)
            .unwrap();
        match change {
            0 => plan.access[srv].kind = ResourceKind::Structured { stride: 68 },
            1 => plan.access[srv].write = true,
            2 => plan.access[srv].globally_coherent = true,
            3 => {
                plan.access
                    .iter_mut()
                    .find(|r| r.class == Class::Uav)
                    .unwrap()
                    .atomic = true
            }
            _ => {
                let id = *plan.structured_words.keys().next_back().unwrap();
                plan.structured_words.remove(&id);
            }
        }
        assert!(emit::source(&ir, &plan, "changed").is_err());
    }
}

#[test]
fn compat_record_reads_fast_word_u32_binds_base_pointer_for_scalar_fetch() {
    let rs = guard_root();
    let mut ir = imported(RECORD);
    let mut plan = verify::check(&ir, Some(&rs)).unwrap();
    plan.compat = true;
    plan.compat_fast = true;
    plan.function_constants = true;
    // Narrow the trailing 2-word field (offset 32) to a single lane so the
    // grouped record mixes widened fetches with a trailing scalar `Fetch::W`.
    for mask in plan.load_lanes.values_mut() {
        if *mask == 0b11 {
            *mask = 0b01;
        }
    }
    // Clear the compute stage tag after verification so `RecordReads` groups
    // the loads without `structured_words` (taking the `fast_word_u32` path).
    ir.wave = Default::default();
    let mut log = Vec::new();
    plan.record_reads = emit::RecordReads::derive(&ir, &plan, &mut log);
    let src = emit::source(&ir, &plan, "record_u32").unwrap();
    assert!(src.contains("uint pf_w = uint("), "{src}");
    assert!(src.contains("uint* pf_rp = p + pf_w;"), "{src}");
    assert!(src.contains("pf_rp[8u]"), "{src}");
    assert!(!src.contains("p + pf_w["), "{src}");
}
