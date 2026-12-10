//! Keep the checked lookup, including its null guard, on a complete pixel
//! quad. Only the original participants commit results. See
//! `native_dxil/FRAGMENT_GRADIENTS.md` for the source guarantees.
use super::super::{convergence, graphics, ir::*, texture};
use super::{flow::indented, instruction, msl_type, FragmentGradient, Plan, Result};
use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write;

pub(super) struct Site {
    pub info: FragmentGradient,
    pub code: String,
    pub final_selection: bool,
}

struct Inputs<'a> {
    ir: &'a Shader,
    plan: &'a Plan,
    defs: Vec<Option<(usize, &'a Inst)>>,
    variation: convergence::Variation,
    helpers: Option<&'a BTreeSet<Id>>,
}

impl Inputs<'_> {
    /// D3D11.3 §16.8.2 also permits statically addressed constants.
    /// A missing neighbor can use the participating lane's identical
    /// constant. Never move the actual buffer read out of its branch.
    fn temporary(&self, id: Id) -> bool {
        let Some((_, i)) = self.defs[id] else {
            return false; // literal
        };
        match i.op {
            Op::Dx { opcode: 4, .. } => false,
            Op::Extract(_) => {
                let Some((_, load)) = self.defs[i.args[0]] else {
                    return true;
                };
                !(matches!(load.op, Op::Dx { opcode: 59, .. })
                    && self.ir.uint(load.args[1]).is_ok()
                    && self.plan.access[self.plan.handles[&load.args[0]]]
                        .index_value
                        .is_none())
            }
            _ => true,
        }
    }

    /// Recover only scalar operands. Do not execute a load, atomic, or any
    /// other part of the bypassed source path in order to make a neighbor.
    fn operand(&self, id: Id, masked: bool, fill: &mut String) -> Result<String> {
        let (b, def) = self.defs[id].unwrap();
        // A dominating, quad-wide definition has run in every lane. An undef
        // phi edge can legitimately omit its copy, even at a mandatory join.
        let skipped_copy =
            matches!(def.op, Op::Phi(_)) && def.args.iter().any(|&a| self.ir.undef(a));
        if !masked || (!self.variation.blocks[b] && !skipped_copy) {
            return Ok(format!("v{id}"));
        }
        if matches!(def.op, Op::Dx { opcode: 4, .. }) {
            // A loadInput can itself be branch-local. Use the actual
            // interpolant, including extrapolated values in helpers.
            let g = self.ir.graphics.as_ref().unwrap();
            let (_, field, col) = g.field(self.ir, &def.args, true)?;
            return Ok(format!("pf_live ? v{id} : {}", field.load(col)));
        }

        // D3D does not specify an absent temporary. Use one real value for
        // missing neighbors, consistently across all descriptor groups.
        // Never read an unassigned slot. Only the elected lane donates.
        let ty = msl_type(self.ir.ty(id)?)?;
        writeln!(
            fill,
            "const {ty} fill{id} = quad_broadcast(pf_live ? v{id} : {ty}(0), pf_donor);"
        )
        .unwrap();
        Ok(format!("pf_live ? v{id} : fill{id}"))
    }

    fn site(&self, i: &Inst, b: usize) -> Result<Option<Site>> {
        let Op::Dx { opcode, .. } = i.op else {
            unreachable!()
        };
        let masked = self.variation.blocks[b];
        let mut indexed = false;
        let mut unmarked_index = false;
        let mut indices = BTreeSet::new();
        let spatial = if matches!(opcode, 60 | 61 | 64) {
            let resource = |id: Id| &self.plan.access[self.plan.handles[&id]];
            for &handle in &i.args[..2] {
                let r = resource(handle);
                if let Some(index) = r.index_value {
                    let id = index as Id;
                    indices.insert(id);
                    if self.variation.values[id] {
                        indexed = true;
                        unmarked_index |= !r.nonuniform;
                    }
                }
            }
            let dim = texture::shape(resource(i.args[0]).kind)?;
            &i.args[2..2 + dim.spatial_axes()]
        } else {
            &i.args[..1]
        };
        if !masked && !indexed {
            return Ok(None);
        }
        let temporary = masked && spatial.iter().any(|&id| self.temporary(id));
        let info = FragmentGradient {
            block: i.loc.block,
            instruction: i.loc.instruction,
            opcode,
            masked,
            temporary,
            indexed,
            unmarked_index,
        };
        let final_selection = self
            .helpers
            .is_some_and(|ids| !ids.contains(&i.result.unwrap()))
            && super::super::indexed::selection(self.plan, i).is_some();
        let code = self.emit(i, info, &indices, final_selection)?;
        Ok(Some(Site {
            info,
            code,
            final_selection,
        }))
    }

    fn emit(
        &self,
        i: &Inst,
        info: FragmentGradient,
        indices: &BTreeSet<Id>,
        final_selection: bool,
    ) -> Result<String> {
        let ir = self.ir;
        let result = i.result.unwrap();
        let mut out = String::new();
        writeln!(
            out,
            "// PF_QUAD_GRADIENT masked={} temporary={} indexed={} unmarked_index={} {}",
            u8::from(info.masked),
            u8::from(info.temporary),
            u8::from(info.indexed),
            u8::from(info.unmarked_index),
            i.loc
        )
        .unwrap();
        if info.temporary {
            out.push_str("// D3D leaves temporary gradients undefined on a partial quad.\n");
        }
        if info.unmarked_index {
            out.push_str("// D3D requires uniform selection for unmarked indices.\n");
        }

        // Reuse the ordinary checked instruction, including the exact root
        // layout, null test, bias, layer rounding, comparison and offsets.
        // Its SSA operands become by-value parameters. Handles are symbolic,
        // so pass the actual descriptor subscripts they reference instead.
        let mut ids = indices.clone();
        ids.extend(
            i.args
                .iter()
                .copied()
                .filter(|&id| self.defs[id].is_some() && ir.values[id].ty != Ty::Handle),
        );
        let mut params = Vec::new();
        let mut args = Vec::new();
        let mut fill = String::new();
        for id in ids {
            params.push(format!("{} v{id}", msl_type(ir.ty(id)?)?));
            args.push(if indices.contains(&id) {
                format!("pick{id}")
            } else {
                self.operand(id, info.masked, &mut fill)?
            });
        }
        // Differentiation always sees *all* real coordinates, including
        // neighbors which already received a result for a different pair.
        let live = if info.masked { "pf_live" } else { "true" };
        // At the last derivative, helpers still supply their real coordinates
        // for every elected pair. Their own result is unobservable. Never
        // manufacture a lookup (or a fault) solely for such a result.
        let need = if final_selection {
            if info.masked {
                "(pf_live && pf_output_lane)"
            } else {
                "pf_output_lane"
            }
        } else {
            live
        };
        // Each site needs its own scope for the subscript and result locals.
        if info.masked || final_selection {
            writeln!(out, "if (quad_any({need})) {{").unwrap();
        } else {
            out.push_str("{\n");
        }
        let mut setup = String::new();
        writeln!(setup, "const auto pf_eval = [&]({}) {{", params.join(", ")).unwrap();
        writeln!(setup, "  {} v{result};", msl_type(ir.ty(result)?)?).unwrap();
        instruction(&mut setup, ir, self.plan, i)?;
        writeln!(setup, "  return v{result};\n}};").unwrap();
        if !fill.is_empty() {
            first_lane(&mut setup, "pf_donor", live);
            setup.push_str(&fill);
        }
        for id in indices {
            // Padding in a bypassing lane is never used as an address.
            if info.masked {
                writeln!(setup, "const uint key{id} = pf_live ? v{id} : 0u;").unwrap();
            } else {
                writeln!(setup, "const uint key{id} = v{id};").unwrap();
            }
        }
        // Each iteration consumes at least the elected lane. At most four
        // pairs are evaluated. Both the null guard and the lookup now agree
        // on their descriptor across the quad.
        let mut take = need.to_string();
        if info.indexed {
            writeln!(
                setup,
                "bool pf_pending = {need};\nwhile (quad_any(pf_pending)) {{"
            )
            .unwrap();
            take = "pf_pending".into();
        }
        indented(&mut out, &setup, 1);
        let mut s = String::new();
        if !indices.is_empty() {
            first_lane(&mut s, "pf_first", &take);
            for id in indices {
                writeln!(
                    s,
                    "const uint pick{id} = quad_broadcast(key{id}, pf_first);"
                )
                .unwrap();
                if info.indexed {
                    write!(take, " && key{id} == pick{id}").unwrap();
                }
            }
        }
        writeln!(s, "const bool pf_take = {take};").unwrap();
        if let Some(a) = super::super::indexed::selection(self.plan, i) {
            use super::super::indexed::draw::{self, Selection};
            draw::select(&mut s, ir, self.plan, a, Selection::Elected)?;
        }
        writeln!(s, "const auto pf_value = pf_eval({});", args.join(", ")).unwrap();
        writeln!(s, "if (pf_take) v{result} = pf_value;").unwrap();
        if info.indexed {
            s.push_str("pf_pending = pf_pending && !pf_take;\n");
            indented(&mut out, &s, 2);
            out.push_str("  }\n");
        } else {
            indented(&mut out, &s, 1);
        }
        out.push_str("}\n");
        if final_selection {
            // No later quad can use these lanes, even down a different arm
            // of the source CFG. Leave before reading an unassigned result.
            out.push_str("if (!pf_output_lane) {\n");
            out.push_str(ir.graphics.as_ref().unwrap().rejected_pixel());
            out.push_str("}\n");
        }
        Ok(out)
    }
}

