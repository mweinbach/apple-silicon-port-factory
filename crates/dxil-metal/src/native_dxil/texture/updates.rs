//! Share one descriptor check across a closed compute UAV update.
//! Keep the read and the write at their original sites. On a null view
//! the only consumers of the returned zero would feed the discarded
//! store, so the entire region can be skipped.
use super::*;
use crate::native_dxil::optimize::Optimization;
use std::collections::BTreeMap;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(in crate::native_dxil) enum Edge {
    Load,
    Store,
}

#[derive(Debug, Default)]
pub(in crate::native_dxil) struct Updates {
    edges: BTreeMap<(usize, usize), Edge>,
}

fn eligible(r: &ResourceAccess) -> bool {
    r.class == Class::Uav
        && matches!(r.kind, Kind::Texture2d { .. })
        && matches!(r.binding, Binding::Table { .. })
        && r.count == Some(1)
        && r.index_value.is_none()
        && r.root_index.is_none()
        && r.mip_guard.is_none()
        && r.inactive.is_none()
        && !r.guarded_index()
        && !r.nonuniform
        && !r.comparison
        && !r.atomic
        && !r.raster_ordered
        && !r.globally_coherent
        && r.read
        && r.write
        && r.texel_load
}

// Counts include phi operands in any block and all exit selectors.
// Every intermediate must depend on this load, and every use of each
// result must be consumed here, including duplicate store components.
fn closed(ir: &Shader, plan: &Plan, code: &[Inst], uses: &[usize]) -> Option<usize> {
    let load = &code[0];
    let id = load.result?;
    let handle = load.args[0];
    let r = &plan.access[*plan.handles.get(&handle)?];
    if !eligible(r) || !r.needs_texture_read_write(&plan.access) {
        return None;
    }
    let mut remaining = BTreeMap::from([(id, uses[id])]);
    for (n, i) in code.iter().enumerate().skip(1) {
        let mut dependent = false;
        for arg in &i.args {
            if let Some(count) = remaining.get_mut(arg) {
                *count = count.checked_sub(1)?;
                dependent = true;
            }
        }
        if !dependent {
            return None;
        }
        match i.op {
            Op::Dx { opcode: 67, .. } => {
                return (i.args[0] == handle
                    && i.args[1..3] == load.args[2..4]
                    && i.args[4..8].iter().any(|x| remaining.contains_key(x))
                    && remaining.values().all(|n| *n == 0))
                .then_some(n);
            }
            Op::Extract(0..=3) if i.args[0] == id => {}
            Op::Binary {
                code: 0..=2 | 10..=12,
                ..
            } => {}
            _ => return None,
        }
        let v = i.result?;
        if !matches!(ir.values[v].ty, UINT | FLOAT)
            || plan.fusions.contains_key(&v)
            || plan.reciprocals.contains(&v)
            || plan.memory.omitted_value(v)
            || plan.load_lanes.get(&v) == Some(&0)
            || uses[v] == 0
        {
            return None;
        }
        remaining.insert(v, uses[v]);
    }
    None
}

impl Updates {
    pub(in crate::native_dxil) fn derive(
        ir: &Shader,
        plan: &Plan,
        changes: &mut Vec<Optimization>,
    ) -> Self {
        let mut result = Self::default();
        if !plan.access.iter().any(eligible) {
            return result;
        }
        let mut uses = vec![0usize; ir.values.len()];
        for block in &ir.blocks {
            for v in block
                .code
                .iter()
                .flat_map(|i| i.args.iter().copied())
                .chain(block.exit.operand())
            {
                uses[v] += 1;
            }
        }
        for (b, block) in ir.blocks.iter().enumerate() {
            for (n, i) in block.code.iter().enumerate() {
                if !matches!(i.op, Op::Dx { opcode: 66, .. })
                    || i.result.is_none_or(|id| {
                        plan.memory.omitted_value(id)
                            || plan.load_lanes.get(&id) == Some(&0)
                            || plan.fusions.contains_key(&id)
                    })
                {
                    continue;
                }
                if let Some(end) = closed(ir, plan, &block.code[n..], &uses) {
                    result.edges.insert((b, n), Edge::Load);
                    result.edges.insert((b, n + end), Edge::Store);
                    changes.push(Optimization::inst(
                        "texture_updates",
                        i,
                        "share the null check across a fixed-slot UAV read and its only update",
                    ));
                }
            }
        }
        result
    }

    // A later projection must not leave a stale open or close in the
    // emission plan. Validate only when a region was actually planned.
    pub(in crate::native_dxil) fn verify(&self, ir: &Shader, plan: &Plan) -> Result<()> {
        if !self.edges.is_empty()
            && (ir.disable_optimizations
                || !crate::native_dxil::wave::is_compute(ir)
                || Self::derive(ir, plan, &mut Vec::new()).edges != self.edges)
        {
            return Err(invalid("stale UAV update region"));
        }
        Ok(())
    }

    pub(in crate::native_dxil) fn edge(&self, block: usize, index: usize) -> Option<Edge> {
        self.edges.get(&(block, index)).copied()
    }
}

impl Edge {
    pub(in crate::native_dxil) fn emit(
        self,
        s: &mut String,
        ir: &Shader,
        plan: &Plan,
        i: &Inst,
    ) -> Result<()> {
        let r = &plan.access[plan.handles[&i.args[0]]];
        let vector = texel_vector(r.kind)?;
        match (self, &i.op) {
            (Self::Load, Op::Dx { opcode: 66, .. }) => {
                let slot = table(r, &descriptor_type(r, true)?)?;
                writeln!(s, "  {{ // {} checked UAV update", i.loc).unwrap();
                writeln!(s, "    constant auto& t = {slot};").unwrap();
                s.push_str("    if (!is_null_texture(t.tex)) {\n");
                emit_load(s, ir, i, r, vector)?;
            }
            (Self::Store, Op::Dx { opcode: 67, .. }) => {
                writeln!(s, "      // {} dx.op 67", i.loc).unwrap();
                emit_store(s, ir, plan, i, r, vector, true)?;
                s.push_str("    }\n  }\n");
            }
            _ => return Err(invalid("unexpected UAV update boundary")),
        }
        Ok(())
    }
}
