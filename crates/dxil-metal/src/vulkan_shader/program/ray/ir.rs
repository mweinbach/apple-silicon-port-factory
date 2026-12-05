//! The ray execution models, hit objects, call variables and physical pointers
//! cannot be represented by Naga's compute entry interface. Retain their
//! original IDs and types through linking. Vulkan validation is a prerequisite.
use super::*;
use spirv::Decoration as D;

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum Ty {
    Void,
    Bool,
    I32,
    U32,
    U64,
    F32,
    Vector(Id, u32),
    Matrix(Id, u32),
    Struct(Vec<Id>),
    Array(Id, u32), // zero length denotes OpTypeRuntimeArray
    Pointer(Sc, Id),
    Function(Vec<Id>),
    Scene,
    HitObject,
    Image { sampled: bool, format: u32 },
    Sampler,
    Sampled(Id),
}

#[derive(Clone, Debug)]
pub(super) struct Inst {
    pub op: Op,
    pub a: Vec<u32>,
}

impl Inst {
    pub fn result(&self) -> Option<(Id, Id)> {
        use Op::*;
        match self.op {
            Store
            | ImageWrite
            | TraceRayKHR
            | ExecuteCallableKHR
            | HitObjectTraceRayNV
            | HitObjectExecuteShaderNV
            | ReorderThreadWithHitObjectNV
            | ReorderThreadWithHintNV
            | Branch
            | BranchConditional
            | Switch
            | Return
            | ReturnValue
            | IgnoreIntersectionKHR
            | TerminateRayKHR
            | SelectionMerge
            | LoopMerge => None,
            _ => self.a.first().copied().zip(self.a.get(1).copied()),
        }
    }
}

#[derive(Default, Debug)]
pub(super) struct Block {
    pub label: Id,
    pub code: Vec<Inst>,
}

#[derive(Debug)]
pub(super) struct Func {
    pub id: Id,
    pub ret: Id,
    pub proto: Id,
    pub params: Vec<Id>,
    pub blocks: Vec<Block>,
}

#[derive(Default, Debug)]
pub(super) struct Decorations(Map<(Id, Option<u32>, D), u32>);

impl Decorations {
    fn add(&mut self, id: Id, member: Option<u32>, tag: u32, args: &[u32]) -> Result<()> {
        let d = D::from_u32(tag).ok_or_else(|| unsupported(format!("decoration {tag}")))?;
        let value = match (d, args) {
            (
                D::SpecId
                | D::ArrayStride
                | D::MatrixStride
                | D::Offset
                | D::Binding
                | D::DescriptorSet
                | D::BuiltIn
                | D::Location,
                [v],
            ) => *v,
            (
                D::RowMajor
                | D::ColMajor
                | D::Block
                | D::NonReadable
                | D::NonWritable
                | D::NonUniform
                | D::AliasedPointer
                | D::RelaxedPrecision
                | D::Volatile
                | D::Coherent,
                [],
            ) => 1,
            _ => return Err(unsupported(format!("decoration {d:?} {args:?}"))),
        };
        ensure(
            self.0.insert((id, member, d), value).is_none(),
            "duplicate decoration",
        )
    }
    pub fn get(&self, id: Id, d: D) -> Option<u32> {
        self.0.get(&(id, None, d)).copied()
    }
    pub fn member(&self, id: Id, i: u32, d: D) -> Option<u32> {
        self.0.get(&(id, Some(i), d)).copied()
    }
    pub fn need(&self, id: Id, d: D) -> Result<u32> {
        self.get(id, d)
            .ok_or_else(|| invalid(format!("missing {d:?} on %{id}")))
    }
}

#[derive(Debug)]
pub(super) struct Module {
    pub index: usize,
    pub model: Model,
    pub entry: Id,
    pub dec: Decorations,
    pub types: Map<Id, Ty>,
    pub type_order: Vec<Id>,
    pub values: Map<Id, Id>,
    pub constants: Vec<Inst>,
    pub literal: Map<Id, u32>,
    pub spec: Map<u32, u32>,
    pub globals: Map<Id, Option<Id>>,
    pub funcs: Map<Id, Func>,
    pub glsl: Set<Id>,
    pub physical: bool,
    pub capabilities: Set<Cap>,
}

