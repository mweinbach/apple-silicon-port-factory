//! Shared lowering for color, depth and comparisons. Resolve the view and
//! sampler before computing derivatives. A per-lane clamp must never remove
//! a neighbor from an implicit derivative.
use super::*;

impl Shape {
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

pub(super) enum Operation {
    Level(String),
    Gradient { dx: String, dy: String },
    Implicit { bias: Option<String> },
}

/// Keep the offset literal, the layer independent of the footprint and
/// the comparison reference inside every spatial fetch.
pub(super) fn emit(
    s: &mut String,
    ir: &Shader,
    i: &Inst,
    r: &ResourceAccess,
    reference: Option<String>,
    op: Operation,
    minimum: Option<String>,
) -> Result<()> {
    let a = &i.args;
    let dim = shape(r.kind)?;
    let spatial = dim.sample_spatial(ir, &a[2..6])?;
    let mut extra = String::new();
    dim.append_layer(&mut extra, ir, &a[2..6])?;
    let method = if let Some(reference) = reference {
        write!(extra, ", {reference}").unwrap();
        "sample_compare"
    } else {
        "sample"
    };
    let suffix = if dim.cube {
        String::new()
    } else {
        format!(", {}", dim.sample_offset(&dim.offsets(ir, &a[6..9])?))
    };
    let fetch = |uv: &str, option: &str| {
        format!("t.tex.{method}(smp.state, {uv}{extra}, {option}{suffix})")
    };
    let field = if r.comparison { ".x" } else { "" };
    let dest = format!("v{}{field}", i.result.unwrap());
    writeln!(s, "      uint pf_sampler_limits = uint(smp.meta >> 32);").unwrap();
    writeln!(s, "      float pf_bias = as_type<float>(uint(smp.meta));").unwrap();
    let bias = match &op {
        Operation::Implicit { bias: Some(b) } => format!("pf_bias + {b}"),
        _ => "pf_bias".into(),
    };
    // The descriptor pair and its metadata are uniform within each
    // implicit lookup. Never branch on a per-pixel operand before deriving.
    if minimum.is_none() {
        let option = match &op {
            Operation::Level(l) => format!("level({l})"),
            Operation::Gradient { dx, dy } => format!("gradient2d({dx}, {dy})"),
            Operation::Implicit { .. } => format!("bias({bias})"),
        };
        let plain = if matches!(op, Operation::Implicit { bias: None }) {
            " || pf_bias == 0.0f"
        } else {
            ""
        };
        writeln!(s, "      if (pf_sampler_limits == 0u{plain}) {{").unwrap();
        writeln!(s, "        {dest} = {};", fetch(&spatial, &option)).unwrap();
        writeln!(s, "      }} else {{").unwrap();
    }

    let gradients = match &op {
        Operation::Gradient { dx, dy } => Some((dx.clone(), dy.clone())),
        Operation::Implicit { .. } if dim.axes == 2 => {
            Some((format!("dfdx({spatial})"), format!("dfdy({spatial})")))
        }
        _ => None,
    };
    if let Some((dx, dy)) = gradients {
        let height = if dim.axes == 1 {
            "1u"
        } else {
            "t.tex.get_height()"
        };
        writeln!(
            s,
            "        float2 pf_extent = float2(t.tex.get_width(), {height});"
        )
        .unwrap();
        writeln!(
            s,
            "        auto pf_fp = pf_footprint(pf_sampler_limits, pf_extent, {dx}, {dy});"
        )
        .unwrap();
        writeln!(s, "        float pf_requested = pf_fp.lod + {bias};").unwrap();
        writeln!(
            s,
            "        auto pf_tap = [&](float2 uv, float l) {{ return {}; }};",
            fetch("uv", "level(l)")
        )
        .unwrap();
        writeln!(s, "        auto pf_fetch = [&](float l) {{ return pf_filter_line(pf_fp, {spatial}, l, pf_tap); }};").unwrap();
    } else {
        let lod = match &op {
            Operation::Level(l) => l.clone(),
            Operation::Implicit { .. } => {
                let hardware = format!("t.tex.calculate_unclamped_lod(smp.state, {spatial})");
                if dim.cube {
                    format!("((pf_sampler_limits >> 24) >= 0xb2u ? pf_cube_lod({spatial}, dfdx({spatial}), dfdy({spatial}), float(t.tex.get_width())) : {hardware}) + {bias}")
                } else {
                    format!("{hardware} + {bias}")
                }
            }
            Operation::Gradient { .. } => unreachable!(),
        };
        writeln!(s, "        float pf_requested = {lod};").unwrap();
        writeln!(
            s,
            "        auto pf_fetch = [&](float l) {{ return {}; }};",
            fetch(&spatial, "level(l)")
        )
        .unwrap();
    }
    writeln!(
        s,
        "        float pf_last = float(t.tex.get_num_mip_levels() - 1u);"
    )
    .unwrap();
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
    let filtered = "pf_filter_lod(pf_sampler_limits, pf_lo, pf_hi, pf_requested, pf_fetch)";
    if let Some(minimum) = minimum {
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
        writeln!(s, "      }}").unwrap();
    }
    Ok(())
}
