use super::*;

#[test]
fn only_checked_square_views_can_drop_the_mip_floor() {
    const MIPS: &[u8] = include_bytes!("../../../fixtures/indexed_draw.checked_neighbors.dxil");
    const SIZES: &[u8] = include_bytes!("../../../fixtures/indexed_draw.filtered_sizes.dxil");
    let rs = dual_sampler_layout();
    let opts = options();
    let flags = Passes {
        reuse_texture_slots: true,
        mip_extents: true,
        capped_mips: true,
        prepared_sizes: true,
        shared_ellipse: true,
        bounded_ellipse: true,
        prepared_squares: true,
        group_texture_loads: true,
        quad_read_loops: true,
        fragment_tail: true,
        direct_phi_edges: true,
        latch_copies: true,
        ..passes()
    };
    let enable = |p| Passes {
        prepared_spans: true,
        ..p
    };
    for code in [MIPS, SIZES, FILTERS] {
        let req = CompileRequest::new(code, Some(&rs), &opts);
        let translate = |p| translate_with_passes(&req, p).unwrap();
        for p in [
            Passes {
                prepared_sizes: false,
                ..flags
            },
            Passes {
                prepared_squares: false,
                ..flags
            },
            Passes {
                bounded_ellipse: false,
                ..flags
            },
            Passes {
                mip_extents: false,
                ..flags
            },
            Passes {
                prepared_gradients: false,
                ..flags
            },
        ] {
            assert_eq!(translate(p), translate(enable(p)));
        }
        if code == FILTERS {
            assert_eq!(translate(flags), translate(enable(flags)));
            continue;
        }
        for capped_mips in [false, true] {
            let p = Passes {
                capped_mips,
                ..flags
            };
            let before = translate(p);
            let mut after = translate(enable(p));
            let marker = "namespace pf_filtered {";
            let (old, ordinary) = before.msl.split_once(marker).unwrap();
            let (head, fast) = after.msl.split_once(marker).unwrap();
            assert!(old.contains("if (levels == 0u || levels > 16u) return 13u;"));
            assert!(head.contains("span != t.tex.get_height()"));
            assert_eq!(
                fast.matches("uint2 base = uint2(t.tex.get_width());")
                    .count(),
                1
            );
            let mut expected = ordinary.replace(
                "uint2 base = uint2(t.tex.get_width(), t.tex.get_height());",
                "uint2 base = uint2(t.tex.get_width());",
            );
            if capped_mips && code == MIPS {
                assert_eq!(
                    head,
                    old.replace("levels > 16u", "levels > (ctz(span) + 1u)")
                );
                let mut drops = 0;
                expected = expected
                    .lines()
                    .filter(|l| !l.contains("uint2 floor_size = "))
                    .map(|l| {
                        if l.contains("max(floor_size, ") {
                            drops += 1;
                            l.replace("max(floor_size, ", "")
                                .replace(" >> mip),", " >> mip,")
                        } else {
                            l.to_owned()
                        }
                    })
                    .collect::<Vec<_>>()
                    .join("\n")
                    + "\n";
                assert_eq!(drops, 2);
            } else {
                assert_eq!(old, head);
            }
            assert_eq!(fast, expected);
            let changes = after.optimizations.len();
            after.optimizations.retain(|x| x.pass != "prepared_spans");
            assert_eq!(after.optimizations.len() + 1, changes);
            after.msl = before.msl.clone();
            assert_eq!(after, before);
        }
    }
}

#[test]
fn square_mip_cap_covers_null_and_truncated_views() {
    // Compare repeated halving with the single shift, including mip
    // requests beyond the last level exposed by a subresource view.
    for power in 1..prepared::MAX_LEVELS {
        let width = 1u32 << power;
        for levels in 0..=prepared::MAX_LEVELS + 1 {
            let valid = levels != 0 && levels <= width.trailing_zeros() + 1;
            let mut dimension = width;
            let mut chain = Vec::new();
            while dimension != 0 {
                chain.push(dimension);
                dimension /= 2;
            }
            assert_eq!(valid, levels > 0 && levels as usize <= chain.len());
            if levels != 0 && !valid {
                continue;
            }
            for request in (0..=prepared::MAX_LEVELS).chain([u32::MAX]) {
                let shift = request.min(levels.saturating_sub(1));
                let base = if valid { width } else { 0 };
                let expected = if valid { chain[shift as usize] } else { 0 };
                assert_eq!(base >> shift, expected);
            }
        }
    }
}
