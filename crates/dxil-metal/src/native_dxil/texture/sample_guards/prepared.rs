//! Prepay only checks that are identical for every invocation of a draw.
//! Collect requirements from the verified calls, never from a capture.
use super::{header, table_slot, Id, Kind, Plan, SampleGuards, Shader};
use crate::native_dxil::{optimize, texture::GradientColor};
use std::{
    collections::{BTreeMap, BTreeSet},
    fmt::Write,
};

pub(in crate::native_dxil) struct Filters {
    pub checks: String,
    pub helpers: String,
    pub squares: bool,
    pub scales: bool,
    pub color: GradientColor,
    pub handles: bool,
    pub planes: bool,
    pub zeros: bool,
    pub quarters: bool,
    pub endpoints: bool,
    pub shared_isotropic: bool,
    pub single_lines: BTreeSet<Id>,
}

#[derive(Default)]
struct Requirements {
    single: Vec<Id>,
    line: bool,
    first: bool,
    upper: Option<u32>,
}

impl Requirements {
    // Compare every sampler to the largest mip interval visited by the
    // domain. A single-level view, or a smaller interval, is safe too.
    fn emit(&self, s: &mut String, table: u32, slot: u32) -> Option<()> {
        let reject = match (!self.single.is_empty(), self.line) {
            (true, false) => "mode != 0xa1u",
            (false, true) => "mode != 0xb2u",
            (false, false) => "(mode != 0xa1u && mode != 0xb2u)",
            (true, true) => return None,
        };
        writeln!(s, "    {{
        constant auto* samplers = reinterpret_cast<constant PFTable<PFSampler>*>(root + {table})->slots;
        if (samplers == nullptr) return 15u;
        ulong meta = samplers[{slot}u].meta;
        uint word = uint(meta >> 32), mode = word >> 24;
        float bias = as_type<float>(uint(meta));
        if ({reject} || !isfinite(bias) || (word & 4095u) != 0u ||
            pf_last_lod(word, last) != last) return 16u;").ok()?;
        if self.first {
            s.push_str("        if (bias > 0.0f) return 17u;\n");
        }
        if let Some(bits) = self.upper {
            writeln!(
                s,
                "        if (!(as_type<float>(0x{bits:08x}u) + bias >= last)) return 18u;"
            )
            .ok()?;
        }
        s.push_str("    }\n");
        Some(())
    }
}

impl SampleGuards {
    pub(in crate::native_dxil) fn filters(
        &self,
        ir: &Shader,
        plan: &Plan,
        passes: &crate::native_dxil::Passes,
    ) -> Option<Filters> {
        if !self.linear_mip_pairs
            || !self.shared_line_samples
            || plan.fragment_visibility
            || plan.prepared_gradients
            || (!plan.shared_levels.is_empty() && !self.guarded_endpoints)
            || plan
                .access
                .iter()
                .any(|r| r.guarded_texture && !matches!(r.kind, Kind::Texture2d { component: 9 }))
        {
            return None;
        }
        let mut slots = BTreeMap::<_, Requirements>::new();
        let mut seen = 0;
        for i in ir.blocks.iter().flat_map(|b| &b.code) {
            let Some(id) = i.result else { continue };
            let gradient = plan.shared_gradients.contains(&id);
            if !gradient && !plan.shared_levels.contains(&id) {
                continue;
            }
            // A fixed texture used by the same helper is outside the
            // selector walk. Likewise, never infer a sampler from a
            // dynamic table index, an excluded binding or another call.
            let texture = &plan.access[*plan.handles.get(i.args.first()?)?];
            if !texture.guarded_texture || !self.contains(i) {
                return None;
            }
            let req = slots.entry(table_slot(plan, i)?).or_default();
            if gradient {
                if self.footprints.contains_key(&id) {
                    req.line = true;
                } else {
                    req.single.push(id);
                }
            } else {
                match optimize::bits(&ir.values, *i.args.get(9)?)? {
                    0 => req.first = true,
                    // For one bias and positive normal levels, it
                    // suffices to check the smallest requested level.
                    v @ 0x0080_0000..=0x7f7f_ffff => {
                        req.upper = Some(req.upper.map_or(v, |old| old.min(v)))
                    }
                    _ => return None,
                }
            }
            seen += 1;
        }
        if seen != plan.shared_gradients.len() + plan.shared_levels.len()
            || slots.is_empty()
            || slots.len() > 32
        {
            return None;
        }
        let mut checks = String::new();
        let mut single_lines = BTreeSet::new();
        for ((table, slot), mut req) in slots {
            // Only a repeated footprint at this exact table and slot
            // establishes the B2 check. Keep A1 for unrelated samplers.
            // No two calls share derivatives just because the slot agrees.
            if passes.prepared_single_lines && req.line {
                single_lines.extend(std::mem::take(&mut req.single));
            }
            req.emit(&mut checks, table, slot)?;
        }
        let shared_isotropic = passes.prepared_isotropic
            && self.footprints.len() + single_lines.len() < plan.shared_gradients.len();
        // One common type keeps a single short filter. Unless all
        // calls are lines, require the checked one-tap helper too.
        let all_lines = self.footprints.len() + single_lines.len() == plan.shared_gradients.len();
        let color = if passes.prepared_channels && (shared_isotropic || all_lines) {
            GradientColor::required(ir, &plan.shared_gradients)
        } else {
            GradientColor::Rgba
        };
        let squares = passes.prepared_squares
            && self.shared_ellipse
            && self.bounded_ellipse
            && !self.footprints.is_empty();
        let mut helpers = String::new();
        let scales = passes.prepared_scales && squares;
        let planes = passes.prepared_planes && shared_isotropic && scales;
        let zeros = passes.prepared_zeros && scales;
        if squares {
            helpers.push_str(if zeros {
                include_str!(concat!(env!("OUT_DIR"), "/square_scaled_zero.metal"))
            } else if scales {
                include_str!(concat!(env!("OUT_DIR"), "/square_scaled.metal"))
            } else {
                include_str!(concat!(env!("OUT_DIR"), "/square.metal"))
            });
        }
        // Each caller already has a handle for its null and mip checks.
        // Only the texture crosses this boundary by value. Sampling still
        // uses the same sampler table entry after the texture was accepted.
        let handles = passes.prepared_handles
            && (shared_isotropic || !self.footprints.is_empty() || !single_lines.is_empty());
        let quarters = handles && passes.prepared_quarters;
        // The two checked line helpers can share the complete scale and
        // sample calculation. A separate isotropic caller still needs
        // the general footprint interface until it uses a square plan.
        let share_square =
            handles && squares && !single_lines.is_empty() && (!shared_isotropic || planes);
        let apply = if handles || color != GradientColor::Rgba {
            use super::super::lod::LineInput;
            let input = if handles {
                LineInput::Handle {
                    quarters,
                    square: share_square,
                }
            } else {
                LineInput::Record
            };
            super::super::lod::short_apply(&mut helpers, self, color, input)
        } else {
            color.apply()
        };
        let (arg, footprint) = if handles {
            ("t.tex", "fp.lod, fp.span, fp.taps == 1u")
        } else {
            ("t", "fp")
        };
        let filtered = format!(
            "  return {apply}({arg}, smp, as_type<float>(uint(smp.meta)), pf_pos, {footprint}, last);\n}}\n"
        );
        let params = "float2 pf_dx, float2 pf_dy";
        if !single_lines.is_empty() {
            // No reusable plan for this call. Evaluate its own gradients
            // only after the null check. The general path uses the same
            // texel-space footprint as an unplanned ordinary SampleGrad.
            super::color_header(
                &mut helpers,
                "pf_ready_single_line",
                self.gradient_table,
                params,
                color,
            );
            if share_square {
                helpers.push_str(
                    "  return pf_short_handle(t.tex, smp, pf_pos, pf_dx, pf_dy, pf_square_plan(pf_dx, pf_dy));\n}\n",
                );
            } else {
                helpers.push_str("  float last = float(t.tex.get_num_mip_levels() - 1u);\n");
                helpers.push_str(if squares {
                    "  auto fp = pf_square(pf_square_plan(pf_dx, pf_dy), t.tex.get_width(), pf_dx, pf_dy);\n"
                } else {
                    "  float2 size = float2(t.tex.get_width(), t.tex.get_height());
  auto fp = pf_footprint(0xb2000000u, size, pf_dx, pf_dy);\n"
                });
                helpers.push_str(&filtered);
            }
        }
        if !planes {
            super::color_header(
                &mut helpers,
                "pf_ready_grad_plane",
                self.gradient_table,
                params,
                if shared_isotropic {
                    color
                } else {
                    GradientColor::Rgba
                },
            );
            helpers.push_str("  float last = float(t.tex.get_num_mip_levels() - 1u);\n");
            // Every live view passed the same square check, including the
            // one-tap samplers that have no shared two-tap footprint.
            helpers.push_str(if scales {
                "  float2 size = float2(float(t.tex.get_width()));\n"
            } else {
                "  float2 size = float2(t.tex.get_width(), t.tex.get_height());\n"
            });
            if shared_isotropic {
                // Exactly one tap. pf_short_apply selects the unchanged
                // position, including signed zeros, and skips both second
                // taps. Bias is added after the longer squared length's log.
                helpers.push_str(if scales {
                "  PFFootprint fp = {pf_line_lod(pf_dx * size, pf_dy * size), float2(0), 1u};\n"
            } else {
                "  PFFootprint fp = {pf_isotropic_lod(pf_dx * size, pf_dy * size), float2(0), 1u};\n"
            });
                helpers.push_str(&filtered);
            } else {
                helpers.push_str(
                "  float lod = pf_isotropic_lod(pf_dx * size, pf_dy * size) + as_type<float>(uint(smp.meta));
  float l = min(last, pf_max(0.0f, pf_min(last, lod)));
  float base = floor(l);
  auto at = [&](float m) { return t.tex.sample(smp.state, pf_pos, level(m), int2(0)); };
  float4 a = at(base);
  if (l == base) return a;\n",
            );
                helpers.push_str(if self.line_blends {
                    "  return pf_between(a, at(base + 1.0f), l - base);\n}\n"
                } else {
                    "  return pf_weighted(a, at(base + 1.0f), l - base);\n}\n"
                });
            }
        }
        super::color_header(
            &mut helpers,
            "pf_ready_planned",
            self.gradient_table,
            if squares {
                "float2 pf_dx, float2 pf_dy, PFSquarePlan line"
            } else {
                "float2 pf_dx, float2 pf_dy, PFPlanePlan line"
            },
            color,
        );
        if share_square {
            helpers
                .push_str("  return pf_short_handle(t.tex, smp, pf_pos, pf_dx, pf_dy, line);\n}\n");
        } else {
            helpers.push_str("  float last = float(t.tex.get_num_mip_levels() - 1u);\n");
            helpers.push_str(if squares {
                "  auto fp = pf_square(line, t.tex.get_width(), pf_dx, pf_dy);\n"
            } else {
                "  uint2 size = uint2(t.tex.get_width(), t.tex.get_height());
  auto fp = pf_matches_plan(line, 0xb2000000u, size)
      ? pf_rescale(line, size.x)
      : pf_footprint(0xb2000000u, float2(size), pf_dx, pf_dy);\n"
            });
            helpers.push_str(&filtered);
        }
        let endpoints = passes.prepared_endpoints && !plan.shared_levels.is_empty();
        if !plan.shared_levels.is_empty() {
            header(
                &mut helpers,
                "pf_ready_shared_level",
                self.level_table,
                "float pf_level",
            );
            // The original call still checks for a null before sampling.
            // Only the checked callers remap upper requests to a level
            // guaranteed to reach the last mip of the actual view.
            helpers.push_str(if endpoints {
                "  return t.tex.sample(smp.state, pf_pos, level(pf_level), int2(0));\n}\n"
            } else {
                "  float m = pf_level == 0.0f ? 0.0f : float(t.tex.get_num_mip_levels() - 1u);
  return t.tex.sample(smp.state, pf_pos, level(m), int2(0));
}\n"
            });
        }
        Some(Filters {
            checks,
            helpers,
            squares,
            scales,
            color,
            handles,
            planes,
            zeros,
            quarters,
            endpoints,
            shared_isotropic,
            single_lines,
        })
    }
}
