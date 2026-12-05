//! Portable inputs shared by the Windows bridge and the offline compiler.
//! Vulkan enums, flags, formats and specialization bits retain their Vulkan
//! values. Never persist host pointers, object handles or struct padding.

use super::Failure;
use serde::{Deserialize, Serialize};

/// One compute pipeline or one complete graphics stage group, in submission
/// order. Include unused descriptors and empty sets because they affect slots.
/// The store uses the same structure with a digest in place of each module.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ProgramRequest<Module = Vec<u32>> {
    pub driver: DriverAbi,
    pub stages: Vec<StageRequest<Module>>,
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
pub struct StageRequest<Module = Vec<u32>> {
    pub stage: u32,
    /// Original SPIR-V before optimization or specialization.
    pub words: Module,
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

// MVKMSLSPIRVHeader in MoltenVK 1.4. The private compiled path forwards
// exactly codeSize - sizeof(header) bytes to newLibraryWithData:error:.
pub(crate) const MSL_SOURCE: u32 = 0x1996_0412;
pub(crate) const MSL_COMPILED: u32 = 0x1998_1215;

impl DirectStage {
    /// Exact VkShaderModuleCreateInfo.codeSize for the direct driver only.
    /// An MTLB need not end on a word boundary. The final alignment bytes
    /// belong to our u32 backing allocation and must stay out of the payload.
    pub fn code_size(&self) -> Result<usize, Failure> {
        let invalid = || Failure::Invalid("malformed direct MoltenVK envelope".into());
        let allocated = std::mem::size_of_val(self.words.as_slice());
        match self.words.first() {
            Some(&MSL_SOURCE) if self.words.len() > 1 && self.words.last().unwrap() >> 24 == 0 => {
                Ok(allocated)
            }
            Some(&MSL_COMPILED)
                if allocated >= 92 && self.words[1] == u32::from_le_bytes(*b"MTLB") =>
            {
                let len = self.words[5] as u64 | ((self.words[6] as u64) << 32);
                let size = usize::try_from(len)
                    .ok()
                    .and_then(|n| n.checked_add(4))
                    .filter(|&n| n >= 92 && n.checked_next_multiple_of(4) == Some(allocated))
                    .ok_or_else(invalid)?;
                let last = self.words.last().unwrap().to_le_bytes();
                if last[4 - (allocated - size)..].iter().any(|&b| b != 0) {
                    return Err(invalid());
                }
                Ok(size)
            }
            _ => Err(invalid()),
        }
    }
}
