//! Extend an existing selector walk with proofs for read-only buffer loads.
//! A check can cover extra iterations, including a skipped arm. Missing data
//! declines the alternate draw. It never raises a guest fault or supplies data.
use super::{Analysis, Binding, Class, Emitter, Group, Id, Kind, Node, Op};
use std::{
    collections::{BTreeMap, BTreeSet},
    fmt::Write,
};

// Only the host-proved static slot, unsigned row expression and byte extent
// can be shared. In particular two SSA rows need not be the same row.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
struct Address {
    table: u32,
    slot: u32,
    row: Node,
    scale: u32,
}

#[derive(Default)]
pub(super) struct Checks {
    roots: BTreeSet<u32>,
    tables: BTreeSet<u32>,
    ranges: BTreeMap<Address, u32>,
}

fn extent(kind: Kind, field: Option<u32>, mask: u32) -> Option<(u32, u32)> {
    if !(1..=15).contains(&mask) {
        return None;
    }
    let bytes = 4 * (mask.ilog2() + 1);
    match kind {
        Kind::Raw => Some((1, bytes)),
        Kind::Structured { stride } if (4..=2048).contains(&stride) && stride % 4 == 0 => {
            let start = field?;
            // A group leader may fetch multiple fields. Always prove the
            // entire record including the last word, even for a single field.
            (start % 4 == 0 && start.checked_add(bytes)? <= stride).then_some((stride, stride))
        }
        _ => None,
    }
}

impl Analysis<'_> {
    pub(super) fn check_reads(&mut self, top: &mut Group) -> BTreeSet<Id> {
        let mut direct = BTreeSet::new();
        for i in self.ir.blocks.iter().flat_map(|b| &b.code) {
            if direct.len() >= 128 || self.budget == 0 {
                break;
            }
            let Some(id) = i.result else { continue };
            if self.plan.memory.omitted_value(id) {
                continue;
            }
            match i.op {
                Op::Dx { opcode: 59, .. } if self.plan.constant_cbv.contains(&id) => {
                    let r = &self.plan.access[self.plan.handles[&i.args[0]]];
                    let (Binding::Root { offset }, Kind::ConstantBuffer { bytes }) =
                        (r.binding, r.kind)
                    else {
                        continue;
                    };
                    if r.class == Class::Cbv
                        && offset % 4 == 0
                        && self.ir.uint(i.args[1]).is_ok_and(|x| x < bytes / 16)
                    {
                        top.checks.roots.insert(offset / 4);
                        direct.insert(id);
                    }
                }
                Op::Dx { opcode: 139, .. } if self.plan.constant_srvs.contains(id) => {
                    let r = &self.plan.access[self.plan.handles[&i.args[0]]];
                    let Binding::Table { offset, index } = r.binding else {
                        continue;
                    };
                    let field = match r.kind {
                        Kind::Structured { .. } => {
                            i.args.get(2).and_then(|&v| self.ir.uint(v).ok())
                        }
                        _ => None,
                    };
                    let Some((scale, end)) = extent(r.kind, field, self.plan.load_lanes[&id])
                    else {
                        continue;
                    };
                    let Some(row) = self.node(i.args[1], 48) else {
                        continue;
                    };
                    let Some(chain) = self.domain(row) else {
                        continue;
                    };
                    // Never infer a bound from a branch in the fragment, or
                    // create another loop to speculate on unrelated data.
                    let Some(group) = chain
                        .iter()
                        .try_fold(&mut *top, |g, k| g.children.get_mut(k))
                    else {
                        continue;
                    };
                    let table = offset / 4;
                    let key = Address {
                        table,
                        slot: index,
                        row,
                        scale,
                    };
                    let limit = group.checks.ranges.entry(key).or_default();
                    *limit = (*limit).max(end);
                    top.checks.tables.insert(table);
                    direct.insert(id);
                }
                _ => {}
            }
        }
        direct
    }
}

impl Emitter<'_> {
    pub(super) fn read_checks(
        &mut self,
        scope: &mut BTreeSet<Node>,
        checks: &Checks,
    ) -> Option<()> {
        for offset in &checks.roots {
            writeln!(self.output,
                "if (reinterpret_cast<constant PFConstantAddress*>(root + {offset})->data == nullptr) return 8u;").ok()?;
        }
        for offset in &checks.tables {
            writeln!(self.output,
                "if (reinterpret_cast<constant PFTable<PFReadBuffer>*>(root + {offset})->slots == nullptr) return 8u;").ok()?;
        }
        for (
            &Address {
                table,
                slot,
                row,
                scale,
            },
            end,
        ) in &checks.ranges
        {
            self.materialize(scope, row, 64)?;
            // Arithmetic stays in 64 bits until the full span has passed.
            // No pointer into the data buffer is formed by this check.
            writeln!(self.output,
                "{{
constant PFReadBuffer& span = reinterpret_cast<constant PFTable<PFReadBuffer>*>(root + {table})->slots[{slot}u];
if ((span.data == nullptr) | (ulong(word{row}) * {scale}ul + {end}ul > uint(span.meta))) return 8u;
}}").ok()?;
        }
        Some(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn require_all_live_words_and_every_field_of_a_record() {
        for m in 1u32..16 {
            assert_eq!(extent(Kind::Raw, None, m), Some((1, 4 * (m.ilog2() + 1))));
        }
        let k = Kind::Structured { stride: 20 };
        assert_eq!(extent(k, Some(0), 1), Some((20, 20)));
        assert_eq!(extent(k, Some(4), 9), Some((20, 20)));
        for (field, mask) in [
            (None, 1),
            (Some(2), 1),
            (Some(8), 9),
            (Some(u32::MAX - 3), 1),
            (Some(0), 0),
            (Some(0), 16),
        ] {
            assert_eq!(extent(k, field, mask), None);
        }
    }
}