/// Called only inside a successful quad_any on the same predicate.
fn first_lane(s: &mut String, name: &str, predicate: &str) {
    writeln!(
        s,
        "const ushort {name} = ushort(ctz(uint(ushort(quad_ballot({predicate}))) & 15u));"
    )
    .unwrap();
}

/// Use the final verified graph in both compiler modes. Explicit level/grad,
/// loads and fixed-level gathers need no widening.
pub(super) fn lower(
    ir: &Shader,
    plan: &Plan,
    helpers: Option<&BTreeSet<Id>>,
) -> Result<BTreeMap<Id, Site>> {
    let mut sites = BTreeMap::new();
    if !graphics::uses_derivatives(ir) {
        return Ok(sites);
    }
    let variation = convergence::fragment_variation(ir, plan)?;
    let mut defs = vec![None; ir.values.len()];
    for (b, block) in ir.blocks.iter().enumerate() {
        for i in &block.code {
            if let Some(id) = i.result {
                defs[id] = Some((b, i));
            }
        }
    }
    let inputs = Inputs {
        ir,
        plan,
        defs,
        variation,
        helpers,
    };
    for (b, block) in ir.blocks.iter().enumerate() {
        for i in block.code.iter().filter(|i| graphics::derivative(i)) {
            if let Some(site) = inputs.site(i, b).map_err(|e| e.at(i.loc))? {
                sites.insert(i.result.unwrap(), site);
            }
        }
    }
    Ok(sites)
}
