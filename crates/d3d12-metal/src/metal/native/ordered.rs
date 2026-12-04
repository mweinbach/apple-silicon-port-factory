//! Qualify the actual view on the execution device, including on sealed hits.
//! The published read_write tiers do not promise the two-channel formats.
//! Limit those to the tested hardware and driver, whole 2D views and native
//! ordered fragment access. This does not change the general D3D format bits.
use super::record::Check;
use dxil_metal::{
    native_dxil::{Binding, ResourceAccess, ResourceKind},
    ShaderProducer, ShaderStage,
};
use objc2_metal::MTLReadWriteTextureTier as Tier;
use std::sync::OnceLock;

/// Count across *all* arguments in an ordered fragment, including indirect
/// ones. Overlapping selections can overestimate usage. Typed fields need
/// their full storage even when only one element is reachable. For a raw
/// sibling, recording has already retained the full interval if an indirect
/// command can patch its selector.
#[derive(Default)]
pub(super) struct Limits {
    textures: u64,
    samplers: u64,
}

impl Limits {
    pub fn account(
        &mut self,
        stage: &[ResourceAccess],
        original: &ResourceAccess,
        selected: &ResourceAccess,
    ) -> Result<u32, String> {
        let typed = original.uses_ordered_argument(stage);
        let a = if typed { original } else { selected };
        let n = a
            .count
            .ok_or("unbounded selection in an ordered fragment")?;
        if a.kind == ResourceKind::Sampler {
            self.samplers += u64::from(n);
        } else if a.kind.texture_component().is_some()
            || matches!(a.kind, ResourceKind::TypedBuffer { .. })
        {
            self.textures += u64::from(n);
        }
        match a.binding {
            Binding::Table { index, .. } | Binding::Heap { index } if typed => index
                .checked_add(n)
                .ok_or_else(|| "ordered argument extent overflow".into()),
            _ => Ok(0),
        }
    }

    pub fn check(&self, family: u32) -> Result<(), String> {
        // Metal feature tables, per stage. maxArgumentBufferSamplerCount
        // instead measures unique sampler configurations across the app.
        let samplers = match family {
            9.. => 500_000,
            7..=8 => 996,
            _ => 128, // Tier 2 floor
        };
        if self.textures > 1_000_000 || self.samplers > samplers {
            return Err(format!(
                "ordered fragment exceeds Metal argument limits ({} textures, {} samplers, limits 1000000 and {samplers})",
                self.textures, self.samplers
            ));
        }
        Ok(())
    }
}

fn paired(identity: &str, tier: Tier, whole: bool) -> bool {
    whole && tier == Tier::Tier2 && identity == "Apple M3 Ultra | Version 27.3 (Build 26C5047e)"
}

// Return true only when the live device qualifies an additional typed load.
pub(super) fn admit(check: &Check, dxgi: u32, whole: bool, tier: Tier) -> Result<bool, String> {
    if check.producer != ShaderProducer::NativeDxil || check.stage != ShaderStage::Fragment {
        return Err("raster order requires a native DXIL fragment".into());
    }
    match dxgi {
        // R32 float/uint/sint and RGBA32 float/uint use the standard tier check.
        2 | 3 | 41..=43 => Ok(false),
        // R32G32_FLOAT, R32G32_UINT and R16G16_FLOAT.
        16 | 17 | 34 => {
            if !matches!(check.access.binding, Binding::Table { .. }) {
                return Err(format!(
                    "two-channel raster-ordered format {dxgi} is qualified only through descriptor tables"
                ));
            }
            static DEVICE: OnceLock<String> = OnceLock::new();
            let identity = DEVICE.get_or_init(|| {
                crate::metal::device()
                    .map(|d| dxil_metal::pso_cache::device_identity(&d.dev))
                    .unwrap_or_default()
            });
            if cfg!(all(target_os = "macos", target_arch = "aarch64"))
                && paired(identity, tier, whole)
            {
                Ok(true)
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

    #[test]
    fn nested_arguments_share_stage_limits() {
        let mut limits = Limits {
            textures: 1_000_000,
            samplers: 996,
        };
        assert!(limits.check(6).is_err());
        assert!(limits.check(7).is_ok());
        limits.samplers += 1;
        assert!(limits.check(8).is_err());
        assert!(limits.check(9).is_ok());
        limits.textures += 1;
        assert!(limits.check(9).is_err());
    }
}
