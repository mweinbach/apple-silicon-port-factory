//! SPV_ARM_graph with the TOSA.001000.1 instruction set. One graph entry
//! becomes an ordered sequence of ordinary Metal kernels. This interface
//! requires its own host. It does not change the Vulkan device or bridge.

#[cfg(feature = "metal")]
mod device;
mod import;
mod msl;
mod ops;
mod optimize;

pub(in crate::vulkan_shader) use optimize::optimize;

use super::{Failure, Function, FunctionKind, Stage, Translation};
use crate::vulkan_store::digest;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

#[cfg(feature = "metal")]
pub use device::{link, Execution, Output, Pipeline};
pub use ops::{Operation, Rounding};

pub const SCHEMA: &str = "arm_graph/v1";
const LAYOUT: &str = "dense_row_major_little_endian";
const MATH: &str = "TOSA.001000.1/1.0.1-safe-math";
type Result<T> = std::result::Result<T, Failure>;

fn invalid(s: impl std::fmt::Display) -> Failure {
    Failure::Invalid(format!("ARM graph: {s}"))
}
fn unsupported(s: impl std::fmt::Display) -> Failure {
    Failure::Unsupported(format!("ARM graph: {s}"))
}

/// TOSA integers are signless bit strings in memory. Operators interpret
/// them as two's complement unless RESCALE specifies an unsigned endpoint.
#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum Element {
    F32,
    I8,
    I16,
    I32,
}

impl Element {
    pub fn bytes(self) -> u32 {
        match self {
            Self::I8 => 1,
            Self::I16 => 2,
            Self::I32 | Self::F32 => 4,
        }
    }

