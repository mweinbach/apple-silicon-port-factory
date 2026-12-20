//! Capture checks the graph before adding any GPU commands. File and public
//! runner callers repeat these checks before allocating or binding resources.

use super::*;
use crate::{
    format,
    metal::{cmdlist::metal_pixel_format_view_compatible, m41::ForwardProgressUsage, resource},
};
use dxil_metal::{
    dxbc::Container, runtime, DescriptorRangeType as Class, RootParameterLayoutKind as P, RootSignature,
};
use objc2_metal::{MTLPixelFormat, MTLTextureType};
use std::collections::{HashMap, HashSet};

fn valid_swizzle(swizzle: u32) -> bool {
    swizzle.to_le_bytes().iter().all(|&c| c <= 5)
}

// A mapped hardware SRV carries its underlying format for out-of-range
// channel defaults. BGRX and BGRA share a Metal format and have different
// defaults. Never pick one by reverse lookup alone.
fn tagged_metadata(
    class: Class,
    pixel: MTLPixelFormat,
    origin: Option<ViewDesc>,
    size: u64,
    meta: u64,
) -> bool {
    let prefix = ((meta >> 32) & 0xff) as u32;
    format::TABLE
        .iter()
        .filter(|f| {
            f.mtl == pixel && !matches!(origin, Some(ViewDesc::Explicit(words)) if words[0] != f.dxgi)
        })
        .any(|f| match class {
            Class::Srv => runtime::SwTypedFormat::from_dxgi(f.dxgi).is_some_and(|(fmt, _)| {
                fmt != runtime::SwTypedFormat::Native
                    && meta == runtime::buffer_metadata_mapped_with_prefix(size, fmt, prefix)
            }),
            Class::Uav => {
                matches!(f.dxgi, 42 | 43)
                    && meta == runtime::buffer_metadata_word_uav_with_prefix(size, f.dxgi == 43, prefix)
            }
            _ => false,
        })
}

fn check_texture(d: ResourceDesc, v: ViewKey, metadata: u64, slot: Slot, proved: bool) -> Result<(), String> {
    let line = matches!(slot.psv_kind, 1 | 6);
    let ty = match slot.psv_kind {
        1 | 2 => MTLTextureType::Type2D,
        4 => MTLTextureType::Type3D,
        5 => MTLTextureType::TypeCube,
        6 | 7 => MTLTextureType::Type2DArray,
        9 => MTLTextureType::TypeCubeArray,
        _ => return Err("expected a buffer or sampler, found a texture".into()),
    };
    // A proved exclusion or projection may differ. Still validate
    // the physical dimension, format and complete subresource range.
    let ty = if proved && !line { MTLTextureType(v.ty) } else { ty };
    let fits = |(start, n): (u32, u32), size| n > 0 && start.checked_add(n).is_some_and(|end| end <= size);
    let fmt = MTLPixelFormat(v.format);
    let info = format::typed_for_mtl(fmt).ok_or("unknown view pixel format")?;
    let format_ok = if let Some(storage) = transfer::depth_format(&d) {
        slot.class == Class::Srv
            && matches!(ty, MTLTextureType::Type2D | MTLTextureType::Type2DArray)
            && ((fmt == storage && v.swizzle == resource::SWIZZLE_IDENTITY)
                || (fmt == storage
                    && crate::metal::views::mapped_depth_format(storage, ty).is_some()
                    && v.swizzle == crate::metal::views::DEPTH_SRV_SWIZZLE)
                || (storage == MTLPixelFormat::Depth32Float_Stencil8 && fmt == MTLPixelFormat::X32_Stencil8))
    } else if let Some(compatible) = crate::metal::views::decoded_rgb_cast(d.Format, info.dxgi) {
        slot.class == Class::Srv && compatible
    } else {
        !info.is_depth_stencil()
            && metal_pixel_format_view_compatible(format::resource_format(d.Format, false), fmt)
    };
    // A one-row 2D allocation is physically indistinguishable on Metal.
    // Only accept the actual D3D line, with its original array shape.
    let dimension = if line {
        if d.Height != 1 || (slot.psv_kind == 1 && d.array_size() != 1) {
            return Err("invalid 1D texture extent or array".into());
        }
        crate::types::dim::TEXTURE1D
    } else if ty == MTLTextureType::Type3D {
        crate::types::dim::TEXTURE3D
    } else {
        crate::types::dim::TEXTURE2D
    };
    // Cube views select faces in a square 2D array. Metal takes a face
    // interval for both kinds, including six faces per array element.
    let cube = ty == MTLTextureType::TypeCube || ty == MTLTextureType::TypeCubeArray;
    if d.Dimension != dimension
        || v.ty != ty.0
        || (ty == MTLTextureType::Type2D && v.slices.1 != 1)
        || (cube && (d.Width != u64::from(d.Height) || !v.slices.1.is_multiple_of(6)))
        || (ty == MTLTextureType::TypeCube && v.slices.1 != 6)
        || !fits(v.mips, d.mip_levels())
        || !fits(v.slices, d.array_size())
        || !format_ok
        || !valid_swizzle(v.swizzle)
        || metadata >> 32 != 0
        || !f32::from_bits(metadata as u32).is_finite()
        || (slot.class == Class::Uav
            && (info.is_bc()
                || v.swizzle != resource::SWIZZLE_IDENTITY
                || d.Flags & crate::types::resource_flags::ALLOW_UNORDERED_ACCESS == 0))
    {
        return Err(format!("invalid or unsupported texture view {v:?}"));
    }
    if v.min_lod_bits != 0 {
        return Err("hardware min-LOD views cannot be reproduced on every replay device".into());
    }
    Ok(())
}

