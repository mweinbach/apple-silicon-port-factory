use super::*;

const ENTRY: &[u8] = include_bytes!("../../fixtures/indexed_draw.entrywords.dxil");
const LATE: &[u8] = include_bytes!("../../fixtures/indexed_draw.latewords.dxil");

#[test]
fn legacy_rows_require_an_existing_entry_load_and_a_constant_root() {
    let opts = CompileOptions::default();
    let cbv = cbv_layout();
    let words = layout();
    let table = layout_with_arguments(
        Param::DescriptorTable(vec![range(Class::Cbv, 0, 1, 0)]),
        Param::DescriptorTable(vec![range(Class::Srv, 0, 1, 0)]),
    );
    for base in [Passes::NONE, Passes::default()] {
        let translate = |rs: &RootSignature, code: &[u8], constant_cbv, entry_words| {
            translate_with_passes(
                &CompileRequest::new(code, Some(rs), &opts),
                Passes {
                    constant_cbv,
                    entry_words,
                    constant_rows: false,
                    ..base
                },
            )
            .unwrap()
        };
        for rs in [&words, &table] {
            assert_eq!(
                translate(rs, ENTRY, true, true),
                translate(rs, ENTRY, true, false)
            );
        }
        for code in [MS, VS, LATE] {
            assert_eq!(
                translate(&cbv, code, true, true),
                translate(&cbv, code, true, false)
            );
        }
        assert_eq!(
            translate(&cbv, ENTRY, false, true),
            translate(&cbv, ENTRY, false, false)
        );
        let a = translate(&cbv, ENTRY, true, false);
        let mut b = translate(&cbv, ENTRY, true, true);
        assert_eq!(a.msl.matches("pf_const_load(p, size, base +").count(), 6);
        assert_eq!(b.msl.matches("pf_const_load(p, size, base +").count(), 3);
        // Mode and bias repeat in the loops. The last word is read only once.
        for offset in [4, 8, 12] {
            let load = format!("pf_const_load(p, size, base + {offset}ul)");
            assert_eq!(b.msl.matches(&load).count(), 1);
        }
        assert!(!b.msl.contains("pf_const_load(p, size, base + 0ul)"));
        assert!(b
            .msl
            .contains("valid ? p + (offset >> 2) : &pf_invalid_word"));
        let n = b.optimizations.len();
        b.optimizations.retain(|o| o.pass != "entry_words");
        assert_eq!(n - b.optimizations.len(), 3);
        b.msl.clone_from(&a.msl);
        assert_eq!(a, b);
    }
}

#[cfg(target_os = "macos")]
pub(super) fn offline(
    tools: &crate::spirv_metal::MetalToolchain,
    rs: &RootSignature,
    opts: &CompileOptions,
) {
    let t = translate_with_passes(
        &CompileRequest::new(ENTRY, Some(rs), opts),
        Passes {
            constant_cbv: true,
            entry_words: true,
            ..Passes::default()
        },
    )
    .unwrap();
    assert!(t.optimizations.iter().any(|o| o.pass == "entry_words"));
    assert!(tools.compile(&t.msl).unwrap().starts_with(b"MTLB"));
}
