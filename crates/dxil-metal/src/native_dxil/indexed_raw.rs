//! Optional direct compute arguments for one finite interval of indexed raw
//! SRV loads. The queue supplies only validated views, in increasing slot order.
//! The GPU evaluates each original selector at the load, including in loops.
//! Ordinary callers keep the original root and must validate the full interval.

use super::{
    bindings::Plan,
    invalid,
    ir::{Inst, Op, Shader},
    Binding, ResourceAccess, ResourceKind as Kind, Result,
};
use crate::DescriptorRangeType as Class;
use std::fmt::Write;

mod vote;
pub(super) use vote::Vote;

/// At the table pointer offset. No aligned D3D table can have this value.
pub const MARKER: u64 = 3;
pub const STARTED: u32 = 1;
pub const FAILED: u32 = 2;

/// Bits for packed views and compatible explicit nulls. A slot absent
/// from both masks must fault on use.
#[derive(Clone, Copy, Default)]
#[repr(C)]
pub struct Page {
    pub mask: u32,
    pub first: u32,
    pub nulls: u32,
}

#[derive(Clone, Copy)]
#[repr(C)]
pub struct View {
    pub address: u64,
    pub bytes: u64,
}

#[repr(C)]
pub struct Dispatch {
    pub marker: u64,
    pub root: u64,
    pub pages: u64,
    pub views: u64,
    /// Two atomic words. The first failing lane records its logical register.
    pub report: u64,
}

fn candidate(a: &ResourceAccess) -> bool {
    a.class == Class::Srv
        && a.kind == Kind::Raw
        && a.read
        && !a.write
        && !a.atomic
        && !a.sampled
        && !a.texel_load
        && !a.comparison
        && !a.zero_bias
        && a.index_value.is_some()
        && a.root_index.is_none()
        && matches!(a.binding, Binding::Table { offset, .. } if offset % 8 == 0)
        // A root range can intersect a dynamic selection in a single slot.
        // Its actual GPU operand still needs a bounds check.
        && a.count
            .is_some_and(|n| n != 0 && a.register.checked_add(n - 1).is_some())
        && a.descriptor_range(u32::MAX).is_ok()
}

fn ordinary(a: &ResourceAccess) -> bool {
    // Other operands, including textures and interlocked UAVs, keep
    // their ordinary checks. No competing argument layout is permitted.
    !matches!(
        a.kind,
        Kind::AccelerationStructure | Kind::TypedBuffer { .. }
    ) && !a.counter
        && !a.globally_coherent
        && !a.raster_ordered
        && a.mip_guard.is_none()
        && a.inactive.is_none()
}

fn same_range(a: &ResourceAccess, b: &ResourceAccess) -> bool {
    (a.space, a.register, a.binding, a.count, a.flags)
        == (b.space, b.register, b.binding, b.count, b.flags)
}

/// Recheck the shared argument shape on cache load and before recording.
/// Other selections, even of the same slots, keep their ordinary checks.
pub fn contract(rows: &[ResourceAccess]) -> Result<Option<&ResourceAccess>> {
    let mut guarded = rows.iter().filter(|a| a.guarded_raw);
    let Some(first) = guarded.next() else {
        return Ok(None);
    };
    if !candidate(first)
        || !rows.iter().all(ordinary)
        || !guarded.all(|a| candidate(a) && same_range(a, first))
    {
        return Err(invalid("inconsistent indexed raw compute contract"));
    }
    Ok(Some(first))
}

pub(super) fn derive(ir: &Shader, plan: &mut Plan) {
    // One directory per kernel. Prefer the widest interval when more than
    // one is eligible. Other intervals keep full admission.
    let Some(first) = plan
        .access
        .iter()
        .filter(|a| candidate(a))
        .max_by_key(|a| a.count)
    else {
        return;
    };
    if !plan.access.iter().all(ordinary) || !vote::supported(ir, plan) {
        return;
    }
    let selected = |a: &ResourceAccess| candidate(a) && same_range(a, first);
    for i in ir.blocks.iter().flat_map(|b| &b.code) {
        if matches!(
            i.op,
            Op::Dx {
                opcode: 80 | 122 | 123 | 222 | 244..=246,
                ..
            }
        ) {
            return;
        }
        // In particular a dimensions query through the same handle has a
        // different emitter. Never grant a guard to an unchecked use.
        for (n, v) in i.args.iter().enumerate() {
            if plan
                .handles
                .get(v)
                .is_some_and(|&row| selected(&plan.access[row]))
                && !(n == 0
                    && matches!(
                        i.op,
                        Op::Dx {
                            opcode: 68 | 139,
                            ..
                        }
                    ))
            {
                return;
            }
        }
    }
    let first = first.clone();
    for a in &mut plan.access {
        a.guarded_raw = candidate(a) && same_range(a, &first);
    }
}