fn string(words: &[u32]) -> Result<(String, &[u32])> {
    let mut bytes = Vec::new();
    for (i, word) in words.iter().enumerate() {
        let b = word.to_le_bytes();
        if let Some(n) = b.iter().position(|x| *x == 0) {
            ensure(b[n..].iter().all(|x| *x == 0), "nonzero literal padding")?;
            bytes.extend_from_slice(&b[..n]);
            return Ok((
                String::from_utf8(bytes).map_err(|_| invalid("non-UTF-8 string"))?,
                &words[i + 1..],
            ));
        }
        bytes.extend_from_slice(&b);
    }
    Err(invalid("unterminated string"))
}

fn storage(n: u32) -> Result<Sc> {
    Sc::from_u32(n).ok_or_else(|| unsupported(format!("storage class {n}")))
}

impl Module {
    pub fn ty(&self, id: Id) -> Result<&Ty> {
        self.types
            .get(&id)
            .ok_or_else(|| invalid(format!("unknown type %{id}")))
    }
    pub fn tid(&self, v: Id) -> Result<Id> {
        self.values
            .get(&v)
            .copied()
            .ok_or_else(|| invalid(format!("unknown value %{v}")))
    }
    pub fn value(&self, v: Id) -> Result<&Ty> {
        self.ty(self.tid(v)?)
    }
    pub fn ptr(&self, v: Id) -> Result<(Sc, Id)> {
        match self.value(v)? {
            Ty::Pointer(s, t) => Ok((*s, *t)),
            _ => Err(invalid(format!("%{v} is not a pointer"))),
        }
    }
    pub fn integer(&self, v: Id) -> Result<()> {
        ensure(
            matches!(self.value(v)?, Ty::I32 | Ty::U32),
            "expected 32-bit integer",
        )
    }
    pub fn constant_index(&self, v: Id) -> Result<u32> {
        self.integer(v)?;
        self.literal
            .get(&v)
            .copied()
            .ok_or_else(|| unsupported("expected constant index"))
    }
    pub fn has(&self, op: Op) -> bool {
        self.funcs
            .values()
            .flat_map(|f| &f.blocks)
            .flat_map(|b| &b.code)
            .any(|i| i.op == op)
    }

