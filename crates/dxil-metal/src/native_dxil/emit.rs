//! Write MSL from checked IR. Keep every memory operation at its original
//! program point. Descriptor contents belong to the dispatch, never the PSO.
use super::{
    bindings::{Binding, Plan, ResourceAccess, ResourceKind as Kind},
    invalid,
    ir::*,
    unsupported, wave, FragmentGradient, Result,
};
use crate::DescriptorRangeType as Class;
use std::fmt::Write;

mod array_levels;
mod checked_cbv;
mod constant_rows;
mod constant_srv;
mod entry_words;
mod fixed_level;
mod flow;
mod gather_runs;
mod gradients;
mod half_pairs;
mod null_regions;
mod paired_zero;
mod record_reads;
mod sample_join;
mod sample_run;
pub(super) mod structured_words;
mod unit_cube;
mod view_runs;
mod word_span;
pub(super) use array_levels::ArrayLevels;
pub(super) use checked_cbv::CheckedCbv;
pub(super) use constant_rows::ConstantRows;
pub(super) use constant_srv::ConstantSrvs;
pub(super) use entry_words::EntryWords;
pub(super) use fixed_level::Level as FixedLevel;
pub(super) use flow::{FragmentTail, QuadReadLoops};
pub(super) use gather_runs::GatherRuns;
pub(super) use half_pairs::HalfPairs;
pub(super) use null_regions::NullRegions;
pub(super) use paired_zero::PairedZero;
pub(super) use record_reads::RecordReads;
pub(super) use sample_join::SampleJoins;
pub(super) use sample_run::SampleRuns;
pub(super) use structured_words::StructuredWords;
pub(super) use unit_cube::UnitCube;
pub(super) use view_runs::ViewRuns;
use word_span::WordSpan;

pub(super) fn plan_fragment_tail(
    ir: &Shader,
    passes: &super::Passes,
    plan: &mut Plan,
    changes: &mut Vec<super::Optimization>,
) {
    if ir.disable_optimizations
        || plan.indexed_draw() != Some(crate::ShaderStage::Fragment)
        || !super::graphics::uses_derivatives(ir)
        || ir.blocks.iter().any(|b| wave::call_site(b).is_some())
    {
        return;
    }
    if let Ok(schedule) = flow::masked_schedule(ir) {
        if let Some((start, blocks)) = schedule.fragment_tail(ir) {
            changes.push(super::Optimization {
                pass: "fragment_tail",
                block: start,
                instruction: None,
                value: None,
                reason: format!("{} blocks follow the final quad operation", blocks.len()),
            });
            plan.fragment_tail.blocks = blocks;
            if passes.loop_defaults {
                let defaults = schedule.loop_defaults(ir, &plan.fragment_tail.blocks);
                for (&block, &join) in &defaults {
                    changes.push(super::Optimization {
                        pass: "loop_defaults",
                        block,
                        instruction: None,
                        value: None,
                        reason: format!("initialize the zero-trip values before entering the loop ending at block {join}"),
                    });
                }
                plan.fragment_tail.defaults = defaults;
            }
            if passes.fragment_joins {
                let required = schedule.mandatory_joins(ir);
                if let Some(&block) = required.first() {
                    changes.push(super::Optimization {
                        pass: "fragment_joins",
                        block,
                        instruction: None,
                        value: None,
                        reason: "bound pending fragment destinations at mandatory joins".into(),
                    });
                    plan.fragment_tail.required = required;
                }
            }
        }
    }
}

pub(super) fn can_mask(ir: &Shader) -> bool {
    flow::masked_schedule(ir).is_ok()
}

const HEADER: &str = r#"#include <metal_stdlib>
using namespace metal;
#pragma clang fp contract(off)
struct PFAddress { device uint* data; };
struct PFConstantAddress { constant uint* data; };
struct PFReadDeviceAddress { const device uint* data; };
struct PFBuffer { device uint* data; ulong view; ulong meta; };
struct PFReadBuffer { constant uint* data; ulong view; ulong meta; };
struct PFReadDeviceBuffer { const device uint* data; ulong view; ulong meta; };
struct PFSampler { sampler state; ulong spatial; ulong meta; };
template<typename T> struct PFTexture { ulong unused; T tex; ulong meta; };
template<typename T> struct PFTable { constant T* slots; };
static_assert(sizeof(PFBuffer) == 24 && sizeof(PFSampler) == 24 && sizeof(PFTexture<texture2d<float>>) == 24, "descriptor ABI");
static_assert(sizeof(PFConstantAddress) == sizeof(PFAddress) && sizeof(PFReadDeviceAddress) == sizeof(PFAddress), "CBV ABI");
static_assert(sizeof(PFReadBuffer) == sizeof(PFBuffer) && sizeof(PFReadDeviceBuffer) == sizeof(PFBuffer), "read buffer ABI");

template<typename P> inline uint pf_load(P p, ulong size, ulong offset) {
    return p != nullptr && offset + 4ul <= size ? p[offset >> 2] : 0u;
}
inline void pf_store(device uint* p, ulong size, ulong offset, uint bits) {
    if (p != nullptr && offset + 4ul <= size) p[offset >> 2] = bits;
}
// D3D11/12 culls triangles with any +/-Inf SV_Position component; Apple Silicon
// rasterizes them. Operate on IEEE-754 bits so module-wide fast-math cannot fold
// away the check, while leaving finite lanes (including w == 0) untouched.
inline float pf_pos_f32(uint u) {
    return as_type<float>((u & 0x7fffffffu) == 0x7f800000u ? 0x7fc00000u : u);
}
inline float4 pf_pos_f32x4(float4 p) {
    uint4 u = as_type<uint4>(p);
    return as_type<float4>(select(u, uint4(0x7fc00000u), (u & 0x7fffffffu) == 0x7f800000u));
}
"#;

// Widen the 32-bit index before multiplying by the checked stride
// (at most 2048 bytes). No failed arm forms an out-of-buffer pointer.
const CONSTANT_WORD: &str = r#"
constant uint pf_invalid_word = 0u;
inline uint pf_const_load(constant uint* p, ulong size, ulong offset) {
    bool valid = (p != nullptr) & (offset + 4ul <= size);
    constant uint* word = valid ? p + (offset >> 2) : &pf_invalid_word;
    return *word;
}
"#;

const SAFE_MATH_PRAGMA: &str =
    "#pragma METAL fp math_mode(safe)\n#pragma METAL fp contract(off)\n";
const FAST_MATH_PRAGMA: &str =
    "#pragma METAL fp math_mode(fast)\n#pragma clang fp contract(fast)\n";

fn common_preamble(
    half_widen: super::math::HalfWiden,
    half_narrow: bool,
    predicated_scalars: Option<super::math::Predicated>,
    fast_math: bool,
) -> String {
    let mut s = String::from(HEADER);
    if fast_math {
        // Keep all strict fallback helpers compiled under safe math and no FP
        // contraction even when the Metal compiler receives `-ffast-math -ffp-contract=fast`.
        // Callers emit `FAST_MATH_PRAGMA` only after all shared helper preambles
        // (typed buffers, packed filters, binary64, ray query) have been appended.
        s.push_str(SAFE_MATH_PRAGMA);
    }
    super::math::append_helpers(&mut s, half_widen, half_narrow, predicated_scalars);
    s.push_str(super::memory::atomic::HELPERS);
    s
}

/// Includes helpers for linked stages whose plans may differ.
pub(super) fn preamble() -> String {
    preamble_with_fast_math(false)
}

pub(super) fn preamble_with_fast_math(fast_math: bool) -> String {
    let mut s = common_preamble(super::math::HalfWiden::Integer, false, None, fast_math);
    s.push_str(super::typed_buffer::preamble());
    s.push_str(super::packed_filter::LOD_MSL);
    s.push_str(super::packed_filter::CUBE_MSL);
    s.push_str(super::packed_filter::PACKED_MSL);
    if fast_math {
        s.push_str(FAST_MATH_PRAGMA);
    }
    s
}

fn needs_partial_record(plan: &Plan) -> bool {
    (!plan.structured_words.is_empty() && plan.record_reads.active())
        || plan
            .structured_words
            .values()
            .any(StructuredWords::has_static)
}

