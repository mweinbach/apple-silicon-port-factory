//! A ray record may be written by earlier GPU work. Validate and pin complete
//! SBT ranges here. For dynamic local addresses also publish the live buffer
//! and unambiguous view facts that the kernel may follow, without reading any
//! mutable SBT or descriptor bytes on the CPU.
use super::{heap_kind, Class, Pins, Registry, View};
use crate::{metal::binding::UploadRing, rt::native::DispatchCheck};
use crate::types::resource_flags;
use dxil_metal::native_dxil::ray::abi::{buffer_permission, view_tag, Admission};
use std::sync::Mutex;

/// The common queue already holds the registry read lock. Exclude ambiguous
/// and overlapping placed allocations. A local reference to one fails at use.
/// Root addresses have no heap, so all eligible buffers are potential targets.
fn directory(
    live: &Registry,
    keep: &mut Pins,
    ring: &Mutex<UploadRing>,
) -> Result<(u64, u32, u32), String> {
    let mut rows = Vec::<[u64; 3]>::new();
    for (&base, entries) in &live.buffers {
        let [(len, owner)] = entries.as_slice() else {
            continue;
        };
        if owner.pin(keep).is_ok() {
            let mut permissions = 0;
            if owner.flags & resource_flags::DENY_SHADER_RESOURCE == 0 {
                permissions |= buffer_permission(Class::Srv);
            }
            if owner.flags & resource_flags::ALLOW_UNORDERED_ACCESS != 0 {
                permissions |= buffer_permission(Class::Uav);
            }
            rows.push([base, *len, permissions]);
        }
    }
    let n = rows.len();
    for (&(class, slot), records) in &live.views {
        // The GPU directory has no CPU slot identity. Only an unambiguous
        // encoding can be published here, even for bridge-owned heaps.
        let Some(p) = records.unique() else { continue };
        let super::Fact::View(view) = &p.fact else { continue };
        let owner = &p.owner;
        if !matches!(class, Class::Srv | Class::Uav)
            || slot.texture_view_id != 0
            || slot.metadata > u64::from(u32::MAX)
        {
            continue;
        }
        let stride = match view {
            Ok(View::Raw) => 0,
            Ok(View::Structured(s)) => *s,
            _ => continue,
        };
        // Only a live unaliased backing can contribute both a range and
        // matching view. GPU code also checks the entire interval.
        if owner.pin(keep).is_ok() {
            rows.push([slot.gpu_va, slot.metadata, view_tag(class, stride)]);
        }
    }
    rows[n..].sort_unstable();
    let buffers = n.try_into().map_err(|_| "too many native ray buffers")?;
    let views = (rows.len() - n)
        .try_into()
        .map_err(|_| "too many native ray views")?;
    if rows.is_empty() {
        return Ok((0, 0, 0));
    }
    let bytes = size_of_val(rows.as_slice());
    let (va, ptr) = ring.lock().unwrap().alloc(bytes, align_of::<u64>())?;
    if ptr.is_null() {
        return Err("native ray directory requires mapped storage".into());
    }
    // SAFETY: both regions cover the requested size. The arrays have no
    // padding and the new ring allocation is distinct from the Vec.
    unsafe { ptr.copy_from_nonoverlapping(rows.as_ptr().cast(), bytes) };
    Ok((va, buffers, views))
}

pub(in crate::metal::native) fn admit_rays(
    checks: &[DispatchCheck],
    live: &Registry,
    keep: &mut Pins,
    ring: &Mutex<UploadRing>,
) -> Result<(), String> {
    let mut shared = None;
    for check in checks {
        let d = &check.desc;
        for (name, va, bytes) in [
            (
                "ray generation",
                d.RayGenerationShaderRecord.StartAddress,
                d.RayGenerationShaderRecord.SizeInBytes,
            ),
            (
                "miss",
                d.MissShaderTable.StartAddress,
                d.MissShaderTable.SizeInBytes,
            ),
            (
                "hit group",
                d.HitGroupTable.StartAddress,
                d.HitGroupTable.SizeInBytes,
            ),
            (
                "callable",
                d.CallableShaderTable.StartAddress,
                d.CallableShaderTable.SizeInBytes,
            ),
        ] {
            if bytes != 0 {
                live.buffer(va, bytes, keep)
                    .map_err(|e| format!("native {name} shader table: {e}"))?;
            }
        }
        let mut a = Admission {
            ready: 1,
            ..Default::default()
        };
        if check.local_addresses {
            let (permits, buffers, views) = match shared {
                Some(t) => t,
                None => *shared.insert(directory(live, keep, ring)?),
            };
            a.permits = permits;
            a.buffers = buffers;
            a.views = views;
        }
        // Unbounded global ranges also need the physical end on the GPU.
        let bound = check.heaps.0[0];
        if bound.base != 0 {
            let h = live.bound_heap(bound, heap_kind::CBV_SRV_UAV)?;
            h.owner.pin(keep)?;
            a.heap_slots = h.count.into();
        }
        check.publish(a)?;
    }
    Ok(())
}
