//! Shared lowering for color, depth and comparisons. Resolve the view and
//! sampler before computing derivatives. A per-lane clamp must never remove
//! a neighbor from an implicit derivative.
use super::*;

mod level_calls;

pub(in crate::native_dxil) fn paired_guard(s: &mut String, view: &str, state: &str, point: bool) {
    let filter = if point {
        "(smp.spatial & 255ul) == 0ul && t.tex.get_width() <= 16384u && t.tex.get_height() <= 16384u"
    } else {
        "(smp.spatial & 255ul) == 1ul"
    };
    writeln!(
        s,
        "  {{
    constant auto& t = {view};
    if (is_null_texture(t.tex)) pf_pair = false;
    else {{
      constant auto& smp = {state};
      pf_pair = pf_pair && uint(t.meta >> 32) != 0u && uint(t.meta) == 0u &&
                {ZERO_BIAS_AND_MIN} && {ORDINARY_MIP} && {filter};
    }}
  }}"
    )
    .unwrap();
}

pub(in crate::native_dxil) fn paired_sample(
    s: &mut String,
    ir: &Shader,
    plan: &Plan,
    i: &Inst,
    point: bool,
) -> Result<()> {
    let id = i.result.unwrap();
    let r = &plan.access[plan.handles[&i.args[0]]];
    let uv = shape(r.kind)?.sample_spatial(ir, &i.args[2..6])?;
    let suffix = plan
        .sample_components
        .get(&id)
        .copied()
        .unwrap_or_default()
        .suffix();
    if point {
        writeln!(
            s,
            "      uint2 size(t.tex.get_width(), t.tex.get_height());
      v{id} = t.tex.read(pf_snapped_point({uv}, size), 0u){suffix};"
        )
        .unwrap();
    } else {
        writeln!(
            s,
            "      v{id} = t.tex.sample(smp.state, {uv}, level(0.0f)){suffix};"
        )
        .unwrap();
    }
    Ok(())
}

pub(in crate::native_dxil) use level_calls::LevelCalls;

impl Shape {
    fn metal_gradient(self) -> &'static str {
        match (self.cube, self.axes) {
            (true, _) => "gradientcube",
            (false, 3) => "gradient3d",
            _ => "gradient2d",
        }
    }

    // Metal §6.13 defines out-of-range read results by format. Use the
    // actual mapped view so absent alpha and constant swizzles survive.
    fn outside(self) -> String {
        let xy = if self.axes == 3 && !self.cube {
            "uint3(t.tex.get_width(), 0u, 0u)"
        } else {
            "uint2(t.tex.get_width(), 0u)"
        };
        let face = if self.cube { ", 0u" } else { "" };
        let layer = if self.array { ", 0u" } else { "" };
        format!("t.tex.read({xy}{face}{layer}, 0u)")
    }
}

/// Code for the slow arm of a repeated plane lookup. Only explicit reads
/// occur here. The caller supplies the original lane's footprint, texture,
/// address modes, mapped border metadata and immediate offset.
pub(in crate::native_dxil) fn shared_filters(s: &mut String, plan: &Plan) {
    for line in [false, true] {
        // Keep the general level helper if even one offset or projected
        // mip still needs it.
        if !plan.shared_filters.iter().any(|(id, &uses_line)| {
            uses_line == line && !(plan.packed_taps && plan.shared_levels.contains(id))
        }) {
            continue;
        }
        let name = if line {
            "pf_plane_line"
        } else {
            "pf_plane_level"
        };
        let footprint = if line { ", PFFootprint pf_fp" } else { "" };
        writeln!(
            s,
            "
static __attribute__((noinline)) float4 {name}(
    texture2d<float, access::sample> pf_tex, ulong pf_state,
    uint pf_word, uint pf_image, float pf_last, float pf_requested,
    float2 pf_uv, int2 pf_offset{footprint}) {{"
        )
        .unwrap();
        let dim = shape(Kind::Texture2d { component: 9 }).unwrap();
        dim.packed_fetch(s, "pf_uv", "pf_offset", "", line, None);
        s.push_str("    return pf_packed_filter(pf_state, pf_word, pf_image, pf_last, 0.0f, pf_requested, false, 0.0f, pf_level_color, [&]() { return pf_mapped_color(pf_image, 0u); });\n}\n");
    }
}

// In an ordinary limits word these bits cover the complete bias and
// lower endpoint. An extended word has a different layout.
const ZERO_BIAS_AND_MIN: &str = "(smp.meta & ((1ul << 44) - 1ul)) == 0ul";

// Native sampler tags A1 and A3 encode ordinary linear and nearest mips.
// Exclude anisotropy and extended limits even if their low bits look ordinary.
const ORDINARY_MIP: &str = "((smp.meta >> 56) == 0xa1ul || (smp.meta >> 56) == 0xa3ul)";

pub(super) enum Operation {
    Level(String),
    Gradient { dx: String, dy: String },
    Implicit { bias: Option<String> },
}

// The shared level and gradient shapes both guarantee a float 2D plane,
// no comparison, layer, view floor, instruction minimum or texel offset.
// Keep extent queries outside the tap loop. A single-tap footprint goes
// directly to fetch(uv, mip), without an offset or a weighted addition.
const PACKED_TAP: &str = "
static __attribute__((noinline)) float4 pf_tap_level(
    texture2d<float, access::sample> pf_tex, float2 uv, int3 extent, uint state, uint m, bool linear, float4 border) {
    auto read_texel = [&](uint3 p) { return pf_tex.read(p.xy, m); };
    return pf_packed_spatial(float3(uv, 0.5f), extent, int3(int2(0, 0), 0), 2u, state, linear, border, read_texel);
}
";

const PACKED_LINE: &str = "          auto pf_level_color = [&](uint m, bool linear, float4 border) {
            int3 extent(pf_tex.get_width(m), pf_tex.get_height(m), 1u);
            auto tap = [&](float2 uv, float) { return pf_tap_level(pf_tex, uv, extent, uint(pf_state), m, linear, border); };
            return pf_filter_line(pf_fp, pf_pos, float(m), tap);
          };
";

/// The verified gradient shape has no view floor, array layer, comparison,
/// instruction clamp or nonzero offset. Reuse the full packed fetcher and
/// the general tap loop for their respective slow paths.
fn gradient_fallbacks(s: &mut String, packed_taps: bool) -> Result<()> {
    if packed_taps {
        s.push_str(PACKED_TAP);
    }
    s.push_str(
        "
static __attribute__((noinline)) float4 pf_grad_packed(
    constant PFTexture<texture2d<float, access::sample>>& t,
    constant PFSampler& smp, float2 pf_pos, PFFootprint pf_fp, float pf_last, float pf_requested) {
    uint pf_image = uint(t.meta >> 32);
    uint pf_word = uint(smp.meta >> 32);
    auto pf_tex = t.tex;
    ulong pf_state = smp.spatial;
",
    );
    if packed_taps {
        s.push_str(PACKED_LINE);
    } else {
        let dim = shape(Kind::Texture2d { component: 9 })?;
        dim.packed_fetch(s, "pf_pos", "int2(0, 0)", "", true, None);
    }
    s.push_str(
        "    return pf_packed_filter(smp.spatial, pf_word, pf_image, pf_last, 0.0f, pf_requested, false, 0.0f, pf_level_color, [&]() { return pf_mapped_color(pf_image, 0u); });
}
static __attribute__((noinline)) float4 pf_grad_long(
    constant PFTexture<texture2d<float, access::sample>>& t,
    constant PFSampler& smp, PFFootprint fp, float2 uv, float l) {
    auto tap = [&](float2 p, float m) { return t.tex.sample(smp.state, p, level(m), int2(0, 0)); };
    return pf_filter_line(fp, uv, l, tap);
}
",
    );
    Ok(())
}

// Exactly the first two iterations of pf_filter_line. Preserve both
// roundings of the offset, the order of the taps and the half blend.
fn short_gradient_line(s: &mut String, line_blends: bool) {
    s.push_str(
        "        auto pf_fetch = [&](float l) {
          if (pf_fp.taps == 1u) return pf_tap(pf_pos, l);
          if (pf_fp.taps == 2u) {
            float2 delta = (pf_fp.span / 2.0f) * 0.5f;
",
    );
    s.push_str(if line_blends {
        "            return pf_midpoint(pf_tap(pf_pos - delta, l), pf_tap(pf_pos + delta, l));\n"
    } else {
        "            return pf_weighted(pf_tap(pf_pos - delta, l), pf_tap(pf_pos + delta, l), 0.5f);\n"
    });
    s.push_str(
        "          }
          return pf_grad_long(t, smp, pf_fp, pf_pos, l);
        };
",
    );
}

// The ordinary sampler path of a shared 2D filter has at most two
// levels. Select its first level once before instantiating the tap
// sequence. A point sample can round to the upper integer. A clamped
// fractional endpoint must be passed intact to the physical sampler.
// Do not divide by the interval width or read the second mip outside
// a strict interior blend. Preserve the order of pf_min and pf_max.
const PRIMARY_MIP: &str = "
template<typename Fetch>
inline float4 pf_primary_mip(uint limits, float lo, float hi, float lod, Fetch fetch) {
    float l = min(hi, pf_max(lo, pf_min(hi, lod)));
    float base = floor(l);
    bool point = (limits >> 24) == 0xa3u;
    bool edge = (l == base) | (l == lo) | (l == hi);
    float a = max(lo, base);
    float level0 = select(select(a, l, edge), base + float(l - base >= 0.5f), point);
    auto first = fetch(level0);
    if (point | edge) return first;
    float b = min(hi, base + 1.0f);
    float f = (l - a) / (b - a);
    return pf_weighted(first, fetch(b), f);
}
";

// For full-range linear mips, a non-integral clamped LOD lies strictly
// between consecutive integers. The interpolation denominator is one.
// A1 has one tap and B2 caps the line at two. Compute its positions
// once, preserve the original order within each mip, and never touch
// the upper mip at an integer LOD. The slow helper receives the same
// sampler without a second lookup. No packed view reaches this body.
const LINEAR_MIP_PAIRS: &str = "  uint pf_limits = uint(smp.meta >> 32);
  uint pf_mode = pf_limits >> 24;
  float last = float(t.tex.get_num_mip_levels() - 1u);
  if ((uint(t.meta >> 32) != 0u) | ((pf_mode != 0xb2u) & (pf_mode != 0xa1u)) |
      ((pf_limits & 4095u) != 0u) | (pf_last_lod(pf_limits, last) != last))
    return pf_grad_other(t, smp, pf_pos, pf_dx, pf_dy);
  float2 extent = float2(t.tex.get_width(), t.tex.get_height());
  auto fp = pf_footprint(pf_limits, extent, pf_dx, pf_dy);\n";

const RESCALE_FOOTPRINT: &str = "  uint pf_limits = uint(smp.meta >> 32);
  uint2 size = uint2(t.tex.get_width(), t.tex.get_height());
  float last = float(t.tex.get_num_mip_levels() - 1u);
  if ((uint(t.meta >> 32) != 0u) | !pf_matches_plan(line, pf_limits, size) |
      ((pf_limits & 4095u) != 0u) | (pf_last_lod(pf_limits, last) != last))
    return pf_grad_other(t, smp, pf_pos, pf_dx, pf_dy);
  auto fp = pf_rescale(line, size.x);\n";

#[derive(Clone, Copy)]
pub(super) enum LineInput {
    Record,
    Handle { quarters: bool, square: bool },
}

// Both callers load the same texture. Keep the full type for the
// ordinary entry, including its fallback for a different filter.
pub(super) fn short_apply(
    s: &mut String,
    guards: &super::SampleGuards,
    color: GradientColor,
    input: LineInput,
) -> &'static str {
    let ty = color.msl();
    if color != GradientColor::Rgba && guards.line_blends {
        // Only this component-wise arithmetic uses the color type.
        // Keep all coordinates, eigenvectors and mip math unchanged.
        s.push_str(&include_str!("line_blends.metal").replace("float4", ty));
    }
    let (name, parameter) = match input {
        LineInput::Record => (
            color.apply(),
            "constant PFTexture<texture2d<float, access::sample>>& t",
        ),
        LineInput::Handle { .. } => ("pf_short_handle", "texture2d<float, access::sample> pf_tex"),
    };
    writeln!(
        s,
        "static __attribute__((noinline)) {ty} {name}(
    {parameter},"
    )
    .unwrap();
    // For a handle the short filter only needs to distinguish a single
    // tap from a pair. Keep that decision as a predicate across the call.
    s.push_str(match input {
        LineInput::Record => "    constant PFSampler& smp, float bias, float2 pf_pos, PFFootprint fp, float last) {
  float lod = fp.lod + bias;\n",
        LineInput::Handle { square: false, .. } => "    constant PFSampler& smp, float bias, float2 pf_pos, float inputLod, float2 span, bool single, float last) {
  float lod = inputLod + bias;\n",
        // Both wrappers have already checked the texture and selected
        // the sampler. Scale once here for a new or a reused square plan.
        LineInput::Handle { square: true, .. } => "    constant PFSampler& smp, float2 pf_pos, float2 pf_dx, float2 pf_dy, PFSquarePlan line) {
  auto fp = pf_square(line, pf_tex.get_width(), pf_dx, pf_dy);
  float last = float(pf_tex.get_num_mip_levels() - 1u);
  float lod = fp.lod + as_type<float>(uint(smp.meta));\n",
    });
    sample_pair_body(s, guards, color, input);
    name
}

