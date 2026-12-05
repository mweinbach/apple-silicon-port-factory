//! A direct compute entry may require that one uniform branch stay inactive.
//! Remove its edge and walk the entire remaining CFG, including back edges.
//! Only rows with no reachable uses can benefit. The GPU checks the original
//! integer operand at its comparison, before any shader effect.

use super::{
    bindings::{Binding, Plan, ResourceAccess, ResourceKind as Kind},
    guarded::{before_effects, legacy_word, singleton},
    invalid,
    ir::{Exit, Id, Inst, Op, Shader, Ty, UINT},
    mip::{FAILED, MARKER, PASSED, SKIPPED},
    Result,
};
use crate::{
    runtime::DescriptorTableEntry, DescriptorRangeType as Class, RootSignature, ShaderStage,
};
use std::fmt::Write;

/// A fixed DWORD in a table CBV. The marked SRVs have no reachable uses
/// when the word's zero test equals `zero`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Guard {
    pub offset: u32,
    pub index: u32,
    pub word: u32,
    pub zero: bool,
}

impl Guard {
    pub fn cbv(self) -> Binding {
        Binding::Table {
            offset: self.offset,
            index: self.index,
        }
    }

    pub fn accepts(self, word: u32) -> bool {
        (word == 0) == self.zero
    }

    /// An indexed CBV selection can also visit the same physical slot.
    /// Only the fixed source row establishes the required declaration size.
    pub fn source_bytes(self, a: &ResourceAccess) -> Option<u32> {
        let Kind::ConstantBuffer { bytes } = a.kind else {
            return None;
        };
        (a.binding == self.cbv()
            && a.class == Class::Cbv
            && singleton(a)
            && a.read
            && !a.write
            && bytes <= 65536
            && self.word < bytes / 4)
            .then_some(bytes)
    }

    /// Only a complete table CBV can justify an exception. The caller
    /// separately checks the backing allocation and exact descriptor write.
    pub fn covered_by(self, start: u64, size: u64, declared: u32) -> bool {
        start % 256 == 0
            && size % 256 == 0
            && size <= 65536
            && u64::from(declared) <= size
            && self.word < declared / 4
    }
}

fn eligible(a: &ResourceAccess) -> bool {
    let supported = match a.kind {
        Kind::Texture2d { component } | Kind::Texture2dArray { component } => {
            matches!(component, 4 | 5 | 9 | 13 | 14)
        }
        Kind::Structured { stride } => (4..=2048).contains(&stride) && stride % 4 == 0,
        _ => false,
    };
    supported
        && a.class == Class::Srv
        && matches!(a.binding, Binding::Table { offset, .. } if offset % 8 == 0)
        && singleton(a)
        && a.read
        && !a.write
        && !a.comparison
        && !a.atomic
        && !a.counter
        && !a.globally_coherent
}

/// Revalidate the common predicate, its exact source and every linked row
/// when decoding the cache. No live descriptor contents travel on the wire.
pub fn contract(rows: &[ResourceAccess]) -> Result<Option<Guard>> {
    let Some(g) = rows.iter().find_map(|a| a.inactive) else {
        return Ok(None);
    };
    if g.offset % 8 != 0
        || rows.iter().filter_map(|a| g.source_bytes(a)).count() != 1
        || rows.iter().any(|a| {
            a.mip_guard.is_some()
                || a.guarded_raw
                || a.raster_ordered
                || a.inactive.is_some_and(|h| h != g || !eligible(a))
        })
    {
        return Err(invalid("inconsistent compute inactive SRV contract"));
    }
    Ok(Some(g))
}

fn condition(
    ir: &Shader,
    plan: &Plan,
    defs: &[Option<&Inst>],
    cond: Id,
) -> Option<(Guard, Id, bool)> {
    let test = defs[cond]?;
    let Op::Compare {
        predicate: op @ (32 | 33),
        ..
    } = test.op
    else {
        return None;
    };
    let (x, y) = (test.args[0], test.args[1]);
    let id = if ir.uint(x).ok() == Some(0) {
        y
    } else if ir.uint(y).ok() == Some(0) {
        x
    } else {
        return None;
    };
    if ir.ty(id).ok()? != UINT {
        return None;
    }
    let (a, word) = legacy_word(ir, plan, defs, id)?;
    let Binding::Table { offset, index } = a.binding else {
        return None;
    };
    let g = Guard {
        offset,
        index,
        word,
        zero: true,
    };
    g.source_bytes(a)?;
    Some((g, id, op == 32))
}

/// Handles are symbolic in this emitter. Constructing or annotating a
/// handle alone never reads a descriptor. Every other operand, including
/// a dimension query or another use of an aliased handle, counts.
fn reachable_uses(ir: &Shader, plan: &Plan, edge: Option<(usize, usize)>) -> Vec<bool> {
    let mut used = vec![false; plan.access.len()];
    let mut seen = vec![false; ir.blocks.len()];
    let mut todo = vec![0];
    while let Some(b) = todo.pop() {
        if std::mem::replace(&mut seen[b], true) {
            continue;
        }
        for i in &ir.blocks[b].code {
            if i.result.is_some_and(|v| ir.values[v].ty == Ty::Handle) {
                continue;
            }
            for v in &i.args {
                if let Some(&n) = plan.handles.get(v) {
                    used[n] = true;
                }
            }
        }
        match edge {
            Some((at, target)) if b == at => todo.push(target),
            _ => todo.extend(ir.blocks[b].exit.targets()),
        }
    }
    used
}