pub(super) fn preamble_for(plan: &Plan) -> String {
    let mut s = common_preamble(
        plan.half_widen,
        plan.half_narrow,
        plan.predicated_scalars,
        plan.fast_math,
    );
    plan.half_pairs.declare(&mut s);
    if plan.observed_halves.active() {
        s.push_str(super::math::OBSERVED_HALF);
    }
    if plan.constant_srvs.active() {
        plan.constant_srvs.declare(&mut s);
    }
    if needs_partial_record(plan) || plan.checked_cbv.needs_helper() {
        s.push_str(include_str!("emit/partial_record.metal"));
    }
    if !plan.constant_cbv.is_empty() || plan.constant_srvs.active() {
        plan.constant_rows.declare(&mut s);
        s.push_str(CONSTANT_WORD);
    }
    if !plan.reciprocals.is_empty() || !plan.quantized_divisions.is_empty() {
        s.push_str(include_str!("reciprocal.metal"));
        if !plan.quantized_divisions.is_empty() {
            s.push_str(include_str!("quantized.metal"));
        }
        if plan.reciprocals.len() != plan.unit_ratios.len() {
            s.push_str(include_str!("ratio.metal"));
        }
        if !plan.unit_ratios.is_empty() {
            s.push_str(include_str!("unit_ratio.metal"));
        }
    }
    if plan
        .access
        .iter()
        .any(|r| matches!(r.kind, Kind::TypedBuffer { .. }))
    {
        s.push_str(super::typed_buffer::preamble());
    }
    if !plan.compat && plan.access.iter().any(|r| r.kind == Kind::Sampler) {
        if plan.sample_guards.shared_ellipse {
            // Both callers have already normalized the derivatives. Pass
            // them by value, keeping the full filter's exponent, extent and
            // exceptional cases separate from the narrower plan's checks.
            s.push_str(concat!(
                "struct PFEigen { float2 axis; float major2; float area; };\n",
                "static __attribute__((noinline)) PFEigen pf_eigen(float2 x, float2 y) {\n",
            ));
            s.push_str(if plan.sample_guards.bounded_ellipse {
                include_str!("texture/ellipse_bounded.metal")
            } else {
                include_str!("texture/ellipse.metal")
            });
            s.push_str("    return {axis, major2, area};\n}\n");
        }
        let layout = (plan.plane_words, plan.sample_guards.shared_ellipse);
        s.push_str(if plan.live_samplers.is_empty() {
            match layout {
                (false, false) => super::packed_filter::LOD_MSL,
                (true, false) => super::packed_filter::LOD_PLANE,
                (false, true) => include_str!(concat!(env!("OUT_DIR"), "/lod_shared.metal")),
                (true, true) => include_str!(concat!(env!("OUT_DIR"), "/lod_plane_shared.metal")),
            }
        } else {
            match layout {
                (false, false) => include_str!(concat!(env!("OUT_DIR"), "/lod_live.metal")),
                (true, false) => include_str!(concat!(env!("OUT_DIR"), "/lod_plane_live.metal")),
                (false, true) => include_str!(concat!(env!("OUT_DIR"), "/lod_shared_live.metal")),
                (true, true) => {
                    include_str!(concat!(env!("OUT_DIR"), "/lod_plane_shared_live.metal"))
                }
            }
        });
        if !plan.ordered_levels.is_empty() {
            s.push_str(include_str!("texture/ordinary_levels.metal"));
        }
        if plan.rgb_words {
            s.push_str(if plan.rgb_fold {
                include_str!(concat!(env!("OUT_DIR"), "/rgb_fold.metal"))
            } else {
                include_str!(concat!(env!("OUT_DIR"), "/rgb.metal"))
            });
            if plan.rgb_split {
                s.push('\n');
                s.push_str(include_str!("texture/rgb_split.metal"));
            }
            s.push('\n');
            s.push_str(if plan.volume_weights {
                macro_rules! header {
                    ($suffix:expr) => {
                        include_str!(concat!(
                            env!("OUT_DIR"),
                            "/volume_weights",
                            $suffix,
                            ".metal"
                        ))
                    };
                }
                macro_rules! plane_header {
                    ($suffix:literal) => {
                        if plan.unscaled_planes {
                            header!(concat!($suffix, "_unscaled"))
                        } else {
                            header!($suffix)
                        }
                    };
                }
                if plan.projected_planes {
                    debug_assert!(plan.volume_fma && plan.volume_planes);
                    if plan.volume_interior {
                        plane_header!("_fma_interior_planes_projected")
                    } else {
                        plane_header!("_fma_planes_projected")
                    }
                } else if plan.volume_planes {
                    match (plan.volume_fma, plan.volume_interior) {
                        (false, false) => plane_header!("_planes"),
                        (true, false) => plane_header!("_fma_planes"),
                        (false, true) => plane_header!("_interior_planes"),
                        (true, true) => plane_header!("_fma_interior_planes"),
                    }
                } else {
                    match (plan.volume_fma, plan.volume_interior, plan.volume_terms) {
                        (false, false, false) => header!(""),
                        (true, false, false) => header!("_fma"),
                        (false, true, false) => header!("_interior"),
                        (true, true, false) => header!("_fma_interior"),
                        (false, false, true) => header!("_terms"),
                        (true, false, true) => header!("_fma_terms"),
                        (false, true, true) => header!("_interior_terms"),
                        (true, true, true) => header!("_fma_interior_terms"),
                    }
                }
            } else {
                include_str!("texture/rgb_taps.metal")
            });
        }
        if plan
            .access
            .iter()
            .any(|a| a.packed_samplers.is_some() && super::packed_filter::float_cube(a))
        {
            s.push_str(if plan.rgb_words {
                super::packed_filter::CUBE_RGB
            } else {
                super::packed_filter::CUBE_MSL
            });
            if plan.cached_cube {
                s.push_str(super::packed_filter::CUBE_CACHED);
            } else if plan.uniform_cube {
                s.push_str(include_str!("texture/uniform_cube.metal"));
            }
            if plan.cube_centers {
                s.push('\n');
                s.push_str(plan.unit_cube.header(plan));
            }
        }
        if plan.access.iter().any(|a| {
            a.packed_samplers.is_some()
                && a.kind.texture_component() == Some(9)
                && !super::packed_filter::float_cube(a)
        }) {
            use super::packed_filter as filter;
            s.push_str(
                match (plan.rgb_words, plan.fixed_axis, plan.zero_offset_axis) {
                    (false, false, _) => filter::PACKED_MSL,
                    (true, false, _) => filter::PACKED_RGB,
                    (false, true, false) => filter::PACKED_AXIS,
                    (true, true, false) => filter::PACKED_RGB_AXIS,
                    (false, true, true) => filter::PACKED_ZERO_AXIS,
                    (true, true, true) => filter::PACKED_RGB_ZERO_AXIS,
                },
            );
            if plan.volume_interior {
                s.push_str(if plan.volume_offsets {
                    include_str!(concat!(env!("OUT_DIR"), "/volume_interior_offsets.metal"))
                } else {
                    include_str!(concat!(env!("OUT_DIR"), "/volume_interior.metal"))
                });
            }
            if plan.plane_fma {
                s.push_str(include_str!("texture/plane_weights.metal"));
            }
        }
    }
    if plan.access.iter().any(|r| r.counter) {
        s.push_str(super::memory::uav::COUNTER);
    }
    if plan.access.iter().any(|r| r.globally_coherent) {
        s.push_str(super::memory::uav::COHERENT);
    }
    s
}

#[cfg(test)]
pub(super) fn source(ir: &Shader, plan: &Plan, entry: &str) -> Result<String> {
    Ok(source_with_gradients(ir, plan, entry, false)?.0)
}

// A checked loop rotation never takes over a scheduled access edge.
pub(super) fn scheduled_exit(ir: &Shader, b: usize) -> bool {
    ir.null_regions.get(b).is_some()
        || ir.sample_joins.skip_arm(b)
        || ir.sample_joins.priorities.contains_key(&b)
}

#[cfg(test)]
pub(super) fn source_with_gradients(
    ir: &Shader,
    plan: &Plan,
    entry: &str,
    ordered_routing: bool,
) -> Result<(String, Vec<FragmentGradient>)> {
    source_reporting(ir, plan, entry, ordered_routing, &mut Vec::new())
}

