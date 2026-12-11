use super::*;

const RUN: &[u8] = include_bytes!("../../../fixtures/indexed_draw.checked_run.dxil");

#[test]
fn share_one_rank_only_after_visiting_the_live_range() {
    let rs = dual_sampler_layout();
    let opts = options();
    let req = CompileRequest::new(RUN, Some(&rs), &opts);
    let flags = Passes {
        prepared_pages: true,
        share_texture_base: true,
        predicated_pages: true,
        share_pages: true,
        group_page_slots: true,
        reuse_texture_slots: true,
        fragment_tail: true,
        ..passes()
    };
    let enable = |p| Passes {
        prepared_ranges: true,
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
            share_pages: false,
            ..flags
        },
        Passes {
            group_page_slots: false,
            ..flags
        },
    ] {
        assert_eq!(
            translate_with_passes(&req, off).unwrap(),
            translate_with_passes(&req, enable(off)).unwrap()
        );
    }

    for page_prefixes in [false, true] {
        let p = Passes {
            page_prefixes,
            ..flags
        };
        let old = translate_with_passes(&req, p).unwrap();
        let new = translate_with_passes(&req, enable(p)).unwrap();
        assert_eq!(old.reflection, new.reflection);
        assert_eq!(old.access, new.access);
        assert_eq!(old.fragment_gradients, new.fragment_gradients);
        assert_eq!(
            new.optimizations
                .iter()
                .filter(|o| o.pass == "prepared_ranges")
                .count(),
            1
        );
        let split = "\nstatic uint pf_check_filters(";
        let (original, before) = old.msl.split_once(split).unwrap();
        let (ordinary, pair) = new.msl.split_once(split).unwrap();
        assert_eq!(original, ordinary);
        let (proof, fast) = pair.split_once("namespace pf_filtered {").unwrap();
        let prior = before.split_once("namespace pf_filtered {").unwrap().1;
        assert!(proof.contains("if (empty) return required ? 12u : 0u;"));
        let mut visits = proof
            .lines()
            .filter(|line| line.contains("visit(word"))
            .map(|line| line.split_once(", ").unwrap().1)
            .collect::<Vec<_>>();
        visits.sort_unstable();
        // The index analysis narrows each handle to its own suffix.
        // All six must retain their original upper bound of 65.
        assert_eq!(
            visits,
            [
                "0u, 65u, false)) return error;",
                "1u, 64u, true)) return error;",
                "2u, 63u, true)) return error;",
                "3u, 62u, true)) return error;",
                "4u, 61u, true)) return error;",
                "5u, 60u, true)) return error;",
            ]
        );
        assert!(fast.contains("uint missing = 62u & ~select(0u, available, fits);"));
        assert!(fast.contains(".mask & ~pf_page"));
        assert!(fast.contains("uint key = (missing >> 1u) & 31u;"));
        assert_eq!(fast.matches("uint pf_run").count(), 1);
        assert_eq!(fast.matches("ulong pf_index = pf_run").count(), 4);
        assert_eq!(fast.matches(" * uint(missing == 0u)").count(), 1);
        assert_eq!(
            fast.matches("pf_ready_record(").count() + 5,
            prior.matches("pf_ready_record(").count()
        );
        for token in [
            "if (missing != 0u)",
            "pf_ready_planned(t,",
            "pf_ready_grad_plane(t,",
            "pf_indexed_fault(",
            "discard_fragment();",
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
