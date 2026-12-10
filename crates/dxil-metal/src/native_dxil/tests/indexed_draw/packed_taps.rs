use super::*;

pub(super) const PLANE: &[u8] = include_bytes!("../../fixtures/indexed_draw.plane_taps.dxil");
pub(super) const SHIFTED: &[u8] = include_bytes!("../../fixtures/indexed_draw.shifted_taps.dxil");

#[test]
fn share_only_the_packed_part_of_compatible_level_and_gradient_helpers() {
    let rs = layout();
    let opts = CompileOptions::default();
    for base in [Passes::NONE, Passes::default()] {
        let lower = |bytes: &[u8], packed_taps, short_gradient_lines, share_levels| {
            translate_with_passes(
                &CompileRequest::new(bytes, Some(&rs), &opts),
                Passes {
                    share_gradients: true,
                    short_gradient_lines,
                    share_filters: true,
                    share_levels,
                    packed_taps,
                    ..base
                },
            )
            .unwrap()
        };
        for bytes in [PLANE, SHIFTED] {
            let a = lower(bytes, false, true, true);
            let mut b = lower(bytes, true, true, true);
            assert_eq!(a.msl.matches("pf_tap_level(").count(), 0);
            assert_eq!(b.msl.matches("pf_tap_level(").count(), 2);
            assert_eq!(b.msl.matches("pf_grad_packed(t, smp,").count(), 2);
            assert_eq!(b.msl.matches("PFFootprint{0.0f, float2(0), 1u}").count(), 1);
            assert_eq!(
                b.msl.matches("float4 pf_plane_level(").count(),
                usize::from(bytes == SHIFTED)
            );
            if bytes == SHIFTED {
                assert!(b
                    .msl
                    .lines()
                    .any(|l| l.contains(" = pf_plane_level(") && l.contains("int2(1, 0)")));
            }
            for needle in [
                "pf_indexed_fault(",
                "is_null_texture(",
                ".tex.sample(",
                " = pf_shared_level(",
                " = pf_grad_plane(",
                "pf_last =",
                "pf_requested =",
            ] {
                let calls = |s: &str| {
                    s.lines()
                        .filter(|l| l.contains(needle))
                        .map(str::to_owned)
                        .collect::<Vec<_>>()
                };
                assert_eq!(calls(&a.msl), calls(&b.msl), "{needle}");
            }
            assert_eq!(
                b.optimizations
                    .iter()
                    .filter(|o| o.pass == "packed_taps")
                    .count(),
                1
            );
            b.optimizations.retain(|o| o.pass != "packed_taps");
            b.msl.clone_from(&a.msl);
            assert_eq!(a, b);
            for (short, levels) in [(true, false), (false, true)] {
                assert_eq!(
                    lower(bytes, false, short, levels),
                    lower(bytes, true, short, levels)
                );
            }
        }
        for bytes in [GRADIENTS, LEVELS, FILTERED, LINES, VS, MS] {
            assert_eq!(
                lower(bytes, false, true, true),
                lower(bytes, true, true, true)
            );
        }
    }
}
