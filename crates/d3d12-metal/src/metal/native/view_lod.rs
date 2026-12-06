//! Linked samples read each image minimum at the operation. A legacy
//! exclusive pair can raise its private sampler minimum. Both retain the
//! original extent for gradients, offsets and dimension queries.
//! D3D11.3 §§5.8, 7.18, 22.4.14. See native_dxil/texture/lod.metal.
use super::{
    aliases::{Aliases, Mode},
    record::{Check, Source},
    registry::{Generation, Pins, Registry},
    slice,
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
use objc2_metal::MTLTextureType as Texture;
use std::{collections::BTreeMap, sync::Arc};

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
        && a.heap_lod_samplers.is_empty()
        && a.class == Class::Srv
        && matches!(
            a.kind,
            Kind::Texture2d { component: 9 } | Kind::Texture2dArray { component: 9 }
        )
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

// Every native DXIL direct-heap encoding stores all three access bits.
// For a color SRV, texture::verify sets read for GetDimensions, additionally
// texel_load for Load, and sampled for every sample, comparison or gather.
// Uses accumulate per handle. Only the first operation can produce this
// exact read contract. Keep it exhaustive when adding new consumers.
//
// D3D11.3 §22.4.14 keeps the view's mip count. For clamped-off levels
// returning the original dimensions is permitted. The emitted query reads
// just that unchanged Metal view. It needs no sampler and proves nothing
// about any other selection, even one resolving to the same slot.
pub(super) fn heap_dimensions(shader: &CompiledShader, a: &ResourceAccess) -> bool {
    use dxil_metal::root_signature::flags::RANGE_V1_0_DEFAULT_CBV_SRV_UAV;
    shader.producer == ShaderProducer::NativeDxil
        && shader.stage == ShaderStage::Fragment
        && shader.reflection.stage == ShaderStage::Fragment
        && matches!(
            a,
            ResourceAccess {
                class: Class::Srv,
                space: u32::MAX,
                register: u32::MAX,
                kind: Kind::Texture2d { component: 9 } | Kind::Texture2dArray { component: 9 },
                binding: Binding::Heap { .. },
                count: Some(1..),
                index_value: _,
                root_index: _,
                flags: RANGE_V1_0_DEFAULT_CBV_SRV_UAV,
                nonuniform: false,
                read: true,
                sampled: false,
                texel_load: false,
                write: false,
                atomic: false,
                counter: false,
                globally_coherent: false,
                raster_ordered: false,
                comparison: false,
                zero_bias: false,
                sampler_lod: SamplerLod::Unknown,
                instruction_clamp: None,
                mip_guard: None,
                inactive: None,
                guarded_raw: false,
                guarded_texture: false,
                indexed_draw: None,
                heap_lod_samplers,
                fractional_lod: false,
                cube_samplers: None,
                packed_samplers: None,
                float16_filter: false,
            } if heap_lod_samplers.is_empty()
        )
        && shader.reflection.info.fragment_summary().is_some()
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

    pub(super) fn applies(self, c: &Check, binding: Binding) -> bool {
        self.fragment(c)
            && self.texture == binding
            && self.texture == c.access.binding
            && texture(&c.access)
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
    ) -> Result<(usize, u64), String> {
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
        let fact = c.sampler_fact(live, slot, Some(address))?;
        check_limits(fact, slot, minimum as f32)?;
        slot.metadata = raise_minimum(slot.metadata, minimum);
        c.access
            .check_descriptor(&slot)
            .map_err(|e| e.to_string())?;
        // slots() checked the singleton range against the bound heap.
        let count = (index as usize + 1).max(c.required_slots as usize);
        let copy = keep.tables.reserve(count)?;
        // Fresh, exclusive shared range with space through index.
        unsafe {
            copy.ptr(index as usize * size_of::<Slot>(), size_of::<Slot>())?
                .cast::<Slot>()
                .write(slot)
        };
        Ok((offset as usize, copy.address()))
    }
}

// Match every field of the ordinary texture encoding except the minimum
// itself. Look up the full, unchanged slot and its final managed write.
fn clamped_view(
    requested: Texture,
    slot: Slot,
    exact: Option<Generation>,
    live: &Registry,
    keep: &mut Pins,
) -> Result<(usize, u32, ViewKey, u64), String> {
    if exact.is_none() || slot.gpu_va != 0 || slot.texture_view_id == 0 {
        return Err("ResourceMinLODClamp requires an exact managed texture SRV".into());
    }
    let (resource, view, _) = live.view(Class::Srv, slot, exact, keep)?;
    let View::Texture {
        ty,
        dxgi,
        depth: false,
        plane_source: None,
        readable: true,
        projection_swizzle,
        first_slice_swizzle,
        mips,
        slices,
        ..
    } = *view
    else {
        return Err("ResourceMinLODClamp requires a readable color SRV".into());
    };
    // This is the final managed publication. The CPU descriptor may have
    // been copied or rebound before admission. An array-backed 2D view
    // must use that exact Metal object and cannot become an array again.
    let direct = (requested == Texture::Type2D && ty == requested && slices == (0, 1))
        .then_some(first_slice_swizzle)
        .flatten();
    let Some(swizzle) = projection_swizzle.or(direct) else {
        return Err(format!(
            "ResourceMinLODClamp needs an exact readable color view \
             (minimum={:?}, id={:#x}, publication={exact:?}, view={view:?})",
            f32::from_bits(slot.metadata as u32),
            slot.texture_view_id,
        ));
    };
    let marker = crate::metal::views::packed_metadata(format::info(dxgi).mtl, ty, swizzle, true);
    if slot.metadata >> 32 != 0 && slot.metadata >> 32 != marker >> 32 {
        return Err("ResourceMinLODClamp texture marker disagrees with the live view".into());
    }
    let key = ViewKey {
        format: format::info(dxgi).mtl.0,
        ty: ty.0,
        mips,
        slices,
        swizzle,
        min_lod_bits: slot.metadata as u32,
    };
    Ok((Arc::as_ptr(resource) as usize, dxgi, key, marker))
}

// Only the greatest required floor matters when checking a sampler's
// reach. The shader applies the individual image minimum at each sample.
#[derive(Default)]
pub(super) struct Limits(BTreeMap<(u128, ShaderStage, usize), f32>);

// The caller verified a query-only heap row, a positive list of sampler
// links or the legacy exclusive pair. Only the last edits a sampler table.
pub(super) fn admit(
    c: &Check,
    slot: Slot,
    filter_slot: Slot,
    exact: Option<Generation>,
    live: &Registry,
    keep: &mut Pins,
    aliases: &mut Aliases,
    origin: super::aliases::Origin,
) -> Result<(), String> {
    let requested = match c.access.kind {
        Kind::Texture2d { component: 9 } => Texture::Type2D,
        Kind::Texture2dArray { component: 9 } => Texture::Type2DArray,
        _ => return Err("invalid resource minimum type".into()),
    };
    let (owner, dxgi, view, marker) = clamped_view(requested, slot, exact, live, keep)?;
    aliases
        .packed_filter
        .policy(c)?
        .check_view(dxgi, filter_slot, view.mips.1, marker)?;
    let absolute = f32::from_bits(view.min_lod_bits);
    let minimum = relative_minimum(view.mips, absolute)?;
    // A query only reads the original dimensions. Every sampled use,
    // even one sharing that slot, must prove its own mip split. Old
    // linked libraries folded the floor into a physical tap endpoint.
    if !c.heap_dimensions {
        if absolute.fract() != 0. && !c.access.fractional_lod {
            return Err("fractional ResourceMinLODClamp requires a rebuilt native library".into());
        }
        // Apple9 can flush a subnormal before the minification test.
        // Even point mip selection can then use the wrong spatial filter.
        if absolute.is_subnormal() {
            return Err("sampled subnormal ResourceMinLODClamp is unsupported".into());
        }
    }
    check_component(9, dxgi)?;
    match c.access.binding {
        Binding::Heap { .. } => {
            // The absolute floor is already relative to a mip-zero view.
            // Neither a sibling nor private metadata can replace this heap.
            if view.mips.0 != 0
                || view.ty != requested.0
                || format::support(dxgi).0 & format::support1::SHADER_SAMPLE == 0
            {
                return Err(
                    "direct heap ResourceMinLODClamp requires a matching sampleable mip-zero view"
                        .into(),
                );
            }
            if keep.sampled_view(owner, slot.texture_view_id, view, requested)?
                != slot.texture_view_id
            {
                return Err("direct heap sample cannot change the published texture ID".into());
            }
        }
        binding @ Binding::Table { .. } => {
            // Keep all fixed-reader and format checks. Only an actual
            // type change needs this stage's single-slice permission.
            if !slice::readable(&c.access, dxgi) {
                return Err("incompatible ResourceMinLODClamp sample".into());
            }
            let projection = (view.ty != requested.0)
                .then(|| {
                    slice::clamped_projection(c).ok_or("incompatible ResourceMinLODClamp sample")
                })
                .transpose()?;
            let id = keep.sampled_view(owner, slot.texture_view_id, view, requested)?;
            let legacy = c.access.heap_lod_samplers.is_empty();
            if legacy || view.mips.0 != 0 || projection.is_some() {
                let tables = aliases
                    .tables
                    .as_mut()
                    .ok_or("missing private sample table")?;
                if legacy {
                    // The exclusive pair is integral only, checked above.
                    if tables.legacy_minimum.replace(minimum as u32).is_some() {
                        return Err("multiple clamped sample selections".into());
                    }
                } else if view.mips.0 != 0 {
                    tables.relative_minimum(binding, minimum)?;
                }
                if let Some(projection) = projection {
                    tables.insert(binding, projection, id)?;
                }
            }
        }
        _ => return Err("resource minimum requires an image descriptor".into()),
    }
    // A checked packed pair reads integer mip levels. It can apply the
    // resource floor even above the hardware sampler maximum (§5.8).
    // Keep checking that sampler against every hardware-filtered sibling.
    if filter_slot.metadata >> 32 == 0 || (dxgi != 26 && !c.access.float16_filter) {
        for &row in &c.access.heap_lod_samplers {
            let floor = aliases
                .view_lod
                .0
                .entry((c.key, c.stage, row as usize))
                .or_default();
            *floor = (*floor).max(minimum);
        }
    }
    // Retain the entire original interval for placement and alias checks.
    aliases.texture_from(owner, view.mips, view.slices, Mode::Read, origin);
    Ok(())
}

impl Limits {
    // Every sampler has already passed ordinary live validation, including
    // ID visibility and the physical description. Resolve the same final
    // ranges under the same lock. Never infer a selector from CBV contents.
    pub(super) fn check(
        &self,
        checks: &[Check],
        tables: Option<&super::tables::Selection>,
        live: &Registry,
        keep: &mut Pins,
    ) -> Result<(), String> {
        for (&(key, stage, row), &minimum) in &self.0 {
            let mut selected = checks.iter().filter(|c| {
                c.stage == stage
                    && c.producer == ShaderProducer::NativeDxil
                    && c.key == key
                    && c.row == row
            });
            let c = selected.next().ok_or("missing resource minimum sampler")?;
            if selected.next().is_some() || c.access.kind != Kind::Sampler {
                return Err("ambiguous resource minimum sampler".into());
            }
            // Check reach without changing the sampler. Another image,
            // cube or stage can use it with completely different limits.
            let check = |binding, slot, address| -> Result<(), String> {
                let fact = c.sampler_fact(live, slot, address)?;
                let selected = match tables {
                    Some(t) => t.filter_slot(binding, slot)?,
                    None => slot,
                };
                check_limits(fact, selected, minimum)
            };
            match c.source {
                Source::Static(ref saved) => {
                    check(c.access.binding, saved.entry, None).map_err(|e| c.diagnostic(e))?;
                }
                Source::Table { heap, table } => {
                    for (index, address, slot) in
                        live.slots(heap, table, &c.access, c.required_slots, keep)?
                    {
                        let binding = match c.access.binding {
                            Binding::Table { offset, .. } => Binding::Table { offset, index },
                            b => b,
                        };
                        check(binding, slot, Some(address))
                            .map_err(|e| c.diagnostic(format!("sampler slot {index}: {e}")))?;
                    }
                }
                Source::Root(_) => return Err("expected a sampler slot".into()),
            }
        }
        Ok(())
    }
}

fn check_limits(fact: super::views::SamplerFact, slot: Slot, minimum: f32) -> Result<(), String> {
    if fact.border
        || slot.metadata >> 32 == 0
        || dxil_metal::native_dxil::sampler::exact((slot.metadata >> 32) as u32)
    {
        return Err(
            "ResourceMinLODClamp needs packed sampler limits without border addressing".into(),
        );
    }
    // Only the sampler is on a 1/64 grid. Compare the unrounded image
    // bound. Even one float step beyond MaxLOD is unreachable here.
    let hi = ((slot.metadata >> 44) & 4095) as f32 / 64.;
    if minimum > hi {
        return Err("ResourceMinLODClamp exceeds physical sampler MaxLOD".into());
    }
    Ok(())
}

fn relative_minimum((first, count): (u32, u32), absolute: f32) -> Result<f32, &'static str> {
    if !absolute.is_finite() || absolute <= 0. {
        return Err("nonzero texture ResourceMinLODClamp must be positive and finite");
    }
    // D3D11.3 §5.8.5. Even a fraction past the last level makes the
    // interval empty, with format-dependent out-of-bounds behavior.
    let relative = (absolute - first as f32).max(0.);
    if count == 0 || relative > (count - 1).min(31) as f32 {
        return Err("ResourceMinLODClamp leaves no supported mip interval");
    }
    Ok(relative)
}