pub(super) fn source_reporting(
    ir: &Shader,
    plan: &Plan,
    entry: &str,
    ordered_routing: bool,
    changes: &mut Vec<super::Optimization>,
) -> Result<(String, Vec<FragmentGradient>)> {
    super::texture::LevelCalls::verify_ordinary(ir, plan)?;
    super::texture::LevelCalls::verify_components(ir, plan)?;
    super::texture::LevelCalls::verify_live_samplers(ir, plan)?;
    plan.unit_cube.verify(ir, plan)?;
    let mut s = preamble_for(plan);
    super::texture::shared_filters(&mut s, plan);
    super::texture::shared_gradients(&mut s, ir, plan)?;
    super::texture::shared_levels(&mut s, ir, plan)?;
    super::texture::shared_zero_lod(&mut s, ir, plan)?;
    plan.level_calls.definitions(&mut s, ir, plan)?;
    super::texture::array_fallbacks(&mut s, ir, plan)?;
    super::texture::direct_fallback(&mut s, ir, plan)?;
    if ir.values.iter().any(|v| v.ty == DOUBLE) {
        s.push_str(include_str!("binary64.metal"));
    }
    super::ray_query::preamble(&mut s, ir);
    if plan.indexed_draw().is_some() {
        super::indexed::declaration(
            &mut s,
            ir,
            plan.access.iter().any(|a| a.guarded_raw),
            plan.page_runs.grouped(),
            plan.no_fragment_faults,
        );
        if plan.directory_owner {
            s.push_str(super::indexed::draw::DENSE_DIRECTORY);
        }
        if plan.predicated_pages {
            super::indexed::draw::predicated_pages(&mut s, plan.conditional_page_address);
        }
    }
    if plan.fast_math {
        // Switch to fast math only after every strict fallback helper (math,
        // typed buffers, packed filters, binary64, ray query, indexed draw) has
        // been emitted so their IEEE/NaN/Inf/nextafter semantics stay intact.
        s.push_str(FAST_MATH_PRAGMA);
    }
    if let Some(m) = &ir.mesh {
        m.emit(&mut s, ir, plan, entry)?;
        return Ok((s, Vec::new()));
    }
    if let Some(g) = &ir.graphics {
        if ordered_routing && g.vertex {
            let msl = super::geometry::ordered_vertex(s, ir, plan, entry)?;
            return Ok((msl, Vec::new()));
        }
        let sites = g.emit(&mut s, ir, plan, entry, ordered_routing)?;
        return Ok((s, sites));
    }
    let projection = super::mip::contract(&plan.access)?;
    let inactive = super::inactive::contract(&plan.access)?;
    let indexed = super::indexed::contract(&plan.access)?;
    let root = if let Some((r, _)) = projection {
        super::mip::declaration(&mut s, r)?;
        "pf_arguments"
    } else if let Some(first) = indexed {
        super::indexed::declaration(&mut s, ir, first.guarded_raw, false, false);
        "pf_arguments"
    } else if !inactive.is_empty() {
        super::inactive::declaration(&mut s);
        "pf_arguments"
    } else {
        "root"
    };
    // A valid external name can still be an MSL keyword or collide with a
    // helper declaration. Only the checked host name enters the string.
    let lut_scope = format!("c_{entry}");
    super::memory::constant_declarations(&mut s, ir, &lut_scope);
    writeln!(s, "[[host_name(\"{entry}\")]]").unwrap();
    let mut args = super::arrays::parameters(plan);
    // Every runtime root argument buffer is at least 64-byte aligned (256 B on
    // `UploadRing` / native `Pages`, 64 B on indirect `tlab_stride`, page-aligned
    // on dedicated `MTLBuffer`). In `compat`, declare `[[buffer(2)]]` as
    // `constant ulong2*` (16-byte aligned) so AGX emits aligned 64/128-bit
    // uniform root-table loads without altering `Profile::Strict` output.
    let align_root = plan.compat;
    let root_param = if align_root { "pf_root_raw" } else { root };
    let root_ty = if align_root { "ulong2" } else { "uint" };
    args.push(format!(
        "constant {root_ty}* {root_param} [[buffer({})]]",
        crate::runtime::ARGUMENT_BUFFER_BIND_POINT
    ));
    writeln!(
        s,
        "kernel void pf_compute_impl({}, uint3 group [[threadgroup_position_in_grid]]{}{}) {{",
        args.join(", "),
        wave::compute_parameters(ir),
        plan.unit_cube.parameters(ir)
    )
    .unwrap();
    if align_root {
        writeln!(s, "  constant uint* {root} = reinterpret_cast<constant uint*>(pf_root_raw);")
            .unwrap();
    }
    // Reports use the grid origin even without a source ThreadId. Cooperative
    // initialization, promoted local scratch, and descriptor votes also need a
    // logical linear index.
    wave::compute_entry_ids(
        &mut s,
        ir,
        projection.is_some() || indexed.is_some() || !inactive.is_empty(),
        plan.memory.initializes_group_words()
            || !plan.memory.tg_locals.is_empty()
            || (indexed.is_some()
                && super::indexed::Vote::for_shader(ir) == Some(super::indexed::Vote::Group)),
    )?;
    match plan.tg_coalesce {
        super::TgCoalesce::None => {}
        super::TgCoalesce::Any(_) | super::TgCoalesce::Outer(_) => {
            let [tx, ty, tz] = ir.threads;
            let pack_z_to_x = matches!(plan.tg_coalesce, super::TgCoalesce::Outer(_))
                && tx == 1
                && ty == 1
                && tz == 64;
            let mut uses_tid =
                pack_z_to_x && (projection.is_some() || indexed.is_some() || !inactive.is_empty());
            let mut uses_group = false;
            let mut uses_lid = false;
            let mut uses_lidx = false;
            for i in ir.blocks.iter().flat_map(|b| &b.code) {
                if let Op::Dx { opcode, .. } = i.op {
                    match opcode {
                        93 if pack_z_to_x => uses_tid = true,
                        94 => uses_group = true,
                        95 => uses_lid = true,
                        96 => uses_lidx = true,
                        _ => {}
                    }
                }
            }
            if uses_tid || uses_group || uses_lid || uses_lidx {
                writeln!(
                    s,
                    "  if (({} & {}u) != 0u) {{",
                    super::PF_SPEC_FLAGS_FC_NAME,
                    super::PF_SPEC_COALESCE_TG
                )
                .unwrap();
                if pack_z_to_x {
                    // Metal caps threadgroup depth at 64. Pack logical z=64
                    // groups contiguously along x (`[64 * kx, ky, 1]`) so every
                    // 32-lane SIMDgroup preserves exact logical membership.
                    s.push_str("    uint3 pf_t = tid;\n");
                    if uses_group {
                        s.push_str("    group = uint3(pf_t.x >> 6, pf_t.y, pf_t.z);\n");
                    }
                    if uses_lid {
                        s.push_str("    local_id = uint3(0u, 0u, pf_t.x & 63u);\n");
                    }
                    if uses_lidx {
                        s.push_str("    local_index = pf_t.x & 63u;\n");
                    }
                    if uses_tid {
                        s.push_str("    tid = uint3(pf_t.x >> 6, pf_t.y, (pf_t.z << 6) | (pf_t.x & 63u));\n");
                    }
                } else {
                    if uses_group {
                        writeln!(
                            s,
                            "    group = uint3(tid.x / {tx}u, tid.y / {ty}u, tid.z / {tz}u);"
                        )
                        .unwrap();
                    }
                    if uses_lid || uses_lidx {
                        writeln!(
                            s,
                            "    local_id = uint3(tid.x % {tx}u, tid.y % {ty}u, tid.z % {tz}u);"
                        )
                        .unwrap();
                    }
                    if uses_lidx {
                        writeln!(
                            s,
                            "    local_index = local_id.x + {tx}u * (local_id.y + {ty}u * local_id.z);"
                        )
                        .unwrap();
                    }
                }
                s.push_str("  }\n");
            }
        }
        super::TgCoalesce::SimdPacked(_) => {
            let [tx, ty, tz] = ir.threads;
            writeln!(
                s,
                "  uint pf_sub = 0u;\n  if (({} & {}u) != 0u) {{\n    pf_sub = local_index >> 5;\n    group = uint3(tid.x / {tx}u, tid.y / {ty}u, tid.z / {tz}u);\n    local_id = uint3(tid.x % {tx}u, tid.y % {ty}u, tid.z % {tz}u);\n    local_index = local_index & 31u;\n  }}",
                super::PF_SPEC_FLAGS_FC_NAME,
                super::PF_SPEC_COALESCE_TG
            )
            .unwrap();
        }
        super::TgCoalesce::GroupPacked(_) => {
            let [tx, ty, tz] = ir.threads;
            let orig_total = tx * ty * tz;
            writeln!(
                s,
                "  uint pf_sub = 0u;\n  if (({} & {}u) != 0u) {{\n    pf_sub = local_index / {orig_total}u;\n    group = uint3(tid.x / {tx}u, tid.y / {ty}u, tid.z / {tz}u);\n    local_id = uint3(tid.x % {tx}u, tid.y % {ty}u, tid.z % {tz}u);\n    local_index = local_index % {orig_total}u;\n  }}",
                super::PF_SPEC_FLAGS_FC_NAME,
                super::PF_SPEC_COALESCE_TG
            )
            .unwrap();
        }
    }
    let exit = if let Some((r, guard)) = projection {
        super::mip::prologue(&mut s, r, guard, plan.function_constants);
        super::mip::exit()
    } else if !inactive.is_empty() {
        super::inactive::prologue(&mut s, &inactive, plan)?;
        super::inactive::exit(&inactive)
    } else {
        if let Some(r) = indexed {
            super::indexed::prologue(&mut s, ir, r, &plan.access)?;
        }
        "return;".into()
    };
    super::memory::declarations_in(&mut s, ir, &plan.memory, Some(&lut_scope));
    body_reporting(&mut s, ir, plan, &exit, changes, |_, _, _| Ok(false))?;
    s.push_str("}\n");
    Ok((s, Vec::new()))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum ControlFlow {
    Structured,
    /// One guarded visit per source iteration, including crossing transfers.
    Scoped,
    BlockSelector,
}

/// Common stage body. Stage wrappers supply the exit (for example a return
/// of an output struct). Reject BlockSelector for convergence-sensitive ops.
#[cfg(test)]
pub(super) fn body(s: &mut String, ir: &Shader, plan: &Plan, exit: &str) -> Result<ControlFlow> {
    Ok(body_with_gradients_in(s, ir, plan, exit, None)?.0)
}

pub(super) fn body_in(
    s: &mut String,
    ir: &Shader,
    plan: &Plan,
    exit: &str,
    const_scope: &str,
) -> Result<ControlFlow> {
    Ok(body_with_gradients_in(s, ir, plan, exit, Some(const_scope))?.0)
}

pub(super) fn body_with_gradients_in(
    s: &mut String,
    ir: &Shader,
    plan: &Plan,
    exit: &str,
    const_scope: Option<&str>,
) -> Result<(ControlFlow, Vec<FragmentGradient>)> {
    super::memory::declarations_in(s, ir, &plan.memory, const_scope);
    body_in_scope(s, ir, plan, exit)
}

/// Wrappers with cooperative epilogues declare group storage outside the
/// scope that implements per-invocation returns.
pub(super) fn body_in_scope(
    s: &mut String,
    ir: &Shader,
    plan: &Plan,
    exit: &str,
) -> Result<(ControlFlow, Vec<FragmentGradient>)> {
    body_with(s, ir, plan, exit, |_, _, _| Ok(false))
}

/// Share the exact helper-lane boundary with optimizations of indexed
/// selections. A short acyclic suffix may still use the masked schedule.
pub(super) fn indexed_helpers(
    ir: &Shader,
    plan: &Plan,
) -> Result<Option<std::collections::BTreeSet<Id>>> {
    if !plan.no_fragment_faults
        && plan.indexed_draw().is_some()
        && super::graphics::uses_derivatives(ir)
    {
        Ok(Some(flow::masked_schedule(ir)?.before_last_gradient(ir)))
    } else {
        Ok(None)
    }
}

/// Keep CFG emission and simultaneous phi copies common to all stages.
pub(super) fn body_with(
    s: &mut String,
    ir: &Shader,
    plan: &Plan,
    exit: &str,
    stage: impl FnMut(&mut String, &mut String, &Inst) -> Result<bool>,
) -> Result<(ControlFlow, Vec<FragmentGradient>)> {
    body_reporting(s, ir, plan, exit, &mut Vec::new(), stage)
}

fn body_reporting(
    s: &mut String,
    ir: &Shader,
    plan: &Plan,
    exit: &str,
    changes: &mut Vec<super::Optimization>,
    mut stage: impl FnMut(&mut String, &mut String, &Inst) -> Result<bool>,
) -> Result<(ControlFlow, Vec<FragmentGradient>)> {
    // Linked stages can have their own semantic verifier. Never omit an
    // undefined edge copy without the same proof on the final graph.
    let guards = super::guards::verify(ir)?;
    let helpers = indexed_helpers(ir, plan)?;
    let gradients = if plan.no_fragment_faults {
        std::collections::BTreeMap::new()
    } else {
        gradients::lower(ir, plan, helpers.as_ref())?
    };
    let track_output = gradients.values().any(|site| site.final_selection);
    if track_output {
        s.push_str("  bool pf_output_lane = !quad_is_helper_thread();\n");
    }
    let indexed = plan.access.iter().any(|a| a.guarded_index());
    let vote = if plan.no_fragment_faults {
        None
    } else if plan.indexed_draw().is_some() {
        helpers.as_ref().map(|_| super::indexed::Vote::Quad)
    } else if indexed {
        super::indexed::Vote::for_shader(ir)
    } else {
        None
    };
    let masked = vote.is_some() || gradients.values().any(|site| site.info.masked);
    let mut sites = Vec::with_capacity(gradients.len());
    super::texture::gather_declarations(s, ir, plan);
    ir.sample_joins.declarations(s);
    plan.sample_guards.declare_footprints(s, ir, plan)?;
    plan.entry_words.verify(ir, plan)?;
    plan.constant_rows.verify(ir, plan)?;
    plan.checked_cbv.verify(ir, plan)?;
    if let Some(rotation) = &plan.rotated_exits {
        rotation.verify(ir, plan)?;
    }
    plan.guarded_floors.verify(ir, plan)?;
    plan.observed_halves.verify(ir, plan)?;
    plan.half_pairs.verify(ir, plan)?;
    plan.loop_values.declare(s, ir, plan, masked)?;
    plan.texture_updates.verify(ir, plan)?;
    plan.memory.verify_private_tables(ir)?;
    plan.output_vectors.declare(s, ir)?;
    let mut blocks = Vec::with_capacity(ir.blocks.len());
    let mut declarations = gather_runs::Declarations::default();
    let mut prefixes = ir.null_regions.splits();
    let mut split = None;
    for (n, b) in ir.blocks.iter().enumerate() {
        let mut collective = String::new();
        let mut text = String::with_capacity(32 * b.code.len());
        let needs_mask =
            masked && !plan.fragment_tail.blocks.contains(&n) && !plan.quad_read_loops.contains(n);
        let comment = if needs_mask {
            &mut collective
        } else {
            &mut text
        };
        writeln!(comment, "// block {n}").unwrap();
        if ir.sample_joins.skip_arm(n) {
            blocks.push(text);
            continue;
        }
        ir.sample_joins.prefix(&mut text, ir, plan, n)?;
        for (index, i) in b.code.iter().enumerate() {
            if plan.memory.masked_sync == Some((n, index)) {
                let mut barrier = String::new();
                instruction(&mut barrier, ir, plan, i).map_err(|e| e.at(i.loc))?;
                split = Some(flow::Split {
                    block: n,
                    prefix: std::mem::take(&mut text),
                    barrier,
                });
                continue;
            }
            if stage(s, &mut text, i).map_err(|e| e.at(i.loc))? {
                continue;
            }
            if track_output && matches!(i.op, Op::Dx { opcode: 82, .. }) {
                writeln!(
                    text,
                    "if ({}) {{ pf_output_lane = false; discard_fragment(); }}",
                    value(ir, i.args[0])?
                )
                .unwrap();
                continue;
            }
            if let Some(id) = i.result {
                if plan.memory.omitted_value(id)
                    || plan.load_lanes.get(&id) == Some(&0)
                    || plan.paired_zero.elided(id)
                    || matches!(
                        plan.fusions.get(&id),
                        Some(super::fused::Action::Product | super::fused::Action::Intermediate)
                    )
                {
                    continue;
                }
                let ty = ir.ty(id)?;
                if matches!(
                    i.op,
                    Op::Dx {
                        opcode: super::ray_query::ALLOCATE,
                        ..
                    }
                ) {
                    writeln!(s, "  PFIntersectionQuery q{id};").unwrap();
                    writeln!(s, "  PFRayQuery<{}u> v{id};", ir.uint(i.args[0])?).unwrap();
                } else if let Some(color) = plan.sample_components.get(&id) {
                    writeln!(s, "  {} v{id};", color.msl()).unwrap();
                } else if plan.prepared_gradients && plan.shared_gradients.contains(&id) {
                    writeln!(s, "  {} v{id};", plan.prepared_color.msl()).unwrap();
                } else if guards.leader_only.contains(&id) {
                    // An observable broadcast always has a defining leader.
                    // Metal still passes the other lanes' storage by value.
                    writeln!(
                        s,
                        "  {} v{id} = {{}}; // leader-only phi",
                        msl_type_for(ty, plan.native_min_float)?
                    )
                    .unwrap();
                } else if guards.carried.contains(&id) {
                    // Parallel copies and total scalar operations still read
                    // this temporary. No observable use can see those bits.
                    writeln!(
                        s,
                        "  {} v{id} = {{}}; // unobserved phi copies",
                        msl_type_for(ty, plan.native_min_float)?
                    )
                    .unwrap();
                } else if plan.structured_words.contains_key(&id)
                    && plan.record_reads.leader(id).is_some()
                {
                    // Every user extracts a fixed lane. Array elements
                    // give each word its own lifetime. A partially written
                    // vector can keep all four lanes live around a loop.
                    let scalar = match ty {
                        Ty::Resource(Scalar::F32) => "float",
                        Ty::Resource(Scalar::U32) => "uint",
                        _ => return Err(invalid("unexpected compute field type")),
                    };
                    writeln!(s, "  {scalar} v{id}[4];").unwrap();
                } else if ty != Ty::Handle && !plan.memory.discarded_atomics.contains(&id) {
                    let start = s.len();
                    writeln!(s, "  {} v{id};", msl_type_for(ty, plan.native_min_float)?).unwrap();
                    if plan.gather_switch {
                        declarations.record(n, &i.op, start..s.len());
                    }
                }
                if plan.paired_zero.fallback(&mut text, ir, plan, id)? {
                    continue;
                }
                if ir
                    .sample_runs
                    .emit(&mut text, ir, plan, i)
                    .map_err(|e| e.at(i.loc))?
                {
                    continue;
                }
                if matches!(i.op, Op::Dx { opcode: 73, .. })
                    && plan
                        .gather_runs
                        .emit(&mut text, ir, plan, &b.code, id)
                        .map_err(|e| e.at(i.loc))?
                {
                    continue;
                }
                if let Some(site) = gradients.get(&id) {
                    sites.push(site.info);
                    if site.info.masked {
                        flow::flush_active(&mut collective, &mut text);
                        collective.push_str(&site.code);
                    } else {
                        text.push_str(&site.code);
                    }
                    continue;
                }
            }
            if plan
                .level_runs
                .emit(&mut text, ir, plan, i)
                .map_err(|e| e.at(i.loc))?
            {
                continue;
            }
            if let Some((id, rank)) = i
                .result
                .and_then(|id| plan.quad_read_loops.rank(id).map(|rank| (id, rank)))
            {
                let row = super::indexed::selection(plan, i)
                    .ok_or_else(|| invalid("missing quad loop texture selection"))?;
                super::indexed::draw::select_iteration(&mut text, plan, row, id, rank)?;
            } else if indexed
                && !i
                    .result
                    .is_some_and(|id| plan.reused_texture_slots.contains(&id))
            {
                if let Some(a) = super::indexed::selection(plan, i) {
                    let draw = plan.indexed_draw().is_some();
                    let quad = helpers.as_ref().is_some_and(|ids| {
                        super::graphics::derivative(i)
                            || i.result.is_some_and(|id| ids.contains(&id))
                    });
                    let dst = if quad || !draw && vote.is_some() {
                        flow::flush_active(&mut collective, &mut text);
                        &mut collective
                    } else {
                        &mut text
                    };
                    if draw {
                        use super::indexed::draw::{self, Selection};
                        let site = if quad {
                            Selection::Quad
                        } else {
                            Selection::Lane(i.result)
                        };
                        draw::select(dst, ir, plan, a, site)?;
                    } else {
                        super::indexed::select(dst, a, vote)?;
                    }
                }
            }
            if let Some(id) = i.result {
                if !prefixes.is_empty() {
                    if let Some(prefix) = prefixes.get_mut(&id) {
                        *prefix = std::mem::take(&mut text);
                    }
                }
                ir.null_regions.open(&mut text, plan, n, i)?;
                if plan
                    .record_reads
                    .emit(&mut text, ir, plan, &b.code, index, id)?
                {
                    continue;
                }
                if plan.texture_loads.emit(&mut text, ir, plan, &b.code, id)? {
                    continue;
                }
            }
            if let Some(edge) = plan.texture_updates.edge(n, index) {
                edge.emit(&mut text, ir, plan, i).map_err(|e| e.at(i.loc))?;
                continue;
            }
            let guard = guards.store_condition(i);
            if let Some((flag, nonzero)) = guard {
                let test = if nonzero { "!=" } else { "==" };
                writeln!(text, "if (v{flag} {test} 0u) {{ // guarded shared store").unwrap();
            }
            let finish = plan.loop_values.open(&mut text, n, index);
            if matches!(i.op, Op::Dx { opcode: 62, .. }) {
                plan.array_levels
                    .open(&mut text, ir, plan, &b.code[index..])?;
                plan.paired_zero
                    .open(&mut text, ir, plan, &b.code[index..])?;
                plan.view_runs.open(&mut text, ir, plan, &b.code[index..])?;
            }
            instruction(&mut text, ir, plan, i).map_err(|e| e.at(i.loc))?;
            if matches!(i.op, Op::Dx { opcode: 62, .. }) {
                plan.paired_zero.close(&mut text, i.result);
                plan.view_runs.close(&mut text, i.result);
                plan.array_levels.close(&mut text, i.result);
            }
            if let Some(id) = finish {
                writeln!(text, "  pf_ready{id} = true;\n}}").unwrap();
            }
            if guard.is_some() {
                text.push_str("}\n");
            }
        }
        if needs_mask {
            flow::flush_active(&mut collective, &mut text);
            blocks.push(collective);
        } else {
            if !collective.is_empty() {
                return Err(invalid("unexpected collective in an independent block"));
            }
            blocks.push(text);
        }
    }
    ir.null_regions.schedule(&mut blocks, prefixes)?;
    if masked {
        flow::write_masked(
            s,
            ir,
            &blocks,
            exit,
            vote,
            &plan.fragment_tail,
            &plan.quad_read_loops,
        )?;
        return Ok((ControlFlow::Scoped, sites));
    }
    let convergent = plan.memory.group_sync || super::graphics::uses_derivatives(ir);
    let flow = flow::write(
        s,
        ir,
        &blocks,
        exit,
        convergent,
        split,
        plan,
        declarations,
        changes,
    )?;
    if flow == ControlFlow::BlockSelector && plan.memory.group_sync {
        return Err(unsupported(
            "group synchronization requires structured control flow",
        ));
    }
    Ok((flow, sites))
}

pub(super) fn msl_type(ty: Ty) -> Result<&'static str> {
    msl_type_for(ty, false)
}

