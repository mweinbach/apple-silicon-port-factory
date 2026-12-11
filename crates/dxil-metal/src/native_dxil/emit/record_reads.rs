//! Batch fixed fields of the same structured SRV element.
//! ResourceAccess::check_descriptor admits only whole elements in a table
//! view. An in-bounds element therefore contains every proven field.
//! Root addresses, byte-address buffers and dynamic offsets keep word checks.
use super::{bound_buffer, invalid, value, Binding, Kind, Plan, Result};
use crate::native_dxil::{ir::*, memory, Optimization};
use crate::DescriptorRangeType;
use std::{collections::BTreeMap, fmt::Write};

#[derive(Default)]
pub(in crate::native_dxil) struct RecordReads {
    // The first load emits the group. Other loads are consumed there.
    at: BTreeMap<Id, Option<usize>>,
}

fn field(ir: &Shader, plan: &Plan, i: &Inst) -> Option<(Id, Id, u32)> {
    let Op::Dx { opcode: 139, .. } = i.op else {
        return None;
    };
    let r = &plan.access[*plan.handles.get(&i.args[0])?];
    let Kind::Structured { stride } = r.kind else {
        return None;
    };
    let id = i.result?;
    if !matches!(ir.values[id].ty, Ty::Resource(Scalar::F32 | Scalar::U32)) {
        return None;
    }
    let mask = *plan.load_lanes.get(&id)?;
    if r.class != DescriptorRangeType::Srv
        || !matches!(r.binding, Binding::Table { .. })
        || r.index_value.is_some()
        || r.count != Some(1)
        || !r.read
        || r.write
        || r.atomic
        || r.raster_ordered
        || r.globally_coherent
        || r.guarded_index()
        || r.inactive.is_some()
        || r.counter
        || memory::atomic::may_alias(&plan.access, r)
        || !(4..=2048).contains(&stride)
        || stride % 4 != 0
        || mask == 0
        || mask > 15
    {
        return None;
    }
    let offset = ir.uint(i.args[2]).ok()?;
    let end = offset.checked_add((mask.ilog2() + 1) * 4)?;
    (offset % 4 == 0 && end <= stride).then_some((i.args[0], i.args[1], stride))
}

// These scalar operations stay in place. Only reads of another fixed
// field of the exact same checked element can advance over them. Never
// cross a memory access, new descriptor, derivative, vote or side effect.
fn can_cross(ir: &Shader, i: &Inst) -> bool {
    match i.op {
        Op::Extract(_) => true,
        Op::Cast(5 | 11)
        | Op::Binary {
            code: 0..=2 | 10..=12,
            ..
        } => i
            .result
            .is_some_and(|v| matches!(ir.values[v].ty, UINT | FLOAT)),
        Op::Binary { code: 7..=9, .. } => {
            i.result.is_some_and(|v| ir.values[v].ty == UINT)
                && ir.uint(i.args[1]).is_ok_and(|k| k < 32)
        }
        _ => false,
    }
}

impl RecordReads {
    /// None for an individual word load, true for a group leader and
    /// false for a load already consumed by that leader.
    pub(super) fn leader(&self, id: Id) -> Option<bool> {
        self.at.get(&id).map(Option::is_some)
    }

    pub(in crate::native_dxil) fn derive(
        ir: &Shader,
        plan: &Plan,
        changes: &mut Vec<Optimization>,
    ) -> Self {
        let mut out = Self::default();
        if ir.disable_optimizations {
            return out;
        }
        for b in &ir.blocks {
            let code = &b.code;
            let mut start = 0;
            while let Some(first) = code.get(start) {
                let Some(key) = field(ir, plan, first) else {
                    start += 1;
                    continue;
                };
                // Both handle and index already dominate the first load.
                // An address derived from an intervening result has a
                // different SSA index and starts another group.
                let mut last = start;
                for (n, i) in code.iter().enumerate().skip(start + 1).take(64) {
                    if can_cross(ir, i) {
                        continue;
                    }
                    if field(ir, plan, i) != Some(key) {
                        break;
                    }
                    last = n;
                    out.at.insert(i.result.unwrap(), None);
                }
                if last > start {
                    out.at.insert(first.result.unwrap(), Some(last));
                    changes.push(Optimization {
                        pass: "record_reads",
                        block: first.loc.block,
                        instruction: Some(first.loc.instruction),
                        value: first.result,
                        reason:
                            "check the complete structured SRV element once across fixed fields"
                                .into(),
                    });
                }
                start = last + 1;
            }
        }
        out
    }

    pub(super) fn emit(
        &self,
        s: &mut String,
        ir: &Shader,
        plan: &Plan,
        code: &[Inst],
        n: usize,
        id: Id,
    ) -> Result<bool> {
        let Some(group) = self.at.get(&id) else {
            return Ok(false);
        };
        let Some(&last) = group.as_ref() else {
            return Ok(true);
        };
        let first = &code[n];
        let (handle, index, stride) =
            field(ir, plan, first).ok_or_else(|| invalid("missing structured SRV field"))?;
        let r = &plan.access[plan.handles[&handle]];
        writeln!(s, "  {{ // {} structured record", first.loc).unwrap();
        let constant = plan.constant_srvs.contains(id);
        let prepared = plan.prepared_reads.contains(&id);
        if prepared && (!plan.prepared_gradients || !constant) {
            return Err(invalid("prepared record escaped its checked fragment"));
        }
        if constant {
            super::constant_srv::bind(s, plan, r, prepared)?;
        } else {
            bound_buffer(s, plan, r)?;
        }
        if prepared {
            writeln!(
                s,
                "    constant uint* record = p + ulong({}) * {}ul;",
                value(ir, index)?,
                stride / 4
            )
            .unwrap();
        } else if let Some(bounds) = plan.constant_srvs.bounds(id) {
            bounds.record(s, &value(ir, index)?, stride)?;
        } else {
            writeln!(
                s,
                "    ulong base = ulong({}) * {stride}ul;",
                value(ir, index)?
            )
            .unwrap();
            if constant {
                writeln!(
                    s,
                    "    bool valid = (p != nullptr) & (base + {stride}ul <= size);
    constant uint* record = valid ? p + (base >> 2) : pf_invalid_field;"
                )
                .unwrap();
            } else {
                writeln!(s, "    if (p != nullptr && base + {stride}ul <= size) {{").unwrap();
            }
        }
        let mut zeros = String::new();
        for i in &code[n..=last] {
            if can_cross(ir, i) {
                continue;
            }
            let v = i.result.unwrap();
            let mask = plan.load_lanes[&v];
            let component = match ir.ty(v)? {
                Ty::Resource(Scalar::F32) => "float",
                Ty::Resource(Scalar::U32) => "uint",
                _ => return Err(invalid("unexpected structured SRV result")),
            };
            let offset = ir.uint(i.args[2])? / 4;
            for lane in 0..4 {
                if mask & (1 << lane) == 0 {
                    continue;
                }
                let word = offset + lane;
                if constant {
                    writeln!(
                        s,
                        "    v{v}[{lane}] = as_type<{component}>(record[{word}ul]);"
                    )
                    .unwrap();
                } else {
                    writeln!(
                        s,
                        "      v{v}[{lane}] = as_type<{component}>(p[(base >> 2) + {word}ul]);"
                    )
                    .unwrap();
                    writeln!(zeros, "      v{v}[{lane}] = {component}(0);").unwrap();
                }
            }
        }
        if !constant {
            s.push_str("    } else {\n");
            s.push_str(&zeros);
            s.push_str("    }\n");
        }
        s.push_str("  }\n");
        Ok(true)
    }
}
