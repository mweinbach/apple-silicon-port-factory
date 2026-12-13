use super::*;

pub(super) const CODE: &[u8] = include_bytes!("../fixtures/static_fields.dxil");

#[test]
fn specialize_only_one_fully_used_fixed_field_at_a_time() {
    assert!(!Passes::NONE.static_fields);
    assert_eq!(
        Passes::default().static_fields,
        cfg!(feature = "experimental-static-fields")
    );
    let rs = guard_root();
    let opts = CompileOptions::default();
    let req = CompileRequest::new(CODE, Some(&rs), &opts);
    for base in [Passes::NONE, Passes::default()] {
        for record_reads in [false, true] {
            let compile = |structured_words, static_fields| {
                inspect(
                    &req,
                    Passes {
                        structured_words,
                        static_fields,
                        record_reads,
                        ..base
                    },
                )
                .unwrap()
            };
            assert_eq!(compile(false, false), compile(false, true));
            let before = compile(true, false);
            let mut after = compile(true, true);
            assert_eq!(after, compile(true, true));
            let src = &after.translation.msl;
            assert_eq!(
                before
                    .translation
                    .msl
                    .matches("uint pf_base = min(")
                    .count(),
                4
            );
            assert_eq!(src.matches("uint pf_base = min(").count(), 2);
            assert_eq!(src.matches("uint4 pf_partial_record(").count(), 1);
            assert_eq!(
                src.matches("pf_partial_record(p, uint(size) >> 2,").count(),
                2
            );
            for (first, end) in [(1, 20), (21, 100)] {
                assert!(src.contains(&format!("if ((p != nullptr) & (uint(size) >= {end}u))")));
                assert!(src.contains(&format!(
                    "pf_partial_record(p, uint(size) >> 2, {first}u, 15u)"
                )));
                for i in first..first + 4 {
                    assert_eq!(src.matches(&format!("as_type<uint>(p[{i}u])")).count(), 1);
                }
            }
            assert!(src.contains("min(1073741824u, 214748365u) * 5u + 1u"));
            let log = &mut after.translation.optimizations;
            assert_eq!(log.iter().filter(|e| e.pass == "static_fields").count(), 2);
            log.retain(|e| e.pass != "static_fields");
            after.translation.msl.clone_from(&before.translation.msl);
            assert_eq!(before, after);
        }
    }
}

#[test]
fn reject_changed_footprints_and_keep_dynamic_groups_unchanged() {
    let rs = guard_root();
    let opts = CompileOptions::default();
    for code in [structured_words::RECORD, GUARD] {
        let req = CompileRequest::new(code, Some(&rs), &opts);
        let compile = |static_fields| {
            translate_with_passes(
                &req,
                Passes {
                    structured_words: true,
                    record_reads: true,
                    static_fields,
                    ..Passes::NONE
                },
            )
            .unwrap()
        };
        assert_eq!(compile(false), compile(true));
    }
    let ir = imported(CODE);
    for case in 0..4 {
        let mut plan = verify::check(&ir, Some(&rs)).unwrap();
        plan.structured_words = emit::StructuredWords::derive(&ir, &plan, &mut Vec::new());
        let mut changes = Vec::new();
        emit::StructuredWords::mark_static(&ir, &mut plan, &mut changes);
        assert_eq!(changes.len(), 2);
        let id = changes[0].value.unwrap();
        let srv = plan
            .access
            .iter_mut()
            .find(|a| a.class == Class::Srv)
            .unwrap();
        match case {
            0 => srv.write = true,
            1 => srv.kind = ResourceKind::Structured { stride: 24 },
            2 => {
                plan.load_lanes.insert(id, 7);
            }
            _ => srv.count = None,
        }
        assert!(emit::source(&ir, &plan, "stale").is_err());
    }
}

#[test]
#[ignore = "requires the offline Metal toolchain"]
fn compile_static_fields_for_apple_targets() {
    use crate::spirv_metal::{MetalTarget, MetalToolchain};
    let rs = guard_root();
    let opts = CompileOptions::default();
    let req = CompileRequest::new(CODE, Some(&rs), &opts);
    let t = translate_with_passes(
        &req,
        Passes {
            structured_words: true,
            static_fields: true,
            ..Passes::default()
        },
    )
    .unwrap();
    assert!(t
        .msl
        .contains("pf_partial_record(p, uint(size) >> 2, 21u, 15u)"));
    for target in [
        MetalTarget::macos(26, 0),
        MetalTarget::ios(26, 0),
        MetalTarget::ios_simulator(26, 0),
    ] {
        let tools = MetalToolchain::discover(target).unwrap();
        assert!(tools.compile(&t.msl).unwrap().starts_with(b"MTLB"));
    }
}
