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
                body.matches("device const uint* pf_start = p + pf_record;")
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
