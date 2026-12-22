//! Generate the linked Metal stage boundary around the common SSA body.
use super::super::{bindings::Plan, emit, ir::Shader, unsupported, FragmentGradient, Result};
use super::{uses, Component, Field, Interface, Semantic};
use crate::runtime::STAGE_IN_ATTRIBUTE_START_INDEX;
use std::fmt::Write;

impl Field {
    pub(in crate::native_dxil) fn declaration(&self, fragment_input: bool) -> Result<String> {
        self.declaration_as(fragment_input, self.component, self.width)
    }

    fn declaration_as(
        &self,
        fragment_input: bool,
        component: Component,
        width: u32,
    ) -> Result<String> {
        let scalar = match component {
            Component::Float => "float",
            Component::Int => "int",
            Component::Uint => "uint",
        };
        let width = if width == 1 {
            String::new()
        } else {
            width.to_string()
        };
        let attribute = match self.semantic {
            Semantic::Attribute(n) => format!(
                "attribute({})",
                STAGE_IN_ATTRIBUTE_START_INDEX + u64::from(n)
            ),
            Semantic::Varying => {
                let mut attr = format!("user({})", super::varying(&self.name, self.index)?);
                if fragment_input {
                    write!(attr, ", {}", self.interpolation).unwrap();
                }
                attr
            }
            Semantic::Position => "position".into(),
            Semantic::Layer => "render_target_array_index".into(),
            Semantic::Viewport => "viewport_array_index".into(),
            Semantic::Target => format!("color({})", self.index),
            Semantic::Depth(mode) => format!("depth({mode})"),
            Semantic::Coverage => "sample_mask".into(),
            _ => return Err(unsupported(format!("{} is a system argument", self.name))),
        };
        Ok(format!(
            "  {scalar}{width} {} [[{attribute}]];\n",
            self.member()
        ))
    }

    pub(in crate::native_dxil) fn load(&self, column: u32) -> String {
        use Semantic::*;
        match self.semantic {
            // Metal includes the draw bases in both IDs. Subtract in unsigned
            // arithmetic, including when an indexed draw has a negative base.
            VertexId => "(pf_vertex - pf_base_vertex)".into(),
            InstanceId => "(pf_instance - pf_base_instance)".into(),
            // D3D11.3 functional spec, Pixel Shader Input Registers. D3D
            // takes the reciprocal *after* interpolation. Metal supplies
            // the linearly interpolated 1/w directly (MSL fragment inputs).
            Position if column == 3 => "(1.0f / pf_position.w)".into(),
            Position => format!("pf_position[{column}]"),
            FrontFace => "(pf_front ? ~0u : 0u)".into(),
            PrimitiveId => "pf_primitive".into(),
            Layer => "pf_layer".into(),
            Viewport => "pf_viewport".into(),
            Attribute(_) | Varying if self.component == Component::Int => {
                format!("as_type<uint>(pf_in.{})", self.lane(column, self.width))
            }
            Attribute(_) | Varying => format!("pf_in.{}", self.lane(column, self.width)),
            _ => unreachable!("verified loadInput"),
        }
    }
}