// A null still needs a possible single-plane Texture2D description.
// A full chain at D3D's maximum 2D extent has fifteen levels.
pub(super) fn valid_null_texture(words: [u32; 10]) -> bool {
    let [fmt, 4, 0x1688, 0, first, levels, 0, clamp, 0, 0] = words else {
        return false;
    };
    let info = format::info(fmt);
    first < 15
        && (levels == u32::MAX || (1..=15 - first).contains(&levels))
        && f32::from_bits(clamp) == 0.0
        && info.mtl != MTLPixelFormat::Invalid
        && !crate::format_ext::is_typeless(fmt)
        && !info.is_depth_stencil()
        && info.planes == 1
}

struct Resources<'a> {
    images: &'a [ResourceImage],
    used: HashSet<u32>,
}

impl Resources<'_> {
    fn get(&mut self, id: u32) -> Result<ResourceDesc, String> {
        self.used.insert(id);
        self.images.get(id as usize).map(|r| r.desc).ok_or_else(|| format!("missing resource {id}"))
    }

    fn buffer(&mut self, id: u32, offset: u64, len: u64) -> Result<(), String> {
        let d = self.get(id)?;
        if !d.is_buffer() || len == 0 || offset.checked_add(len).is_none_or(|end| end > d.Width) {
            return Err(format!("empty or out-of-range buffer binding on resource {id}"));
        }
        Ok(())
    }

    fn descriptor(&mut self, slot: Slot, d: &Descriptor, proved: bool) -> Result<(), String> {
        // axis::check already proved each such relocation unreachable.
        // Still check the original buffer's physical ABI below.
        let excluded = axis::candidate(slot, d);
        let (id, offset, meta, texture, origin) = match *d {
            Descriptor::ZeroFixedSrv { .. } | Descriptor::NullOtherSrv(_)
            | Descriptor::NullBufferSrv(_) if excluded => return Ok(()),
            Descriptor::Sampler(_) if slot.class == Class::Sampler => return Ok(()),
            Descriptor::OmittedTextures(_) | Descriptor::UnwrittenTexture if slot.texture_array() => {
                return Ok(())
            }
            Descriptor::NullTextureSrv(words) if slot.texture_array() && valid_null_texture(words) => {
                return Ok(())
            }
            Descriptor::NullFixedTextureSrv(words) if slot.fixed_texture() && valid_null_texture(words) => {
                return Ok(())
            }
            // The original DXIL and canonical D3D description are checked
            // together below, even if no other descriptor needs projection.
            Descriptor::NullTextureUav(_) if slot.array_uav() => return Ok(()),
            Descriptor::UnwrittenRaw
                if slot.class == Class::Srv && slot.psv_type == 4 && slot.psv_kind == 11
                    && slot.count > 1 => return Ok(()),
            // Only the raw buffer load path can consume these explicit nulls.
            // Require BUFFER, identity mapping, canonical padding and either
            // R32_TYPELESS/RAW or UNKNOWN with a four-byte structured stride.
            Descriptor::NullBufferSrv([fmt, 1, 0 | 0x1688, 0, _, _, _, stride, flags, 0])
                if slot.class == Class::Srv && slot.psv_type == 4 && slot.psv_kind == 11
                    && matches!((fmt, stride, flags), (39, 0, 1) | (0, 4, 0)) => return Ok(()),
            Descriptor::Texture { resource, view, metadata, .. } => {
                return check_texture(self.get(resource)?, view, metadata, slot, proved)
            }
            Descriptor::Buffer { resource, offset, metadata, texture, origin }
                if matches!(slot.psv_kind, 10..=13) || excluded =>
            {
                (resource, offset, metadata, texture, origin)
            }
            _ => return Err("wrong descriptor kind".into()),
        };
        let size = meta & u32::MAX as u64;
        self.buffer(id, offset, size)?;
        let typed = slot.psv_kind == 10 || excluded;
        let counter = slot.psv_type == 9;
        let element = (meta >> 32) & 255;
        let sw = (meta >> runtime::SW_FORMAT_OFFSET) & runtime::SW_FORMAT_MASK;
        if sw != 0 {
            let mapping = ((meta >> runtime::SWIZZLE_OFFSET) & runtime::SWIZZLE_MASK) as u32;
            let (fmt, bpe) = format::TABLE
                .iter()
                .filter_map(|f| runtime::SwTypedFormat::from_dxgi(f.dxgi))
                .find(|(f, _)| *f as u64 == sw)
                .ok_or("unknown software typed-buffer format")?;
            if !typed
                || texture.is_some()
                || !size.is_multiple_of(bpe)
                || (0..4).any(|i| ((mapping >> (3 * i)) & 7) > 5)
                || meta != runtime::buffer_metadata_sw(size, fmt, mapping)
            {
                return Err("inconsistent software typed-buffer metadata".into());
            }
            return Ok(());
        }
        let ordinary = meta == runtime::buffer_metadata(size, element as u32, typed);
        let tagged = || {
            typed
                && texture.is_some_and(|t| {
                    tagged_metadata(slot.class, MTLPixelFormat(t.view.format), origin, size, meta)
                })
        };
        if (!ordinary && !tagged()) || texture.is_some() != (typed || counter) {
            return Err("inconsistent typed buffer or UAV counter metadata".into());
        }
        let Some(t) = texture else {
            return if element == 0 { Ok(()) } else { Err("unexpected buffer element offset".into()) };
        };
        let v = t.view;
        let fmt = MTLPixelFormat(v.format);
        let bpe = resource::texture_buffer_bpe(fmt);
        let len = v.elements.checked_mul(bpe).ok_or("buffer texture length overflow")?;
        self.buffer(t.resource, v.offset, len)?;
        let prefix_bytes = element.checked_mul(bpe).ok_or("buffer texture prefix overflow")?;
        if v.elements <= element
            || v.elements > resource::MAX_TEXTURE_BUFFER_WIDTH
            || !valid_swizzle(v.swizzle)
            || !v.offset.is_multiple_of(bpe)
            || v.writable != (slot.class == Class::Uav)
            || (v.writable && v.swizzle != resource::SWIZZLE_IDENTITY)
            || (typed
                && (t.resource != id
                    || v.offset.checked_add(prefix_bytes) != Some(offset)
                    || len.checked_sub(prefix_bytes) != Some(size)))
            || (counter && (fmt != MTLPixelFormat::R32Uint || v.elements != element + 1))
        {
            return Err("invalid native buffer texture or counter view".into());
        }
        Ok(())
    }
}

