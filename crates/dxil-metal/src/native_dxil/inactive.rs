//! Remove one edge at a time and walk the remaining CFG, including back
//! edges. Only rows with no reachable uses can benefit. Each exclusion
//! needs its own uniform condition checked on the GPU before any effect.

use super::{
    bindings::{Binding, Plan, ResourceAccess, ResourceKind as Kind},
    guarded::{before_effects, legacy_word, singleton},
    invalid,
    ir::{Exit, Id, Inst, Op, Shader, Ty, FLOAT, UINT},
    mip::{FAILED, MARKER, PASSED, SKIPPED},
    Result,
};
use crate::{
    runtime::DescriptorTableEntry, DescriptorRangeType as Class, RootSignature, ShaderStage,
};
use std::{collections::HashMap, fmt::Write};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Predicate {
    Zero,
    Nonzero,
    /// Either binary32 zero encoding. No dependence on denormal flushing,
    /// NaN handling, or floating point reassociation is permitted.
    FloatZero,
}

/// A fixed DWORD in a table CBV. Equal predicates share one private
/// dispatch record, numbered in order of first use in the binding list.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Guard {
    pub group: u32,
    pub offset: u32,
    pub index: u32,
    pub word: u32,
    pub predicate: Predicate,
}

impl Guard {
    pub fn cbv(self) -> Binding {
        Binding::Table {
            offset: self.offset,
            index: self.index,
        }
    }

