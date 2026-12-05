//! Tier 2 alone does not guarantee read_write for these additional formats.
//! See the qualification procedure in docs/design/NATIVE_DESCRIPTOR_ADMISSION.md.
//! Keep the measured exception local to native compute dispatch. The D3D
//! format bits also cover texture buffers.
use super::record::Check;
use crate::{
    format,
    metal::resource::{mtl_tex_id, unpack_swizzle, Resource, SWIZZLE_IDENTITY},
    types::{dim, resource_flags},
};
use dxil_metal::{
    native_dxil::{Binding, ResourceKind},
    DescriptorRangeType as Class, ShaderProducer, ShaderStage,
};
use objc2_metal::{
    MTLReadWriteTextureTier as Tier, MTLTexture, MTLTextureType as Texture,
    MTLTextureUsage as Usage,
};
use std::sync::OnceLock;

// The DXIL component and the actual view format are both significant.
// Normalization comes from the view. DXC can describe the same load as
// float or unorm float. Keep provenance, alias checks and admission in sync.
// https://learn.microsoft.com/windows/win32/direct3d12/typed-unordered-access-view-loads
fn components(dxgi: u32) -> &'static [u32] {
    match dxgi {
        16 | 26 | 34 => &[9], // RG32Float, RG11B10Float, RG16Float
        17 | 36 | 50 => &[5], // RG32Uint, RG16Uint, RG8Uint
        35 | 49 => &[9, 14],  // RG16Unorm, RG8Unorm
        _ => &[],
    }
}

// Both cases require the exact retained Metal source of a single-mip UAV.
// Keep the two permissions separate, including for overlap checks.
#[derive(Debug, PartialEq)]
pub(super) enum QualifiedUav {
    ReadWrite(u64),
    UnormStore(u64),
}

// Called after the ordinary UAV checks, including usage, the 2D plane
// and the 3D W range. A volume mip has one Metal slice. D3D's FirstWSlice
// must be zero and WSize must cover its entire depth (or be UINT_MAX).
// Remember the actual view copied to the pool, including for a whole image.
pub(super) fn source(
    r: &Resource,
    desc: Option<&[u8; 40]>,
    dxgi: u32,
    ty: Texture,
    mip: u32,
) -> Option<QualifiedUav> {
    let qualify = if dxgi == 10 && ty == Texture::Type2D
        && r.desc.Flags & resource_flags::ALLOW_DEPTH_STENCIL == 0
    {
        QualifiedUav::UnormStore
    } else if !components(dxgi).is_empty() {
        QualifiedUav::ReadWrite
    } else {
        return None;
    };
    if r.desc.Format != dxgi || r.desc.SampleCount != 1 || r.desc.SampleQuality != 0 {
        return None;
    }
    let dimension = match (ty, r.desc.Dimension, r.desc.DepthOrArraySize) {
        (Texture::Type2D, dim::TEXTURE2D, 1) => 4,
        (Texture::Type3D, dim::TEXTURE3D, 1..) => 8,
        _ => return None,
    };
    match desc {
        Some(d) => {
            let words = std::array::from_fn(|i| {
                u32::from_le_bytes(d[4 * i..4 * i + 4].try_into().unwrap())
            });
            if words != [dxgi, dimension, mip, 0] {
                return None;
            }
        }
        None if mip != 0 => return None,
        None => {}
    }
    let t = r.texture()?;
    let fmt = format::info(dxgi).mtl;
    if t.textureType() != ty
        || t.pixelFormat() != fmt
        || t.width() as u64 != r.desc.Width
        || t.height() != r.desc.Height as usize
        || t.depth() != r.desc.depth() as usize
        || t.mipmapLevelCount() != r.desc.mip_levels() as usize
        || t.arrayLength() != 1
    {
        return None;
    }
    let view = r.texture_view(fmt, ty, (mip, 1), (0, 1))?;
    let id = mtl_tex_id(&view);
    if id != mtl_tex_id(t)
        && view
            .parentTexture()
            .is_none_or(|parent| mtl_tex_id(&parent) != mtl_tex_id(t))
    {
        return None;
    }
    (view.textureType() == ty
        && view.pixelFormat() == fmt
        && view.sampleCount() == 1
        && view
            .usage()
            .contains(Usage::ShaderRead | Usage::ShaderWrite)
        && view.swizzle() == unpack_swizzle(SWIZZLE_IDENTITY)
        && view.parentRelativeLevel() == mip as usize
        && view.mipmapLevelCount() == 1
        && view.parentRelativeSlice() == 0
        && view.arrayLength() == 1
        && view.width() == (t.width() >> mip).max(1)
        && view.height() == (t.height() >> mip).max(1)
        && view.depth() == (t.depth() >> mip).max(1))
    .then_some(qualify(id))
}

