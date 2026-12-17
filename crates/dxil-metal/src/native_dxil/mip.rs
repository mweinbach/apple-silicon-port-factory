//! An optional argument for direct compute. A full SRV can overlap a UAV even
//! when every sample uses one other level. A volatile root CBV must be read by
//! the GPU at execution. Never infer its value from an upload mapping.

use super::{
    bindings::{Binding, Plan, ResourceAccess, ResourceKind as Kind},
    guarded::{before_effects, legacy_word, singleton},
    invalid,
    ir::{Id, Inst, Op, Shader, FLOAT},
    Result,
};
use crate::{runtime::DescriptorTableEntry, DescriptorRangeType as Class};
use std::fmt::Write;

/// Covers the D3D12 limit of 15 mip levels. Extra levels fail admission.
pub const LEVELS: usize = 16;

/// The exact view-relative float32 operand of every sample through one handle.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Level {
    /// An exactly representable nonnegative integer.
    Fixed(u32),
    /// Byte offset of the root CBV pointer, and word index within that buffer.
    RootCbv { offset: u32, word: u32 },
}

/// Only an emitted guarded entry can use this contract. The renderer must
/// establish the final sampler, view, disjoint levels and diagnostic lifetime.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Guard {
    pub sampler: Binding,
    pub level: Level,
}

/// In a private root argument, at the ordinary SRV table pointer offset. The
/// marker cannot name an aligned descriptor table. Other callers, including
/// indirect commands, keep supplying the ordinary root with its full checks.
#[repr(C)]
#[derive(Default)]
pub struct Dispatch {
    pub marker: u64,
    pub root: u64,
    /// Separate pair of writable atomic words (status flags, raw LOD bits).
    pub report: u64,
    /// Zero selects the unmodified program and requires no report or views.
    pub allowed: u32,
    pub reserved: u32,
    pub views: [DescriptorTableEntry; LEVELS],
}

pub const MARKER: u64 = 1;

// Keep the original pass/fail values. An invocation can now exit without a
// sample, even while another invocation reports an unsafe operand.
pub const PASSED: u32 = 1;
pub const FAILED: u32 = 2;
pub const SKIPPED: u32 = 4;

/// Match the GPU predicate bit for bit, including under host flush-to-zero.
pub fn exact_level(bits: u32) -> Option<u32> {
    let bits = if bits == (-0.0f32).to_bits() { 0 } else { bits };
    (0..LEVELS as u32).find(|&n| (n as f32).to_bits() == bits)
}

fn candidate(a: &ResourceAccess) -> bool {
    a.class == Class::Srv
        && matches!(a.binding, Binding::Table { offset, .. } if offset % 8 == 0)
        && matches!(
            a.kind,
            Kind::Texture2d { component: 9 } | Kind::Texture2dArray { component: 9 }
        )
        && singleton(a)
        && a.read
        && a.sampled
        && !a.texel_load
        && !a.comparison
        && !a.write
        && !a.atomic
        && !a.counter
        && !a.globally_coherent
}

/// Recheck the link to the other binding records, including on a cache hit.
/// The entry has one optional projection. All other accesses keep their full
/// ordinary footprints, even another selection of the very same register.
pub fn contract(rows: &[ResourceAccess]) -> Result<Option<(&ResourceAccess, Guard)>> {
    let mut guarded = rows.iter().filter_map(|r| r.mip_guard.map(|g| (r, g)));
    let Some((r, g)) = guarded.next() else {
        return Ok(None);
    };
    let sampler = matches!(
        g.sampler,
        Binding::Table { .. } | Binding::StaticSampler { .. }
    ) && rows.iter().any(|a| {
        a.binding == g.sampler
            && a.class == Class::Sampler
            && a.kind == Kind::Sampler
            && singleton(a)
            && a.read
            && !a.comparison
    });
    let source = match g.level {
        Level::Fixed(n) => n < LEVELS as u32,
        Level::RootCbv { offset, word } => {
            offset % 8 == 0
                && rows.iter().any(|a| {
                    a.binding == Binding::Root { offset }
                        && a.class == Class::Cbv
                        && singleton(a)
                        && a.read
                        && matches!(a.kind, Kind::ConstantBuffer { bytes } if word < bytes / 4)
                })
        }
    };
    if guarded.next().is_some()
        || !candidate(r)
        || !sampler
        || !source
        || rows.iter().any(|a| a.raster_ordered)
    {
        return Err(invalid("inconsistent compute mip projection contract"));
    }
    Ok(Some((r, g)))
}

