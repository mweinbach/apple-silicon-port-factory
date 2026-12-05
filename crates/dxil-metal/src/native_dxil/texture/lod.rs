//! Shared lowering for color, depth and comparisons. Resolve the view and
//! sampler before computing derivatives. A per-lane clamp must never remove
//! a neighbor from an implicit derivative.
use super::*;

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
            Operation::Gradient { dx, dy } => format!("{}({dx}, {dy})", dim.metal_gradient()),
            Operation::Implicit { .. } => format!("bias({bias})"),
        };
        // A plain sample still needs the same mip precision and midpoint
        // rule as a gradient lookup. Only the legacy layout lacks limits.
        writeln!(s, "      if (pf_sampler_limits == 0u) {{").unwrap();
        writeln!(s, "        {dest} = {};", fetch(&spatial, &option)).unwrap();
        writeln!(s, "      }} else {{").unwrap();
    }

    // Only a 2D image (including an array layer) needs a line of taps.
    // Explicit levels have no footprint. A logical line has no derivative
    // in its synthetic Metal row. A volume includes its depth derivative.
    let filter_line = dim.axes == 2 && !matches!(op, Operation::Level(_));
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
    writeln!(s, "        float pf_requested = {requested};").unwrap();
    if filter_line {
        writeln!(
            s,
            "        auto pf_tap = [&](float2 uv, float l) {{ return {}; }};",
            fetch("uv", "level(l)")
        )
        .unwrap();
        writeln!(s, "        auto pf_fetch = [&](float l) {{ return pf_filter_line(pf_fp, {spatial}, l, pf_tap); }};").unwrap();
    } else {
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
    if !r.heap_lod_samplers.is_empty() {
        // The live proof requires a mip-zero view and an integral floor
        // within both maxima. Raising the lower endpoint before splitting
        // cannot cut a fractional tap interval. Keep the original extent,
        // tap line, bias and sampler, including any fractional endpoints.
        writeln!(
            s,
            "        pf_lo = max(pf_lo, as_type<float>(uint(t.meta)));"
        )
        .unwrap();
    }
    let hardware = "pf_filter_lod(pf_sampler_limits, pf_lo, pf_hi, pf_requested, pf_fetch)";
    // Branch after derivatives. The same compiled operation can see
    // different exact or projected views and samplers on successive draws.
    let filtered = if r.cube_samplers.is_some() {
        use super::super::cube_filter::{LINEAR, PACKED};
        writeln!(s, "        float3 pf_ray = {spatial};").unwrap();
        writeln!(
            s,
            "        bool pf_spatial = (t.meta >> 32) == {PACKED}ul && smp.spatial == {LINEAR}ul;"
        )
        .unwrap();
        writeln!(
            s,
            "        auto pf_width = [&](uint m) {{ return t.tex.get_width(m); }};"
        )
        .unwrap();
        writeln!(s, "        auto pf_read_cube = [&](uint2 p, uint f, uint m) {{ return t.tex.read(p, f{extra}, m); }};").unwrap();
        format!("(pf_spatial ? pf_cube_filter(pf_ray, pf_sampler_limits, pf_lo, pf_hi, pf_requested, pf_width, pf_read_cube) : {hardware})")
    } else {
        hardware.into()
    };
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