fn sample_pair_body(
    s: &mut String,
    guards: &super::SampleGuards,
    color: GradientColor,
    input: LineInput,
) {
    let ty = color.msl();
    let (texture, one) = match input {
        LineInput::Record => ("t.tex", "fp.taps == 1u"),
        LineInput::Handle { square: true, .. } => ("pf_tex", "fp.taps == 1u"),
        LineInput::Handle { square: false, .. } => ("pf_tex", "single"),
    };
    // Halving is exact until underflow. With gradual underflow an
    // inexact first half rounds to an even subnormal, so its next
    // half is exact. With flushing both paths then produce signed zero.
    let delta = match input {
        LineInput::Handle {
            quarters: true,
            square: true,
        } => "fp.span * 0.25f",
        LineInput::Handle {
            quarters: true,
            square: false,
        } => "span * 0.25f",
        LineInput::Handle {
            quarters: false,
            square: false,
        } => "(span / 2.0f) * 0.5f",
        _ => "(fp.span / 2.0f) * 0.5f",
    };
    let suffix = color.suffix();
    // The upper endpoint is a finite nonnegative mip index. Take it
    // first so a NaN LOD selects the last level, including when the
    // view has only one level. Both endpoints are already in range.
    // The only consumers are floor, the exact-level test and l - base.
    s.push_str(if guards.line_extrema {
        "  float l = metal::fmax(0.0f, metal::fmin(last, lod));\n"
    } else {
        "  float l = min(last, pf_max(0.0f, pf_min(last, lod)));\n"
    });
    writeln!(
        s,
        "  float base = floor(l);
  auto sample_at = [&](float2 uv, float l) {{ return {texture}.sample(smp.state, uv, level(l), int2(0, 0)){suffix}; }};
  float2 delta = {delta};
  bool one = {one};
  float2 first = select(pf_pos - delta, pf_pos, bool2(one));
  float2 second = pf_pos + delta;
  auto at = [&](float m) {{
    {ty} a = sample_at(first, m);
    if (one) return a;"
    ).unwrap();
    s.push_str(if guards.line_blends {
        "    return pf_midpoint(a, sample_at(second, m));\n"
    } else {
        "    return pf_weighted(a, sample_at(second, m), 0.5f);\n"
    });
    writeln!(
        s,
        "  }};
  {ty} a = at(base);
  if (l == base) return a;"
    )
    .unwrap();
    s.push_str(if guards.line_blends {
        "  return pf_between(a, at(base + 1.0f), l - base);\n}\n"
    } else {
        "  return pf_weighted(a, at(base + 1.0f), l - base);\n}\n"
    });
}

/// Coordinates and gradients remain in the caller. Reuse the ordinary
/// lowering for all other views, sampler modes and clamp intervals.
pub(in crate::native_dxil) fn shared_gradients(
    s: &mut String,
    ir: &Shader,
    plan: &Plan,
) -> Result<()> {
    if plan.primary_mip && !plan.shared_gradients.is_empty() {
        s.push_str(PRIMARY_MIP);
    }
    if plan.shared_gradients.is_empty() {
        return Ok(());
    }
    let mut representative = None;
    let mut found = 0;
    for i in ir.blocks.iter().flat_map(|b| &b.code) {
        let Some(id) = i.result.filter(|id| plan.shared_gradients.contains(id)) else {
            continue;
        };
        if !crate::native_dxil::optimize::gradient_shape(ir, plan, i)
            || plan.shared_filters.contains_key(&id)
        {
            return Err(invalid("shared gradient shape changed after verification"));
        }
        representative = Some(i);
        found += 1;
    }
    if found != plan.shared_gradients.len() {
        return Err(invalid("missing shared gradient site"));
    }
    if plan.short_gradient_lines {
        gradient_fallbacks(s, plan.packed_taps)?;
    }
    let params = "float2 pf_dx, float2 pf_dy";
    let guards = &plan.sample_guards;
    if guards.line_blends {
        s.push_str(include_str!("line_blends.metal"));
    }
    if guards.linear_mip_pairs {
        super::sample_guards::header(s, "pf_grad_other", None, params);
    } else {
        super::sample_guards::header(s, "pf_grad_plane", guards.gradient_table, params);
    }
    s.push_str("  float4 pf_out;\n");
    lower(
        s,
        ir,
        representative.ok_or_else(|| invalid("missing shared gradient sample"))?,
        plan,
        Sample {
            reference: None,
            op: Operation::Gradient {
                dx: "pf_dx".into(),
                dy: "pf_dy".into(),
            },
            minimum: None,
        },
        true,
    )?;
    s.push_str("  return pf_out;\n}\n");
    if guards.linear_mip_pairs {
        if guards.shared_line_samples {
            // Both wrappers have already loaded smp.meta to check the
            // filter mode. Pass its low word as the bias so the helper
            // need not load the same record again.
            short_apply(s, guards, GradientColor::Rgba, LineInput::Record);
        }
        let sample_pair = |s: &mut String| {
            if guards.shared_line_samples {
                s.push_str(
                    "  return pf_short_apply(t, smp, as_type<float>(uint(smp.meta)), pf_pos, fp, last);\n}\n",
                );
            } else {
                s.push_str("  float lod = fp.lod + as_type<float>(uint(smp.meta));\n");
                sample_pair_body(s, guards, GradientColor::Rgba, LineInput::Record);
            }
        };
        if guards.footprints.len() < plan.shared_gradients.len() {
            super::sample_guards::header(s, "pf_grad_plane", guards.gradient_table, params);
            s.push_str(LINEAR_MIP_PAIRS);
            sample_pair(s);
        }
        if !guards.footprints.is_empty() {
            macro_rules! header {
                ($name:literal) => {
                    if guards.shared_ellipse {
                        include_str!(concat!(env!("OUT_DIR"), "/", $name, "_shared.metal"))
                    } else {
                        include_str!(concat!(env!("OUT_DIR"), "/", $name, ".metal"))
                    }
                };
            }
            let header = match (guards.outline_footprints, guards.compact_footprints) {
                (false, false) => header!("footprints"),
                (true, false) => header!("footprints_outline"),
                (false, true) => header!("footprints_compact"),
                (true, true) => header!("footprints_outline_compact"),
            };
            s.push_str(header);
            super::sample_guards::header(
                s,
                "pf_planned",
                guards.gradient_table,
                "float2 pf_dx, float2 pf_dy, PFPlanePlan line",
            );
            s.push_str(RESCALE_FOOTPRINT);
            sample_pair(s);
        }
    }
    Ok(())
}

// The physical sampler must admit the selected endpoint. Unordered
// levels and nonzero image tags retain the complete level calculation.
const GUARDED_ENDPOINTS: &str = "  uint word = uint(smp.meta >> 32);
  uint mode = word >> 24;
  float biased = pf_level + as_type<float>(uint(smp.meta));
  float last = float(t.tex.get_num_mip_levels() - 1u);
  bool zero = (biased <= 0.0f) & ((word & 4095u) == 0u);
  bool top = (biased >= last) & (pf_last_lod(word,last) == last) & ((word & 4095u) <= uint(last)*64u);
  if ((uint(t.meta >> 32) == 0u) & ((mode == 0xb2u) | (mode == 0xa1u)) & (zero | top))
      return t.tex.sample(smp.state, pf_pos, level(select(0.0f, last, top)), int2(0, 0));
  return pf_other_level(t, smp, pf_pos, pf_level);
}\n";

// No approximation of fractional LOD. An ordinary minimum of zero
// admits the first mip. The maximum must allow the last view mip to
// take the upper arm. A one-level view can satisfy both tests. Invalid
// mode tags, image metadata and unordered requests reach the old filter.
// Both paths receive exactly the same biased value and mip count.
const LEVEL_ENDPOINTS: &str = "
inline float4 pf_shared_level(
    constant PFTexture<texture2d<float, access::sample>>& t,
    constant PFSampler& smp, float2 pf_pos, float pf_level) {
  uint word = uint(smp.meta >> 32);
  uint mode = word >> 24;
  bool ordinary = (mode == 0xa1u) | (mode == 0xa3u) | (mode == 0xb2u) |
                  (mode == 0xb4u) | (mode == 0xb8u) | (mode == 0xc0u);
  float requested = pf_level + as_type<float>(uint(smp.meta));
  float last = float(t.tex.get_num_mip_levels() - 1u);
  bool upper = (requested >= last) & (pf_last_lod(word, last) == last);
  bool lower = (requested <= 0.0f) & ((word & 4095u) == 0u);
  if ((t.meta == 0ul) & ordinary & (upper | lower))
    return t.tex.sample(smp.state, pf_pos, level(select(0.0f, last, upper)), int2(0));
  return pf_level_slow(t, smp, pf_pos, requested, last);
}
";

/// The sampler's signed bias belongs inside the helper, exactly once.
pub(in crate::native_dxil) fn shared_levels(
    s: &mut String,
    ir: &Shader,
    plan: &Plan,
) -> Result<()> {
    if plan.shared_levels.is_empty() {
        return Ok(());
    }
    if plan.primary_mip && plan.shared_gradients.is_empty() {
        s.push_str(PRIMARY_MIP);
    }
    let mut sites = ir
        .blocks
        .iter()
        .flat_map(|b| &b.code)
        .filter(|i| i.result.is_some_and(|v| plan.shared_levels.contains(&v)));
    let first = sites
        .next()
        .ok_or_else(|| invalid("missing shared level sample"))?;
    if sites.count() + 1 != plan.shared_levels.len()
        || !crate::native_dxil::optimize::level_shape(ir, plan, first)
    {
        return Err(invalid("invalid shared level sites"));
    }
    let guards = &plan.sample_guards;
    let params = "float pf_level";
    let level = if plan.level_endpoints {
        s.push_str(
            "
static __attribute__((noinline)) float4 pf_level_slow(
    constant PFTexture<texture2d<float, access::sample>>& t,
    constant PFSampler& smp, float2 pf_pos, float pf_requested, float pf_last) {
  float4 pf_out;
",
        );
        "pf_requested"
    } else {
        if guards.guarded_endpoints {
            super::sample_guards::header(s, "pf_other_level", None, params);
        } else {
            super::sample_guards::header(s, "pf_shared_level", guards.level_table, params);
        }
        s.push_str("  float4 pf_out;\n");
        "pf_level + pf_bias"
    };
    lower(
        s,
        ir,
        first,
        plan,
        Sample {
            reference: None,
            op: Operation::Level(level.into()),
            minimum: None,
        },
        true,
    )?;
    s.push_str("  return pf_out;\n}\n");
    if plan.level_endpoints {
        s.push_str(LEVEL_ENDPOINTS);
    } else if guards.guarded_endpoints {
        super::sample_guards::header(s, "pf_shared_level", guards.level_table, params);
        s.push_str(GUARDED_ENDPOINTS);
    }
    Ok(())
}

fn zero_name(floor: bool) -> &'static str {
    if floor {
        "pf_zero_view"
    } else {
        "pf_zero_plane"
    }
}

/// Only the final lookup moves into a common body. The caller still
/// validates the descriptor and returns zero for a null texture. A zero
/// metadata word excludes every tagged packed format and every view
/// minimum. The ordinary sampler's +0 bias and minimum then select mip
/// zero. An extended word already takes the untagged hardware path.
pub(in crate::native_dxil) fn shared_zero_lod(
    s: &mut String,
    ir: &Shader,
    plan: &Plan,
) -> Result<()> {
    if plan.shared_zero_lod.is_empty() {
        return Ok(());
    }
    if plan.paired_zero.active() {
        s.push_str(include_str!("snapped_point.metal"));
    }
    let mut emitted = [false; 2];
    for i in ir.blocks.iter().flat_map(|b| &b.code) {
        let Some(&floor) = i.result.and_then(|id| plan.shared_zero_lod.get(&id)) else {
            continue;
        };
        if crate::native_dxil::optimize::zero_lod_shape(ir, plan, i) != Some(floor)
            || plan.direct_zero_lod == i.result
        {
            return Err(invalid(
                "shared zero-level filter shape changed after verification",
            ));
        }
        if std::mem::replace(&mut emitted[usize::from(floor)], true) {
            continue;
        }
        let color = plan
            .sample_components
            .get(&i.result.unwrap())
            .copied()
            .unwrap_or_default();
        let ty = color.msl();
        let channels = color.suffix();
        let name = zero_name(floor);
        let split = floor && plan.inline_zero_view;
        let fallback = if split { "pf_zero_view_fallback" } else { name };
        writeln!(
            s,
            "
static __attribute__((noinline)) {ty} {fallback}(
    constant PFTexture<texture2d<float, access::sample>>& t,
    constant PFSampler& smp, float2 pf_pos) {{"
        )
        .unwrap();
        // Keep the original guards and filter permissions together. In the
        // split version the wrapper follows the definition it calls.
        let mut wrapper = String::new();
        let combined = split && plan.view_runs.active();
        if combined {
            // The 0xfd mask accepts the ordinary tags 0xa1 and 0xa3.
            // Only the tagged path needs linear filtering and X/Y clamp.
            wrapper.push_str(
                "static __attribute__((always_inline)) bool pf_direct_view(
    constant PFTexture<texture2d<float, access::sample>>& t,
    constant PFSampler& smp) {
  uint word = uint(smp.meta >> 32);
  uint limits = uint(t.meta) | uint(smp.meta) | (word & 4095u);
  bool tagged = ((word & 0xfd000000u) == 0xa1000000u) & ((uint(smp.spatial) & 255u) == 1u);
  return (limits == 0u) & ((uint(t.meta >> 32) == 0u) | tagged);
}
",
            );
        }
        if split {
            writeln!(
                wrapper,
                "static __attribute__((always_inline)) {ty} {name}(
    constant PFTexture<texture2d<float, access::sample>>& t,
    constant PFSampler& smp, float2 pf_pos) {{"
            )
            .unwrap();
        }
        let direct = if split { &mut wrapper } else { &mut *s };
        if combined {
            direct.push_str("  if (pf_direct_view(t, smp)) {\n");
        } else {
            writeln!(direct, "  if (t.meta == 0ul && {ZERO_BIAS_AND_MIN}) {{").unwrap();
        }
        writeln!(
            direct,
            "    return t.tex.sample(smp.state, pf_pos, level(0.0f), int2(0, 0)){channels};
  }}"
        )
        .unwrap();
        if !combined && plan.hardware_zero_lod.contains(&i.result.unwrap()) {
            writeln!(
                direct,
                "  if (uint(t.meta >> 32) != 0u && uint(t.meta) == 0u && {ZERO_BIAS_AND_MIN} &&
      {ORDINARY_MIP} && (smp.spatial & 255ul) == 1ul) {{
    return t.tex.sample(smp.state, pf_pos, level(0.0f), int2(0, 0)){channels};
  }}"
            )
            .unwrap();
        }
        if plan.packed_zero_lod {
            // An ordinary zero minimum and bias, with no view floor, give
            // mip zero regardless of the upper limit. The low byte selects
            // linear min and mag and clamp on X/Y. No tap can hit a border.
            // Keep the same snapped axes, active reads and exact fallback.
            writeln!(
                s,
                "  uint word = uint(smp.meta >> 32);
  if (uint(t.meta >> 32) != 0u && uint(t.meta) == 0u && {ZERO_BIAS_AND_MIN} &&
      word != 0u && (word >> 24) != 0x4eu && (smp.spatial & 255ul) == 1ul) {{
    int3 extent(t.tex.get_width(0u), t.tex.get_height(0u), 1u);
    auto tex = t.tex;
    auto read_texel = [&](uint3 p) {{ return tex.read(p.xy, 0u); }};
    return pf_plane_spatial(float3(pf_pos, 0.5f), extent, int3(0), 1u, true, float4(0.0f), read_texel, (uint(t.meta >> 32) & 255u) == 26u){channels};
  }}"
            )
            .unwrap();
        }
        s.push_str("  float4 pf_out;\n");
        let level = format!("{} + pf_bias", value(ir, i.args[9])?);
        lower(
            s,
            ir,
            i,
            plan,
            Sample {
                reference: None,
                op: Operation::Level(level),
                minimum: None,
            },
            true,
        )?;
        writeln!(s, "  return pf_out{channels};\n}}").unwrap();
        if split {
            s.push_str(&wrapper);
            writeln!(s, "  return {fallback}(t, smp, pf_pos);\n}}").unwrap();
        }
    }
    Ok(())
}

