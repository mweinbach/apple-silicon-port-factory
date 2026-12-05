//! A captured 2D image can require a private array SRV or an exclusion
//! predicate. The original DXIL determines which proof is available.
use super::*;
use crate::{format, metal::native};
use dxil_metal::{native_dxil::ResourceAccess, DescriptorRangeType as Class};
use objc2_metal::MTLTextureType as Ty;

// Check both descriptions. Changing only the recorded Metal type must
// never disguise an original 2D descriptor as a matching array.
pub(super) fn image(s: &Snapshot, d: &Descriptor) -> bool {
    let Descriptor::Texture {
        resource,
        view,
        origin,
        ..
    } = d
    else {
        return false;
    };
    Ty(view.ty) == Ty::Type2D
        || match origin {
            Some(ViewDesc::Explicit(w)) => w[1] == 4,
            Some(ViewDesc::Default) => s
                .resources
                .get(*resource as usize)
                .is_none_or(|r| r.desc.array_size() == 1),
            None => false,
        }
}

impl Snapshot {
    /// Only a projection requires the private native table. An older
    /// inactive-only snapshot retains its checked recorded replay.
    pub fn requires_slice_projection(&self) -> Result<bool, String> {
        if !self
            .bindings
            .iter()
            .any(|b| matches!(b, Binding::Table { descriptor, .. } if image(self, descriptor)))
        {
            return Ok(false);
        }
        let slots = self.slots()?;
        if !slots.iter().zip(&self.bindings).any(|(slot, b)| {
            slot.class == Class::Srv
                && slot.psv_kind == 7
                && matches!(b, Binding::Table { descriptor, .. } if image(self, descriptor))
        }) {
            return Ok(false);
        }
        Ok(inactive::pending(self, &slots)?.is_some_and(|p| !p.projected_slices.is_empty()))
    }
}

pub(super) fn check(s: &Snapshot, d: &Descriptor, a: &ResourceAccess) -> Result<u32, String> {
    let Descriptor::Texture {
        resource,
        view,
        metadata,
        origin: Some(origin),
    } = *d
    else {
        return Err("projected slice requires its exact original 2D SRV".into());
    };
    let desc = s
        .resources
        .get(resource as usize)
        .ok_or("missing projected image")?
        .desc;
    let (raw, dxgi, lod) = match origin {
        ViewDesc::Default => (None, desc.Format, 0),
        ViewDesc::Explicit(w) => (
            Some(std::array::from_fn(|i| w[i / 4].to_le_bytes()[i % 4])),
            if w[0] == 0 { desc.Format } else { w[0] },
            w[7],
        ),
    };
    if ViewDesc::from_d3d(false, raw.as_ref()) != Some(origin)
        || Ty(view.ty) != Ty::Type2D
        || view.slices != (0, 1)
        || view.format != format::info(dxgi).mtl.0
        || view.min_lod_bits != 0
        || metadata != u64::from(lod)
        || transfer::depth_format(&desc).is_some()
        || native::slice::mapping(desc, raw.as_ref(), dxgi, view.mips) != Some(view.swizzle)
        || !matches!(a.kind, dxil_metal::native_dxil::ResourceKind::Texture2dArray { .. })
        || !native::slice::readable(a, dxgi)
    {
        return Err("projected slice differs from its fixed single-image SRV contract".into());
    }
    native::check_component(a.kind.texture_component().unwrap(), dxgi)?;
    Ok(resource)
}
