use super::*;

const ROWS: &[u8] = include_bytes!("../../fixtures/indexed_draw.rows.dxil");

#[test]
fn static_multiword_rows_share_only_the_base() {
    let opts = CompileOptions::default();
    let cbv = cbv_layout();
    let table = layout_with_arguments(
        Param::DescriptorTable(vec![range(Class::Cbv, 0, 1, 0)]),
        Param::DescriptorTable(vec![range(Class::Srv, 0, 1, 0)]),
    );
    for base in [Passes::NONE, Passes::default()] {
        let translate = |rs: &RootSignature, code: &[u8], constant_cbv, constant_rows| {
            translate_with_passes(
                &CompileRequest::new(code, Some(rs), &opts),
                Passes {
                    constant_cbv,
                    constant_rows,
                    ..base
                },
            )
            .unwrap()
        };
        for code in [MS, VS] {
            assert_eq!(
                translate(&cbv, code, true, true),
                translate(&cbv, code, true, false)
            );
        }
        assert_eq!(
            translate(&table, ROWS, true, true),
            translate(&table, ROWS, true, false)
        );
        assert_eq!(
            translate(&cbv, ROWS, false, true),
            translate(&cbv, ROWS, false, false)
        );
        let a = translate(&cbv, ROWS, true, false);
        let mut b = translate(&cbv, ROWS, true, true);
        assert!(!a.msl.contains("pf_zero_root"));
        assert_eq!(a.msl.matches("pf_const_load(p, size, base +").count(), 10);
        assert_eq!(b.msl.matches("pf_const_load(p, size, base +").count(), 6);
        assert_eq!(b.msl.matches("p != nullptr ? p : pf_zero_root;").count(), 2);
        assert!(b.msl.contains("constant uint pf_zero_root[64] = {};"));
        for word in [8, 11, 61, 62] {
            assert_eq!(
                b.msl
                    .matches(&format!("as_type<float>(words[{word}])"))
                    .count(),
                1
            );
        }
        // A row outside the fast window, a partially present final row, a
        // single word and a dynamic subscript all keep word checks.
        for row in [0, 16, 17] {
            assert!(b
                .msl
                .contains(&format!("ulong base = ulong({row}u) * 16ul;")));
        }
        let n = b.optimizations.len();
        b.optimizations.retain(|o| o.pass != "constant_rows");
        assert_eq!(n - b.optimizations.len(), 2);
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
    for code in [
        ROWS,
        include_bytes!("../../fixtures/indexed_draw.entrywords.dxil").as_slice(),
    ] {
        let t = translate_with_passes(
            &CompileRequest::new(code, Some(rs), opts),
            Passes {
                constant_cbv: true,
                entry_words: true,
                constant_rows: true,
                ..Passes::default()
            },
        )
        .unwrap();
        assert!(t.optimizations.iter().any(|o| o.pass == "constant_rows"));
        assert!(tools.compile(&t.msl).unwrap().starts_with(b"MTLB"));
    }
}
