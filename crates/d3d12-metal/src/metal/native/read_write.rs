//! Tier 2 alone does not guarantee read_write for these additional formats.
//! See the qualification procedure in docs/design/NATIVE_DESCRIPTOR_ADMISSION.md.
//! Keep the measured exception local to native compute dispatch. The D3D
//! format bits also cover texture buffers.
//! The write-only interpretation in NATIVE_UNORM_STORES.md shares the
//! single-mip view checks. It never grants read_write support.
use super::{array_uav, record::Check};
use crate::{
    format,
    metal::resource::{mtl_tex_id, unpack_swizzle, Resource, SWIZZLE_IDENTITY},
    types::{dim, resource_flags},
};
use dxil_metal::{
    native_dxil::{Binding, ResourceAccess, ResourceKind},
    DescriptorRangeType as Class, ShaderProducer, ShaderStage,
};
use objc2_metal::{
    MTLDevice, MTLReadWriteTextureTier as Tier, MTLTexture, MTLTextureType as Texture,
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

// Array views have a separate device readback qualification. Reuse the
// numeric declarations for each tested format without promoting the rest.
pub(in crate::metal) fn array_components(dxgi: u32) -> &'static [u32] {
    match dxgi {
        26 | 49 => components(dxgi),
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
    slices: (u32, u32),
) -> Option<QualifiedUav> {
    let qualify = if dxgi == 10
        && ty == Texture::Type2D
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
    let (dimension, parent_ty) = match (ty, r.desc.Dimension, r.desc.DepthOrArraySize) {
        (Texture::Type2D, dim::TEXTURE2D, 1) => (4, ty),
        (Texture::Type2DArray, dim::TEXTURE2D, 1..) if !array_components(dxgi).is_empty() => (
            5,
            if r.desc.array_size() == 1 {
                Texture::Type2D
            } else {
                ty
            },
        ),
        (Texture::Type3D, dim::TEXTURE3D, 1..) => (8, ty),
        _ => return None,
    };
    // Use only the meaningful union fields. The array path also requires
    // array_uav::view_key to match the original at submission, including
    // when the D3D view itself is 2D and the shader needs a sibling.
    match desc {
        Some(d) => {
            let words: [u32; 6] = std::array::from_fn(|i| {
                u32::from_le_bytes(d[4 * i..4 * i + 4].try_into().unwrap())
            });
            if dimension == 5 {
                if words != [dxgi, dimension, mip, slices.0, slices.1, 0] {
                    return None;
                }
            } else if slices != (0, 1) || words[..4] != [dxgi, dimension, mip, 0] {
                return None;
            }
        }
        None if mip != 0 || slices != (0, r.desc.array_size()) => return None,
        None => {}
    }
    let t = r.texture()?;
    let fmt = format::info(dxgi).mtl;
    if t.textureType() != parent_ty
        || t.pixelFormat() != fmt
        || t.width() as u64 != r.desc.Width
        || t.height() != r.desc.Height as usize
        || t.depth() != r.desc.depth() as usize
        || t.mipmapLevelCount() != r.desc.mip_levels() as usize
        || t.arrayLength() != r.desc.array_size() as usize
    {
        return None;
    }
    let view = r.texture_view(fmt, ty, (mip, 1), slices)?;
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
        && view.parentRelativeSlice() == slices.0 as usize
        && view.arrayLength() == slices.1 as usize
        && view.width() == (t.width() >> mip).max(1)
        && view.height() == (t.height() >> mip).max(1)
        && view.depth() == (t.depth() >> mip).max(1))
    .then_some(qualify(id))
}

// D3D11.3 sections 22.3.42 and 22.4.9 require a matching declaration
// and assign conversion to the bound UAV. For this mismatch choose the
// latter behavior. Native DXIL verifies a full f32 store and emits
// texture2d<float, access::write>. Even a load through another argument
// can promote the emitted type to read_write.
pub(super) fn unorm_store(
    producer: ShaderProducer,
    stage: ShaderStage,
    read_write: bool,
    a: &ResourceAccess,
) -> bool {
    producer == ShaderProducer::NativeDxil
        && stage == ShaderStage::Compute
        && !read_write
        && a.class == Class::Uav
        && matches!(a.kind, ResourceKind::Texture2d { component: 14 })
        && matches!(a.binding, Binding::Table { .. })
        && a.count == Some(1)
        && a.index_value.is_none()
        && a.root_index.is_none()
        && !a.nonuniform
        && a.write
        && !a.read
        && !a.texel_load
        && !a.sampled
        && !a.comparison
        && !a.atomic
        && !a.counter
        && !a.globally_coherent
        && !a.raster_ordered
}

