//! The final slot and its live backing must both satisfy the compiled access.
use super::{
    record::{Check, Source},
    registry::{Pins, Registry},
    views::View,
};
use crate::{
    format::{self, Num},
    rt::accel,
};
use dxil_metal::{
    native_dxil::{ResourceAccess, ResourceKind as Kind},
    runtime::DescriptorTableEntry as Slot,
    DescriptorRangeType as Class,
};
use objc2_metal::{MTLDevice, MTLReadWriteTextureTier as Tier, MTLTextureType as Texture};

impl Check {
    pub(super) fn admit(&self, live: &Registry, keep: &mut Pins) -> Result<(), String> {
        match self.source {
            Source::Root(va) => root(&self.access, va, live, keep),
            Source::Static(slot) => {
                descriptor(&self.access, self.needs_read_write, slot, live, keep)
            }
            Source::Table { heap, table } => {
                for (index, slot) in live.slots(heap, table, &self.access, keep)? {
                    descriptor(&self.access, self.needs_read_write, slot, live, keep).map_err(
                        |e| format!("heap {heap:#x} table {table:#x} slot {index}: {e}"),
                    )?;
                }
                Ok(())
            }
        }
    }
}

fn tlas(va: u64, live: &Registry, keep: &mut Pins) -> Result<(), String> {
    if va == 0 {
        return Ok(());
    } // Null AS is a defined miss.
    let Some((true, instances, _)) = accel::entry_info(va) else {
        return Err(format!(
            "no live top-level acceleration structure at {va:#x}"
        ));
    };
    if va % 256 != 0 {
        return Err("misaligned acceleration structure".into());
    }
    // The AS registry retires the private Metal objects on all queue
    // timelines when their D3D result buffers die. Keep the public header
    // and per-instance contributions resident on this timeline too.
    live.buffer(va, accel::result_size(instances), keep)
}

fn root(a: &ResourceAccess, va: u64, live: &Registry, keep: &mut Pins) -> Result<(), String> {
    // D3D root addresses have no descriptor length. Check the first complete
    // element (the declared cbuffer for a CBV). The caller must keep dynamic
    // raw/structured indices in range for the lifetime of the command.
    let bytes = match a.kind {
        Kind::AccelerationStructure if a.class == Class::Srv => return tlas(va, live, keep),
        Kind::ConstantBuffer { bytes } if bytes <= 65536 => bytes,
        Kind::Raw => 4,
        Kind::Structured { stride } if stride % 4 == 0 && stride <= 2048 => stride,
        _ => return Err("unsupported native root descriptor kind or size".into()),
    };
    if va == 0 || va % 4 != 0 {
        return Err(format!("null or misaligned root address {va:#x}"));
    }
    live.buffer(va, bytes.into(), keep)
}

fn descriptor(
    a: &ResourceAccess,
    rw: bool,
    slot: Slot,
    live: &Registry,
    keep: &mut Pins,
) -> Result<(), String> {
    a.check_descriptor(&slot).map_err(|e| e.to_string())?;
    if slot == Slot::NULL {
        // The compiler checks sampler validity above. Null resources read
        // zero, discard writes and need no residency.
        return Ok(());
    }
    match a.kind {
        Kind::Sampler => {
            return live
                .samplers
                .get(&slot)
                .ok_or("unknown Metal sampler or altered bias")?
                .map_err(String::from)
        }
        Kind::AccelerationStructure => return tlas(slot.gpu_va, live, keep),
        Kind::ConstantBuffer { .. } => {
            if slot.metadata > 65536 {
                return Err("CBV exceeds 64 KiB".into());
            }
            return live.buffer(slot.gpu_va, slot.metadata, keep);
        }
        _ => {}
    }
    let view = live.view(a.class, slot, keep)?;
    match (a.kind, view) {
        (Kind::Raw, View::Raw) => {}
        (Kind::Structured { stride }, View::Structured(s)) if stride == s => {}
        (Kind::TypedBuffer { component }, View::Typed { dxgi, bytes }) => {
            format(a, component, dxgi, rw && slot.texture_view_id != 0)?;
            return live.buffer(slot.gpu_va, bytes, keep);
        }
        (kind, View::Texture(ty, dxgi))
            if matches!(
                (kind, ty),
                (Kind::Texture1d { .. }, Texture::Type1D)
                    | (Kind::Texture1dArray { .. }, Texture::Type1DArray)
                    | (Kind::Texture2d { .. }, Texture::Type2D)
                    | (Kind::Texture2dArray { .. }, Texture::Type2DArray)
                    | (Kind::Texture3d { .. }, Texture::Type3D)
                    | (Kind::TextureCube { .. }, Texture::TypeCube)
                    | (Kind::TextureCubeArray { .. }, Texture::TypeCubeArray)
            ) =>
        {
            return format(a, kind.texture_component().unwrap(), dxgi, rw);
        }
        _ => return Err(format!("incompatible live view {view:?}")),
    }
    live.buffer(slot.gpu_va, u64::from(slot.metadata as u32), keep)
}

fn format(a: &ResourceAccess, component: u32, dxgi: u32, rw: bool) -> Result<(), String> {
    let info = format::info(dxgi);
    let compatible = match component {
        4 => info.num == Num::Sint,
        5 => info.num == Num::Uint,
        9 => matches!(info.num, Num::Float | Num::Unorm | Num::Snorm | Num::Srgb),
        13 => info.num == Num::Snorm,
        14 => matches!(info.num, Num::Unorm | Num::Srgb),
        _ => false,
    };
    if !compatible {
        return Err(format!(
            "incompatible numeric format {} for component {component}",
            info.name
        ));
    }
    if a.atomic {
        return Err("typed atomics require a validated atomic-capable Metal view".into());
    }
    let (support, extra) = format::support(dxgi);
    if rw {
        static TIER: std::sync::OnceLock<Tier> = std::sync::OnceLock::new();
        let tier = *TIER.get_or_init(|| {
            crate::metal::device().map_or(Tier::TierNone, |d| d.dev.readWriteTextureSupport())
        });
        if extra & format::support2::UAV_TYPED_LOAD == 0
            || !(tier == Tier::Tier2 || tier == Tier::Tier1 && matches!(dxgi, 41..=43))
        {
            return Err(format!(
                "Metal cannot bind {} for read_write on {tier:?}",
                info.name
            ));
        }
    }
    if a.class == Class::Uav
        && (support & format::support1::TYPED_UNORDERED_ACCESS_VIEW == 0
            || a.texel_load && extra & format::support2::UAV_TYPED_LOAD == 0
            || a.write && extra & format::support2::UAV_TYPED_STORE == 0)
    {
        return Err(format!("unsupported typed UAV access to {}", info.name));
    }
    Ok(())
}
