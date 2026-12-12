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

#[test]
fn checked_ranks_keep_written_nulls_and_each_declaration_interval() {
    let rs = dual_sampler_layout();
    let opts = options();
    let req = CompileRequest::new(RUN, Some(&rs), &opts);
    let p = Passes {
        prepared_pages: true,
        share_texture_base: true,
        predicated_pages: true,
        share_pages: true,
        page_prefixes: false,
        group_page_slots: true,
        reuse_texture_slots: true,
        fragment_tail: true,
        ..passes()
    };
    let enable = |v| Passes {
        prepared_prefixes: true,
        prepared_priority: true,
        prepared_offsets: true,
        ..v
    };
    for off in [
        Passes {
            prepared_pages: false,
            ..p
        },
        Passes {
            prepared_gradients: false,
            ..p
        },
    ] {
        assert_eq!(
            translate_with_passes(&req, off).unwrap(),
            translate_with_passes(&req, enable(off)).unwrap()
        );
    }
    for prepared_ranges in [false, true] {
        for page_prefixes in [false, true] {
            let flags = Passes {
                prepared_ranges,
                page_prefixes,
                ..p
            };
            let old = translate_with_passes(&req, flags).unwrap();
            let new = translate_with_passes(&req, enable(flags)).unwrap();
            let split = "namespace pf_filtered {";
            let (before, plain) = old.msl.split_once(split).unwrap();
            let (after, checked) = new.msl.split_once(split).unwrap();
            assert_eq!(before, after);
            assert_eq!(new.access, old.access);
            assert_eq!(new.reflection, old.reflection);
            assert_eq!(new.fragment_gradients, old.fragment_gradients);
            let applied = |name| new.optimizations.iter().filter(|o| o.pass == name).count();
            assert_eq!(applied("prepared_priority"), usize::from(!prepared_ranges));
            assert_eq!(applied("prepared_prefixes"), usize::from(!page_prefixes));
            assert_eq!(applied("prepared_offsets"), 1);
            assert_eq!(checked.matches("uint offset = anchor & 31u;").count(), 1);
            assert_eq!(checked.matches(".mask >> offset) << 0u;").count(), 1);
            assert_eq!(checked.matches(".nulls >> offset) << 0u;").count(), 1);
            assert_eq!(plain.matches("pf_records + 3ul * pf_index;").count(), 6);
            assert_eq!(
                checked
                    .matches("pf_records + ulong(3u * uint(pf_index));")
                    .count(),
                6
            );
            assert!(!checked.contains("pf_records + 3ul * pf_index;"));
            for token in [
                "bool fits = ",
                "pf_ready_record(",
                "if (missing != 0u)",
                "pf_indexed_fault(",
                "is_null_texture(",
                "discard_fragment();",
            ] {
                assert!(plain.contains(token), "{token}");
                assert_eq!(
                    plain.matches(token).count(),
                    checked.matches(token).count(),
                    "{token}"
                );
            }
            if prepared_ranges {
                assert!(checked.contains("uint key = (missing >> 1u) & 31u;"));
                assert!(checked.contains(".mask & ~pf_page"));
            } else {
                assert!(checked.contains(".mask | pf_page"));
                assert!(checked.contains("uint suffix = 31u - clz(missing);"));
                assert_eq!(checked.matches("suffix = select(suffix,").count(), 3);
            }
        }
    }
}