fn verified(identity: &str, tier: Tier, producer: ShaderProducer, stage: ShaderStage) -> bool {
    tier == Tier::Tier2
        && producer == ShaderProducer::NativeDxil
        && stage == ShaderStage::Compute
        && identity == "Apple M3 Ultra | Version 27.3 (Build 26C5047e)"
}

pub(super) fn admit(
    check: &Check,
    dxgi: u32,
    exact_view: bool,
    tier: Tier,
) -> Result<bool, String> {
    let allowed = components(dxgi);
    if allowed.is_empty() {
        return Ok(false);
    }
    let format = format::info(dxgi).name;
    let a = &check.access;
    // needs_texture_read_write promotes a store if *another* UAV loads,
    // and a load if another UAV stores. Check the emitted access mode and
    // the individual effect. Submission checks all other arguments for
    // overlap with this subresource, even if they share its Metal ID.
    if !exact_view
        || !check.needs_read_write
        || a.class != Class::Uav
        || !matches!(
            a.kind,
            ResourceKind::Texture2d { component } | ResourceKind::Texture3d { component }
                if allowed.contains(&component)
        )
        || !matches!(a.binding, Binding::Table { .. })
        || a.count != Some(1)
        || !(a.texel_load || a.write)
        || a.sampled
        || a.comparison
        || a.counter
        || a.atomic
        || a.raster_ordered
        || a.globally_coherent
    {
        return Err(format!("unverified {format} read_write access (requires an exact single-mip 2D or full-depth 3D UAV in one table slot with a matching typed load or store)"));
    }
    // Query the execution device, including on a cache-only player. A
    // captured device string or the package builder's GPU proves nothing
    // about the machine that will consume this command buffer.
    static IDENTITY: OnceLock<String> = OnceLock::new();
    let identity = IDENTITY.get_or_init(|| {
        crate::metal::device()
            .map(|d| dxil_metal::pso_cache::device_identity(&d.dev))
            .unwrap_or_default()
    });
    if cfg!(all(target_os = "macos", target_arch = "aarch64"))
        && verified(identity, tier, check.producer, check.stage)
    {
        return Ok(true);
    }
    Err(format!(
        "unverified {format} read_write device or stage ({identity}, {tier:?}, {:?}, {:?})",
        check.producer, check.stage
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn additional_read_write_formats_require_the_tested_device_build_and_stage() {
        let id = "Apple M3 Ultra | Version 27.3 (Build 26C5047e)";
        let dxil = ShaderProducer::NativeDxil;
        let cs = ShaderStage::Compute;
        assert!(verified(id, Tier::Tier2, dxil, cs));
        assert!(!verified(id, Tier::Tier1, dxil, cs));
        assert!(!verified(id, Tier::Tier2, ShaderProducer::NativeDxbc, cs));
        assert!(!verified(id, Tier::Tier2, dxil, ShaderStage::Fragment));
        for other in ["", &id.replace("M3", "M4"), &id.replace("5047e", "5047f")] {
            assert!(!verified(other, Tier::Tier2, dxil, cs));
        }
        for dxgi in [16, 17, 26, 34, 35, 36, 49, 50] {
            assert!(!components(dxgi).is_empty());
            assert_eq!(
                crate::format::support(dxgi).1 & crate::format::support2::UAV_TYPED_LOAD,
                0
            );
        }
        for other in [15, 18, 24, 33, 37, 38, 48, 51, 52] {
            assert!(components(other).is_empty());
        }
    }
}
