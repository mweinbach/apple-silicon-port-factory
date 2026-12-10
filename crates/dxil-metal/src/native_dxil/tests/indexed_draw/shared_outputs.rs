use super::*;

pub(super) const COLORS: &[u8] = include_bytes!("../../fixtures/indexed_draw.colors.dxil");
pub(super) const ALTERED: &[u8] = include_bytes!("../../fixtures/indexed_draw.altered.dxil");
pub(super) const EFFECT: &[u8] = include_bytes!("../../fixtures/indexed_draw.effect.dxil");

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
