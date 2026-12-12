use super::*;
use crate::native_dxil::{ir::Op, texture::GradientColor};

const RED: &[u8] = include_bytes!("../../../fixtures/indexed_draw.filtered_sizes.dxil");
const PAIR: &[u8] = include_bytes!("../../../fixtures/indexed_draw.checked_pair.dxil");
const TRIPLE: &[u8] = include_bytes!("../../../fixtures/indexed_draw.checked_triple.dxil");

fn flags() -> Passes {
    Passes {
        prepared_isotropic: true,
        line_extrema: true,
        ..passes()
    }
}

#[test]
fn gradient_prefix_requires_literal_extracts_on_every_use() {
    let mut shader = imported(PAIR);
    let ids = shader
        .blocks
        .iter()
        .flat_map(|b| &b.code)
        .filter(|i| matches!(i.op, Op::Dx { opcode: 63, .. }))
        .map(|i| i.result.unwrap())
        .collect::<std::collections::BTreeSet<_>>();
    assert_eq!(ids.len(), 4);
    assert_eq!(GradientColor::required(&shader, &ids), GradientColor::Rg);
    let first = *ids.first().unwrap();
    for (op, expected) in [
        (Op::Extract(2), GradientColor::Rgb),
        (Op::Extract(3), GradientColor::Rgba),
        (Op::Extract(4), GradientColor::Rgba),
        (Op::Phi(vec![0]), GradientColor::Rgba),
        (Op::Extract(0), GradientColor::Rg),
    ] {
        let user = shader
            .blocks
            .iter_mut()
            .flat_map(|b| &mut b.code)
            .find(|i| i.args == [first])
            .unwrap();
        user.op = op;
        assert_eq!(GradientColor::required(&shader, &ids), expected);
    }
    shader.blocks[0].exit = ir::Exit::Branch {
        cond: first,
        yes: 0,
        no: 0,
    };
    assert_eq!(GradientColor::required(&shader, &ids), GradientColor::Rgba);
}

#[test]
fn checked_gradient_arithmetic_has_one_width_and_keeps_all_lookups() {
    let rs = dual_sampler_layout();
    let opts = options();
    for (code, ty, suffix) in [
        (RED, "float", ".x"),
        (PAIR, "float2", ".xy"),
        (TRIPLE, "float3", ".xyz"),
        (FILTERS, "float4", ""),
    ] {
        let req = CompileRequest::new(code, Some(&rs), &opts);
        let translate = |p| translate_with_passes(&req, p).unwrap();
        let enable = |p| Passes {
            prepared_channels: true,
            ..p
        };
        for blocked in [
            Passes {
                prepared_gradients: false,
                ..flags()
            },
            Passes {
                prepared_isotropic: false,
                ..flags()
            },
            Passes {
                shared_line_samples: false,
                ..flags()
            },
        ] {
            assert_eq!(translate(blocked), translate(enable(blocked)));
        }
        for line_blends in [false, true] {
            let p = Passes {
                line_blends,
                ..flags()
            };
            let before = translate(p);
            let mut after = translate(enable(p));
            if ty == "float4" {
                assert_eq!(after, before);
                continue;
            }
            let marker = "namespace pf_filtered {";
            let (old, previous) = before.msl.split_once(marker).unwrap();
            let (head, fast) = after.msl.split_once(marker).unwrap();
            assert_eq!(head, old);
            assert_eq!(fast.matches(&format!("{ty} pf_short_color(")).count(), 1);
            assert!(fast.contains(&format!("{ty} pf_ready_planned(")));
            assert!(fast.contains(&format!("{ty} pf_ready_grad_plane(")));
            assert_eq!(
                fast.matches(&format!("level(l), int2(0, 0)){suffix};"))
                    .count(),
                1
            );
            assert!(fast.contains(&format!("if (is_null_texture(t.tex)) return {ty}(0);")));
            assert_eq!(fast.matches(" = pf_ready_planned(").count(), 3);
            assert_eq!(fast.matches(" = pf_ready_grad_plane(").count(), 1);
            for op in [
                "pf_indexed_fault(",
                "discard_fragment();",
                "is_null_texture(",
                " = pf_ready_planned(",
                " = pf_ready_grad_plane(",
                " = pf_ready_shared_level(",
                "pf_ready_slot(",
            ] {
                assert_eq!(
                    fast.matches(op).count(),
                    previous.matches(op).count(),
                    "{op}"
                );
            }
            assert_eq!(fast.contains("return pf_midpoint("), line_blends);
            assert_eq!(fast.contains("return pf_between("), line_blends);
            let changes = after.optimizations.len();
            after
                .optimizations
                .retain(|x| x.pass != "prepared_channels");
            assert_eq!(after.optimizations.len() + 1, changes);
            after.msl = before.msl.clone();
            assert_eq!(after, before);
        }
    }
}