fn level(ir: &Shader, plan: &Plan, defs: &[Option<&Inst>], id: Id) -> Option<Level> {
    if ir.ty(id).ok()? != FLOAT {
        return None;
    }
    if let Ok(bits) = ir.uint(id) {
        return exact_level(bits).map(Level::Fixed);
    }
    // An exact legacy vector and lane of one fixed root CBV. Its live byte
    // extent, lifetime and lack of simultaneous writes are checked elsewhere.
    let (source, word) = legacy_word(ir, plan, defs, id)?;
    let Binding::Root { offset } = source.binding else {
        return None;
    };
    Some(Level::RootCbv { offset, word })
}

fn uses(plan: &Plan, i: &Inst, n: usize) -> bool {
    i.args.iter().any(|v| plan.handles.get(v) == Some(&n))
}

fn common(ir: &Shader, plan: &Plan, defs: &[Option<&Inst>], n: usize) -> Option<Guard> {
    let mut guard = None;
    // Check all SSA handles mapped to this row, including loop bodies,
    // queries and accesses through another handle for the same binding.
    for i in ir
        .blocks
        .iter()
        .flat_map(|b| &b.code)
        .filter(|i| uses(plan, i, n))
    {
        if !matches!(i.op, Op::Dx { opcode: 62, .. }) || plan.handles.get(&i.args[0]) != Some(&n) {
            return None;
        }
        let sampler = &plan.access[*plan.handles.get(&i.args[1])?];
        let g = Guard {
            sampler: sampler.binding,
            level: level(ir, plan, defs, i.args[9])?,
        };
        if !singleton(sampler) || guard.is_some_and(|other| other != g) {
            return None;
        }
        guard = Some(g);
    }
    guard
}

pub(super) fn derive(ir: &Shader, plan: &mut Plan) {
    if !plan
        .access
        .iter()
        .any(|r| r.write && r.kind.texture_component().is_some())
        || !plan.access.iter().any(candidate)
    {
        return;
    }
    let mut defs = vec![None; ir.values.len()];
    for i in ir.blocks.iter().flat_map(|b| &b.code) {
        if let Some(id) = i.result {
            defs[id] = Some(i);
        }
    }
    for n in 0..plan.access.len() {
        if !candidate(&plan.access[n]) {
            continue;
        }
        if let Some(g) =
            common(ir, plan, &defs, n).filter(|_| before_effects(ir, plan, |i| uses(plan, i, n)))
        {
            plan.access[n].mip_guard = Some(g);
            if contract(&plan.access).is_ok() {
                return;
            }
            plan.access[n].mip_guard = None;
        }
    }
}

pub(super) fn declaration(s: &mut String, r: &ResourceAccess) -> Result<()> {
    let ty = super::texture::descriptor_type(r, false)?;
    writeln!(
        s,
        "struct PFMips {{
    ulong marker;
    constant uint* original;
    device atomic_uint* report;
    uint allowed;
    uint reserved;
    {ty} views[{LEVELS}];
}};
static_assert(sizeof(PFMips) == {}, \"mip dispatch ABI\");",
        size_of::<Dispatch>()
    )
    .unwrap();
    Ok(())
}

