//! Shared Metal 4 runtime primitives for all graphics API backends (`d3d12-metal`,
//! `vulkan-metal`, `opengl-metal`, and `sm13-metal`).
//!
//! Keeps every process-wide Metal resource and hook in one API-agnostic crate:
//! - [`device`]: single `MTLDevice`, batched device-wide `MTLResidencySet`, and Darwin memory/thermal helpers.
//! - [`lifecycle`]: iOS foreground/background submission gate and in-flight commit drain.
//! - [`sync`]: listener-backed `MTLSharedEvent` wrapper and shared `USER_INTERACTIVE` listener.
//! - [`pipeline`]: process-wide `PipelineCache` (`MTL4Compiler` + `MTL4Archive`) and `MTLLibrary` helpers.
//! - [`m41`]: Metal 4.1 feature switches (`PORT_METAL41*`) and selector-checked helpers.
//! - [`gpucapture`]: programmatic `.gputrace` capture (`AW2_GPU_CAPTURE`).
//! - [`recipes`]: shared deduplicated `records.p2m` writer, manifest discovery, and portable backend hook registry.
#![cfg(any(target_os = "macos", target_os = "ios"))]

pub mod device;
pub mod gpucapture;
pub mod lifecycle;
pub mod m41;
pub mod pipeline;
pub mod recipes;
pub mod sync;
pub mod upload;

pub use device::{device, AppleGpuProfile, Device};
