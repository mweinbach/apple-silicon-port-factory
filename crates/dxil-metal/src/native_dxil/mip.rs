//! An optional argument for direct compute. A full SRV can overlap a UAV even
//! when every sample uses one other level. A volatile root CBV must be read by
//! the GPU at execution. Never infer its value from an upload mapping.

use super::{
    bindings::{Binding, Plan, ResourceAccess, ResourceKind as Kind},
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
    /// Separate writable uint2. Thread zero reports (1 = pass or 2 = fail, bits).
    pub report: u64,
    /// Zero selects the unmodified program and requires no report or views.
    pub allowed: u32,
    pub reserved: u32,
    pub views: [DescriptorTableEntry; LEVELS],
}

pub const MARKER: u64 = 1;

fn singleton(a: &ResourceAccess) -> bool {
    a.count == Some(1) && a.index_value.is_none() && a.root_index.is_none() && !a.nonuniform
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

fn level(ir: &Shader, plan: &Plan, id: Id) -> Option<Level> {
    if ir.ty(id).ok()? != FLOAT {
        return None;
    }
    if let Ok(bits) = ir.uint(id) {
        let x = f32::from_bits(bits);
        let n = x as u32;
        return (n < LEVELS as u32 && x == n as f32).then_some(Level::Fixed(n));
    }
    // Require an unconditional read in the entry block. Moving a conditional,
    // computed or lane-dependent operand into the dispatch check is unsound.
    let def = |v| ir.blocks[0].code.iter().find(|i| i.result == Some(v));
    let extract = def(id)?;
    let Op::Extract(lane @ 0..=3) = extract.op else {
        return None;
    };
    let load = def(extract.args[0])?;
    if !matches!(load.op, Op::Dx { opcode: 59, .. }) {
        return None;
    }
    let source = &plan.access[*plan.handles.get(&load.args[0])?];
    let Binding::Root { offset } = source.binding else {
        return None;
    };
    let word = ir
        .uint(load.args[1])
        .ok()?
        .checked_mul(4)?
        .checked_add(lane)?;
    Some(Level::RootCbv { offset, word })
}

fn sample(ir: &Shader, plan: &Plan, i: &Inst) -> Option<Guard> {
    if !matches!(i.op, Op::Dx { opcode: 62, .. }) {
        return None;
    }
    let sampler = &plan.access[*plan.handles.get(&i.args[1])?];
    singleton(sampler).then_some(Guard {
        sampler: sampler.binding,
        level: level(ir, plan, i.args[9])?,
    })
}

pub(super) fn derive(ir: &Shader, plan: &mut Plan) {
    if !plan
        .access
        .iter()
        .any(|r| r.write && r.kind.texture_component().is_some())
    {
        return;
    }
    // Start with a mandatory sample. Inspect every use in the final emitted
    // body, including other SSA handles mapped to the same access record.
    for first in &ir.blocks[0].code {
        let Some(g) = sample(ir, plan, first) else {
            continue;
        };
        let n = plan.handles[&first.args[0]];
        if !candidate(&plan.access[n]) {
            continue;
        }
        let all_match = ir.blocks.iter().flat_map(|b| &b.code).all(|i| {
            !i.args.iter().any(|v| plan.handles.get(v) == Some(&n))
                || sample(ir, plan, i) == Some(g)
        });
        if all_match {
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
    device uint2* report;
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

pub(super) fn prologue(s: &mut String, r: &ResourceAccess, g: Guard) {
    let Binding::Table { offset, .. } = r.binding else {
        unreachable!()
    };
    let bits = match g.level {
        Level::Fixed(n) => format!("{}u", (n as f32).to_bits()),
        Level::RootCbv { offset, word } => format!(
            "reinterpret_cast<constant PFAddress*>(root + {})->data[{word}]",
            offset / 4
        ),
    };
    // Compare raw bits, including both zeros. No float-to-int conversion of
    // NaN, infinity or a fractional level. The predicate is dispatch-uniform
    // and dominates all stores, group barriers and wave operations.
    writeln!(
        s,
        "  constant uint* root = pf_arguments;
  constant uint* tag = pf_arguments + {};
  constant PFMips* pf_mips = nullptr;
  if (*reinterpret_cast<constant ulong*>(tag) == {MARKER}ul) {{
    pf_mips = reinterpret_cast<constant PFMips*>(tag);
    root = pf_mips->original;
  }}
  bool pf_project = pf_mips != nullptr && pf_mips->allowed != 0u;
  uint pf_level = 0u;
  if (pf_project) {{
    uint bits = {bits};
    uint canonical = bits == 0x80000000u ? 0u : bits;
    while (pf_level < {LEVELS}u && as_type<uint>(float(pf_level)) != canonical) ++pf_level;
    bool valid = pf_level < {LEVELS}u && (pf_mips->allowed & (1u << pf_level)) != 0u;
    if (all(tid == uint3(0))) *pf_mips->report = uint2(valid ? 1u : 2u, bits);
    if (!valid) return;
  }}",
        offset / 4
    )
    .unwrap();
}
