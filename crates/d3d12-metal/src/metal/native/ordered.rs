//! Qualify the actual view on the execution device, including on sealed hits.
//! The published read_write tiers do not promise the two-channel formats.
//! Limit those to the tested hardware and driver, whole 2D views and native
//! ordered fragment access. This does not change the general D3D format bits.
use dxil_metal::native_dxil::{ResourceAccess, ResourceKind};
use objc2_metal::{MTLDevice, MTLReadWriteTextureTier as Tier};
use std::sync::OnceLock;

fn paired(identity: &str, tier: Tier, whole: bool) -> bool {
    whole && tier == Tier::Tier2 && identity == "Apple M3 Ultra | Version 27.3 (Build 26C5047e)"
}

pub(super) fn texture(
    access: &ResourceAccess,
    dxgi: u32,
    readable: bool,
    whole: bool,
) -> Result<(), String> {
    let ResourceKind::Texture2d { component } = access.kind else {
        return Err("raster order requires a 2D texture".into());
    };
    if !readable {
        return Err("raster-ordered read_write texture lacks ShaderRead usage".into());
    }
    match dxgi {
        // R32 float/uint/sint and RGBA32 float/uint use the standard tier check.
        2 | 3 | 41..=43 => super::validate::format(access, component, dxgi, true),
        // R32G32_FLOAT, R32G32_UINT and R16G16_FLOAT.
        16 | 17 | 34 => {
            if component != if dxgi == 17 { 5 } else { 9 } {
                return Err("incompatible numeric format for a two-channel ordered texture".into());
            }
            static DEVICE: OnceLock<(String, Tier)> = OnceLock::new();
            let (identity, tier) = DEVICE.get_or_init(|| match crate::metal::device() {
                Some(d) => (
                    dxil_metal::pso_cache::device_identity(&d.dev),
                    d.dev.readWriteTextureSupport(),
                ),
                None => ("no Metal device".into(), Tier::TierNone),
            });
            if cfg!(all(target_os = "macos", target_arch = "aarch64"))
                && paired(identity, *tier, whole)
            {
                Ok(())
            } else {
                Err(format!("unverified two-channel raster-ordered read_write format {dxgi} on {identity} ({tier:?}, whole 2D view {whole})"))
            }
        }
        _ => Err(format!(
            "unverified raster-ordered read_write texture format {dxgi}"
        )),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn two_channel_evidence_does_not_extend_to_other_views_or_drivers() {
        let tested = "Apple M3 Ultra | Version 27.3 (Build 26C5047e)";
        assert!(paired(tested, Tier::Tier2, true));
        assert!(!paired(tested, Tier::Tier1, true));
        assert!(!paired(tested, Tier::Tier2, false));
        assert!(!paired("different driver", Tier::Tier2, true));
    }
}
