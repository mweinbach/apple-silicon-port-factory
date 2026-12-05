//! Either direction of a 2D/array mismatch can require a private SRV or
//! an exclusion predicate. The original DXIL determines the proof.
use super::*;
use crate::{format, metal::native};
use dxil_metal::{
    native_dxil::{ResourceAccess, ResourceKind as Kind},
    DescriptorRangeType as Class,
};
use objc2_metal::MTLTextureType as Ty;

// Check both descriptions. Changing only the recorded Metal type must
// never disguise a mismatched original descriptor as a matching one.
pub(super) fn mismatch(s: &Snapshot, kind: u32, d: &Descriptor) -> bool {
    let Descriptor::Texture {
        resource,
        view,
        origin,
        ..
    } = d
    else {
        return false;
    };
    let (ty, dimension) = match kind {
        // An original D3D 2D SRV has no FirstArraySlice. Dropping the
        // write and relabeling a selected Metal image as the input must
        // not turn a nonzero array slice into an ordinary replay.
        2 if Ty(view.ty) == Ty::Type2D && view.slices.0 != 0 => return true,
        2 => (Ty::Type2DArray, 5),
        7 => (Ty::Type2D, 4),
        _ => return false,
    };
    Ty(view.ty) == ty
        || match origin {
            Some(ViewDesc::Explicit(w)) => w[1] == dimension,
            Some(ViewDesc::Default) => s.resources.get(*resource as usize).is_none_or(|r| {
                let default_dimension = if r.desc.array_size() == 1 { 4 } else { 5 };
                r.desc.Dimension == crate::types::dim::TEXTURE2D && default_dimension == dimension
            }),
            None => false,
        }
}

impl Snapshot {
    /// A 2D descriptor read as an array with one layer.
    pub fn requires_slice_projection(&self) -> Result<bool, String> {
        self.projects_slice(7)
    }

    /// A single selected array layer read as a 2D image.
    pub fn requires_image_projection(&self) -> Result<bool, String> {
        self.projects_slice(2)
    }

    // Only an actual projection requires the private native table.
    // Inactive-only snapshots retain their checked recorded replay.
    fn projects_slice(&self, kind: u32) -> Result<bool, String> {
        if !self.bindings.iter().any(
            |b| matches!(b, Binding::Table { descriptor, .. } if mismatch(self, kind, descriptor)),
        ) {
            return Ok(false);
        }
        let slots = self.slots()?;
        if !slots.iter().zip(&self.bindings).any(|(slot, b)| {
            slot.class == Class::Srv
                && slot.psv_kind == kind
                && matches!(b, Binding::Table { descriptor, .. } if mismatch(self, kind, descriptor))
        }) {
            return Ok(false);
        }
        Ok(inactive::pending(self, &slots)?.is_some_and(|p| {
            p.projected_slices
                .iter()
                .any(|&i| slots[i].psv_kind == kind)
        }))
    }
}

pub(super) fn check(
    s: &Snapshot,
    slot: Slot,
    d: &Descriptor,
    a: &ResourceAccess,
) -> Result<u32, String> {
    let Descriptor::Texture {
        resource,
        view,
        metadata,
        origin: Some(origin),
    } = *d
    else {
        return Err("projected slice requires its exact original SRV".into());
    };
    let desc = s
        .resources
        .get(resource as usize)
        .ok_or("missing projected image")?
        .desc;
    let array = match (slot.psv_kind, a.kind, Ty(view.ty), view.slices) {
        (2, Kind::Texture2d { .. }, Ty::Type2DArray, (_, 1)) => Some(view.slices),
        (7, Kind::Texture2dArray { .. }, Ty::Type2D, (0, 1)) => None,
        _ => return Err("projected slice has incompatible source or view dimensions".into()),
    };
    let (raw, dxgi, lod) = match origin {
        ViewDesc::Default => (None, desc.Format, 0),
        ViewDesc::Explicit(w) => (
            Some(std::array::from_fn(|i| w[i / 4].to_le_bytes()[i % 4])),
            if w[0] == 0 { desc.Format } else { w[0] },
            w[if array.is_some() { 9 } else { 7 }],
        ),
    };
    if ViewDesc::from_d3d(false, raw.as_ref()) != Some(origin)
        || view.format != format::info(dxgi).mtl.0
        || view.min_lod_bits != 0
        || metadata != u64::from(lod)
        || transfer::depth_format(&desc).is_some()
        || native::slice::color_mapping(desc, raw.as_ref(), dxgi, view.mips, array, 0)
            != Some(view.swizzle)
        || !native::slice::readable(a, dxgi)
    {
        return Err("projected slice differs from its fixed single-image SRV contract".into());
    }
    native::check_component(a.kind.texture_component().unwrap(), dxgi)?;
    Ok(resource)
}
