use super::*;

const VS: &[u8] = include_bytes!("../fixtures/indexed_draw.checked.dxil");
const UNSTABLE: &[u8] = include_bytes!("../fixtures/indexed_draw.unstable.dxil");
const MS: &[u8] = include_bytes!("../fixtures/indexed_draw.ms.dxil");
const PS: &[u8] = include_bytes!("../fixtures/indexed_draw.ps.dxil");
const FILTERED: &[u8] = include_bytes!("../fixtures/indexed_draw.filtered.dxil");
const REPEATED: &[u8] = include_bytes!("../fixtures/indexed_draw.repeated.dxil");
const TAIL: &[u8] = include_bytes!("../fixtures/indexed_draw.tail.dxil");

fn layout() -> std::sync::Arc<RootSignature> {
    root(vec![
        Param::Constants {
            shader_register: 0,
            register_space: 0,
            num_32bit_values: 4,
        },
        Param::DescriptorTable(vec![range(Class::Srv, 0, 1, 0)]),
        Param::DescriptorTable(vec![DescriptorRange {
            register_space: 2,
            ..range(Class::Srv, 0, 65, 2)
        }]),
        Param::DescriptorTable(vec![DescriptorRange {
            register_space: 1,
            ..range(Class::Srv, 0, 65, 1)
        }]),
        Param::DescriptorTable(vec![range(Class::Sampler, 0, 1, 0)]),
    ])
}

#[test]
fn only_repeatable_vertex_lookups_get_a_reporting_entry() {
    let rs = layout();
    let opts = CompileOptions::default();
    for passes in [Passes::NONE, Passes::default()] {
        for (bytes, expected) in [(VS, true), (UNSTABLE, false)] {
            let req = CompileRequest::new(bytes, Some(&rs), &opts);
            let t = translate_with_passes(&req, passes).unwrap();
            let a = t.access.iter().find(|a| a.space == 2).unwrap();
            assert!(a.index_value.is_some() && a.root_index.is_none());
            assert_eq!(a.guarded_raw, expected);
            assert_eq!(a.indexed_draw, expected.then_some(ShaderStage::Vertex));
            indexed::check_entry(ShaderStage::Vertex, &t.reflection.info, &t.access).unwrap();
            let check = indexed::draw::vertex_mesh_check_name(&t.reflection.function_name);
            assert_eq!(t.msl.contains(&check), expected);
            assert_eq!(t.msl.contains("[[mesh]] void pf_vertex_check"), expected);
            assert_eq!(t.msl.contains("out.set_primitive_count(0u)"), expected);
            assert!(!t.msl.contains("vertex void pf_vertex_check"));
            assert!(t.msl.contains("vertex PFOutput pf_vertex_main"));
        }
    }
}

#[test]
fn terminal_selection_retains_coordinates_without_electing_outputless_pairs() {
    let rs = layout();
    let opts = CompileOptions::default();
    let req = CompileRequest::new(TAIL, Some(&rs), &opts);
    for passes in [Passes::NONE, Passes::default()] {
        let t = translate_with_passes(&req, passes).unwrap();
        assert!(t.msl.contains("pf_output_lane = !quad_is_helper_thread()"));
        assert!(t.msl.contains("pf_output_lane = false; discard_fragment()"));
        assert!(t.msl.contains("quad_any(pf_pending)"));
        assert!(indexed::texture_range(&t.access).unwrap().unwrap().sampled);
    }
}

