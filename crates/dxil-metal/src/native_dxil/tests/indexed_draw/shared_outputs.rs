use super::*;

pub(super) const COLORS: &[u8] = include_bytes!("../../fixtures/indexed_draw.colors.dxil");
pub(super) const ALTERED: &[u8] = include_bytes!("../../fixtures/indexed_draw.altered.dxil");
pub(super) const EFFECT: &[u8] = include_bytes!("../../fixtures/indexed_draw.effect.dxil");

pub(super) const SWAPPED: &[u8] = include_bytes!("../../fixtures/indexed_draw.swapped.dxil");

#[test]
fn vector_choice_preserves_lanes_and_store_order() {
    let rs = layout();
    let opts = CompileOptions::default();
    let inspect_with = |bytes: &[u8], share, vectors| {
        inspect(
            &CompileRequest::new(bytes, Some(&rs), &opts),
            Passes {
                shared_pixel_outputs: share,
                output_vectors: vectors,
                ..Passes::NONE
            },
        )
        .unwrap()
    };
    let a = inspect_with(SWAPPED, true, false);
    let b = inspect_with(SWAPPED, true, true);
    assert_eq!(a.input_ir, b.input_ir);
    assert_eq!(a.output_ir, b.output_ir);
    let mut scalar = a.translation;
    let mut grouped = b.translation;
    assert!(!scalar.msl.contains("pf_color"));
    let def = grouped
        .msl
        .lines()
        .find(|l| l.trim_start().starts_with("pf_color") && l.contains(" ? float4("))
        .unwrap();
    let name = def.split_whitespace().next().unwrap();
    assert_eq!(def.matches("float4(").count(), 2);
    for col in 0..4 {
        let rhs = format!("= {name}[{col}];");
        assert_eq!(grouped.msl.matches(&rhs).count(), 1);
    }
    let stores = |msl: &str| {
        msl.lines()
            .map(str::trim)
            .filter(|l| l.starts_with("pf_out."))
            .map(str::to_string)
            .collect::<Vec<_>>()
    };
    assert_eq!(stores(&scalar.msl).len(), 4);
    assert_eq!(stores(&scalar.msl), stores(&grouped.msl));
    assert_eq!(
        grouped
            .optimizations
            .iter()
            .filter(|o| o.pass == "output_vectors")
            .count(),
        1
    );
    grouped.optimizations.retain(|o| o.pass != "output_vectors");
    grouped.msl.clear();
    scalar.msl.clear();
    assert_eq!(scalar, grouped);
    for (bytes, shared) in [
        (SWAPPED, false),
        (COLORS, true),
        (ALTERED, true),
        (EFFECT, true),
    ] {
        let plain = inspect_with(bytes, shared, false);
        let checked = inspect_with(bytes, shared, true);
        assert_eq!(plain.translation, checked.translation);
    }
}

#[test]
fn share_only_matching_terminal_output_paths() {
    let rs = layout();
    let opts = CompileOptions::default();
    for base in [Passes::NONE, Passes::default()] {
        let lower = |bytes: &[u8], shared_pixel_outputs| {
            inspect(
                &CompileRequest::new(bytes, Some(&rs), &opts),
                Passes {
                    shared_pixel_outputs,
                    ..base
                },
            )
            .unwrap()
        };
        let a = lower(COLORS, false);
        let b = lower(COLORS, true);
        assert_eq!(a.input_ir, b.input_ir);
        let left = a.output_ir.as_str();
        let right = b.output_ir.as_str();
        assert_eq!(left.matches("Branch {").count(), 3);
        // The root becomes a jump. The two inner tests of the same
        // predicate become one branch, retained exactly once.
        assert_eq!(right.matches("Branch {").count(), 1);
        assert_eq!(left.matches("Dx { opcode: 5,").count(), 8);
        assert_eq!(right.matches("Dx { opcode: 5,").count(), 4);
        // The round-to-nearest pair should appear once with identical operands.
        assert_eq!(left.matches("Dx { opcode: 26,").count(), 4);
        assert_eq!(right.matches("Dx { opcode: 26,").count(), 2);
        let mut retained = b.translation;
        let merges: Vec<_> = retained
            .optimizations
            .iter()
            .filter(|o| o.pass == "shared_pixel_outputs")
            .collect();
        assert_eq!(merges.len(), 1);
        assert!(merges[0].reason.contains("4 output stores with 2 selects"));
        assert_eq!(retained.msl.matches("t.tex.read(").count(), 1);
        let mut original = a.translation;
        retained.msl.clear();
        original.msl.clear();
        retained.optimizations.clear();
        original.optimizations.clear();
        assert_eq!(original, retained);

        // The two counterexamples reverse an inner condition and add a
        // conditional kill, respectively. Keep both complete output paths.
        for bytes in [ALTERED, EFFECT] {
            let a = lower(bytes, false);
            let b = lower(bytes, true);
            assert_eq!(a.output_ir.matches("Dx { opcode: 5,").count(), 8);
            assert_eq!(a.input_ir, b.input_ir);
            assert_eq!(a.output_ir, b.output_ir);
            assert_eq!(a.translation, b.translation);
        }
    }
}
