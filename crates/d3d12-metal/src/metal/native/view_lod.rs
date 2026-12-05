//! A fixed array SRV used only by ordinary fragment samples can move an
//! integral resource minimum into the private sampler limits. Keep the
//! original view extent for gradients, dimensions, offsets and array layers.
//! D3D11.3 §§5.8, 7.18, 22.4.14. See native_dxil/texture/lod.metal.
use super::{
    aliases::{Aliases, Mode},
    guarded::Shared,
    record::{Check, Source},
    registry::{Generation, Pins, Registry},
    slice,
    tables::Projection,
    validate::check_component,
    views::View,
};
use crate::{format, metal::resource::ViewKey};
use dxil_metal::{
    native::NativeBindings,
    native_dxil::{Binding, ResourceAccess, ResourceKind as Kind, SamplerLod},
    runtime::DescriptorTableEntry as Slot,
    CompiledShader, DescriptorRangeType as Class, ShaderProducer, ShaderStage,
};
use objc2_metal::{MTLBuffer, MTLTextureType as Texture};
use std::sync::Arc;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(in crate::metal) struct SamplePair {
    key: u128,
    texture: Binding,
    sampler: Binding,
}

fn fixed(a: &ResourceAccess) -> bool {
    matches!(a.binding, Binding::Table { .. })
        && a.count == Some(1)
        && a.index_value.is_none()
        && a.root_index.is_none()
        && !a.nonuniform
        && !a.guarded_index()
        && a.indexed_draw.is_none()
        && a.read
        && !a.write
        && !a.atomic
        && !a.counter
        && !a.comparison
        && !a.globally_coherent
        && !a.raster_ordered
}

fn texture(a: &ResourceAccess) -> bool {
    fixed(a)
        && a.class == Class::Srv
        && matches!(a.kind, Kind::Texture2dArray { component: 9 })
        && a.sampled
        && !a.texel_load
}

fn sampler(a: &ResourceAccess) -> bool {
    fixed(a)
        && a.class == Class::Sampler
        && a.kind == Kind::Sampler
        && a.instruction_clamp == Some(false)
        && a.sampler_lod == SamplerLod::ImplicitGradient
}

impl SamplePair {
    // Inspect the full plan before any root-word narrowing. Pairing is
    // unambiguous only with one sampled texture and one sampler. The PSO
    // also checks the original module for operations omitted by these bits.
    pub(in crate::metal) fn from_fragment(ps: &CompiledShader) -> Option<Self> {
        if ps.producer != ShaderProducer::NativeDxil || ps.stage != ShaderStage::Fragment {
            return None;
        }
        let NativeBindings::Dxil(rows) = ps.native_bindings.as_ref()? else {
            return None;
        };
        let mut images = rows.iter().filter(|a| a.sampled);
        let mut states = rows.iter().filter(|a| a.class == Class::Sampler);
        let t = images.next()?;
        let s = states.next()?;
        (images.next().is_none() && states.next().is_none() && texture(t) && sampler(s)).then_some(
            Self {
                key: ps.key,
                texture: t.binding,
                sampler: s.binding,
            },
        )
    }

    fn fragment(self, c: &Check) -> bool {
        c.key == self.key
            && c.stage == ShaderStage::Fragment
            && c.producer == ShaderProducer::NativeDxil
    }

    pub(super) fn applies(self, c: &Check, binding: Binding, slot: Slot) -> bool {
        f32::from_bits(slot.metadata as u32) != 0.
            && self.fragment(c)
            && self.texture == binding
            && self.texture == c.access.binding
            && texture(&c.access)
    }

    pub(super) fn admit(
        self,
        c: &Check,
        slot: Slot,
        exact: Option<Generation>,
        live: &Registry,
        keep: &mut Pins,
        aliases: &mut Aliases,
    ) -> Result<(), String> {
        // Match every field of the ordinary texture encoding except the
        // minimum itself. Look up the full, unchanged slot and its write.
        if exact.is_none()
            || slot.gpu_va != 0
            || slot.texture_view_id == 0
            || slot.metadata >> 32 != 0
        {
            return Err("ResourceMinLODClamp requires an exact managed texture SRV".into());
        }
        let (resource, view, _) = live.view(Class::Srv, slot, exact, keep)?;
        let View::Texture {
            ty,
            dxgi,
            depth: false,
            plane_source: None,
            readable: true,
            projection_swizzle: Some(swizzle),
            mips,
            slices,
            ..
        } = *view
        else {
            return Err("ResourceMinLODClamp needs an exact readable color view".into());
        };
        if slice::compatible(c, dxgi) != Some(Projection::Array) {
            return Err("incompatible ResourceMinLODClamp sample".into());
        }
        check_component(9, dxgi)?;
        let minimum = relative_minimum(mips, f32::from_bits(slot.metadata as u32))?;
        let owner = Arc::as_ptr(resource) as usize;
        let id = keep.sampled_array(
            owner,
            slot.texture_view_id,
            ViewKey {
                format: format::info(dxgi).mtl.0,
                ty: ty.0,
                mips,
                slices,
                swizzle,
                min_lod_bits: slot.metadata as u32,
            },
        )?;
        let tables = aliases
            .tables
            .as_mut()
            .ok_or("missing private sample table")?;
        if tables.minimum.replace(minimum).is_some() {
            return Err("multiple clamped sample selections".into());
        }
        if ty == Texture::Type2D {
            tables.insert(self.texture, Projection::Array, id)?;
        }
        // Keep the original allocation and the whole subresource interval
        // in alias and placement checks, including on a projected image.
        aliases.texture(owner, mips, slices, Mode::Read);
        Ok(())
    }