impl Interface {
    /// Rasterizing vertices cannot publish faults. The encoder orders the
    /// companion's writes before this entry reads the report. Keep the full
    /// original vertex program, including each checked access, on this path.
    fn checked_vertex(
        &self,
        s: &mut String,
        ir: &Shader,
        plan: &Plan,
        entry: &str,
        args: &str,
        align_root: bool,
    ) -> Result<Vec<FragmentGradient>> {
        use super::super::indexed::draw;
        let pos = self
            .outputs
            .iter()
            .find(|f| f.semantic == Semantic::Position)
            .ok_or_else(|| unsupported("checked vertex requires a position"))?
            .member();
        draw::emit_vertex_check(s, ir, plan, entry)?;
        let mut prologue = String::new();
        if align_root {
            prologue.push_str("  constant uint* root = reinterpret_cast<constant uint*>(pf_root_raw);\n");
        }
        draw::prologue(&mut prologue, plan)?;
        let mut body = String::from("  PFOutput pf_out;\n");
        let lut_scope = format!("cv_{entry}");
        let exit = format!("pf_out.{pos} = pf_pos_f32x4(pf_out.{pos}); return pf_out;");
        let (_, sites) =
            emit::body_with_gradients_in(&mut body, ir, plan, &exit, Some(&lut_scope))?;
        super::super::memory::constant_declarations(s, ir, &lut_scope);
        writeln!(s, r#"inline PFOutput pf_rejected_vertex() {{
  PFOutput out = {{}};
  out.{pos} = float4(2.0f, 2.0f, 0.0f, 1.0f);
  return out;
}}
[[host_name("{entry}")]]
vertex PFOutput pf_vertex_main({args}) {{
{prologue}
  if (pf_indexed != nullptr && atomic_load_explicit(pf_indexed->report, memory_order_relaxed) != 0u)
    return pf_rejected_vertex();
{body}
}}"#).unwrap();
        Ok(sites)
    }

    pub(in crate::native_dxil) fn rejected_pixel(&self) -> &'static str {
        // The diagnostic precedes discard, which suppresses subsequent
        // stores. A discarded output still needs the entry's return type.
        if self.outputs.iter().any(|f| self.output_mask(f) != 0)
            || (!self.vertex && self.sample_mask.is_some())
        {
            "    discard_fragment(); return {};\n"
        } else {
            "    discard_fragment(); return;\n"
        }
    }

    pub(in crate::native_dxil) fn emit(
        &self,
        s: &mut String,
        ir: &Shader,
        plan: &Plan,
        entry: &str,
        ordered_routing: bool,
    ) -> Result<Vec<FragmentGradient>> {
        use Semantic::*;
        let has = |kind| self.inputs.iter().any(|f| f.semantic == kind);
        let mut args = Vec::new();
        let mut input = String::new();
        let primitive_base = ordered_routing && has(PrimitiveId);
        if primitive_base {
            input.push_str("  uint primitive_base [[user(pf_ordered_primitive_base), flat]];\n");
        }
        for f in &self.inputs {
            if matches!(f.semantic, Attribute(_) | Varying) {
                input.push_str(&f.declaration(!self.vertex)?);
            }
        }
        if !input.is_empty() {
            writeln!(s, "struct PFInput {{\n{input}}};").unwrap();
            args.push("PFInput pf_in [[stage_in]]".to_string());
        }
        let align_root = plan
            .ordered
            .parameters(s, &mut args, plan, !ir.resources.is_empty());
        for (needed, declaration) in [
            (has(VertexId), "uint pf_vertex [[vertex_id]]"),
            (
                has(VertexId) || uses(ir, 256),
                "uint pf_base_vertex [[base_vertex]]",
            ),
            (has(InstanceId), "uint pf_instance [[instance_id]]"),
            (
                has(InstanceId) || uses(ir, 257),
                "uint pf_base_instance [[base_instance]]",
            ),
            (has(Position), "float4 pf_position [[position]]"),
            (has(FrontFace), "bool pf_front [[front_facing]]"),
            (
                has(PrimitiveId) && !primitive_base,
                "uint pf_primitive [[primitive_id]]",
            ),
            (primitive_base, "uint pf_local_primitive [[primitive_id]]"),
            (has(Layer), "uint pf_layer [[render_target_array_index]]"),
            (has(Viewport), "uint pf_viewport [[viewport_array_index]]"),
            // DXC marks sample-frequency shading even when the declared
            // SV_SampleIndex is never read by an instruction.
            (has(SampleIndex), "uint pf_sample [[sample_id]]"),
            (uses(ir, 91), "uint pf_coverage [[sample_mask]]"),
        ] {
            if needed {
                args.push(declaration.into());
            }
        }
        if let Some(params) = super::super::wave::parameters(ir).strip_prefix(", ") {
            args.push(params.into());
        }
        let coverage_field = self
            .outputs
            .iter()
            .find(|f| f.semantic == Semantic::Coverage)
            .map(Field::member);
        let static_mask = if self.vertex { None } else { self.sample_mask };
        let synthetic_coverage = static_mask.is_some() && coverage_field.is_none();
        let has_outputs =
            self.outputs.iter().any(|f| self.output_mask(f) != 0) || synthetic_coverage;
        let result = if !has_outputs {
            "void"
        } else {
            s.push_str("struct PFOutput {\n");
            for f in &self.outputs {
                let width = self.output_width(f);
                if width != 0 {
                    let component = if self.exports_float_bits(f) {
                        Component::Uint
                    } else {
                        f.component
                    };
                    s.push_str(&f.declaration_as(false, component, width)?);
                }
            }
            if synthetic_coverage {
                s.push_str("  uint pf_static_sample_mask [[sample_mask]];\n");
            }
            s.push_str("};\n");
            "PFOutput"
        };
        if self.vertex && plan.indexed_draw().is_some() {
            return self.checked_vertex(s, ir, plan, entry, &args.join(", "), align_root);
        }
        if plan.fragment_visibility {
            if !has_outputs || !self.can_cull_quads() {
                return Err(unsupported("invalid visibility check interface"));
            }
            super::super::indexed::draw::visibility::declare(s);
        }
        let auto_early_depth = !self.vertex
            && static_mask.is_none()
            && plan.no_fragment_faults
            && !plan.fragment_visibility
            && !uses(ir, 82)
            && !self
                .outputs
                .iter()
                .any(|f| matches!(f.semantic, Semantic::Depth(_) | Semantic::Coverage))
            && !plan
                .access
                .iter()
                .any(|a| a.write || a.atomic || a.raster_ordered || a.counter);
        let stage = if self.vertex { "vertex" } else { "fragment" };
        let lut_scope = format!(
            "{}_{entry}",
            if self.vertex {
                "v"
            } else if plan.prepared_gradients {
                "fp"
            } else {
                "f"
            }
        );
        super::super::memory::constant_declarations(s, ir, &lut_scope);
        if (self.early_depth && static_mask.is_none()) || auto_early_depth {
            s.push_str("[[early_fragment_tests]]\n");
        }
        // Keep a caller-selected library name (including MSL keywords) separate
        // from internal identifiers. translate validates the spelling first.
        writeln!(
            s,
            "[[host_name(\"{entry}\")]]\n{stage} {result} pf_{stage}_main({}) {{",
            args.join(", ")
        )
        .unwrap();
        if align_root {
            s.push_str("  constant uint* root = reinterpret_cast<constant uint*>(pf_root_raw);\n");
        }
        if primitive_base {
            s.push_str("  uint pf_primitive = pf_local_primitive + pf_in.primitive_base;\n");
        }
        super::super::indexed::draw::prologue(s, plan)?;
        if plan.fragment_visibility {
            s.push_str(
                "  if (pf_hidden_quad(pf_textures, pf_position)) { discard_fragment(); return {}; }\n",
            );
        }
        let exit_owned: String;
        let exit = if !has_outputs {
            "return;"
        } else {
            // A discarded path may reach the syntactic return without any
            // outputs. Otherwise initialize only padding and the documented
            // choices. Actual stores always run in their original order.
            let ordered_zero_mask =
                static_mask == Some(0) && plan.access.iter().any(|a| a.raster_ordered);
            if super::uses(ir, 82) || ordered_zero_mask {
                s.push_str("  PFOutput pf_out = {};\n");
            } else {
                s.push_str("  PFOutput pf_out;\n");
            }
            if synthetic_coverage {
                writeln!(s, "  pf_out.pf_static_sample_mask = {}u;", static_mask.unwrap()).unwrap();
            }
            for f in self.outputs.iter().filter(|f| f.semantic == Target) {
                let slot = f.index as usize;
                let width = self.output_width(f);
                let missing = if let Some(linked) = &self.linked {
                    let Some(target) = linked.colors[slot] else {
                        continue;
                    };
                    for col in 0..width {
                        if target.mask & (1 << col) == 0 {
                            writeln!(s, "  pf_out.{} = 0; // padding", f.lane(col, width)).unwrap();
                        }
                    }
                    if linked.unspecified_alpha & (1 << slot) != 0 {
                        writeln!(
                            s,
                            "  pf_out.{}.w = 0.0f; // unspecified blend alpha",
                            f.member()
                        )
                        .unwrap();
                    }
                    linked.possibly_unwritten[slot]
                } else {
                    self.standalone.map_or(0, |o| o.possibly_unwritten[slot])
                };
                for col in 0..width {
                    if missing & (1 << col) != 0 {
                        writeln!(
                            s,
                            "  pf_out.{} = 0; // possibly unwritten color",
                            f.lane(col, width)
                        )
                        .unwrap();
                    }
                }
            }
            if let (Some(mask), Some(cov)) = (static_mask, coverage_field.as_deref()) {
                exit_owned = format!("pf_out.{cov} &= {mask}u; return pf_out;");
                exit_owned.as_str()
            } else if self.vertex {
                if let Some(pos) = self.outputs.iter().find(|f| f.semantic == Semantic::Position) {
                    let m = pos.member();
                    exit_owned = format!("pf_out.{m} = pf_pos_f32x4(pf_out.{m}); return pf_out;");
                    exit_owned.as_str()
                } else {
                    "return pf_out;"
                }
            } else {
                "return pf_out;"
            }
        };
        let ordered_zero_mask =
            static_mask == Some(0) && plan.access.iter().any(|a| a.raster_ordered);
        if ordered_zero_mask {
            // D3D11.3 §15.4.1: with single-sample coverage and SampleMask = 0,
            // zero samples survive, so suppress RTV, DSV and ROV writes before
            // the body while still validating the shader IR below.
            s.push_str("  discard_fragment();\n  return pf_out;\n");
            let mut discarded = String::new();
            let (flow, sites) =
                emit::body_with_gradients_in(&mut discarded, ir, plan, exit, Some(&lut_scope))?;
            if flow == emit::ControlFlow::BlockSelector && super::uses_derivatives(ir) {
                return Err(unsupported(
                    "fragment derivatives require structured control flow",
                ));
            }
            s.push_str("}\n");
            return Ok(sites);
        }
        let (flow, sites) =
            emit::body_with_gradients_in(s, ir, plan, exit, Some(&lut_scope))?;
        if flow == emit::ControlFlow::BlockSelector && super::uses_derivatives(ir) {
            return Err(unsupported(
                "fragment derivatives require structured control flow",
            ));
        }
        s.push_str("}\n");
        Ok(sites)
    }
}
