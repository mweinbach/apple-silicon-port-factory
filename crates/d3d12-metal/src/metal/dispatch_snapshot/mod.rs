//! One opt-in, self-contained direct compute dispatch. The recording code only
//! runs with PORT_D3D12_DISPATCH_CAPTURE set before device creation. See the
//! d3d12-replay README for the file contract, CLI and supported subset.

mod array_uav;
mod axis;
mod capture;
mod codec;
mod compat;
mod cube;
mod execute;
mod inactive;
mod plan;
mod slice;
mod transfer;
mod validate;

use super::m41::ComputeSchedulingOpts;
pub use super::resource::{BufferViewKey, ViewKey};
use crate::types::ResourceDesc;
pub(super) use capture::resolve_sampler;
pub(crate) use capture::{
    armed, begin, clear_recording, commit, forget_heap, forget_resource, note_indirect, record_descriptor,
    record_heap, record_pipeline, record_resource, record_variant, record_view,
};
pub use capture::{slots, wait_for_capture};
pub use compat::{compare_compat, compare_resource, CompatReport, CompatTolerance, ResourceDiff};
use dxil_metal::{CompiledShader, FunctionConstant, ShaderStage, StageInfo};
pub(super) use execute::registering_native_replay;
pub use execute::{execute, execute_native, GpuInterval, Layout, SampleComparison, TimedReplay};
pub use plan::{binding_plan, Slot, Source};

/// Combined staging budget, including pitched texture rows and the two images.
const MAX_STAGING: usize = 2 << 30;
// A large descriptor table can reference many independent allocations.
// Keep the previous per-image limit when budgeting for the complete table.
const MAX_IMAGE: usize = 256 << 20;
const MAX_SLOTS: usize = 65536;
// Allow a full 16-bit selector plus the dispatch's other bindings. Keep
// separate limits for resource images, constants and compact linear roots.
const MAX_BINDINGS: usize = 2 * MAX_SLOTS;
const MAX_HEAP_ENTRIES: u32 = 1 << 20;
const ENTRY: usize = dxil_metal::runtime::DESCRIPTOR_TABLE_ENTRY_SIZE;

/// An exact library and the compute specialization inputs used by the runtime.
/// Ordinary reflected function constants get the runtime's zero defaults.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Kernel {
    pub metallib: Vec<u8>,
    pub entry: String,
    pub threads: [u32; 3],
    pub needs_constants: bool,
    pub constants: Vec<FunctionConstant>,
    pub tbuf_masks: (u64, u64),
}

impl Kernel {
    /// A compatible kernel without function constants.
    pub fn new(metallib: Vec<u8>, entry: impl Into<String>, threads: [u32; 3]) -> Self {
        Self {
            metallib,
            entry: entry.into(),
            threads,
            needs_constants: false,
            constants: Vec::new(),
            tbuf_masks: (0, 0),
        }
    }

    pub fn from_compiled(shader: &CompiledShader, masks: (u64, u64)) -> Result<Self, String> {
        if shader.producer.is_native() || shader.native_bindings.is_some() {
            return Err("native shaders require execute_native with their binding requirements".into());
        }
        Self::from_shader(shader, masks)
    }

    fn from_shader(shader: &CompiledShader, masks: (u64, u64)) -> Result<Self, String> {
        let StageInfo::Compute { threadgroup_size } = shader.reflection.info else {
            return Err("expected compute reflection".into());
        };
        if shader.stage != ShaderStage::Compute {
            return Err("expected compute shader".into());
        }
        Ok(Self {
            metallib: shader.metallib.clone(),
            entry: shader.function_name.clone(),
            threads: threadgroup_size,
            needs_constants: shader.reflection.needs_function_constants,
            constants: shader.reflection.function_constants.clone(),
            tbuf_masks: masks,
        })
    }

