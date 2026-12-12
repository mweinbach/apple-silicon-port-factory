//! Reuse immutable directory pages and prove each admitted slot.
use super::{emit, Plan, ResourceAccess, Shader, ShaderStage};
use crate::native_dxil::{
    cfg, indexed, invalid,
    ir::{Id, Inst, Op, UINT},
    Optimization, Passes, Result,
};
use std::{collections::BTreeMap, fmt::Write};

mod groups;
mod ranges;
mod sparse;
pub(super) use sparse::Sparse;

#[derive(Clone, Copy, PartialEq, Eq)]
struct Aligned {
    base: Id,
    suffix: u32,
    width: u32,
}

// A left shift clears at least k low bits. OR only sets bits inside
// that suffix. In a rebased directory the first width-aligned relative
// address is (base | remainder) - origin. Permit only the suffixes at
// or above that point, which cannot reach the next 32-slot page.
fn index(ir: &Shader, defs: &[Option<&Inst>], origin: u32, mut id: Id) -> Option<Aligned> {
    if ir.values.get(id)?.ty != UINT {
        return None;
    }
    let mut op = defs[id]?;
    if matches!(op.op, Op::Binary { code: 0, .. }) && ir.uint(op.args[1]).ok() == Some(0) {
        id = op.args[0];
        op = defs[id]?;
    }
    let mut suffix = 0;
    if matches!(op.op, Op::Binary { code: 11, .. }) {
        suffix = ir.uint(op.args[1]).ok()?;
        id = op.args[0];
        op = defs[id]?;
    }
    if !matches!(op.op, Op::Binary { code: 7, .. }) {
        return None;
    }
    let shift = ir.uint(op.args[1]).ok()?;
    if !(1..32).contains(&shift) {
        return None;
    }
    let width = 1u32 << shift.min(5);
    (suffix < width && suffix >= (origin & (width - 1))).then_some(Aligned {
        base: id,
        suffix,
        width,
    })
}

#[derive(Clone, Copy)]
struct Site {
    owner: Id,
    reg: Aligned,
}

#[derive(Default)]
pub(in crate::native_dxil) struct PageRuns {
    // A single owner dominates each use. Share immutable metadata only.
    sites: BTreeMap<Id, Site>,
    prefix_origin: Option<u32>,
    conditional_address: bool,
    groups: groups::Groups,
    // Set only while emitting the checked companion. Even an ungrouped
    // selection can use its immutable sparse directory.
    pub(super) prepared: Option<Sparse>,
}

