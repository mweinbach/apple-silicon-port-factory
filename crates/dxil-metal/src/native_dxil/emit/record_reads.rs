//! Batch fixed fields of the same structured SRV element.
//! ResourceAccess::check_descriptor admits only whole elements in a table
//! view. An in-bounds element therefore contains every proven field.
//! Compute also preserves per-word behavior on a short final element.
//! Root addresses, byte-address buffers and dynamic offsets keep word checks.
use super::{bound_buffer, invalid, value, Binding, Kind, Plan, Result};
use crate::native_dxil::{ir::*, memory, Optimization};
use crate::DescriptorRangeType;
use std::{
    collections::{BTreeMap, BTreeSet},
    fmt::Write,
};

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
    } else if !matches!(i.op, Op::Dx { opcode: 139, .. })
        && !(plan.compat && matches!(i.op, Op::Dx { opcode: 68, .. }))
    {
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
                let window = if plan.compat { 128 } else { 64 };
                for (n, i) in code.iter().enumerate().skip(start + 1).take(window) {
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
        let mut fast_word_u32 = false;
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
                    if plan.compat_fast {
                        writeln!(s, "    uint pf_w = uint({}) * {}u;", value(ir, index)?, stride / 4)
                            .unwrap();
                        fast_word_u32 = true;
                    }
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
        let mut coalesced_emitted = false;
        let sa = crate::native_dxil::pf_spec_structured_align(stride);
        if !constant
            && !prepared
            && plan.constant_srvs.bounds(id).is_none()
            && plan.compat
            && plan.function_constants
            && plan.inactive_tests.is_empty()
            && sa >= 8
        {
            let record_words = stride / 4;
            let mut accesses: Vec<(Id, u32, &'static str, u32)> = Vec::new();
            let mut live_words = BTreeSet::new();
            let mut ok = true;
            for i in code {
                if can_cross(ir, i) {
                    continue;
                }
                let Some(v) = i.result else {
                    ok = false;
                    break;
                };
                let Some(&mask) = plan.load_lanes.get(&v) else {
                    ok = false;
                    break;
                };
                let component = match ir.ty(v) {
                    Ok(Ty::Resource(Scalar::F32)) => "float",
                    Ok(Ty::Resource(Scalar::U32)) => "uint",
                    _ => {
                        ok = false;
                        break;
                    }
                };
                let Ok(off_bytes) = i.args.get(2).ok_or(()).and_then(|&a| ir.uint(a).map_err(|_| ())) else {
                    ok = false;
                    break;
                };
                let offset = off_bytes / 4;
                for lane in 0..4u32 {
                    if mask & (1 << lane) != 0 {
                        let w = offset + lane;
                        live_words.insert(w);
                        accesses.push((v, lane, component, w));
                    }
                }
            }
            if ok && !live_words.is_empty() {
                // Coalesce cross-field reads sharing an aligned 16-byte (`uint4`)
                // or 8-byte (`uint2`) slice of the same whole record.
                #[derive(Clone, Copy)]
                enum Fetch {
                    Q(u32),
                    D(u32),
                    W(u32),
                }
                let mut fetches = Vec::new();
                let mut word_src: BTreeMap<u32, String> = BTreeMap::new();
                let mut widened = false;
                if sa >= 16 {
                    let mut quads = BTreeSet::new();
                    for &w in &live_words {
                        quads.insert(w & !3);
                    }
                    for q in quads {
                        let mut m = 0u32;
                        for k in 0..4u32 {
                            if live_words.contains(&(q + k)) {
                                m |= 1 << k;
                            }
                        }
                        if m.count_ones() >= 2 && m != 0b0011 && m != 0b1100 && q + 4 <= record_words {
                            fetches.push(Fetch::Q(q));
                            for k in 0..4u32 {
                                if m & (1 << k) != 0 {
                                    word_src.insert(q + k, format!("pf_rq{q}[{k}]"));
                                }
                            }
                            widened = true;
                        } else if m == 0b0011 && q + 2 <= record_words {
                            fetches.push(Fetch::D(q));
                            word_src.insert(q, format!("pf_rd{q}[0]"));
                            word_src.insert(q + 1, format!("pf_rd{q}[1]"));
                            widened = true;
                        } else if m == 0b1100 && q + 4 <= record_words {
                            fetches.push(Fetch::D(q + 2));
                            word_src.insert(q + 2, format!("pf_rd{}[0]", q + 2));
                            word_src.insert(q + 3, format!("pf_rd{}[1]", q + 2));
                            widened = true;
                        } else {
                            for k in 0..4u32 {
                                if m & (1 << k) != 0 {
                                    fetches.push(Fetch::W(q + k));
                                    word_src.insert(q + k, format!("pf_rw{}", q + k));
                                }
                            }
                        }
                    }
                } else {
                    let mut pairs = BTreeSet::new();
                    for &w in &live_words {
                        pairs.insert(w & !1);
                    }
                    for d in pairs {
                        let has0 = live_words.contains(&d);
                        let has1 = live_words.contains(&(d + 1));
                        if has0 && has1 && d + 2 <= record_words {
                            fetches.push(Fetch::D(d));
                            word_src.insert(d, format!("pf_rd{d}[0]"));
                            word_src.insert(d + 1, format!("pf_rd{d}[1]"));
                            widened = true;
                        } else {
                            if has0 {
                                fetches.push(Fetch::W(d));
                                word_src.insert(d, format!("pf_rw{d}"));
                            }
                            if has1 {
                                fetches.push(Fetch::W(d + 1));
                                word_src.insert(d + 1, format!("pf_rw{}", d + 1));
                            }
                        }
                    }
                }
                if widened {
                    writeln!(
                        s,
                        "      if (({} & {}u) != 0u) {{",
                        crate::native_dxil::PF_SPEC_FLAGS_FC_NAME,
                        crate::native_dxil::PF_SPEC_WHOLE_RECORDS,
                    )
                    .unwrap();
                    let base_ptr = if words.is_some() {
                        "pf_start"
                    } else if fast_word_u32 {
                        writeln!(s, "        {ptr_space} uint* pf_rp = p + pf_w;").unwrap();
                        "pf_rp"
                    } else {
                        writeln!(s, "        {ptr_space} uint* pf_rp = p + (base >> 2);").unwrap();
                        "pf_rp"
                    };
                    for fetch in fetches {
                        match fetch {
                            Fetch::Q(q) => writeln!(
                                s,
                                "        uint4 pf_rq{q} = *reinterpret_cast<{ptr_space} uint4*>({base_ptr} + {q}u);"
                            )
                            .unwrap(),
                            Fetch::D(d) => writeln!(
                                s,
                                "        uint2 pf_rd{d} = *reinterpret_cast<{ptr_space} uint2*>({base_ptr} + {d}u);"
                            )
                            .unwrap(),
                            Fetch::W(w) => {
                                writeln!(s, "        uint pf_rw{w} = {base_ptr}[{w}u];").unwrap()
                            }
                        }
                    }
                    for (v, lane, component, w) in accesses {
                        let src = &word_src[&w];
                        writeln!(s, "        v{v}[{lane}] = as_type<{component}>({src});").unwrap();
                    }
                    s.push_str("      } else {\n");
                    coalesced_emitted = true;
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
            if !coalesced_emitted
                && !constant
                && words.is_some()
                && plan.compat
                && plan.function_constants
            {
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
                    false,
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
                } else if fast_word_u32 {
                    writeln!(s, "      v{v}[{lane}] = as_type<{component}>(p[pf_w + {word}u]);")
                        .unwrap();
                    writeln!(fallback, "      v{v}[{lane}] = {component}(0);").unwrap();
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
        if coalesced_emitted {
            s.push_str("      }\n");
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
