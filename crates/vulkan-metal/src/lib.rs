//! Native Vulkan 1.0–1.3 runtime on Metal 4 (macOS & iOS, zero MoltenVK).
//!
//! Shares the exact same [`metal_core`] infrastructure as Direct3D 12, Direct3D 11,
//! Direct3D 8/9 (SM 1–3), and desktop OpenGL:
//! - Single Metal 4 [`metal_core::Device`] and `MTLResidencySet`.
//! - Shared [`metal_core::lifecycle`] iOS foreground/background gate and present signal.
//! - Shared [`metal_core::pipeline::pso_cache`] (`MTL4Compiler` + `MTL4Archive`).
//! - Shared [`metal_core::sync::SharedEvent`] (`MTLSharedEvent`) for fences, binary
//!   semaphores, timeline semaphores, and queue timelines.
//! - Unified [`dxil_metal::ShaderPipeline`] (`.aw2s`), [`metal_core::recipes`],
//!   `ManifestKind::Vulkan`, and `PsoRecipe::Vulkan` (`records.p2m`), so offline cross-compilation for `ios-26.0`
//!   and `ios-simulator-26.0` and cold-device `MTL4Archive` prewarming run through the
//!   same `ShaderCache/` and `ios-bundle` pipeline as every other API.
#![cfg(any(target_os = "macos", target_os = "ios"))]

mod blit;
mod command;
mod descriptor;
mod device;
mod dispatch;
mod format;
mod handles;
mod memory;
mod mesh_programs;
mod pipeline;
mod programs;
mod query;
mod queue;
mod raytracing;
mod resource;
mod swapchain;
mod sync;
mod texel_buffer;
mod vk;

#[cfg(test)]
mod tests;

pub use blit::BLIT_MSL;
pub use dispatch::{dlsym_compat, vk_get_device_proc_addr, vk_get_instance_proc_addr};
pub use pipeline::register_pso_hooks;

/// Returns `true` when the shared Metal 4 device is available on this host.
pub fn is_available() -> bool {
    device::metal_device().is_some()
}

/// Wait for every live native Vulkan device/queue to finish in-flight Metal 4 work.
/// Never lazily initializes Metal or the Vulkan registry.
pub fn drain_all_devices() {
    if let Some(reg) = device::registry_if_init() {
        for dev in reg.devices.snapshot() {
            dev.wait_idle();
        }
    }
}