impl PageRuns {
    pub(in crate::native_dxil) fn derive(
        ir: &Shader,
        plan: &Plan,
        passes: Passes,
        changes: &mut Vec<Optimization>,
    ) -> Self {
        let mut out = Self::default();
        if ir.disable_optimizations
            || !plan.predicated_pages
            || plan.indexed_draw() != Some(ShaderStage::Fragment)
            || plan.access.iter().any(|a| a.write || a.atomic)
        {
            return out;
        }
        let (Ok(Some(range)), Ok(order), Ok(pred)) = (
            indexed::texture_range(&plan.access),
            cfg::order(&ir.blocks),
            cfg::predecessors(&ir.blocks),
        ) else {
            return out;
        };
        let mut defs = vec![None; ir.values.len()];
        for i in ir.blocks.iter().flat_map(|b| &b.code) {
            if let Some(id) = i.result {
                defs[id] = Some(i);
            }
        }
        // An unvisited predecessor, including any loop backedge, ends
        // the proof. Each dynamic definition must select its own page.
        out.prefix_origin = passes.page_prefixes.then_some(range.register);
        out.conditional_address = plan.conditional_page_address;
        let mut exit: Vec<Option<(Id, Aligned)>> = vec![None; ir.blocks.len()];
        let Ok(helpers) = emit::indexed_helpers(ir, plan) else {
            return out;
        };
        for block in order {
            let mut owner = pred[block].split_first().and_then(|(&p, rest)| {
                let v = exit[p]?;
                rest.iter().all(|&q| exit[q] == Some(v)).then_some(v)
            });
            for i in &ir.blocks[block].code {
                let Some(a) = indexed::selection(plan, i) else {
                    continue;
                };
                let Some(id) = i.result else {
                    owner = None;
                    continue;
                };
                if plan.reused_texture_slots.contains(&id) {
                    continue;
                }
                if helpers.as_ref().is_some_and(|ids| ids.contains(&id))
                    || !a.guarded_texture
                    || !matches!(
                        i.op,
                        Op::Dx {
                            opcode: 62 | 63 | 66 | 72,
                            ..
                        }
                    )
                    || plan.load_lanes.get(&id) == Some(&0)
                {
                    owner = None;
                    continue;
                }
                let Some(reg) = a
                    .index_value
                    .and_then(|v| index(ir, &defs, range.register, v as usize))
                else {
                    owner = None;
                    continue;
                };
                if let Some((first, old)) = owner.filter(|&(_, old)| old.base == reg.base) {
                    let initial = Site {
                        owner: first,
                        reg: old,
                    };
                    if out.sites.insert(first, initial).is_none() && passes.page_prefixes {
                        changes.push(Optimization::inst(
                            "page_prefixes",
                            i,
                            "reuse the aligned prefix rank and literal suffix bits of a shared page",
                        ));
                    }
                    out.sites.insert(id, Site { owner: first, reg });
                    changes.push(Optimization::inst(
                        "share_pages",
                        i,
                        "reuse the checked immutable page for another aligned texture register",
                    ));
                } else {
                    owner = Some((id, reg));
                }
            }
            exit[block] = owner;
        }
        if passes.group_page_slots {
            out.groups =
                groups::Groups::derive(ir, plan, &out.sites, range.register, passes, changes);
        }
        out
    }

    pub(in crate::native_dxil) fn participates(&self, id: Id) -> bool {
        self.sites.contains_key(&id)
    }

    pub(in crate::native_dxil) fn grouped(&self) -> bool {
        !self.groups.steps.is_empty()
    }

