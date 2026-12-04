//! Prove that every defined child grid fits one Metal object invocation.
//! Never clamp counts or speculate from a particular root image.
use super::super::{
    ir::*,
    memory::{Access, Layout},
    unsupported, Result,
};
use std::collections::BTreeMap;

const MAX_GROUPS: u32 = 1024;
const UNKNOWN: u32 = u32::MAX;

pub(super) fn check(ir: &Shader, layout: &Layout, xyz: &[Id]) -> Result<()> {
    let mut defs = vec![None; ir.values.len()];
    // A group scalar can have many aliases. Collect all possible writers
    // without relying on textual instruction order or the executing lane.
    let mut writes = BTreeMap::<Id, Option<Vec<Id>>>::new();
    for i in ir.blocks.iter().flat_map(|b| &b.code) {
        if let Some(id) = i.result {
            defs[id] = Some(i);
        }
        for &id in &i.args {
            let Some(&base) = layout.origins.get(&id) else {
                continue;
            };
            let stores = writes.entry(base).or_insert_with(|| Some(Vec::new()));
            match i.op {
                Op::Memory(Access::Store) if ir.ty(i.args[1])? == UINT => {
                    if let Some(s) = stores {
                        s.push(i.args[1]);
                    }
                }
                Op::Memory(Access::Load | Access::Offset { .. } | Access::Bitcast)
                | Op::Phi(_)
                | Op::Select => (),
                // E.g. atomics, type punning or an unknown pointer escape.
                _ => *stores = None,
            }
        }
    }
    let mut bounds = Bounds {
        ir,
        layout,
        defs,
        writes,
        memo: vec![None; ir.values.len()],
    };
    let mut total = 1u32;
    let mut dims = [0; 3];
    for (d, &id) in dims.iter_mut().zip(xyz) {
        *d = bounds.value(id, 0);
        total = total.saturating_mul(*d);
    }
    if total > MAX_GROUPS || dims.iter().any(|&n| n > MAX_GROUPS) {
        return Err(unsupported(format!(
            "cannot bound DispatchMesh to {MAX_GROUPS} children (unsigned upper bounds {dims:?})"
        )));
    }
    Ok(())
}

struct Bounds<'a> {
    ir: &'a Shader,
    layout: &'a Layout,
    defs: Vec<Option<&'a Inst>>,
    writes: BTreeMap<Id, Option<Vec<Id>>>,
    memo: Vec<Option<u32>>,
}

impl Bounds<'_> {
    fn value(&mut self, id: Id, depth: usize) -> u32 {
        if let Some(n) = self.memo[id] {
            return n;
        }
        if depth > 96 {
            return UNKNOWN;
        }
        let Some(i) = self.defs[id] else {
            return self.ir.uint(id).unwrap_or(UNKNOWN);
        };
        if self.ir.values[id].ty == BOOL {
            return 1;
        }
        // A back edge or recursive shared load yields the full range.
        self.memo[id] = Some(UNKNOWN);
        let a = &i.args;
        let mut bound = |id| self.value(id, depth + 1);
        let n = match i.op {
            Op::Cast(1) => bound(a[0]),
            Op::Phi(_) => a.iter().map(|&id| bound(id)).max().unwrap_or(UNKNOWN),
            Op::Select => bound(a[1]).max(bound(a[2])),
            Op::Binary { code: 0, .. } => bound(a[0]).saturating_add(bound(a[1])),
            Op::Binary { code: 2, .. } => bound(a[0]).saturating_mul(bound(a[1])),
            Op::Binary { code: 5, .. } => bound(a[1]).saturating_sub(1),
            Op::Binary { code: 10, .. } | Op::Dx { opcode: 40, .. } => bound(a[0]).min(bound(a[1])),
            Op::Dx { opcode: 95, .. } => self.ir.threads[self.ir.uint(a[0]).unwrap() as usize] - 1,
            Op::Dx { opcode: 96, .. } => self.ir.threads.iter().product::<u32>() - 1,
            Op::Memory(Access::Load) => {
                let base = self.layout.origins[&a[0]];
                if !self
                    .ir
                    .globals
                    .get(&base)
                    .is_some_and(|g| g.words == 1 && g.initial.is_none())
                {
                    return UNKNOWN;
                }
                let Some(Some(stores)) = self.writes.get(&base) else {
                    return UNKNOWN;
                };
                // Share the memo among all uses of this allocation, including
                // repeated loads and cycles that return through a store.
                if let Some(n) = self.memo[base] {
                    return n;
                }
                self.memo[base] = Some(UNKNOWN);
                let stores = stores.clone();
                let n = stores
                    .iter()
                    .map(|&id| self.value(id, depth + 1))
                    .max()
                    .unwrap_or(UNKNOWN);
                self.memo[base] = Some(n);
                n
            }
            _ => UNKNOWN,
        };
        self.memo[id] = Some(n);
        n
    }
}