struct Sample {
    reference: Option<String>,
    op: Operation,
    minimum: Option<String>,
}

/// Keep the offset literal, the layer independent of the footprint and
/// the comparison reference inside every spatial fetch.
pub(super) fn emit(
    output: &mut String,
    ir: &Shader,
    i: &Inst,
    plan: &Plan,
    reference: Option<String>,
    op: Operation,
    minimum: Option<String>,
) -> Result<()> {
    if plan.compat {
        return lower_compat(
            output,
            ir,
            i,
            plan,
            Sample {
                reference,
                op,
                minimum,
            },
        );
    }
    let prefix = if plan.prepared_gradients {
        "pf_ready"
    } else {
        "pf"
    };
    if let Some(id) = i.result.filter(|id| plan.shared_gradients.contains(id)) {
        let Operation::Gradient { dx, dy } = op else {
            return Err(invalid("missing explicit gradients for shared sample"));
        };
        if reference.is_some() || minimum.is_some() {
            return Err(invalid(
                "unexpected comparison or minimum for shared gradient",
            ));
        }
        let r = &plan.access[plan.handles[&i.args[0]]];
        let spatial = shape(r.kind)?.sample_spatial(ir, &i.args[2..6])?;
        let sampler = plan.sample_guards.arguments(plan, i, true)?;
        if plan.prepared_single_lines.contains(&id) {
            if !plan.prepared_gradients || plan.sample_guards.footprints.contains_key(&id) {
                return Err(invalid("invalid standalone line in checked filter"));
            }
            writeln!(
                output,
                "      v{id} = pf_ready_single_line(t, {sampler}, {spatial}, {dx}, {dy});"
            )
            .unwrap();
        } else if let Some(&first) = plan.sample_guards.footprints.get(&id) {
            if first == id {
                let builder = if plan.prepared_squares {
                    "pf_square_plan"
                } else {
                    "pf_plan"
                };
                writeln!(output, "      pf_line{id} = {builder}({dx}, {dy});").unwrap();
            }
            writeln!(
                output,
                "      v{id} = {prefix}_planned(t, {sampler}, {spatial}, {dx}, {dy}, pf_line{first});"
            )
            .unwrap();
        } else if plan.prepared_planes {
            // The plan adds ctz(width) in [1, 15]. Power 129 always
            // enters the identical one-tap calculation after the null
            // guard. It never normalizes a vector or computes an axis.
            writeln!(output,
                "      v{id} = pf_ready_planned(t, {sampler}, {spatial}, {dx}, {dy}, PFSquarePlan{{float2(0), 0.0f, 129, 128}});"
            ).unwrap();
        } else {
            writeln!(
                output,
                "      v{id} = {prefix}_grad_plane(t, {sampler}, {spatial}, {dx}, {dy});"
            )
            .unwrap();
        }
        return Ok(());
    }
    if let Some(id) = i.result.filter(|id| plan.shared_levels.contains(id)) {
        if !matches!(op, Operation::Level(_))
            || reference.is_some()
            || minimum.is_some()
            || !crate::native_dxil::optimize::level_shape(ir, plan, i)
        {
            return Err(invalid("shared level shape changed after verification"));
        }
        let r = &plan.access[plan.handles[&i.args[0]]];
        let spatial = shape(r.kind)?.sample_spatial(ir, &i.args[2..6])?;
        let lod = if plan.prepared_gradients && plan.prepared_endpoints {
            // Requirements::emit checked the smallest upper request plus
            // sampler bias against the largest last level. Use that proof
            // even if the original unbiased argument was below this mip.
            let last = crate::native_dxil::indexed::draw::prepared::MAX_LEVELS - 1;
            match crate::native_dxil::optimize::bits(&ir.values, i.args[9]) {
                Some(0) => "0.0f".to_owned(),
                Some(0x0080_0000..=0x7f7f_ffff) => format!("{last}.0f"),
                _ => return Err(invalid("unproved checked mip endpoint")),
            }
        } else {
            value(ir, i.args[9])?
        };
        let sampler = plan.sample_guards.arguments(plan, i, false)?;
        writeln!(
            output,
            "      v{id} = {prefix}_shared_level(t, {sampler}, {spatial}, {lod});"
        )
        .unwrap();
        return Ok(());
    }
    if let Some(&floor) = i.result.and_then(|id| plan.shared_zero_lod.get(&id)) {
        let id = i.result.unwrap();
        let r = &plan.access[plan.handles[&i.args[0]]];
        let spatial = shape(r.kind)?.sample_spatial(ir, &i.args[2..6])?;
        let name = zero_name(floor);
        writeln!(output, "      v{id} = {name}(t, smp, {spatial});").unwrap();
        return Ok(());
    }
    lower(
        output,
        ir,
        i,
        plan,
        Sample {
            reference,
            op,
            minimum,
        },
        false,
    )
}

