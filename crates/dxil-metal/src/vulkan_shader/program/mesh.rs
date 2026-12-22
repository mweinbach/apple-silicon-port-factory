//! Native Metal task (object) and mesh programs for Vulkan SPV_EXT_mesh_shader.
//!
//! See docs/design/VULKAN_MESH.md for the vulkan-mesh/v1 host contract. The
//! ordinary MoltenVK module bridge cannot consume this layout. Callers supply
//! Vulkan-validated SPIR-V and must independently satisfy its dynamic rules.

use super::{ExecutionModel as Model, Failure, Function, FunctionKind, Stage, Translation};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

#[cfg(feature = "metal")]
mod host;
mod ir;
mod lower;
mod source;
#[cfg(feature = "metal")]
pub use host::{link, pipeline, Bound, BufferSlice, Pipeline};

const SCHEMA: &str = "vulkan-mesh/v1";
const MSL: [u8; 2] = [4, 0];
const MAX_GRID: u32 = 1024;
const MAX_PAYLOAD: u32 = 16_384 - 16; // reserve Metal's mesh grid dimensions
const MAX_GROUP: u32 = 256;
const MAX_OUTPUT: u32 = 16_384;
const MAX_SHARED: u32 = 32_768;
// Apple7/8 have a 4 GB per-draw payload + geometry budget. Even charging
// both full 16 KiB maxima to every child, this caps the total at 2 GiB.
const MAX_MESH_GROUPS_PER_DRAW: u32 = 65_536;
const BUFFER_OFFSET_ALIGNMENT: u32 = 256;

type Result<T> = std::result::Result<T, Failure>;

fn invalid(reason: impl Into<String>) -> Failure {
    Failure::Invalid(reason.into())
}

fn unsupported(reason: impl Into<String>) -> Failure {
    Failure::Unsupported(reason.into())
}