    fn validate(&self) -> Result<(), String> {
        if !self.metallib.starts_with(b"MTLB") || self.entry.is_empty() || self.entry.contains('\0') {
            return Err("missing or invalid Metal library/entry".into());
        }
        let [x, y, z] = self.threads;
        if self.threads.contains(&0) || x.saturating_mul(y).saturating_mul(z) > 1024 || z > 64 {
            return Err(format!("invalid threadgroup {:?}", self.threads));
        }
        if self.constants.len() > MAX_SLOTS {
            return Err("too many function constants".into());
        }
        let mut names = std::collections::HashSet::new();
        for c in &self.constants {
            // Only fixed-size numeric Metal constants supported by the runtime's
            // zero-default and typed-buffer mask specialization.
            let mask = matches!(
                c.name.as_str(),
                dxil_metal::air_tbuf::TBUF_READ_MASK_FC_NAME
                    | dxil_metal::air_tbuf::TBUF_WRITE_MASK_FC_NAME
                    | dxil_metal::native_dxil::PF_SPEC_NON_NULL_FC_NAME
                    | dxil_metal::native_dxil::PF_SPEC_NULL_FC_NAME
            );
            let spec_flags = c.name == dxil_metal::native_dxil::PF_SPEC_FLAGS_FC_NAME;
            if !matches!(c.ty, 3..=56 | 81..=88 | 121..=124)
                || (mask && c.ty != 85)
                || (spec_flags && c.ty != dxil_metal::native_dxil::PF_SPEC_FLAGS_MTL_TYPE)
                || c.name.is_empty()
                || c.name.contains('\0')
                || !names.insert(&c.name)
            {
                return Err(format!("unsupported or duplicate function constant {c:?}"));
            }
        }
        Ok(())
    }
}

/// Provenance of the actual bound PSO. Recipe keys match the portable manifest.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Identity {
    pub recipe: u128,
    pub shader: u128,
    pub device_key: u128,
    pub device: String,
    pub pin_tg: bool,
    pub immutable: bool,
    pub scheduling: ComputeSchedulingOpts,
    pub specialization_generation: u64,
    pub dispatch_index: u64,
}

/// A placement interval in a capture-local heap. Distinct overlapping
/// allocations cannot be restored independently and are rejected.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Placement {
    pub heap: u32,
    pub start: u64,
    pub end: u64,
}

/// The vector index is the resource ID. Images are whole logical allocations.
/// Texture rows are tightly packed, mip-fastest within each array slice.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResourceImage {
    pub desc: ResourceDesc,
    pub placement: Option<Placement>,
    pub before: Vec<u8>,
    pub after: Vec<u8>,
}

/// A texture-buffer view may be on a separate UAV counter allocation.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BufferTexture {
    pub resource: u32,
    pub view: BufferViewKey,
}

/// Original D3D SRV/UAV creation inputs. Explicit descriptions use the ten
/// little-endian words of the D3D union, with padding and unused words zeroed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ViewDesc {
    Default,
    Explicit([u32; 10]),
}

/// The two pointer fields of the runtime's 24-byte entry are symbolic.
/// Sampler words preserve every bit of the runtime SamplerDesc, including bias.
/// A missing origin means the D3D view could not be recovered uniquely (or
/// this is a CBV). Native SRVs and UAVs require it for submission checks.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Descriptor {
    /// All 24 original bytes were zero. Only a fresh tracked slot proves
    /// untouched storage. Neither case is evidence of a typed null write.
    ZeroFixedSrv { untouched: bool },
    /// Positive creation with a different texture type in a fixed
    /// image slot. Preserve the exact original union for managed replay.
    NullOtherSrv([u32; 10]),
    /// Consecutive logical and physical entries deliberately not captured.
    /// Makes no claim about the contents or use of any of those entries.
    OmittedTextures(u32),
    /// Proven untouched storage retained by the texture selection.
    UnwrittenTexture,
    /// Explicitly created null Texture2D SRV in a partial array.
    NullTextureSrv([u32; 10]),
    /// Fully captured, explicitly written singleton Texture2D SRV. Keep
    /// the original D3D type even though the Metal entry is all zero.
    NullFixedTextureSrv([u32; 10]),
    /// Positive null creation at a fixed array UAV selection. Preserve
    /// the D3D dimension and numeric type even though no resource exists.
    NullTextureUav([u32; 10]),
    /// Untouched storage in a managed heap. Only executable under a native
    /// guard that faults if any lane actually attempts this load.
    UnwrittenRaw,
    /// A successfully created null buffer SRV. Preserve the original view
    /// description so native admission can distinguish it from a heap hole.
    NullBufferSrv([u32; 10]),
    Buffer {
        resource: u32,
        offset: u64,
        metadata: u64,
        texture: Option<BufferTexture>,
        origin: Option<ViewDesc>,
    },
    Texture {
        resource: u32,
        view: ViewKey,
        metadata: u64,
        origin: Option<ViewDesc>,
    },
    Sampler([u32; 13]),
}

impl Descriptor {
    // All three texture subset tags belong to the same declaration, even
    // in a file that retained every member but includes a hole or null.
    fn texture_subset_span(&self) -> Option<u32> {
        match self {
            Self::OmittedTextures(n) => Some(*n),
            Self::UnwrittenTexture | Self::NullTextureSrv(_) => Some(1),
            _ => None,
        }
    }
}

