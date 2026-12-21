//! Public wire types. Every offset in the argument table is in 64-bit words.
//! See README.md for the Metal resource and lifetime requirements.
use super::*;
use spirv::Decoration as D;

pub const SCHEMA: &str = "vulkan-ray/v1";
pub const MAX_DEPTH: u32 = 3;
/// Upper bound accepted by `translate_groups_with_depth` (used by `vulkan-metal`
/// for `Apple9+` pipelines requesting `maxPipelineRayRecursionDepth > 3`).
pub const MAX_EXTENDED_DEPTH: u32 = 8;
pub const PAYLOAD_WORDS: u32 = 64;
pub const ATTRIBUTE_WORDS: u32 = 8;
pub const INVOCATION_WORDS: u32 = 65 + PAYLOAD_WORDS;
const HEADER_WORDS: u32 = 9;

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Kind {
    Scene,
    Uniform,
    Storage,
    Push,
    StorageImage,
    Texture,
    Sampler,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Binding {
    /// Both absent for a stage-local push constant view.
    pub set: Option<u32>,
    pub binding: Option<u32>,
    pub kind: Kind,
    pub count: u32,
    pub word: u32,
    pub min_bytes: u32,
    /// SPIR-V Image Format. Zero denotes an unformatted float write.
    pub image_format: u32,
}

impl Binding {
    fn width(&self) -> u32 {
        if matches!(self.kind, Kind::Uniform | Kind::Storage | Kind::Push) {
            2
        } else {
            self.count
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Variable {
    pub id: u32,
    pub storage: String,
    pub builtin: Option<String>,
    pub location: Option<u32>,
    pub layout: Option<Layout>,
    /// Indices into Interface::bindings. Combined images have two entries.
    pub bindings: Vec<usize>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PhysicalView {
    /// Pointee of OpConvertUToPtr. The application supplies all reachable
    /// Metal GPU addresses via the original dataflow and final buffer views.
    pub pointer_type: u32,
    pub layout: Layout,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Entry {
    pub model: u32,
    pub entry: String,
    pub module_key: String,
    pub specialization: Map<u32, u32>,
    pub capabilities: Vec<u32>,
    pub variables: Vec<Variable>,
    pub physical_views: Vec<PhysicalView>,
    /// Maximum explicit Aligned operand, in bytes, by original pointer ID.
    /// The emitted load/store checks the effective address at each access.
    pub aligned_bytes: Map<u32, u32>,
    pub incoming: Option<Layout>,
    pub attribute: Option<Layout>,
    pub triangle_adapter: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Interface {
    pub schema: String,
    /// None selects one invocation per input frame. Some selects a full grid.
    pub groups: Option<Groups>,
    pub stages: Vec<Entry>,
    pub bindings: Vec<Binding>,
    pub argument_words: u32,
    pub record_min_bytes: Vec<u32>,
    pub physical_reads: bool,
    pub triangle_positions: bool,
    pub wire: serde_json::Value,
}

fn wire_with_depth(max_depth: u32) -> serde_json::Value {
    let mut wire: serde_json::Value = serde_json::from_str(include_str!("wire.json"))
        .expect("embedded Vulkan ray wire description");
    wire["max_nested_shader_calls"] = max_depth.into();
    wire["max_payload_words"] = PAYLOAD_WORDS.into();
    wire["max_attribute_words"] = ATTRIBUTE_WORDS.into();
    wire["invocation_stride_u32"] = INVOCATION_WORDS.into();
    wire
}

impl Module {
    fn resources(&self, id: Id, s: Sc, t: Id) -> Result<(Option<Layout>, Vec<Binding>)> {
        let key = || -> Result<_> {
            if s == Sc::PushConstant {
                return Ok((None, None));
            }
            Ok((
                Some(self.dec.need(id, D::DescriptorSet)?),
                Some(self.dec.need(id, D::Binding)?),
            ))
        };
        let make = |kind, count, min_bytes, image_format| -> Result<_> {
            let (set, binding) = key()?;
            Ok(Binding {
                set,
                binding,
                kind,
                count,
                word: 0,
                min_bytes,
                image_format,
            })
        };
        Ok(match s {
            Sc::Uniform | Sc::StorageBuffer | Sc::PushConstant | Sc::ShaderRecordBufferKHR => {
                ensure(
                    matches!(self.ty(t)?, Ty::Struct(_)) && self.dec.get(t, D::Block).is_some(),
                    "expected Block resource",
                )?;
                let layout = self.external(t)?;
                let bindings = if s == Sc::ShaderRecordBufferKHR {
                    vec![]
                } else {
                    let kind = match s {
                        Sc::Uniform => Kind::Uniform,
                        Sc::PushConstant => Kind::Push,
                        _ => Kind::Storage,
                    };
                    vec![make(kind, 1, layout.bytes()?, 0)?]
                };
                (Some(layout), bindings)
            }
            Sc::UniformConstant => {
                let (t, count) = match *self.ty(t)? {
                    Ty::Array(e, n) if n > 0 => (e, n),
                    _ => (t, 1),
                };
                ensure(count <= 128, "descriptor array limit")?;
                let mut bindings = vec![];
                match *self.ty(t)? {
                    Ty::Scene if count == 1 => bindings.push(make(Kind::Scene, 1, 72, 0)?),
                    Ty::Image {
                        sampled: false,
                        format,
                    } => bindings.push(make(Kind::StorageImage, count, 0, format)?),
                    Ty::Image { sampled: true, .. } => {
                        bindings.push(make(Kind::Texture, count, 0, 0)?)
                    }
                    Ty::Sampler => bindings.push(make(Kind::Sampler, count, 0, 0)?),
                    Ty::Sampled(_) => {
                        bindings.push(make(Kind::Texture, count, 0, 0)?);
                        bindings.push(make(Kind::Sampler, count, 0, 0)?);
                    }
                    _ => return Err(unsupported("uniform constant type")),
                }
                (None, bindings)
            }
            Sc::Input
            | Sc::Private
            | Sc::RayPayloadKHR
            | Sc::IncomingRayPayloadKHR
            | Sc::CallableDataKHR
            | Sc::IncomingCallableDataKHR
            | Sc::HitAttributeKHR => (Some(self.logical(t)?), vec![]),
            _ => return Err(unsupported(format!("global storage {s:?}"))),
        })
    }
    fn describe(&self, stage: &Stage<'_>, bindings: &mut Vec<Binding>) -> Result<Entry> {
        let mut variables = vec![];
        let mut incoming = None;
        let mut attribute = None;
        let mut record = false;
        for (&id, init) in &self.globals {
            let (s, t) = self.ptr(id)?;
            ensure(
                init.is_none() || s == Sc::Private,
                "unsupported global initializer",
            )?;
            let (layout, resources) = self.resources(id, s, t)?;
            let ordinary = matches!(self.model, RayGenerationKHR | ClosestHitKHR | MissKHR);
            let hit = matches!(self.model, ClosestHitKHR | AnyHitKHR | IntersectionKHR);
            match s {
                Sc::IncomingRayPayloadKHR | Sc::IncomingCallableDataKHR => {
                    let valid = if s == Sc::IncomingRayPayloadKHR {
                        matches!(self.model, ClosestHitKHR | MissKHR | AnyHitKHR)
                    } else {
                        self.model == CallableKHR
                    };
                    ensure(valid && incoming.is_none(), "incoming stage variable")?;
                    incoming = layout.clone();
                }
                Sc::HitAttributeKHR => {
                    ensure(
                        hit && attribute.is_none() && self.logical(t)?.words()? <= ATTRIBUTE_WORDS,
                        "hit attribute",
                    )?;
                    ensure(
                        !self.logical(t)?.has_address(),
                        "pointer-bearing hit attribute",
                    )?;
                    attribute = layout.clone();
                }
                Sc::RayPayloadKHR => ensure(ordinary, "outgoing payload stage")?,
                Sc::CallableDataKHR => ensure(
                    ordinary || self.model == CallableKHR,
                    "outgoing callable stage",
                )?,
                Sc::ShaderRecordBufferKHR => {
                    ensure(!record, "multiple shader record blocks")?;
                    record = true;
                }
                _ => {}
            }
            if matches!(
                s,
                Sc::RayPayloadKHR
                    | Sc::IncomingRayPayloadKHR
                    | Sc::CallableDataKHR
                    | Sc::IncomingCallableDataKHR
            ) {
                let ty = self.logical(t)?;
                ensure(
                    ty.words()? <= PAYLOAD_WORDS && !ty.has_address(),
                    "oversize or pointer-bearing call variable",
                )?;
            }
            let builtin = if s == Sc::Input {
                Some(format!("{:?}", self.builtin(id)?))
            } else {
                None
            };
            let mut indices = vec![];
            for resource in resources {
                let mut found = None;
                // Push constant bytes can differ between stages even at
                // overlapping offsets. Each stage gets its own final view.
                for (i, b) in bindings.iter_mut().enumerate() {
                    if resource.kind == Kind::Push {
                        continue;
                    }
                    if (b.set, b.binding) != (resource.set, resource.binding) {
                        continue;
                    }
                    ensure(b.count == resource.count, "descriptor count mismatch")?;
                    if b.kind == resource.kind {
                        ensure(
                            b.image_format == resource.image_format,
                            "storage image format mismatch",
                        )?;
                        b.min_bytes = b.min_bytes.max(resource.min_bytes);
                        found = Some(i);
                    } else {
                        ensure(
                            matches!(
                                (b.kind, resource.kind),
                                (Kind::Texture, Kind::Sampler) | (Kind::Sampler, Kind::Texture)
                            ),
                            "incompatible descriptor aliases",
                        )?;
                    }
                }
                indices.push(found.unwrap_or_else(|| {
                    bindings.push(resource);
                    bindings.len() - 1
                }));
            }
            variables.push(Variable {
                id,
                storage: format!("{s:?}"),
                builtin,
                location: self.dec.get(id, D::Location),
                layout,
                bindings: indices,
            });
        }
        if matches!(
            self.model,
            MissKHR | AnyHitKHR | ClosestHitKHR | CallableKHR
        ) {
            ensure(
                incoming.is_some(),
                "missing incoming shader call declaration",
            )?;
        }
        let mut converted = Set::new();
        let mut aligned_bytes = Map::<u32, u32>::new();
        for inst in self
            .funcs
            .values()
            .flat_map(|f| &f.blocks)
            .flat_map(|b| &b.code)
        {
            match (inst.op, inst.a.as_slice()) {
                (Op::ConvertUToPtr, [t, _, _]) => {
                    converted.insert(*t);
                }
                (Op::Load, [_, _, ptr, 2, n]) | (Op::Store, [ptr, _, 2, n]) => {
                    let current = aligned_bytes.entry(*ptr).or_default();
                    *current = (*current).max(*n);
                }
                _ => {}
            }
        }
        let mut physical_views = vec![];
        for pointer_type in converted {
            let Ty::Pointer(Sc::PhysicalStorageBuffer, t) = *self.ty(pointer_type)? else {
                return Err(invalid("converted physical pointer type"));
            };
            physical_views.push(PhysicalView {
                pointer_type,
                layout: self.external(t)?,
            });
        }
        let bytes: Vec<_> = stage.words.iter().flat_map(|w| w.to_le_bytes()).collect();
        Ok(Entry {
            model: self.model as u32,
            entry: stage.entry.to_owned(),
            module_key: format!("{:032x}", hash128(&bytes)),
            specialization: self.spec.clone(),
            capabilities: self.capabilities.iter().map(|&c| c as u32).collect(),
            variables,
            physical_views,
            aligned_bytes,
            incoming,
            attribute,
            triangle_adapter: None,
        })
    }
    pub fn builtin(&self, id: Id) -> Result<BuiltIn> {
        BuiltIn::from_u32(self.dec.need(id, D::BuiltIn)?).ok_or_else(|| unsupported("builtin"))
    }
}

fn triangle_adapter(layout: &Layout) -> Result<Option<String>> {
    let vec = |n| Layout::Vector {
        count: n,
        stride: 4,
        element: Box::new(Layout::F32),
    };
    if *layout == vec(2) {
        Ok(None)
    } else if *layout
        == (Layout::Struct {
            members: vec![(0, vec(2))],
        })
    {
        Ok(Some("single_vec2_member".into()))
    } else if *layout == vec(3) {
        Ok(Some("vec3_constant_xy_access_only".into()))
    } else {
        Err(unsupported(
            "triangle attribute must consume only float2 barycentrics",
        ))
    }
}

impl Entry {
    fn record_size(&self) -> Result<u32> {
        self.variables
            .iter()
            .find(|v| v.storage == "ShaderRecordBufferKHR")
            .and_then(|v| v.layout.as_ref())
            // A runtime array at offset zero still needs a record table.
            // Zero is reserved for records without a data declaration.
            .map(|layout| Ok(layout.bytes()?.max(4)))
            .unwrap_or(Ok(0))
    }
}

impl Interface {
    pub(super) fn build_with_depth(
        stages: &[Stage<'_>],
        modules: &[Module],
        groups: Option<&Groups>,
        max_depth: u32,
    ) -> Result<Self> {
        let mut bindings = vec![];
        let mut entries = modules
            .iter()
            .zip(stages)
            .map(|(m, s)| m.describe(s, &mut bindings))
            .collect::<Result<Vec<_>>>()?;
        let mut words = HEADER_WORDS;
        for b in &mut bindings {
            b.word = words;
            words = words
                .checked_add(b.width())
                .ok_or_else(|| unsupported("argument extent"))?;
        }
        ensure(words <= 4096, "argument table size")?;
        let positions = entries
            .iter()
            .flat_map(|s| &s.variables)
            .any(|v| v.builtin.as_deref() == Some("HitTriangleVertexPositionsKHR"));
        let mut records = vec![entries[0].record_size()?];
        if let Some(g) = groups {
            ensure(
                g.miss
                    .len()
                    .saturating_add(g.hit.len())
                    .saturating_add(g.callable.len())
                    < 65536,
                "too many records",
            )?;
            ensure(modules[0].model == RayGenerationKHR, "raygen must be first")?;
            let mut used = Set::from([0]);
            let mut mark = |i: usize, model| -> Result<()> {
                ensure(
                    modules.get(i).is_some_and(|m| m.model == model),
                    format!("record needs {model:?} at {i}"),
                )?;
                used.insert(i);
                Ok(())
            };
            for &i in &g.miss {
                mark(i, MissKHR)?;
                records.push(entries[i].record_size()?);
            }
            for h in &g.hit {
                let mut size = 0;
                if let Some(i) = h.intersection {
                    mark(i, IntersectionKHR)?;
                    ensure(!positions, "position fetch requires a triangle-only scene")?;
                    size = entries[i].record_size()?;
                }
                // An explicit zero shader group still occupies a real record.
                // Traversal accepts triangle hits and leaves the payload intact.
                // The positional API never invents this record for a missing hit.
                for (id, model) in [(h.any, AnyHitKHR), (h.closest, ClosestHitKHR)] {
                    let Some(i) = id else { continue };
                    mark(i, model)?;
                    size = size.max(entries[i].record_size()?);
                    if let Some(attr) = &entries[i].attribute {
                        if let Some(j) = h.intersection {
                            ensure(
                                entries[j].attribute.as_ref() == Some(attr),
                                "procedural attribute mismatch",
                            )?;
                        } else {
                            entries[i].triangle_adapter = triangle_adapter(attr)?;
                        }
                    }
                }
                if let (Some(a), Some(c)) = (h.any, h.closest) {
                    ensure(
                        entries[a].incoming == entries[c].incoming,
                        "hit group payload mismatch",
                    )?;
                }
                records.push(size);
            }
            for &i in &g.callable {
                mark(i, CallableKHR)?;
                records.push(entries[i].record_size()?);
            }
            ensure(used.len() == modules.len(), "unused stage")?;
            if modules.len() > 1
                && ![
                    Op::TraceRayKHR,
                    Op::HitObjectTraceRayNV,
                    Op::ExecuteCallableKHR,
                ]
                .iter()
                .any(|&op| modules[0].has(op))
            {
                return Err(unsupported(
                    "ray generation cannot reach supplied shader records",
                ));
            }
            for m in modules {
                if (m.has(Op::TraceRayKHR) || m.has(Op::HitObjectTraceRayNV))
                    && (g.miss.is_empty() || g.hit.is_empty())
                {
                    return Err(unsupported("traversal requires miss and hit records"));
                }
                if m.has(Op::ExecuteCallableKHR) && g.callable.is_empty() {
                    return Err(unsupported("missing callable table"));
                }
            }
        } else {
            let m = &modules[0];
            if [
                Op::TraceRayKHR,
                Op::HitObjectTraceRayNV,
                Op::HitObjectExecuteShaderNV,
                Op::ExecuteCallableKHR,
                Op::ReportIntersectionKHR,
            ]
            .iter()
            .any(|&op| m.has(op))
            {
                return Err(unsupported(
                    "stage needs other shader records, supply the complete group",
                ));
            }
        }
        Ok(Self {
            schema: SCHEMA.into(),
            groups: groups.cloned(),
            stages: entries,
            bindings,
            argument_words: words,
            record_min_bytes: records,
            physical_reads: modules.iter().any(|m| m.physical),
            triangle_positions: positions,
            wire: wire_with_depth(max_depth),
        })
    }
    pub(super) fn signature(&self, layout: &Layout) -> Result<usize> {
        self.stages
            .iter()
            .flat_map(|e| &e.variables)
            .position(|v| v.layout.as_ref() == Some(layout))
            .map(|i| i + 1)
            .ok_or_else(|| invalid("call variable layout"))
    }
    pub(super) fn function(&self) -> Result<Function> {
        // The kit may enable serde_json/preserve_order through another crate.
        // A round trip or reordering of object properties must keep the export.
        let mut canonical = serde_json::to_value(self).map_err(|e| invalid(e.to_string()))?;
        canonical.sort_all_objects();
        let key = hash128(&serde_json::to_vec(&canonical).map_err(|e| invalid(e.to_string()))?);
        Ok(Function {
            kind: FunctionKind::Kernel,
            name: format!("pf_vk_ray_{key:032x}"),
        })
    }
    pub fn decode(value: &serde_json::Value, functions: &[Function]) -> Result<Self> {
        Self::decode_with_depth(value, functions, MAX_DEPTH)
    }

    pub fn decode_with_depth(
        value: &serde_json::Value,
        functions: &[Function],
        max_depth: u32,
    ) -> Result<Self> {
        let plan: Self =
            serde_json::from_value(value.clone()).map_err(|e| invalid(e.to_string()))?;
        ensure(
            serde_json::to_value(&plan).map_err(|e| invalid(e.to_string()))? == *value,
            "incomplete or noncanonical interface fields",
        )?;
        ensure(
            plan.schema == SCHEMA
                && plan.wire == wire_with_depth(max_depth)
                && functions == [plan.function()?],
            "interface, layout or export mismatch",
        )?;
        Ok(plan)
    }
}