fn check_group(size: [u32; 3], limit: u32) -> Result<u32> {
    size.into_iter()
        .try_fold(1u32, u32::checked_mul)
        .filter(|&n| n > 0 && n <= limit)
        .ok_or_else(|| {
            unsupported(format!(
                "product of dimensions {size:?} outside 1..={limit}"
            ))
        })
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Topology {
    Points,
    Lines,
    Triangles,
}

impl Topology {
    fn width(self) -> u32 {
        match self {
            Self::Points => 1,
            Self::Lines => 2,
            Self::Triangles => 3,
        }
    }
}

/// Offsets, array strides and sizes are bytes. A null array count denotes
/// the runtime-sized tail of a storage block. Matrix elements are columns.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum Layout {
    Value {
        scalar: String,
        lanes: u32,
    },
    Matrix {
        columns: u32,
        rows: u32,
        stride: u32,
    },
    Array {
        count: Option<u32>,
        stride: u32,
        element: Box<Layout>,
    },
    Struct {
        bytes: u32,
        members: Vec<Member>,
    },
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Member {
    pub offset: u32,
    pub layout: Layout,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Payload {
    pub layout: Layout,
    pub allocation_bytes: u32,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Buffer {
    pub set: u32,
    pub binding: u32,
    pub metal_slot: u8,
    pub storage: bool,
    pub read: bool,
    pub write: bool,
    pub alignment: u32,
    pub minimum_bytes: u32,
    pub layout: Layout,
    /// Store the descriptor's visible length at this u32 index in the size buffer.
    pub size_word: Option<u32>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Varying {
    pub location: u32,
    pub metal_attribute: String,
    pub layout: Layout,
    pub per_primitive: bool,
    pub interpolation: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MeshOutput {
    pub topology: Topology,
    pub max_vertices: u32,
    pub max_primitives: u32,
    pub cull_primitive: bool,
    pub point_size: bool,
    pub varyings: Vec<Varying>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct StageInfo {
    pub model: u32,
    pub entry: String,
    pub source_sha256: String,
    /// Effective scalar SpecId values, including defaults, frozen before import.
    pub specialization: Vec<(u32, u32)>,
    pub threads: Option<[u32; 3]>,
    pub required_simd_width: Option<u32>,
    pub shared_bytes: u32,
    /// Object-stage dynamic threadgroup allocations, in Metal slot order.
    /// Mesh threadgroup arrays are statically allocated.
    pub object_threadgroup_lengths: Vec<u32>,
    /// A task without a source payload transports its dispatch dimensions
    /// through object memory. This scratch is private to the object stage.
    pub object_grid_scratch_bytes: u32,
    pub payload: Option<Payload>,
    pub child_grid_upper_bound: Option<[u32; 3]>,
    pub buffers: Vec<Buffer>,
    pub sizes_buffer: Option<u8>,
    pub sizes_words: u32,
    pub mesh_output: Option<MeshOutput>,
    pub fragment_inputs: Vec<Varying>,
    pub warnings: Vec<String>,
}

impl StageInfo {
    fn model(&self) -> Result<Model> {
        Model::from_u32(self.model).ok_or_else(|| invalid("unknown mesh program model"))
    }

    fn validate(&self) -> Result<()> {
        let task = self.model()? == Model::TaskEXT;
        let mesh = self.model()? == Model::MeshEXT;
        if self.entry.is_empty()
            || self.entry.contains('\0')
            || crate::vulkan_store::check_digest(&self.source_sha256).is_err()
            || !self.specialization.windows(2).all(|w| w[0].0 < w[1].0)
            || (task || mesh) != self.threads.is_some()
            || task != self.child_grid_upper_bound.is_some()
            || mesh != self.mesh_output.is_some()
            || self
                .required_simd_width
                .is_some_and(|n| n != 32 || !(task || mesh))
            || ((task || mesh) && !self.fragment_inputs.is_empty())
            || (!task && !mesh && (self.payload.is_some() || self.shared_bytes != 0))
            || self.shared_bytes > MAX_SHARED
        {
            return Err(invalid("inconsistent mesh stage facts"));
        }
        if let Some(size) = self.threads {
            check_group(size, MAX_GROUP)?;
        }
        if let Some(grid) = self.child_grid_upper_bound {
            check_child_grid(grid)?;
        }
        let scratch = if task && self.payload.is_none() {
            16
        } else {
            0
        };
        let lengths = &self.object_threadgroup_lengths;
        if self.object_grid_scratch_bytes != scratch
            || self.payload.as_ref().is_some_and(|p| {
                p.allocation_bytes == 0
                    || p.allocation_bytes > MAX_PAYLOAD
                    || !p.allocation_bytes.is_multiple_of(16)
            })
            || lengths.len() > 31
            || lengths
                .iter()
                .any(|&n| n == 0 || n > MAX_SHARED || !n.is_multiple_of(16))
            || lengths.iter().sum::<u32>() != if task { self.shared_bytes } else { 0 }
        {
            return Err(invalid("inconsistent mesh memory requirements"));
        }
        let mut slots = BTreeSet::new();
        let mut descriptors = BTreeSet::new();
        let mut words = BTreeSet::new();
        if self.sizes_buffer.is_some() != (self.sizes_words > 0) || self.sizes_words > 31 {
            return Err(invalid("inconsistent mesh size table"));
        }
        if let Some(slot) = self.sizes_buffer {
            if slot >= 31 {
                return Err(invalid("mesh size table slot"));
            }
            slots.insert(slot);
        }
        for b in &self.buffers {
            if b.metal_slot >= 31
                || !slots.insert(b.metal_slot)
                || !descriptors.insert((b.set, b.binding))
                || b.minimum_bytes == 0
                || !b.alignment.is_power_of_two()
                || b.alignment > BUFFER_OFFSET_ALIGNMENT
                || (!b.storage && (b.write || b.size_word.is_some()))
                || b.size_word
                    .is_some_and(|i| i >= self.sizes_words || !words.insert(i))
            {
                return Err(invalid("invalid or conflicting mesh descriptor"));
            }
        }
        Ok(())
    }

    // Bind the exact stage contract to its exported library symbol. This is a
    // stale metadata check. The enclosing artifact owns authentication.
    fn symbol(&self) -> Result<(String, &'static str, FunctionKind)> {
        let (entry, kind) = match self.model()? {
            Model::TaskEXT => ("vk_object", FunctionKind::Object),
            Model::MeshEXT => ("vk_mesh", FunctionKind::Mesh),
            Model::Fragment => ("vk_fragment", FunctionKind::Fragment),
            _ => return Err(unsupported("expected EXT task, mesh or fragment")),
        };
        let bytes = serde_json::to_vec(&(SCHEMA, self)).map_err(|e| invalid(e.to_string()))?;
        let namespace = format!("pf_{}", crate::vulkan_store::digest(&bytes));
        Ok((namespace, entry, kind))
    }

    fn function(&self) -> Result<Function> {
        let (ns, entry, kind) = self.symbol()?;
        Ok(Function {
            name: format!("{ns}::{entry}"),
            kind,
        })
    }

    /// Validate descriptor lengths in buffers order and construct the little-endian
    /// host size words. The host must also bound every dynamic source access.
    pub fn size_words(&self, lengths: &[u64]) -> Result<Vec<u32>> {
        if lengths.len() != self.buffers.len() || self.sizes_words > 31 {
            return Err(invalid("wrong mesh descriptor count or size table"));
        }
        let mut words = vec![0; self.sizes_words as usize];
        for (b, &n) in self.buffers.iter().zip(lengths) {
            if n < u64::from(b.minimum_bytes) {
                return Err(invalid(format!(
                    "short set {} binding {}",
                    b.set, b.binding
                )));
            }
            if let Some(index) = b.size_word {
                *words
                    .get_mut(index as usize)
                    .ok_or_else(|| invalid("size word index"))? = n
                    .try_into()
                    .map_err(|_| unsupported("descriptor length exceeds u32"))?;
            }
        }
        Ok(words)
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Interface {
    pub schema: String,
    pub metal_api: u32,
    pub min_apple_family: u32,
    pub msl: [u8; 2],
    pub fast_math: bool,
    pub fp_contract: bool,
    pub functions: Vec<String>,
    pub stages: Vec<StageInfo>,
    pub requires_object: bool,
    pub requires_mesh: bool,
    pub rasterization: bool,
    pub color0: Option<String>,
    pub positive_height_viewport_flip_y: bool,
    pub max_grid_groups: u32,
    pub max_mesh_groups_per_draw: u32,
    pub buffer_offset_alignment: u32,
    pub sample_count: u32,
    pub blend: bool,
    pub depth_stencil: bool,
    /// Dynamic conditions the supplying Vulkan host must establish. See the
    /// schema document for the meaning of each condition.
    pub host_preconditions: Vec<String>,
    pub warnings: Vec<String>,
}

fn group(models: &[Model]) -> Result<()> {
    use Model::{Fragment, MeshEXT, TaskEXT};
    match models {
        [TaskEXT]
        | [MeshEXT]
        | [TaskEXT, MeshEXT]
        | [MeshEXT, Fragment]
        | [TaskEXT, MeshEXT, Fragment] => Ok(()),
        _ => Err(unsupported(
            "expected [TaskEXT] or [TaskEXT?, MeshEXT, Fragment?] in pipeline order",
        )),
    }
}

fn check_child_grid(grid: [u32; 3]) -> Result<u32> {
    // Empty child dispatches are valid. Check each axis before multiplying.
    if grid.iter().any(|&v| v > MAX_GRID) || grid.iter().product::<u32>() > MAX_GRID {
        return Err(unsupported(format!(
            "mesh child grid {grid:?} can exceed {MAX_GRID} groups"
        )));
    }
    Ok(grid.iter().product())
}

impl Interface {
    fn new(stages: Vec<StageInfo>) -> Result<Self> {
        let models = stages
            .iter()
            .map(StageInfo::model)
            .collect::<Result<Vec<_>>>()?;
        group(&models)?;
        for stage in &stages {
            stage.validate()?;
        }
        let task = stages.iter().find(|s| s.model == Model::TaskEXT as u32);
        let mesh = stages.iter().find(|s| s.model == Model::MeshEXT as u32);
        let fragment = stages.iter().find(|s| s.model == Model::Fragment as u32);
        if let (Some(t), Some(m)) = (task, mesh) {
            if t.payload != m.payload {
                return Err(unsupported("task and mesh payload types or layouts differ"));
            }
        }
        if let (Some(m), Some(f)) = (mesh, fragment) {
            let out = m
                .mesh_output
                .as_ref()
                .ok_or_else(|| invalid("missing mesh output"))?;
            for input in &f.fragment_inputs {
                if !out.varyings.contains(input) {
                    return Err(unsupported(format!(
                        "fragment location {} has no matching mesh output",
                        input.location
                    )));
                }
            }
        }
        let mut kinds = BTreeMap::new();
        for b in stages.iter().flat_map(|s| &s.buffers) {
            if kinds
                .insert((b.set, b.binding), b.storage)
                .is_some_and(|old| old != b.storage)
            {
                return Err(unsupported("inconsistent cross-stage descriptor types"));
            }
        }
        Ok(Self {
            schema: SCHEMA.into(),
            metal_api: 4,
            min_apple_family: 7,
            msl: MSL,
            fast_math: false,
            fp_contract: false,
            functions: stages
                .iter()
                .map(|s| Ok(s.function()?.name))
                .collect::<Result<_>>()?,
            requires_object: task.is_none() && mesh.is_some_and(|m| m.payload.is_some()),
            requires_mesh: mesh.is_none(),
            rasterization: fragment.is_some(),
            color0: fragment.map(|_| "rgba8_unorm".into()),
            positive_height_viewport_flip_y: true,
            max_grid_groups: MAX_GRID,
            max_mesh_groups_per_draw: MAX_MESH_GROUPS_PER_DRAW,
            buffer_offset_alignment: BUFFER_OFFSET_ALIGNMENT,
            sample_count: 1,
            blend: false,
            depth_stencil: false,
            host_preconditions: [
                "vulkan_validated_and_specialized",
                "uniform_group_operations",
                "bounded_initialized_accesses",
                "complete_exported_records",
                "race_free_nonaliasing_buffers",
                "compatible_raster_and_primitive_order",
            ]
            .map(String::from)
            .to_vec(),
            warnings: stages.iter().flat_map(|s| s.warnings.clone()).collect(),
            stages,
        })
    }

    pub fn read(value: &serde_json::Value, functions: &[Function]) -> Result<Self> {
        let meta: Self = serde_json::from_value(value.clone())
            .map_err(|e| invalid(format!("mesh interface: {e}")))?;
        let expected = Self::new(meta.stages.clone())?;
        let declared = meta
            .stages
            .iter()
            .map(StageInfo::function)
            .collect::<Result<Vec<_>>>()?;
        if meta != expected
            || functions != declared
            || serde_json::to_value(&expected).map_err(|e| invalid(e.to_string()))? != *value
        {
            return Err(invalid("inconsistent mesh interface or library symbols"));
        }
        Ok(meta)
    }

    /// Validate a direct root grid. A zero dimension requests no work.
    pub fn check_grid(&self, grid: [u32; 3]) -> Result<()> {
        if self.requires_mesh || self.requires_object {
            return Err(unsupported("incomplete mesh program"));
        }
        if grid.contains(&0) {
            return Ok(());
        }
        let roots = check_group(grid, MAX_GRID)?;
        let children = self
            .stages
            .first()
            .and_then(|s| s.child_grid_upper_bound)
            .map(check_child_grid)
            .transpose()?
            .unwrap_or(1);
        if roots * children > MAX_MESH_GROUPS_PER_DRAW {
            return Err(unsupported("per-draw mesh grid budget"));
        }
        Ok(())
    }
}

pub(crate) struct VulkanMeshStage {
    pub msl: String,
    pub function_name: String,
    pub threads: [u32; 3],
    pub payload_bytes: u32,
    pub task_payload_bytes: u32,
    pub object_threadgroup_lengths: Vec<u32>,
    pub plan: crate::spirv_metal::BindingPlan,
    pub topology: Option<Topology>,
    pub max_vertices: u32,
    pub max_primitives: u32,
}

/// Extended single-stage translation for native `vulkan-metal` `VK_EXT_mesh_shader`
/// pipelines: allows up to `max_group` threads (1024 on Apple Silicon), push
/// constants at `push_buf`, and sampled/storage textures & samplers, while
/// leaving the strict [`translate`] (`vulkan-mesh/v1`) contract untouched.
pub(crate) fn translate_vulkan_stage(
    stage: Stage<'_>,
    push_buf: u8,
    sizes_buf: u8,
    max_group: u32,
) -> Result<VulkanMeshStage> {
    if !matches!(stage.model, Some(Model::TaskEXT | Model::MeshEXT)) {
        return Err(unsupported("expected TaskEXT or MeshEXT stage"));
    }
    let source = source::Source::read_with(stage, true, max_group)?;
    let adapted = lower::adapt(&source)?;
    ir::emit_vulkan(&source, adapted, push_buf, sizes_buf, max_group)
}

/// Export a single EXT stage or an ordered task/mesh/fragment group. Standalone
/// object and payload-consuming mesh exports retain their missing dependencies.
pub fn translate(stages: &[Stage<'_>]) -> Result<Translation> {
    let models = stages
        .iter()
        .map(|s| s.model.ok_or_else(|| unsupported("graph in mesh program")))
        .collect::<Result<Vec<_>>>()?;
    group(&models)?;
    let mut msl = String::from("#include <metal_stdlib>\n#include <simd/simd.h>\n");
    let mut info = Vec::new();
    for stage in stages {
        let source = source::Source::read(*stage)?;
        let adapted = lower::adapt(&source)?;
        let (facts, code) = ir::emit(&source, adapted)?;
        info.push(facts);
        msl.push_str(&code);
    }
    let contract = Interface::new(info)?;
    let functions = contract
        .stages
        .iter()
        .map(StageInfo::function)
        .collect::<Result<_>>()?;
    let interface = serde_json::to_value(contract).map_err(|e| invalid(e.to_string()))?;
    Ok(Translation {
        msl,
        functions,
        interface,
    })
}