/// Relocations in [binding_plan] order. An omission covers its whole run.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Binding {
    /// Inline constants or an immutable sampler in the original root signature.
    Embedded,
    Root {
        resource: u32,
        offset: u64,
    },
    /// Absolute descriptor index within the bound resource or sampler heap.
    Table {
        index: u32,
        descriptor: Descriptor,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Snapshot {
    pub identity: Identity,
    pub dxil: Vec<u8>,
    pub root_signature: Vec<u8>,
    pub kernel: Kernel,
    pub groups: [u32; 3],
    /// Complete top-level argument bytes with all GPU pointer words cleared.
    pub root: Vec<u8>,
    pub bindings: Vec<Binding>,
    pub resources: Vec<ResourceImage>,
}

impl Snapshot {
    /// Count omitted registers across all runs. Validation bounds this by the heap.
    pub fn omitted_texture_slots(&self) -> u64 {
        self.bindings
            .iter()
            .map(|b| match b {
                Binding::Table { descriptor: Descriptor::OmittedTextures(n), .. } => u64::from(*n),
                _ => 0,
            })
            .sum()
    }

    pub fn unwritten_texture_slots(&self) -> usize {
        self.bindings
            .iter()
            .filter(|b| matches!(b, Binding::Table { descriptor: Descriptor::UnwrittenTexture, .. }))
            .count()
    }

    /// These files need the exact native shader and checked arguments on
    /// every submission. Indexed omissions also need a successful GPU
    /// report. Keep ordinary execution closed if the layout is malformed.
    pub fn requires_guarded_replay(&self) -> bool {
        self.requires_indexed_replay()
            || self.requires_cube_projection().unwrap_or(true)
            || self.requires_cube_array_projection().unwrap_or(true)
            || self.requires_slice_projection().unwrap_or(true)
            || self.requires_image_projection().unwrap_or(true)
            || self.null_texture_uavs() != 0
            || self.requires_array_uav_projection().unwrap_or(true)
    }

    fn requires_indexed_replay(&self) -> bool {
        self.bindings.iter().any(|b| match b {
            Binding::Table { descriptor, .. } => {
                descriptor.texture_subset_span().is_some() || matches!(descriptor, Descriptor::UnwrittenRaw)
            }
            _ => false,
        })
    }

    fn require_ordinary(&self) -> Result<(), String> {
        if self.requires_guarded_replay() {
            return Err("this snapshot requires guarded native replay".into());
        }
        Ok(())
    }

    /// Count declared registers that require guarded native execution.
    pub fn unwritten_raw_slots(&self) -> usize {
        self.bindings
            .iter()
            .filter(|b| {
                matches!(
                    b,
                    Binding::Table {
                        descriptor: Descriptor::UnwrittenRaw,
                        ..
                    }
                )
            })
            .count()
    }

    /// One location per binding. For an omission this is the first register.
    /// Slot::count always describes the complete declaration.
    pub fn slots(&self) -> Result<Vec<Slot>, String> {
        let ranges = plan::ranges(&self.dxil, &self.root_signature)?;
        let mut subset = None;
        let slots = plan::expand(&ranges, |slot, i| {
            let b = self.bindings.get(i).ok_or("incomplete capture bindings")?;
            let Binding::Table { descriptor, .. } = b else { return Ok(1) };
            let Some(n) = descriptor.texture_subset_span() else { return Ok(1) };
            let range = (slot.space, slot.first_register);
            if !slot.texture_array() || *subset.get_or_insert(range) != range {
                return Err("texture subset records require a single Texture2D SRV array".into());
            }
            Ok(n)
        })?;
        if slots.len() != self.bindings.len() {
            return Err("excess capture bindings".into());
        }
        Ok(slots)
    }

    /// Recheck even programmatically constructed snapshots before GPU work.
    pub fn validate(&self) -> Result<(), String> {
        self.validated_exclusion().map(|_| ())
    }

    fn validated_exclusion(&self) -> Result<bool, String> {
        let (pending, axis) = self.validate_metadata()?;
        for (i, r) in self.resources.iter().enumerate() {
            let len = transfer::Footprint::new(&r.desc)?.packed_size;
            if r.before.len() != len || r.after.len() != len {
                return Err(format!(
                    "resource {i} needs {len} bytes in each image, got {} and {}",
                    r.before.len(),
                    r.after.len()
                ));
            }
        }
        if let Some(proof) = &pending {
            proof.verify(self)?;
        }
        Ok(pending.is_some() || axis)
    }
}
