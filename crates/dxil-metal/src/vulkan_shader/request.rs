//! Portable inputs shared by the Windows bridge and the offline compiler.
//! Vulkan enums, flags, formats and specialization bits retain their Vulkan
//! values. Never persist host pointers, object handles or struct padding.

use serde::{Deserialize, Serialize};

/// One compute pipeline or one complete graphics stage group, in submission
/// order. Include unused descriptors and empty sets because they affect slots.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ProgramRequest {
    pub driver: DriverAbi,
    pub stages: Vec<StageRequest>,
    pub sets: Vec<Vec<Descriptor>>,
    pub pushes: Vec<PushRange>,
    pub graphics: Option<GraphicsState>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DriverAbi {
    pub version: [u32; 3],
    /// Zero selects the stock private interface.
    pub metadata_version: u32,
    pub flip_y: bool,
    pub argument_buffers: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct StageRequest {
    pub stage: u32,
    /// Original SPIR-V before optimization or specialization.
    pub words: Vec<u32>,
    pub entry: String,
    /// Pairs of constantID and the exact 32-bit payload.
    pub specialization: Vec<(u32, u32)>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Descriptor {
    pub binding: u32,
    pub kind: u32,
    pub count: u32,
    pub stages: u32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PushRange {
    pub stages: u32,
    pub offset: u32,
    pub size: u32,
}

/// The graphics interface that affects stage compilation. MoltenVK creates
/// the actual device pipeline with the guest's full fixed-function state.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct GraphicsState {
    pub topology: u32,
    pub bindings: Vec<VertexBinding>,
    pub attributes: Vec<VertexAttribute>,
    pub colors: Vec<u32>,
    pub depth: u32,
    pub stencil: u32,
    pub samples: u32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct VertexBinding {
    pub binding: u32,
    pub stride: u32,
    pub rate: u32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct VertexAttribute {
    pub location: u32,
    pub binding: u32,
    pub format: u32,
    pub offset: u32,
}

/// Everything the bridge must restore when loading a library, even when the
/// translation frontend and Apple build tools are unavailable.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DirectInfo {
    pub metal_entry: String,
    pub workgroup: Option<[u32; 3]>,
    pub sizes_buffer: Option<u32>,
    pub used_bindings: Vec<(u32, u32)>,
    pub used_attributes: Vec<u32>,
    pub rewrites: usize,
}

/// Temporary direct driver input. The first word distinguishes a live MSL
/// translation from a compiled Metal library. Never pass it to a Vulkan loader.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DirectStage {
    pub words: Vec<u32>,
    pub info: DirectInfo,
}