/// Emit a standalone `noinline` fallback for the single `direct_zero_lod`
/// compute sample so the fast path avoids a capture-by-value lambda `alloca`.
pub(in crate::native_dxil) fn direct_fallback(
    s: &mut String,
    ir: &Shader,
    plan: &Plan,
) -> Result<()> {
    let Some(id) = plan.direct_zero_lod else {
        return Ok(());
    };
    let Some(i) = ir.blocks.iter().flat_map(|b| &b.code).find(|i| i.result == Some(id)) else {
        return Err(invalid("missing direct zero-level sample"));
    };
    let r = &plan.access[plan.handles[&i.args[0]]];
    let dim = shape(r.kind)?;
    let texture = descriptor_type(r, false)?;
    let pos_dim = if dim.axes == 1 { 2 } else { dim.axes };
    let mut params = format!("constant {texture}& t, constant PFSampler& smp, float{pos_dim} pf_pos");
    if dim.array {
        params.push_str(", uint pf_slice");
    }
    if r.mip_guard.is_some() {
        params.push_str(", bool pf_project");
    }
    writeln!(
        s,
        "static __attribute__((noinline)) float4 pf_direct_slow{id}({params}) {{"
    )
    .unwrap();
    let mut level = format!("{} + pf_bias", value(ir, i.args[9])?);
    if r.mip_guard.is_some() {
        level = format!("pf_project ? 0.0f : {level}");
    }
    s.push_str("  float4 pf_out;\n");
    lower(
        s,
        ir,
        i,
        plan,
        Sample {
            reference: None,
            op: Operation::Level(level),
            minimum: None,
        },
        true,
    )?;
    s.push_str("  return pf_out;\n}\n");
    Ok(())
}

