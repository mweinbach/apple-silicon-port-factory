//! SM 6.6 direct resource indices are absolute DWORDs. The heap length
//! belongs to the submission. Keep the source interval unbounded, even
//! for a uniform selector or a loop with a small trip count.
use super::{invalid, Binding, Class, Kind, Plan, ResourceAccess, Result, Shader, STARTED};
use std::fmt::Write;

/// Distinguish an untaken access from an executed null or live read in
/// the completion report. The second word still belongs to the first fault.
pub const LIVE_READ: u32 = 4;
pub const NULL_READ: u32 = 8;

pub(super) fn candidate(a: &ResourceAccess) -> bool {
    super::dynamic_read(a)
        && a.kind == (Kind::Texture3d { component: 9 })
        && a.binding == (Binding::Heap { index: 0 })
        && (a.space, a.register) == (u32::MAX, u32::MAX)
        && a.flags == crate::root_signature::flags::RANGE_V1_0_DEFAULT_CBV_SRV_UAV
        && a.count.is_none()
        && a.heap_lod_samplers.is_empty()
        && a.cube_samplers.is_none()
        && if a.sampled {
            a.float16_filter && a.packed_samplers.as_ref().is_some_and(|s| !s.is_empty())
        } else {
            !a.float16_filter && a.packed_samplers.is_none()
        }
}

// Ordinary typed buffers stay on their own checked path. Exclude
// inter-lane communication via UAVs. A fault can return before a store.
fn compatible(a: &ResourceAccess) -> bool {
    a.kind != Kind::AccelerationStructure
        && !a.atomic
        && !a.counter
        && !a.globally_coherent
        && !a.raster_ordered
        && !(a.class == Class::Uav && a.read)
        && a.mip_guard.is_none()
        && a.inactive.is_none()
        && a.indexed_draw.is_none()
        && !a.guarded_raw
}

pub(super) fn check(rows: &[ResourceAccess]) -> Result<()> {
    if rows
        .iter()
        .any(|a| !compatible(a) || a.guarded_texture != candidate(a))
    {
        return Err(invalid("inconsistent direct heap texture directory"));
    }
    Ok(())
}

pub(super) fn derive(ir: &Shader, plan: &mut Plan) {
    if plan.access.iter().all(compatible) && super::checked_uses(ir, plan, candidate, false, false)
    {
        for a in &mut plan.access {
            a.guarded_texture = candidate(a);
        }
    }
}

// No ordinary-root fallback and no reference to the raw heap at a
// protected site. Even a bypassed lane starts with an in-allocation slot.
pub(super) fn prologue(s: &mut String) {
    writeln!(
        s,
        "  constant PFIndexedDispatch* pf_textures = reinterpret_cast<constant PFIndexedDispatch*>(pf_arguments);
  constant uint* root = pf_textures->original;
  constant ulong* pf_texture_slot = pf_textures->views;
  if (all(tid == uint3(0)))
    atomic_fetch_or_explicit(pf_textures->report, {STARTED}u, memory_order_relaxed);"
    )
    .unwrap();
}

pub(super) fn lookup(s: &mut String, v: u32) {
    // Bound both address calculations independently of control flow.
    // A hole's rank can equal the number of packed views. Only the
    // explicit null bit permits the source operation to use slot zero.
    writeln!(
        s,
        "    bool inside = ulong(v{v}) < pf_textures->marker;
    uint slot;
    bool empty;
    bool member = pf_indexed_slot(pf_textures, inside ? v{v} : 0u, slot, empty);
    denied = !inside || !member;
    pf_texture_slot = pf_textures->views + 3ul * (denied || empty ? 0u : slot);
    if (!denied)
      atomic_fetch_or_explicit(pf_textures->report, empty ? {NULL_READ}u : {LIVE_READ}u, memory_order_relaxed);"
    )
    .unwrap();
}