    fn fits(self, word: u32) -> bool {
        match self {
            Self::I8 => word <= 255,
            Self::I16 => word <= 65535,
            _ => true,
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Shape {
    pub element: Element,
    pub dimensions: Vec<u32>,
}

// The graph importer admits only OpTypeInt with signedness zero. The Vulkan
// compatibility table allows either integer format of the same width. TOSA
// determines the arithmetic interpretation, including unsigned endpoints.
const FORMATS: [(&str, Element); 7] = [
    ("VK_FORMAT_R32_SFLOAT", Element::F32),
    ("VK_FORMAT_R8_SINT", Element::I8),
    ("VK_FORMAT_R8_UINT", Element::I8),
    ("VK_FORMAT_R16_SINT", Element::I16),
    ("VK_FORMAT_R16_UINT", Element::I16),
    ("VK_FORMAT_R32_SINT", Element::I32),
    ("VK_FORMAT_R32_UINT", Element::I32),
];

impl Shape {
    /// Describe logical elements after the caller has staged a dense copy.
    /// The descriptor or model constant must still match the graph signature.
    pub fn from_vulkan(format: &str, dimensions: &[u32]) -> Result<Self> {
        let element = FORMATS
            .iter()
            .find_map(|&(name, element)| (name == format).then_some(element))
            .ok_or_else(|| unsupported("graph tensor format"))?;
        let shape = Self {
            element,
            dimensions: dimensions.to_vec(),
        };
        shape.bytes()?;
        Ok(shape)
    }

    fn elements(&self) -> Result<u32> {
        if self.dimensions.is_empty() || self.dimensions.len() > 32 {
            return Err(unsupported("rank outside 1..=32"));
        }
        self.dimensions.iter().try_fold(1u32, |n, &d| {
            n.checked_mul(d)
                .filter(|_| d > 0 && d <= i32::MAX as u32)
                .ok_or_else(|| invalid("empty or oversized tensor"))
        })
    }
    pub fn bytes(&self) -> Result<u32> {
        self.elements()?
            .checked_mul(self.element.bytes())
            .ok_or_else(|| unsupported("tensor exceeds 32-bit byte length"))
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum Storage {
    Input {
        index: u32,
        variable_id: u32,
        set: u32,
        binding: u32,
    },
    Output {
        index: u32,
        variable_id: u32,
        set: u32,
        binding: u32,
    },
    GraphConstant {
        constant_id: u32,
    },
    Literal {
        bits: Vec<u32>,
    },
    Temporary,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Tensor {
    pub shape: Shape,
    pub bytes: u32,
    pub storage: Storage,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Dispatch {
    pub function: String,
    pub operation: Operation,
    /// SPIR-V tensor value IDs in Metal buffer-slot order. The final
    /// tensor is the destination. A diagnostic slot, if needed, follows.
    pub buffers: Vec<u32>,
    pub threads_x: u32,
    /// A separate, initially zero u32 for each checked dispatch. A set
    /// word means this execution left TOSA's predictable integer domain.
    pub unpredictable_flag_buffer: Option<u32>,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Contract {
    pub descriptor_array_element: u32,
    pub vulkan_formats: BTreeMap<String, Element>,
    pub graph_constants: String,
    pub output_order: String,
    pub compiler_flags: Vec<String>,
    pub dispatch_order: String,
    pub grid: String,
    pub buffer_slots: String,
    pub flag: String,
}

fn contract() -> Contract {
    Contract {
        descriptor_array_element: 0,
        vulkan_formats: FORMATS.into_iter().map(|(k, v)| (k.into(), v)).collect(),
        graph_constants: "supply_dense_model_bytes_by_graph_constant_id".into(),
        output_order: "ascending_graph_output_index".into(),
        compiler_flags: vec!["-fno-fast-math".into(), "-ffp-contract=off".into()],
        dispatch_order: "listed_with_inter_dispatch_write_visibility".into(),
        grid: "threads_x_by_1_by_1".into(),
        buffer_slots: "zero_based_in_list_order_last_is_destination_distinct_allocations".into(),
        flag: "separate_zeroed_u32_per_checked_dispatch_nonzero_means_unpredictable_graph".into(),
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Interface {
    pub schema: String,
    pub source_sha256: String,
    pub entry: String,
    pub graph_id: u32,
    pub layout: String,
    pub arithmetic: String,
    pub execution: Contract,
    /// Keyed by the original SSA ID, independently of descriptor bindings
    /// and GraphConstantID. Buffers have distinct storage for the full run.
    pub tensors: BTreeMap<u32, Tensor>,
    /// Run in order, making each dispatch's writes visible to the next.
    pub dispatches: Vec<Dispatch>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Resource {
    Descriptor { set: u32, binding: u32 },
    GraphConstant(u32),
}

pub struct Input<'a> {
    pub resource: Resource,
    pub shape: &'a Shape,
    pub bytes: &'a [u8],
}

impl Interface {
    /// Bind the ABI to the function names as well as the portable record.
    /// A library for another shape, operator, constant ID or descriptor map
    /// cannot satisfy a replay by exporting a generic "main".
    fn seal(&mut self) -> Result<()> {
        if self.schema != SCHEMA
            || self.layout != LAYOUT
            || self.arithmetic != MATH
            || self.execution != contract()
            || self.graph_id == 0
            || self.dispatches.is_empty()
            || self.source_sha256.len() != 64
            || !self
                .source_sha256
                .bytes()
                .all(|c| c.is_ascii_hexdigit() && !c.is_ascii_uppercase())
        {
            return Err(invalid("unknown or incomplete execution interface"));
        }
        let mut descriptors = BTreeSet::new();
        let mut variables = BTreeSet::new();
        let mut inputs = BTreeSet::new();
        let mut outputs = BTreeSet::new();
        let mut constants = BTreeSet::new();
        let mut ready = BTreeSet::new();
        let mut used = BTreeSet::new();
        for (&id, t) in &self.tensors {
            if id == 0 || t.shape.bytes()? != t.bytes {
                return Err(invalid("tensor identity or byte length"));
            }
            let available = match &t.storage {
                Storage::Input {
                    index,
                    variable_id,
                    set,
                    binding,
                }
                | Storage::Output {
                    index,
                    variable_id,
                    set,
                    binding,
                } => {
                    let input = matches!(t.storage, Storage::Input { .. });
                    let indices = if input { &mut inputs } else { &mut outputs };
                    if *variable_id == 0
                        || !variables.insert(*variable_id)
                        || !indices.insert(*index)
                        || !descriptors.insert((*set, *binding))
                    {
                        return Err(invalid(
                            "duplicate graph interface variable, index or binding",
                        ));
                    }
                    input
                }
                Storage::GraphConstant { constant_id } => {
                    if !constants.insert(*constant_id) {
                        return Err(invalid("duplicate GraphConstantID"));
                    }
                    true
                }
                Storage::Literal { bits } => {
                    if bits.len() != t.shape.elements()? as usize
                        || bits.iter().any(|&v| !t.shape.element.fits(v))
                    {
                        return Err(invalid("inline tensor storage"));
                    }
                    true
                }
                Storage::Temporary => false,
            };
            if available {
                ready.insert(id);
            }
        }
        if outputs.is_empty()
            || !inputs.iter().copied().eq(0..inputs.len() as u32)
            || !outputs.iter().copied().eq(0..outputs.len() as u32)
        {
            return Err(invalid("incomplete graph interface indices"));
        }
        for step in &mut self.dispatches {
            let (&out, src) = step
                .buffers
                .split_last()
                .ok_or_else(|| invalid("empty dispatch"))?;
            if src.iter().any(|id| !ready.contains(id)) || !ready.insert(out) {
                return Err(invalid("undefined input or repeated destination"));
            }
            used.extend(src.iter().copied());
            let target = &self
                .tensors
                .get(&out)
                .ok_or_else(|| invalid("unknown destination"))?
                .shape;
            let args: Vec<_> = src.iter().map(|id| &self.tensors[id].shape).collect();
            let checked = step.operation.validate(&args, target)?;
            step.threads_x = target.elements()?;
            step.unpredictable_flag_buffer = checked.then_some(step.buffers.len() as u32);
            step.function.clear();
        }
        if ready.len() != self.tensors.len()
            || self
                .tensors
                .iter()
                .any(|(id, t)| !used.contains(id) && !matches!(t.storage, Storage::Output { .. }))
        {
            return Err(unsupported("unconnected graph tensor"));
        }
        let key = digest(&serde_json::to_vec(&self).map_err(invalid)?);
        for (index, step) in self.dispatches.iter_mut().enumerate() {
            step.function = format!("arm_graph_{key}_{index}");
        }
        Ok(())
    }

    pub fn functions(&self) -> Vec<Function> {
        self.dispatches
            .iter()
            .map(|s| Function {
                name: s.function.clone(),
                kind: FunctionKind::Kernel,
            })
            .collect()
    }

    pub fn parse(value: &serde_json::Value, functions: &[Function]) -> Result<Self> {
        let mut plan: Self = serde_json::from_value(value.clone()).map_err(invalid)?;
        plan.seal()?;
        if serde_json::to_value(&plan).map_err(invalid)? != *value || plan.functions() != functions
        {
            return Err(invalid(
                "dispatches, schema or functions disagree with the graph contract",
            ));
        }
        Ok(plan)
    }

    /// Validate the complete input and model data list before allocating or
    /// dispatching. The result maps original value IDs to dense bytes.
    pub fn bind<'a>(&self, inputs: &[Input<'a>]) -> Result<BTreeMap<u32, &'a [u8]>> {
        let mut supplied = BTreeMap::new();
        for input in inputs {
            if supplied.insert(input.resource, input).is_some() {
                return Err(invalid("duplicate external operand"));
            }
        }
        let mut result = BTreeMap::new();
        for (&id, tensor) in &self.tensors {
            let key = match tensor.storage {
                Storage::Input { set, binding, .. } => Resource::Descriptor { set, binding },
                Storage::GraphConstant { constant_id } => Resource::GraphConstant(constant_id),
                _ => continue,
            };
            let input = supplied
                .remove(&key)
                .ok_or_else(|| invalid(format!("missing {key:?}")))?;
            if *input.shape != tensor.shape || input.bytes.len() != tensor.bytes as usize {
                return Err(invalid(format!(
                    "element, shape or byte length for {key:?}"
                )));
            }
            result.insert(id, input.bytes);
        }
        if !supplied.is_empty() {
            return Err(invalid("unexpected external operand"));
        }
        Ok(result)
    }
}

pub fn translate(stages: &[Stage<'_>]) -> Result<Translation> {
    let [stage] = stages else {
        return Err(unsupported("expected one graph entry"));
    };
    if stage.model.is_some() || !stage.specialization.is_empty() {
        return Err(unsupported("expected an unspecialized graph"));
    }
    if super::entries(stage.words)? != [(None, stage.entry.to_owned())] {
        return Err(invalid("missing or ambiguous graph entry"));
    }
    let mut plan = import::graph(stage)?;
    plan.seal()?;
    Ok(Translation {
        msl: msl::emit(&plan),
        functions: plan.functions(),
        interface: serde_json::to_value(plan).map_err(invalid)?,
    })
}
