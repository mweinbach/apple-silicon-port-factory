//! A fixed image may contain a different physical write. Recheck the
//! original instructions, the actual grid and every logical relocation on
//! capture, decode and execution. No serialized flag can authorize a slot.
use super::*;
use crate::{
    format,
    metal::{native, views},
    types::resource_flags,
};
use dxil_metal::{native_dxil::DispatchUses, runtime, DescriptorRangeType as Class, RootSignature};
use std::collections::HashSet;

pub(super) fn candidate(slot: Slot, d: &Descriptor) -> bool {
    slot.fixed_texture()
        && matches!(
            d,
            Descriptor::Buffer { .. }
                | Descriptor::ZeroFixedSrv { .. }
                | Descriptor::NullBufferSrv(_)
                | Descriptor::NullOtherSrv(_)
        )
}

fn candidates<'a>(
    s: &'a Snapshot,
    slots: &'a [Slot],
) -> impl Iterator<Item = (Slot, &'a Descriptor)> {
    slots
        .iter()
        .copied()
        .zip(&s.bindings)
        .filter_map(|(slot, b)| {
            let Binding::Table { descriptor, .. } = b else {
                return None;
            };
            candidate(slot, descriptor).then_some((slot, descriptor))
        })
}

pub(super) fn needed(s: &Snapshot, slots: &[Slot]) -> bool {
    candidates(s, slots).next().is_some()
}

// Preserve the ordinary fixed-null contract for every compatible write.
// If a *positive* 2D null write has a different numeric type, store the
// same words under the conditional tag. Decoding repeats the proof.
pub(super) fn classify_nulls(
    dxil: &[u8],
    rs: &RootSignature,
    threads: [u32; 3],
    groups: [u32; 3],
    slots: &[Slot],
    bindings: &mut [Binding],
) {
    if !bindings.iter().any(|b| {
        matches!(
            b,
            Binding::Table {
                descriptor: Descriptor::NullFixedTextureSrv(_),
                ..
            }
        )
    }) {
        return;
    }
    // Without a proof leave every write under the ordinary fixed-null
    // checks. An incompatible one will then fail capture validation.
    let Ok(Some(uses)) = DispatchUses::from_dxil(dxil, rs) else {
        return;
    };
    for (&slot, b) in slots.iter().zip(bindings) {
        let Binding::Table { descriptor, .. } = b else {
            continue;
        };
        let Descriptor::NullFixedTextureSrv(words) = *descriptor else {
            continue;
        };
        if uses.unused(threads, groups).any(|(_, a)| {
            native::axis::eligible(a)
                && inactive::matches_row(slot, rs, a)
                && !native::resource_heap::compatible_null_texture(&words, a)
        }) {
            *descriptor = Descriptor::NullOtherSrv(words);
        }
    }
}

// Match the *original* D3D write to both relocated pointer fields, the
// entire physical extent and the exact metadata. Normal validation still
// checks allocation bounds, placement, texture layout and device limits.
fn typed(s: &Snapshot, d: &Descriptor) -> Result<u32, String> {
    let Descriptor::Buffer {
        resource,
        offset,
        metadata,
        texture,
        origin: Some(ViewDesc::Explicit(w)),
    } = *d
    else {
        return Err("excluded buffer needs its original typed SRV description".into());
    };
    let r = s
        .resources
        .get(resource as usize)
        .ok_or("missing excluded buffer")?;
    let fmt = format::info(w[0]);
    let first = u64::from(w[4]) | u64::from(w[5]) << 32;
    let unit = u64::from(fmt.bytes);
    let size = u64::from(w[6]) * unit;
    let mapping = if w[2] == 0 { 0x1688 } else { w[2] };
    use format::support1::{BUFFER, SHADER_LOAD};
    if !matches!(w, [_, 1, _, 0, _, _, 1..=u32::MAX, 0, 0, 0])
        || !native::valid_mapping(mapping)
        || !r.desc.is_buffer()
        || r.desc.Flags & resource_flags::DENY_SHADER_RESOURCE != 0
        || format::support(w[0]).0 & (BUFFER | SHADER_LOAD) != (BUFFER | SHADER_LOAD)
        || unit == 0
        || size > u64::from(u32::MAX)
        || first.checked_mul(unit) != Some(offset)
    {
        return Err("excluded typed buffer has an incompatible SRV description or extent".into());
    }
    let storage = || {
        runtime::SwTypedFormat::from_dxgi(w[0])
            .map(|(fmt, _)| fmt)
            .ok_or("unknown excluded typed buffer storage")
    };
    let expected = match texture {
        Some(t) => {
            if t.resource != resource
                || t.view.writable
                || t.view.offset != offset
                || t.view.elements != u64::from(w[6])
                || t.view.format != fmt.mtl.0
                || t.view.swizzle != views::swizzle(mapping, w[0])
            {
                return Err(
                    "excluded typed buffer disagrees with the original physical view".into(),
                );
            }
            if mapping == 0x1688 {
                runtime::buffer_metadata(size, 0, true)
            } else {
                runtime::buffer_metadata_mapped(size, storage()?)
            }
        }
        None => runtime::buffer_metadata_sw(size, storage()?, mapping & 0xfff),
    };
    if metadata != expected {
        return Err("excluded typed buffer disagrees with the original metadata".into());
    }
    Ok(resource)
}

pub(super) fn check(s: &Snapshot, slots: &[Slot]) -> Result<bool, String> {
    if !needed(s, slots) {
        return Ok(false);
    }
    if s.requires_indexed_replay() {
        return Err("cannot combine fixed dispatch exclusions with indexed omissions".into());
    }
    let rs = RootSignature::new_deferred(plan::signature(&s.root_signature)?);
    let proof = DispatchUses::from_dxil(&s.dxil, &rs)
        .map_err(|e| e.to_string())?
        .ok_or("missing fixed dispatch exclusion proof")?;
    let mut protected = HashSet::new();
    for (slot, d) in candidates(s, slots) {
        if !proof
            .unused(s.kernel.threads, s.groups)
            .any(|(_, a)| native::axis::eligible(a) && inactive::matches_row(slot, &rs, a))
        {
            return Err(format!(
                "dispatch can reach incompatible fixed SRV {slot:?}"
            ));
        }
        match *d {
            Descriptor::Buffer { .. } => {
                protected.insert(typed(s, d)?);
            }
            Descriptor::ZeroFixedSrv { .. } => {}
            Descriptor::NullBufferSrv(w) | Descriptor::NullOtherSrv(w) => {
                let bytes = std::array::from_fn(|i| w[i / 4].to_le_bytes()[i % 4]);
                let dimension = if matches!(d, Descriptor::NullBufferSrv(_)) {
                    w[1] == 1
                } else {
                    matches!(w[1], 5 | 8..=10) || validate::valid_null_texture(w)
                };
                if !dimension
                    || ViewDesc::from_d3d(false, Some(&bytes)) != Some(ViewDesc::Explicit(w))
                {
                    return Err("invalid excluded null SRV description".into());
                }
            }
            _ => return Err("invalid fixed dispatch exclusion".into()),
        }
    }
    if slots.iter().zip(&s.bindings).any(|(slot, b)| {
        slot.class == Class::Uav && protected.iter().any(|&id| inactive::writes(b, id))
    }) {
        return Err("a captured UAV aliases an excluded typed buffer".into());
    }
    // At preflight both images are empty. Full file validation also checks
    // their lengths, and rejects a changed allocation before publishing it.
    for id in protected {
        let r = &s.resources[id as usize];
        if r.before != r.after {
            return Err("an excluded typed buffer changed during dispatch".into());
        }
    }
    Ok(true)
}
