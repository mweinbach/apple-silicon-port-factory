//! Share a complete-span check across contiguous, fully requested,
//! constant-address table SRV reads in one compute block. This is
//! independent of same-element grouping. Neither consumes the other's sites.
use super::*;
use crate::native_dxil::wave;

#[derive(Default)]
pub(super) struct StaticRuns(BTreeMap<Id, Option<Run>>);

#[derive(PartialEq, Eq)]
struct Run {
    handle: Id,
    first: u32,
    fields: Vec<(Id, &'static str)>,
    last: usize,
}

fn field_at(ir: &Shader, plan: &Plan, i: &Inst) -> Option<(Id, u32, &'static str)> {
    let id = i.result?;
    let word = plan
        .structured_words
        .get(&id)?
        .static_address(ir, plan, i)?;
    if plan.constant_srvs.contains(id) || plan.constant_srvs.bounds(id).is_some() {
        return None;
    }
    let scalar = match ir.values[id].ty {
        Ty::Resource(Scalar::F32) => "float",
        Ty::Resource(Scalar::U32) => "uint",
        _ => return None,
    };
    Some((id, word, scalar))
}

fn collect(ir: &Shader, plan: &Plan, code: &[Inst]) -> Option<Run> {
    if !wave::is_compute(ir) || plan.memory.masked_sync.is_some() {
        return None;
    }
    let load = code.first()?;
    let (owner, first, scalar) = field_at(ir, plan, load)?;
    let handle = load.args[0];
    let mut fields = vec![(owner, scalar)];
    let mut last = 0;
    // Only the reads move. Leave every intervening scalar at its
    // original site. DXIL 21 and 131 are pure exp2 and half widening.
    // Bound both the search and the number of live results.
    for (index, i) in code.iter().enumerate().skip(1).take(96) {
        if can_cross(ir, i)
            || matches!(
                i.op,
                Op::Dx {
                    opcode: 21 | 131,
                    ..
                }
            )
        {
            continue;
        }
        let Some((id, word, scalar)) = field_at(ir, plan, i) else {
            break;
        };
        if i.args[0] != handle || first + 4 * fields.len() as u32 != word {
            break;
        }
        fields.push((id, scalar));
        last = index;
        if fields.len() == 8 {
            break;
        }
    }
    (last != 0).then_some(Run {
        handle,
        first,
        fields,
        last,
    })
}

impl RecordReads {
    pub(in crate::native_dxil) fn mark_static_runs(
        ir: &Shader,
        plan: &mut Plan,
        changes: &mut Vec<Optimization>,
    ) {
        let mut runs = StaticRuns::default();
        for b in &ir.blocks {
            let mut rest = b.code.as_slice();
            while let Some(first) = rest.first() {
                let Some(run) = collect(ir, plan, rest) else {
                    rest = &rest[1..];
                    continue;
                };
                rest = &rest[run.last + 1..];
                for &(id, _) in run.fields.iter().skip(1) {
                    runs.0.insert(id, None);
                }
                runs.0.insert(run.fields[0].0, Some(run));
                changes.push(Optimization::inst(
                    "static_runs",
                    first,
                    "share one complete byte check across adjacent static structured SRV fields",
                ));
            }
        }
        plan.record_reads.runs = runs;
    }
}

impl StaticRuns {
    pub(super) fn emit(
        &self,
        s: &mut String,
        ir: &Shader,
        plan: &Plan,
        code: &[Inst],
        id: Id,
    ) -> Result<bool> {
        let Some(site) = self.0.get(&id) else {
            return Ok(false);
        };
        let Some(run) = site else {
            return Ok(true);
        };
        if collect(ir, plan, code).as_ref() != Some(run) {
            return Err(invalid("lost adjacent static structured SRV proof"));
        }
        let r = &plan.access[plan.handles[&run.handle]];
        writeln!(s, "  {{ // {} static structured fields", code[0].loc).unwrap();
        bound_buffer(s, plan, r)?;
        // Each field's static proof includes its exclusive byte end.
        // Keep the original uint alignment. Short tables can still
        // provide any prefix, including part of a single uint4.
        let end = 4 * (run.first + 4 * run.fields.len() as u32);
        writeln!(s, "    if ((p != nullptr) & (uint(size) >= {end}u)) {{").unwrap();
        for (n, &(v, ty)) in run.fields.iter().enumerate() {
            let first = run.first + 4 * n as u32;
            for lane in 0..4 {
                let word = first + lane;
                writeln!(s, "      v{v}[{lane}] = as_type<{ty}>(p[{word}u]);").unwrap();
            }
        }
        s.push_str("    } else {\n");
        for (n, &(v, ty)) in run.fields.iter().enumerate() {
            let first = run.first + 4 * n as u32;
            writeln!(s, "      v{v} = as_type<{ty}4>(pf_partial_record(p, uint(size) >> 2, {first}u, 15u));").unwrap();
        }
        s.push_str("    }\n  }\n");
        Ok(true)
    }
}