    pub fn parse(index: usize, stage: &Stage<'_>) -> Result<Self> {
        let model = stage
            .model
            .ok_or_else(|| unsupported("ray stage requires execution model"))?;
        ensure(
            matches!(
                model,
                RayGenerationKHR
                    | MissKHR
                    | ClosestHitKHR
                    | AnyHitKHR
                    | IntersectionKHR
                    | CallableKHR
            ),
            "non-ray execution model",
        )?;
        ensure(
            super::super::entries(stage.words)? == [(Some(model), stage.entry.to_owned())],
            "expected exactly the selected ray entry",
        )?;
        ensure(
            matches!(stage.words[1], 0x10400 | 0x10500 | 0x10600) && stage.words[4] == 0,
            "ray SPIR-V version or schema",
        )?;
        let mut m = Self {
            index,
            model,
            entry: 0,
            dec: Decorations::default(),
            types: Map::new(),
            type_order: vec![],
            values: Map::new(),
            constants: vec![],
            literal: Map::new(),
            spec: Map::new(),
            globals: Map::new(),
            funcs: Map::new(),
            glsl: Set::new(),
            physical: false,
            capabilities: Set::new(),
        };
        let mut specs = Map::new();
        for &(id, bits) in stage.specialization {
            ensure(specs.insert(id, bits).is_none(), "duplicate specialization")?;
        }
        let mut depths = Map::new();
        let mut extensions = Set::new();
        let mut iface = Set::new();
        let mut ids = Set::new();
        let mut forwards = Set::new();
        let mut memory = false;
        let mut current: Option<Func> = None;
        let mut define = |id| {
            ensure(
                id != 0 && id < stage.words[3] && ids.insert(id),
                format!("duplicate or out-of-bound ID %{id}"),
            )
        };
        for raw in super::super::super::instructions(stage.words)? {
            use Op::*;
            let op = raw.op.ok_or_else(|| unsupported("unknown ray opcode"))?;
            let a = raw.args();
            if matches!((op, a), (Nop | NoLine, []) | (Line, [_, _, _])) {
                continue;
            }
            if let Some(f) = current.as_mut() {
                match (op, a) {
                    (FunctionEnd, []) => {
                        let f = current.take().unwrap();
                        m.funcs.insert(f.id, f);
                    }
                    (FunctionParameter, &[t, v]) if f.blocks.is_empty() => {
                        define(v)?;
                        m.ty(t)?;
                        m.values.insert(v, t);
                        f.params.push(v);
                    }
                    (Label, &[id]) => {
                        define(id)?;
                        f.blocks.push(Block {
                            label: id,
                            code: vec![],
                        });
                    }
                    _ => {
                        let block = f
                            .blocks
                            .last_mut()
                            .ok_or_else(|| invalid("missing block label"))?;
                        let inst = Inst { op, a: a.to_vec() };
                        if let Some((t, v)) = inst.result() {
                            define(v)?;
                            m.ty(t)?;
                            m.values.insert(v, t);
                        }
                        block.code.push(inst);
                    }
                }
                continue;
            }
            match (op, a) {
                (Capability, &[n]) => {
                    let c =
                        Cap::from_u32(n).ok_or_else(|| unsupported(format!("capability {n}")))?;
                    if !matches!(
                        c,
                        Cap::Shader
                            | Cap::Int64
                            | Cap::StorageImageReadWithoutFormat
                            | Cap::StorageImageWriteWithoutFormat
                            | Cap::RayQueryKHR
                            | Cap::RayTraversalPrimitiveCullingKHR
                            | Cap::RayTracingKHR
                            | Cap::ShaderNonUniform
                            | Cap::SampledImageArrayNonUniformIndexing
                            | Cap::RayTracingPositionFetchKHR
                            | Cap::PhysicalStorageBufferAddresses
                            | Cap::ShaderInvocationReorderNV
                            | Cap::RayCullMaskKHR
                    ) {
                        return Err(unsupported(format!("capability {c:?}")));
                    }
                    m.capabilities.insert(c);
                }
                (Extension, words) => {
                    let (name, tail) = string(words)?;
                    ensure(tail.is_empty(), "extension operands")?;
                    if !matches!(
                        name.as_str(),
                        "SPV_KHR_ray_tracing"
                            | "SPV_KHR_ray_query"
                            | "SPV_KHR_ray_tracing_position_fetch"
                            | "SPV_NV_shader_invocation_reorder"
                            | "SPV_EXT_descriptor_indexing"
                            | "SPV_KHR_storage_buffer_storage_class"
                            | "SPV_KHR_physical_storage_buffer"
                            | "SPV_KHR_ray_cull_mask"
                    ) {
                        return Err(unsupported(format!("extension {name}")));
                    }
                    extensions.insert(name);
                }
                (ExtInstImport, [id, words @ ..]) => {
                    ensure(
                        string(words)? == ("GLSL.std.450".into(), &[][..]),
                        "expected GLSL.std.450",
                    )?;
                    define(*id)?;
                    m.glsl.insert(*id);
                }
                (MemoryModel, &[addr @ (0 | 5348), 1]) => {
                    ensure(!memory, "duplicate memory model")?;
                    memory = true;
                    m.physical = addr == 5348;
                }
                (EntryPoint, [_, id, words @ ..]) => {
                    m.entry = *id;
                    for &v in string(words)?.1 {
                        ensure(iface.insert(v), "duplicate interface variable")?;
                    }
                }
                (
                    Source | SourceExtension | SourceContinued | Name | MemberName
                    | ModuleProcessed,
                    _,
                ) => {}
                (String, [id, ..]) => define(*id)?,
                (Decorate, [id, d, tail @ ..]) => m.dec.add(*id, None, *d, tail)?,
                (MemberDecorate, [id, i, d, tail @ ..]) => m.dec.add(*id, Some(*i), *d, tail)?,
                (TypeForwardPointer, &[id, s]) if storage(s)? == Sc::PhysicalStorageBuffer => {
                    ensure(forwards.insert(id), "duplicate forward pointer")?;
                }
                (
                    TypeVoid
                    | TypeBool
                    | TypeInt
                    | TypeFloat
                    | TypeVector
                    | TypeMatrix
                    | TypeStruct
                    | TypePointer
                    | TypeArray
                    | TypeRuntimeArray
                    | TypeFunction
                    | TypeAccelerationStructureKHR
                    | TypeHitObjectNV
                    | TypeImage
                    | TypeSampler
                    | TypeSampledImage,
                    [id, args @ ..],
                ) => {
                    define(*id)?;
                    let ty = m.parse_type(op, args)?;
                    if forwards.remove(id) {
                        ensure(
                            matches!(ty, Ty::Pointer(Sc::PhysicalStorageBuffer, _)),
                            "forward pointer mismatch",
                        )?;
                    }
                    let depth = match &ty {
                        Ty::Array(t, _)
                        | Ty::Vector(t, _)
                        | Ty::Matrix(t, _)
                        | Ty::Pointer(_, t)
                        | Ty::Sampled(t) => 1 + depths[t],
                        Ty::Struct(ids) | Ty::Function(ids) => {
                            1 + ids.iter().map(|t| depths[t]).max().unwrap_or(0)
                        }
                        _ => 0u32,
                    };
                    ensure(depth <= 24, "type nesting limit")?;
                    depths.insert(*id, depth);
                    m.types.insert(*id, ty);
                    m.type_order.push(*id);
                }
                (
                    Constant
                    | ConstantTrue
                    | ConstantFalse
                    | ConstantNull
                    | ConstantComposite
                    | Undef
                    | SpecConstant
                    | SpecConstantTrue
                    | SpecConstantFalse
                    | SpecConstantComposite
                    | SpecConstantOp,
                    [t, id, args @ ..],
                ) => {
                    define(*id)?;
                    m.ty(*t)?;
                    let mut inst = Inst { op, a: a.to_vec() };
                    let spec = matches!(op, SpecConstant | SpecConstantTrue | SpecConstantFalse);
                    if matches!(op, Constant | ConstantTrue | ConstantFalse) || spec {
                        let mut bits = match (op, m.ty(*t)?, args) {
                            (Constant | SpecConstant, Ty::I32 | Ty::U32 | Ty::F32, &[x]) => x,
                            (ConstantTrue | SpecConstantTrue, Ty::Bool, []) => 1,
                            (ConstantFalse | SpecConstantFalse, Ty::Bool, []) => 0,
                            _ => return Err(unsupported(format!("scalar {op:?}"))),
                        };
                        if spec {
                            let k = m.dec.need(*id, D::SpecId)?;
                            bits = specs.remove(&k).unwrap_or(bits);
                            ensure(
                                m.ty(*t)? != &Ty::Bool || bits <= 1,
                                "boolean specialization must be 0 or 1",
                            )?;
                            ensure(m.spec.insert(k, bits).is_none(), "duplicate SpecId")?;
                        }
                        m.literal.insert(*id, bits);
                        inst = Inst {
                            op: Constant,
                            a: vec![*t, *id, bits],
                        };
                    }
                    m.values.insert(*id, *t);
                    m.constants.push(inst);
                }
                (Variable, [t, id, s, init @ ..]) if init.len() <= 1 => {
                    define(*id)?;
                    m.values.insert(*id, *t);
                    ensure(m.ptr(*id)?.0 == storage(*s)?, "variable storage mismatch")?;
                    m.globals.insert(*id, init.first().copied());
                }
                (Function, &[ret, id, control, proto]) if control & !3 == 0 => {
                    define(id)?;
                    m.ty(ret)?;
                    current = Some(Func {
                        id,
                        ret,
                        proto,
                        params: vec![],
                        blocks: vec![],
                    });
                }
                _ => return Err(unsupported(format!("module instruction {op:?} {a:?}"))),
            }
        }
        ensure(
            memory && current.is_none() && forwards.is_empty(),
            "incomplete module",
        )?;
        ensure(
            m.capabilities.contains(&Cap::RayTracingKHR)
                && extensions.contains("SPV_KHR_ray_tracing"),
            "missing KHR ray capability or extension",
        )?;
        ensure(
            !m.physical
                || m.capabilities
                    .contains(&Cap::PhysicalStorageBufferAddresses),
            "missing physical address capability",
        )?;
        for (c, name) in [
            (
                Cap::RayTracingPositionFetchKHR,
                "SPV_KHR_ray_tracing_position_fetch",
            ),
            (
                Cap::ShaderInvocationReorderNV,
                "SPV_NV_shader_invocation_reorder",
            ),
        ] {
            ensure(
                !m.capabilities.contains(&c) || extensions.contains(name),
                format!("missing {name}"),
            )?;
        }
        ensure(specs.is_empty(), "unknown ray specialization ID")?;
        ensure(
            iface == m.globals.keys().copied().collect(),
            "single-entry interface must list all globals",
        )?;
        let mut declared_specs = Set::new();
        for &(id, member, d) in m.dec.0.keys() {
            ensure(ids.contains(&id), "decoration on unknown ID")?;
            if let Some(i) = member {
                ensure(
                    matches!(m.ty(id)?,Ty::Struct(fields) if (i as usize)<fields.len()),
                    "invalid decorated member",
                )?;
            }
            if matches!(d, D::Volatile | D::Coherent) {
                // The only source of change is a successful report. Every
                // report refreshes the shared frame word before resumption.
                if m.model != IntersectionKHR
                    || m.ptr(id)?.0 != Sc::Input
                    || m.builtin(id)? != BuiltIn::RayTmaxKHR
                {
                    return Err(unsupported("volatile or coherent memory"));
                }
            }
            if d == D::SpecId {
                let k = m.dec.need(id, d)?;
                ensure(
                    m.spec.contains_key(&k) && declared_specs.insert(k),
                    "SpecId on non-specialization",
                )?;
            }
        }
        m.check_flow()?;
        Ok(m)
    }

