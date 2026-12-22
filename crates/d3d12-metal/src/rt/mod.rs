//! DXR on Metal 4, controlled by `PORT_RAYTRACING` / `AW2_RAYTRACING` (default **on** when
//! supported by the Metal device; `docs/design/DXR.md`, review `ADVICE_DXR.md`).
//!
//! * [`d3d`]: the D3D12 structures and owned build inputs.
//! * [`accel`]: acceleration structures (header at the D3D VA, Metal AS on the side).
//! * [`kernels`]: utility compute kernels (instance conversion, header/postbuild writes).

pub mod accel;
pub mod d3d;
pub mod kernels;
pub mod pipeline;
pub mod native;
pub(crate) mod link;
pub(crate) mod recipe;

use objc2_metal::MTLDevice;
use std::sync::OnceLock;

/// `D3D12_RAYTRACING_TIER_NOT_SUPPORTED`.
pub const TIER_NOT_SUPPORTED: u32 = 0;
/// `D3D12_RAYTRACING_TIER_1_0` (ray tracing without render-stage inline `RayQuery`).
pub const TIER_1_0: u32 = 10;
/// `D3D12_RAYTRACING_TIER_1_1` (ray tracing including render-stage inline `RayQuery`).
pub const TIER_1_1: u32 = 11;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct DeviceCaps {
    supported: bool,
    from_render: bool,
    hardware_rt: bool,
}

fn device_caps() -> Option<DeviceCaps> {
    static CAPS: OnceLock<Option<DeviceCaps>> = OnceLock::new();
    *CAPS.get_or_init(|| {
        let d = crate::metal::device()?;
        let caps = DeviceCaps {
            supported: d.dev.supportsRaytracing(),
            from_render: d.dev.supportsRaytracingFromRender(),
            hardware_rt: d.dev.supportsFamily(objc2_metal::MTLGPUFamily::Apple9),
        };
        let name = d.dev.name().to_string();
        log::info!(
            target: "d3d",
            "rt: DXR on {name}: supportsRaytracing={}, fromRender={}, hardware RT (Apple9+)={}",
            caps.supported,
            caps.from_render,
            caps.hardware_rt,
        );
        Some(caps)
    })
}

fn env_enabled() -> bool {
    crate::metal::env_canonical_or_alias("PORT_RAYTRACING", "AW2_RAYTRACING")
        .is_none_or(|v| crate::metal::parse_bool_knob(&v))
}

fn tier_for(env_on: bool, caps: Option<DeviceCaps>) -> u32 {
    if !env_on {
        return TIER_NOT_SUPPORTED;
    }
    match caps {
        Some(c) if c.supported && c.from_render => TIER_1_1,
        Some(c) if c.supported => TIER_1_0,
        _ => TIER_NOT_SUPPORTED,
    }
}

/// Reported `D3D12_RAYTRACING_TIER` (`PORT_RAYTRACING`, legacy alias `AW2_RAYTRACING`,
/// default **on**; `=0` disables).
///
/// Reports [`TIER_1_1`] only when the Metal device supports both ray tracing and
/// render-stage inline `RayQuery` (`supportsRaytracingFromRender`), [`TIER_1_0`] when
/// only `supportsRaytracing` is available, and [`TIER_NOT_SUPPORTED`] when disabled or
/// unsupported.
pub fn tier() -> u32 {
    if !env_enabled() {
        return TIER_NOT_SUPPORTED;
    }
    tier_for(true, device_caps())
}

/// `PORT_RAYTRACING` (legacy alias `AW2_RAYTRACING`, default **on**; `=0` disables)
/// and the Metal device supports ray tracing ([`tier`] != [`TIER_NOT_SUPPORTED`]).
pub fn enabled() -> bool {
    tier() != TIER_NOT_SUPPORTED
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tier_for_maps_device_caps_and_env() {
        let rt_1_1 = Some(DeviceCaps { supported: true, from_render: true, hardware_rt: true });
        let rt_1_0 = Some(DeviceCaps { supported: true, from_render: false, hardware_rt: false });
        let rt_none = Some(DeviceCaps { supported: false, from_render: false, hardware_rt: false });

        assert_eq!(tier_for(true, rt_1_1), TIER_1_1);
        assert_eq!(tier_for(true, rt_1_0), TIER_1_0);
        assert_eq!(tier_for(true, rt_none), TIER_NOT_SUPPORTED);
        assert_eq!(tier_for(true, None), TIER_NOT_SUPPORTED);
        assert_eq!(tier_for(false, rt_1_1), TIER_NOT_SUPPORTED);
        assert_eq!(tier_for(false, rt_1_0), TIER_NOT_SUPPORTED);
    }

    #[test]
    fn enabled_default_on_and_env_precedence() {
        let _lock = crate::metal::env_test_lock();
        let prev_p = std::env::var_os("PORT_RAYTRACING");
        let prev_a = std::env::var_os("AW2_RAYTRACING");
        struct Restore(Option<std::ffi::OsString>, Option<std::ffi::OsString>);
        impl Drop for Restore {
            fn drop(&mut self) {
                match &self.0 {
                    Some(v) => std::env::set_var("PORT_RAYTRACING", v),
                    None => std::env::remove_var("PORT_RAYTRACING"),
                }
                match &self.1 {
                    Some(v) => std::env::set_var("AW2_RAYTRACING", v),
                    None => std::env::remove_var("AW2_RAYTRACING"),
                }
            }
        }
        let _restore = Restore(prev_p, prev_a);

        let expected_on_tier = tier_for(true, device_caps());

        std::env::remove_var("PORT_RAYTRACING");
        std::env::remove_var("AW2_RAYTRACING");
        assert!(env_enabled(), "ray tracing knob must default ON");
        assert_eq!(tier(), expected_on_tier);
        assert_eq!(enabled(), expected_on_tier != TIER_NOT_SUPPORTED);

        // Legacy alias can disable.
        std::env::set_var("AW2_RAYTRACING", "0");
        assert!(!env_enabled());
        assert_eq!(tier(), TIER_NOT_SUPPORTED);
        assert!(!enabled());

        // Canonical overrides legacy alias in both directions.
        std::env::set_var("PORT_RAYTRACING", "1");
        assert!(env_enabled());
        assert_eq!(tier(), expected_on_tier);

        std::env::set_var("AW2_RAYTRACING", "1");
        std::env::set_var("PORT_RAYTRACING", "0");
        assert!(!env_enabled());
        assert_eq!(tier(), TIER_NOT_SUPPORTED);

        // Empty canonical falls back to legacy alias.
        std::env::set_var("PORT_RAYTRACING", "");
        assert!(env_enabled());
        assert_eq!(tier(), expected_on_tier);
    }
}