pub(super) fn msl_type_for(ty: Ty, native_half: bool) -> Result<&'static str> {
    Ok(match ty {
        BOOL => "bool",
        Ty::Pointer { .. } => "uint",
        Ty::CompareExchange | Ty::SplitDouble => "uint2",
        UINT => "uint",
        ULONG | DOUBLE => "ulong",
        FLOAT => "float",
        MIN_FLOAT if native_half => "half",
        MIN_FLOAT => "float",
        Ty::Resource(Scalar::F32) | Ty::CBuffer(Scalar::F32) => "float4",
        Ty::Resource(Scalar::U32) | Ty::CBuffer(Scalar::U32) | Ty::Dimensions | Ty::Mask => "uint4",
        _ => return Err(unsupported(format!("MSL value type {ty:?}"))),
    })
}

pub(super) fn value(ir: &Shader, id: Id) -> Result<String> {
    value_for(ir, id, false)
}

pub(super) fn value_for(ir: &Shader, id: Id, native_half: bool) -> Result<String> {
    let v = ir.value(id)?;
    if let Data::Address { bytes, .. } = v.data {
        return Ok(format!("{bytes}u"));
    }
    if matches!(v.data, Data::Result) {
        return Ok(format!("v{id}"));
    }
    literal_for(v.ty, ir.bits(id)?, native_half)
}

fn literal(ty: Ty, bits: u64) -> Result<String> {
    literal_for(ty, bits, false)
}

fn literal_for(ty: Ty, bits: u64, native_half: bool) -> Result<String> {
    if matches!(ty, ULONG | DOUBLE) {
        return Ok(format!("0x{bits:016x}ul"));
    }
    let bits = u32::try_from(bits).map_err(|_| invalid("literal exceeds u32"))?;
    Ok(match ty {
        BOOL => (bits != 0).to_string(),
        UINT => format!("{bits}u"),
        FLOAT => format!("as_type<float>(0x{bits:08x}u)"),
        MIN_FLOAT if native_half => format!("half(as_type<float>(0x{bits:08x}u))"),
        MIN_FLOAT => format!("as_type<float>(0x{bits:08x}u)"),
        _ => return Err(unsupported(format!("literal {ty:?}"))),
    })
}

pub(super) use super::arrays::table;

/// The linked ray emitter checks GPU-supplied local root addresses against
/// resident ranges using the very same offset as the memory operation.
pub(super) fn buffer_offset(ir: &Shader, i: &Inst, kind: Kind) -> Result<String> {
    let v = |n: usize| value(ir, i.args[n]);
    Ok(match kind {
        Kind::ConstantBuffer { .. } => format!("ulong({}) * 16ul", v(1)?),
        Kind::Raw => format!("ulong({})", v(1)?),
        Kind::Structured { stride } => {
            format!("ulong({}) * {stride}ul + ulong({})", v(1)?, v(2)?)
        }
        _ => return Err(invalid("non-buffer binding")),
    })
}

/// 32-bit word index for unchecked `compat_fast` D3D12 buffer accesses.
/// Avoids 64-bit `mul i64` / `lshr i64` loop address arithmetic on Apple AGX
/// GPUs (matching Apple MSC's 32-bit indexing) when `PF_SPEC_UNCHECKED_BUFFERS`
/// is baked and the byte offset stays within D3D12's 32-bit view bounds.
fn buffer_word_u32(ir: &Shader, i: &Inst, kind: Kind) -> Result<String> {
    let v = |n: usize| value(ir, i.args[n]);
    Ok(match kind {
        Kind::ConstantBuffer { .. } => format!("uint({}) * 4u", v(1)?),
        Kind::Raw => format!("uint({}) >> 2", v(1)?),
        Kind::Structured { stride } if stride % 4 == 0 => {
            let sw = stride / 4;
            match ir.uint(i.args[2]) {
                Ok(0) => format!("uint({}) * {sw}u", v(1)?),
                Ok(off) => format!("uint({}) * {sw}u + {}u", v(1)?, off / 4),
                Err(_) => format!("uint({}) * {sw}u + (uint({}) >> 2)", v(1)?, v(2)?),
            }
        }
        Kind::Structured { stride } => {
            format!("(uint({}) * {stride}u + uint({})) >> 2", v(1)?, v(2)?)
        }
        _ => return Err(invalid("non-buffer binding")),
    })
}

fn read_only_constant(plan: &Plan, r: &ResourceAccess) -> bool {
    // D3D12 CBVs are bounded to 64 KiB and fit the AGX constant cache. Under
    // `compat_fast`, route Raw/Structured SRV buffers (which can exceed 64 KiB
    // or use divergent per-thread indices such as froxel grids and geometry
    // pools) through `const device` (`addrspace(1)`), matching Apple MSC.
    (r.class == Class::Cbv || (r.class == Class::Srv && !plan.compat_fast))
        && !r.write
        && !r.atomic
        && !r.globally_coherent
        && !r.raster_ordered
        && !r.counter
        && !super::memory::atomic::may_alias_for(&plan.access, r, plan.compat)
}

fn read_only_device(plan: &Plan, r: &ResourceAccess) -> bool {
    plan.compat_fast
        && r.class == Class::Srv
        && !r.write
        && !r.atomic
        && !r.globally_coherent
        && !r.raster_ordered
        && !r.counter
}

pub(super) fn buffer_ptr_space(plan: &Plan, r: &ResourceAccess) -> &'static str {
    if r.guarded_raw || plan.ordered.typed(r) || r.globally_coherent {
        "device"
    } else if read_only_constant(plan, r) {
        "constant"
    } else if read_only_device(plan, r) {
        "const device"
    } else {
        "device"
    }
}

pub(super) fn field_align(stride: u32, field_bytes: u32) -> u32 {
    let sa = super::pf_spec_structured_align(stride);
    let fa = if field_bytes % 16 == 0 {
        16
    } else if field_bytes % 8 == 0 {
        8
    } else {
        4
    };
    sa.min(fa)
}

