use super::*;

pub(super) const IDLE: &[u8] = include_bytes!("../../fixtures/indexed_draw.idle.dxil");
pub(super) const ACTIVE: &[u8] = include_bytes!("../../fixtures/indexed_draw.active.dxil");
pub(super) const LEAKED: &[u8] = include_bytes!("../../fixtures/indexed_draw.leaked.dxil");
pub(super) const PRODUCTS: &[u8] = include_bytes!("../../fixtures/indexed_draw.products.dxil");

pub(super) fn eligible() -> Passes {
    Passes {
        channel_vectors: true,
        repeat_levels: true,
        ordered_saturate: true,
        native_saturate: false,
        falling_ramps: false,
        inert_channels: true,
        ..Passes::default()
    }
}

#[test]
fn skip_only_an_unobservable_false_edge_with_a_nonincreasing_residual() {
    let rs = layout();
    let opts = CompileOptions::default();
    for base in [Passes::NONE, Passes::default()] {
        let options = Passes {
            channel_vectors: true,
            repeat_levels: true,
            ordered_saturate: true,
            native_saturate: false,
            falling_ramps: false,
            ..base
        };
        let lower = |code: &[u8], enabled, p: Passes| {
            translate_with_passes(
                &CompileRequest::new(code, Some(&rs), &opts),
                Passes {
                    inert_channels: enabled,
                    ..p
                },
            )
            .unwrap()
        };
        let a = lower(IDLE, false, options);
        let mut b = lower(IDLE, true, options);
        for pass in ["channel_vectors", "repeat_levels", "ordered_saturate"] {
            assert!(b.optimizations.iter().any(|o| o.pass == pass), "missing {pass}");
        }
        assert_eq!(
            b.optimizations
                .iter()
                .filter(|x| x.pass == "inert_channels")
                .count(),
            1
        );
        assert!(b.msl.contains("uint3 pf_marks"));
        assert!(b.msl.contains("as_type<float>(0x3d800000u)"));
        for token in [
            "// new sample run",
            "pf_indexed_fault(",
            ".sample(",
            "is_null_texture(",
            "discard_fragment();",
        ] {
            let n = a.msl.matches(token).count();
            assert!(n > 0, "{token}");
            assert_eq!(n, b.msl.matches(token).count(), "{token}");
        }
        b.msl = a.msl.clone();
        b.optimizations.retain(|x| x.pass != "inert_channels");
        assert_eq!(b, a);
        for code in [
            ACTIVE,
            LEAKED,
            PRODUCTS,
            CHANNELS,
            RESTART,
            DRIFTING,
            REPLACE_ONE,
        ] {
            assert_eq!(lower(code, true, options), lower(code, false, options));
        }
        for p in [
            Passes {
                repeat_levels: false,
                ..options
            },
            Passes {
                channel_vectors: false,
                ..options
            },
            Passes {
                ordered_saturate: false,
                ..options
            },
            Passes {
                native_saturate: true,
                ..options
            },
        ] {
            assert_eq!(lower(IDLE, true, p), lower(IDLE, false, p));
        }
    }
}

#[test]
fn quartet_step_stops_at_the_first_unchecked_component_or_next_lookup() {
    for mask in 0..8u32 {
        let bits = 1 | (mask << 1);
        for ordinal in (0..260u32).chain([u32::MAX - 1, u32::MAX]) {
            let lane = ordinal & 3;
            let remaining = 31 - (bits & ((2u32 << lane) - 1)).leading_zeros();
            assert_eq!(
                remaining,
                (0..lane)
                    .rev()
                    .find(|&i| mask & (1 << i) != 0)
                    .map_or(0, |i| i + 1)
            );
            for next in [remaining, 0] {
                let step = 1 + lane - next;
                assert!(step - 1 <= ordinal);
                assert_eq!((ordinal - (step - 1)) >> 2, ordinal >> 2);
                if step <= ordinal {
                    let j = ordinal - step;
                    assert_eq!(j >> 2 != ordinal >> 2, j & 3 == 3);
                }
            }
        }
    }
}
