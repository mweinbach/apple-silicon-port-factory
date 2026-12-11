//! Fold four adjacent color choices into a vector ternary. Keep the scalar
//! SSA values, write masks, output conversions and stores in their original
//! order. There is no motion of loads or arithmetic into the selected arm.
use super::{Component, Interface, Semantic};
use crate::native_dxil::{emit, invalid, ir::*, Optimization, Result};
use std::{collections::BTreeMap, fmt::Write};

#[derive(PartialEq)]
enum Lane {
    First { yes: [Id; 4], no: [Id; 4] },
    Next { first: Id, index: usize },
}

#[derive(Default, PartialEq)]
pub(in crate::native_dxil) struct OutputVectors(BTreeMap<Id, Lane>);

fn group(ir: &Shader, g: &Interface, code: &[Inst]) -> Option<([Id; 4], Lane)> {
    let mut results = [0; 4];
    let mut yes = results;
    let mut no = results;
    let mut target = None;
    for (n, pair) in code.chunks_exact(2).enumerate() {
        let (choice, store) = (&pair[0], &pair[1]);
        if !matches!(choice.op, Op::Select) || !matches!(store.op, Op::Dx { opcode: 5, .. }) {
            return None;
        }
        let &[cond, a, b] = choice.args.as_slice() else {
            return None;
        };
        let id = choice.result?;
        let (slot, f, col) = g.field(ir, &store.args, false).ok()?;
        if col != n as u32
            || slot != *target.get_or_insert(slot)
            || f.semantic != Semantic::Target
            || f.component != Component::Float
            || g.output_mask(f) != 15
            || store.args[3] != id
            || ir.values[id].ty != FLOAT
            || cond != code[0].args[0]
        {
            return None;
        }
        // All operands must already be available at the first select.
        // In verified SSA, the only intervening definitions are these
        // earlier selects. In particular a dependent swizzle is unsafe.
        if [a, b]
            .into_iter()
            .any(|v| results[..n].contains(&v) || matches!(ir.values[v].data, Data::Undef))
        {
            return None;
        }
        results[n] = id;
        yes[n] = a;
        no[n] = b;
    }
    Some((results, Lane::First { yes, no }))
}

impl OutputVectors {
    fn collect(ir: &Shader, mut record: impl FnMut(&Inst)) -> Self {
        let mut out = Self::default();
        let Some(g) = ir.graphics.as_ref().filter(|g| g.is_pixel(ir)) else {
            return out;
        };
        if ir.disable_optimizations || ir.tessellation.is_some() || ir.mesh.is_some() {
            return out;
        }
        for block in &ir.blocks {
            for code in block.code.windows(8) {
                let Some((ids, first)) = group(ir, g, code) else {
                    continue;
                };
                // A new run must start in column zero, so two runs cannot overlap.
                out.0.insert(ids[0], first);
                for (index, &id) in ids.iter().enumerate().skip(1) {
                    out.0.insert(
                        id,
                        Lane::Next {
                            first: ids[0],
                            index,
                        },
                    );
                }
                record(&code[0]);
            }
        }
        out
    }
    pub(in crate::native_dxil) fn derive(ir: &Shader, changes: &mut Vec<Optimization>) -> Self {
        Self::collect(ir, |i| {
            changes.push(Optimization::inst(
                "output_vectors",
                i,
                "choose all four live components of a color with one predicate",
            ))
        })
    }
    pub(in crate::native_dxil) fn declare(&self, s: &mut String, ir: &Shader) -> Result<()> {
        if !self.0.is_empty() && *self != Self::collect(ir, |_| {}) {
            return Err(invalid("color choices changed after verification"));
        }
        for (&id, lane) in &self.0 {
            if matches!(lane, Lane::First { .. }) {
                writeln!(s, "  float4 pf_color{id};").unwrap();
            }
        }
        Ok(())
    }
    pub(in crate::native_dxil) fn select(
        &self,
        s: &mut String,
        ir: &Shader,
        i: &Inst,
    ) -> Result<Option<String>> {
        let Some((id, lane)) = i.result.and_then(|v| self.0.get(&v).map(|l| (v, l))) else {
            return Ok(None);
        };
        let (first, n) = match lane {
            Lane::First { yes, no } => {
                let vector = |ids: &[Id; 4]| -> Result<String> {
                    let args = ids
                        .iter()
                        .map(|&v| emit::value(ir, v))
                        .collect::<Result<Vec<_>>>()?;
                    Ok(format!("float4({})", args.join(", ")))
                };
                writeln!(
                    s,
                    "pf_color{id} = {} ? {} : {};",
                    emit::value(ir, i.args[0])?,
                    vector(yes)?,
                    vector(no)?
                )
                .unwrap();
                (id, 0)
            }
            Lane::Next { first, index } => (*first, *index),
        };
        Ok(Some(format!("pf_color{first}[{n}]")))
    }
}
