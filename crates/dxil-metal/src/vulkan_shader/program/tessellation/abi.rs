use super::*;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::{BTreeMap, BTreeSet};

pub const SCHEMA: &str = "vulkan-tessellation/v2";
pub const STATE: usize = 0;
pub const VERTICES: usize = 1;
pub const PATCHES: usize = 2;
pub const FACTORS: usize = 3;
pub const FIRST_RESOURCE: u32 = 4;
pub const MAX_POINTS: u32 = 32;
pub const MAX_LEVEL: usize = 64;

fn abi() -> Value {
    json!({
        "host": "metal4_mesh_draw",
        "device": {"minimum_family":"Apple7", "library":"metal4.0", "math":["-fno-fast-math","-ffp-contract=off"]},
        "topology": "patch_list",
        "domain_origin": "upper_left",
        "viewport": "positive_height_position_y_negated_by_mesh",
        "max_points": MAX_POINTS, "max_level": MAX_LEVEL,
        "limits": {"max_location":31, "max_buffer":30, "max_texture":127, "max_sampler":15,
                    "addressing":"u32 indices including last slot, buffer lengths also subject to device limits"},
        "stages": {"control":"kernel", "evaluation":"object function that counts primitives, then mesh function that subdivides and evaluates",
                    "pair":"merge matching modes, require domain, order, spacing and output_points"},
        "link_probe": "rasterizing pipeline without color attachments or fragment",
        "render": "caller supplies matching fragment and attachments, sample count, viewport, front face and culling",
        "factor_format": "half",
        "factor_stride_bytes":{"triangle":8,"quad":12,"isoline":4},
        "factor_order": {"triangle":["outer0","outer1","outer2","inner0"],
                         "quad":["outer0","outer1","outer2","outer3","inner0","inner1"],
                         "isoline":["outer0","outer1"]},
        "buffers": {"state":STATE, "assembled_vertices":VERTICES, "patches":PATCHES, "factors":FACTORS},
        "control_buffers":{"read":["state","assembled_vertices"],"write":["patches","factors"]},
        "evaluation_buffers":{"object":["state","factors"],"mesh":["state","patches"]},
        "state_u32": ["input_points","output_points","point_slots","patch_slots","edges","clockwise","spacing","reserved"],
        "slot": "little endian float4, 16 bytes, components from x, unused lanes ignored",
        "point_record": "position at 0, location n at n+1",
        "patch_record": "raw outer at 0, raw inner at 1, patch location n at n+2, then output_points point records",
        "widths": "point and patch slot counts are one past the highest producer slot, minimum 1 and 2 respectively",
        "assembled": "patches in primitive ID order, input_points consecutive records per patch using control input width",
        "commands": "1D dispatch of one group per assembled patch, threads_per_patch threads, make writes visible to object and mesh stages, draw one object threadgroup per patch",
        "varyings": "float components at user(locN), perspective center",
        "resources": "per-stage arguments at slot of kind, descriptor [set,binding] or null push, combined shares one Vulkan descriptor, zero offsets, original uniform/push bytes padded to bytes, normalized float-sampled 2D views with matching sampler state",
        "specialization": "resolved 32-bit payloads, no Metal function constants",
        "requires": "single view, one instance per submission, no downstream geometry, no aliasing with writable buffers, source accesses in bounds and visible, no robustness emulation",
        "unspecified": "source poison and unwritten components have no guaranteed value, undef_instructions is a count only",
    })
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Domain {
    Triangle,
    Quad,
    Isoline,
}
impl Domain {
    pub fn code(self) -> u32 {
        match self {
            Self::Triangle => 0,
            Self::Quad => 1,
            Self::Isoline => 2,
        }
    }
    pub fn edges(self) -> u32 {
        match self {
            Self::Triangle => 3,
            Self::Quad => 4,
            Self::Isoline => 2,
        }
    }
    pub fn factor_bytes(self) -> usize {
        match self {
            Self::Triangle => 8,
            Self::Quad => 12,
            Self::Isoline => 4,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Order {
    Cw,
    Ccw,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Spacing {
    #[default]
    Equal,
    FractionalEven,
    FractionalOdd,
}

impl Spacing {
    pub fn code(self) -> u32 {
        match self {
            Self::Equal => 0,
            Self::FractionalEven => 1,
            Self::FractionalOdd => 2,
        }
    }
}

/// Absent modes must come from the companion. `spacing` is omitted when `Equal`
/// and `point_mode` is omitted when `false` so existing equal-spacing triangle/quad
/// symbols and ABI JSON stay byte-for-byte identical.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Modes {
    pub domain: Option<Domain>,
    pub order: Option<Order>,
    pub equal_spacing: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub spacing: Option<Spacing>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub point_mode: bool,
    pub output_points: Option<u32>,
}
impl Modes {
    pub fn effective_spacing(self) -> Spacing {
        self.spacing.unwrap_or(Spacing::Equal)
    }

    pub(super) fn merge(self, other: Self) -> Result<Self> {
        fn agree<T: Copy + Eq>(a: Option<T>, b: Option<T>, name: &str) -> Result<Option<T>> {
            if a.is_some() && b.is_some() && a != b {
                return Err(invalid(format!("conflicting tessellation {name}")));
            }
            Ok(a.or(b))
        }
        let sp_a = self
            .spacing
            .or(self.equal_spacing.then_some(Spacing::Equal));
        let sp_b = other
            .spacing
            .or(other.equal_spacing.then_some(Spacing::Equal));
        let merged_sp = agree(sp_a, sp_b, "spacing")?;
        Ok(Self {
            domain: agree(self.domain, other.domain, "domains")?,
            order: agree(self.order, other.order, "winding")?,
            equal_spacing: merged_sp == Some(Spacing::Equal),
            spacing: match merged_sp {
                None | Some(Spacing::Equal) => None,
                other => other,
            },
            point_mode: self.point_mode || other.point_mode,
            output_points: agree(self.output_points, other.output_points, "output sizes")?,
        })
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Semantic {
    Position,
    Location(u32),
    Patch(u32),
    Outer,
    Inner,
    Invocation,
    Primitive,
    PatchVertices,
    TessCoord,
}
impl Semantic {
    pub fn point_slot(self) -> Option<u32> {
        match self {
            Self::Position => Some(0),
            Self::Location(n) => n.checked_add(1),
            _ => None,
        }
    }
    pub fn patch_slot(self) -> Option<u32> {
        match self {
            Self::Outer => Some(0),
            Self::Inner => Some(1),
            Self::Patch(n) => n.checked_add(2),
            _ => None,
        }
    }
}

/// Active fields. User data and positions are f32, invocation/primitive/count
/// are 32-bit integers. `points` is the declared capacity. The live point
/// count comes from `Draw::state`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Field {
    pub semantic: Semantic,
    pub components: u32,
    pub points: Option<u32>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ResourceKind {
    Uniform,
    Storage,
    Push,
    Texture2d,
    StorageImage2d,
    Sampler,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Resource {
    pub kind: ResourceKind,
    /// Original [set, binding]. Absent only for push constants.
    pub descriptor: Option<[u32; 2]>,
    pub combined: bool,
    pub slot: u32,
    /// Padded Metal allocation size for buffers. Zero for opaque handles.
    pub bytes: u32,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub writable: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct StageLayout {
    pub source_sha256: String,
    pub entry: String,
    pub modes: Modes,
    pub inputs: Vec<Field>,
    pub outputs: Vec<Field>,
    pub resources: Vec<Resource>,
    pub specialization: BTreeMap<u32, u32>,
    /// Original OpUndef count. Conditional or missing writes can also be unspecified.
    pub undef_instructions: u32,
    /// One for serial control, OutputVertices for a cooperating group, zero for evaluation.
    pub threads_per_patch: u32,
}

fn point_slots(fields: &[Field]) -> u32 {
    fields
        .iter()
        .filter_map(|f| f.semantic.point_slot())
        .max()
        .unwrap_or(0)
        .saturating_add(1)
}
fn patch_slots(fields: &[Field]) -> u32 {
    1 + fields
        .iter()
        .filter_map(|f| f.semantic.patch_slot())
        .max()
        .unwrap_or(1)
        .max(1)
}

impl StageLayout {
    // Include the ABI version and all stage-specific facts in the symbol.
    // Serialize typed fields and ordered maps directly. Generic JSON object
    // iteration order can vary with Cargo feature unification on the reader.
    fn export(&self, name: &str, kind: FunctionKind) -> Function {
        let bytes = serde_json::to_vec(&(SCHEMA, self)).expect("serializable stage layout");
        let suffix = crate::hash::hash128(&bytes);
        Function {
            name: format!("pf_tess_{name}_{suffix:032x}"),
            kind,
        }
    }

    pub fn control_function(&self) -> Function {
        self.export("control", FunctionKind::Kernel)
    }
    pub fn object_function(&self) -> Function {
        self.export("object", FunctionKind::Object)
    }
    pub fn mesh_function(&self) -> Function {
        self.export("mesh", FunctionKind::Mesh)
    }
    pub fn compute_eval_function(&self) -> Function {
        self.export("evaluate_cs", FunctionKind::Kernel)
    }
    pub fn fetch_function(&self) -> Function {
        self.export("fetch", FunctionKind::Vertex)
    }

    /// User outputs `(location, components)`.
    pub fn locations(&self) -> impl Iterator<Item = (u32, u32)> + '_ {
        self.outputs.iter().filter_map(|f| match f.semantic {
            Semantic::Location(n) => Some((n, f.components)),
            _ => None,
        })
    }

    /// Slots of one output point record and of the patch header.
    pub(super) fn output_slots(&self) -> (u32, u32) {
        (point_slots(&self.outputs), patch_slots(&self.outputs))
    }

    /// Packed `(src_slot, dst_word, lanes)` mapping and total word stride shared by
    /// `compute_eval_function` and `fetch_function` for standalone Metal 4 tessellation.
    pub fn fetch_fields(&self) -> (Vec<(u32, u32, u32)>, u32) {
        let mut fields = vec![(0u32, 0u32, 4u32)];
        let mut word = 4u32;
        let mut locs: Vec<(u32, u32)> = self.locations().collect();
        locs.sort_by_key(|&(n, _)| n);
        for (loc, comps) in locs {
            fields.push((loc + 1, word, comps));
            word += comps;
        }
        (fields, word)
    }

    pub fn input_slots(&self) -> u32 {
        point_slots(&self.inputs)
    }

    pub(super) fn check(&self, control: bool) -> Result<()> {
        use Semantic::*;
        if self.source_sha256.len() != 64
            || !self
                .source_sha256
                .bytes()
                .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
            || self.entry.is_empty()
            || self.entry.contains('\0')
        {
            return Err(invalid("invalid tessellation source identity"));
        }
        if self
            .modes
            .output_points
            .is_some_and(|n| !(1..=MAX_POINTS).contains(&n))
        {
            return Err(unsupported("tessellation output point count outside 1..32"));
        }
        if control {
            let n = self
                .modes
                .output_points
                .ok_or_else(|| unsupported("control requires OutputVertices"))?;
            if self.threads_per_patch != 1 && self.threads_per_patch != n {
                return Err(invalid("control group width"));
            }
        } else if self.modes.domain.is_none() || self.threads_per_patch != 0 {
            return Err(unsupported(
                "evaluation requires a triangle, quad, or isoline domain",
            ));
        }
        for (input, fields) in [(true, &self.inputs), (false, &self.outputs)] {
            let mut seen = BTreeSet::new();
            for &Field {
                semantic: s,
                components: n,
                points,
            } in fields
            {
                let valid = match s {
                    Position => n == 4,
                    Location(l) => l < 32 && (1..=4).contains(&n),
                    Patch(l) => control != input && l < 32 && (1..=4).contains(&n),
                    Outer => control != input && n == 4,
                    Inner => control != input && n == 2,
                    Invocation => input && control && n == 1,
                    Primitive | PatchVertices => input && n == 1,
                    TessCoord => input && !control && n == 3,
                };
                let array = s.point_slot().is_some() && (control || input);
                if !valid
                    || !seen.insert(s)
                    || array != points.is_some()
                    || points.is_some_and(|p| !(1..=MAX_POINTS).contains(&p))
                    || control && !input && array && points != self.modes.output_points
                {
                    return Err(unsupported(format!(
                        "invalid or unsupported tessellation field {s:?}"
                    )));
                }
            }
            if !input
                && (control
                    && (!seen.contains(&Outer)
                        || (self.modes.domain != Some(Domain::Isoline) && !seen.contains(&Inner)))
                    || !control && !seen.contains(&Position))
            {
                return Err(unsupported(
                    "missing active tessellation levels or evaluation Position",
                ));
            }
        }
        let mut slots = BTreeSet::new();
        let mut ids = BTreeSet::new();
        for r in &self.resources {
            use ResourceKind::*;
            let (space, ok) = match r.kind {
                Uniform | Storage | Push => (
                    0,
                    (FIRST_RESOURCE..31).contains(&r.slot) && r.bytes > 0 && !r.combined,
                ),
                Texture2d | StorageImage2d => (1, r.slot < 128 && r.bytes == 0),
                Sampler => (2, r.slot < 16 && r.bytes == 0),
            };
            if !ok
                || (r.kind == Push) != r.descriptor.is_none()
                || !slots.insert((space, r.slot))
                || !ids.insert((r.kind, r.descriptor))
            {
                return Err(unsupported(format!("invalid Metal resource {r:?}")));
            }
        }
        Ok(())
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Interface {
    schema: String,
    abi: Value,
    pub control: Option<StageLayout>,
    pub evaluation: Option<StageLayout>,
}

/// Checked dispatch/draw dimensions, offsets and minimum allocation sizes.
/// All fields count bytes except the u32 words in state, slot counts,
/// patch_count and threads_per_patch.
#[derive(Clone, Copy, Debug)]
pub struct Draw {
    pub state: [u32; 8],
    pub patch_count: u32,
    pub threads_per_patch: u32,
    pub mesh_threads: u32,
    pub input_slots: u32,
    pub vertex_bytes: usize,
    pub patch_bytes: usize,
    pub factor_bytes: usize,
    pub domain: Domain,
    pub order: Order,
    pub spacing: Spacing,
    pub point_mode: bool,
}

impl Interface {
    pub(super) fn new(
        control: Option<StageLayout>,
        evaluation: Option<StageLayout>,
    ) -> Result<Self> {
        let result = Self {
            schema: SCHEMA.into(),
            abi: abi(),
            control,
            evaluation,
        };
        result.check()?;
        Ok(result)
    }
    pub fn parse(value: &Value) -> Result<Self> {
        let result: Self =
            serde_json::from_value(value.clone()).map_err(|e| invalid(e.to_string()))?;
        result.check()?;
        Ok(result)
    }
    /// Also works when the stages came from separate libraries.
    pub fn pair(control: &Self, evaluation: &Self) -> Result<Self> {
        control.check()?;
        evaluation.check()?;
        if control.evaluation.is_some() || evaluation.control.is_some() {
            return Err(invalid("expected single control and evaluation exports"));
        }
        Self::new(control.control.clone(), evaluation.evaluation.clone())
    }
    pub fn functions(&self) -> Vec<Function> {
        let mut out: Vec<Function> = self.control.iter().map(|c| c.control_function()).collect();
        if let Some(e) = &self.evaluation {
            out.extend([e.object_function(), e.mesh_function()]);
        }
        out
    }
    pub(super) fn check(&self) -> Result<Modes> {
        if self.schema != SCHEMA
            || self.abi != abi()
            || self.control.is_none() && self.evaluation.is_none()
        {
            return Err(invalid("unknown or empty tessellation interface"));
        }
        let mut modes = Modes::default();
        let mut descriptors = BTreeMap::new();
        for (control, stage) in [(true, &self.control), (false, &self.evaluation)] {
            let Some(s) = stage else { continue };
            s.check(control)?;
            modes = modes.merge(s.modes)?;
            for r in &s.resources {
                if let Some(key) = r.descriptor {
                    let kind = if r.combined { None } else { Some(r.kind) };
                    if descriptors.insert(key, kind).is_some_and(|old| old != kind) {
                        return Err(unsupported(format!("incompatible descriptor {key:?}")));
                    }
                }
            }
        }
        if let (Some(c), Some(e)) = (&self.control, &self.evaluation) {
            let need_order = modes.domain != Some(Domain::Isoline);
            if (!modes.equal_spacing && modes.spacing.is_none())
                || (need_order && modes.order.is_none())
            {
                return Err(invalid("pair lacks spacing or winding"));
            }
            for field in &e.inputs {
                if field.semantic.point_slot().is_none() && field.semantic.patch_slot().is_none() {
                    continue;
                }
                if !c
                    .outputs
                    .iter()
                    .any(|o| o.semantic == field.semantic && o.components == field.components)
                    || field
                        .points
                        .is_some_and(|p| p < modes.output_points.unwrap())
                {
                    return Err(unsupported(format!("unmatched evaluation input {field:?}")));
                }
            }
        }
        Ok(modes)
    }

    /// Assemble complete, non-indexed patch lists first, in primitive order.
    /// Use one submission per instance so PrimitiveId restarts at zero.
    pub fn draw(&self, patch_count: u32, input_points: u32) -> Result<Draw> {
        let modes = self.check()?;
        let (Some(c), Some(e)) = (&self.control, &self.evaluation) else {
            return Err(unsupported("patch draw requires both stages"));
        };
        if modes.point_mode && !e.modes.point_mode {
            return Err(unsupported(
                "evaluation exported before its companion declared PointMode",
            ));
        }
        if patch_count == 0
            || !(1..=MAX_POINTS).contains(&input_points)
            || c.inputs
                .iter()
                .any(|f| f.points.is_some_and(|p| p < input_points))
        {
            return Err(invalid(
                "empty patch list or incompatible input point count",
            ));
        }
        let domain = modes.domain.unwrap();
        let out = modes.output_points.unwrap();
        let (point, patch) = c.output_slots();
        let order = modes.order.unwrap_or(Order::Ccw);
        let spacing = modes.effective_spacing();
        // Shader indices are u32. Check the full span before byte scaling.
        let bytes = |stride: u32, unit: usize| {
            patch_count
                .checked_mul(stride)
                .and_then(|n| (n as usize).checked_mul(unit))
                .ok_or_else(|| invalid("patch buffer size overflow"))
        };
        Ok(Draw {
            state: [
                input_points,
                out,
                point,
                patch,
                domain.edges(),
                u32::from(order == Order::Cw),
                spacing.code(),
                0,
            ],
            patch_count,
            threads_per_patch: c.threads_per_patch,
            mesh_threads: e.meshlets().threads,
            input_slots: c.input_slots(),
            vertex_bytes: bytes(input_points * c.input_slots(), 16)?,
            patch_bytes: bytes(patch + out * point, 16)?,
            factor_bytes: bytes(domain.factor_bytes() as u32 / 2, 2)?,
            domain,
            order,
            spacing,
            point_mode: modes.point_mode,
        })
    }
}
