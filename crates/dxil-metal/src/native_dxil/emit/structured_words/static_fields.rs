//! Prove and emit a complete static field. A separate compute pass can
//! group adjacent proven fields. Otherwise each stays at its own site.
use super::*;
use crate::native_dxil::{invalid, Result};

fn start(index: u32, stride: u32, field: u32) -> Option<u32> {
    // Require the *exclusive* end to fit the descriptor's byte count.
    // Even if no complete record could fit, bytes before a truncated
    // tail might be live. Leave such sites on the per-word path.
    let byte = index.checked_mul(stride)?.checked_add(field)?;
    byte.checked_add(16)?;
    Some(byte / 4)
}

fn checked(ir: &Shader, plan: &Plan, i: &Inst) -> Option<(Id, u32)> {
    if ir.disable_optimizations
        || !plan.inactive_tests.is_empty()
        || !matches!(
            i.op,
            Op::Dx {
                opcode: 68 | 139,
                ..
            }
        )
    {
        return None;
    }
    let id = i.result?;
    let words = plan.structured_words.get(&id)?;
    if plan.record_reads.leader(id).is_some()
        || plan.load_lanes.get(&id) != Some(&15)
        || !matches!(ir.values[id].ty, Ty::Resource(Scalar::F32 | Scalar::U32))
        || plan.memory.omitted_value(id)
        || plan.prepared_reads.contains(&id)
    {
        return None;
    }
    let [handle, index, field, ..] = i.args.as_slice() else {
        return None;
    };
    let r = plan.access.get(*plan.handles.get(handle)?)?;
    let Kind::Structured { stride } = r.kind else {
        return None;
    };
    let index = ir.uint(*index).ok()?;
    let field = ir.uint(*field).ok()?;
    let layout = StructuredWords::layout(stride, field, 15)?;
    if !eligible(plan, r)
        || r.guarded_raw
        || words.stride != layout.stride
        || words.field != layout.field
    {
        return None;
    }
    Some((id, start(index, stride, field)?))
}

impl StructuredWords {
    pub(in crate::native_dxil) fn mark_static(
        ir: &Shader,
        plan: &mut Plan,
        changes: &mut Vec<Optimization>,
    ) {
        for i in ir.blocks.iter().flat_map(|b| &b.code) {
            let Some((id, first)) = checked(ir, plan, i) else {
                continue;
            };
            plan.structured_words.get_mut(&id).unwrap().static_first = Some(first);
            changes.push(Optimization::inst(
                "static_fields",
                i,
                "test the complete byte span of one static structured SRV field",
            ));
        }
    }

    pub(in crate::native_dxil::emit) fn static_address(
        self,
        ir: &Shader,
        plan: &Plan,
        i: &Inst,
    ) -> Option<u32> {
        let first = self.static_first?;
        let (_, actual) = checked(ir, plan, i)?;
        (first == actual).then_some(first)
    }

    pub(in crate::native_dxil::emit) fn has_static(&self) -> bool {
        self.static_first.is_some()
    }

    pub(in crate::native_dxil::emit) fn emit_static(
        self,
        s: &mut String,
        ir: &Shader,
        plan: &Plan,
        i: &Inst,
    ) -> Result<bool> {
        let Some(first) = self.static_first else {
            return Ok(false);
        };
        let (id, actual) = checked(ir, plan, i)
            .ok_or_else(|| invalid("lost static structured SRV field proof"))?;
        if first != actual {
            return Err(invalid("static structured SRV address changed"));
        }
        let scalar = match ir.values[id].ty {
            Ty::Resource(Scalar::F32) => "float",
            Ty::Resource(Scalar::U32) => "uint",
            _ => return Err(invalid("unexpected static structured SRV type")),
        };
        // Guard the complete span before any pointer arithmetic. Keep
        // scalar alignment and use the checked helper on a short tail.
        let end = (first + 4) * 4;
        writeln!(s, "    if ((p != nullptr) & (uint(size) >= {end}u)) {{").unwrap();
        for lane in 0..4 {
            let word = first + lane;
            writeln!(s, "      v{id}[{lane}] = as_type<{scalar}>(p[{word}u]);").unwrap();
        }
        writeln!(
            s,
            "    }} else {{
      v{id} = as_type<{scalar}4>(pf_partial_record(p, uint(size) >> 2, {first}u, 15u));
    }}"
        )
        .unwrap();
        Ok(true)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn never_reinterpret_a_wrapped_record_as_a_valid_prefix() {
        for stride in (16..=2048u32).step_by(4) {
            let boundary = u32::MAX / stride;
            for field in [0, stride - 16] {
                for index in [0, 1, boundary - 1, boundary, boundary + 1, u32::MAX] {
                    let byte = u64::from(index) * u64::from(stride) + u64::from(field);
                    let ok = byte + 16 <= u64::from(u32::MAX);
                    assert_eq!(start(index, stride, field), ok.then_some((byte / 4) as u32));
                }
            }
        }
    }
}
