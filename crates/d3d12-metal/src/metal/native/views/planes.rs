//! D32S8 exposes two different read-only Metal types. The DXGI plane
//! number and mapping are lost when the descriptor becomes a pool ID.
use super::{Resource, Texture, Usage, IDENTITY_MAPPING};
use crate::{
    metal::{
        resource::{mtl_tex_id, unpack_swizzle},
        views::{swizzle, DEPTH_SRV_SWIZZLE},
    },
    types::{dim, resource_flags},
};
use objc2_metal::{MTLPixelFormat as Format, MTLTexture};

pub(super) fn check(
    r: &Resource,
    desc: Option<&[u8; 40]>,
    ty: Texture,
    fmt: Format,
    mips: (u32, u32),
    slices: (u32, u32),
) -> Result<u64, &'static str> {
    let t = r.texture().ok_or("missing depth/stencil allocation")?;
    // D24 is also stored as D32S8 on Metal. Its conversion has different
    // precision. Fully typed allocations would need independent cast proof.
    if r.desc.Dimension != dim::TEXTURE2D
        || r.desc.Format != 19
        || r.desc.SampleCount != 1
        || r.desc.SampleQuality != 0
        || r.desc.Flags & resource_flags::ALLOW_DEPTH_STENCIL == 0
        || r.desc.Flags & resource_flags::ALLOW_UNORDERED_ACCESS != 0
        || t.pixelFormat() != Format::Depth32Float_Stencil8
        || t.sampleCount() != 1
    {
        return Err("D32S8 SRVs require single-sample R32G8X24_TYPELESS depth/stencil storage");
    }
    let d = desc.ok_or("D32S8 requires an explicit plane SRV")?;
    let word = |i: usize| u32::from_le_bytes(d[i * 4..i * 4 + 4].try_into().unwrap());
    let plane_index = match (word(1), ty) {
        (4, Texture::Type2D) if slices == (0, 1) && r.desc.array_size() == 1 => 6,
        (5, Texture::Type2DArray) if slices == (word(6), word(7)) => 8,
        _ => return Err("D32S8 requires an exact 2D or 2D array SRV"),
    };
    if word(plane_index + 1) != 0 {
        return Err("D32S8 SRV minimum LOD must be zero");
    }
    // note_texture already checked component selectors and exact mip bounds.
    let mapping = match (word(0), word(plane_index), fmt) {
        (21, 0, Format::Depth32Float_Stencil8) if word(2) == IDENTITY_MAPPING => DEPTH_SRV_SWIZZLE,
        (22, 1, Format::X32_Stencil8) => swizzle(word(2), word(0)),
        _ => {
            return Err(
                "expected identity D32S8 depth SRV on plane 0 or X32 stencil SRV on plane 1",
            )
        }
    };
    let view = r
        .texture_view_swizzled(fmt, ty, mips, slices, mapping)
        .ok_or("missing D32S8 Metal view")?;
    let source = mtl_tex_id(&view);
    if source != mtl_tex_id(t)
        && view
            .parentTexture()
            .is_none_or(|parent| mtl_tex_id(&parent) != mtl_tex_id(t))
    {
        return Err("D32S8 view does not alias the depth/stencil allocation");
    }
    if view.pixelFormat() != fmt
        || view.textureType() != ty
        || view.sampleCount() != 1
        || !view.usage().contains(Usage::ShaderRead)
        || view.parentRelativeLevel() != mips.0 as usize
        || view.mipmapLevelCount() != mips.1 as usize
        || view.parentRelativeSlice() != slices.0 as usize
        || view.arrayLength() != slices.1 as usize
        || view.swizzle() != unpack_swizzle(mapping)
    {
        return Err("D32S8 Metal view does not match the requested format, range or swizzle");
    }
    Ok(source)
}