/// Emit a vectorized 32-bit-lane load from `base_ptr` when `mask` and byte
/// alignment `align` allow a `uint4` or `uint2` transfer.
pub(super) fn emit_vec_load(
    s: &mut String,
    indent: &str,
    id: Id,
    component: &str,
    space: &str,
    base_ptr: &str,
    mask: u32,
    align: u32,
    overread_16: bool,
) -> bool {
    // Assign lane-by-lane from a typed vector temporary so both `float4` and
    // scalarized `float[4]` SSA declarations accept the vectorized load.
    if align >= 16
        && (mask == 0b1111
            || (overread_16 && mask.count_ones() >= 2 && mask != 0b0011 && mask != 0b1100))
    {
        writeln!(
            s,
            "{indent}{component}4 pf_v = as_type<{component}4>(*reinterpret_cast<{space} uint4*>({base_ptr}));"
        )
        .unwrap();
        write!(s, "{indent}").unwrap();
        let mut first = true;
        for lane in 0..4u32 {
            if mask & (1 << lane) != 0 {
                if !first {
                    s.push(' ');
                }
                write!(s, "v{id}[{lane}] = pf_v[{lane}];").unwrap();
                first = false;
            }
        }
        s.push('\n');
        return true;
    }
    if align >= 8 && matches!(mask, 0b0011 | 0b0111 | 0b1100) {
        if mask & 0b0011 == 0b0011 {
            writeln!(
                s,
                "{indent}{component}2 pf_v = as_type<{component}2>(*reinterpret_cast<{space} uint2*>({base_ptr}));\n\
                 {indent}v{id}[0] = pf_v[0]; v{id}[1] = pf_v[1];"
            )
            .unwrap();
            if mask == 0b0111 {
                writeln!(
                    s,
                    "{indent}v{id}[2] = as_type<{component}>(({base_ptr})[2]);"
                )
                .unwrap();
            }
        } else {
            writeln!(
                s,
                "{indent}{component}2 pf_v = as_type<{component}2>(*reinterpret_cast<{space} uint2*>(({base_ptr}) + 2));\n\
                 {indent}v{id}[2] = pf_v[0]; v{id}[3] = pf_v[1];"
            )
            .unwrap();
        }
        return true;
    }
    false
}

fn emit_vec_store(
    s: &mut String,
    indent: &str,
    base_ptr: &str,
    vals: &[Option<String>; 4],
    mask: u32,
    align: u32,
) -> bool {
    if mask == 0b1111 && align >= 16 {
        let [Some(x), Some(y), Some(z), Some(w)] = vals else {
            return false;
        };
        writeln!(
            s,
            "{indent}*reinterpret_cast<device uint4*>({base_ptr}) = uint4(as_type<uint>({x}), as_type<uint>({y}), as_type<uint>({z}), as_type<uint>({w}));"
        )
        .unwrap();
        return true;
    }
    if align >= 8 && matches!(mask, 0b0011 | 0b0111 | 0b1100) {
        if mask & 0b0011 == 0b0011 {
            let (Some(x), Some(y)) = (&vals[0], &vals[1]) else {
                return false;
            };
            writeln!(
                s,
                "{indent}*reinterpret_cast<device uint2*>({base_ptr}) = uint2(as_type<uint>({x}), as_type<uint>({y}));"
            )
            .unwrap();
            if mask == 0b0111 {
                let Some(z) = &vals[2] else {
                    return false;
                };
                writeln!(s, "{indent}({base_ptr})[2] = as_type<uint>({z});").unwrap();
            }
        } else {
            let (Some(z), Some(w)) = (&vals[2], &vals[3]) else {
                return false;
            };
            writeln!(
                s,
                "{indent}*reinterpret_cast<device uint2*>(({base_ptr}) + 2) = uint2(as_type<uint>({z}), as_type<uint>({w}));"
            )
            .unwrap();
        }
        return true;
    }
    false
}

pub(super) fn bound_buffer(s: &mut String, plan: &Plan, r: &ResourceAccess) -> Result<()> {
    let words = if plan.indexed_draw().is_some() {
        "pf_draw_words"
    } else {
        "root"
    };
    let layout = plan.ordered.typed(r).then_some(&plan.ordered);
    buffer_argument(
        s,
        r,
        layout,
        words,
        layout.is_none() && read_only_constant(plan, r),
        layout.is_none() && read_only_device(plan, r),
    )
}

// Atomic paths only use ordinary arguments. Layout construction rejects
// interlocked accesses to an ordered member or one of its typed siblings.
pub(super) fn buffer(s: &mut String, r: &ResourceAccess) -> Result<()> {
    buffer_argument(s, r, None, "root", false, false)
}

fn buffer_argument(
    s: &mut String,
    r: &ResourceAccess,
    layout: Option<&super::raster_order::Layout>,
    constants: &str,
    read_only_const: bool,
    read_only_dev: bool,
) -> Result<()> {
    if r.raster_ordered && layout.is_none() {
        return Err(invalid(
            "ordered buffer requires the typed fragment argument",
        ));
    }
    let (address, buffer_type, space, qualifier) = if r.globally_coherent {
        ("PFCoherentAddress", "PFCoherentBuffer", "device", "coherent(device) ")
    } else if read_only_const {
        ("PFConstantAddress", "PFReadBuffer", "constant", "")
    } else if read_only_dev {
        ("PFReadDeviceAddress", "PFReadDeviceBuffer", "device", "const ")
    } else {
        ("PFAddress", "PFBuffer", "device", "")
    };
    match r.binding {
        Binding::Constants { offset, words } => {
            let ptr = if layout.is_some() {
                format!("pf_ordered_root->b{offset}")
            } else {
                format!("{constants} + {}", offset / 4)
            };
            writeln!(
                s,
                "    constant uint* p = {ptr};\n    ulong size = {}ul;",
                u64::from(words) * 4
            )
            .unwrap();
        }
        Binding::Root { offset } => {
            let ptr = if layout.is_some() {
                format!("pf_ordered_root->b{offset}")
            } else {
                format!(
                    "reinterpret_cast<constant {address}*>(root + {})->data",
                    offset / 4
                )
            };
            let size = match r.kind {
                Kind::ConstantBuffer { bytes } => format!("{bytes}ul"),
                _ => "~0ul".into(), // D3D root SRV/UAV carries only a GPU address.
            };
            writeln!(
                s,
                "    {qualifier}{space} uint* p = {ptr};\n    ulong size = {size};"
            )
            .unwrap();
        }
        _ => {
            let (ty, slot) = match layout {
                Some(layout) => ("auto", layout.slot(r)?),
                None => (buffer_type, table(r, buffer_type)?),
            };
            writeln!(s, "    constant {ty}& slot = {slot};\n    {qualifier}{space} uint* p = slot.data;\n    ulong size = uint(slot.meta);").unwrap();
        }
    }
    Ok(())
}

// Stream ordinary SSA names directly into the instruction. Keep one spelling
// for constants, addresses and their validation errors.
fn operand(ir: &Shader, id: Id) -> Result<impl std::fmt::Display> {
    operand_for(ir, id, false)
}

fn operand_for(ir: &Shader, id: Id, native_half: bool) -> Result<impl std::fmt::Display> {
    let text = if matches!(ir.value(id)?.data, Data::Result) {
        None
    } else {
        Some(value_for(ir, id, native_half)?)
    };
    Ok(std::fmt::from_fn(move |f| match &text {
        Some(text) => f.write_str(text),
        None => write!(f, "v{id}"),
    }))
}

fn assign(s: &mut String, i: &Inst, expr: impl std::fmt::Display) -> Result<()> {
    let id = i.result.ok_or_else(|| invalid("missing result"))?;
    writeln!(s, "  v{id} = {expr};").unwrap();
    Ok(())
}

fn binary(
    s: &mut String,
    ir: &Shader,
    i: &Inst,
    ty: Ty,
    code: u32,
    native_half: bool,
) -> Result<()> {
    let x = operand_for(ir, i.args[0], native_half)?;
    let y = operand_for(ir, i.args[1], native_half)?;
    if ty == DOUBLE {
        return match code {
            2 => assign(s, i, format_args!("pf_dmul({x}, {y})")),
            _ => Err(invalid("unverified double operation")),
        };
    }
    if ty == FLOAT && code == 6 {
        return assign(s, i, format_args!("fmod({x}, {y})"));
    }
    let sym = match code {
        0 => "+",
        1 => "-",
        2 => "*",
        3 | 4 => "/",
        5 | 6 => "%",
        7 => "<<",
        8 | 9 => ">>",
        10 => "&",
        11 => "|",
        12 => "^",
        _ => return Err(invalid("unverified binary operation")),
    };
    if ty == UINT && matches!(code, 4 | 6 | 9) {
        assign(
            s,
            i,
            format_args!("as_type<uint>(as_type<int>({x}) {sym} as_type<int>({y}))"),
        )
    } else {
        assign(s, i, format_args!("({x} {sym} {y})"))
    }
}

fn cast(
    s: &mut String,
    ir: &Shader,
    i: &Inst,
    ty: Ty,
    code: u32,
    native_half: bool,
) -> Result<()> {
    let src = ir.ty(i.args[0])?;
    let x = operand_for(ir, i.args[0], native_half)?;
    match code {
        0 if ty == UINT => assign(s, i, format_args!("uint({x})")),
        0 => assign(s, i, format_args!("(({x} & 1u) != 0u)")),
        1 if ty == ULONG => assign(s, i, format_args!("ulong({x})")),
        1 => assign(s, i, format_args!("uint({x})")),
        2 => assign(s, i, format_args!("(0u - uint({x}))")),
        3 => assign(s, i, format_args!("pf_ftou({x})")),
        4 => assign(s, i, format_args!("pf_ftoi({x})")),
        5 => assign(s, i, format_args!("float({x})")),
        6 => assign(s, i, format_args!("float(as_type<int>({x}))")),
        // Under strict mode legacy minimum precision executes at full float
        // precision; under compat fast-math it stays native `half` in SSA.
        7 if src == FLOAT && ty == MIN_FLOAT => {
            if native_half {
                assign(s, i, format_args!("half({x})"))
            } else {
                assign(s, i, x)
            }
        }
        8 if src == MIN_FLOAT && ty == FLOAT => {
            if native_half {
                assign(s, i, format_args!("float({x})"))
            } else {
                assign(s, i, x)
            }
        }
        7 if src == DOUBLE && ty == FLOAT => assign(s, i, format_args!("pf_dtof({x})")),
        8 if src == FLOAT && ty == DOUBLE => assign(s, i, format_args!("pf_ftod({x})")),
        11 => assign(s, i, format_args!("as_type<{}>({x})", msl_type(ty)?)),
        _ => Err(invalid("unverified cast")),
    }
}

fn compare(
    s: &mut String,
    ir: &Shader,
    i: &Inst,
    pred: u32,
    native_half: bool,
) -> Result<()> {
    let x = operand_for(ir, i.args[0], native_half)?;
    let y = operand_for(ir, i.args[1], native_half)?;
    // LLVM distinguishes ordered != and unordered ==. MSL comparisons with
    // NaNs are false except for != when compiled without fast math.
    let unordered = std::fmt::from_fn(|f| write!(f, "(isnan({x}) || isnan({y}))"));
    match pred {
        0 => assign(s, i, "false"),
        15 => assign(s, i, "true"),
        1 | 32 => assign(s, i, format_args!("({x} == {y})")),
        6 => assign(s, i, format_args!("(!{unordered} && {x} != {y})")),
        7 => assign(s, i, format_args!("!{unordered}")),
        8 => assign(s, i, unordered),
        9 => assign(s, i, format_args!("({unordered} || {x} == {y})")),
        14 | 33 => assign(s, i, format_args!("({x} != {y})")),
        2..=5 | 10..=13 | 34..=41 => {
            let symbol = [">", ">=", "<", "<="][((pred - 2) % 4) as usize];
            match pred {
                10..=13 => assign(s, i, format_args!("({unordered} || {x} {symbol} {y})")),
                38..=41 => assign(
                    s,
                    i,
                    format_args!("(as_type<int>({x}) {symbol} as_type<int>({y}))"),
                ),
                _ => assign(s, i, format_args!("({x} {symbol} {y})")),
            }
        }
        _ => unreachable!("verified comparison predicate"),
    }
}

