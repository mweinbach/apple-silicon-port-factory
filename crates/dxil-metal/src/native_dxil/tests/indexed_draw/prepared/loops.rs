use super::*;

const COUNTED: &[u8] = include_bytes!("../../../fixtures/indexed_draw.counted_lines.dxil");

#[test]
fn bound_the_independent_lanes_and_reconverge_before_derivatives() {
    let rs = dual_sampler_layout();
    let opts = options();
    let req = CompileRequest::new(COUNTED, Some(&rs), &opts);
    let flags = Passes {
        direct_phi_edges: true,
        quad_read_loops: true,
        latch_copies: true,
        iteration_vote: false,
        ..passes()
    };
    let enable = |p| Passes {
        prepared_loops: true,
        ..p
    };
    for disabled in [
        Passes {
            prepared_gradients: false,
            ..flags
        },
        Passes {
            quad_read_loops: false,
            ..flags
        },
        Passes {
            latch_copies: false,
            ..flags
        },
        Passes {
            iteration_vote: true,
            ..flags
        },
    ] {
        assert_eq!(
            translate_with_passes(&req, disabled).unwrap(),
            translate_with_passes(&req, enable(disabled)).unwrap()
        );
    }
    for pages in [false, true] {
        let flags = Passes {
            prepared_pages: pages,
            prepared_reads: pages,
            ..flags
        };
        let old = translate_with_passes(&req, flags).unwrap();
        let new = translate_with_passes(&req, enable(flags)).unwrap();
        assert_eq!(old.reflection, new.reflection);
        assert_eq!(old.fragment_gradients, new.fragment_gradients);
        assert_eq!(old.access, new.access);
        let split = "namespace pf_filtered {";
        let (orig, before) = old.msl.split_once(split).unwrap();
        let (same, fast) = new.msl.split_once(split).unwrap();
        assert_eq!(orig, same);
        let mut changed = new
            .optimizations
            .iter()
            .filter(|x| x.pass == "prepared_loops");
        let mark = changed.next().unwrap();
        assert!(changed.next().is_none());
        let head = mark.block;
        let id = mark.value.unwrap();
        assert!(same.contains(&format!("for (uint counter{id}=0u;")));
        assert!(same.contains(" > 1024u) return 6u;"));
        assert!(before.contains(&format!("while (quad_any(block_id == {head}u))")));
        assert!(fast.contains(&format!("while (block_id == {head}u)")));
        let checks = before.matches("if (denied) { pf_order = ").count();
        assert!(checks >= 2);
        assert_eq!(
            checks,
            fast.matches(&format!("if (denied) {{ pf_order = (v{id} << 16u) | "))
                .count()
        );
        assert!(fast.contains("if (pf_again) continue;"));
        assert_eq!(
            before.matches("quad_any(").count(),
            fast.matches("quad_any(").count() + 2
        );
        for text in [
            "pf_failed = ",
            "if (denied)",
            "quad_min(",
            "quad_ballot(",
            "quad_broadcast(",
            "pf_indexed_fault(",
            "discard_fragment();",
            "dfdx(",
        ] {
            assert!(fast.contains(text), "{text}");
            assert_eq!(
                before.matches(text).count(),
                fast.matches(text).count(),
                "{text}"
            );
        }
        assert!(
            fast.rfind("pf_failed = v").unwrap() < fast.find("if (pf_again) continue;").unwrap()
        );
        let old_vote = "if (quad_any(pf_order != ~0u))";
        assert!(before.contains(old_vote));
        assert!(!fast.contains(old_vote));
        let vote = fast.find("const uint first = quad_min(pf_order);").unwrap();
        let fault = fast.find("if (first != ~0u) {").unwrap();
        let ballot = fast.find("quad_ballot(pf_order == first)").unwrap();
        assert!(fast.find("if (pf_again) continue;").unwrap() < vote);
        assert!(vote < fault && fault < ballot);
        assert!(ballot < fast.rfind("dfdx(").unwrap());
    }
}
