use super::*;

pub(super) const CODE: &[u8] = include_bytes!("../fixtures/cbv_spans.dxil");

pub(super) fn layout() -> std::sync::Arc<RootSignature> {
    root(vec![
        Param::DescriptorTable(vec![range(Class::Cbv, 0, 1, 0), range(Class::Srv, 0, 1, 1)]),
        Param::Descriptor(
            RootDescriptorKind::Uav,
            RootDescriptor {
                shader_register: 0,
                register_space: 0,
                flags: 0,
            },
        ),
    ])
}

pub(super) fn options(cbv_spans: bool) -> Passes {
    Passes {
        cbv_spans,
        checked_cbv: true,
        narrow_reads: true,
        structured_words: true,
        static_fields: true,
        ..Passes::NONE
    }
}

#[test]
fn check_full_two_and_three_word_prefixes_once() {
    assert!(!Passes::NONE.cbv_spans);
    assert_eq!(
        Passes::default().cbv_spans,
        cfg!(feature = "experimental-cbv-spans")
    );
    let rs = layout();
    let opts = CompileOptions::default();
    let req = CompileRequest::new(CODE, Some(&rs), &opts);
    let before = inspect(&req, options(false)).unwrap();
    let mut after = inspect(&req, options(true)).unwrap();
    assert_eq!(after, inspect(&req, options(true)).unwrap());
    let src = &after.translation.msl;
    assert_eq!(src.matches("uint4 pf_partial_record(").count(), 1);
    for (end, first, mask) in [(16, 0, 15), (28, 4, 7), (40, 8, 3)] {
        assert!(src.contains(&format!("(p != nullptr) & (uint(size) >= {end}u)")));
        assert!(src.contains(&format!(
            "pf_partial_record(p, uint(size) >> 2, {first}u, {mask}u)"
        )));
    }
    // Leave the noncontiguous Y and W accesses on their original path.
    assert_eq!(src.matches("pf_load(p, size, base + ").count(), 2);
    assert!(src.contains("pf_load(p, size, base + 4ul)"));
    assert!(src.contains("pf_load(p, size, base + 12ul)"));
    assert!(!src.contains("p[7u]"));
    let log = &mut after.translation.optimizations;
    let n = log.len();
    log.retain(|o| o.pass != "cbv_spans");
    assert_eq!(n - log.len(), 3);
    after.translation.msl.clone_from(&before.translation.msl);
    assert_eq!(before, after);
}

#[test]
fn standalone_rows_cover_sparse_words_without_a_structured_pass() {
    let rs = layout();
    let opts = CompileOptions::default();
    let req = CompileRequest::new(CODE, Some(&rs), &opts);
    let base = Passes {
        narrow_reads: true,
        ..Passes::NONE
    };
    let control = inspect(&req, base).unwrap();
    let mut trial = inspect(
        &req,
        Passes {
            table_rows: true,
            ..base
        },
    )
    .unwrap();
    let t = &mut trial.translation;
    assert_eq!(t.msl.matches("uint4 pf_partial_record(").count(), 1);
    assert!(t.msl.contains("uint(size) >= 64u"));
    assert!(t
        .msl
        .contains("pf_partial_record(p, uint(size) >> 2, 12u, 10u)"));
    for word in 12..16 {
        assert_eq!(t.msl.contains(&format!("p[{word}u]")), word % 2 != 0);
    }
    assert_eq!(
        t.optimizations
            .iter()
            .filter(|o| o.pass == "table_rows")
            .count(),
        4
    );
    t.optimizations.retain(|o| o.pass != "table_rows");
    t.msl.clone_from(&control.translation.msl);
    assert_eq!(trial, control);
}

#[test]
fn do_not_introduce_a_cold_helper_or_replace_a_dominating_bound() {
    let rs = layout();
    let opts = CompileOptions::default();
    let req = CompileRequest::new(CODE, Some(&rs), &opts);
    let plain = |enabled| Passes {
        static_fields: false,
        ..options(enabled)
    };
    assert_eq!(
        inspect(&req, plain(false)).unwrap(),
        inspect(&req, plain(true)).unwrap()
    );

    let rs = checked_cbv::layout();
    let req = CompileRequest::new(checked_cbv::CODE, Some(&rs), &opts);
    let proof = inspect(&req, options(true)).unwrap();
    assert_eq!(proof, inspect(&req, options(false)).unwrap());
    assert_eq!(
        proof
            .translation
            .msl
            .matches("constant uint* words = ")
            .count(),
        2
    );
}

#[test]
fn reject_a_stale_binding_row_or_lane_mask() {
    let rs = layout();
    for case in 0..7 {
        let mut ir = imported(CODE);
        let mut plan = verify::prepare(&mut ir, Some(&rs)).unwrap();
        link_access(&mut ir, Some(&rs), &mut plan, Some(options(true))).unwrap();
        compute_guards(&ir, &mut plan);
        plan.structured_words = emit::StructuredWords::derive(&ir, &plan, &mut vec![]);
        emit::StructuredWords::mark_static(&ir, &mut plan, &mut vec![]);
        let mut log = vec![];
        emit::CheckedCbv::mark_spans(&ir, &mut plan, &mut log, false);
        assert_eq!(log.len(), 3);
        assert!(emit::source(&ir, &plan, "original").is_ok());
        let id = log[1].value.unwrap();
        let descriptor = plan
            .access
            .iter_mut()
            .find(|r| r.class == Class::Cbv)
            .unwrap();
        match case {
            0 => descriptor.count = None,
            1 => descriptor.atomic = true,
            2 => {
                plan.load_lanes.insert(id, 3);
            }
            3 => {
                plan.structured_words.clear();
            }
            4 => ir.disable_optimizations = true,
            5 => {
                let index = ir
                    .blocks
                    .iter()
                    .flat_map(|b| &b.code)
                    .find(|i| i.result == log[0].value)
                    .unwrap()
                    .args[1];
                let i = ir
                    .blocks
                    .iter_mut()
                    .flat_map(|b| &mut b.code)
                    .find(|i| i.result == Some(id))
                    .unwrap();
                i.args[1] = index;
            }
            _ => descriptor.globally_coherent = true,
        }
        assert!(emit::source(&ir, &plan, "stale").is_err(), "case {case}");
    }
}

#[test]
#[ignore = "requires the macOS, iOS and Simulator Metal 4 SDKs"]
fn compile_cbv_spans_for_apple_targets() {
    use crate::spirv_metal::{MetalTarget, MetalToolchain};
    let opts = CompileOptions::default();
    let rs = layout();
    let req = CompileRequest::new(CODE, Some(&rs), &opts);
    let t = translate_with_passes(&req, options(true)).unwrap();
    assert_eq!(
        t.optimizations
            .iter()
            .filter(|o| o.pass == "cbv_spans")
            .count(),
        3
    );
    for target in [
        MetalTarget::macos(26, 0),
        MetalTarget::ios(26, 0),
        MetalTarget::ios_simulator(26, 0),
    ] {
        let tools = MetalToolchain::discover(target).unwrap();
        assert!(tools.compile(&t.msl).unwrap().starts_with(b"MTLB"));
    }
}
