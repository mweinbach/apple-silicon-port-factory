use super::*;

const NEIGHBORS: &[u8] = include_bytes!("../../../fixtures/indexed_draw.checked_neighbors.dxil");

#[test]
fn only_the_mip_region_query_requires_a_live_view() {
    let rs = dual_sampler_layout();
    let opts = options();
    let req = CompileRequest::new(NEIGHBORS, Some(&rs), &opts);
    let flags = Passes {
        prepared_pages: true,
        prepared_reads: true,
        prepared_sizes: true,
        null_regions: true,
        mip_extents: true,
        reuse_texture_slots: true,
        group_texture_loads: true,
        quad_read_loops: true,
        fragment_tail: true,
        direct_phi_edges: true,
        latch_copies: true,
        ..passes()
    };
    let enable = |p| Passes {
        prepared_regions: true,
        ..p
    };
    for off in [
        Passes {
            prepared_gradients: false,
            ..flags
        },
        Passes {
            prepared_pages: false,
            ..flags
        },
        Passes {
            null_regions: false,
            ..flags
        },
        Passes {
            mip_extents: false,
            ..flags
        },
        Passes {
            quad_read_loops: false,
            ..flags
        },
        Passes {
            reuse_texture_slots: false,
            ..flags
        },
    ] {
        assert_eq!(
            translate_with_passes(&req, off).unwrap(),
            translate_with_passes(
                &req,
                Passes {
                    prepared_inert: true,
                    ..enable(off)
                }
            )
            .unwrap()
        );
    }

    for prepared_loops in [false, true] {
        let p = Passes {
            prepared_loops,
            ..flags
        };
        let old = translate_with_passes(&req, p).unwrap();
        let inert = |p| Passes {
            prepared_inert: true,
            ..p
        };
        assert_eq!(old, translate_with_passes(&req, inert(p)).unwrap());
        let new = translate_with_passes(&req, enable(p)).unwrap();
        let mut checked = translate_with_passes(&req, inert(enable(p))).unwrap();
        let n = checked.optimizations.len();
        checked.optimizations.retain(|o| o.pass != "prepared_inert");
        assert_eq!(checked.optimizations.len() + 1, n);
        // Only remove the slot comparison. In particular, the selector
        // must still reject a non-null inert record before choosing this path.
        let zero = "(pf_index == 0ul) | ";
        assert_eq!(new.msl.matches(zero).count(), 1);
        assert!(new.msl.contains(
            "if (!is_null_texture(reinterpret_cast<constant View*>(d->views)->tex)) return 10u;"
        ));
        assert_eq!(checked.msl, new.msl.replace(zero, ""));
        checked.msl.clone_from(&new.msl);
        assert_eq!(checked, new);
        assert_eq!(
            new.optimizations
                .iter()
                .filter(|o| o.pass == "prepared_regions")
                .count(),
            1
        );
        assert_eq!(old.reflection, new.reflection);
        assert_eq!(old.access, new.access);
        assert_eq!(old.fragment_gradients, new.fragment_gradients);
        let split = "\nstatic uint pf_check_filters(";
        let (original, before) = old.msl.split_once(split).unwrap();
        let (ordinary, pair) = new.msl.split_once(split).unwrap();
        assert_eq!(original, ordinary);
        let (proof, fast) = pair.split_once("namespace pf_filtered {").unwrap();
        assert!(proof.contains("if (empty) return required ? 12u : 0u;"));
        for arg in ["true", "false"] {
            let visit = format!(", 0u, 65u, {arg})) return error;");
            assert_eq!(proof.matches(&visit).count(), 1);
        }
        let prior = before.split_once("namespace pf_filtered {").unwrap().1;
        let live = "denied = (pf_index == 0ul) | is_null_texture(";
        assert_eq!(fast.matches(live).count(), 1);
        // Helper definitions also query their own mips. Check the actual
        // region in the entry, including the fault edge before its first use.
        let body = fast
            .split_once("fragment PFOutput pf_fragment_main(")
            .unwrap()
            .1;
        let (before_live, region) = body.split_once(live).unwrap();
        let query = "t.tex.get_num_mip_levels()";
        assert!(!before_live.contains(query));
        let (guard, _) = region.split_once(query).unwrap();
        assert!(guard.contains("if (denied)"));
        assert!(guard.contains("pf_failed = "));
        assert!(!guard.contains("t.tex.read("));
        assert_eq!(fast.matches("denied = !pf_ready_slot(").count(), 1);
        for token in [
            "pf_ready_slot(",
            "t.tex.read(",
            "if (denied)",
            "pf_order = ",
            "pf_failed = ",
            "quad_ballot(",
            "pf_indexed_fault(",
            "discard_fragment();",
            "t.tex.get_num_mip_levels()",
            "dfdx(",
        ] {
            assert!(fast.contains(token), "{token}");
            assert_eq!(
                fast.matches(token).count(),
                prior.matches(token).count(),
                "{token}"
            );
        }
    }
}
