//! Check the original descriptor and the physical relocation independently.
//! Either can reveal a mismatch. Only their agreement with a single sampled
//! DXIL binding can authorize a private native view.
use super::*;
use crate::metal::native;
use dxil_metal::{native_dxil::ResourceAccess, DescriptorRangeType as Class};
use objc2_metal::MTLTextureType as Ty;

pub(super) fn mismatch(kind: u32, d: &Descriptor) -> bool {
    let Descriptor::Texture { view, origin, .. } = d else {
        return false;
    };
    let (ty, dimension) = match kind {
        5 => (Ty::TypeCubeArray, 10),
        9 => (Ty::TypeCube, 9),
        _ => return false,
    };
    Ty(view.ty) == ty || matches!(origin, Some(ViewDesc::Explicit(w)) if w[1] == dimension)
}

impl Snapshot {
    /// A one-cube array read as a cube.
    pub fn requires_cube_projection(&self) -> Result<bool, String> {
        self.projects_cube(5)
    }

    /// A cube read as an array with exactly one element.
    pub fn requires_cube_array_projection(&self) -> Result<bool, String> {
        self.projects_cube(9)
    }

    // This test can only restrict replay. Validation still checks the full
    // original source, shared slots, placement and writable aliases.
    fn projects_cube(&self, kind: u32) -> Result<bool, String> {
        let candidate = |b: &Binding| matches!(b, Binding::Table { descriptor, .. } if mismatch(kind, descriptor));
        if !self.bindings.iter().any(candidate) {
            return Ok(false);
        }
        Ok(self
            .slots()?
            .iter()
            .zip(&self.bindings)
            .any(|(slot, b)| slot.class == Class::Srv && slot.psv_kind == kind && candidate(b)))
    }
}

pub(super) fn check(
    s: &Snapshot,
    slot: Slot,
    descriptor: &Descriptor,
    row: &ResourceAccess,
) -> Result<u32, String> {
    let sampled = match slot.psv_kind {
        5 => native::cube::sampled(row),
        9 => native::cube::array_sampled(row),
        _ => false,
    };
    if slot.psv_type != 3 || slot.count != 1 || !sampled {
        return Err(format!(
            "expected a single sampled cube binding for {slot:?}"
        ));
    }
    let Descriptor::Texture {
        resource,
        view,
        metadata: 0,
        origin: Some(ViewDesc::Explicit(w)),
    } = *descriptor
    else {
        return Err("projected cube requires its exact original SRV".into());
    };
    let d = s
        .resources
        .get(resource as usize)
        .ok_or("missing cube image")?
        .desc;
    let raw = std::array::from_fn(|i| w[i / 4].to_le_bytes()[i % 4]);
    if ViewDesc::from_d3d(false, Some(&raw)) != Some(ViewDesc::Explicit(w))
        || transfer::depth_format(&d).is_some()
        || native::cube::single_view(d, w) != Some(view)
    {
        return Err("projected cube differs from its original single-cube SRV".into());
    }
    native::check_component(9, w[0])?;
    Ok(resource)
}
