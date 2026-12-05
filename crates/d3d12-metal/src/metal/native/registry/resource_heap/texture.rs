//! Preserve the type of an explicit null before the Metal encoding loses it.
//! D3D requires a compatible view description, even with no allocation.
//! https://microsoft.github.io/DirectX-Specs/d3d/ResourceBinding.html#null-descriptors
use super::super::publications::Publication;
use super::{Class, Fact, IndexedRead, Read, ResourceAccess, ResourceKind, Slot, View};
use crate::{format, metal::native::validate::check_component};
use objc2_metal::MTLTextureType;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Null {
    Other,
    Raw,
    Texture2d(u32),
    Texture3d(u32),
}

impl Null {
    pub(super) fn from_desc(class: Class, desc: Option<&[u8; 40]>) -> Self {
        let (Class::Srv, Some(d)) = (class, desc) else {
            return Self::Other;
        };
        if super::raw_null(d) {
            return Self::Raw;
        }
        let word = |i: usize| u32::from_le_bytes(d[4 * i..4 * i + 4].try_into().unwrap());
        // Identity mapping, a possible single-plane view, no minimum LOD
        // clamp. D3D12 permits 16384 on a 2D axis and 2048 on a 3D axis.
        let (first, levels) = (word(4), word(5));
        let info = format::info(word(0));
        if word(2) != 0x1688 || info.planes != 1 || info.is_depth_stencil() {
            return Self::Other;
        }
        let fits = |n| first < n && (levels == u32::MAX || (1..=n - first).contains(&levels));
        match word(1) {
            4 if fits(15) && word(6) == 0 && f32::from_bits(word(7)) == 0.0 => {
                Self::Texture2d(word(0))
            }
            8 if fits(12) && f32::from_bits(word(6)) == 0.0 => Self::Texture3d(word(0)),
            _ => Self::Other,
        }
    }

    pub(super) fn texture(self, a: &ResourceAccess) -> bool {
        match self {
            Self::Texture2d(dxgi) => compatible(a, MTLTextureType::Type2D, dxgi),
            Self::Texture3d(dxgi) => compatible(a, MTLTextureType::Type3D, dxgi),
            _ => false,
        }
    }
}

// All marked rows have the same kind. Check every allowed use of that
// kind, even if the widest row is just a dimensions query.
fn compatible(a: &ResourceAccess, ty: MTLTextureType, dxgi: u32) -> bool {
    use format::support1::{SHADER_LOAD, SHADER_SAMPLE, TEXTURE2D, TEXTURE3D};
    let (dimension, component) = match (ty, a.kind) {
        (MTLTextureType::Type2D, ResourceKind::Texture2d { component }) => (TEXTURE2D, component),
        (MTLTextureType::Type3D, ResourceKind::Texture3d { component }) => (TEXTURE3D, component),
        _ => return false,
    };
    let need = dimension
        | SHADER_LOAD
        | if matches!(component, 4 | 5) {
            0
        } else {
            SHADER_SAMPLE
        };
    format::support(dxgi).0 & need == need && check_component(component, dxgi).is_ok()
}

pub(super) fn read<'a>(
    a: &ResourceAccess,
    slot: Slot,
    p: &'a Publication,
    visible_chunks: usize,
    policy: crate::metal::native::packed_filter::Policy,
) -> IndexedRead<'a> {
    // In particular, the texture encoding must have no buffer address or
    // unrepresented ResourceMinLODClamp.
    a.check_descriptor(&slot)
        .map_err(|_| "invalid indexed texture encoding or LOD clamp")?;
    let view = match &p.fact {
        Fact::View(Ok(v)) => v,
        Fact::View(Err(e)) => return Err(e),
        _ => return Err("not a texture publication"),
    };
    let View::Texture {
        ty,
        dxgi,
        depth,
        plane_source: None,
        ordinary_depth,
        half_metadata,
        readable: true,
        mips,
        slices,
        ..
    } = *view
    else {
        return Err("incompatible live view for indexed texture reads");
    };
    if !compatible(a, ty, dxgi)
        || depth && !(ordinary_depth && a.kind == (ResourceKind::Texture2d { component: 9 }))
    {
        return Err("incompatible indexed texture format or depth mapping");
    }
    let source = p
        .owner
        .visible_source(slot, visible_chunks)
        .map_err(|_| "indexed texture view is not visible to this recording")?;
    if source.texture_view_id == 0 {
        return Err("missing indexed texture view identity");
    }
    // Resolve provenance and visibility against the original shared
    // bytes first. Only the directory read by this operation changes.
    let mut slot = slot;
    if policy.copy_half {
        slot.metadata |= half_metadata;
    }
    policy.check_view(dxgi, slot, mips.1, half_metadata)?;
    Ok(Read::Texture(&p.owner, slot, mips, slices))
}
