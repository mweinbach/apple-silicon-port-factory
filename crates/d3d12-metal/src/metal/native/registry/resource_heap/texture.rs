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
        // Identity mapping, a possible single-plane 2D view, no minimum
        // LOD clamp. D3D12's largest 2D resource has 15 mip levels.
        let (first, levels) = (word(4), word(5));
        let info = format::info(word(0));
        if word(1) == 4
            && word(2) == 0x1688
            && info.planes == 1
            && !info.is_depth_stencil()
            && first < 15
            && (levels == u32::MAX || (1..=15 - first).contains(&levels))
            && word(6) == 0
            && f32::from_bits(word(7)) == 0.0
        {
            Self::Texture2d(word(0))
        } else {
            Self::Other
        }
    }

    pub(super) fn texture(self, a: &ResourceAccess) -> bool {
        matches!(self, Self::Texture2d(dxgi) if compatible(a, dxgi))
    }
}

// All marked rows have the same kind. Check every allowed use of that
// kind, even if the widest row is just a dimensions query.
fn compatible(a: &ResourceAccess, dxgi: u32) -> bool {
    let ResourceKind::Texture2d { component } = a.kind else {
        return false;
    };
    use format::support1::{SHADER_LOAD, SHADER_SAMPLE, TEXTURE2D};
    let need = TEXTURE2D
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
    // unrepresented ResourceMinLODClamp. Only ordinary 2D reads qualify.
    a.check_descriptor(&slot)
        .map_err(|_| "invalid indexed texture encoding or LOD clamp")?;
    let view = match &p.fact {
        Fact::View(Ok(v)) => v,
        Fact::View(Err(e)) => return Err(e),
        _ => return Err("not a texture publication"),
    };
    let View::Texture {
        ty: MTLTextureType::Type2D,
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
    if !compatible(a, dxgi)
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
