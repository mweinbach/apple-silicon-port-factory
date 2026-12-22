//! Portable interface. All offsets within records are in 32-bit words.
//! Serialize with the library. The exported symbol suffix binds code and ABI.

use super::{invalid, symbol, unsupported, Function, FunctionKind, Result};
use crate::vulkan_store::{check_digest, digest};
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;

pub const SCHEMA: &str = "vulkan-geometry/v1";

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Input {
    Points,
    Lines,
    LinesAdjacency,
    Triangles,
    TrianglesAdjacency,
}

impl Input {
    pub fn vertices(self) -> u32 {
        match self {
            Self::Points => 1,
            Self::Lines => 2,
            Self::LinesAdjacency => 4,
            Self::Triangles => 3,
            Self::TrianglesAdjacency => 6,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Output {
    Points,
    LineStrip,
    TriangleStrip,
}

impl Output {
    pub fn arity(self) -> u32 {
        match self {
            Self::Points => 1,
            Self::LineStrip => 2,
            Self::TriangleStrip => 3,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Modes {
    pub input: Input,
    pub output: Output,
    pub invocations: u32,
    pub max_vertices: u32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Source {
    Vertex,
    Geometry,
    Fragment,
}

impl Source {
    pub(super) fn ns(self) -> &'static str {
        match self {
            Self::Vertex => "vs",
            Self::Geometry => "gs",
            Self::Fragment => "fs",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Semantic {
    Position,
    PointSize,
    VertexIndex,
    InstanceIndex,
    PrimitiveId,
    InvocationId,
    Location(u32),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Scalar {
    F32,
    I32,
    U32,
}

impl Scalar {
    pub(super) fn msl(self, lanes: u32) -> String {
        let base = match self {
            Self::F32 => "float",
            Self::I32 => "int",
            Self::U32 => "uint",
        };
        if lanes == 1 {
            base.into()
        } else {
            format!("{base}{lanes}")
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Interpolation {
    #[default]
    Perspective,
    Linear,
    Flat,
}

/// Enclosing type and index, after removing the outer geometry vertex axis.
/// Two aggregates can occupy identical locations and still fail to link.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub enum Axis {
    Array {
        count: u32,
        element: u32,
    },
    Struct {
        block: bool,
        count: u32,
        member: u32,
    },
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Field {
    pub semantic: Semantic,
    pub path: Vec<Axis>,
    pub scalar: Scalar,
    pub lanes: u32,
    pub interpolation: Interpolation,
    /// A never-written upstream value may only be copied to an unused
    /// varying. Such fields have no wire storage or defined numeric value.
    pub defined: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct StageInfo {
    pub stage: Source,
    pub entry: String,
    pub module_sha256: String,
    /// Effective SpecId and payload pairs, including defaults.
    pub specialization: Vec<(u32, u32)>,
    pub inputs: Vec<Field>,
    pub outputs: Vec<Field>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub enum Resource {
    Uniform {
        set: u32,
        binding: u32,
    },
    Storage {
        set: u32,
        binding: u32,
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        writable: bool,
    },
    Push,
}

impl Resource {
    pub(super) fn key(self) -> (u8, u32, u32) {
        match self {
            Self::Uniform { set, binding } => (0, set, binding),
            Self::Storage { set, binding, .. } => (1, set, binding),
            Self::Push => (2, 0, 0),
        }
    }

    pub(super) fn descriptor(self) -> Option<(u32, u32)> {
        match self {
            Self::Uniform { set, binding } | Self::Storage { set, binding, .. } => {
                Some((set, binding))
            }
            Self::Push => None,
        }
    }

    pub fn is_storage(self) -> bool {
        matches!(self, Self::Storage { .. })
    }

    pub fn is_writable(self) -> bool {
        matches!(self, Self::Storage { writable: true, .. })
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TextureKind {
    Sampled2dFloat,
    Sampled2dUint,
    Sampled2dSint,
    Storage2dFloat,
    Storage2dUint,
    Storage2dSint,
}

impl TextureKind {
    pub fn is_storage(self) -> bool {
        matches!(
            self,
            Self::Storage2dFloat | Self::Storage2dUint | Self::Storage2dSint
        )
    }

    pub(super) fn msl_scalar(self) -> &'static str {
        match self {
            Self::Sampled2dFloat | Self::Storage2dFloat => "float",
            Self::Sampled2dUint | Self::Storage2dUint => "uint",
            Self::Sampled2dSint | Self::Storage2dSint => "int",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TextureAccess {
    Sample,
    Read,
    Write,
    ReadWrite,
}

impl TextureAccess {
    pub fn is_writable(self) -> bool {
        matches!(self, Self::Write | Self::ReadWrite)
    }

    pub(super) fn merge(self, other: Self) -> Result<Self> {
        match (self, other) {
            (a, b) if a == b => Ok(a),
            (Self::Read, Self::Write)
            | (Self::Write, Self::Read)
            | (Self::ReadWrite, Self::Read | Self::Write)
            | (Self::Read | Self::Write, Self::ReadWrite) => Ok(Self::ReadWrite),
            _ => Err(unsupported("incompatible texture access across stages")),
        }
    }

    pub(super) fn msl(self) -> &'static str {
        match self {
            Self::Sample => "access::sample",
            Self::Read => "access::read",
            Self::Write => "access::write",
            Self::ReadWrite => "access::read_write",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TextureBinding {
    pub slot: u32,
    pub set: u32,
    pub binding: u32,
    pub kind: TextureKind,
    pub access: TextureAccess,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub combined: bool,
    pub stages: Vec<Source>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SamplerBinding {
    pub slot: u32,
    pub set: u32,
    pub binding: u32,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub combined: bool,
    pub stages: Vec<Source>,
}

#[derive(Default)]
pub(super) struct Resources {
    pub bindings: Vec<Binding>,
    pub textures: Vec<TextureBinding>,
    pub samplers: Vec<SamplerBinding>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BlockField {
    /// mN selects member N. [N] selects an array element or matrix column.
    pub member: String,
    pub offset_bytes: u32,
    pub scalar: Scalar,
    pub lanes: u32,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BlockView {
    pub stage: Source,
    pub fields: Vec<BlockField>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Binding {
    pub slot: u32,
    pub resource: Resource,
    pub views: Vec<BlockView>,
    /// Copy the Vulkan bytes at the final bound offset, including layout
    /// gaps. The common push image starts at Vulkan offset zero.
    pub min_bytes: u32,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub runtime_array: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Record {
    pub words: u32,
    pub fields: Vec<(u32, Field)>,
}

impl Record {
    fn pack(start: u32, fields: &[Field]) -> Self {
        let mut words = start;
        let fields = fields
            .iter()
            .filter(|f| {
                f.defined && !matches!(f.semantic, Semantic::PrimitiveId | Semantic::InvocationId)
            })
            .map(|f| {
                let offset = words;
                words += f.lanes;
                (offset, f.clone())
            })
            .collect();
        Self {
            words: words.max(1),
            fields,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Interface {
    pub schema: String,
    pub template_sha256: String,
    pub modes: Modes,
    pub stages: Vec<StageInfo>,
    pub bindings: Vec<Binding>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub textures: Vec<TextureBinding>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub samplers: Vec<SamplerBinding>,
    pub input: Record,
    pub vertex: Record,
    pub indices_per_invocation: u32,
    /// The program also exports a mesh function that assembles vertices, runs
    /// one invocation per threadgroup and feeds the same fragment function.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub mesh: bool,
    pub host: serde_json::Value,
}

fn host(render: bool, modes: Modes) -> serde_json::Value {
    use serde_json::json;
    json!({
        "metal": "4.0, safe math, contraction off, no function constants",
        "words": "little-endian u32, bit-preserving, offsets in words",
        "buffers": {"0":"assembled input", "1":"emitted vertices", "2":"absolute vertex indices", "3":"draw records"},
        "views": "4-byte aligned at offset zero, distinct resident allocations, immutable uniform bytes at final descriptor offsets and one shared compatible Vulkan push image from offset zero",
        "block_members": "mN = zero-based struct member, [N] = array element or matrix column, offsets in bytes from start of image",
        "records": "fields are [word offset, field] pairs, path lists outer to inner aggregate indices after removing the geometry vertex axis, omitted undefined fields have no storage, minimum record stride one word",
        "specialization": "effective [SpecId, u32 bits] pairs baked per source stage",
        "input_state": "validate original Vulkan program and compatible bindings, supply final converted vertex attributes including requested vertex/instance indices or post-vertex fields, in-range accesses, no tessellation effects, multiview, transform feedback or robustness substitution",
        "input_vertices_per_primitive": modes.input.vertices(),
        "dispatch": "one thread per group, grid [primitive_count * invocations,1,1], one draw instance per dispatch, primitive-major then InvocationId",
        "input_order": "Vulkan assembled primitive order after indexing and restart, consecutive vertices including adjacency",
        "vertex_word_0": "number of vertices previously emitted since the last cut or invocation start",
        "segments": "fixed per thread t, vertices from t * max_vertices records, indices from t * indices_per_invocation words, draws from t * 6 words",
        "indices": "list order with first provoking vertex, each value indexes buffer 1 in whole vertex records",
        "draw_words": ["vertexCount","instanceCount","vertexStart","baseInstance","emitted","overflow"],
        "completion": "retain residency through completion, order expansion before readers, reject GPU errors or overflow, consume only emitted vertices and vertexCount indices",
        "limits": "1..32 invocations, 1..256 vertices, 32 locations, 31 buffers, 65536 bytes per block, aggregate size 4096 and depth 32, checked u32 word counts and device buffer sizes",
        "raster": render.then(|| json!({
            "primitive": match modes.output {Output::Points=>"point",Output::LineStrip=>"line",Output::TriangleStrip=>"triangle"},
            "draw": "ascending nonindexed indirect draws from buffer 3 at 24 * thread, vertex reads buffers 1 and 2, no vertex descriptor",
            "target": "dedicated backed 2D render target, color 0 RGBA32Float, level 0, load or clear then store, sample count 1, no blending, depth, stencil or culling",
            "viewport": "full attachment, positive Vulkan height, clip Y negated at fetch, depth 0..1, fill, one-pixel lines, first provoking vertex",
            "point_size": "positive supported emitted size or fixed 1 only with a unit-point source policy",
        })),
    })
}

impl Interface {
    pub(super) fn new(
        modes: Modes,
        stages: Vec<StageInfo>,
        resources: Resources,
    ) -> Result<Self> {
        let gs = stages
            .iter()
            .find(|s| s.stage == Source::Geometry)
            .ok_or_else(|| invalid("missing stage"))?;
        let kinds: Vec<_> = stages.iter().map(|s| s.stage).collect();
        use Source::*;
        if !matches!(
            kinds.as_slice(),
            [Geometry] | [Vertex, Geometry] | [Geometry, Fragment] | [Vertex, Geometry, Fragment]
        ) {
            return Err(invalid("stage order"));
        }
        if !(1..=32).contains(&modes.invocations)
            || !(1..=256).contains(&modes.max_vertices)
            || resources.bindings.len() > 27
            || resources.textures.len() > 128
            || resources.samplers.len() > 16
        {
            return Err(unsupported("invocation, vertex or resource limit"));
        }
        let width = modes.output.arity();
        let input = Record::pack(0, &stages[0].inputs);
        let vertex = Record::pack(1, &gs.outputs);
        let render = stages.last().is_some_and(|s| s.stage == Source::Fragment);
        Ok(Self {
            schema: SCHEMA.into(),
            template_sha256: String::new(),
            modes,
            stages,
            bindings: resources.bindings,
            textures: resources.textures,
            samplers: resources.samplers,
            input,
            vertex,
            indices_per_invocation: (width * modes.max_vertices.saturating_sub(width - 1)).max(1),
            mesh: false,
            host: host(render, modes),
        })
    }

    pub fn renders(&self) -> bool {
        self.stages
            .last()
            .is_some_and(|s| s.stage == Source::Fragment)
    }

    /// The mesh function needs the vertex stage, so that no pass has to run
    /// before the render pass, and only inputs the host can assemble.
    pub(super) fn can_mesh(&self) -> bool {
        self.renders()
            && self.stages[0].stage == Source::Vertex
            && self.input.fields.iter().all(|(_, f)| {
                matches!(
                    f.semantic,
                    Semantic::Location(_) | Semantic::VertexIndex | Semantic::InstanceIndex
                )
            })
    }

    /// Primitives one invocation can emit.
    pub fn max_primitives(&self) -> u32 {
        self.indices_per_invocation / self.modes.output.arity()
    }

    /// Number of geometry invocations packed into one Metal mesh threadgroup (`1..=32`).
    /// Derived strictly from the existing `vulkan-geometry/v1` fields so the JSON schema
    /// remains unchanged.
    pub fn mesh_pack(&self) -> u32 {
        if !self.mesh || self.modes.max_vertices == 0 {
            return 1;
        }
        let max_v = self.modes.max_vertices;
        let max_p = self.max_primitives().max(1);
        let varyings = self
            .stages
            .iter()
            .filter(|s| s.stage == Source::Fragment)
            .flat_map(|s| s.inputs.iter().filter(|f| f.defined))
            .count() as u32;
        let point_size = u32::from(self.modes.output == Output::Points);
        let vert_bytes = 16u32.saturating_mul(1 + point_size + varyings);
        let per_inv_bytes = max_v
            .saturating_mul(vert_bytes)
            .saturating_add(max_p.saturating_mul(self.modes.output.arity()))
            .max(1);
        (252 / max_v)
            .min(256 / max_p)
            .min(16_384 / per_inv_bytes)
            .clamp(1, 32)
    }

    pub fn functions(&self) -> Result<Vec<Function>> {
        let mut canonical = serde_json::to_value(self).map_err(|e| invalid(e.to_string()))?;
        canonical.sort_all_objects();
        let key = digest(&serde_json::to_vec(&canonical).map_err(|e| invalid(e.to_string()))?);
        let mut kinds = vec![FunctionKind::Kernel];
        if self.renders() {
            kinds.extend([FunctionKind::Vertex, FunctionKind::Fragment]);
        }
        if self.mesh {
            kinds.push(FunctionKind::Mesh);
        }
        Ok(kinds
            .into_iter()
            .map(|kind| Function {
                name: format!("{}_{key}", symbol(kind)),
                kind,
            })
            .collect())
    }

    /// Reconstruct the wire layout and require the exact ordered export list.
    pub fn read(value: &serde_json::Value, functions: &[Function]) -> Result<Self> {
        let this: Self =
            serde_json::from_value(value.clone()).map_err(|e| invalid(e.to_string()))?;
        for s in &this.stages {
            check_digest(&s.module_sha256).map_err(|e| invalid(e.to_string()))?;
            if s.entry.contains('\0') || s.specialization.windows(2).any(|w| w[0].0 >= w[1].0) {
                return Err(invalid("invalid entry or specialization order"));
            }
            for fields in [&s.inputs, &s.outputs] {
                if fields.len() > 38
                    || fields.windows(2).any(|w| w[0].semantic >= w[1].semantic)
                    || fields.iter().any(|f| {
                        !(1..=4).contains(&f.lanes)
                            || matches!(f.semantic, Semantic::Location(32..))
                            || f.path.len() > 32
                            || f.path.iter().any(|a| match a {
                                Axis::Array { count, element } => element >= count,
                                Axis::Struct { count, member, .. } => member >= count,
                            })
                    })
                {
                    return Err(invalid("invalid record fields"));
                }
            }
        }
        let mut resources = BTreeSet::new();
        let mut buf_descs = BTreeSet::new();
        for binding in &this.bindings {
            let max_block = if binding.resource.is_storage() {
                1u32 << 28
            } else {
                65536
            };
            if binding.runtime_array && !binding.resource.is_storage() {
                return Err(invalid("runtime array requires storage buffer"));
            }
            let mut stages = BTreeSet::new();
            let mut end = 0u32;
            for view in &binding.views {
                if !stages.insert(view.stage)
                    || !this.stages.iter().any(|s| s.stage == view.stage)
                    || (view.fields.is_empty() && !binding.runtime_array)
                {
                    return Err(invalid("invalid block view"));
                }
                for f in &view.fields {
                    if f.member.is_empty()
                        || !(1..=4).contains(&f.lanes)
                        || !f.offset_bytes.is_multiple_of(4)
                        || f.offset_bytes > max_block - 4 * f.lanes
                    {
                        return Err(invalid("invalid block field"));
                    }
                    end = end.max(f.offset_bytes + 4 * f.lanes);
                }
            }
            if !resources.insert(binding.resource.key())
                || binding
                    .resource
                    .descriptor()
                    .is_some_and(|d| !buf_descs.insert(d))
            {
                return Err(invalid("invalid or aliased buffer resource"));
            }
            let bytes_ok = if binding.runtime_array {
                binding.min_bytes >= end.max(4) && binding.min_bytes <= max_block
            } else {
                end != 0 && end == binding.min_bytes
            };
            if !bytes_ok {
                return Err(invalid("invalid resource or block extent"));
            }
        }
        let mut tex_descs = BTreeSet::new();
        for (i, t) in this.textures.iter().enumerate() {
            if t.slot as usize != i
                || t.slot >= 128
                || t.stages.is_empty()
                || t.stages
                    .iter()
                    .any(|st| !this.stages.iter().any(|s| s.stage == *st))
                || buf_descs.contains(&(t.set, t.binding))
                || !tex_descs.insert((t.set, t.binding))
                || (t.kind.is_storage() && t.access == TextureAccess::Sample)
                || (!t.kind.is_storage() && t.access != TextureAccess::Sample)
            {
                return Err(invalid("invalid texture binding"));
            }
        }
        let mut smp_descs = BTreeSet::new();
        for (i, s) in this.samplers.iter().enumerate() {
            if s.slot as usize != i
                || s.slot >= 16
                || s.stages.is_empty()
                || s.stages
                    .iter()
                    .any(|st| !this.stages.iter().any(|x| x.stage == *st))
                || buf_descs.contains(&(s.set, s.binding))
                || !smp_descs.insert((s.set, s.binding))
            {
                return Err(invalid("invalid sampler binding"));
            }
        }
        let mut expected = Self::new(
            this.modes,
            this.stages.clone(),
            Resources {
                bindings: this.bindings.clone(),
                textures: this.textures.clone(),
                samplers: this.samplers.clone(),
            },
        )?;
        check_digest(&this.template_sha256).map_err(|e| invalid(e.to_string()))?;
        expected.template_sha256.clone_from(&this.template_sha256);
        if this.mesh && !this.can_mesh() {
            return Err(invalid("mesh export without assembled vertex inputs"));
        }
        expected.mesh = this.mesh;
        this.plan(1)?;
        if expected != this || this.functions()? != functions {
            return Err(invalid("interface or export mismatch"));
        }
        Ok(this)
    }

    /// Exact sizes for nonempty work. An empty draw needs no dispatch.
    pub fn plan(&self, primitives: u32) -> Result<Plan> {
        let mul = |a: u32, b: u32| {
            a.checked_mul(b)
                .ok_or_else(|| unsupported("u32 word index overflow"))
        };
        if primitives == 0 {
            return Err(invalid("skip empty draws"));
        }
        let threads = mul(primitives, self.modes.invocations)?;
        let words = [
            mul(
                mul(primitives, self.modes.input.vertices())?,
                self.input.words,
            )?,
            mul(mul(threads, self.modes.max_vertices)?, self.vertex.words)?,
            mul(threads, self.indices_per_invocation)?,
            mul(threads, 6)?,
        ];
        let mut bytes: Vec<_> = words.into_iter().map(|w| u64::from(w) * 4).collect();
        for b in &self.bindings {
            if b.slot as usize != bytes.len() || b.slot >= 31 || b.min_bytes == 0 {
                return Err(invalid("invalid resource slot or length"));
            }
            bytes.push(u64::from(b.min_bytes));
        }
        Ok(Plan { threads, bytes })
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Plan {
    pub threads: u32,
    /// Minimum byte length by Metal buffer slot.
    pub bytes: Vec<u64>,
}

impl Plan {
    pub fn check_lengths(&self, lengths: &[u64], max_buffer_length: u64) -> Result<()> {
        if lengths.len() != self.bytes.len()
            || lengths
                .iter()
                .zip(&self.bytes)
                .any(|(&n, &min)| n < min || n > max_buffer_length)
        {
            return Err(invalid("missing, short or oversized Metal buffer"));
        }
        Ok(())
    }
}