#[test]
fn checked_slots_cover_only_the_same_uninterrupted_handle() {
    let rs = layout();
    let opts = CompileOptions::default();
    let req = CompileRequest::new(REPEATED, Some(&rs), &opts);
    for base in [Passes::NONE, Passes::default()] {
        let lower = |reuse_texture_slots| {
            translate_with_passes(
                &req,
                Passes {
                    reuse_texture_slots,
                    ..base
                },
            )
            .unwrap()
        };
        let a = lower(false);
        let b = lower(true);
        assert_eq!(a.access, b.access);
        assert_eq!(a.fragment_gradients, b.fragment_gradients);
        let count = |msl: &str, pattern: &str| msl.matches(pattern).count();
        let lookups = "pf_indexed_slot(pf_textures,";
        assert_eq!(count(&a.msl, lookups), 5);
        assert_eq!(count(&b.msl, lookups), 3);
        assert_eq!(count(&a.msl, "quad_any(denied)"), 3);
        assert_eq!(count(&b.msl, "quad_any(denied)"), 1);
        for pat in ["!is_null_texture(", ".read(", ".get_width(", "dfdx("] {
            assert!(a.msl.contains(pat));
            assert_eq!(count(&a.msl, pat), count(&b.msl, pat), "{pat}");
        }
        assert_eq!(
            b.optimizations
                .iter()
                .filter(|c| c.pass == "reuse_texture_slots")
                .count(),
            2
        );
    }
    for bytes in [PS, TAIL, VS, MS] {
        let req = CompileRequest::new(bytes, Some(&rs), &opts);
        let t = translate_with_passes(
            &req,
            Passes {
                reuse_texture_slots: true,
                ..Passes::NONE
            },
        )
        .unwrap();
        assert!(t.optimizations.is_empty());
    }
}

#[test]
fn shared_plane_calls_keep_their_own_offsets_and_texture_checks() {
    let rs = layout();
    let opts = CompileOptions::default();
    let req = CompileRequest::new(FILTERED, Some(&rs), &opts);
    for passes in [Passes::NONE, Passes::default()] {
        let t = |share_filters| {
            translate_with_passes(
                &req,
                Passes {
                    share_filters,
                    ..passes
                },
            )
            .unwrap()
        };
        let a = t(false);
        let b = t(true);
        assert_eq!(a.access, b.access);
        assert_eq!(a.fragment_gradients, b.fragment_gradients);
        assert_eq!(
            b.optimizations
                .iter()
                .filter(|o| o.pass == "share_filters")
                .count(),
            4
        );
        for name in ["pf_plane_line", "pf_plane_level"] {
            assert!(!a.msl.contains(name));
            assert_eq!(b.msl.matches(&format!("float4 {name}(")).count(), 1);
            assert_eq!(b.msl.matches(&format!("= {name}(t.tex,")).count(), 2);
        }
        for needle in [
            "!is_null_texture(",
            "pf_indexed_slot(pf_textures,",
            "int2(1, 0)",
            "int2(-1, 0)",
            "gradient2d(",
        ] {
            assert!(a.msl.contains(needle), "{needle}");
            assert_eq!(
                a.msl.matches(needle).count(),
                b.msl.matches(needle).count(),
                "{needle}"
            );
        }
    }
}

#[cfg(target_os = "macos")]
#[test]
#[ignore = "requires the Xcode macOS and iPhoneOS Metal toolchains"]
fn offline_indexed_draw_libraries() {
    use crate::spirv_metal::{MetalTarget, MetalToolchain};
    let rs = layout();
    let opts = CompileOptions::default();
    for target in [
        MetalTarget::macos(26, 0),
        MetalTarget::macos(27, 0),
        MetalTarget::ios(26, 0),
    ] {
        let tools = MetalToolchain::discover(target).unwrap();
        for bytes in [MS, VS, PS, TAIL, REPEATED, FILTERED] {
            let req = CompileRequest::new(bytes, Some(&rs), &opts);
            for passes in [Passes::NONE, Passes::default()] {
                let t = translate_with_passes(&req, passes).unwrap();
                assert!(indexed::contract(&t.access).unwrap().is_some());
                let lib = tools
                    .compile(&t.msl)
                    .unwrap_or_else(|e| panic!("{target:?} {}: {e}", t.source_entry));
                assert!(lib.starts_with(b"MTLB"));
            }
        }
    }
}