impl Snapshot {
    fn check_resources(&self) -> Result<(), String> {
        let mut bytes = 0;
        let mut placed = Vec::new();
        for r in &self.resources {
            bytes += 2 * transfer::Footprint::new(&r.desc)?.staging_size;
            if bytes > MAX_STAGING {
                return Err(format!("images exceed {MAX_STAGING} byte staging budget"));
            }
            if let Some(p) = r.placement {
                if p.start >= p.end || (r.desc.is_buffer() && p.end - p.start < r.desc.Width) {
                    return Err("invalid placed resource extent".into());
                }
                placed.push((p.heap, p.start, p.end));
            }
        }
        placed.sort_unstable();
        if placed.windows(2).any(|p| p[0].0 == p[1].0 && p[0].2 > p[1].1) {
            return Err("overlapping placed allocations cannot be restored independently".into());
        }
        Ok(())
    }

    fn check_root(&self) -> Result<(), String> {
        let rs = RootSignature::new_deferred(plan::signature(&self.root_signature)?);
        let id = &self.identity;
        let recipe = crate::metal::pso_manifest::compute_recipe_key(&rs, &self.dxil, id.pin_tg, id.immutable);
        if recipe != id.recipe {
            return Err(format!("portable recipe mismatch, computed {recipe:032x}"));
        }
        let layout = rs.layout();
        if self.root.len() != layout.size.max(8) as usize {
            return Err("wrong top-level argument length".into());
        }
        let mut constants = vec![0; self.root.len()];
        for p in &layout.parameters {
            if matches!(p.kind, P::Constants { .. }) {
                let range = p.offset as usize..(p.offset + p.size) as usize;
                constants[range.clone()].copy_from_slice(&self.root[range]);
            }
        }
        if self.root != constants {
            return Err("unrelocated pointer or nonzero padding in root image".into());
        }
        Ok(())
    }