/// The array run proof fixes the image and sampler rows, +0 level and
/// zero offsets. Pass the rounded layer explicitly, after the null test.
pub(in crate::native_dxil) fn array_fallbacks(
    s: &mut String,
    ir: &Shader,
    plan: &Plan,
) -> Result<()> {
    if !plan.array_levels.has_fallbacks() {
        return Ok(());
    }
    for i in ir.blocks.iter().flat_map(|b| &b.code) {
        let Some(id) = i.result else { continue };
        let Some(leader) = plan.array_levels.fallback(id) else {
            continue;
        };
        if plan.ordered_levels.contains(&id) || plan.live_samplers.contains(&id) {
            return Err(invalid("incompatible conditional array filter"));
        }
        if id != leader {
            continue;
        }
        let r = &plan.access[plan.handles[&i.args[0]]];
        let texture = descriptor_type(r, false)?;
        writeln!(
            s,
            "static __attribute__((noinline)) float4 pf_array_slow{leader}(
    constant {texture}& t, constant PFSampler& smp, float2 pf_pos, uint pf_slice) {{
  float4 pf_out;"
        )
        .unwrap();
        let level = value(ir, i.args[9])?;
        lower(
            s,
            ir,
            i,
            plan,
            Sample {
                reference: None,
                op: Operation::Level(format!("{level} + pf_bias")),
                minimum: None,
            },
            true,
        )?;
        s.push_str("  return pf_out;\n}\n");
    }
    Ok(())
}

fn lower_compat(
    s: &mut String,
    ir: &Shader,
    i: &Inst,
    plan: &Plan,
    sample: Sample,
) -> Result<()> {
    let Sample {
        reference,
        op,
        minimum,
    } = sample;
    let a = &i.args;
    let r = &plan.access[plan.handles[&a[0]]];
    let dim = shape(r.kind)?;
    let spatial = dim.sample_spatial(ir, &a[2..6])?;
    let mut extra = String::new();
    dim.append_layer_for(&mut extra, ir, &a[2..6], plan.compat)?;
    let compare = reference.is_some();
    let method = if let Some(reference) = reference {
        write!(extra, ", {reference}").unwrap();
        "sample_compare"
    } else {
        "sample"
    };
    let suffix = if dim.cube {
        String::new()
    } else {
        let offsets = dim.offsets(ir, &a[6..9])?;
        if offsets.iter().all(|&x| x == 0) {
            String::new()
        } else {
            format!(", {}", dim.sample_offset(&offsets))
        }
    };
    let field = if r.comparison { ".x" } else { "" };
    let id = i.result.unwrap();
    let need_bias = match &op {
        Operation::Level(l) => l.contains("pf_bias"),
        Operation::Implicit { .. } => true,
        Operation::Gradient { .. } => false,
    };
    let fc = plan.function_constants;
    if need_bias {
        if fc {
            writeln!(
                s,
                "      float pf_bias = ({} & {}u) != 0u ? 0.0f : as_type<float>(uint(smp.meta));",
                crate::native_dxil::PF_SPEC_FLAGS_FC_NAME,
                crate::native_dxil::PF_SPEC_ZERO_BIAS,
            )
            .unwrap();
        } else {
            writeln!(s, "      float pf_bias = as_type<float>(uint(smp.meta));").unwrap();
        }
    }
    let zero_min = format!(
        "({} & {}u) != 0u",
        crate::native_dxil::PF_SPEC_FLAGS_FC_NAME,
        crate::native_dxil::PF_SPEC_ZERO_MIN_LOD,
    );
    match op {
        Operation::Level(l) => {
            if compare {
                writeln!(s, "      float pf_lod = {l};").unwrap();
            } else if fc {
                writeln!(
                    s,
                    "      float pf_lod = {l};
      if (!({zero_min})) {{
        uint pf_min_bits = uint(t.meta);
        if (pf_min_bits != 0u) pf_lod = fmax(pf_lod, as_type<float>(pf_min_bits));
      }}"
                )
                .unwrap();
            } else {
                writeln!(
                    s,
                    "      float pf_lod = {l};
      uint pf_min_bits = uint(t.meta);
      if (pf_min_bits != 0u) pf_lod = fmax(pf_lod, as_type<float>(pf_min_bits));"
                )
                .unwrap();
            }
            writeln!(
                s,
                "      v{id}{field} = t.tex.{method}(smp.state, {spatial}{extra}, level(pf_lod){suffix});"
            )
            .unwrap();
        }
        Operation::Gradient { dx, dy } => {
            let grad = format!("{}({dx}, {dy})", dim.metal_gradient());
            match (minimum, fc) {
                (None, true) => writeln!(
                    s,
                    "      if ({zero_min}) {{
        v{id}{field} = t.tex.{method}(smp.state, {spatial}{extra}, {grad}{suffix});
      }} else {{
        v{id}{field} = t.tex.{method}(smp.state, {spatial}{extra}, {grad}, min_lod_clamp(as_type<float>(uint(t.meta))){suffix});
      }}"
                )
                .unwrap(),
                (None, false) => writeln!(
                    s,
                    "      v{id}{field} = t.tex.{method}(smp.state, {spatial}{extra}, {grad}, min_lod_clamp(as_type<float>(uint(t.meta))){suffix});"
                )
                .unwrap(),
                (Some(m), true) => writeln!(
                    s,
                    "      float pf_clamp = ({zero_min}) ? ({m}) : fmax({m}, as_type<float>(uint(t.meta)));
      v{id}{field} = t.tex.{method}(smp.state, {spatial}{extra}, {grad}, min_lod_clamp(pf_clamp){suffix});"
                )
                .unwrap(),
                (Some(m), false) => writeln!(
                    s,
                    "      v{id}{field} = t.tex.{method}(smp.state, {spatial}{extra}, {grad}, min_lod_clamp(fmax({m}, as_type<float>(uint(t.meta)))){suffix});"
                )
                .unwrap(),
            }
        }
        Operation::Implicit { bias } => {
            let b = match bias {
                Some(b) => format!("pf_bias + {b}"),
                None => "pf_bias".to_owned(),
            };
            if compare {
                writeln!(
                    s,
                    "      v{id}{field} = t.tex.{method}(smp.state, {spatial}{extra}, bias({b}){suffix});"
                )
                .unwrap();
            } else {
                match (minimum, fc) {
                    (None, true) => writeln!(
                        s,
                        "      if ({zero_min}) {{
        v{id}{field} = t.tex.{method}(smp.state, {spatial}{extra}, bias({b}){suffix});
      }} else {{
        v{id}{field} = t.tex.{method}(smp.state, {spatial}{extra}, bias({b}), min_lod_clamp(as_type<float>(uint(t.meta))){suffix});
      }}"
                    )
                    .unwrap(),
                    (None, false) => writeln!(
                        s,
                        "      v{id}{field} = t.tex.{method}(smp.state, {spatial}{extra}, bias({b}), min_lod_clamp(as_type<float>(uint(t.meta))){suffix});"
                    )
                    .unwrap(),
                    (Some(m), true) => writeln!(
                        s,
                        "      float pf_clamp = ({zero_min}) ? ({m}) : fmax({m}, as_type<float>(uint(t.meta)));
      v{id}{field} = t.tex.{method}(smp.state, {spatial}{extra}, bias({b}), min_lod_clamp(pf_clamp){suffix});"
                    )
                    .unwrap(),
                    (Some(m), false) => writeln!(
                        s,
                        "      v{id}{field} = t.tex.{method}(smp.state, {spatial}{extra}, bias({b}), min_lod_clamp(fmax({m}, as_type<float>(uint(t.meta)))){suffix});"
                    )
                    .unwrap(),
                }
            }
        }
    }
    Ok(())
}