pub(super) fn instruction(s: &mut String, ir: &Shader, plan: &Plan, i: &Inst) -> Result<()> {
    let ty = i.result.map(|id| ir.values[id].ty).unwrap_or(Ty::Void);
    let is_precise = plan.fast_math
        && (ir.precise.contains(&i.loc)
            || matches!((&i.op, ty), (Op::Binary { flags: 0, .. }, FLOAT | MIN_FLOAT))
            || matches!(
                i.op,
                Op::Compare {
                    predicate: 0..=15,
                    flags: 0
                }
            ));
    if is_precise {
        let mut inner = String::new();
        instruction_inner(&mut inner, ir, plan, i, false)?;
        s.push_str("  {\n#pragma METAL fp math_mode(safe)\n#pragma clang fp contract(off)\n#pragma METAL fp contract(off)\n");
        s.push_str(&inner);
        s.push_str("  }\n");
        return Ok(());
    }
    instruction_inner(s, ir, plan, i, plan.fast_math)
}

fn instruction_inner(
    s: &mut String,
    ir: &Shader,
    plan: &Plan,
    i: &Inst,
    fast: bool,
) -> Result<()> {
    let a = &i.args;
    let nh = plan.native_min_float;
    let v = |j: usize| value_for(ir, a[j], nh);
    let resource = |j: usize| &plan.access[plan.handles[&a[j]]];
    let ty = i.result.map(|id| ir.values[id].ty).unwrap_or(Ty::Void);
    if ty == Ty::Handle {
        return Ok(());
    } // Resolved symbolically in Plan.
    super::inactive::comparison(s, plan, i.result);
    if let Some(id) = i.result {
        if plan.extrema.folds.contains(&id) {
            let op = if matches!(i.op, Op::Dx { opcode: 35, .. }) {
                "fmax"
            } else {
                "fmin"
            };
            return assign(s, i, format_args!("metal::{op}({}, {})", v(0)?, v(1)?));
        }
        if let Some(&seed) = plan.extrema.skip.get(&id) {
            return assign(
                s,
                i,
                format_args!("({} ? {} : {})", v(0)?, value(ir, seed)?, v(2)?),
            );
        }
        if let Some(&root) = plan.extrema.seeds.get(&id) {
            return assign(
                s,
                i,
                format_args!(
                    "(select({0}, {1}, isnan({0})) + {2})",
                    v(0)?,
                    value(ir, root)?,
                    v(1)?
                ),
            );
        }
    }
    let expr = match i.op {
        Op::Vector(_) => return Err(super::invalid("unexpanded vector instruction")),
        Op::Memory(ref op) => {
            return super::memory::emit(s, ir, &plan.memory, i, op, plan.compat, nh)
        }
        Op::Phi(_) => return Ok(()),
        // Common subexpression elimination can give icmp the same verified
        // SSA value twice. Only equality and inclusive bounds then hold.
        // Keep fcmp separate since a value can be unordered with itself.
        Op::Compare {
            predicate: p @ 32..=41,
            ..
        } if a[0] == a[1] => matches!(p, 32 | 35 | 37 | 39 | 41).to_string(),
        Op::Compare { predicate, .. } => {
            if let Some(&(fraction, result)) = i.result.and_then(|id| plan.fraction_tests.get(&id))
            {
                // Preserve the SSA use if this was the only consumer.
                format!("((void){}, {result})", value(ir, fraction)?)
            } else if fast && predicate == 6 {
                format!("({} != {})", v(0)?, v(1)?)
            } else if fast && predicate == 9 {
                format!("({} == {})", v(0)?, v(1)?)
            } else if (fast || plan.complement_comparisons) && matches!(predicate, 10..=13) {
                // MSL relations are false on a NaN. Invert the opposite
                // ordered relation for an unordered inequality.
                let opposite = ["<=", "<", ">=", ">"][(predicate - 10) as usize];
                format!("!({} {opposite} {})", v(0)?, v(1)?)
            } else {
                return compare(s, ir, i, predicate, nh);
            }
        }
        Op::Select if i.result.is_some_and(|id| plan.positive_roots.contains(&id)) => {
            // fmax discards the NaN. Clear the sign even on a tied zero.
            format!("abs(metal::fmax(0.0f, {}))", v(1)?)
        }
        Op::Select => match plan.output_vectors.select(s, ir, i)? {
            Some(expr) => expr,
            None => {
                let cond = operand_for(ir, a[0], nh)?;
                let yes = operand_for(ir, a[1], nh)?;
                let no = operand_for(ir, a[2], nh)?;
                return assign(s, i, format_args!("({cond} ? {yes} : {no})"));
            }
        },
        Op::Binary { code: 10, .. }
            if i.result.is_some_and(|id| plan.guarded_floors.omit_mask(id)) =>
        {
            v(0)?
        }
        Op::Cast(3) if i.result.is_some_and(|id| plan.guarded_floors.direct(id)) => {
            format!("uint({})", v(0)?)
        }
        Op::Binary { code, .. } => match i.result.and_then(|id| plan.fusions.get(&id)) {
            Some(super::fused::Action::Sum(sum)) => sum.expression(ir)?,
            Some(super::fused::Action::Chain(chain)) => chain.expression(ir)?,
            Some(super::fused::Action::Product | super::fused::Action::Intermediate) => {
                return Err(invalid("unexpected standalone contracted product"));
            }
            None if i
                .result
                .is_some_and(|id| plan.quantized_divisions.contains(&id)) =>
            {
                format!("pf_quant_ratio({}, {})", v(0)?, v(1)?)
            }
            None if i.result.is_some_and(|id| plan.unit_ratios.contains(&id)) => {
                format!("pf_unit_ratio({})", v(1)?)
            }
            None if i.result.is_some_and(|id| plan.reciprocals.contains(&id)) => {
                format!("pf_ratio({}, {})", v(0)?, v(1)?)
            }
            None => return binary(s, ir, i, ty, code, nh),
        },
        Op::Cast(3) if fast => format!("uint({})", v(0)?),
        Op::Cast(4) if fast => format!("as_type<uint>(int({}))", v(0)?),
        Op::Cast(3) => match i.result.and_then(|id| plan.coordinate_casts.get(&id)) {
            Some(super::optimize::CoordinateCast::Direct) => format!("uint({})", v(0)?),
            Some(super::optimize::CoordinateCast::ClampLow) => {
                format!("uint(max(0.0f, {}))", v(0)?)
            }
            None => return cast(s, ir, i, ty, 3, nh),
        },
        Op::Cast(code) => return cast(s, ir, i, ty, code, nh),
        Op::Extract(1) if ir.ty(a[0])? == Ty::CompareExchange => format!("({}.y != 0u)", v(0)?),
        Op::Extract(0)
            if plan.sample_components.get(&a[0]) == Some(&super::texture::GradientColor::Red) =>
        {
            v(0)?
        }
        Op::Extract(0)
            if plan.prepared_gradients
                && plan.prepared_color == super::texture::GradientColor::Red
                && plan.shared_gradients.contains(&a[0]) =>
        {
            v(0)?
        }
        Op::Extract(index) => {
            return assign(s, i, format_args!("{}[{index}]", operand(ir, a[0])?));
        }
        Op::Dx { opcode: 101, .. } => format!("(ulong({}) | (ulong({}) << 32))", v(0)?, v(1)?),
        Op::Dx { opcode: 102, .. } => format!("uint2(uint({0}), uint({0} >> 32))", v(0)?),
        Op::Dx {
            opcode: op @ (4 | 5 | 97..=100 | 108),
            ..
        } if ir.geometry.is_some() => {
            return super::geometry::instruction(s, ir, i, op);
        }
        Op::Dx { opcode, .. }
            if super::tessellation::handles(opcode) && ir.tessellation.is_some() =>
        {
            return ir
                .tessellation
                .as_ref()
                .unwrap()
                .instruction(s, ir, i, opcode);
        }
        Op::Dx {
            opcode: op @ 168..=173,
            ..
        } => {
            return ir
                .mesh
                .as_ref()
                .ok_or_else(|| invalid("missing mesh stage"))?
                .instruction(s, ir, i, op, plan.direct_mesh_export, plan.compat_fast);
        }
        Op::Dx { opcode, .. } if wave::is_opcode(opcode) => return wave::emit(s, ir, i, opcode),
        Op::Dx { opcode, .. } if super::graphics::handles(opcode) && ir.graphics.is_some() => {
            return super::graphics::instruction(s, ir, plan, i, opcode);
        }
        Op::Dx { opcode: 70, .. } => {
            let dest = plan.memory.atomic_destination(i)?;
            return super::memory::uav::update(s, ir, i, resource(0), dest);
        }
        Op::Dx {
            opcode: op @ (78 | 79),
            ..
        } => {
            let dest = plan.memory.atomic_destination(i)?;
            return super::memory::atomic::emit(s, ir, i, op, resource(0), dest);
        }
        Op::Dx {
            opcode: op @ (80 | 244 | 245),
            ..
        } => {
            return super::memory::barrier::emit(s, ir, i, op, plan);
        }
        // MSL §6.3 allows a fast variant with undefined NaN behavior.
        // Request the precise operation explicitly, even in a fast DXIL module.
        Op::Dx { opcode: 7, .. }
            if plan
                .native_saturates
                .as_ref()
                .zip(i.result)
                .is_some_and(|(allowed, id)| allowed.contains(&id)) =>
        {
            format!("metal::precise::saturate({})", v(0)?)
        }
        Op::Dx { opcode: 7, .. } if plan.ordered_saturate => {
            let x = v(0)?;
            let bounded = i
                .result
                .is_some_and(|id| plan.bounded_saturates.contains(&id));
            // The numeric maximum maps a NaN and both signs of zero to
            // +0. Nonnegative binary32 encodings then sort as unsigned
            // integers. Keep the cap in that domain. On Apple9, float
            // min(max(...)) folded through 1 - saturate(NaN) can return
            // zero instead of one even with safe math enabled.
            match (plan.numeric_saturate, bounded) {
                (true, true) => format!("metal::fmax(0.0f, {x})"),
                (true, false) => format!(
                    "as_type<float>(min(as_type<uint>(metal::fmax(0.0f, {x})), 0x3f800000u))"
                ),
                (false, true) => format!("select(0.0f, {x}, {x} > 0.0f)"),
                (false, false) => format!("select(0.0f, min(1.0f, {x}), {x} > 0.0f)"),
            }
        }
        Op::Dx { opcode: 22, .. }
            if i.result
                .is_some_and(|id| plan.coordinate_fractions.contains(&id)) =>
        {
            format!("fract({})", v(0)?)
        }
        Op::Dx { opcode: 22, .. } if plan.predicated_scalars.is_some() => {
            format!("pf_fract({})", v(0)?)
        }
        Op::Dx { opcode: 46, .. } if plan.fuse_mad => {
            format!("fma({}, {}, {})", v(0)?, v(1)?, v(2)?)
        }
        Op::Dx {
            opcode: 54..=56, ..
        } if plan.fuse_dots => {
            // DXIL lays out both vectors consecutively. Round the X product
            // first; fusing it instead of Y gives a different residual.
            let n = a.len() / 2;
            let mut sum = format!("({} * {})", v(0)?, v(n)?);
            for lane in 1..n {
                sum = format!("fma({}, {}, {sum})", v(lane)?, v(n + lane)?);
            }
            sum
        }
        Op::Dx { opcode: 131, .. } if plan.half_pairs.emit(s, i.result) => return Ok(()),
        Op::Dx { opcode: 131, .. } if plan.observed_halves.contains(i.result) => {
            format!("pf_observed_half({})", v(0)?)
        }
        Op::Dx { opcode: 130, .. } if fast && plan.rtz_half_pack => {
            format!("uint(as_type<ushort>(half({})))", v(0)?)
        }
        Op::Dx { opcode, .. } if super::math::signature(opcode).is_some() => {
            if let Some(&keep) = i.result.and_then(|id| plan.coordinate_clamps.get(&id)) {
                v(keep)?
            } else if matches!(opcode, 35 | 36)
                && i.result
                    .is_some_and(|id| plan.numeric_extrema.contains(&id))
            {
                let op = if opcode == 35 { "fmax" } else { "fmin" };
                format!("metal::{op}({}, {})", v(0)?, v(1)?)
            } else {
                let args = (0..a.len()).map(v).collect::<Result<Vec<_>>>()?;
                super::math::expression(opcode, &args, fast)?
            }
        }
        Op::Dx {
            opcode: 93..=95, ..
        } => {
            let Op::Dx { opcode, .. } = i.op else {
                unreachable!()
            };
            format!(
                "{}[{}]",
                ["tid", "group", "local_id"][(opcode - 93) as usize],
                ir.uint(a[0])?
            )
        }
        Op::Dx { opcode: 96, .. } => "local_index".into(),
        Op::Dx {
            opcode: op @ (68 | 69 | 72),
            ..
        } if matches!(resource(0).kind, Kind::TypedBuffer { .. }) => {
            return super::typed_buffer::emit(s, ir, i, op, resource(0), plan);
        }
        Op::Dx {
            opcode: 59 | 68 | 69 | 139 | 140,
            ..
        } => {
            let r = resource(0);
            writeln!(s, "  {{ // {} buffer", i.loc).unwrap();
            if let Some((id, first)) = i
                .result
                .and_then(|id| plan.entry_words.source(id).map(|first| (id, first)))
            {
                let mask = plan.load_lanes[&id];
                for lane in 0..4 {
                    if mask & (1 << lane) != 0 {
                        writeln!(s, "    v{id}[{lane}] = v{first}[{lane}];").unwrap();
                    }
                }
                s.push_str("  }\n");
                return Ok(());
            }
            let constant_cbv = i.result.is_some_and(|id| plan.constant_cbv.contains(&id));
            let constant_srv = i.result.is_some_and(|id| plan.constant_srvs.contains(id));
            let proven = i.result.and_then(|id| plan.checked_cbv.base(id));
            let row = proven.or_else(|| i.result.and_then(|id| plan.constant_rows.base(id)));
            let prepared = i.result.is_some_and(|id| plan.prepared_reads.contains(&id));
            if prepared && (!plan.prepared_gradients || !(constant_cbv || constant_srv)) {
                return Err(invalid("prepared load escaped its checked fragment"));
            }
            if proven.is_some() {
                let slot = table(r, "PFReadBuffer")?;
                writeln!(s, "    constant uint* words = {slot}.data;").unwrap();
            } else if constant_cbv {
                let (Binding::Root { offset }, Kind::ConstantBuffer { bytes }) =
                    (r.binding, r.kind)
                else {
                    return Err(invalid("constant CBV binding changed after verification"));
                };
                writeln!(s, "    constant uint* p = reinterpret_cast<constant PFConstantAddress*>(root + {})->data;", offset / 4).unwrap();
                if prepared && row.is_some() {
                    s.push_str("    constant uint* words = p;\n");
                } else if row.is_some() {
                    s.push_str("    constant uint* words = p != nullptr ? p : pf_zero_root;\n");
                } else if !prepared {
                    writeln!(s, "    ulong size = {bytes}ul;").unwrap();
                }
            } else if constant_srv {
                constant_srv::bind(s, plan, r, prepared)?;
            } else if r.guarded_raw {
                s.push_str(
                    "    device uint* p = pf_selected.data;\n    ulong size = pf_selected.bytes;\n",
                );
            } else {
                bound_buffer(s, plan, r)?;
            }
            let prefix = if constant_cbv || constant_srv {
                "pf_const"
            } else if r.globally_coherent {
                "pf_coherent"
            } else if super::memory::atomic::may_alias_for(&plan.access, r, plan.compat) {
                "pf_atomic"
            } else {
                "pf"
            };
            let bounds = i
                .result
                .filter(|_| !prepared)
                .and_then(|id| plan.constant_srvs.bounds(id));
            let words = i.result.and_then(|id| plan.structured_words.get(&id));
            if let Some((id, span)) = i
                .result
                .and_then(|id| plan.checked_cbv.span(id).map(|span| (id, span)))
            {
                if prefix != "pf"
                    || prepared
                    || row.is_some()
                    || bounds.is_some()
                    || words.is_some()
                {
                    return Err(invalid("conflicting buffer load plans for CBV span"));
                }
                span.emit(s, id);
                s.push_str("  }\n");
                return Ok(());
            }
            if let Some(words) = words {
                if prefix != "pf" || prepared || row.is_some() || bounds.is_some() {
                    return Err(invalid("conflicting buffer load plans for structured SRV"));
                }
                if words.emit_static(s, ir, plan, i)? {
                    s.push_str("  }\n");
                    return Ok(());
                }
                words.base(
                    s,
                    &v(1)?,
                    ir,
                    plan,
                    i,
                    structured_words::allow_unchecked_bounds(plan, r),
                )?;
            } else if let Some(bounds) = bounds {
                bounds.base(s, &v(1)?)?;
            } else if row.is_none() {
                let base = buffer_offset(ir, i, r.kind)?;
                writeln!(s, "    ulong base = {base};").unwrap();
            }
            if let Some(id) = i.result {
                let mask = *plan
                    .load_lanes
                    .get(&id)
                    .ok_or_else(|| invalid("missing verified load lanes"))?;
                let mask = plan.entry_words.mask(id, mask);
                let component =
                    if matches!(ty, Ty::CBuffer(Scalar::F32) | Ty::Resource(Scalar::F32)) {
                        "float"
                    } else {
                        "uint"
                    };
                let plain_pf = prefix == "pf"
                    && row.is_none()
                    && !prepared
                    && bounds.is_none()
                    && words.is_none();
                let singleton = r.count == Some(1)
                    && r.index_value.is_none()
                    && !r.guarded_index()
                    && !r.guarded_heap();
                let last_lane = (0..4u32).rev().find(|&j| mask & (1 << j) != 0);
                let (inline_cbv, spec_cbv) = if plain_pf && singleton && r.class == Class::Cbv {
                    if let (Kind::ConstantBuffer { bytes }, Ok(cb_row), Some(last)) =
                        (r.kind, ir.uint(i.args[1]), last_lane)
                    {
                        let end = u64::from(cb_row) * 16 + u64::from(last + 1) * 4;
                        if (plan.compat || plan.function_constants)
                            && matches!(r.binding, Binding::Constants { words: cw, .. } if end <= u64::from(cw) * 4)
                        {
                            (Some(cb_row * 4), None)
                        } else if plan.function_constants
                            && matches!(r.binding, Binding::Table { .. } | Binding::Root { .. })
                            && end <= u64::from(bytes)
                        {
                            (None, Some(cb_row * 4))
                        } else {
                            (None, None)
                        }
                    } else {
                        (None, None)
                    }
                } else {
                    (None, None)
                };
                let non_null = if plain_pf {
                    structured_words::non_null_expr(plan, r)
                } else {
                    "p != nullptr".to_owned()
                };
                let non_null_spec = non_null != "p != nullptr";
                let ptr_space = buffer_ptr_space(plan, r);
                let safe_stride = !matches!(r.kind, Kind::Structured { stride } if stride > 65536);
                let vec_gate = if plan.compat && plan.function_constants && safe_stride {
                    match r.kind {
                        Kind::ConstantBuffer { .. } => {
                            Some((super::PF_SPEC_CBV_IN_BOUNDS, 16u32, false))
                        }
                        Kind::Structured { stride } => {
                            i.args.get(2).and_then(|&arg| ir.uint(arg).ok()).map(|f| {
                                let align = field_align(stride, f);
                                let overread = matches!(r.binding, Binding::Table { .. })
                                    && align >= 16
                                    && f.checked_add(16).is_some_and(|e| e <= stride);
                                (super::PF_SPEC_WHOLE_RECORDS, align, overread)
                            })
                        }
                        _ => None,
                    }
                    .filter(|&(_, align, _)| align >= 8)
                } else {
                    None
                };
                let coalesce_multi = plan.compat
                    && plain_pf
                    && safe_stride
                    && mask.count_ones() >= 2
                    && inline_cbv.is_none()
                    && spec_cbv.is_none()
                    && (plan.inactive_tests.is_empty() || r.class != Class::Cbv);
                let unchecked = structured_words::allow_unchecked_bounds(plan, r);
                let unck_prefix = if unchecked {
                    format!(
                        "(({} & {}u) != 0u) || ",
                        super::PF_SPEC_FLAGS_FC_NAME,
                        super::PF_SPEC_UNCHECKED_BUFFERS
                    )
                } else {
                    String::new()
                };
                if coalesce_multi {
                    let last_end = u64::from(last_lane.unwrap() + 1) * 4;
                    let cond = if non_null_spec {
                        format!("({non_null})")
                    } else {
                        non_null.clone()
                    };
                    let u32_word = if plan.compat_fast && unchecked && !r.raster_ordered {
                        let w = buffer_word_u32(ir, i, r.kind)?;
                        writeln!(s, "    uint pf_w = {w};").unwrap();
                        true
                    } else {
                        false
                    };
                    let vec_ptr = if u32_word { "p + pf_w" } else { "p + (base >> 2)" };
                    writeln!(
                        s,
                        "    if ({cond} && ({unck_prefix}base + {last_end}ul <= size)) {{"
                    )
                    .unwrap();
                    let mut vectorized = false;
                    if let Some((gate_bit, align, overread_16)) = vec_gate {
                        let mut vec_buf = String::new();
                        if emit_vec_load(
                            &mut vec_buf,
                            "        ",
                            id,
                            component,
                            ptr_space,
                            vec_ptr,
                            mask,
                            align,
                            overread_16,
                        ) {
                            writeln!(
                                s,
                                "      if (({} & {gate_bit}u) != 0u) {{\n{vec_buf}      }} else {{",
                                super::PF_SPEC_FLAGS_FC_NAME,
                            )
                            .unwrap();
                            for j in 0..4u32 {
                                if mask & (1 << j) != 0 {
                                    if u32_word {
                                        writeln!(
                                            s,
                                            "        v{id}[{j}] = as_type<{component}>(p[pf_w + {j}u]);"
                                        )
                                        .unwrap();
                                    } else {
                                        writeln!(
                                            s,
                                            "        v{id}[{j}] = as_type<{component}>(p[(base >> 2) + {j}ul]);"
                                        )
                                        .unwrap();
                                    }
                                }
                            }
                            s.push_str("      }\n");
                            vectorized = true;
                        }
                    }
                    if !vectorized {
                        for j in 0..4u32 {
                            if mask & (1 << j) != 0 {
                                if u32_word {
                                    writeln!(
                                        s,
                                        "      v{id}[{j}] = as_type<{component}>(p[pf_w + {j}u]);"
                                    )
                                    .unwrap();
                                } else {
                                    writeln!(
                                        s,
                                        "      v{id}[{j}] = as_type<{component}>(p[(base >> 2) + {j}ul]);"
                                    )
                                    .unwrap();
                                }
                            }
                        }
                    }
                    s.push_str("    } else {\n");
                    for j in 0..4u32 {
                        if mask & (1 << j) != 0 {
                            writeln!(
                                s,
                                "      v{id}[{j}] = as_type<{component}>(pf_load(p, size, base + {}ul));",
                                j * 4
                            )
                            .unwrap();
                        }
                    }
                    s.push_str("    }\n");
                } else if let Some((start, overread_16)) = spec_cbv.and_then(|start| {
                    let overread = matches!(
                        r.kind,
                        Kind::ConstantBuffer { bytes }
                            if u64::from(start + 4) * 4 <= u64::from(bytes)
                    );
                    (plan.compat
                        && plan.inactive_tests.is_empty()
                        && (matches!(mask, 0b1111 | 0b0011 | 0b0111 | 0b1100)
                            || (overread && mask.count_ones() >= 2)))
                    .then_some((start, overread))
                }) {
                    let mut vec_buf = String::new();
                    let ok = emit_vec_load(
                        &mut vec_buf,
                        "      ",
                        id,
                        component,
                        ptr_space,
                        &format!("p + {start}ul"),
                        mask,
                        16,
                        overread_16,
                    );
                    debug_assert!(ok);
                    writeln!(
                        s,
                        "    if (({} & {}u) != 0u) {{\n{vec_buf}    }} else {{",
                        super::PF_SPEC_FLAGS_FC_NAME,
                        super::PF_SPEC_CBV_IN_BOUNDS,
                    )
                    .unwrap();
                    for j in 0..4u32 {
                        if mask & (1 << j) != 0 {
                            writeln!(
                                s,
                                "      v{id}[{j}] = as_type<{component}>(pf_load(p, size, base + {}ul));",
                                j * 4
                            )
                            .unwrap();
                        }
                    }
                    s.push_str("    }\n");
                } else {
                    let words_nn = words.map(|_| structured_words::non_null_expr(plan, r));
                    let mut vectorized_words = false;
                    if let (Some(words), Some(last)) = (words, last_lane) {
                        if plan.compat
                            && plan.function_constants
                            && prefix == "pf"
                            && mask.count_ones() >= 2
                            && plan.inactive_tests.is_empty()
                        {
                            let align = field_align(words.stride_bytes(), words.field_bytes());
                            let overread_16 = align >= 16
                                && words
                                    .field_bytes()
                                    .checked_add(16)
                                    .is_some_and(|e| e <= words.stride_bytes());
                            let mut vec_buf = String::new();
                            if align >= 8
                                && emit_vec_load(
                                    &mut vec_buf,
                                    "      ",
                                    id,
                                    component,
                                    ptr_space,
                                    "p + pf_base",
                                    mask,
                                    align,
                                    overread_16,
                                )
                            {
                                let nn = words_nn.as_deref().unwrap();
                                let last_end = last + 1;
                                writeln!(
                                    s,
                                    "    if (({nn}) && ({unck_prefix}pf_base + {last_end}u <= (uint(size) >> 2)) && (({} & {}u) != 0u)) {{\n{vec_buf}    }} else {{",
                                    super::PF_SPEC_FLAGS_FC_NAME,
                                    super::PF_SPEC_WHOLE_RECORDS,
                                )
                                .unwrap();
                                for j in 0..4u32 {
                                    if mask & (1 << j) != 0 {
                                        let load = words.load(j, nn, unchecked);
                                        writeln!(
                                            s,
                                            "      v{id}[{j}] = as_type<{component}>({load});"
                                        )
                                        .unwrap();
                                    }
                                }
                                s.push_str("    }\n");
                                vectorized_words = true;
                            }
                        }
                    }
                    if !vectorized_words {
                        let u32_word = if plan.compat_fast
                            && unchecked
                            && !r.raster_ordered
                            && row.is_none()
                            && !prepared
                            && bounds.is_none()
                            && words.is_none()
                            && inline_cbv.is_none()
                            && spec_cbv.is_none()
                            && non_null_spec
                            && safe_stride
                            && (mask & 0xf) != 0
                        {
                            let w = buffer_word_u32(ir, i, r.kind)?;
                            writeln!(s, "    uint pf_w = {w};").unwrap();
                            true
                        } else {
                            false
                        };
                        for j in 0..4u32 {
                            if mask & (1 << j) != 0 {
                                let load = if let Some(start) = row {
                                    format!("words[{}]", start + j)
                                } else if prepared {
                                    format!("p[(base >> 2) + {j}ul]")
                                } else if let Some(bounds) = bounds {
                                    bounds.load(j)?
                                } else if let Some(words) = words {
                                    words.load(j, words_nn.as_deref().unwrap(), unchecked)
                                } else if let Some(start) = inline_cbv {
                                    format!("p[{}ul]", start + j)
                                } else if let Some(start) = spec_cbv {
                                    format!(
                                        "(({} & {}u) != 0u ? p[{}ul] : pf_load(p, size, base + {}ul))",
                                        super::PF_SPEC_FLAGS_FC_NAME,
                                        super::PF_SPEC_CBV_IN_BOUNDS,
                                        start + j,
                                        j * 4
                                    )
                                } else if non_null_spec && safe_stride {
                                    if u32_word {
                                        format!(
                                            "(({non_null}) && ({unck_prefix}base + {}ul <= size) ? p[pf_w + {j}u] : 0u)",
                                            j * 4 + 4
                                        )
                                    } else {
                                        format!(
                                            "(({non_null}) && ({unck_prefix}base + {}ul <= size) ? p[(base >> 2) + {j}ul] : 0u)",
                                            j * 4 + 4
                                        )
                                    }
                                } else {
                                    format!("{prefix}_load(p, size, base + {}ul)", j * 4)
                                };
                                let word = super::inactive::loaded(s, plan, id, j, load);
                                writeln!(s, "    v{id}[{j}] = as_type<{component}>({word});")
                                    .unwrap();
                            }
                        }
                    }
                }
            } else {
                let mask = ir.uint(a[7])?;
                let safe_stride = !matches!(r.kind, Kind::Structured { stride } if stride > 65536);
                let non_null = structured_words::non_null_expr(plan, r);
                let non_null_spec = non_null != "p != nullptr";
                let unchecked_store = structured_words::allow_unchecked_bounds(plan, r);
                let unck_prefix = if unchecked_store {
                    format!(
                        "(({} & {}u) != 0u) || ",
                        super::PF_SPEC_FLAGS_FC_NAME,
                        super::PF_SPEC_UNCHECKED_BUFFERS
                    )
                } else {
                    String::new()
                };
                let last_lane = (0..4usize).rev().find(|&j| mask & (1 << j) != 0);
                if plan.compat
                    && prefix == "pf"
                    && !r.raster_ordered
                    && safe_stride
                    && mask.count_ones() >= 2
                {
                    let mut vals: [Option<String>; 4] = [None, None, None, None];
                    for (j, slot) in vals.iter_mut().enumerate() {
                        if mask & (1 << j) != 0 {
                            *slot = Some(v(3 + j)?);
                        }
                    }
                    let last_end = (last_lane.unwrap() as u64 + 1) * 4;
                    let cond = if non_null_spec {
                        format!("({non_null})")
                    } else {
                        non_null
                    };
                    let vec_align = if plan.function_constants {
                        match r.kind {
                            Kind::Structured { stride } => a
                                .get(2)
                                .and_then(|&arg| ir.uint(arg).ok())
                                .map(|f| field_align(stride, f)),
                            _ => None,
                        }
                        .filter(|&align| align >= 8)
                    } else {
                        None
                    };
                    let u32_word = if plan.compat_fast && unchecked_store {
                        let w = buffer_word_u32(ir, i, r.kind)?;
                        writeln!(s, "    uint pf_w = {w};").unwrap();
                        true
                    } else {
                        false
                    };
                    let vec_ptr = if u32_word { "p + pf_w" } else { "p + (base >> 2)" };
                    writeln!(s, "    if ({cond} && ({unck_prefix}base + {last_end}ul <= size)) {{").unwrap();
                    let mut vectorized = false;
                    if let Some(align) = vec_align {
                        let mut vec_buf = String::new();
                        if emit_vec_store(
                            &mut vec_buf,
                            "        ",
                            vec_ptr,
                            &vals,
                            mask,
                            align,
                        ) {
                            writeln!(
                                s,
                                "      if (({} & {}u) != 0u) {{\n{vec_buf}      }} else {{",
                                super::PF_SPEC_FLAGS_FC_NAME,
                                super::PF_SPEC_WHOLE_RECORDS,
                            )
                            .unwrap();
                            for (j, val) in vals.iter().enumerate() {
                                if let Some(val) = val {
                                    if u32_word {
                                        writeln!(
                                            s,
                                            "        p[pf_w + {j}u] = as_type<uint>({val});"
                                        )
                                        .unwrap();
                                    } else {
                                        writeln!(
                                            s,
                                            "        p[(base >> 2) + {j}ul] = as_type<uint>({val});"
                                        )
                                        .unwrap();
                                    }
                                }
                            }
                            s.push_str("      }\n");
                            vectorized = true;
                        }
                    }
                    if !vectorized {
                        for (j, val) in vals.iter().enumerate() {
                            if let Some(val) = val {
                                if u32_word {
                                    writeln!(
                                        s,
                                        "      p[pf_w + {j}u] = as_type<uint>({val});"
                                    )
                                    .unwrap();
                                } else {
                                    writeln!(
                                        s,
                                        "      p[(base >> 2) + {j}ul] = as_type<uint>({val});"
                                    )
                                    .unwrap();
                                }
                            }
                        }
                    }
                    s.push_str("    } else {\n");
                    for (j, val) in vals.iter().enumerate() {
                        if let Some(val) = val {
                            writeln!(
                                s,
                                "      pf_store(p, size, base + {}ul, as_type<uint>({val}));",
                                j * 4
                            )
                            .unwrap();
                        }
                    }
                    s.push_str("    }\n");
                } else if prefix == "pf"
                    && !r.raster_ordered
                    && non_null_spec
                    && safe_stride
                {
                    let u32_word = if plan.compat_fast && unchecked_store && (mask & 0xf) != 0 {
                        let w = buffer_word_u32(ir, i, r.kind)?;
                        writeln!(s, "    uint pf_w = {w};").unwrap();
                        true
                    } else {
                        false
                    };
                    for j in 0..4 {
                        if mask & (1 << j) != 0 {
                            if u32_word {
                                writeln!(
                                    s,
                                    "    if (({non_null}) && ({unck_prefix}base + {}ul <= size)) p[pf_w + {j}u] = as_type<uint>({});",
                                    j * 4 + 4,
                                    v(3 + j)?
                                )
                                .unwrap();
                            } else {
                                writeln!(
                                    s,
                                    "    if (({non_null}) && ({unck_prefix}base + {}ul <= size)) p[(base >> 2) + {j}ul] = as_type<uint>({});",
                                    j * 4 + 4,
                                    v(3 + j)?
                                )
                                .unwrap();
                            }
                        }
                    }
                } else {
                    for j in 0..4 {
                        if mask & (1 << j) != 0 {
                            writeln!(
                                s,
                                "    {prefix}_store(p, size, base + {}ul, as_type<uint>({}));",
                                j * 4,
                                v(3 + j)?
                            )
                            .unwrap();
                        }
                    }
                }
            }
            s.push_str("  }\n");
            return Ok(());
        }
        Op::Dx {
            opcode: op @ (62 | 63 | 65 | 66 | 67 | 72 | 73),
            ..
        } => return super::texture::emit(s, ir, plan, i, op),
        Op::Dx { opcode, .. } if super::ray_query::is_opcode(opcode) => {
            return super::ray_query::emit(s, ir, plan, i, opcode)
        }
        _ => return Err(unsupported(format!("emission of {:?}", i.op))),
    };
    assign(s, i, expr)
}