fn verified(identity: &str, tier: Tier, producer: ShaderProducer, stage: ShaderStage) -> bool {
    tier == Tier::Tier2
        && producer == ShaderProducer::NativeDxil
        && stage == ShaderStage::Compute
        && identity == "Apple M3 Ultra | Version 27.3 (Build 26C5047e)"
}

pub(super) fn tier() -> Tier {
    static TIER: OnceLock<Tier> = OnceLock::new();
    *TIER.get_or_init(|| {
        crate::metal::device().map_or(Tier::TierNone, |d| d.dev.readWriteTextureSupport())
    })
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
    if matches!(a.kind, ResourceKind::Texture2dArray { .. }) {
        if !exact_view || !check.needs_read_write || !array_uav::additional(dxgi, a) {
            return Err(format!("unverified {format} read_write array (requires a tracked, qualified typed mip and fixed direct compute access)"));
        }
        require_device(check, format, tier)?;
        return Ok(true);
    }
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
    require_device(check, format, tier)?;
    Ok(true)
}

pub(super) fn require_device(check: &Check, format: &str, tier: Tier) -> Result<(), String> {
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
        return Ok(());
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
    fn only_fixed_normalized_compute_stores_can_use_the_float_view() {
        use super::super::validate::check_component;
        use dxil_metal::{
            native_dxil::{translate, RootIndex},
            CompileOptions, CompileRequest, DescriptorRange, RootParameter, RootParameterKind,
            RootSignature, RootSignatureDesc, RootSignatureVersion,
        };

        let range = |class, first, count| DescriptorRange {
            range_type: class,
            num_descriptors: count,
            base_shader_register: first,
            register_space: 0,
            flags: 0,
            offset_in_descriptors_from_table_start: first,
        };
        let rs = RootSignature::new_deferred(RootSignatureDesc {
            version: RootSignatureVersion::V1_1,
            flags: 0,
            parameters: vec![RootParameter {
                visibility: 0,
                kind: RootParameterKind::DescriptorTable(vec![
                    range(Class::Srv, 0, 1),
                    range(Class::Uav, 1, 2),
                ]),
            }],
            static_samplers: vec![],
        });
        let shader = include_bytes!("../../../tests/fixtures/unorm_store.cs.dxil");
        let stage = ShaderStage::Compute;
        let dxil = ShaderProducer::NativeDxil;
        let t = translate(
            &CompileRequest::new(shader, Some(&rs), &CompileOptions::default()).stage(stage),
        )
        .unwrap();
        let a = t
            .access
            .iter()
            .find(|a| a.class == Class::Uav && a.register == 1)
            .unwrap();
        let eligible = |a: &ResourceAccess| unorm_store(dxil, stage, false, a);
        assert!(eligible(a));
        assert!(!a.needs_texture_read_write(&t.access));
        assert!(check_component(14, 10).is_err());
        assert!(check_component(14, 11).is_ok());
        assert!(check_component(9, 10).is_ok());
        assert!(!eligible(
            t.access.iter().find(|a| a.register == 2).unwrap()
        ));
        assert!(!unorm_store(ShaderProducer::NativeDxbc, stage, false, a));
        assert!(!unorm_store(dxil, ShaderStage::Fragment, false, a));

        let mut reader = a.clone();
        reader.register = 2;
        reader.binding = Binding::Table {
            offset: 0,
            index: 2,
        };
        reader.read = true;
        reader.texel_load = true;
        reader.write = false;
        let promoted = a.needs_texture_read_write(&[a.clone(), reader]);
        assert!(promoted);
        assert!(!unorm_store(dxil, stage, promoted, a));

        let bad: &[fn(&mut ResourceAccess)] = &[
            |a| a.kind = ResourceKind::Texture2d { component: 13 },
            |a| a.kind = ResourceKind::Texture2dArray { component: 14 },
            |a| a.kind = ResourceKind::TypedBuffer { component: 14 },
            |a| a.class = Class::Srv,
            |a| a.binding = Binding::Heap { index: 1 },
            |a| a.count = None,
            |a| a.count = Some(2),
            |a| a.index_value = Some(7),
            |a| {
                a.root_index = Some(RootIndex {
                    offset: 0,
                    shift: 0,
                    mask: 1,
                    add: 1,
                })
            },
            |a| a.nonuniform = true,
            |a| a.write = false,
            |a| a.read = true,
            |a| a.texel_load = true,
            |a| a.sampled = true,
            |a| a.comparison = true,
            |a| a.atomic = true,
            |a| a.counter = true,
            |a| a.globally_coherent = true,
            |a| a.raster_ordered = true,
        ];
        for change in bad {
            let mut other = a.clone();
            change(&mut other);
            assert!(!eligible(&other), "{other:?}");
        }
    }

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
