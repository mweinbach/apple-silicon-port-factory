//! Apple lists separate reads and writes for RG11B10Float. Tier 2 alone
//! does not guarantee an MSL read_write binding. See the qualification
//! procedure in docs/design/NATIVE_DESCRIPTOR_ADMISSION.md. Keep this local
//! to native dispatch. The D3D format bits also cover texture buffers.
use super::record::Check;
use dxil_metal::{
    native_dxil::{Binding, ResourceKind},
    DescriptorRangeType as Class, ShaderProducer, ShaderStage,
};
use objc2_metal::MTLReadWriteTextureTier as Tier;
use std::sync::OnceLock;

fn verified(identity: &str, tier: Tier, producer: ShaderProducer, stage: ShaderStage) -> bool {
    tier == Tier::Tier2
        && producer == ShaderProducer::NativeDxil
        && stage == ShaderStage::Compute
        && identity == "Apple M3 Ultra | Version 27.3 (Build 26C5047e)"
}

pub(super) fn admit(check: &Check, whole_view: bool, tier: Tier) -> Result<(), String> {
    let a = &check.access;
    if !whole_view
        || a.class != Class::Uav
        || a.kind != (ResourceKind::Texture2d { component: 9 })
        || !matches!(a.binding, Binding::Table { .. })
        || a.count != Some(1)
        || !a.texel_load
        || !a.write
        || a.atomic
        || a.globally_coherent
    {
        return Err("unverified R11G11B10_FLOAT read_write access (requires a whole 2D float UAV with a single table slot, load and store)".into());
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
        return Ok(());
    }
    Err(format!(
        "unverified R11G11B10_FLOAT read_write device or stage ({identity}, {tier:?}, {:?}, {:?})",
        check.producer, check.stage
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn packed_read_write_requires_the_tested_device_build_and_stage() {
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
        assert_eq!(
            crate::format::support(26).1 & crate::format::support2::UAV_TYPED_LOAD,
            0
        );
    }
}
