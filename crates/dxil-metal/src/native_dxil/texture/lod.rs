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

/// `prefix` ends immediately before the Metal LOD option. Keep offsets
/// literal in the original call, including inside the explicit-level lambda.
pub(super) struct Sample {
    pub dim: Shape,
    pub dest: String,
    pub prefix: String,
    pub suffix: String,
}

pub(super) enum Operation<'a> {
    Level(&'a str),
    Implicit(&'a str),
    Bias(&'a str),
    Clamped(String),
}

impl Sample {
    pub(super) fn emit(&self, s: &mut String, lod: &str, op: Operation<'_>) {
        let Self {
            dim,
            dest,
            prefix,
            suffix,
        } = self;
        writeln!(s, "      uint pf_sampler_limits = uint(smp.meta >> 32);").unwrap();
        // A legacy slot keeps its original lookup. Effective anisotropy
        // needs the actual spatial footprint. Admission excludes combining
        // this with implicit bias or a per-instruction minimum. A plain,
        // unbiased implicit lookup can use the original hardware path too.
        let hardware = match &op {
            Operation::Level(option) | Operation::Bias(option) => {
                Some(("pf_sampler_limits == 0u", option))
            }
            Operation::Implicit(option) => Some((
                "pf_sampler_limits == 0u || as_type<float>(uint(smp.meta)) == 0.0f",
                option,
            )),
            Operation::Clamped(_) => None,
        };
        if let Some((condition, option)) = hardware {
            writeln!(s, "      if ({condition}) {{").unwrap();
            writeln!(s, "        {dest} = {prefix}{option}{suffix};").unwrap();
            writeln!(s, "      }} else {{").unwrap();
        }
        // Evaluate derivatives with the whole quad before any per-lane
        // decision. Only explicit levels are used below the empty test.
        writeln!(s, "        float pf_requested = {lod};").unwrap();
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
        writeln!(
            s,
            "        auto pf_fetch = [&](float l) {{ return {prefix}level(l){suffix}; }};"
        )
        .unwrap();
        let filtered = "pf_filter_lod(pf_sampler_limits, pf_lo, pf_hi, pf_requested, pf_fetch)";
        if let Operation::Clamped(minimum) = &op {
            // D3D11.3 §§5.8.5 and 5.9.4.5.4. Intersect the view, sampler
            // and instruction intervals before rounding to any mip. The
            // descriptor null guard remains outside this block.
            // Only the physical sampler can shorten the interpolation
            // interval. An instruction minimum can fall between its mips.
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
        if hardware.is_some() {
            writeln!(s, "      }}").unwrap();
        }
    }
}