fn lower(
    output: &mut String,
    ir: &Shader,
    i: &Inst,
    plan: &Plan,
    sample: Sample,
    helper: bool,
) -> Result<()> {
    let Sample {
        reference,
        op,
        minimum,
    } = sample;
    let a = &i.args;
    let r = &plan.access[plan.handles[&a[0]]];
    let dim = shape(r.kind)?;
    let spatial = if helper {
        "pf_pos".into()
    } else {
        dim.sample_spatial(ir, &a[2..6])?
    };
    let mut extra = String::new();
    let direct = plan.direct_zero_lod == i.result;
    let direct_call = direct && !helper;
    let direct_body = direct && helper;
    if helper
        && (direct
            || i.result
                .is_some_and(|id| plan.array_levels.fallback(id).is_some()))
    {
        if dim.array {
            extra.push_str(", pf_slice");
        }
    } else if !direct_call {
        dim.append_layer_for(&mut extra, ir, &a[2..6], plan.compat)?;
    }
    let method = if let Some(reference) = reference {
        write!(extra, ", {reference}").unwrap();
        "sample_compare"
    } else {
        "sample"
    };
    let (offset, suffix, zero_offset) = if dim.cube {
        (String::new(), String::new(), false)
    } else {
        let offsets = dim.offsets(ir, &a[6..9])?;
        let offset = dim.sample_offset(&offsets);
        let suffix = format!(", {offset}");
        (offset, suffix, offsets.iter().all(|&x| x == 0))
    };
    let fetch = |uv: &str, option: &str| {
        format!("t.tex.{method}(smp.state, {uv}{extra}, {option}{suffix})")
    };
    let field = if r.comparison { ".x" } else { "" };
    let id = i.result.unwrap();
    if direct_call {
        let pos_dim = if dim.axes == 1 { 2 } else { dim.axes };
        writeln!(output, "      float{pos_dim} pf_pos = {spatial};").unwrap();
        let mut call_args = String::from("t, smp, pf_pos");
        if dim.array {
            writeln!(output, "      uint pf_slice = {};", dim.sample_layer_for(ir, &a[2..6], plan.compat)?).unwrap();
            call_args.push_str(", pf_slice");
        }
        if r.mip_guard.is_some() {
            call_args.push_str(", pf_project");
        }
        let slice_extra = if dim.array { ", pf_slice" } else { "" };
        writeln!(output, "      if (t.meta == 0ul && {ZERO_BIAS_AND_MIN}) {{").unwrap();
        writeln!(
            output,
            "        v{id} = t.tex.{method}(smp.state, pf_pos{slice_extra}{extra}, level(0.0f){suffix});"
        )
        .unwrap();
        writeln!(output, "      }} else {{").unwrap();
        writeln!(output, "        v{id} = pf_direct_slow{id}({call_args});").unwrap();
        writeln!(output, "      }}").unwrap();
        return Ok(());
    }
    let dest = if helper {
        "pf_out".into()
    } else {
        format!("v{id}{field}")
    };
    let s = &mut *output;
    // Only a 2D image (including an array layer) needs a line of taps.
    // Explicit levels have no footprint. A logical line has no derivative
    // in its synthetic Metal row. A volume includes its depth derivative.
    let filter_line = dim.axes == 2 && !matches!(op, Operation::Level(_));
    let short_lines = helper && plan.short_gradient_lines && plan.shared_gradients.contains(&id);
    let rgb_plane = if !plan.rgb_words || !matches!(op, Operation::Level(_)) {
        None
    } else {
        let sum = if plan.rgb_split && (dim.cube || dim.axes < 3) {
            "PFRgbSplit"
        } else {
            "PFRgbSum<36>"
        };
        Some(RgbPlane {
            sum,
            cube_width: plan.cube_width.contains(&id),
            plane_fma: plan.plane_fma && dim.axes == 2 && !dim.cube,
            volume_interior: plan.volume_interior && dim.axes == 3 && !dim.cube && zero_offset,
            cube: if dim.cube && !dim.array && plan.cached_cube {
                CubeTaps::Cached
            } else if dim.cube && !dim.array && plan.uniform_cube {
                CubeTaps::Uniform
            } else if !dim.cube || dim.array || !plan.cube_centers {
                CubeTaps::Read
            } else if plan.shared_cube_taps {
                let lanes = plan.unit_cube.lanes();
                if lanes && helper {
                    return Err(invalid("cube sharing requires an inline compute site"));
                }
                CubeTaps::Shared { lanes }
            } else if plan.cube_weights {
                CubeTaps::Weighted
            } else {
                CubeTaps::Centers
            },
        })
    };
    let emit_level = |s: &mut String| {
        if dim.cube {
            writeln!(s, "          auto pf_tex = t.tex;").unwrap();
        } else {
            writeln!(
                s,
                "          auto pf_tex = t.tex; ulong pf_state = smp.spatial;"
            )
            .unwrap();
        }
        dim.packed_fetch(s, &spatial, &offset, &extra, filter_line, rgb_plane);
    };
    let packed = r.float16_filter;
    if packed {
        if plan.function_constants {
            writeln!(
                s,
                "      uint pf_image = ({} & {}u) != 0u ? 0u : uint(t.meta >> 32);",
                crate::native_dxil::PF_SPEC_FLAGS_FC_NAME,
                crate::native_dxil::PF_SPEC_NO_PACKED_FILTER,
            )
            .unwrap();
        } else {
            writeln!(s, "      uint pf_image = uint(t.meta >> 32);").unwrap();
        }
        // A tag is meaningful only on an authenticated private pair.
        // Keep the original point path for packed unsigned cubes.
        let test = if dim.cube {
            "pf_image != 0u && (pf_image != 26u || (smp.spatial & 3ul) == 1ul)"
        } else {
            "pf_image != 0u"
        };
        if plan.function_constants {
            writeln!(
                s,
                "      bool pf_packed = ({} & {}u) == 0u && ({test});",
                crate::native_dxil::PF_SPEC_FLAGS_FC_NAME,
                crate::native_dxil::PF_SPEC_NO_PACKED_FILTER,
            )
            .unwrap();
        } else {
            writeln!(s, "      bool pf_packed = {test};").unwrap();
        }
    }
    // Extended bounds are useful only for integer reads. All other images
    // retain their original zero-word hardware path and its live checks.
    let extended = if packed {
        "pf_packed ? pf_read_limits(pf_word) : 0u"
    } else {
        "0u"
    };
    writeln!(s, "      uint pf_word = uint(smp.meta >> 32);").unwrap();
    if direct_body && !dim.cube {
        // Avoid paying for the full filter on a tagged point sample.
        // With ordinary nonzero limits, no view floor, +0 bias and
        // minimum zero, pf_packed_filter calls this same reader once
        // at mip zero. Preserve its mapped border, offsets and layer.
        // Keep legacy, extended and cube handling in the original path.
        writeln!(
            s,
            "      if (pf_packed && uint(t.meta) == 0u && {ZERO_BIAS_AND_MIN} &&"
        )
        .unwrap();
        writeln!(
            s,
            "          pf_word != 0u && (pf_word >> 24) != 0x4eu && (smp.spatial & 3ul) == 0ul) {{"
        )
        .unwrap();
        emit_level(s);
        writeln!(s, "          return pf_level_color(0u, false, pf_mapped_color(pf_image, uint(smp.spatial >> 11) & 31u));").unwrap();
        writeln!(s, "      }}").unwrap();
    }
    if plan.function_constants {
        writeln!(
            s,
            "      uint pf_sampler_limits = ({} & {}u) != 0u ? 0u : ((pf_word >> 24) == 0x4eu ? ({extended}) : pf_word);",
            crate::native_dxil::PF_SPEC_FLAGS_FC_NAME,
            crate::native_dxil::PF_SPEC_ORDINARY_SAMPLER,
        )
        .unwrap();
    } else {
        writeln!(
            s,
            "      uint pf_sampler_limits = (pf_word >> 24) == 0x4eu ? ({extended}) : pf_word;"
        )
        .unwrap();
    }
    let prebiased = helper && plan.level_endpoints && plan.shared_levels.contains(&id);
    if !prebiased {
        if plan.function_constants {
            writeln!(
                s,
                "      float pf_bias = ({} & {}u) != 0u ? 0.0f : as_type<float>(uint(smp.meta));",
                crate::native_dxil::PF_SPEC_FLAGS_FC_NAME,
                crate::native_dxil::PF_SPEC_ZERO_BIAS,
            )
            .unwrap();
        } else {
            writeln!(s, "      float pf_bias = as_type<float>(uint(smp.meta));").unwrap();
        }
    }
    let bias = match &op {
        Operation::Implicit { bias: Some(b) } => format!("pf_bias + {b}"),
        _ => "pf_bias".into(),
    };
    // The descriptor pair and its metadata are uniform within each
    // implicit lookup. Never branch on a per-pixel operand before deriving.
    if minimum.is_none() {
        let option = match &op {
            Operation::Level(l) => format!("level({l})"),
            Operation::Gradient { dx, dy } => format!("{}({dx}, {dy})", dim.metal_gradient()),
            Operation::Implicit { .. } => format!("bias({bias})"),
        };
        // A plain sample still needs the same mip precision and midpoint
        // rule as a gradient lookup. Only the legacy layout lacks limits.
        if helper && plan.level_calls.routes_zero(id) {
            // This group's explicit request is +0. Zero metadata excludes
            // packed spatial filtering and a view minimum. A zero bias and
            // compact minimum then select the first level for every valid
            // upper bound. With an extended sampler this untagged view
            // already uses the hardware branch. Both tests inspect only
            // live register values after the null check.
            writeln!(
                s,
                "      if ((pf_sampler_limits == 0u) | ((t.meta == 0ul) & ({ZERO_BIAS_AND_MIN}))) {{"
            )
            .unwrap();
        } else if !helper && plan.hardware_zero_lod.contains(&id) {
            // Reuse the original fetch: it includes the literal offset and
            // any projected mip. The null and projection checks dominate it.
            // Two filter bits followed by three address bits per spatial axis.
            let mask = (1u32 << (2 + 3 * dim.axes)) - 1;
            writeln!(
                s,
                "      if (pf_sampler_limits == 0u || (pf_packed && uint(t.meta) == 0u &&
          {ZERO_BIAS_AND_MIN} && {ORDINARY_MIP} && (smp.spatial & {mask}ul) == 1ul)) {{"
            )
            .unwrap();
        } else {
            writeln!(s, "      if (pf_sampler_limits == 0u) {{").unwrap();
        }
        writeln!(s, "        {dest} = {};", fetch(&spatial, &option)).unwrap();
        writeln!(s, "      }} else {{").unwrap();
    }

    let mut derivative_lod = |dx: &str, dy: &str| {
        let lod = if dim.cube {
            format!("pf_cube_lod({spatial}, {dx}, {dy}, float(t.tex.get_width()))")
        } else if dim.axes == 2 {
            writeln!(
                s,
                "        float2 pf_extent = float2(t.tex.get_width(), t.tex.get_height());"
            )
            .unwrap();
            writeln!(
                s,
                "        auto pf_fp = pf_footprint(pf_sampler_limits, pf_extent, {dx}, {dy});"
            )
            .unwrap();
            "pf_fp.lod".into()
        } else {
            let extent = if dim.axes == 1 {
                "float2(t.tex.get_width(), 1u)"
            } else {
                "float3(t.tex.get_width(), t.tex.get_height(), t.tex.get_depth())"
            };
            writeln!(s, "        auto pf_extent = {extent};").unwrap();
            format!("pf_isotropic_lod({dx} * pf_extent, {dy} * pf_extent)")
        };
        format!("{lod} + {bias}")
    };
    let requested = match op {
        Operation::Level(l) => l,
        Operation::Gradient { dx, dy } => derivative_lod(&dx, &dy),
        Operation::Implicit { .. } => {
            derivative_lod(&format!("dfdx({spatial})"), &format!("dfdy({spatial})"))
        }
    };
    if !prebiased {
        writeln!(s, "        float pf_requested = {requested};").unwrap();
    }
    if filter_line {
        writeln!(
            s,
            "        auto pf_tap = [&](float2 uv, float l) {{ return {}; }};",
            fetch("uv", "level(l)")
        )
        .unwrap();
        if short_lines {
            short_gradient_line(s, plan.sample_guards.line_blends);
        } else {
            writeln!(s, "        auto pf_fetch = [&](float l) {{ return pf_filter_line(pf_fp, {spatial}, l, pf_tap); }};").unwrap();
        }
    } else {
        writeln!(
            s,
            "        auto pf_fetch = [&](float l) {{ return {}; }};",
            fetch(&spatial, "level(l)")
        )
        .unwrap();
    }
    if !prebiased {
        writeln!(
            s,
            "        float pf_last = float(t.tex.get_num_mip_levels() - 1u);"
        )
        .unwrap();
    }
    if packed {
        let floor = if r.heap_lod_samplers.is_empty() {
            "0.0f"
        } else {
            "as_type<float>(uint(t.meta))"
        };
        let (has_min, min) = minimum
            .as_deref()
            .map_or(("false", "0.0f"), |m| ("true", m));
        writeln!(s, "        if (pf_packed) {{").unwrap();
        if short_lines {
            s.push_str("          pf_out = pf_grad_packed(t, smp, pf_pos, pf_fp, pf_last, pf_requested);\n");
        } else if helper && plan.packed_taps && plan.shared_levels.contains(&id) {
            if !crate::native_dxil::optimize::level_shape(ir, plan, i) || minimum.is_some() {
                return Err(invalid("incompatible packed single-tap level"));
            }
            s.push_str("          pf_out = pf_grad_packed(t, smp, pf_pos, PFFootprint{0.0f, float2(0), 1u}, pf_last, pf_requested);\n");
        } else if let Some(&line) = plan.shared_filters.get(&id) {
            if line != filter_line
                || minimum.is_some()
                || !r.heap_lod_samplers.is_empty()
                || dim.axes != 2
                || dim.array
                || dim.cube
                || r.comparison
            {
                return Err(invalid(
                    "shared packed sample shape changed after verification",
                ));
            }
            let (name, fp) = if line {
                ("pf_plane_line", ", pf_fp")
            } else {
                ("pf_plane_level", "")
            };
            writeln!(s, "          {dest} = {name}(t.tex, smp.spatial, pf_word, pf_image, pf_last, pf_requested, {spatial}, {offset}{fp});").unwrap();
        } else if plan.ordered_levels.contains(&id) {
            if minimum.is_some() || !r.heap_lod_samplers.is_empty() || rgb_plane.is_none() {
                return Err(invalid("unexpected clamp on an ordinary explicit level"));
            }
            emit_level(s);
            writeln!(s, "          {dest} = pf_ordinary_levels(smp.spatial, pf_word, pf_image, pf_last, pf_requested, pf_level_color);").unwrap();
        } else {
            emit_level(s);
            let empty = if dim.cube && minimum.is_some() {
                // The original packed cube tag has no component mapping.
                format!(
                    "pf_image == 26u ? {} : pf_mapped_color(pf_image, 0u)",
                    dim.outside()
                )
            } else {
                "pf_mapped_color(pf_image, 0u)".into()
            };
            let live = if plan.live_samplers.contains(&id) {
                if minimum.is_some() || rgb_plane.is_none() {
                    return Err(invalid("live sampler requires a packed explicit level"));
                }
                ", true"
            } else {
                ""
            };
            writeln!(s, "          {dest} = pf_packed_filter(smp.spatial, pf_word, pf_image, pf_last, {floor}, pf_requested, {has_min}, {min}, pf_level_color, [&]() {{ return {empty}; }}{live});").unwrap();
        }
        writeln!(s, "        }} else {{").unwrap();
    }
    writeln!(
        s,
        "        float pf_hi = pf_last_lod(pf_sampler_limits, pf_last);"
    )
    .unwrap();
    writeln!(
        s,
        "        float pf_lo = float(pf_sampler_limits & 4095u) / 64.0f;"
    )
    .unwrap();
    if !r.heap_lod_samplers.is_empty() {
        // Admission proves the view-relative floor is reachable. Clamp
        // the biased request before mip rounding, keeping the physical
        // endpoints for interpolation. Treating the image floor as a
        // sampler endpoint would send a fractional tap to Metal and
        // quantize its weight. Keep pf_min first for a NaN request.
        writeln!(
            s,
            "        pf_requested = pf_max(as_type<float>(uint(t.meta)), pf_min(pf_hi, pf_requested));"
        )
        .unwrap();
    }
    let filtered = if helper
        && plan.primary_mip
        && (plan.shared_gradients.contains(&id) || plan.shared_levels.contains(&id))
    {
        "pf_primary_mip(pf_sampler_limits, pf_lo, pf_hi, pf_requested, pf_fetch)"
    } else {
        "pf_filter_lod(pf_sampler_limits, pf_lo, pf_hi, pf_requested, pf_fetch)"
    };
    // Branch after derivatives. The same compiled operation can see
    // different exact or projected views and samplers on successive draws.
    if let Some(minimum) = &minimum {
        // Intersect before mip rounding. Only the physical sampler
        // shortens the interpolation interval. Read the actual view for
        // absent components and mapping when the intersection is empty.
        writeln!(s, "        float pf_minimum = pf_max(pf_lo, {minimum});").unwrap();
        writeln!(s, "        bool pf_empty = pf_minimum > pf_hi;").unwrap();
        writeln!(
            s,
            "        pf_requested = pf_max(pf_minimum, pf_min(pf_hi, pf_requested));"
        )
        .unwrap();
        writeln!(
            s,
            "        {dest} = pf_empty ? {} : {filtered};",
            dim.outside()
        )
        .unwrap();
    } else {
        writeln!(s, "        {dest} = {filtered};").unwrap();
    }
    if packed {
        writeln!(s, "        }}").unwrap();
    }
    if minimum.is_none() {
        writeln!(s, "      }}").unwrap();
    }
    Ok(())
}

