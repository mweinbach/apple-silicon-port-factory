use super::*;

mod distinct_mips;
mod constant_rows;
mod coordinate_clamps;
mod entry_words;
mod footprints;
mod fractions;
mod mip_extrema;
mod inert_channels;
mod linear_mips;
mod loop_defaults;
mod mip_pairs;
mod null_regions;
mod offsets;
mod packed_taps;
pub(super) mod prepared;
mod shared_outputs;
mod srv_bounds;
mod visibility;

const VS: &[u8] = include_bytes!("../fixtures/indexed_draw.checked.dxil");
const UNSTABLE: &[u8] = include_bytes!("../fixtures/indexed_draw.unstable.dxil");
const MS: &[u8] = include_bytes!("../fixtures/indexed_draw.ms.dxil");
const PS: &[u8] = include_bytes!("../fixtures/indexed_draw.ps.dxil");
const COORDINATES: &[u8] = include_bytes!("../fixtures/indexed_draw.coordinates.dxil");
const LINES: &[u8] = include_bytes!("../fixtures/indexed_draw.lines.dxil");
const LEVELS: &[u8] = include_bytes!("../fixtures/indexed_draw.levels.dxil");
const GRADIENTS: &[u8] = include_bytes!("../fixtures/indexed_draw.gradients.dxil");
const FILTERED: &[u8] = include_bytes!("../fixtures/indexed_draw.filtered.dxil");
const ITERATION: &[u8] = include_bytes!("../fixtures/indexed_draw.iteration.dxil");
const ROOTED: &[u8] = include_bytes!("../fixtures/indexed_draw.rooted.dxil");
const CLIPPED: &[u8] = include_bytes!("../fixtures/indexed_draw.clipped.dxil");
const WORDS_PS: &[u8] = include_bytes!("../fixtures/indexed_draw.words.dxil");
const UNPACK: &[u8] = include_bytes!("../fixtures/indexed_draw.unpack.dxil");
const FIELDS: &[u8] = include_bytes!("../fixtures/indexed_draw.fields.dxil");
const DEPENDENT: &[u8] = include_bytes!("../fixtures/indexed_draw.dependent.dxil");
const EDGES: &[u8] = include_bytes!("../fixtures/indexed_draw.edges.dxil");
const EXTENTS: &[u8] = include_bytes!("../fixtures/indexed_draw.extents.dxil");
const SEPARATE: &[u8] = include_bytes!("../fixtures/indexed_draw.separate.dxil");
const PARTIAL: &[u8] = include_bytes!("../fixtures/indexed_draw.partial.dxil");
const WRAP: &[u8] = include_bytes!("../fixtures/indexed_draw.wrap.dxil");
const STRIDE: &[u8] = include_bytes!("../fixtures/indexed_draw.stride.dxil");
const SECOND_SITE: &[u8] = include_bytes!("../fixtures/indexed_draw.secondsite.dxil");
const RESTART: &[u8] = include_bytes!("../fixtures/indexed_draw.restart.dxil");
const JOIN_ROWS: &[u8] = include_bytes!("../fixtures/indexed_draw.joinrows.dxil");
const SPLIT_ROWS: &[u8] = include_bytes!("../fixtures/indexed_draw.splitrows.dxil");
const CHANNELS: &[u8] = include_bytes!("../fixtures/indexed_draw.channels.dxil");
const DRIFTING: &[u8] = include_bytes!("../fixtures/indexed_draw.drifting.dxil");
const REPLACE_ONE: &[u8] = include_bytes!("../fixtures/indexed_draw.replaceone.dxil");
const MIXED: &[u8] = include_bytes!("../fixtures/indexed_draw.mixed.dxil");
const GROUPS: &[u8] = include_bytes!("../fixtures/indexed_draw.groups.dxil");
const PREFIX: &[u8] = include_bytes!("../fixtures/indexed_draw.prefix.dxil");
const RUNS: &[u8] = include_bytes!("../fixtures/indexed_draw.runs.dxil");
const REBASED: &[u8] = include_bytes!("../fixtures/indexed_draw.rebased.dxil");
const REPEATED: &[u8] = include_bytes!("../fixtures/indexed_draw.repeated.dxil");
const INDEPENDENT: &[u8] = include_bytes!("../fixtures/indexed_draw.independent.dxil");
const TAIL: &[u8] = include_bytes!("../fixtures/indexed_draw.tail.dxil");

fn layout() -> std::sync::Arc<RootSignature> {
    layout_with_srv(Param::DescriptorTable(vec![range(Class::Srv, 0, 1, 0)]))
}

fn layout_with_srv(srv: Param) -> std::sync::Arc<RootSignature> {
    layout_with_arguments(
        Param::Constants {
            shader_register: 0,
            register_space: 0,
            num_32bit_values: 4,
        },
        srv,
    )
}

fn cbv_layout() -> std::sync::Arc<RootSignature> {
    layout_with_arguments(
        Param::Descriptor(
            RootDescriptorKind::Cbv,
            RootDescriptor {
                shader_register: 0,
                register_space: 0,
                flags: 0,
            },
        ),
        Param::DescriptorTable(vec![range(Class::Srv, 0, 1, 0)]),
    )
}