    pub(super) fn range_rows(&self) -> impl Iterator<Item = usize> + '_ {
        self.groups.runs.values().map(|r| r.row)
    }

    fn live_run(&self, id: Id) -> Option<ranges::Member> {
        self.prepared?;
        self.groups.runs.get(&id).copied()
    }

    pub(super) fn declare(&self, s: &mut String) {
        self.groups.declare(s);
        if self.prepared.is_some() {
            for (&id, run) in &self.groups.runs {
                if id == run.leader {
                    writeln!(s, "  uint pf_run{id};").unwrap();
                }
            }
        }
        for (&id, site) in &self.sites {
            if id == site.owner {
                writeln!(s, "  PFIndexedPage pf_page{id};").unwrap();
            }
        }
    }

    // Select the same coordinate system for the first lookup, every
    // later rank, group membership and the consecutive-run anchor.
    fn prefix(&self) -> Option<u32> {
        self.prefix_origin
            .or_else(|| self.prepared.filter(|p| p.prefixes).map(|p| p.base))
    }

    fn select_page(&self, s: &mut String, id: Id, site: Site, v: u32) {
        let first = site.owner;
        if id != first {
            return;
        }
        if self.prepared.is_some() {
            writeln!(
                s,
                "    pf_page{first} = pf_ready_page(pf_pages, v{v} - pf_texture_base);"
            )
            .unwrap();
        } else {
            s.push_str("    bool lookup = fits & pf_indirect;\n");
            super::page_pointer(
                s,
                "pf_pages",
                &format!("(v{v} - pf_texture_base)"),
                self.conditional_address,
            );
            writeln!(s, "    pf_page{first} = *p;").unwrap();
        }
        if let Some(origin) = self.prefix() {
            // In a width-aligned interval, relative = anchor + suffix - r.
            // Drop the page bits below anchor, paying their rank just once.
            // Shifting back by r puts each eligible bit at its static suffix.
            // The dense all-ones page then contributes exactly suffix - r.
            let low = site.reg.width - 1;
            let r = origin & low;
            let first_index = format!(
                "pf_page{first}.first + popcount(pf_page{first}.mask & ((1u << offset) - 1u))"
            );
            let start = if self.prepared.is_some() {
                first_index
            } else {
                format!("pf_indirect ? {first_index} : anchor")
            };
            writeln!(
                s,
                "    uint anchor = (v{v} - pf_texture_base) & ~{low}u;
    uint offset = anchor & 31u;
    pf_page{first}.first = {start};
    pf_page{first}.mask = (pf_page{first}.mask >> offset) << {r}u;
    pf_page{first}.nulls = (pf_page{first}.nulls >> offset) << {r}u;"
            )
            .unwrap();
        }
    }

    fn rank(&self, s: &mut String, site: Site, v: u32, batch: Option<&str>) {
        let first = site.owner;
        if self.prepared.is_some() {
            let shift = if self.prefix().is_some() {
                format!("{}u", site.reg.suffix)
            } else {
                format!("((v{v} - pf_texture_base) & 31u)")
            };
            if batch.is_none() {
                writeln!(s, "    bool present = ((pf_page{first}.mask | pf_page{first}.nulls) & (1u << {shift})) != 0u;").unwrap();
            }
            let allowed = batch.unwrap_or("fits");
            writeln!(
                s,
                "    ulong pf_index = pf_ready_record(pf_page{first}, {shift}, {allowed});"
            )
            .unwrap();
            return;
        }
        if self.prefix().is_some() {
            writeln!(s, "    uint bit = {}u;", 1u32 << site.reg.suffix).unwrap();
        } else {
            writeln!(s, "    uint bit = 1u << ((v{v} - pf_texture_base) & 31u);").unwrap();
        }
        writeln!(s, "    bool empty = (pf_page{first}.nulls & bit) != 0u;").unwrap();
        if batch.is_none() {
            writeln!(
                s,
                "    bool present = ((pf_page{first}.mask | pf_page{first}.nulls) & bit) != 0u;"
            )
            .unwrap();
        }
        writeln!(
            s,
            "    uint slot = pf_page{first}.first + popcount(pf_page{first}.mask & (bit - 1u));"
        )
        .unwrap();
        if self.prefix().is_some() {
            // The direct record base can exceed 32 bits. Explicit nulls
            // always select record zero, even with a nonzero table offset.
            s.push_str("    ulong pf_index = empty ? 0ul : ulong(slot) + (pf_indirect ? 0ul : pf_record_start);\n");
        } else {
            writeln!(s, "    ulong pf_index = empty ? 0ul : (pf_indirect ? ulong(slot) : pf_record_start + ulong(v{v} - pf_texture_base));").unwrap();
        }
    }

    fn assign(&self, s: &mut String, site: Site, id: Id, v: u32, pending: bool) {
        if let Some(run) = self.live_run(id) {
            run.assign(s, site, pending);
        } else {
            let allowed = if pending { "missing == 0u" } else { "true" };
            self.rank(s, site, v, Some(allowed));
        }
        // Only the chosen pointer is formed. The page itself was selected
        // with an in-range address. A failed group leaves the cursor at
        // the table base and returns before any texture can be read.
        if pending && self.prepared.is_none() {
            s.push_str(
                "    pf_texture_slot = missing == 0u ? pf_records + 3ul * pf_index : pf_records;\n",
            );
        } else {
            writeln!(
                s,
                "    pf_texture_slot = pf_records + {};",
                self.record_offset()
            )
            .unwrap();
        }
        self.groups.save(s, id);
    }

    pub(super) fn checked(
        &self,
        s: &mut String,
        ir: &Shader,
        id: Id,
        a: &ResourceAccess,
    ) -> Result<bool> {
        use groups::Step;
        let Some(action) = self.groups.steps.get(&id) else {
            return Ok(false);
        };
        if let Step::Restore(source) = action {
            writeln!(s, "  pf_texture_slot = pf_checked{source};").unwrap();
            return Ok(true);
        }
        let site = self.sites[&id];
        let v = a
            .index_value
            .ok_or_else(|| invalid("missing prechecked texture index"))?;
        s.push_str("{\n");
        let early = (self.groups.early_rank || self.prepared.is_some())
            && matches!(action, Step::Check { .. });
        if let Step::Check {
            base,
            remainder,
            order,
        } = action
        {
            let count = a
                .count
                .ok_or_else(|| invalid("missing checked texture interval"))?;
            let g = ir
                .graphics
                .as_ref()
                .ok_or_else(|| invalid("page group outside fragment stage"))?;
            writeln!(s, "    bool fits = (v{v} - {}u) < {count}u;", a.register).unwrap();
            self.select_page(s, id, site, v);
            let run = self.live_run(id);
            groups::mask(
                s,
                site.owner,
                *base,
                *remainder,
                order,
                self.prefix().is_some(),
                run.is_some(),
            );
            if let Some(group) = run {
                group.start(s, site.owner, *base, self.prefix().is_some());
            }
            if early {
                self.assign(s, site, id, v, true);
            }
            let priority = self.prepared.is_some_and(|p| p.priority);
            groups::reject(s, *base, order, run, priority, g.rejected_pixel());
        }
        if !early {
            self.assign(s, site, id, v, false);
        }
        s.push_str("}\n");
        Ok(true)
    }

    pub(super) fn lookup(&self, s: &mut String, id: Id, a: &ResourceAccess) -> Result<bool> {
        let Some(&site) = self.sites.get(&id) else {
            return Ok(false);
        };
        let v = a
            .index_value
            .ok_or_else(|| invalid("missing shared page index"))?;
        self.select_page(s, id, site, v);
        self.rank(s, site, v, None);
        s.push_str("    denied = !(fits & present);\n");
        Ok(true)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::native_dxil::ir::{Data, Location, Value};

    #[test]
    fn a_low_suffix_must_stay_in_the_same_rebased_page() {
        let select = |origin, left, suffix| {
            let ir = Shader {
                values: [
                    Data::Result,
                    Data::Bits(left),
                    Data::Result,
                    suffix,
                    Data::Result,
                ]
                .into_iter()
                .map(|data| Value { ty: UINT, data })
                .collect(),
                ..Shader::default()
            };
            let bin = |id, code, a, b| Inst {
                loc: Location {
                    block: 0,
                    instruction: id,
                },
                result: Some(id),
                op: Op::Binary { code, flags: 0 },
                args: vec![a, b],
            };
            let shift = bin(2, 7, 0, 1);
            let or = bin(4, 11, 2, 3);
            let defs = [None, None, Some(&shift), None, Some(&or)];
            index(&ir, &defs, origin, 4).map(|reg| reg.base)
        };
        assert_eq!(select(16, 4, Data::Bits(15)), Some(2));
        assert_eq!(select(13, 4, Data::Bits(12)), None);
        assert_eq!(select(13, 4, Data::Bits(13)), Some(2));
        assert_eq!(select(13, 4, Data::Bits(15)), Some(2));
        assert_eq!(select(31, 5, Data::Bits(30)), None);
        assert_eq!(select(31, 5, Data::Bits(31)), Some(2));
        assert_eq!(select(0, 4, Data::Bits(16)), None);
        assert_eq!(select(0, 6, Data::Bits(31)), Some(2));
        assert_eq!(select(0, 6, Data::Bits(32)), None);
        assert_eq!(select(0, 4, Data::Result), None);
        assert_eq!(select(0, 32, Data::Bits(0)), None);
    }
}