#[derive(Clone, Copy)]
pub(in crate::native_dxil) struct RgbPlane {
    cube_width: bool,
    sum: &'static str,
    cube: CubeTaps,
    plane_fma: bool,
    volume_interior: bool,
}

#[derive(Clone, Copy)]
enum CubeTaps {
    Read,
    Uniform,
    Cached,
    Centers,
    Weighted,
    Shared { lanes: bool },
}

impl Shape {
    /// Fetch one view-relative mip. The original footprint, rounded array
    /// layer and immediate offset apply independently at each chosen level.
    pub(in crate::native_dxil) fn packed_fetch(
        self,
        s: &mut String,
        spatial: &str,
        offset: &str,
        extra: &str,
        line: bool,
        rgb_plane: Option<RgbPlane>,
    ) {
        if self.cube {
            writeln!(s, "          auto pf_cube = pf_cube_project({spatial});").unwrap();
            let width = if rgb_plane.is_some_and(|p| p.cube_width) {
                // Mip zero belongs to the current view, even for a partial
                // range. Each following extent halves with floor, down to 1.
                writeln!(s, "          uint pf_base_width = pf_tex.get_width(0u);").unwrap();
                "max(1u, pf_base_width >> m)"
            } else {
                "pf_tex.get_width(m)"
            };
            writeln!(
                s,
                "          auto pf_level_color = [&](uint m, bool linear, float4) {{"
            )
            .unwrap();
            if let Some(RgbPlane {
                sum,
                cube: CubeTaps::Shared { lanes },
                ..
            }) = rgb_plane
            {
                // One coordinate calculation and one set of reads. The format
                // word guards the narrow sum, while the stricter metadata and
                // selected mip checks independently guard center sampling.
                writeln!(s, "            uint pf_side = {width};").unwrap();
                let lanes = if lanes { ", pf_lane, pf_width" } else { "" };
                writeln!(s, "            return pf_center_filter<{sum}>(pf_tex, m, pf_cube.face, pf_cube.uv, int(pf_side), linear, pf_center_supported(t.meta, linear, pf_side), (pf_image & 255u) == 26u{lanes});").unwrap();
                writeln!(s, "          }};").unwrap();
                return;
            }
            writeln!(s, "            auto read_texel = [&](uint2 p, uint f) {{ return pf_tex.read(p, f{extra}, m); }};").unwrap();
            let mut args = "pf_cube.face, pf_cube.uv, int(pf_tex.get_width(m)), linear, read_texel";
            if let Some(RgbPlane { sum, cube, .. }) = rgb_plane {
                if !matches!(cube, CubeTaps::Read | CubeTaps::Uniform | CubeTaps::Cached) {
                    writeln!(s, "            uint pf_side = {width};").unwrap();
                    args = "pf_cube.face, pf_cube.uv, int(pf_side), linear, read_texel";
                }
                if matches!(cube, CubeTaps::Weighted) {
                    // Only the authenticated format allows narrow arithmetic.
                    // The stricter center check controls point transport alone.
                    writeln!(s, "            if ((pf_image & 255u) == 26u) return pf_center_filter<{sum}>(pf_tex, m, pf_cube.face, pf_cube.uv, int(pf_side), linear, pf_center_supported(t.meta, linear, pf_side));").unwrap();
                } else {
                    if matches!(cube, CubeTaps::Centers) {
                        writeln!(s, "            if (pf_center_supported(t.meta, linear, pf_side)) return pf_center_filter<{sum}>(pf_tex, m, pf_cube.face, pf_cube.uv, int(pf_side));").unwrap();
                    }
                    writeln!(s, "            if ((pf_image & 255u) == 26u) return pf_cube_spatial<{sum}>({args});").unwrap();
                    if matches!(cube, CubeTaps::Cached) {
                        writeln!(s, "            if (linear && (pf_image & 255u) == 10u && uint(t.meta) == 0u &&
                smp.meta == 0xa17c000000000000ul && smp.spatial == 1ul)
              return pf_cube_cached({args});").unwrap();
                    } else if matches!(cube, CubeTaps::Uniform) {
                        // Ordinary linear clamp, no view floor, bias or sampler restriction.
                        writeln!(s, "            float4 pf_common;
            if (linear && (pf_image & 255u) == 10u && uint(t.meta) == 0u &&
                smp.meta == 0xa17c000000000000ul && smp.spatial == 1ul &&
                pf_uniform_cube(pf_cube, {spatial}, int(pf_tex.get_width(m)), read_texel, pf_common))
              return pf_common;").unwrap();
                    }
                }
            }
            writeln!(s, "            return pf_cube_spatial({args});").unwrap();
            writeln!(s, "          }};").unwrap();
            return;
        }
        let (depth, coord, uv, delta) = if self.axes == 3 {
            (
                "pf_tex.get_depth(m)",
                "p",
                spatial.to_owned(),
                offset.to_owned(),
            )
        } else {
            (
                "1u",
                "p.xy",
                format!("float3({spatial}, 0.5f)"),
                format!("int3({offset}, 0)"),
            )
        };
        writeln!(
            s,
            "          auto pf_level_color = [&](uint m, bool linear, float4 border) {{"
        )
        .unwrap();
        let height = if self.axes == 1 {
            "1u"
        } else {
            "pf_tex.get_height(m)"
        };
        writeln!(
            s,
            "            int3 extent(pf_tex.get_width(m), {height}, {depth});"
        )
        .unwrap();
        writeln!(s, "            auto read_texel = [&](uint3 p) {{ return pf_tex.read({coord}{extra}, m); }};").unwrap();
        let args = format!(
            "extent, {delta}, {}u, uint(pf_state), linear, border, read_texel",
            self.axes
        );
        if line {
            writeln!(s, "            auto tap = [&](float2 uv, float) {{ return pf_packed_spatial(float3(uv, 0.5f), {args}); }};").unwrap();
            writeln!(
                s,
                "            return pf_filter_line(pf_fp, {spatial}, float(m), tap);"
            )
            .unwrap();
        } else if rgb_plane.is_some_and(|plane| plane.plane_fma) {
            writeln!(s, "            return pf_plane_spatial({uv}, extent, {delta}, uint(pf_state), linear, border, read_texel, (pf_image & 255u) == 26u);").unwrap();
        } else {
            if rgb_plane.is_some_and(|plane| plane.volume_interior) {
                writeln!(s, "            if ((pf_image & 255u) == 26u) return pf_dense_volume(pf_tex, m, {uv}, extent, uint(pf_state), linear, border);").unwrap();
            } else if let Some(RgbPlane { sum, .. }) = rgb_plane {
                writeln!(s, "            if ((pf_image & 255u) == 26u) return pf_packed_spatial<{sum}, PFRgbSum<44>>({uv}, {args});").unwrap();
            }
            writeln!(s, "            return pf_packed_spatial({uv}, {args});").unwrap();
        }
        writeln!(s, "          }};").unwrap();
    }
}