fn layout_with_arguments(arguments: Param, srv: Param) -> std::sync::Arc<RootSignature> {
    root(vec![
        arguments,
        srv,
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
fn checked_dimensions_require_a_dominating_mip_zero_of_the_same_view() {
    let opts = CompileOptions::default();
    let rs = layout();
    for base in [Passes::NONE, Passes::default()] {
        let lower = |bytes: &[u8], reuse_texture_slots, mip_extents| {
            translate_with_passes(
                &CompileRequest::new(bytes, Some(&rs), &opts),
                Passes {
                    reuse_texture_slots,
                    mip_extents,
                    ..base
                },
            )
            .unwrap()
        };
        let a = lower(EXTENTS, true, false);
        let mut b = lower(EXTENTS, true, true);
        // The same DXIL reads the requested mip through a CBV between
        // the queries. Only the inline root-constant layout is transparent.
        let cbv = cbv_layout();
        let pointer = translate_with_passes(
            &CompileRequest::new(EXTENTS, Some(&cbv), &opts),
            Passes {
                reuse_texture_slots: true,
                mip_extents: true,
                ..base
            },
        )
        .unwrap();
        assert!(!pointer
            .optimizations
            .iter()
            .any(|o| o.pass == "mip_extents"));
        assert_eq!(pointer.msl.matches("get_num_mip_levels()").count(), 3);
        for unchanged in [&a, &pointer] {
            assert_eq!(unchanged.msl.matches("if (mip < ").count(), 3);
        }
        assert!(!b.msl.contains("if (mip < "));
        assert_eq!(
            b.msl
                .matches("uint2 base = uint2(t.tex.get_width(), t.tex.get_height());")
                .count(),
            1
        );
        assert!(b.msl.contains("select(uint2(0u), base, bool2("));
        assert_eq!(a.access, b.access);
        assert_eq!(a.fragment_gradients, b.fragment_gradients);
        for op in [
            "get_num_mip_levels()",
            "get_width(",
            "get_height(",
            "!is_null_texture(",
        ] {
            assert_eq!(a.msl.matches(op).count(), 3, "{op}");
            assert_eq!(b.msl.matches(op).count(), 1, "{op}");
        }
        for op in [texture_lookup(&a), "pf_indexed_fault("] {
            assert_eq!(a.msl.matches(op).count(), b.msl.matches(op).count(), "{op}");
        }
        assert_eq!(b.msl.matches(" >> min(mip, 31u)").count(), 2);
        assert_eq!(
            b.msl
                .matches("select(uint2(0u), extent, bool2(mip < ")
                .count(),
            2
        );
        assert_eq!(
            b.optimizations
                .iter()
                .filter(|o| o.pass == "mip_extents")
                .count(),
            2
        );
        b.optimizations.retain(|o| o.pass != "mip_extents");
        assert_eq!(a.optimizations, b.optimizations);
        for (code, reuse) in [
            (PARTIAL, true),
            (SEPARATE, true),
            (EXTENTS, false),
            (MS, true),
            (VS, true),
        ] {
            let before = lower(code, reuse, false);
            let after = lower(code, reuse, true);
            assert_eq!(before.msl, after.msl);
            assert_eq!(before.optimizations, after.optimizations);
        }
    }
}

fn texture_lookup(t: &Translation) -> &'static str {
    let by_directory = "pf_indexed_slot(pf_textures,";
    let by_page = "pf_indexed_slot(pf_pages,";
    if t.optimizations.iter().any(|o| o.pass == "predicated_pages") {
        assert!(!t.msl.contains(by_directory));
        by_page
    } else {
        assert!(!t.msl.contains(by_page));
        by_directory
    }
}

#[test]
fn reuse_only_a_single_invariant_level_at_the_loop_header() {
    let rs = layout();
    let opts = CompileOptions::default();
    for base in [Passes::NONE, Passes::default()] {
        let lower = |blob: &[u8], repeat_levels| {
            translate_with_passes(
                &CompileRequest::new(blob, Some(&rs), &opts),
                Passes {
                    repeat_levels,
                    ..base
                },
            )
            .unwrap()
        };
        for blob in [WRAP, CHANNELS, RESTART] {
            let a = lower(blob, false);
            let mut b = lower(blob, true);
            assert_eq!(b.msl.matches("// new sample run").count(), 1);
            assert!(b.msl.contains("& 3u) == 3u"));
            assert_eq!(
                b.optimizations
                    .iter()
                    .filter(|o| o.pass == "repeat_levels")
                    .count(),
                1
            );
            for expr in ["pf_indexed_fault(", "is_null_texture(t.tex)", ".sample("] {
                let n = a.msl.matches(expr).count();
                assert!(n != 0);
                assert_eq!(b.msl.matches(expr).count(), n);
            }
            b.msl = a.msl.clone();
            b.optimizations.retain(|o| o.pass != "repeat_levels");
            assert_eq!(b, a);
        }
        for blob in [DRIFTING, STRIDE, SECOND_SITE, LEVELS] {
            assert_eq!(lower(blob, false), lower(blob, true));
        }
    }
}

#[test]
fn channel_vectors_require_four_unaliased_sample_components() {
    let rs = layout();
    let opts = CompileOptions::default();
    for base in [Passes::NONE, Passes::default()] {
        let lower = |bytes: &[u8], channel_vectors| {
            translate_with_passes(
                &CompileRequest::new(bytes, Some(&rs), &opts),
                Passes {
                    channel_vectors,
                    ..base
                },
            )
            .unwrap()
        };
        for blob in [CHANNELS, DRIFTING] {
            let a = lower(blob, false);
            let mut b = lower(blob, true);
            assert!(a.msl.contains("uint pf_mem"));
            assert!(!b.msl.contains("pf_mem"));
            assert!(b.msl.contains("]; // sampled channel"));
            assert_eq!(
                b.optimizations
                    .iter()
                    .filter(|o| o.pass == "channel_vectors")
                    .count(),
                1
            );
            for expr in ["pf_indexed_fault(", "is_null_texture(t.tex)", ".sample("] {
                let n = a.msl.matches(expr).count();
                assert!(n != 0);
                assert_eq!(b.msl.matches(expr).count(), n);
            }
            b.msl = a.msl.clone();
            b.optimizations.retain(|o| o.pass != "channel_vectors");
            assert_eq!(b, a);
        }
        for blob in [REPLACE_ONE, LEVELS] {
            assert_eq!(lower(blob, false), lower(blob, true));
        }
    }
}

#[test]
fn page_groups_follow_program_order_and_require_a_common_interval() {
    let rs = layout();
    let opts = CompileOptions::default();
    for base in [Passes::NONE, Passes::default()] {
        let lower = |code: &[u8], share_pages, group_page_slots| {
            translate_with_passes(
                &CompileRequest::new(code, Some(&rs), &opts),
                Passes {
                    share_texture_base: true,
                    predicated_pages: true,
                    share_pages,
                    group_page_slots,
                    page_prefixes: false,
                    early_page_rank: false,
                    ..base
                },
            )
            .unwrap()
        };
        let a = lower(GROUPS, true, false);
        let mut b = lower(GROUPS, true, true);
        assert_eq!(a.msl.matches("if (denied)").count(), 6);
        assert_eq!(b.msl.matches("if (missing != 0u)").count(), 1);
        assert_eq!(b.msl.matches("uint missing = 30u").count(), 1);
        assert!(b.msl.contains("available, fits)"));
        assert!(b.msl.contains(" | 1u) - pf_texture_base) & 31u)) << 1u;"));
        let positions = [2, 4, 1, 3].map(|bit| {
            b.msl
                .find(&format!("suffix = select(suffix, {bit}u,"))
                .unwrap()
        });
        assert!(positions.windows(2).all(|p| p[0] < p[1]));
        assert_eq!(b.msl.matches("pf_texture_slot = pf_checked").count(), 2);
        assert_eq!(
            b.msl.matches(" = *p;").count(),
            a.msl.matches(" = *p;").count()
        );
        for marker in ["is_null_texture(t.tex)", ".read("] {
            let count = a.msl.matches(marker).count();
            assert!(count >= 6);
            assert_eq!(count, b.msl.matches(marker).count());
        }
        assert_eq!(
            b.optimizations
                .iter()
                .filter(|o| o.pass == "group_page_slots")
                .count(),
            3
        );
        assert_eq!(
            b.optimizations
                .iter()
                .filter(|o| o.pass == "restore_checked_slot")
                .count(),
            2
        );
        b.msl = a.msl.clone();
        b.optimizations
            .retain(|o| !matches!(o.pass, "group_page_slots" | "restore_checked_slot"));
        assert_eq!(a, b);
        let join = lower(JOIN_ROWS, true, true);
        assert_eq!(join.msl.matches("pf_texture_slot = pf_checked").count(), 2);
        assert_eq!(join.msl.matches("if (missing != 0u)").count(), 1);
        assert_eq!(join.msl.matches("if (denied)").count(), 1);
        let split = lower(SPLIT_ROWS, true, true);
        assert!(!split.msl.contains("pf_checked"));
        assert_eq!(split.msl.matches("if (missing != 0u)").count(), 3);
        let c = lower(MIXED, true, true);
        assert!(c
            .msl
            .contains("static __attribute__((noinline)) void pf_indexed_fault("));
        assert_eq!(c.msl.matches("uint missing = 10u").count(), 1);
        assert_eq!(c.msl.matches("pf_texture_slot = pf_checked").count(), 2);
        // One new request interleaved with two previously checked
        // rows must retain the original conditional range and hole test.
        assert_eq!(c.msl.matches("if (denied)").count(), 1);
        assert_eq!(c.msl.matches("is_null_texture(t.tex)").count(), 5);
        // The final partial page admits suffix 0 but not 3. A derivative
        // through the reads requires the original helper-lane votes.
        for (bytes, pages) in [
            (RUNS, true),
            (PREFIX, true),
            (REBASED, true),
            (GROUPS, false),
        ] {
            assert_eq!(lower(bytes, pages, true), lower(bytes, pages, false));
        }
    }
}

#[test]
fn aligned_page_prefixes_preserve_each_rank_fault_and_restore() {
    let rs = layout();
    let opts = CompileOptions::default();
    for base in [Passes::NONE, Passes::default()] {
        for (group_page_slots, early_page_rank) in [(false, false), (true, false), (true, true)] {
            let lower = |code: &[u8], share_pages, page_prefixes| {
                translate_with_passes(
                    &CompileRequest::new(code, Some(&rs), &opts),
                    Passes {
                        share_texture_base: true,
                        predicated_pages: true,
                        fragment_tail: true,
                        share_pages,
                        page_prefixes,
                        group_page_slots,
                        early_page_rank,
                        ..base
                    },
                )
                .unwrap()
            };
            for code in [RUNS, GROUPS, JOIN_ROWS, SPLIT_ROWS, MIXED] {
                let a = lower(code, true, false);
                let mut b = lower(code, true, true);
                let n = b.msl.matches(" = *p;").count();
                let anchors = b.msl.matches("uint anchor = ").count();
                assert!(anchors > 0 && anchors <= n);
                assert_eq!(b.msl.matches("PFIndexedPage pf_page").count(), anchors);
                assert_eq!(
                    b.msl.matches("uint offset = anchor & 31u;").count(),
                    anchors
                );
                assert_eq!(
                    b.msl.matches(" & ((1u << offset) - 1u)) : anchor;").count(),
                    anchors
                );
                let ranks = b
                    .msl
                    .matches("ulong(slot) + (pf_indirect ? 0ul : pf_record_start)")
                    .count();
                assert_eq!(ranks, a.msl.matches("ulong pf_index = empty ?").count());
                assert!(ranks >= 2);
                for op in [
                    "pf_indexed_fault(",
                    "discard_fragment();",
                    "if (denied)",
                    " = *p;",
                    "if (missing != 0u)",
                    "pf_texture_slot = pf_checked",
                    "suffix = select(",
                    "is_null_texture(",
                    ".read(",
                    "bool empty =",
                    "bool present =",
                    "missing == 0u ? pf_records + 3ul * pf_index : pf_records;",
                ] {
                    assert_eq!(a.msl.matches(op).count(), b.msl.matches(op).count(), "{op}");
                }
                if code == GROUPS {
                    for bit in [2, 4, 8, 16] {
                        assert!(b.msl.contains(&format!("uint bit = {bit}u;")));
                    }
                    assert!(b.msl.contains(".mask >> offset) << 1u;"));
                    assert!(b.msl.contains(".nulls >> offset) << 1u;"));
                    if group_page_slots {
                        assert!(b.msl.contains("uint available = pf_page"));
                        assert!(b
                            .msl
                            .contains("uint missing = 30u & ~select(0u, available, fits);"));
                    }
                }
                let old = b.optimizations.len();
                b.optimizations.retain(|o| o.pass != "page_prefixes");
                assert_eq!(old - b.optimizations.len(), anchors);
                b.msl = a.msl.clone();
                assert_eq!(a, b);
            }
            for code in [PREFIX, REBASED, REPEATED, ITERATION] {
                assert_eq!(lower(code, true, false), lower(code, true, true));
            }
            assert_eq!(lower(GROUPS, false, false), lower(GROUPS, false, true));
        }
    }
}

#[test]
fn early_page_rank_keeps_the_fault_ahead_of_every_lookup() {
    let rs = layout();
    let opts = CompileOptions::default();
    for base in [Passes::NONE, Passes::default()] {
        let lower = |bytes: &[u8], group_page_slots, early_page_rank| {
            translate_with_passes(
                &CompileRequest::new(bytes, Some(&rs), &opts),
                Passes {
                    share_texture_base: true,
                    predicated_pages: true,
                    share_pages: true,
                    group_page_slots,
                    early_page_rank,
                    ..base
                },
            )
            .unwrap()
        };
        for (shader, count) in [(GROUPS, 1), (JOIN_ROWS, 1), (SPLIT_ROWS, 3), (MIXED, 1)] {
            let mut a = lower(shader, true, false);
            let mut b = lower(shader, true, true);
            let guard = "if (missing != 0u)";
            let rank = "missing == 0u ? pf_records + 3ul * pf_index : pf_records;";
            assert!(!a.msl.contains(rank));
            assert_eq!(b.msl.matches(rank).count(), count);
            assert_eq!(b.msl.matches(guard).count(), count);
            for group in b.msl.split("uint missing = ").skip(1) {
                let (issued, rest) = group.split_once(guard).unwrap();
                assert!(issued.contains(rank));
                assert_eq!(issued.matches("popcount(").count(), 1);
                assert!(!issued.contains("->"));
                assert!(!issued.contains("pf_texture_slot["));
                assert!(!issued.contains(".tex"));
                let fault = rest.find("pf_indexed_fault(").unwrap();
                let stop = rest.find("discard_fragment(); return {};").unwrap();
                assert!(fault < stop);
                assert!(stop < rest.find("is_null_texture(").unwrap());
            }
            for op in [
                "pf_indexed_fault(",
                "discard_fragment();",
                "popcount(",
                " = *p;",
                "is_null_texture(",
                ".read(",
                "pf_checked",
                "suffix = select(",
            ] {
                assert_eq!(a.msl.matches(op).count(), b.msl.matches(op).count(), "{op}");
            }
            let n = b.optimizations.len();
            b.optimizations.retain(|o| o.pass != "early_page_rank");
            assert_eq!(n - b.optimizations.len(), count);
            b.msl.clear();
            a.msl.clear();
            assert_eq!(a, b);
            assert_eq!(lower(shader, false, false), lower(shader, false, true));
        }
        for bytes in [RUNS, PREFIX, REBASED] {
            assert_eq!(lower(bytes, true, false), lower(bytes, true, true));
        }
    }
}

#[test]
fn shifted_register_runs_keep_every_slot_check_and_failure() {
    let rs = layout();
    let opts = CompileOptions::default();
    for base in [Passes::NONE, Passes::default()] {
        let lower = |code: &[u8], fragment_tail, predicated_pages, share_pages| {
            translate_with_passes(
                &CompileRequest::new(code, Some(&rs), &opts),
                Passes {
                    share_texture_base: true,
                    predicated_pages,
                    share_pages,
                    page_prefixes: false,
                    group_page_slots: false,
                    fragment_tail,
                    ..base
                },
            )
            .unwrap()
        };
        let a = lower(RUNS, true, true, false);
        // An acyclic suffix uses the same per-lane boundary even if the
        // optional structured tail transformation does not run.
        assert_eq!(
            lower(RUNS, false, true, true),
            lower(RUNS, true, true, true)
        );
        let mut b = lower(RUNS, true, true, true);
        assert_eq!(a.msl.matches("pf_indexed_slot(pf_pages,").count(), 5);
        assert_eq!(b.msl.matches("pf_indexed_slot(pf_pages,").count(), 1);
        assert_eq!(b.msl.matches("PFIndexedPage pf_page").count(), 1);
        assert_eq!(
            b.msl.matches(" = *p;").count(),
            a.msl.matches(" = *p;").count() + 1
        );
        assert_eq!(b.msl.matches("denied = !(fits & present);").count(), 4);
        for marker in [
            "bool fits =",
            "if (!denied) pf_texture_slot",
            "pf_indexed_fault(",
            "is_null_texture(",
        ] {
            assert_eq!(a.msl.matches(marker).count(), b.msl.matches(marker).count());
        }
        assert_eq!(
            b.optimizations
                .iter()
                .filter(|o| o.pass == "share_pages")
                .count(),
            3
        );
        b.msl = a.msl.clone();
        b.optimizations.retain(|o| o.pass != "share_pages");
        assert_eq!(a, b);
        // The derivative prefix must use the original helper votes. A
        // repeated index alone, or a rebased index without the required
        // alignment, cannot start a shared page.
        for (code, tail, page) in [
            (RUNS, true, false),
            (REBASED, true, true),
            (REPEATED, true, true),
            (ITERATION, true, true),
        ] {
            assert_eq!(
                lower(code, tail, page, false),
                lower(code, tail, page, true)
            );
        }
    }
}

#[test]
fn conditional_page_addresses_keep_the_full_page_contract() {
    let rs = layout();
    let opts = CompileOptions::default();
    for shared in [false, true] {
        for grouped in [false, true] {
            let lower = |bytes: &[u8], predicated_pages, conditional_page_address| {
                translate_with_passes(
                    &CompileRequest::new(bytes, Some(&rs), &opts),
                    Passes {
                        share_texture_base: true,
                        predicated_pages,
                        conditional_page_address,
                        share_pages: shared,
                        group_page_slots: grouped,
                        page_prefixes: grouped,
                        ..Passes::NONE
                    },
                )
                .unwrap()
            };
            for code in [GROUPS, REBASED, REPEATED, ITERATION, EDGES] {
                assert_eq!(lower(code, false, false), lower(code, false, true));
                let control = lower(code, true, false);
                let mut candidate = lower(code, true, true);
                let mut expected = String::new();
                let mut guarded = 0;
                // Reconstruct precisely the changed address expressions. Comparing
                // everything else also checks fault order, rank, nulls and restores.
                let mut lines = control.msl.split_inclusive('\n');
                while let Some(line) = lines.next() {
                    let Some(index) = line.trim().strip_prefix("uint k = select(0u, ") else {
                        expected.push_str(line);
                        continue;
                    };
                    let index = index.strip_suffix(", lookup);").unwrap();
                    let pointer = lines.next().unwrap();
                    assert!(pointer.contains(" + k : &pf_dense_page;"));
                    expected.push_str(&pointer.replace(" + k :", &format!(" + ({index}) :")));
                    guarded += 1;
                }
                assert!(guarded >= 1);
                if shared && code == GROUPS {
                    assert!(guarded >= 2);
                }
                assert_eq!(candidate.msl, expected);
                assert_eq!(
                    candidate
                        .optimizations
                        .iter()
                        .filter(|o| o.pass == "conditional_page_address")
                        .count(),
                    1
                );
                candidate
                    .optimizations
                    .retain(|o| o.pass != "conditional_page_address");
                candidate.msl.clone_from(&control.msl);
                assert_eq!(candidate, control);
            }
            for code in [MS, VS, TAIL] {
                assert_eq!(lower(code, true, false), lower(code, true, true));
            }
        }
    }
}

#[test]
fn predicated_pages_keep_checked_selectors_and_fault_sites() {
    let rs = layout();
    let opts = CompileOptions::default();
    for base in [Passes::NONE, Passes::default()] {
        let lower = |bytes: &[u8], share_texture_base, predicated_pages| {
            translate_with_passes(
                &CompileRequest::new(bytes, Some(&rs), &opts),
                Passes {
                    share_texture_base,
                    predicated_pages,
                    conditional_page_address: false,
                    directory_loads: false,
                    ..base
                },
            )
            .unwrap()
        };
        for code in [REBASED, REPEATED, ITERATION, EDGES, GRADIENTS] {
            assert_eq!(lower(code, false, false), lower(code, false, true));
            let a = lower(code, true, false);
            let mut b = lower(code, true, true);
            let calls = |t: &Translation| {
                t.msl
                    .split(texture_lookup(t))
                    .skip(1)
                    .map(|access| access.split_once(',').unwrap().0.trim().to_owned())
                    .collect::<Vec<_>>()
            };
            let sites = calls(&a);
            if code == GRADIENTS {
                // Four samples of the same handle leave exactly one check
                // after reuse. Neither table optimization should then run.
                if base.reuse_texture_slots {
                    assert_eq!(sites.len(), 1);
                    assert_eq!(
                        a.optimizations
                            .iter()
                            .filter(|o| o.pass == "reuse_texture_slots")
                            .count(),
                        3
                    );
                    assert_eq!(a, lower(code, false, false));
                    assert_eq!(a, b);
                    continue;
                }
                assert_eq!(sites.len(), 4);
            }
            assert!(sites.len() >= 2);
            assert_eq!(sites, calls(&b));
            assert!(b
                .msl
                .contains("pf_indirect ? pf_textures->pages : &pf_dense_page"));
            assert!(b.msl.contains("select(0u, i >> 5, lookup)"));
            assert!(b.msl.contains("lookup ? pages + k : &pf_dense_page"));
            assert!(b.msl.contains("return fits & present;"));
            assert!(b
                .msl
                .contains("record = empty ? 0ul : (indirect ? ulong(slot) : start + ulong(i))"));
            assert_eq!(
                b.msl
                    .matches("if (!denied) pf_texture_slot = pf_records +")
                    .count(),
                sites.len()
            );
            for token in [
                "bool fits =",
                "pf_indexed_fault(",
                "pf_order =",
                "quad_ballot(",
                "discard_fragment()",
                "!is_null_texture(",
                "t.tex.read(",
            ] {
                let lines = |t: &Translation| {
                    t.msl
                        .lines()
                        .filter(|l| l.contains(token))
                        .map(|l| l.trim().to_owned())
                        .collect::<Vec<_>>()
                };
                assert_eq!(lines(&a), lines(&b), "{token}");
            }
            assert_eq!(
                b.optimizations
                    .iter()
                    .filter(|o| o.pass == "predicated_pages")
                    .count(),
                1
            );
            b.optimizations.retain(|o| o.pass != "predicated_pages");
            b.msl.clone_from(&a.msl);
            assert_eq!(a, b);
        }
        for bytes in [MS, VS, TAIL] {
            assert_eq!(lower(bytes, true, false), lower(bytes, true, true));
        }
    }
}

#[test]
fn directory_fields_share_one_tag_test_without_moving_a_lookup() {
    let rs = layout();
    let opts = CompileOptions::default();
    for base in [Passes::NONE, Passes::default()] {
        let lower = |bytes: &[u8], predicated_pages, directory_loads| {
            translate_with_passes(
                &CompileRequest::new(bytes, Some(&rs), &opts),
                Passes {
                    share_texture_base: true,
                    predicated_pages,
                    directory_loads,
                    directory_owner: false,
                    ..base
                },
            )
            .unwrap()
        };
        for code in [REBASED, REPEATED, ITERATION, EDGES, GROUPS] {
            assert_eq!(lower(code, false, false), lower(code, false, true));
            let a = lower(code, true, false);
            let mut b = lower(code, true, true);
            let (start, tail) = b.msl.rsplit_once(" : &pf_dense_page;\n").unwrap();
            assert_eq!(a.msl.rsplit_once(" : &pf_dense_page;\n").unwrap().1, tail);
            assert!(start.contains("constant PFIndexedDispatch* pf_textures = nullptr;"));
            assert!(start.contains("constant PFIndexedPage* pf_directory = nullptr;"));
            assert!(start.contains("constant ulong* pf_views = nullptr;"));
            let (_, tagged) = start.split_once("if ((pf_tag & 7ul) == 5ul) {").unwrap();
            assert_eq!(
                start
                    .split_once("  constant PFIndexedDispatch* pf_textures")
                    .unwrap()
                    .0,
                a.msl
                    .split_once("  constant PFIndexedDispatch* pf_dirs")
                    .unwrap()
                    .0
            );
            let (tagged, common) = tagged.split_once("\n  }\n").unwrap();
            assert!(tagged.contains("pf_tag - 5ul) + 3;"));
            assert!(tagged.contains("root = pf_textures->original;"));
            assert!(tagged.contains("pf_directory = pf_textures->pages;"));
            assert!(tagged.contains("pf_views = pf_textures->views;"));
            assert!(!common.contains("pf_textures->"));
            assert!(common.contains("pf_indirect = pf_directory != nullptr;"));
            assert!(common.contains("pf_records = pf_indirect ? pf_views : pf_dense;"));
            assert!(common.contains("pf_pages = pf_indirect ? pf_directory"));
            assert_eq!(common.matches("->slots").count(), 1);
            assert!(!common.contains("pf_records +"));
            if code == REBASED {
                assert!(common.contains("pf_texture_base = 13u;"));
                assert!(common.contains("pf_record_start = 14ul;"));
            }
            assert_eq!(
                b.optimizations
                    .iter()
                    .filter(|o| o.pass == "directory_loads")
                    .count(),
                1
            );
            b.optimizations.retain(|o| o.pass != "directory_loads");
            b.msl.clone_from(&a.msl);
            assert_eq!(a, b);
        }
        // A guarded raw lookup takes precedence over the texture directory.
        let mixed = lower(PS, true, true);
        assert!(mixed.access.iter().any(|a| a.guarded_raw));
        assert!(mixed.access.iter().any(|a| a.guarded_texture));
        for code in [PS, TAIL, MS, VS] {
            assert_eq!(lower(code, true, false), lower(code, true, true));
        }
    }
}

#[test]
fn selecting_the_directory_keeps_dense_roots_and_fault_reporting_separate() {
    let rs = layout();
    let opts = CompileOptions::default();
    for base in [Passes::NONE, Passes::default()] {
        let lower = |code: &[u8], directory_loads, directory_owner| {
            translate_with_passes(
                &CompileRequest::new(code, Some(&rs), &opts),
                Passes {
                    share_texture_base: true,
                    predicated_pages: true,
                    directory_loads,
                    directory_owner,
                    ..base
                },
            )
            .unwrap()
        };
        for code in [PS, MS, TAIL, VS] {
            assert_eq!(lower(code, true, true), lower(code, true, false));
        }
        for code in [REBASED, REPEATED, ITERATION, EDGES, GROUPS] {
            assert_eq!(lower(code, false, true), lower(code, false, false));
            let a = lower(code, true, false);
            let mut b = lower(code, true, true);
            let split = "  const uint pf_texture_base = ";
            let (start, tail) = b.msl.split_once(split).unwrap();
            assert_eq!(tail, a.msl.split_once(split).unwrap().1);
            assert_eq!(start.matches("pf_plain").count(), 2);
            assert!(start.contains("pf_plain = {0ul, nullptr, nullptr, nullptr, nullptr}"));
            assert!(start.contains("pf_tagged = (pf_tag & 7ul) == 5ul"));
            assert!(start.contains("pf_owner = pf_tagged ?"));
            assert!(start.contains("pf_tag - 5ul) + 3 : &pf_plain;"));
            assert!(start.contains("pf_textures = pf_tagged ? pf_owner : nullptr;"));
            assert!(start.contains("pf_original = pf_owner->original;"));
            assert!(start.contains("pf_directory = pf_owner->pages;"));
            assert!(start.contains("pf_views = pf_owner->views;"));
            assert!(start.contains("root = pf_tagged ? pf_original : root;"));
            assert!(!tail.contains("pf_owner"));
            assert!(!tail.contains("pf_plain"));
            assert!(tail.contains("pf_indirect = pf_directory != nullptr;"));
            let n = b.optimizations.len();
            b.optimizations.retain(|o| o.pass != "directory_owner");
            assert_eq!(n - b.optimizations.len(), 1);
            b.msl.clone_from(&a.msl);
            assert_eq!(a, b);
        }
    }
}

#[test]
fn repeated_pixel_lookups_share_only_the_record_base() {
    let rs = layout();
    let opts = CompileOptions::default();
    for base in [Passes::NONE, Passes::default()] {
        let lower = |bytes: &[u8], share_texture_base| {
            translate_with_passes(
                &CompileRequest::new(bytes, Some(&rs), &opts),
                Passes {
                    share_texture_base,
                    predicated_pages: false,
                    ..base
                },
            )
            .unwrap()
        };
        for bytes in [REBASED, REPEATED, ITERATION] {
            let a = lower(bytes, false);
            let mut b = lower(bytes, true);
            assert!(!a.msl.contains("pf_records"));
            assert_eq!(b.msl.matches("pf_textures->pages != nullptr").count(), 1);
            assert_eq!(b.msl.matches("constant ulong* pf_records =").count(), 1);
            let lookup = "pf_indexed_slot(pf_textures,";
            let count = a.msl.matches(lookup).count();
            assert!(count >= 2);
            for pattern in [
                "if (fits && pf_indirect)",
                "if (!denied) pf_texture_slot = pf_records +",
                "pf_index = empty ? 0ul : ulong(slot)",
                lookup,
            ] {
                assert_eq!(b.msl.matches(pattern).count(), count, "{pattern}");
            }
            for pattern in [
                "pf_indexed_fault(",
                "quad_any(",
                "!is_null_texture(",
                ".read(",
                "dfdx(",
            ] {
                assert_eq!(
                    a.msl.matches(pattern).count(),
                    b.msl.matches(pattern).count(),
                    "{pattern}"
                );
            }
            if bytes == REBASED {
                assert_eq!(count, 2);
                assert!(b.msl.contains("pf_texture_base = 13u;"));
                assert!(b.msl.contains("pf_record_start = 14ul;"));
                assert_eq!(b.msl.matches(" - 13u) < 52u;").count(), 2);
            }
            b.optimizations.retain(|o| o.pass != "share_texture_base");
            assert_eq!(a.optimizations, b.optimizations);
            assert_eq!(a.access, b.access);
            assert_eq!(a.fragment_gradients, b.fragment_gradients);
        }
        for bytes in [MS, VS, TAIL] {
            let t = lower(bytes, true);
            assert_eq!(t.msl, lower(bytes, false).msl);
            assert!(!t.msl.contains("pf_records"));
        }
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
                    group_texture_loads: false,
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
        let lookups = texture_lookup(&a);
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
fn a_lengthless_root_srv_keeps_the_original_vote_positions() {
    let table = layout();
    let pointer = layout_with_srv(Param::Descriptor(
        RootDescriptorKind::Srv,
        RootDescriptor {
            shader_register: 0,
            register_space: 0,
            flags: 0,
        },
    ));
    let opts = CompileOptions::default();
    let passes = Passes {
        quad_read_loops: true,
        ..Passes::NONE
    };
    let bounded =
        translate_with_passes(&CompileRequest::new(ROOTED, Some(&table), &opts), passes).unwrap();
    assert!(bounded.msl.contains("quad_min(pf_order)"));
    let req = CompileRequest::new(ROOTED, Some(&pointer), &opts);
    let ordinary = translate_with_passes(&req, Passes::NONE).unwrap();
    let guarded = translate_with_passes(&req, passes).unwrap();
    assert_eq!(ordinary.msl, guarded.msl);
    assert_eq!(guarded.msl.matches("if (quad_any(denied))").count(), 2);
}

#[test]
fn parallel_latch_preserves_quad_faults_and_the_ordinary_schedule() {
    let rs = layout();
    let opts = CompileOptions::default();
    for iteration_vote in [false, true] {
        let translate = |bytes: &[u8], quad_read_loops, latch_copies| {
            translate_with_passes(
                &CompileRequest::new(bytes, Some(&rs), &opts),
                Passes {
                    quad_read_loops,
                    iteration_vote,
                    direct_phi_edges: true,
                    latch_copies,
                    ..Passes::NONE
                },
            )
            .unwrap()
        };
        // A zero-trip bypass supplies the other incoming edge of the
        // result phi. DXC leaves an empty jump on the loop exit.
        let paired = null_regions::LOOP;
        let a = translate(paired, true, false);
        let mut b = translate(paired, true, true);
        assert!(b.msl.contains("// parallel quad latch"));
        assert_eq!(b.msl.matches("if (!pf_again) block_id = ").count(), 1);
        for word in [
            texture_lookup(&a),
            ".read(",
            "pf_indexed_fault(",
            "pf_order = ",
            "quad_min(",
            "quad_ballot(",
            "quad_broadcast(",
            "dfdx(",
        ] {
            assert_eq!(
                a.msl.matches(word).count(),
                b.msl.matches(word).count(),
                "{word}"
            );
        }
        assert_eq!(
            b.optimizations
                .iter()
                .filter(|v| v.pass == "latch_copies")
                .count(),
            1
        );
        b.msl = a.msl.clone();
        b.optimizations.retain(|v| v.pass != "latch_copies");
        assert_eq!(a, b);
        assert_eq!(
            translate(paired, false, false),
            translate(paired, false, true)
        );
        // At least one iteration is required here. Only the back edge
        // makes copies, so there is no redundant exit transfer to remove.
        assert_eq!(
            translate(ITERATION, true, false),
            translate(ITERATION, true, true)
        );
        assert_eq!(
            translate(ITERATION, false, false),
            translate(ITERATION, false, true)
        );
        assert_eq!(
            translate(CLIPPED, true, false),
            translate(CLIPPED, true, true)
        );
    }
}

#[test]
fn iteration_vote_requires_an_independent_quad_loop() {
    let rs = layout();
    let opts = CompileOptions::default();
    for base in [Passes::NONE, Passes::default()] {
        let lower = |code: &[u8], quad_read_loops, iteration_vote| {
            translate_with_passes(
                &CompileRequest::new(code, Some(&rs), &opts),
                Passes {
                    quad_read_loops,
                    iteration_vote,
                    ..base
                },
            )
            .unwrap()
        };
        let a = lower(ITERATION, true, false);
        let mut b = lower(ITERATION, true, true);
        assert!(!b.msl.contains("quad_any(pf_order"));
        assert!(!b.msl.contains("while (quad_any(block_id"));
        assert_eq!(
            b.msl
                .matches("quad_min(min(pf_order, select(~0u, ~1u, block_id == ")
                .count(),
            1
        );
        let mut pos = 0;
        for word in [
            "pf_order = 0u;",
            "pf_order = 1u;",
            "const uint first = quad_min(",
            "if (first == ~1u) continue;",
            "if (first == ~0u) break;",
            "quad_ballot(pf_order == first)",
            "quad_broadcast(pf_failed, bad)",
            "dfdx(",
        ] {
            pos += b.msl[pos..].find(word).unwrap() + word.len();
        }
        for word in [
            texture_lookup(&a),
            "!is_null_texture(",
            ".read(",
            "pf_indexed_fault(",
            "dfdx(",
        ] {
            assert_eq!(
                a.msl.matches(word).count(),
                b.msl.matches(word).count(),
                "{word}"
            );
        }
        assert_eq!(
            b.optimizations
                .iter()
                .filter(|v| v.pass == "iteration_vote")
                .count(),
            1
        );
        b.msl = a.msl.clone();
        b.optimizations.retain(|v| v.pass != "iteration_vote");
        assert_eq!(a, b);
        assert_eq!(
            lower(ITERATION, false, false),
            lower(ITERATION, false, true)
        );
        for code in [CLIPPED, TAIL, INDEPENDENT, EDGES] {
            assert_eq!(lower(code, true, false), lower(code, true, true));
        }
    }
}

#[test]
fn quad_loop_batches_only_read_only_iterations_before_a_derivative() {
    let rs = layout();
    let opts = CompileOptions::default();
    for base in [Passes::NONE, Passes::default()] {
        let lower = |bytes: &[u8], quad_read_loops| {
            translate_with_passes(
                &CompileRequest::new(bytes, Some(&rs), &opts),
                Passes {
                    quad_read_loops,
                    iteration_vote: false,
                    ..base
                },
            )
            .unwrap()
        };
        let before = lower(ITERATION, false);
        let after = lower(ITERATION, true);
        assert_eq!(before.access, after.access);
        assert_eq!(before.fragment_gradients, after.fragment_gradients);
        assert_eq!(before.msl.matches("if (quad_any(denied))").count(), 2);
        assert!(!after.msl.contains("if (quad_any(denied))"));
        assert_eq!(
            after.msl.matches("if (quad_any(pf_order != ~0u))").count(),
            1
        );
        assert_eq!(after.msl.matches("pf_failed = v").count(), 2);
        assert_eq!(after.msl.matches("while (quad_any(block_id").count(), 1);
        for op in [
            texture_lookup(&before),
            "!is_null_texture(",
            ".read(",
            "dfdx(",
        ] {
            assert_eq!(before.msl.matches(op).count(), 2, "{op}");
            assert_eq!(after.msl.matches(op).count(), 2, "{op}");
        }
        let m = &after.msl;
        assert!(m.find("pf_order = 0u;").unwrap() < m.find(".read(").unwrap());
        assert!(m.find("pf_order = 1u;").unwrap() < m.rfind(".read(").unwrap());
        assert!(m.rfind(".read(").unwrap() < m.find("quad_min(pf_order)").unwrap());
        assert!(m.find("quad_min(pf_order)").unwrap() < m.find("dfdx(").unwrap());
        assert_eq!(
            after
                .optimizations
                .iter()
                .filter(|op| op.pass == "quad_read_loops")
                .count(),
            1
        );
        for bytes in [CLIPPED, TAIL, INDEPENDENT, EDGES] {
            let plain = lower(bytes, false);
            let unchanged = lower(bytes, true);
            assert_eq!(plain.msl, unchanged.msl);
            assert!(!unchanged.msl.contains("quad_min(pf_order)"));
        }
    }
}

#[test]
fn constant_srv_tables_preserve_record_and_word_bounds() {
    let rs = layout();
    let opts = CompileOptions::default();
    for base in [Passes::NONE, Passes::default()] {
        let lower = |bytes: &[u8], record_reads, constant_srvs| {
            translate_with_passes(
                &CompileRequest::new(bytes, Some(&rs), &opts),
                Passes {
                    record_reads,
                    constant_srvs,
                    srv_bounds: false,
                    ..base
                },
            )
            .unwrap()
        };
        for code in [WORDS_PS, UNPACK] {
            for group in [false, true] {
                let a = lower(code, group, false);
                let mut b = lower(code, group, true);
                assert!(b.msl.contains("sizeof(PFReadBuffer) == sizeof(PFBuffer)"));
                assert!(b
                    .msl
                    .contains("valid ? p + (offset >> 2) : &pf_invalid_word"));
                assert!(!b.msl.contains("device uint* p = slot.data"));
                let record = group && code == UNPACK;
                let words = if code == WORDS_PS {
                    3
                } else if record {
                    1
                } else {
                    6
                };
                assert_eq!(
                    b.msl.matches("pf_const_load(p, size, base +").count(),
                    words
                );
                assert_eq!(
                    b.msl.matches("constant uint* record = valid ?").count(),
                    usize::from(record)
                );
                if record {
                    assert!(b.msl.contains("pf_invalid_field[7]"));
                    assert!(b.msl.contains("(base + 28ul <= size)"));
                    assert_eq!(b.msl.matches(">(record[").count(), 5);
                }
                assert_eq!(
                    b.optimizations
                        .iter()
                        .filter(|o| o.pass == "constant_srvs")
                        .count(),
                    if code == WORDS_PS { 1 } else { 6 }
                );
                b.msl = a.msl.clone();
                b.optimizations.retain(|o| o.pass != "constant_srvs");
                assert_eq!(a, b);
            }
        }
        // The guarded array and first-stage buffers keep their own paths.
        for bytes in [PS, VS, MS] {
            assert_eq!(lower(bytes, false, false), lower(bytes, false, true));
        }
    }
}

#[test]
fn structured_fields_share_a_guard_only_for_a_complete_element() {
    use crate::runtime::DescriptorTableEntry as Slot;
    let rs = layout();
    let opts = CompileOptions::default();
    for base in [Passes::NONE, Passes::default()] {
        let lower = |bytes: &[u8], record_reads| {
            translate_with_passes(
                &CompileRequest::new(bytes, Some(&rs), &opts),
                Passes {
                    constant_srvs: false,
                    record_reads,
                    ..base
                },
            )
            .unwrap()
        };
        let before = lower(FIELDS, false);
        let after = lower(FIELDS, true);
        assert_eq!(before.access, after.access);
        assert_eq!(before.fragment_gradients, after.fragment_gradients);
        let record = after
            .access
            .iter()
            .find(|a| a.space == 2 && a.register == 3)
            .unwrap();
        assert_eq!(record.kind, ResourceKind::Structured { stride: 28 });
        record.check_descriptor(&Slot::NULL).unwrap();
        record.check_descriptor(&Slot::buffer(12, 56)).unwrap();
        for size in [4, 24, 32, 52, 60] {
            assert!(record.check_descriptor(&Slot::buffer(12, size)).is_err());
        }
        assert!(!before.msl.contains(" structured record"));
        assert_eq!(after.msl.matches(" structured record").count(), 1);
        assert_eq!(
            after
                .msl
                .matches("p != nullptr && base + 28ul <= size")
                .count(),
            1
        );
        let lanes = after.msl.matches("p[(base >> 2) + ").count();
        assert_eq!(
            before.msl.matches("pf_load(").count(),
            after.msl.matches("pf_load(").count() + lanes
        );
        assert!(lanes >= 4);
        for word in [1, 2, 5, 6] {
            assert_eq!(
                after
                    .msl
                    .matches(&format!("p[(base >> 2) + {word}ul]"))
                    .count(),
                1
            );
        }
        assert_eq!(
            after
                .optimizations
                .iter()
                .filter(|op| op.pass == "record_reads")
                .count(),
            1
        );
        // Byte-address and constant buffers have different bounds rules.
        for bytes in [PS, DEPENDENT, ITERATION] {
            assert_eq!(lower(bytes, true).msl, lower(bytes, false).msl);
        }
    }
}

#[test]
fn fixed_fields_can_span_unpacking_but_a_dependent_index_is_checked_separately() {
    let rs = layout();
    let opts = CompileOptions::default();
    let request = CompileRequest::new(UNPACK, Some(&rs), &opts);
    for base in [Passes::NONE, Passes::default()] {
        let lower = |record_reads| {
            translate_with_passes(
                &request,
                Passes {
                    constant_srvs: false,
                    record_reads,
                    ..base
                },
            )
            .unwrap()
        };
        let a = lower(false);
        let mut b = lower(true);
        assert_eq!(b.msl.matches(" structured record").count(), 1);
        assert_eq!(
            b.msl.matches("p != nullptr && base + 28ul <= size").count(),
            1
        );
        assert_eq!(b.msl.matches("p[(base >> 2) + ").count(), 5);
        for word in [0, 1, 2, 3, 5] {
            assert_eq!(
                b.msl.matches(&format!("p[(base >> 2) + {word}ul]")).count(),
                1
            );
        }
        assert_eq!(
            a.msl.matches("pf_load(").count(),
            b.msl.matches("pf_load(").count() + 5
        );
        assert!(b.msl.rfind("pf_load(").unwrap() > b.msl.rfind("p[(base >> 2) + ").unwrap());
        assert_eq!(
            b.optimizations
                .iter()
                .filter(|o| o.pass == "record_reads")
                .count(),
            1
        );
        b.msl = a.msl.clone();
        b.optimizations.retain(|o| o.pass != "record_reads");
        assert_eq!(a, b);
    }
}

#[test]
fn a_dependent_texel_address_ends_the_shared_null_test() {
    let rs = layout();
    let opts = CompileOptions::default();
    let req = CompileRequest::new(DEPENDENT, Some(&rs), &opts);
    for base in [Passes::NONE, Passes::default()] {
        let lower = |reuse_texture_slots, group_texture_loads| {
            translate_with_passes(
                &req,
                Passes {
                    reuse_texture_slots,
                    group_texture_loads,
                    ..base
                },
            )
            .unwrap()
        };
        let off = lower(false, true);
        let before = lower(true, false);
        let after = lower(true, true);
        assert_eq!(off.msl, lower(false, false).msl);
        assert_eq!(before.access, after.access);
        assert_eq!(before.fragment_gradients, after.fragment_gradients);
        assert_eq!(before.msl.matches("!is_null_texture(").count(), 3);
        assert_eq!(after.msl.matches("!is_null_texture(").count(), 2);
        for check in ["quad_any(denied)", "quad_ballot(denied)", "dfdx("] {
            assert_eq!(after.msl.matches(check).count(), 1, "{check}");
        }
        let reads = |s: &str| {
            s.lines()
                .filter(|l| l.contains(".read("))
                .map(|l| l.trim().to_owned())
                .collect::<Vec<_>>()
        };
        assert_eq!(reads(&after.msl).len(), 3);
        assert_eq!(reads(&before.msl), reads(&after.msl));
        assert_eq!(
            after
                .optimizations
                .iter()
                .filter(|op| op.pass == "group_texture_loads")
                .count(),
            1
        );
    }
}

#[test]
fn checked_slot_reaches_a_join_only_if_every_arm_preserves_it() {
    let rs = layout();
    let opts = CompileOptions::default();
    let req = CompileRequest::new(EDGES, Some(&rs), &opts);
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
        let before = lower(false);
        let after = lower(true);
        assert_eq!(before.access, after.access);
        assert_eq!(before.fragment_gradients, after.fragment_gradients);
        for check in [
            texture_lookup(&before),
            "quad_any(denied)",
            "quad_ballot(denied)",
        ] {
            assert_eq!(before.msl.matches(check).count(), 5, "{check}");
            assert_eq!(after.msl.matches(check).count(), 3, "{check}");
        }
        // One arm reads the same handle, then both arms rejoin. The next
        // diamond can replace the selected handle, so the final read checks.
        let reused: Vec<_> = after
            .optimizations
            .iter()
            .filter(|op| op.pass == "reuse_texture_slots")
            .map(|op| op.block)
            .collect();
        assert_eq!(reused, [1, 2]);
        for check in ["!is_null_texture(", ".read(", ".get_width(", "dfdx("] {
            assert!(before.msl.contains(check));
            assert_eq!(
                before.msl.matches(check).count(),
                after.msl.matches(check).count(),
                "{check}"
            );
        }
    }
}

#[test]
fn share_explicit_levels_only_after_matching_the_filter_and_offset() {
    let rs = layout();
    let opts = CompileOptions::default();
    for base in [Passes::NONE, Passes::default()] {
        let lower = |bytes: &[u8], share_filters, share_levels| {
            translate_with_passes(
                &CompileRequest::new(bytes, Some(&rs), &opts),
                Passes {
                    share_filters,
                    share_levels,
                    level_endpoints: false,
                    shared_sample_guards: false,
                    primary_mip: false,
                    ..base
                },
            )
            .unwrap()
        };
        assert_eq!(lower(LEVELS, false, false), lower(LEVELS, false, true));
        for code in [MS, VS, PS, TAIL, FILTERED, GRADIENTS, REPEATED] {
            assert_eq!(lower(code, true, false), lower(code, true, true));
        }
        let a = lower(LEVELS, true, false);
        let mut b = lower(LEVELS, true, true);
        assert!(!a.msl.contains("pf_shared_level("));
        assert_eq!(a.msl.matches("= pf_plane_level(t.tex,").count(), 5);
        assert_eq!(b.msl.matches("= pf_plane_level(t.tex,").count(), 2);
        assert_eq!(b.msl.matches("float4 pf_shared_level(").count(), 1);
        let calls: Vec<_> = b
            .msl
            .lines()
            .filter(|l| l.contains("= pf_shared_level(t, smp,"))
            .collect();
        assert_eq!(calls.len(), 4);
        assert!(calls.iter().all(|l| !l.contains("pf_bias")));
        for arg in ["0x3f000000u", "0xc0000000u", "0x41700000u"] {
            assert_eq!(calls.iter().filter(|l| l.contains(arg)).count(), 1, "{arg}");
        }
        assert!(b.msl.contains("level(pf_level + pf_bias)"));
        assert!(b.msl.contains("float pf_requested = pf_level + pf_bias;"));
        assert!(b
            .msl
            .lines()
            .any(|l| l.contains("= pf_plane_level(t.tex,") && l.contains("int2(1, 0)")));
        for token in [
            texture_lookup(&a),
            "pf_indexed_fault(",
            "!is_null_texture(",
            "constant auto& smp =",
            "int2(1, 0)",
        ] {
            let sites = |t: &Translation| {
                t.msl
                    .lines()
                    .filter(|l| l.contains(token))
                    .map(|l| l.trim().to_owned())
                    .collect::<Vec<_>>()
            };
            assert!(!sites(&a).is_empty(), "{token}");
            assert_eq!(sites(&a), sites(&b), "{token}");
        }
        assert_eq!(
            b.optimizations
                .iter()
                .filter(|o| o.pass == "share_levels")
                .count(),
            4
        );
        b.optimizations.retain(|o| o.pass != "share_levels");
        b.msl.clone_from(&a.msl);
        assert_eq!(a, b);
    }
}

#[test]
fn shared_guards_test_the_texture_before_addressing_the_sampler() {
    for slot in [0, 7] {
        let mut desc = layout().desc().clone();
        desc.parameters[4].kind = Param::DescriptorTable(vec![range(Class::Sampler, 0, 1, slot)]);
        let rs = RootSignature::new_deferred(desc);
        let opts = CompileOptions::default();
        let lower = |code: &[u8], shared_sample_guards, level_endpoints| {
            translate_with_passes(
                &CompileRequest::new(code, Some(&rs), &opts),
                Passes {
                    share_gradients: true,
                    share_filters: true,
                    share_levels: true,
                    shared_sample_guards,
                    linear_mip_pairs: false,
                    guarded_endpoints: false,
                    level_endpoints,
                    ..Passes::default()
                },
            )
            .unwrap()
        };
        for code in [MS, VS, PS, FILTERED, REPEATED] {
            assert_eq!(lower(code, false, false), lower(code, true, false));
        }
        assert_eq!(lower(LEVELS, false, true), lower(LEVELS, true, true));
        for (code, helper) in [(GRADIENTS, "pf_grad_plane"), (LEVELS, "pf_shared_level")] {
            let a = lower(code, false, false);
            let mut b = lower(code, true, false);
            let needle = format!("float4 {helper}(");
            let body = b
                .msl
                .split_once(&needle)
                .unwrap()
                .1
                .split_once("\n}")
                .unwrap()
                .0;
            let check = body
                .find("if (is_null_texture(t.tex)) return float4(0);")
                .unwrap();
            let fetch = body.find("->slots[pf_slot];").unwrap();
            assert!(check < fetch && fetch < body.find("smp.meta").unwrap());
            assert!(check < body.find("t.tex.sample(").unwrap());
            let calls = format!("= {helper}(t, root, {slot}u,");
            assert_eq!(b.msl.matches(&calls).count(), 4);
            assert_eq!(
                a.msl.matches("is_null_texture(t.tex)").count(),
                b.msl.matches("is_null_texture(t.tex)").count() + 3
            );
            assert_eq!(
                a.msl.matches("pf_indexed_fault(").count(),
                b.msl.matches("pf_indexed_fault(").count()
            );
            if code == LEVELS {
                // The offset sample stays in the caller.
                assert_eq!(b.msl.matches("if (!is_null_texture(t.tex))").count(), 1);
                assert!(b.msl.contains(&format!("->slots[{slot}u];")));
            }
            let n = b.optimizations.len();
            b.optimizations.retain(|o| o.pass != "shared_sample_guards");
            assert_eq!(n - b.optimizations.len(), 4);
            b.msl.clone_from(&a.msl);
            assert_eq!(a, b);
        }
    }
}

#[test]
fn level_endpoints_keep_one_bias_and_the_general_filter() {
    let rs = layout();
    let opts = CompileOptions::default();
    for base in [Passes::NONE, Passes::default()] {
        let lower = |code: &[u8], share_levels, level_endpoints| {
            translate_with_passes(
                &CompileRequest::new(code, Some(&rs), &opts),
                Passes {
                    share_filters: true,
                    share_levels,
                    level_endpoints,
                    shared_sample_guards: false,
                    ..base
                },
            )
            .unwrap()
        };
        for code in [MS, VS, PS, FILTERED, GRADIENTS, REPEATED] {
            assert_eq!(lower(code, true, false), lower(code, true, true));
        }
        assert_eq!(lower(LEVELS, false, false), lower(LEVELS, false, true));
        let a = lower(LEVELS, true, false);
        let mut b = lower(LEVELS, true, true);
        assert!(!a.msl.contains("pf_level_slow("));
        let slow = b.msl.split_once("float4 pf_level_slow(").unwrap().1;
        let (slow, fast) = slow.split_once("inline float4 pf_shared_level(").unwrap();
        let fast = fast.split_once("\n}").unwrap().0;
        assert!(!slow.contains("pf_bias"));
        assert!(!slow.contains("get_num_mip_levels()"));
        assert!(slow.contains("level(pf_requested)"));
        assert!(slow.contains("= pf_plane_level("));
        assert_eq!(
            fast.matches("pf_level + as_type<float>(uint(smp.meta))")
                .count(),
            1
        );
        assert!(fast.contains("t.meta == 0ul"));
        assert!(fast.contains("pf_last_lod(word, last) == last"));
        assert!(fast.contains("(word & 4095u) == 0u"));
        assert!(fast.contains("level(select(0.0f, last, upper))"));
        assert!(fast.contains("return pf_level_slow(t, smp, pf_pos, requested, last);"));
        for token in [
            "!is_null_texture(",
            "pf_indexed_fault(",
            "int2(1, 0)",
            "pf_sampler_limits == 0u",
            "= pf_shared_level(t, smp,",
        ] {
            assert_eq!(
                a.msl.matches(token).count(),
                b.msl.matches(token).count(),
                "{token}"
            );
        }
        let n = b.optimizations.len();
        b.optimizations.retain(|o| o.pass != "level_endpoints");
        assert_eq!(n - b.optimizations.len(), 4);
        b.msl.clone_from(&a.msl);
        assert_eq!(a, b);
    }
}

#[test]
fn primary_mip_only_combines_ordinary_shared_2d_fetches() {
    let rs = layout();
    let opts = CompileOptions::default();
    for base in [Passes::NONE, Passes::default()] {
        let translate = |code: &[u8], share, primary_mip| {
            translate_with_passes(
                &CompileRequest::new(code, Some(&rs), &opts),
                Passes {
                    share_levels: share,
                    share_gradients: share,
                    share_filters: true,
                    primary_mip,
                    linear_mip_pairs: false,
                    guarded_endpoints: false,
                    ..base
                },
            )
            .unwrap()
        };
        for code in [MS, VS, PS, REPEATED, FILTERED, INDEPENDENT] {
            assert_eq!(translate(code, true, false), translate(code, true, true));
        }
        for code in [LEVELS, GRADIENTS] {
            assert_eq!(translate(code, false, false), translate(code, false, true));
            let a = translate(code, true, false);
            let mut b = translate(code, true, true);
            assert!(!a.msl.contains("pf_primary_mip("));
            assert_eq!(b.msl.matches("inline float4 pf_primary_mip(").count(), 1);
            assert_eq!(b.msl.matches("= pf_primary_mip(").count(), 1);
            let body = b
                .msl
                .split_once("inline float4 pf_primary_mip(")
                .unwrap()
                .1
                .split_once("\n}")
                .unwrap()
                .0;
            assert_eq!(body.matches("fetch(").count(), 2);
            let first = body.find("auto first = fetch(level0);").unwrap();
            let done = body.find("if (point | edge) return first;").unwrap();
            assert!(first < done && done < body.find(" / (b - a)").unwrap());
            assert!(body.contains("base + float(l - base >= 0.5f)"));
            assert!(body.contains("pf_weighted(first, fetch(b), f)"));
            for needle in [
                "!is_null_texture(",
                "pf_indexed_fault(",
                "pf_bias",
                "pf_sampler_limits == 0u",
                "pf_packed_filter(",
                "pf_plane_level(",
                "gradient2d(",
            ] {
                assert_eq!(
                    a.msl.matches(needle).count(),
                    b.msl.matches(needle).count(),
                    "{needle}"
                );
            }
            let n = b.optimizations.len();
            b.optimizations.retain(|o| o.pass != "primary_mip");
            assert_eq!(n - b.optimizations.len(), 4);
            b.msl.clone_from(&a.msl);
            assert_eq!(a, b);
        }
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
            texture_lookup(&a),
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

#[test]
fn outline_only_repeated_explicit_gradients_after_the_texture_guard() {
    let rs = layout();
    let opts = CompileOptions::default();
    for passes in [Passes::NONE, Passes::default()] {
        for share_filters in [false, true] {
            let translate = |code: &[u8], share_gradients| {
                let req = CompileRequest::new(code, Some(&rs), &opts);
                translate_with_passes(
                    &req,
                    Passes {
                        share_gradients,
                        share_filters,
                        shared_sample_guards: false,
                        primary_mip: false,
                        ..passes
                    },
                )
                .unwrap()
            };
            for code in [PS, FILTERED, INDEPENDENT] {
                assert_eq!(translate(code, false), translate(code, true));
            }
            let a = translate(GRADIENTS, false);
            let mut b = translate(GRADIENTS, true);
            assert_eq!(a.msl.matches("gradient2d(").count(), 4);
            assert_eq!(b.msl.matches("gradient2d(").count(), 1);
            assert_eq!(b.msl.matches("float4 pf_grad_plane(").count(), 1);
            assert_eq!(b.msl.matches("= pf_grad_plane(t, smp,").count(), 4);
            assert_eq!(b.msl.matches("= pf_footprint(").count(), 1);
            assert_eq!(
                b.optimizations
                    .iter()
                    .filter(|o| o.pass == "share_gradients")
                    .count(),
                4
            );
            for needle in ["!is_null_texture(", texture_lookup(&a), "pf_indexed_fault("] {
                assert!(a.msl.contains(needle));
                assert_eq!(
                    a.msl.matches(needle).count(),
                    b.msl.matches(needle).count(),
                    "{needle}"
                );
            }
            b.optimizations.retain(|x| {
                !matches!(
                    x.pass,
                    "share_filters" | "share_gradients" | "short_gradient_lines"
                )
            });
            let mut a = a;
            a.optimizations.retain(|x| x.pass != "share_filters");
            assert!(b.msl.len() < a.msl.len());
            b.msl.clone_from(&a.msl);
            assert_eq!(b, a);
        }
    }
}

#[test]
fn root_cbv_word_selection_preserves_all_checks() {
    let opts = CompileOptions::default();
    let pointer = cbv_layout();
    let words = layout();
    let table = layout_with_arguments(
        Param::DescriptorTable(vec![range(Class::Cbv, 0, 1, 0)]),
        Param::DescriptorTable(vec![range(Class::Srv, 0, 1, 0)]),
    );
    for passes in [Passes::NONE, Passes::default()] {
        let translate = |rs: &RootSignature, code: &[u8], constant_cbv| {
            let req = CompileRequest::new(code, Some(rs), &opts);
            translate_with_passes(
                &req,
                Passes {
                    constant_cbv,
                    entry_words: false,
                    constant_rows: false,
                    ..passes
                },
            )
            .unwrap()
        };
        for rs in [&words, &table] {
            assert_eq!(
                translate(rs, COORDINATES, false),
                translate(rs, COORDINATES, true)
            );
        }
        for code in [MS, VS] {
            assert_eq!(
                translate(&pointer, code, false),
                translate(&pointer, code, true)
            );
        }
        let a = translate(&pointer, COORDINATES, false);
        let mut b = translate(&pointer, COORDINATES, true);
        assert!(!a.msl.contains("pf_invalid_word"));
        assert!(b.msl.contains("(p != nullptr) & (offset + 4ul <= size)"));
        assert!(b
            .msl
            .contains("valid ? p + (offset >> 2) : &pf_invalid_word"));
        assert!(b.msl.contains("constant PFConstantAddress*"));
        assert!(b.msl.contains("ulong size = 16ul;"));
        let changed = b.msl.matches("pf_const_load(p, size,").count();
        assert!(changed >= 3);
        assert_eq!(
            a.msl.matches("pf_load(p, size,").count(),
            b.msl.matches("pf_load(p, size,").count() + changed
        );
        let count = b.optimizations.len();
        b.optimizations.retain(|o| o.pass != "constant_cbv");
        assert!(b.optimizations.len() < count);
        b.msl.clone_from(&a.msl);
        assert_eq!(b, a);
    }
}

#[test]
fn texture_bounds_prove_only_finite_coordinate_casts() {
    let rs = layout();
    let opts = CompileOptions::default();
    for passes in [
        Passes::NONE,
        Passes {
            predicated_scalars: true,
            ..Passes::NONE
        },
        Passes {
            predicated_scalars: true,
            compact_ftou: true,
            ..Passes::NONE
        },
        Passes::default(),
    ] {
        let translate = |code: &[u8], coordinate_casts, native_saturate| {
            let req = CompileRequest::new(code, Some(&rs), &opts);
            translate_with_passes(
                &req,
                Passes {
                    coordinate_casts,
                    native_saturate,
                    ..passes
                },
            )
            .unwrap()
        };
        for code in [LINES, GRADIENTS, FIELDS, REPEATED] {
            assert_eq!(translate(code, false, false), translate(code, true, false));
        }
        for hardware in [false, true] {
            let mut a = translate(COORDINATES, false, hardware);
            let mut b = translate(COORDINATES, true, hardware);
            // SV_Position.x and width multiplied by an unchecked float
            // retain the full conversion. Never infer NaN handling from a
            // hardware saturate. The separately clamped mip is still safe.
            let n = if hardware { 1 } else { 3 };
            assert_eq!(a.msl.matches("= pf_ftou(").count(), 5);
            assert_eq!(b.msl.matches("= pf_ftou(").count(), 5 - n);
            assert_eq!(
                b.msl.matches("= uint(max(0.0f, ").count(),
                usize::from(!hardware)
            );
            for needle in [
                "is_null_texture(",
                "pf_indexed_fault(",
                "get_num_mip_levels(",
            ] {
                assert!(a.msl.contains(needle));
                assert_eq!(
                    a.msl.matches(needle).count(),
                    b.msl.matches(needle).count(),
                    "{needle}"
                );
            }
            // Each proven cast replaces exactly one general conversion
            // at the same SSA definition. The reports for all other
            // instructions must still compare in order, including reasons.
            if passes.predicated_scalars {
                let name = if passes.compact_ftou {
                    "compact_ftou"
                } else {
                    "predicated_scalars"
                };
                let general =
                    |t: &Translation| t.optimizations.iter().filter(|o| o.pass == name).count();
                assert_eq!(general(&a), 5);
                assert_eq!(general(&b), 5 - n);
                for site in b
                    .optimizations
                    .iter()
                    .filter(|o| o.pass == "coordinate_casts")
                {
                    let index = a
                        .optimizations
                        .iter()
                        .position(|o| {
                            o.pass == name
                                && o.block == site.block
                                && o.instruction == site.instruction
                                && o.value == site.value
                        })
                        .expect("coordinate proof must replace a checked conversion");
                    a.optimizations.remove(index);
                }
            }
            let count = b.optimizations.len();
            b.optimizations.retain(|o| o.pass != "coordinate_casts");
            assert_eq!(count - b.optimizations.len(), n);
            b.msl.clone_from(&a.msl);
            assert_eq!(b, a);
        }
    }
}

#[test]
fn short_lines_preserve_the_packed_and_multi_tap_fallbacks() {
    let rs = layout();
    let opts = CompileOptions::default();
    for passes in [Passes::NONE, Passes::default()] {
        let translate = |code: &[u8], share_gradients, short_gradient_lines| {
            let req = CompileRequest::new(code, Some(&rs), &opts);
            translate_with_passes(
                &req,
                Passes {
                    share_gradients,
                    short_gradient_lines,
                    shared_sample_guards: false,
                    ..passes
                },
            )
            .unwrap()
        };
        for code in [PS, FILTERED, INDEPENDENT] {
            assert_eq!(translate(code, true, true), translate(code, true, false));
        }
        for code in [GRADIENTS, LINES] {
            assert_eq!(translate(code, false, false), translate(code, false, true));
            let a = translate(code, true, false);
            let mut b = translate(code, true, true);
            assert!(!a.msl.contains("pf_grad_long"));
            assert_eq!(b.msl.matches("float4 pf_grad_long(").count(), 1);
            assert_eq!(b.msl.matches("float4 pf_grad_packed(").count(), 1);
            assert!(b
                .msl
                .contains("if (pf_fp.taps == 1u) return pf_tap(pf_pos, l);"));
            assert!(b.msl.contains("if (pf_fp.taps == 2u)"));
            assert!(b.msl.contains("return pf_filter_line(fp, uv, l, tap);"));
            assert!(b.msl.contains("return pf_packed_filter(smp.spatial,"));
            for needle in [
                "= pf_grad_plane(t, smp,",
                "= pf_footprint(",
                "!is_null_texture(",
                "pf_indexed_fault(",
                "gradient2d(",
            ] {
                assert!(a.msl.contains(needle));
                assert_eq!(
                    a.msl.matches(needle).count(),
                    b.msl.matches(needle).count(),
                    "{needle}"
                );
            }
            let n = b.optimizations.len();
            b.optimizations.retain(|o| o.pass != "short_gradient_lines");
            assert_eq!(n - b.optimizations.len(), 4);
            b.msl.clone_from(&a.msl);
            assert_eq!(a, b);
        }
    }
}

#[test]
fn independent_loops_keep_helper_inputs_and_faults() {
    let rs = layout();
    let opts = CompileOptions::default();
    for code in [INDEPENDENT, REPEATED, FILTERED, TAIL] {
        let req = CompileRequest::new(code, Some(&rs), &opts);
        for base in [Passes::NONE, Passes::default()] {
            let lower = |fragment_tail| {
                translate_with_passes(
                    &req,
                    Passes {
                        fragment_tail,
                        fragment_joins: false,
                        ..base
                    },
                )
                .unwrap()
            };
            let before = lower(false);
            let mut after = lower(true);
            if code != INDEPENDENT {
                assert_eq!(before, after);
                continue;
            }
            let pass = |p: &Optimization| p.pass == "fragment_tail";
            assert_eq!(after.optimizations.iter().filter(|p| pass(p)).count(), 1);
            assert!(before.msl.contains("while (quad_any(block_id"));
            assert!(!after.msl.contains("while (quad_any(block_id"));
            assert!(after.msl.contains("while (block_id =="));
            for key in [
                "quad_any(denied)",
                "quad_broadcast(",
                "dfdx(",
                "if (denied)",
                "!is_null_texture(",
                ".read(",
            ] {
                assert!(before.msl.contains(key), "{key}");
                assert_eq!(
                    before.msl.matches(key).count(),
                    after.msl.matches(key).count(),
                    "{key}"
                );
            }
            after.optimizations.retain(|p| !pass(p));
            after.msl = before.msl.clone();
            assert_eq!(before, after);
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
        let cbv = cbv_layout();
        entry_words::offline(&tools, &cbv, &opts);
        constant_rows::offline(&tools, &cbv, &opts);
        let grouped = translate_with_passes(
            &CompileRequest::new(inert_channels::IDLE, Some(&rs), &opts),
            inert_channels::eligible(),
        )
        .unwrap();
        assert!(grouped.msl.contains("uint3 pf_marks"));
        assert!(tools.compile(&grouped.msl).unwrap().starts_with(b"MTLB"));
        let req = CompileRequest::new(COORDINATES, Some(&cbv), &opts);
        let t = translate_with_passes(
            &req,
            Passes {
                constant_cbv: true,
                constant_rows: false,
                ..Passes::default()
            },
        )
        .unwrap();
        assert!(t.msl.contains("pf_const_load(p, size,"));
        assert!(tools.compile(&t.msl).unwrap().starts_with(b"MTLB"));
        for bytes in [
            MS,
            VS,
            PS,
            TAIL,
            REPEATED,
            REBASED,
            RUNS,
            GROUPS,
            MIXED,
            PREFIX,
            JOIN_ROWS,
            SPLIT_ROWS,
            CHANNELS,
            DRIFTING,
            REPLACE_ONE,
            WRAP,
            STRIDE,
            SECOND_SITE,
            RESTART,
            EXTENTS,
            distinct_mips::PAIR,
            distinct_mips::WRAP,
            distinct_mips::OTHER,
            distinct_mips::UNION,
            footprints::PAIRED,
            footprints::APART,
            footprints::CHAIN,
            footprints::BYPASS,
            footprints::TWO_LINES,
            loop_defaults::FIXED,
            loop_defaults::VARY,
            fractions::FRACTIONS,
            mip_extrema::MIP_EXTREMA,
            null_regions::PAIR,
            null_regions::LOOP,
            null_regions::NEXT,
            packed_taps::PLANE,
            packed_taps::SHIFTED,
            shared_outputs::COLORS,
            shared_outputs::SWAPPED,
            shared_outputs::ALTERED,
            shared_outputs::EFFECT,
            SEPARATE,
            PARTIAL,
            EDGES,
            DEPENDENT,
            FIELDS,
            UNPACK,
            WORDS_PS,
            ITERATION,
            CLIPPED,
            ROOTED,
            FILTERED,
            GRADIENTS,
            LEVELS,
            LINES,
            COORDINATES,
            coordinate_clamps::CLAMPS,
            INDEPENDENT,
        ] {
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
