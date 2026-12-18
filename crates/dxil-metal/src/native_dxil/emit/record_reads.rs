//! Batch fixed fields of the same structured SRV element.
//! ResourceAccess::check_descriptor admits only whole elements in a table
//! view. An in-bounds element therefore contains every proven field.
//! Compute also preserves per-word behavior on a short final element.
//! Root addresses, byte-address buffers and dynamic offsets keep word checks.
use super::{bound_buffer, invalid, value, Binding, Kind, Plan, Result};
use crate::native_dxil::{ir::*, memory, Optimization};
use crate::DescriptorRangeType;
use std::{collections::BTreeMap, fmt::Write};

mod refine;
mod static_runs;

#[derive(Default)]
pub(in crate::native_dxil) struct RecordReads {
    // The first load emits the group. Other loads are consumed there.
    at: BTreeMap<Id, Option<Group>>,
    runs: static_runs::StaticRuns,
}

#[derive(Clone, Copy, Default)]
struct Group {
    last: usize,
    // Exclusive upper bound in words, including holes between fields.
    end: u32,
    index_limit: bool,
    pack_tails: bool,
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct Element {
    handle: Id,
    index: Id,
    stride: u32,
}

fn field(ir: &Shader, plan: &Plan, i: &Inst) -> Option<(Element, u32)> {
    let id = i.result?;
    if i.args.len() < 3 {
        return None;
    }
    // A fragment load keeps the original field proof. Compute may
    // additionally group BufferLoad, but every member must have passed
    // its own fixed-layout, alias and bounded-word checks.
    if crate::native_dxil::wave::is_compute(ir) {
        if !matches!(
            i.op,
            Op::Dx {
                opcode: 68 | 139,
                ..
            }
        ) || !plan.structured_words.contains_key(&id)
        {
            return None;
        }
    } else if !matches!(i.op, Op::Dx { opcode: 139, .. }) {
        return None;
    }
    let r = &plan.access[*plan.handles.get(&i.args[0])?];
    let Kind::Structured { stride } = r.kind else {
        return None;
    };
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
        || (r.inactive.is_some() && !plan.compat)
        || r.counter
        || memory::atomic::may_alias_for(&plan.access, r, plan.compat)
        || !(4..=2048).contains(&stride)
        || stride % 4 != 0
        || mask == 0
        || mask > 15
    {
        return None;
    }
    let offset = ir.uint(i.args[2]).ok()?;
    let end = offset.checked_add((mask.ilog2() + 1) * 4)?;
    (offset % 4 == 0 && end <= stride).then_some((
        Element {
            handle: i.args[0],
            index: i.args[1],
            stride,
        },
        end / 4,
    ))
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
    pub(super) fn active(&self) -> bool {
        !self.at.is_empty()
    }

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
                let Some((key, mut end)) = field(ir, plan, first) else {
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
                    let Some((element, limit)) = field(ir, plan, i) else {
                        break;
                    };
                    if element != key {
                        break;
                    }
                    end = end.max(limit);
                    last = n;
                    out.at.insert(i.result.unwrap(), None);
                }
                if last > start {
                    out.at.insert(
                        first.result.unwrap(),
                        Some(Group {
                            last,
                            end,
                            ..Group::default()
                        }),
                    );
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
            return self.runs.emit(s, ir, plan, &code[n..], id);
        };
        let Some(&Group {
            last,
            end,
            index_limit,
            pack_tails,
        }) = group.as_ref()
        else {
            return Ok(true);
        };
        let code = code
            .get(n..=last)
            .ok_or_else(|| invalid("lost structured SRV group"))?;
        let first = code
            .first()
            .ok_or_else(|| invalid("empty structured SRV group"))?;
        let (element, _) =
            field(ir, plan, first).ok_or_else(|| invalid("missing structured SRV field"))?;
        let Element {
            handle,
            index,
            stride,
        } = element;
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
        let words = plan.structured_words.get(&id);
        if (index_limit || pack_tails) && (words.is_none() || !plan.inactive_tests.is_empty()) {
            return Err(invalid("lost checked compute record"));
        }
        let non_null = super::structured_words::non_null_expr(plan, r);
        let unchecked = super::structured_words::allow_unchecked_bounds(plan, r);
        let ptr_space = super::buffer_ptr_space(plan, r);
        let mut fallback = String::new();
        let mut zero_fallback = String::new();
        if let Some(layout) = words {
            if constant || prepared {
                return Err(invalid("conflicting structured record plans"));
            }
            if index_limit {
                layout.begin_indexed(s, &mut fallback, &value(ir, index)?, end, &non_null, unchecked, ptr_space)?;
            } else {
                layout.begin_record(s, &value(ir, index)?, end, &non_null, unchecked, ptr_space);
            }
        } else if prepared {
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
                let cond = if non_null == "p != nullptr" {
                    non_null.clone()
                } else {
                    format!("({non_null})")
                };
                if unchecked {
                    writeln!(
                        s,
                        "    if ({cond} && ((({} & {}u) != 0u) || base + {stride}ul <= size)) {{",
                        crate::native_dxil::PF_SPEC_FLAGS_FC_NAME,
                        crate::native_dxil::PF_SPEC_UNCHECKED_BUFFERS
                    )
                    .unwrap();
                } else {
                    writeln!(s, "    if ({cond} && base + {stride}ul <= size) {{").unwrap();
                }
            }
        }
        let mut windows = if pack_tails {
            refine::windows(ir, plan, code).ok_or_else(|| invalid("lost partial record windows"))?
        } else {
            Vec::new()
        }
        .into_iter();
        for i in code {
            if can_cross(ir, i) {
                continue;
            }
            let v = i
                .result
                .ok_or_else(|| invalid("lost structured SRV value"))?;
            let mask = *plan
                .load_lanes
                .get(&v)
                .ok_or_else(|| invalid("lost structured SRV mask"))?;
            let component = match ir.ty(v)? {
                Ty::Resource(Scalar::F32) => "float",
                Ty::Resource(Scalar::U32) => "uint",
                _ => return Err(invalid("unexpected structured SRV result")),
            };
            let offset = ir.uint(*i.args.get(2).ok_or_else(|| invalid("missing SRV offset"))?)? / 4;
            let mut owner = v;
            let mut shift = 0;
            if words.is_some() {
                if (index_limit || pack_tails)
                    && !plan
                        .structured_words
                        .get(&v)
                        .is_some_and(|w| w.checked(ir, plan, i))
                {
                    return Err(invalid("lost compute record layout"));
                }
                if !field(ir, plan, i).is_some_and(|(key, limit)| key == element && limit <= end) {
                    return Err(invalid("mismatched compute record field"));
                }
                let mut requested = mask;
                if pack_tails {
                    let window = windows
                        .next()
                        .ok_or_else(|| invalid("lost short-record field"))?;
                    owner = window.owner;
                    shift = offset - window.first;
                    requested = window.mask;
                }
                if owner == v {
                    writeln!(
                        fallback,
                        "      auto pf_field{v} = pf_partial_record(p, pf_words, pf_record + {offset}u, {requested}u);"
                    ).unwrap();
                }
            }
            let mut vectorized = false;
            if !constant && words.is_some() && plan.compat && plan.function_constants {
                let align = super::field_align(stride, offset * 4);
                let mut vec_buf = String::new();
                if super::emit_vec_load(
                    &mut vec_buf,
                    "        ",
                    v,
                    component,
                    ptr_space,
                    &format!("pf_start + {offset}u"),
                    mask,
                    align,
                ) {
                    writeln!(
                        s,
                        "      if (({} & {}u) != 0u) {{\n{vec_buf}      }} else {{",
                        crate::native_dxil::PF_SPEC_FLAGS_FC_NAME,
                        crate::native_dxil::PF_SPEC_WHOLE_RECORDS,
                    )
                    .unwrap();
                    for lane in 0..4 {
                        if mask & (1 << lane) != 0 {
                            writeln!(
                                s,
                                "        v{v}[{lane}] = as_type<{component}>(pf_start[{}u]);",
                                offset + lane
                            )
                            .unwrap();
                        }
                    }
                    s.push_str("      }\n");
                    vectorized = true;
                }
            }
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
                } else if words.is_some() {
                    if !vectorized {
                        writeln!(
                            s,
                            "      v{v}[{lane}] = as_type<{component}>(pf_start[{word}u]);"
                        )
                        .unwrap();
                    }
                    writeln!(
                        fallback,
                        "      v{v}[{lane}] = as_type<{component}>(pf_field{owner}[{}]);",
                        shift + lane
                    )
                    .unwrap();
                    writeln!(zero_fallback, "      v{v}[{lane}] = {component}(0);").unwrap();
                } else {
                    writeln!(
                        s,
                        "      v{v}[{lane}] = as_type<{component}>(p[(base >> 2) + {word}ul]);"
                    )
                    .unwrap();
                    writeln!(fallback, "      v{v}[{lane}] = {component}(0);").unwrap();
                }
            }
        }
        if !constant {
            if plan.function_constants && words.is_some() {
                writeln!(
                    s,
                    "    }} else if (({} & {}u) != 0u) {{",
                    crate::native_dxil::PF_SPEC_FLAGS_FC_NAME,
                    crate::native_dxil::PF_SPEC_WHOLE_RECORDS,
                )
                .unwrap();
                s.push_str(&zero_fallback);
                s.push_str("    } else {\n");
                s.push_str(&fallback);
                s.push_str("    }\n");
            } else {
                s.push_str("    } else {\n");
                s.push_str(&fallback);
                s.push_str("    }\n");
            }
        }
        s.push_str("  }\n");
        Ok(true)
    }
}