pub(super) fn declaration(s: &mut String, ir: &Shader) {
    if Vote::for_shader(ir) == Some(Vote::Group) {
        s.push_str(vote::GROUP_ANY);
    }
    writeln!(s, "struct PFRawPage {{ uint mask; uint first; uint nulls; }};
struct PFRawView {{ device uint* data; ulong bytes; }};
struct PFRawDispatch {{
    ulong marker;
    constant uint* original;
    constant PFRawPage* pages;
    constant PFRawView* views;
    device atomic_uint* report;
}};
static_assert(sizeof(PFRawPage) == {} && sizeof(PFRawView) == {} && sizeof(PFRawDispatch) == {}, \"indexed raw ABI\");
inline void pf_raw_fault(constant PFRawDispatch* d, uint reg) {{
    if (d == nullptr) return;
    uint old = atomic_fetch_or_explicit(d->report, {FAILED}u, memory_order_relaxed);
    if ((old & {FAILED}u) == 0u)
        atomic_store_explicit(d->report + 1, reg, memory_order_relaxed);
}}
inline bool pf_raw_view(constant PFRawDispatch* d, uint i, thread PFRawView& view) {{
    PFRawPage page = d->pages[i >> 5];
    uint bit = 1u << (i & 31u);
    if ((page.mask & bit) != 0u) {{
        view = d->views[page.first + popcount(page.mask & (bit - 1u))];
        return true;
    }}
    if ((page.nulls & bit) == 0u) return false;
    view = PFRawView{{nullptr, 0ul}};
    return true;
}}", size_of::<Page>(), size_of::<View>(), size_of::<Dispatch>()).unwrap();
}

pub(super) fn prologue(s: &mut String, ir: &Shader, a: &ResourceAccess) {
    let Binding::Table { offset, .. } = a.binding else {
        unreachable!()
    };
    if Vote::for_shader(ir) == Some(Vote::Group) {
        s.push_str("  threadgroup atomic_uint pf_vote;\n");
    }
    writeln!(
        s,
        "  PFRawView pf_selected;
  constant uint* root = pf_arguments;
  constant uint* tag = pf_arguments + {};
  constant PFRawDispatch* pf_raw = nullptr;
  if (*reinterpret_cast<constant ulong*>(tag) == {MARKER}ul) {{
    pf_raw = reinterpret_cast<constant PFRawDispatch*>(tag);
    root = pf_raw->original;
    if (all(tid == uint3(0)))
      atomic_fetch_or_explicit(pf_raw->report, {STARTED}u, memory_order_relaxed);
  }}",
        offset / 4
    )
    .unwrap();
}

pub(super) fn selection<'a>(plan: &'a Plan, i: &Inst) -> Option<&'a ResourceAccess> {
    if !matches!(
        i.op,
        Op::Dx {
            opcode: 68 | 139,
            ..
        }
    ) {
        return None;
    }
    let a = &plan.access[*plan.handles.get(i.args.first()?)?];
    a.guarded_raw.then_some(a)
}

pub(super) fn select(s: &mut String, a: &ResourceAccess, vote: Option<Vote>) -> Result<()> {
    let slot = super::arrays::table(a, "PFBuffer")?;
    let v = a.index_value.unwrap();
    let base = a.register;
    let count = a.count.unwrap();
    // A parked lane neither evaluates the SSA selector nor forms a pointer.
    // It still votes before *any* lane can consume the result of this load.
    let active = if vote.is_some() { "if (pf_live) " } else { "" };
    let stop = vote.map_or_else(|| "denied".into(), |v| v.any("denied"));
    // A valid physical table does not prove a GPU selector is in range.
    // Check even ordinary roots (including ExecuteIndirect) before indexing.
    writeln!(
        s,
        "  {{
  bool denied = false;
  {active}{{
    uint relative = v{v} - {base}u;
    if (v{v} < {base}u || relative >= {count}u) {{
      denied = true;
    }} else if (pf_raw != nullptr && pf_raw->pages != nullptr) {{
      denied = !pf_raw_view(pf_raw, relative, pf_selected);
    }} else {{
      constant PFBuffer& slot = {slot};
      pf_selected.data = slot.data;
      pf_selected.bytes = uint(slot.meta);
    }}
    if (denied) pf_raw_fault(pf_raw, v{v});
  }}
  if ({stop}) return;
  }}"
    )
    .unwrap();
    Ok(())
}
