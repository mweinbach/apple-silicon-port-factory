use super::*;

pub(super) const CODE: &[u8] = include_bytes!("../fixtures/static_run.dxil");
const RUN: Passes = Passes {
    structured_words: true,
    static_fields: true,
    static_runs: true,
    ..Passes::NONE
};

#[test]
fn group_only_contiguous_static_fields_before_the_first_store() {
    assert!(!Passes::NONE.static_runs);
    assert_eq!(
        Passes::default().static_runs,
        cfg!(feature = "experimental-static-runs")
    );
    let opts = CompileOptions::default();
    let rs = guard_root();
    let req = CompileRequest::new(CODE, Some(&rs), &opts);
    let tr = |p| translate_with_passes(&req, p).unwrap();
    for incomplete in [
        Passes {
            structured_words: false,
            ..RUN
        },
        Passes {
            static_fields: false,
            ..RUN
        },
    ] {
        assert_eq!(
            tr(incomplete),
            tr(Passes {
                static_runs: false,
                ..incomplete
            })
        );
    }
    for base in [Passes::NONE, Passes::default()] {
        for record_reads in [false, true] {
            let passes = Passes {
                record_reads,
                structured_words: true,
                static_fields: true,
                static_runs: true,
                ..base
            };
            let before = tr(Passes {
                static_runs: false,
                ..passes
            });
            let mut joined = tr(passes);
            assert_eq!(joined, tr(passes));
            let whole = "if ((p != nullptr) & (uint(size) >= ";
            assert_eq!(before.msl.matches(whole).count(), 6);
            assert_eq!(joined.msl.matches(whole).count(), 2);
            let s = &joined.msl;
            assert_eq!(s.matches("static structured fields").count(), 1);
            assert!(s.contains("(uint(size) >= 112u)"));
            assert!(s.contains("(uint(size) >= 128u)"));
            for index in 2..=7 {
                let part = format!("pf_partial_record(p, uint(size) >> 2, {}u, 15u)", 4 * index);
                assert_eq!(s.matches(&part).count(), 1);
            }
            assert_eq!(
                joined
                    .optimizations
                    .iter()
                    .filter(|o| o.pass == "static_runs")
                    .count(),
                1
            );
            joined.optimizations.retain(|o| o.pass != "static_runs");
            joined.msl.clone_from(&before.msl);
            assert_eq!(joined, before);
        }
    }
}

#[test]
fn recheck_every_field_and_intervening_instruction_at_emission() {
    let rs = guard_root();
    for case in 0..6 {
        let mut ir = imported(CODE);
        let mut plan = verify::check(&ir, Some(&rs)).unwrap();
        let mut log = Vec::new();
        plan.structured_words = emit::StructuredWords::derive(&ir, &plan, &mut log);
        emit::StructuredWords::mark_static(&ir, &mut plan, &mut log);
        emit::RecordReads::mark_static_runs(&ir, &mut plan, &mut log);
        assert_eq!(log.iter().filter(|o| o.pass == "static_runs").count(), 1);
        let code = &mut ir.blocks[0].code;
        let reads: Vec<_> = code
            .iter()
            .enumerate()
            .filter_map(|(n, i)| matches!(i.op, ir::Op::Dx { opcode: 139, .. }).then_some(n))
            .collect();
        assert_eq!(reads.len(), 6);
        let id = code[reads[3]].result.unwrap();
        match case {
            0 => {
                plan.load_lanes.insert(id, 7);
            }
            1 => {
                plan.prepared_reads.insert(id);
            }
            2 => {
                plan.structured_words.remove(&id);
            }
            3 => {
                code[reads[3]].args[1] = code[reads[2]].args[1];
            }
            4 => {
                code.swap(reads[1], reads[3]);
            }
            _ => {
                let write = code
                    .iter()
                    .position(|i| matches!(i.op, ir::Op::Dx { opcode: 140, .. }))
                    .unwrap();
                code.swap(reads[1] + 1, write);
            }
        }
        assert!(emit::source(&ir, &plan, "stale").is_err(), "case {case}");
    }
}

#[test]
fn never_join_disjoint_or_wrapped_static_addresses() {
    let rs = guard_root();
    let opts = CompileOptions::default();
    for code in [static_fields::CODE, structured_words::RECORD] {
        let req = CompileRequest::new(code, Some(&rs), &opts);
        let compile =
            |static_runs| translate_with_passes(&req, Passes { static_runs, ..RUN }).unwrap();
        assert_eq!(compile(true), compile(false));
    }
}

#[test]
#[ignore = "requires the offline Metal toolchain"]
fn compile_static_run_for_apple_targets() {
    use crate::spirv_metal::{MetalTarget, MetalToolchain};
    let opts = CompileOptions::default();
    let rs = guard_root();
    let req = CompileRequest::new(CODE, Some(&rs), &opts);
    for record_reads in [false, true] {
        let shader = translate_with_passes(
            &req,
            Passes {
                record_reads,
                ..RUN
            },
        )
        .unwrap();
        for target in [
            MetalTarget::macos(26, 0),
            MetalTarget::ios(26, 0),
            MetalTarget::ios_simulator(26, 0),
        ] {
            assert!(MetalToolchain::discover(target)
                .unwrap()
                .compile(&shader.msl)
                .unwrap()
                .starts_with(b"MTLB"));
        }
    }
}
