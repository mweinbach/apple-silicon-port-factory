//! The ordinary and checked fragments must both survive a preflight-only change.
use super::*;

const RUN: &[u8] = include_bytes!("../../../fixtures/indexed_draw.checked_run.dxil");

fn flags(dense: bool) -> Passes {
    Passes {
        prepared_pages: dense,
        share_texture_base: dense,
        predicated_pages: dense,
        share_pages: dense,
        group_page_slots: dense,
        reuse_texture_slots: dense,
        fragment_tail: dense,
        prepared_ranges: dense,
        ..passes()
    }
}

#[test]
fn reuse_only_a_complete_successful_set_of_visits() {
    let rs = dual_sampler_layout();
    let opts = options();
    let req = CompileRequest::new(RUN, Some(&rs), &opts);
    assert!(!Passes::NONE.prepared_batches);
    assert_eq!(
        Passes::default().prepared_batches,
        cfg!(feature = "experimental-prepared-batches")
    );
    for dense in [false, true] {
        for reads in [false, true] {
            let p = Passes {
                prepared_reads: reads,
                ..flags(dense)
            };
            let old = translate_with_passes(&req, p).unwrap();
            let mut new = translate_with_passes(
                &req,
                Passes {
                    prepared_batches: true,
                    ..p
                },
            )
            .unwrap();
            assert_eq!(
                new.optimizations
                    .iter()
                    .filter(|x| x.pass == "prepared_batches")
                    .count(),
                1
            );
            let preflight = |msl: &str| {
                let (_, tail) = msl.split_once("static uint pf_check_filters(").unwrap();
                tail.split_once("    if (!high)").unwrap().0.to_owned()
            };
            let proof = preflight(&new.msl);
            let base = preflight(&old.msl);
            assert!(!old.msl.contains("pf_seen["));
            assert_eq!(proof.matches("uint pf_seen[32] = {};").count(), 1);
            assert_eq!(proof.matches("const uint pf_group = word").count(), 1);
            assert!(proof.contains(" >> 3u;\nconst uint pf_tag = pf_group + 1u;"));
            assert!(proof.contains("if ((pf_seen[pf_index] == pf_tag) & ((tested + 6u) <= 16384u)) {\n    tested += 6u;\n} else {"));
            let init = proof.find("uint pf_seen[32]").unwrap();
            let loop_test = proof.find("if (++iterations > 4096u)").unwrap();
            let cache = proof.find("const uint pf_group").unwrap();
            let commit = proof.find("pf_seen[pf_index] = pf_tag;").unwrap();
            assert!(init < loop_test && loop_test < cache && cache < commit);
            assert_eq!(
                proof[cache..commit].matches("error = visit(word").count(),
                6
            );
            assert!(!proof[cache..commit].contains("pf_const_load("));
            // Erasing just the cache must recover the exact checks, with
            // their original register bounds, required bits and ordering.
            let head = &proof[..cache];
            let (_, miss) = proof[cache..commit].split_once("} else {\n").unwrap();
            let tail = proof[commit..]
                .strip_prefix("pf_seen[pf_index] = pf_tag;\n}\n")
                .unwrap();
            let restored = format!(
                "{}{}{}",
                head.replace("    uint pf_seen[32] = {};\n", ""),
                miss.strip_suffix("    ").unwrap(),
                tail
            );
            assert_eq!(restored, base);
            new.msl = new.msl.replacen(&proof, &base, 1);
            new.optimizations.retain(|x| x.pass != "prepared_batches");
            assert_eq!(old, new);
        }
    }
}

#[test]
fn no_shared_tag_for_unrelated_visits_or_other_entries() {
    let rs = dual_sampler_layout();
    let opts = options();
    for (code, p) in [
        (FILTERS, passes()),
        (
            RUN,
            Passes {
                prepared_gradients: false,
                ..passes()
            },
        ),
        (
            RUN,
            Passes {
                prepared_gradients: false,
                fragment_visibility: true,
                ..passes()
            },
        ),
    ] {
        let req = CompileRequest::new(code, Some(&rs), &opts);
        let a = translate_with_passes(&req, p).unwrap();
        let b = translate_with_passes(
            &req,
            Passes {
                prepared_batches: true,
                ..p
            },
        )
        .unwrap();
        assert_eq!(a, b);
        assert!(!b.msl.contains("pf_seen["));
    }
}

#[cfg(target_os = "macos")]
#[test]
#[ignore = "requires macOS, iPhoneOS and Simulator Metal toolchains"]
fn compile_bounded_preflights_for_apple_targets() {
    use crate::spirv_metal::{MetalTarget, MetalToolchain};
    let rs = dual_sampler_layout();
    let opts = options();
    let req = CompileRequest::new(RUN, Some(&rs), &opts);
    for dense in [false, true] {
        let new = translate_with_passes(
            &req,
            Passes {
                prepared_reads: true,
                prepared_batches: true,
                ..flags(dense)
            },
        )
        .unwrap();
        assert!(new.msl.contains("pf_seen[pf_index] = pf_tag;"));
        for target in [
            MetalTarget::macos(26, 0),
            MetalTarget::macos(27, 0),
            MetalTarget::ios(26, 0),
            MetalTarget::ios_simulator(26, 0),
        ] {
            let tools = MetalToolchain::discover(target).unwrap();
            assert!(tools.compile(&new.msl).unwrap().starts_with(b"MTLB"));
        }
    }
}
