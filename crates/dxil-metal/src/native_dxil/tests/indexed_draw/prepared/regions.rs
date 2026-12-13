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

#[test]
fn last_index_clamps_are_local_to_live_prepared_views() {
    let rs = dual_sampler_layout();
    let opts = options();
    let req = CompileRequest::new(NEIGHBORS, Some(&rs), &opts);
    let flags = Passes {
        prepared_pages: true,
        prepared_reads: true,
        prepared_sizes: true,
        prepared_squares: true,
        prepared_spans: true,
        prepared_regions: true,
        prepared_inert: true,
        shared_ellipse: true,
        bounded_ellipse: true,
        null_regions: true,
        mip_extents: true,
        capped_mips: true,
        reuse_texture_slots: true,
        group_texture_loads: true,
        quad_read_loops: true,
        fragment_tail: true,
        direct_phi_edges: true,
        latch_copies: true,
        ..passes()
    };
    for (enabled, p) in [
        (true, flags),
        (
            false,
            Passes {
                prepared_regions: false,
                ..flags
            },
        ),
        (
            false,
            Passes {
                prepared_pages: false,
                ..flags
            },
        ),
        (
            false,
            Passes {
                prepared_spans: false,
                ..flags
            },
        ),
        (
            false,
            Passes {
                prepared_squares: false,
                ..flags
            },
        ),
        (
            false,
            Passes {
                null_regions: false,
                ..flags
            },
        ),
    ] {
        let translate = |coordinate_clamps| {
            translate_with_passes(
                &req,
                Passes {
                    coordinate_clamps,
                    ..p
                },
            )
            .unwrap()
        };
        let original = translate(false);
        let mut optimized = translate(true);
        let mut caps = optimized
            .optimizations
            .iter()
            .filter(|o| o.pass == "prepared_last_indices");
        if !enabled {
            assert!(caps.next().is_none());
            continue;
        }
        let id = caps.next().unwrap().value.unwrap();
        assert!(caps.next().is_none());
        let (a, old) = original.msl.split_once("namespace pf_filtered {").unwrap();
        let (b, new) = optimized.msl.split_once("namespace pf_filtered {").unwrap();
        assert_eq!(a, b);
        let assignment = format!("v{id} = ");
        let line = |s: &str| {
            s.lines()
                .find(|l| l.trim_start().starts_with(&assignment))
                .unwrap()
                .to_owned()
        };
        let previous = line(old);
        let replacement = line(new);
        let operand = replacement
            .trim()
            .strip_prefix(&assignment)
            .unwrap()
            .strip_suffix(';')
            .unwrap();
        assert!(operand.starts_with('v') && operand[1..].parse::<usize>().is_ok());
        assert!(previous.contains("as_type<uint>(max("));
        assert!(previous.contains(&format!("as_type<int>({operand})")));
        assert_eq!(new, old.replacen(&previous, &replacement, 1));
        optimized
            .optimizations
            .retain(|o| o.pass != "prepared_last_indices");
        optimized.msl.clone_from(&original.msl);
        assert_eq!(original, optimized);
    }
}

#[test]
fn last_indices_keep_uncapped_levels_and_unrelated_queries_guarded() {
    use crate::native_dxil::{bindings::Plan, ir::*};
    let mut ir = Shader::default();
    ir.blocks.push(Block::default());
    for bits in [0, 1, u32::MAX] {
        ir.values.push(Value {
            ty: UINT,
            data: Data::Bits(bits.into()),
        });
    }
    // Two base queries, two mips of the live one and a mip of the other.
    for _ in 3..=7 {
        ir.values.push(Value {
            ty: Ty::Dimensions,
            data: Data::Result,
        });
    }
    let mut emit = |op, args: Vec<Id>| {
        let id = ir.values.len();
        ir.values.push(Value {
            ty: UINT,
            data: Data::Result,
        });
        let code = &mut ir.blocks[0].code;
        code.push(Inst {
            loc: Location {
                block: 0,
                instruction: code.len(),
            },
            op,
            result: Some(id),
            args,
        });
        id
    };
    let mut expected = Vec::new();
    for query in 3..=7 {
        for lane in 0..4 {
            let extent = emit(Op::Extract(lane), vec![query]);
            for (code, args) in [(0, vec![2, extent]), (1, vec![extent, 1])] {
                let last = emit(Op::Binary { code, flags: 0 }, args);
                for (keep, args) in [(0, vec![last, 0]), (1, vec![0, last])] {
                    let result = emit(
                        Op::Dx {
                            opcode: 37,
                            callee: 0,
                        },
                        args,
                    );
                    if matches!(query, 3 | 5) && lane != 2 {
                        expected.push((result, keep));
                    }
                }
                emit(
                    Op::Dx {
                        opcode: 37,
                        callee: 0,
                    },
                    vec![last, 1],
                );
                emit(
                    Op::Dx {
                        opcode: 39,
                        callee: 0,
                    },
                    vec![last, 0],
                );
            }
        }
    }
    let mut plan = Plan::new(&[], None, 0).unwrap();
    plan.prepared_spans = true;
    plan.mip_bases.extend([3, 4]);
    plan.prepared_regions.insert(3);
    plan.mip_extents.extend([(5, 3), (6, 3), (7, 4)]);
    plan.capped_mips.extend([5, 7]);
    let mut changes = Vec::new();
    ir.disable_optimizations = true;
    assert!(plan.prepare_last_indices(&ir, &mut changes).is_empty());
    ir.disable_optimizations = false;
    let added = plan.prepare_last_indices(&ir, &mut changes);
    assert_eq!(added.len(), 24);
    assert_eq!(changes.len(), added.len());
    assert_eq!(plan.coordinate_clamps, expected.into_iter().collect());
    assert!(plan.prepare_last_indices(&ir, &mut changes).is_empty());
}