pub(super) fn prologue(
    s: &mut String,
    r: &ResourceAccess,
    guard: Guard,
    function_constants: bool,
) {
    let Binding::Table { offset, .. } = r.binding else {
        unreachable!()
    };
    let initial = match guard.level {
        Level::Fixed(n) => n,
        Level::RootCbv { .. } => 0,
    };
    let (spec, probe_guard, known_proj, known_proj_end) = if function_constants {
        let fc = super::PF_SPEC_FLAGS_FC_NAME;
        (
            format!("({fc} & {}u) == 0u && ", super::PF_SPEC_NO_MIP_PROJECT),
            format!("({fc} & {}u) == 0u && ", super::PF_SPEC_DIRECT_ROOT),
            format!("(({fc} & {}u) != 0u || ", super::PF_SPEC_MIP_PROJECTED),
            ")",
        )
    } else {
        (String::new(), String::new(), String::new(), "")
    };
    writeln!(
        s,
        "  constant uint* root = pf_arguments;
  constant uint* tag = pf_arguments + {};
  constant PFMips* pf_mips = nullptr;
  if ({probe_guard}{known_proj}*reinterpret_cast<constant ulong*>(tag) == {MARKER}ul{known_proj_end}) {{
    pf_mips = reinterpret_cast<constant PFMips*>(tag);
    root = pf_mips->original;
  }}
  bool pf_project = {spec}{known_proj}(pf_mips != nullptr && pf_mips->allowed != 0u){known_proj_end};
  bool pf_checked = false;
  uint pf_level = {initial}u;",
        offset / 4
    )
    .unwrap();
}

/// Use the actual SSA operand at its original site. All possible visits
/// use the same uniform level. Thread zero witnesses execution, but it can
/// skip every sample. Any invocation can set FAILED, even in that case.
pub(super) fn check_sample(s: &mut String, operand: &str, level: Level, compat: bool) {
    match level {
        Level::Fixed(n) => writeln!(
            s,
            "    if (pf_project && !pf_checked) {{
      uint bits = as_type<uint>({operand});
      pf_level = {n}u;
      bool valid = (pf_mips->allowed & (1u << {n}u)) != 0u;
      if (!valid || all(tid == uint3(0))) {{
        atomic_store_explicit(pf_mips->report + 1, bits, memory_order_relaxed);
        atomic_fetch_or_explicit(pf_mips->report, valid ? {PASSED}u : {FAILED}u, memory_order_relaxed);
      }}
      if (!valid) return;
      pf_checked = true;
    }}"
        )
        .unwrap(),
        Level::RootCbv { .. } if compat => {
            let limit_bits = (LEVELS as f32).to_bits();
            writeln!(
                s,
                "    if (pf_project && !pf_checked) {{
      uint bits = as_type<uint>({operand});
      uint canonical = bits == 0x80000000u ? 0u : bits;
      uint pf_cand = canonical < {limit_bits:#010x}u ? uint(as_type<float>(canonical)) : {LEVELS}u;
      pf_level = (pf_cand < {LEVELS}u && as_type<uint>(float(pf_cand)) == canonical) ? pf_cand : {LEVELS}u;
      bool valid = pf_level < {LEVELS}u && (pf_mips->allowed & (1u << pf_level)) != 0u;
      if (!valid || all(tid == uint3(0))) {{
        atomic_store_explicit(pf_mips->report + 1, bits, memory_order_relaxed);
        atomic_fetch_or_explicit(pf_mips->report, valid ? {PASSED}u : {FAILED}u, memory_order_relaxed);
      }}
      if (!valid) return;
      pf_checked = true;
    }}"
            )
            .unwrap();
        }
        Level::RootCbv { .. } => writeln!(
            s,
            "    if (pf_project && !pf_checked) {{
      uint bits = as_type<uint>({operand});
      uint canonical = bits == 0x80000000u ? 0u : bits;
      while (pf_level < {LEVELS}u && as_type<uint>(float(pf_level)) != canonical) ++pf_level;
      bool valid = pf_level < {LEVELS}u && (pf_mips->allowed & (1u << pf_level)) != 0u;
      if (!valid || all(tid == uint3(0))) {{
        atomic_store_explicit(pf_mips->report + 1, bits, memory_order_relaxed);
        atomic_fetch_or_explicit(pf_mips->report, valid ? {PASSED}u : {FAILED}u, memory_order_relaxed);
      }}
      if (!valid) return;
      pf_checked = true;
    }}"
        )
        .unwrap(),
    }
}

pub(super) fn exit() -> String {
    format!("{{ if (pf_project && !pf_checked && all(tid == uint3(0))) atomic_fetch_or_explicit(pf_mips->report, {SKIPPED}u, memory_order_relaxed); return; }}")
}