    pub fn accepts(self, word: u32) -> bool {
        match self.predicate {
            Predicate::Zero => word == 0,
            Predicate::Nonzero => word != 0,
            Predicate::FloatZero => word & 0x7fff_ffff == 0,
        }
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

fn number(groups: &mut HashMap<Guard, u32>, mut g: Guard) -> u32 {
    g.group = 0;
    let next = groups.len() as u32;
    *groups.entry(g).or_insert(next)
}

/// The compiler, decoder and recording path must agree on record offsets.
/// Never size an allocation from an unchecked group number.
pub fn groups(guards: impl Iterator<Item = Guard>) -> Result<Vec<Guard>> {
    let mut seen = HashMap::new();
    let mut ordered = Vec::new();
    for g in guards {
        if g.group != number(&mut seen, g) {
            return Err(invalid("noncanonical inactive SRV group"));
        }
        if g.group as usize == ordered.len() {
            ordered.push(g);
        }
    }
    Ok(ordered)
}

/// Revalidate each predicate, its exact source and every linked row when
/// decoding the cache. No live descriptor contents travel on the wire.
pub fn contract(rows: &[ResourceAccess]) -> Result<Vec<Guard>> {
    let guards = groups(rows.iter().filter_map(|a| a.inactive))?;
    if !guards.is_empty()
        && (rows.iter().any(|a| {
            a.mip_guard.is_some()
                || a.guarded_index()
                || a.raster_ordered
                || (a.inactive.is_some() && !eligible(a))
        }) || guards.iter().any(|g| {
            g.offset % 8 != 0 || rows.iter().filter_map(|a| g.source_bytes(a)).count() != 1
        }))
    {
        return Err(invalid("inconsistent compute inactive SRV contract"));
    }
    Ok(guards)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Site {
    Integer {
        comparison: Id,
        operand: Id,
    },
    /// Inspect the exact bits that feed the original float extract. The
    /// comparison may be much later, past other reads or shader effects.
    Float {
        load: Id,
        lane: u32,
    },
    /// Only on an exclusion request, read a fixed integer word of an
    /// already accessed CBV at entry. Feed those exact bits to the load
    /// that controls the branch, including on repeated visits.
    Entry {
        load: Id,
        lane: u32,
    },
}

// A divergent return can write before peers reach the comparison. In this
// case checking at the comparison would leave partial effects on failure.
// Require an actual, unconditional access to this very CBV before effects.
// The checked host path additionally proves a complete, resident, read-only
// range. Only then can it request the extra word on paths that bypass it.
fn entry_site(
    ir: &Shader,
    plan: &Plan,
    defs: &[Option<&Inst>],
    guard: Guard,
    operand: Id,
) -> Option<Site> {
    let load = defs[operand]?.args[0];
    let lane = guard.word % 4;
    if defs[load]?.loc.block == 0 || plan.load_lanes.get(&load)? & (1 << lane) == 0 {
        return None;
    }
    let handle = *plan.handles.get(&defs[load]?.args[0])?;
    let earlier = |i: &Inst| {
        i.loc.block == 0
            && matches!(i.op, Op::Dx { opcode: 59, .. })
            && plan.handles.get(&i.args[0]) == Some(&handle)
            && i.result
                .and_then(|v| plan.load_lanes.get(&v))
                .is_some_and(|m| *m != 0)
    };
    before_effects(ir, plan, earlier).then_some(Site::Entry { load, lane })
}

fn condition(
    ir: &Shader,
    plan: &Plan,
    defs: &[Option<&Inst>],
    cond: Id,
) -> Option<(Guard, Site, bool)> {
    let test = defs[cond]?;
    let Op::Compare {
        predicate: op @ (1 | 6 | 9 | 14 | 32 | 33),
        ..
    } = test.op
    else {
        return None;
    };
    let (x, y) = (test.args[0], test.args[1]);
    let float = op < 32;
    let ty = if float { FLOAT } else { UINT };
    let zero = |v| match ir.uint(v) {
        Ok(0) => true,
        Ok(0x8000_0000) => float,
        _ => false,
    };
    let id = if zero(x) {
        y
    } else if zero(y) {
        x
    } else {
        return None;
    };
    if ir.ty(id).ok()? != ty {
        return None;
    }
    let (a, word) = legacy_word(ir, plan, defs, id)?;
    let Binding::Table { offset, index } = a.binding else {
        return None;
    };
    let (predicate, site) = if float {
        let load = defs[id]?.args[0];
        let lane = word % 4;
        if plan.load_lanes.get(&load)? & (1 << lane) == 0 {
            return None;
        }
        (Predicate::FloatZero, Site::Float { load, lane })
    } else {
        (
            Predicate::Zero,
            Site::Integer {
                comparison: cond,
                operand: id,
            },
        )
    };
    let g = Guard {
        group: 0,
        offset,
        index,
        word,
        predicate,
    };
    g.source_bytes(a)?;
    // With two exact zeros, ordered and unordered equality agree.
    Some((g, site, matches!(op, 1 | 9 | 32)))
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
        .any(|a| a.mip_guard.is_some() || a.guarded_index())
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
    // Keep the previous largest integer proof for every row it covered.
    // Other rows can have independent tests. Never combine two partial
    // proofs to excuse a row used on both sides of a branch.
    let mut best = vec![None; plan.access.len()];
    for (b, block) in ir.blocks.iter().enumerate() {
        let Exit::Branch { cond, yes, no } = block.exit else {
            continue;
        };
        let Some((g, site, eq)) = condition(ir, plan, &defs, cond) else {
            continue;
        };
        let at = match site {
            Site::Integer { comparison, .. } => comparison,
            Site::Float { load, .. } => load,
            Site::Entry { .. } => unreachable!(),
        };
        let direct = before_effects(ir, plan, |i| i.result == Some(at));
        let site = if direct {
            site
        } else {
            let Site::Integer { operand, .. } = site else {
                continue;
            };
            let Some(site) = entry_site(ir, plan, &defs, g, operand) else {
                continue;
            };
            site
        };
        for (target, zero) in [(yes, eq), (no, !eq)] {
            let mut guard = g;
            if !zero {
                if guard.predicate == Predicate::FloatZero {
                    continue;
                }
                guard.predicate = Predicate::Nonzero;
            }
            let active = reachable_uses(ir, plan, Some((b, target)));
            let rows: Vec<_> = plan
                .access
                .iter()
                .enumerate()
                .filter_map(|(n, a)| (used[n] && !active[n] && eligible(a)).then_some(n))
                .collect();
            // Keep every existing proof that needs no additional read.
            let rank = (direct, guard.predicate != Predicate::FloatZero, rows.len());
            for n in rows {
                if best[n].is_none_or(|(prev, _, _)| rank > prev) {
                    best[n] = Some((rank, site, guard));
                }
            }
        }
    }
    let mut groups = HashMap::new();
    for (a, choice) in plan.access.iter_mut().zip(best) {
        let Some((_, site, mut g)) = choice else {
            continue;
        };
        g.group = number(&mut groups, g);
        a.inactive = Some(g);
        if !plan.inactive_tests.contains(&(site, g)) {
            plan.inactive_tests.push((site, g));
        }
    }
    if contract(&plan.access).is_err() {
        plan.inactive_tests.clear();
        for a in &mut plan.access {
            a.inactive = None;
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

pub(super) fn prologue(s: &mut String, guards: &[Guard], plan: &Plan) -> Result<()> {
    let g = guards[0];
    let probe_guard = if plan.function_constants {
        format!(
            "({} & {}u) == 0u && ",
            super::PF_SPEC_FLAGS_FC_NAME,
            super::PF_SPEC_DIRECT_ROOT
        )
    } else {
        String::new()
    };
    let excl_all: u32 = if plan.function_constants {
        guards
            .iter()
            .filter_map(|g| super::pf_spec_excluded_bit(g.group))
            .fold(0u32, |a, b| a | b)
    } else {
        0
    };
    let known_priv = if excl_all != 0 {
        format!(
            "({} & {excl_all}u) != 0u || (",
            super::PF_SPEC_FLAGS_FC_NAME
        )
    } else {
        String::new()
    };
    let known_priv_end = if excl_all != 0 { ")" } else { "" };
    writeln!(
        s,
        "  constant uint* root = pf_arguments;
  constant PFInactive* pf_args = reinterpret_cast<constant PFInactive*>(pf_arguments + {});
  bool pf_private = {known_priv}{probe_guard}*reinterpret_cast<constant ulong*>(pf_arguments + {}) == {MARKER}ul{known_priv_end};
  if (pf_private) root = pf_args->original;",
        g.offset / 4,
        g.offset / 4
    )
    .unwrap();
    // In an ordinary indirect dispatch only the original table pointer
    // exists. Do not touch any private record unless the marker is present.
    for g in guards {
        let n = g.group;
        let (spec, known_excl) = if plan.function_constants {
            let mask = super::PF_SPEC_NO_INACTIVE
                | super::pf_spec_no_inactive_bit(n).unwrap_or(0);
            let spec = format!("({} & {mask}u) == 0u && ", super::PF_SPEC_FLAGS_FC_NAME);
            let known = match super::pf_spec_excluded_bit(n) {
                Some(bit) => format!("({} & {bit}u) != 0u || ", super::PF_SPEC_FLAGS_FC_NAME),
                None => String::new(),
            };
            (spec, known)
        } else {
            (String::new(), String::new())
        };
        let excl_expr = if known_excl.is_empty() {
            format!("{spec}pf_private && pf_args[{n}].report != nullptr")
        } else {
            format!("{spec}({known_excl}(pf_private && pf_args[{n}].report != nullptr))")
        };
        writeln!(
            s,
            "  bool pf_exclude{n} = {excl_expr};
  bool pf_checked{n} = false;"
        )
        .unwrap();
        if plan
            .inactive_tests
            .iter()
            .any(|(site, h)| g == h && matches!(site, Site::Entry { .. }))
        {
            let cbv = plan
                .access
                .iter()
                .find(|a| g.source_bytes(a).is_some())
                .ok_or_else(|| invalid("missing entry predicate CBV"))?;
            writeln!(s, "  uint pf_entry{n} = 0u;\n  if (pf_exclude{n}) {{").unwrap();
            super::emit::bound_buffer(s, plan, cbv)?;
            writeln!(
                s,
                "    pf_entry{n} = pf_load(p, size, {}ul);\n  }}",
                g.word * 4
            )
            .unwrap();
            check(s, &format!("pf_entry{n}"), *g);
        }
    }
    Ok(())
}

fn check(s: &mut String, operand: &str, g: Guard) {
    let n = g.group;
    let cmp = match g.predicate {
        Predicate::Zero => "bits == 0u",
        Predicate::Nonzero => "bits != 0u",
        Predicate::FloatZero => "(bits & 0x7fffffffu) == 0u",
    };
    writeln!(s, "    if (pf_exclude{n}) {{
      uint bits = {operand};
      bool valid = {cmp};
      if (!valid || all(tid == uint3(0))) {{
        atomic_store_explicit(pf_args[{n}].report + 1, bits, memory_order_relaxed);
        atomic_fetch_or_explicit(pf_args[{n}].report, valid ? {PASSED}u : {FAILED}u, memory_order_relaxed);
      }}
      if (!valid) return;
      pf_checked{n} = true;
    }}").unwrap();
}

pub(super) fn comparison(s: &mut String, plan: &Plan, result: Option<Id>) {
    for &(site, g) in &plan.inactive_tests {
        if let Site::Integer {
            comparison,
            operand,
        } = site
        {
            if result == Some(comparison) {
                check(s, &format!("v{operand}"), g);
            }
        }
    }
}

/// Ordinary paths keep the original load. Requested entry checks and
/// float checks both feed the exact inspected bits to the original vector.
pub(super) fn loaded(s: &mut String, plan: &Plan, load: Id, lane: u32, mut expr: String) -> String {
    for &(site, g) in &plan.inactive_tests {
        if site == (Site::Entry { load, lane }) {
            let n = g.group;
            expr = format!("(pf_exclude{n} ? pf_entry{n} : {expr})");
        }
    }
    let site = Site::Float { load, lane };
    let Some((_, g)) = plan.inactive_tests.iter().find(|(at, _)| *at == site) else {
        return expr;
    };
    let word = format!("pf_word{lane}");
    writeln!(s, "    uint {word} = {expr};").unwrap();
    check(s, &word, *g);
    word
}

pub(super) fn exit(guards: &[Guard]) -> String {
    let mut s = String::from("{ ");
    for g in guards {
        let n = g.group;
        write!(s, "if (pf_exclude{n} && !pf_checked{n} && all(tid == uint3(0))) atomic_fetch_or_explicit(pf_args[{n}].report, {SKIPPED}u, memory_order_relaxed); ").unwrap();
    }
    s.push_str("return; }");
    s
}