    pub(super) fn validate_metadata(&self) -> Result<(Option<inactive::Pending>, bool), String> {
        self.kernel.validate()?;
        if self.groups.iter().any(|&n| n == 0 || n > 65535) {
            return Err(format!("invalid direct group counts {:?}", self.groups));
        }
        let sched = self.identity.scheduling;
        if self.identity.device.is_empty()
            || (sched.optimize_for_persistent_kernel
                && sched.forward_progress == Some(ForwardProgressUsage::Weak))
        {
            return Err("missing device or inconsistent scheduling settings".into());
        }
        self.check_root()?;
        let slots = self.slots()?;
        // PSVRuntimeInfo2 and later include NumThreadsX/Y/Z. Older containers
        // only have the runtime's actual reflected group size.
        let c = Container::parse(&self.dxil).map_err(|e| e.to_string())?;
        let psv = c.part(*b"PSV0").ok_or("missing PSV0")?;
        let word = |i: usize| u32::from_le_bytes(psv[i..i + 4].try_into().unwrap());
        // binding_plan already checked that the complete runtime info exists.
        if word(0) >= 48 && [word(40), word(44), word(48)] != self.kernel.threads {
            return Err("captured threadgroup differs from DXIL PSV0".into());
        }
        if slots.len() != self.bindings.len() || self.resources.len() > MAX_SLOTS {
            return Err("incomplete or excessive capture bindings/resources".into());
        }
        self.check_resources()?;
        let axis = axis::check(self, &slots)?;
        let pending = inactive::pending(self, &slots)?;
        let arrays = self.checked_array_uavs(&slots);
        if (pending.is_some() || arrays) && self.requires_indexed_replay() {
            return Err("cannot combine a binding exception with indexed replay".into());
        }
        let mut resources = Resources { images: &self.resources, used: HashSet::new() };
        let mut tables = HashMap::new();
        let mut entries = HashMap::new();
        let mut omitted = std::collections::BTreeMap::new();
        for (i, (&slot, binding)) in slots.iter().zip(&self.bindings).enumerate() {
            let result = match (slot.source, binding) {
                (Source::StaticSampler(_) | Source::Constants(_), Binding::Embedded) => Ok(()),
                (Source::Root(_), Binding::Root { resource, offset }) => {
                    resources.buffer(*resource, *offset, 1)
                }
                (Source::Table { parameter, offset }, Binding::Table { index, descriptor }) => {
                    let sampler = slot.class == Class::Sampler;
                    let base = index.checked_sub(offset).ok_or("invalid table base")?;
                    if let Descriptor::OmittedTextures(n) = descriptor {
                        let end = index
                            .checked_add(*n)
                            .filter(|&end| end <= MAX_HEAP_ENTRIES)
                            .ok_or("omitted texture range exceeds heap")?;
                        omitted.insert(*index, end);
                    }
                    if *index >= MAX_HEAP_ENTRIES
                        || (sampler && *index >= 2048)
                        || tables.insert(parameter, base).is_some_and(|old| old != base)
                        || (!matches!(descriptor, Descriptor::OmittedTextures(_))
                            && entries
                                .insert((sampler, *index), descriptor)
                                .is_some_and(|old| old != descriptor))
                    {
                        return Err(format!("{slot:?}: oversized heap or inconsistent shared table entries"));
                    }
                    let proved = (arrays && slot.array_uav())
                        || pending.as_ref().is_some_and(|p| p.textures.contains(&i));
                    resources.descriptor(slot, descriptor, proved)
                }
                _ => Err("missing or wrong relocation kind".into()),
            };
            result.map_err(|e| format!("{slot:?}: {e}"))?;
        }
        // A single omitted declaration has a unique table base, so its runs
        // are disjoint. A second logical consumer may never fill one by alias.
        for &(sampler, index) in entries.keys() {
            if !sampler && omitted.range(..=index).next_back().is_some_and(|(_, &end)| index < end) {
                return Err(format!("omitted texture overlaps a retained heap entry at {index}"));
            }
        }
        if resources.used.len() != self.resources.len() {
            return Err("unreferenced resource in snapshot".into());
        }
        if arrays {
            array_uav::original(self, &slots)?;
        }
        Ok((pending, axis))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mapped_texture_buffer_keeps_the_original_channel_defaults() {
        let pixel = MTLPixelFormat::BGRA8Unorm;
        let origin = |dxgi| Some(ViewDesc::Explicit([dxgi, 1, 0x1681, 0, 0, 0, 2, 0, 0, 0]));
        let meta = runtime::buffer_metadata_mapped(8, runtime::SwTypedFormat::B8G8R8X8Unorm);
        assert!(tagged_metadata(Class::Srv, pixel, origin(88), 8, meta));
        assert!(tagged_metadata(Class::Srv, pixel, None, 8, meta));
        assert!(!tagged_metadata(Class::Srv, pixel, origin(87), 8, meta));
        assert!(!tagged_metadata(Class::Srv, MTLPixelFormat::R8Uint, origin(88), 8, meta));
        assert!(!tagged_metadata(Class::Uav, pixel, origin(88), 8, meta));
    }

    #[test]
    fn word_uav_tag_requires_the_right_class_sign_format_and_extent() {
        for (signed, pixel, dxgi) in
            [(false, MTLPixelFormat::R32Uint, 42), (true, MTLPixelFormat::R32Sint, 43)]
        {
            let view = |fmt| Some(ViewDesc::Explicit([fmt, 1, 0, 0, 2, 0, 0, 0, 0, 0]));
            let meta = runtime::buffer_metadata_word_uav(8, signed);
            assert!(tagged_metadata(Class::Uav, pixel, view(dxgi), 8, meta));
            assert!(!tagged_metadata(Class::Srv, pixel, view(dxgi), 8, meta));
            assert!(!tagged_metadata(Class::Uav, pixel, view(dxgi ^ 1), 8, meta));
            assert!(!tagged_metadata(Class::Uav, pixel, None, 16, meta));
            assert!(!tagged_metadata(Class::Uav, MTLPixelFormat::R32Float, None, 8, meta));
        }
    }
}