    fn parse_type(&self, op: Op, a: &[u32]) -> Result<Ty> {
        use Op::*;
        Ok(match (op, a) {
            (TypeVoid, []) => Ty::Void,
            (TypeBool, []) => Ty::Bool,
            (TypeInt, &[32, 0]) => Ty::U32,
            (TypeInt, &[32, 1]) => Ty::I32,
            (TypeInt, &[64, 0]) if self.capabilities.contains(&Cap::Int64) => Ty::U64,
            (TypeFloat, &[32]) => Ty::F32,
            (TypeVector, &[t, n @ 2..=4])
                if matches!(self.ty(t)?, Ty::I32 | Ty::U32 | Ty::F32 | Ty::Bool) =>
            {
                Ty::Vector(t, n)
            }
            (TypeMatrix, &[t, n @ 2..=4]) if matches!(self.ty(t)?,Ty::Vector(s,_) if self.ty(*s)?==&Ty::F32) => {
                Ty::Matrix(t, n)
            }
            (TypeStruct | TypeFunction, ids) if !ids.is_empty() => {
                for &id in ids {
                    self.ty(id)?;
                }
                if op == TypeStruct {
                    Ty::Struct(ids.to_vec())
                } else {
                    Ty::Function(ids.to_vec())
                }
            }
            (TypePointer, &[s, t]) => {
                self.ty(t)?;
                Ty::Pointer(storage(s)?, t)
            }
            (TypeArray, &[t, n]) => {
                self.ty(t)?;
                let count = self.constant_index(n)?;
                ensure((1..=4096).contains(&count), "array length outside 1..4096")?;
                Ty::Array(t, count)
            }
            (TypeRuntimeArray, &[t]) => {
                self.ty(t)?;
                Ty::Array(t, 0)
            }
            (TypeAccelerationStructureKHR, []) => Ty::Scene,
            (TypeHitObjectNV, [])
                if self.capabilities.contains(&Cap::ShaderInvocationReorderNV) =>
            {
                Ty::HitObject
            }
            (TypeImage, &[t, 1, 0 | 2, 0, 0, s @ 1..=2, format @ (0 | 1 | 2 | 4)])
                if self.ty(t)? == &Ty::F32 && (s == 2 || format == 0) =>
            {
                Ty::Image {
                    sampled: s == 1,
                    format,
                }
            }
            (TypeSampler, []) => Ty::Sampler,
            (TypeSampledImage, &[t]) if matches!(self.ty(t)?, Ty::Image { sampled: true, .. }) => {
                Ty::Sampled(t)
            }
            _ => return Err(unsupported(format!("type {op:?} {a:?}"))),
        })
    }
}