#[test]
fn checked_texture_value_is_taken_after_the_same_null_guard() {
    let rs = dual_sampler_layout();
    let opts = options();
    for (code, ty) in [
        (RED, "float"),
        (PAIR, "float2"),
        (TRIPLE, "float3"),
        (FILTERS, "float4"),
    ] {
        let req = CompileRequest::new(code, Some(&rs), &opts);
        let compile = |p| translate_with_passes(&req, p).unwrap();
        let enable = |p| Passes {
            prepared_handles: true,
            ..p
        };
        for off in [
            Passes {
                prepared_gradients: false,
                ..flags()
            },
            Passes {
                shared_line_samples: false,
                ..flags()
            },
        ] {
            assert_eq!(compile(off), compile(enable(off)));
        }
        for line_blends in [false, true] {
            let p = Passes {
                line_blends,
                prepared_channels: true,
                ..flags()
            };
            let old = compile(p);
            let mut new = compile(enable(p));
            let marker = "namespace pf_filtered {";
            let (base, prior) = old.msl.split_once(marker).unwrap();
            let (head, fast) = new.msl.split_once(marker).unwrap();
            assert_eq!(head, base);
            assert_eq!(fast.matches(&format!("{ty} pf_short_handle(")).count(), 1);
            assert!(fast.contains("float inputLod, float2 span, bool single, float last"));
            assert!(fast.contains("bool one = single;"));
            assert_eq!(
                fast.matches("pf_pos, fp.lod, fp.span, fp.taps == 1u, last)")
                    .count(),
                2
            );
            assert_eq!(
                fast.matches("texture2d<float, access::sample> pf_tex,")
                    .count(),
                1
            );
            assert_eq!(
                fast.matches("return pf_tex.sample(smp.state, uv,").count(),
                1
            );
            assert_eq!(
                fast.matches("return pf_short_handle(t.tex, smp,").count(),
                2
            );
            for token in [
                "is_null_texture(",
                "t.tex.get_num_mip_levels()",
                "pf_indexed_fault(",
                "as_type<float>(uint(smp.meta))",
                "discard_fragment();",
            ] {
                assert_eq!(
                    fast.matches(token).count(),
                    prior.matches(token).count(),
                    "{token}"
                );
            }
            for name in ["pf_ready_planned", "pf_ready_grad_plane"] {
                let part = fast.split_once(&format!("{ty} {name}(")).unwrap().1;
                let body = part.split_once("return pf_short_handle(").unwrap().0;
                let (guard, access) = body.split_once("t.tex.get_num_mip_levels()").unwrap();
                assert!(guard.contains(&format!("if (is_null_texture(t.tex)) return {ty}(0);")));
                assert!(!access.contains("is_null_texture("));
            }
            let n = new.optimizations.len();
            new.optimizations.retain(|o| o.pass != "prepared_handles");
            assert_eq!(new.optimizations.len() + 1, n);
            new.msl.clone_from(&old.msl);
            assert_eq!(new, old);
        }
    }
}

#[test]
#[ignore = "requires the offline Metal toolchain"]
fn offline_gradient_prefixes_keep_both_entries_and_the_preflight() {
    use crate::spirv_metal::{MetalTarget, MetalToolchain};
    let rs = dual_sampler_layout();
    let opts = options();
    for code in [RED, PAIR, TRIPLE] {
        let req = CompileRequest::new(code, Some(&rs), &opts);
        for line_blends in [false, true] {
            for prepared_handles in [false, true] {
                let output = translate_with_passes(
                    &req,
                    Passes {
                        prepared_channels: true,
                        prepared_handles,
                        line_blends,
                        ..flags()
                    },
                )
                .unwrap();
                assert!(output.msl.contains(if prepared_handles {
                    "pf_short_handle("
                } else {
                    "pf_short_color("
                }));
                for target in [
                    MetalTarget::macos(26, 0),
                    MetalTarget::macos(27, 0),
                    MetalTarget::ios(26, 0),
                ] {
                    let tools = MetalToolchain::discover(target).unwrap();
                    let bytes = tools.compile(&output.msl).unwrap();
                    let exports = crate::formats::metal_exports(&bytes).unwrap();
                    assert_eq!(exports.len(), 3);
                    assert_eq!(exports.get("paint"), Some(&1));
                    assert_eq!(exports.get("paint_pf_filtered_v1"), Some(&1));
                    assert_eq!(exports.get("paint_pf_filters_v1"), Some(&2));
                }
            }
        }
    }
}