pub(super) fn derive(ir: &Shader, plan: &mut Plan) {
    if plan
        .access
        .iter()
        .any(|a| a.mip_guard.is_some() || a.guarded_raw)
        || !plan.access.iter().any(eligible)
        || !ir
            .blocks
            .iter()
            .any(|b| matches!(b.exit, Exit::Branch { .. }))
    {
        return;
    }
    let mut defs = vec![None; ir.values.len()];
    for i in ir.blocks.iter().flat_map(|b| &b.code) {
        if let Some(id) = i.result {
            defs[id] = Some(i);
        }
    }
    let used = reachable_uses(ir, plan, None);
    let mut best = vec![];
    let mut test = None;
    for (b, block) in ir.blocks.iter().enumerate() {
        let Exit::Branch { cond, yes, no } = block.exit else {
            continue;
        };
        let Some((mut g, operand, eq)) = condition(ir, plan, &defs, cond) else {
            continue;
        };
        // Test the actual SSA comparison. It can dominate the branch from
        // an earlier block. A path returning before it must have no effects.
        if !before_effects(ir, plan, |i| i.result == Some(cond)) {
            continue;
        }
        for (target, zero) in [(yes, eq), (no, !eq)] {
            let active = reachable_uses(ir, plan, Some((b, target)));
            let rows: Vec<_> = plan
                .access
                .iter()
                .enumerate()
                .filter_map(|(n, a)| (used[n] && !active[n] && eligible(a)).then_some(n))
                .collect();
            if rows.len() > best.len() {
                g.zero = zero;
                best = rows;
                test = Some((cond, operand, g));
            }
        }
    }
    let Some((cond, operand, g)) = test else {
        return;
    };
    for &n in &best {
        plan.access[n].inactive = Some(g);
    }
    if contract(&plan.access).is_ok() {
        plan.inactive_test = Some((cond, operand, g.zero));
    } else {
        for n in best {
            plan.access[n].inactive = None;
        }
    }
}

/// Trusted local snapshots can contain a reference metallib without native
/// metadata. Check the original DXIL directly, before any optional rewrites.
/// This path emits no code and does not consult or populate a shader cache.
pub fn source(dxil: &[u8], root: &RootSignature) -> Result<Vec<ResourceAccess>> {
    let (c, profile, _, _, module) = super::checked_module(dxil, Some(ShaderStage::Compute))?;
    let mut ir = super::decode::import(&module, &c, profile)?;
    let mut plan = super::verify::prepare(&mut ir, Some(root))?;
    derive(&ir, &mut plan);
    Ok(plan.access)
}

#[repr(C)]
#[derive(Default)]
pub struct Dispatch {
    pub marker: u64,
    pub root: u64,
    /// Zero retains all ordinary bindings, including active branches.
    pub report: u64,
    /// Never consumed by a source operation. Even a speculative descriptor
    /// fetch in the excluded arm cannot see the incompatible Metal object.
    pub unused: DescriptorTableEntry,
}

pub(super) fn declaration(s: &mut String) {
    writeln!(
        s,
        "struct PFInactive {{
    ulong marker;
    constant uint* original;
    device atomic_uint* report;
    ulong unused[3];
}};
static_assert(sizeof(PFInactive) == {}, \"inactive dispatch ABI\");",
        size_of::<Dispatch>()
    )
    .unwrap();
}

pub(super) fn prologue(s: &mut String, g: Guard) {
    writeln!(
        s,
        "  constant uint* root = pf_arguments;
  constant PFInactive* pf_args = reinterpret_cast<constant PFInactive*>(pf_arguments + {});
  bool pf_exclude = false;
  if (*reinterpret_cast<constant ulong*>(pf_arguments + {}) == {MARKER}ul) {{
    root = pf_args->original;
    pf_exclude = pf_args->report != nullptr;
  }}
  bool pf_checked = false;",
        g.offset / 4,
        g.offset / 4
    )
    .unwrap();
}

pub(super) fn check(s: &mut String, operand: &str, zero: bool) {
    let cmp = if zero { "==" } else { "!=" };
    writeln!(s, "    if (pf_exclude && !pf_checked) {{
      uint bits = {operand};
      bool valid = bits {cmp} 0u;
      if (!valid || all(tid == uint3(0))) {{
        atomic_store_explicit(pf_args->report + 1, bits, memory_order_relaxed);
        atomic_fetch_or_explicit(pf_args->report, valid ? {PASSED}u : {FAILED}u, memory_order_relaxed);
      }}
      if (!valid) return;
      pf_checked = true;
    }}").unwrap();
}

pub(super) fn exit() -> String {
    format!("{{ if (pf_exclude && !pf_checked && all(tid == uint3(0))) atomic_fetch_or_explicit(pf_args->report, {SKIPPED}u, memory_order_relaxed); return; }}")
}