    // Called under the same registry read lock after all ordinary checks,
    // including late sampler validation and ID visibility. Only this one
    // slot may use the private table. Other draws keep the guest bytes.
    pub(super) fn publish(
        self,
        minimum: u32,
        checks: &[Check],
        live: &Registry,
        keep: &mut Pins,
    ) -> Result<(usize, Shared), String> {
        let Binding::Table { offset, index } = self.sampler else {
            return Err("missing sampler binding".into());
        };
        // The replacement covers this entire root parameter. Every other
        // user, including one in another stage, would need its own proof.
        let mut states = checks.iter().filter(|c| {
            c.access.class == Class::Sampler
                || matches!(c.access.binding, Binding::Table { offset: o, .. } if o == offset)
        });
        let c = states
            .next()
            .ok_or("missing sampler for ResourceMinLODClamp")?;
        if states.next().is_some()
            || !self.fragment(c)
            || !sampler(&c.access)
            || c.access.binding != self.sampler
            || checks.iter().filter(|c| c.access.sampled).count() != 1
        {
            return Err("ResourceMinLODClamp needs an exclusive fragment sampler".into());
        }
        let Source::Table { heap, table } = &c.source else {
            return Err("missing sampler table".into());
        };
        let (selected, address, mut slot) = live
            .slots(*heap, *table, &c.access, c.required_slots, keep)?
            .next()
            .ok_or("missing sampler slot")?;
        if selected != index {
            return Err("unexpected sampler selection for ResourceMinLODClamp".into());
        }
        let fact = live.sampler(slot, Some(address))?;
        if fact.border || slot.metadata >> 32 == 0 {
            return Err(
                "ResourceMinLODClamp needs packed sampler limits without border addressing".into(),
            );
        }
        slot.metadata = raise_minimum(slot.metadata, minimum)?;
        c.access
            .check_descriptor(&slot)
            .map_err(|e| e.to_string())?;
        // slots() checked the singleton range against the bound heap.
        let count = (index as usize + 1).max(c.required_slots as usize);
        let copy = Shared::new(count * size_of::<Slot>())?;
        // Fresh, exclusive shared allocation with space through index.
        unsafe {
            copy.0
                .contents()
                .as_ptr()
                .cast::<Slot>()
                .add(index as usize)
                .write(slot)
        };
        Ok((offset as usize, copy))
    }
}

fn relative_minimum((first, count): (u32, u32), absolute: f32) -> Result<u32, &'static str> {
    if !absolute.is_finite() || absolute <= 0. || absolute.fract() != 0. {
        return Err("expected a positive integral ResourceMinLODClamp");
    }
    let relative = (absolute as u32).saturating_sub(first);
    if relative >= count || relative > 31 {
        return Err("ResourceMinLODClamp leaves no supported mip interval");
    }
    Ok(relative)
}

// The high word is authenticated against the physical sampler before this
// step. Raise only its low 12 bits (1/64 levels). The original Metal sampler
// still clamps every explicit tap. At an integer boundary no interpolation
// interval straddles the new minimum. A fractional view floor would need a
// different proof. D3D's resource clamp can override MaxLOD, but the original
// Metal sampler cannot fetch that mip in that case.
fn raise_minimum(metadata: u64, minimum: u32) -> Result<u64, &'static str> {
    let lo = (metadata >> 32) & 4095;
    let hi = (metadata >> 44) & 4095;
    let floor = lo.max(u64::from(minimum) * 64);
    if floor > hi {
        return Err("ResourceMinLODClamp exceeds physical sampler MaxLOD");
    }
    Ok((metadata & !(4095u64 << 32)) | (floor << 32))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resource_floor_precedes_mip_splitting_and_preserves_bias_and_filter() {
        let packed = 0xb87c0000_bf000000;
        assert_eq!(raise_minimum(packed, 4), Ok(0xb87c0100_bf000000));
        assert_eq!(
            raise_minimum(0xa17c0160_00000000, 4),
            Ok(0xa17c0160_00000000)
        );
        assert!(raise_minimum(0xa10ff000_00000000, 4).is_err());
        assert_eq!(relative_minimum((2, 3), 4.), Ok(2));
        assert_eq!(relative_minimum((2, 3), 1.), Ok(0));
        for value in [0., -1., 2.5, 5., f32::INFINITY, f32::NAN] {
            assert!(relative_minimum((2, 3), value).is_err());
        }
    }
}