// Exclusive legacy pair only. Reach has already been checked. An integer
// boundary cannot cut a physical interpolation interval.
fn raise_minimum(metadata: u64, minimum: u32) -> u64 {
    let lo = (metadata >> 32) & 4095;
    let floor = lo.max(u64::from(minimum) * 64);
    (metadata & !(4095u64 << 32)) | (floor << 32)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn legacy_integral_floor_preserves_bias_and_filter() {
        let packed = 0xb87c0000_bf000000;
        assert_eq!(raise_minimum(packed, 4), 0xb87c0100_bf000000);
        assert_eq!(raise_minimum(0xa17c0160_00000000, 4), 0xa17c0160_00000000);
    }

    #[test]
    fn keep_the_float_through_the_last_visible_level() {
        assert_eq!(relative_minimum((2, 3), 4.), Ok(2.));
        assert_eq!(relative_minimum((2, 3), 1.5), Ok(0.));
        assert_eq!(relative_minimum((2, 3), 2.25), Ok(0.25));
        assert_eq!(relative_minimum((2, 3), 2f32.next_up()), Ok(2f32.powi(-22)));
        assert!(relative_minimum((2, 0), 2.).is_err());
        assert!(relative_minimum((0, 1), 0.01).is_err());
        for value in [0., -1., 4f32.next_up(), 5., f32::INFINITY, f32::NAN] {
            assert!(relative_minimum((2, 3), value).is_err());
        }
    }
}
