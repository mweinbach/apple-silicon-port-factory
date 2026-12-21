//! Check the parts of the original module that disappear when the common
//! SPIR-V reader imports the invocation bodies. That reader checks ordinary
//! instruction dataflow and memory operands. Vulkan environment validation
//! remains a prerequisite, including dynamic rules no importer can establish.

mod check;

use super::*;
use spirv::{
    BuiltIn as Bi, Capability as Cap, Decoration as D, ExecutionMode as Mode, Op,
    StorageClass as Space,
};

#[derive(Clone, Debug)]
pub(super) struct Inst {
    pub op: Op,
    pub a: Vec<u32>,
}

pub(super) struct Source<'a> {
    pub stage: Stage<'a>,
    pub model: Model,
    pub entry: u32,
    pub insts: Vec<Inst>,
    defs: BTreeMap<u32, usize>,
    decor: BTreeMap<(u32, Option<u32>, D), u32>,
    pub specs: Vec<(u32, u32)>,
    pub topology: Option<Topology>,
    pub vertices: u32,
    pub primitives: u32,
    pub payload: Option<u32>,
    pub stores: BTreeSet<u32>,
    pub ballot: bool,
    pub threads: Option<[u32; 3]>,
    pub grid_bound: Option<[u32; 3]>,
    pub warnings: Vec<String>,
    pub extended: bool,
    pub max_group: u32,
}

pub(super) fn debug(op: Op) -> bool {
    matches!(
        op,
        Op::Name
            | Op::MemberName
            | Op::Source
            | Op::SourceContinued
            | Op::SourceExtension
            | Op::ModuleProcessed
            | Op::String
            | Op::Line
            | Op::NoLine
    )
}

fn string(words: &[u32]) -> Result<String> {
    let bytes: Vec<_> = words.iter().flat_map(|w| w.to_le_bytes()).collect();
    let end = bytes
        .iter()
        .position(|&b| b == 0)
        .ok_or_else(|| invalid("unterminated literal"))?;
    if bytes.len() - end > 4 || bytes[end..].iter().any(|&b| b != 0) {
        return Err(invalid("bad literal padding"));
    }
    String::from_utf8(bytes[..end].to_vec()).map_err(|_| invalid("bad UTF-8 literal"))
}

// Keep the admissible opcodes explicit. In particular, no pointer phi, alias
// through memory, volatile operands, floating-point controls or unhandled
// stage side effects can cross the output or dispatch rewrite.
fn result_id(op: Op, a: &[u32], extended: bool) -> Result<Option<u32>> {
    use Op::*;
    match (op, a) {
        (op, _) if debug(op) => Ok(None),
        (Nop | FunctionEnd | Return | Kill | Unreachable, [])
        | (Capability | Branch | ReturnValue, [_])
        | (MemoryModel | Store | SelectionMerge | SetMeshOutputsEXT, [_, _])
        | (ControlBarrier | BranchConditional | LoopMerge, [_, _, _])
        | (BranchConditional, [_, _, _, _, _])
        | (EmitMeshTasksEXT, [_, _, _] | [_, _, _, _])
        | (Extension, [_, ..])
        | (EntryPoint | MemberDecorate, [_, _, _, ..])
        | (ExecutionMode | ExecutionModeId | Decorate, [_, _, ..]) => Ok(None),
        (ImageWrite, [_, _, _, ..]) | (MemoryBarrier, [_, _]) | (AtomicStore, [_, _, _, _])
            if extended =>
        {
            Ok(None)
        }
        (ExtInstImport, [id, ..])
        | (TypeVoid | TypeBool | Label, [id])
        | (TypeInt, [id, 32, 0 | 1])
        | (TypeFloat, [id, 32])
        | (TypeVector | TypeMatrix, [id, _, 2..=4])
        | (TypeArray | TypePointer, [id, _, _])
        | (TypeStruct | TypeFunction, [id, _, ..])
        | (TypeRuntimeArray, [id, _]) => Ok(Some(*id)),
        (TypeSampler, [id])
        | (TypeInt, [id, 8 | 16 | 64, 0 | 1])
        | (TypeFloat, [id, 16])
        | (TypeSampledImage, [id, _])
        | (TypeImage, [id, ..])
            if extended =>
        {
            Ok(Some(*id))
        }
        (
            ExtInst
            | SampledImage
            | Image
            | ImageFetch
            | ImageRead
            | ImageSampleExplicitLod
            | ImageSampleDrefExplicitLod
            | ImageSampleImplicitLod
            | ImageQuerySize
            | ImageQuerySizeLod
            | ImageQueryLevels
            | ImageQuerySamples
            | FRem
            | SDiv
            | SRem
            | SMod
            | ShiftRightArithmetic
            | FOrdNotEqual
            | FUnordEqual
            | FUnordNotEqual
            | FUnordLessThan
            | FUnordLessThanEqual
            | FUnordGreaterThan
            | FUnordGreaterThanEqual
            | VectorInsertDynamic
            | UConvert
            | SConvert
            | FConvert
            | AtomicLoad
            | AtomicExchange
            | AtomicCompareExchange
            | AtomicIAdd
            | AtomicISub
            | AtomicSMax
            | AtomicUMax
            | AtomicSMin
            | AtomicUMin
            | AtomicAnd
            | AtomicOr
            | AtomicXor
            | GroupNonUniformElect
            | GroupNonUniformAll
            | GroupNonUniformAny
            | GroupNonUniformAllEqual
            | GroupNonUniformBroadcast
            | GroupNonUniformBroadcastFirst
            | GroupNonUniformShuffle
            | GroupNonUniformShuffleXor
            | GroupNonUniformShuffleUp
            | GroupNonUniformShuffleDown
            | GroupNonUniformIAdd
            | GroupNonUniformFAdd
            | GroupNonUniformIMul
            | GroupNonUniformFMul
            | GroupNonUniformSMin
            | GroupNonUniformUMin
            | GroupNonUniformFMin
            | GroupNonUniformSMax
            | GroupNonUniformUMax
            | GroupNonUniformFMax
            | GroupNonUniformBitwiseAnd
            | GroupNonUniformBitwiseOr
            | GroupNonUniformBitwiseXor,
            [_, id, ..],
        ) if extended => Ok(Some(*id)),
        (
            ConstantTrue | ConstantFalse | SpecConstantTrue | SpecConstantFalse | ConstantNull
            | FunctionParameter,
            [_, id],
        )
        | (
            Constant | SpecConstant | Load | CopyObject | Bitcast | ConvertUToF | ConvertSToF
            | ConvertFToU | ConvertFToS | FNegate | SNegate | LogicalNot | Not | BitCount
            | Transpose,
            [_, id, _],
        )
        | (Variable, [_, id, _] | [_, id, _, _])
        | (
            Function
            | ArrayLength
            | IAdd
            | ISub
            | IMul
            | UDiv
            | UMod
            | FAdd
            | FSub
            | FMul
            | FDiv
            | MatrixTimesVector
            | VectorTimesMatrix
            | MatrixTimesMatrix
            | VectorTimesScalar
            | MatrixTimesScalar
            | Dot
            | BitwiseAnd
            | BitwiseOr
            | BitwiseXor
            | ShiftLeftLogical
            | ShiftRightLogical
            | LogicalAnd
            | LogicalOr
            | LogicalEqual
            | LogicalNotEqual
            | IEqual
            | INotEqual
            | ULessThan
            | ULessThanEqual
            | UGreaterThan
            | UGreaterThanEqual
            | SLessThan
            | SLessThanEqual
            | SGreaterThan
            | SGreaterThanEqual
            | FOrdEqual
            | FOrdLessThan
            | FOrdGreaterThan
            | FOrdLessThanEqual
            | FOrdGreaterThanEqual
            | GroupNonUniformBallot
            | VectorExtractDynamic,
            [_, id, _, _],
        )
        | (Select | GroupNonUniformBallotBitCount, [_, id, _, _, _])
        | (
            FunctionCall | ConstantComposite | SpecConstantComposite | CompositeConstruct,
            [_, id, _, ..],
        )
        | (AccessChain | InBoundsAccessChain | CompositeExtract, [_, id, _, _, ..])
        | (VectorShuffle | CompositeInsert, [_, id, _, _, _, ..]) => Ok(Some(*id)),
        (Phi, [_, id, _, _, ..]) if a.len().is_multiple_of(2) => Ok(Some(*id)),
        _ => Err(unsupported(format!("mesh Op{op:?} or its operand shape"))),
    }
}

impl<'a> Source<'a> {
    pub fn def(&self, id: u32) -> Result<&Inst> {
        self.defs
            .get(&id)
            .map(|&i| &self.insts[i])
            .ok_or_else(|| invalid(format!("missing %{id}")))
    }

    pub fn dec(&self, id: u32, member: Option<u32>, d: D) -> Option<u32> {
        self.decor.get(&(id, member, d)).copied()
    }

    pub fn builtin(&self, id: u32, member: Option<u32>) -> Result<Option<Bi>> {
        self.dec(id, member, D::BuiltIn)
            .map(|x| Bi::from_u32(x).ok_or_else(|| unsupported("unknown built-in")))
            .transpose()
    }

    pub fn ty(&self, id: u32) -> Result<u32> {
        let i = self.def(id)?;
        if i.a.first() == Some(&id) || i.a.get(1) != Some(&id) {
            return Err(invalid(format!("expected typed value %{id}")));
        }
        Ok(i.a[0])
    }

    pub fn pointer(&self, id: u32) -> Result<(Space, u32)> {
        let p = self.def(self.ty(id)?)?;
        if p.op != Op::TypePointer {
            return Err(invalid(format!("expected pointer %{id}")));
        }
        Ok((
            Space::from_u32(p.a[1]).ok_or_else(|| unsupported("unknown storage class"))?,
            p.a[2],
        ))
    }

    pub fn uint(&self) -> Result<u32> {
        self.insts
            .iter()
            .find(|i| i.op == Op::TypeInt && i.a[2] == 0)
            .map(|i| i.a[0])
            .ok_or_else(|| invalid("expected uint32 type"))
    }

    pub fn literal(&self, id: u32) -> Result<u32> {
        let i = self.def(id)?;
        if i.op != Op::Constant || self.def(i.a[0])?.op != Op::TypeInt {
            return Err(unsupported(format!("expected integer constant %{id}")));
        }
        Ok(i.a[2])
    }

    fn decorate(&mut self, id: u32, member: Option<u32>, args: &[u32]) -> Result<()> {
        let d = D::from_u32(args[0]).ok_or_else(|| unsupported("unknown decoration"))?;
        let value = match (d, &args[1..]) {
            (
                D::Block
                | D::ColMajor
                | D::NonWritable
                | D::NonReadable
                | D::Flat
                | D::NoPerspective
                | D::PerPrimitiveEXT,
                [],
            ) => 1,
            (D::RowMajor | D::NonUniform | D::Coherent | D::Restrict | D::BufferBlock | D::Invariant, [])
                if self.extended =>
            {
                1
            }
            (
                D::SpecId
                | D::Offset
                | D::ArrayStride
                | D::MatrixStride
                | D::Location
                | D::BuiltIn
                | D::DescriptorSet
                | D::Binding,
                [v],
            ) => *v,
            _ => return Err(unsupported(format!("mesh decoration {d:?} or operands"))),
        };
        if self.decor.insert((id, member, d), value).is_some() {
            return Err(invalid("duplicate decoration"));
        }
        Ok(())
    }

    pub fn read(stage: Stage<'a>) -> Result<Self> {
        Self::read_with(stage, false, MAX_GROUP)
    }

    pub fn read_with(stage: Stage<'a>, extended: bool, max_group: u32) -> Result<Self> {
        let model = stage
            .model
            .ok_or_else(|| unsupported("mesh execution model"))?;
        let entries = super::super::entries(stage.words)?;
        if entries.len() > 1 {
            return Err(unsupported("multiple entries in mesh source"));
        }
        if entries != [(Some(model), stage.entry.to_owned())] {
            return Err(invalid(
                "expected exactly the requested SPIR-V entry and model",
            ));
        }
        let fragment = model == Model::Fragment;
        if stage.entry.is_empty() || stage.words[4] != 0 || (!fragment && stage.words[1] < 0x10400)
        {
            return Err(invalid("mesh entry or SPIR-V header"));
        }
        let mut s = Self {
            stage,
            model,
            entry: 0,
            insts: Vec::new(),
            defs: BTreeMap::new(),
            decor: BTreeMap::new(),
            specs: vec![],
            topology: None,
            vertices: 0,
            primitives: 0,
            payload: None,
            stores: BTreeSet::new(),
            ballot: false,
            threads: None,
            grid_bound: None,
            warnings: vec![],
            extended,
            max_group,
        };
        let mut caps = BTreeSet::new();
        let mut modes = BTreeSet::new();
        let mut mesh_ext = false;
        let mut interfaces = BTreeSet::new();
        let mut globals = BTreeSet::new();
        let mut function = None;
        let mut functions_started = false;
        let mut block_open = false;
        let mut has_label = false;
        let mut memory = false;
        for raw in super::super::super::instructions(stage.words)? {
            let op = raw.op.ok_or_else(|| unsupported("unknown mesh opcode"))?;
            let a = raw.args();
            if !debug(op) && op != Op::Nop {
                match op {
                    Op::Function if function.is_none() => {
                        functions_started = true;
                        has_label = false;
                    }
                    Op::FunctionParameter if function.is_some() && !has_label => (),
                    Op::Label if function.is_some() && !block_open => {
                        has_label = true;
                        block_open = true;
                    }
                    Op::FunctionEnd if function.is_some() && has_label && !block_open => (),
                    Op::Function | Op::FunctionParameter | Op::Label | Op::FunctionEnd => {
                        return Err(invalid("malformed function or unterminated block"))
                    }
                    _ if functions_started && !block_open => {
                        return Err(invalid("instruction outside block"))
                    }
                    Op::Branch
                    | Op::BranchConditional
                    | Op::Return
                    | Op::ReturnValue
                    | Op::Unreachable
                    | Op::Kill
                    | Op::EmitMeshTasksEXT
                        if block_open =>
                    {
                        block_open = false
                    }
                    _ => (),
                }
            }
            if let Some(id) = result_id(op, a, extended)? {
                if id == 0 || id >= stage.words[3] || s.defs.insert(id, s.insts.len()).is_some() {
                    return Err(invalid(format!("duplicate or out of bounds result %{id}")));
                }
            }
            match op {
                Op::Capability => {
                    let c = Cap::from_u32(a[0])
                        .ok_or_else(|| unsupported("unknown mesh capability"))?;
                    let ext_cap = extended
                        && matches!(
                            c,
                            Cap::ImageQuery
                                | Cap::Sampled1D
                                | Cap::Image1D
                                | Cap::SampledCubeArray
                                | Cap::ImageCubeArray
                                | Cap::StorageImageExtendedFormats
                                | Cap::StorageImageReadWithoutFormat
                                | Cap::StorageImageWriteWithoutFormat
                                | Cap::Int8
                                | Cap::Int16
                                | Cap::Int64
                                | Cap::Float16
                                | Cap::StorageBuffer16BitAccess
                                | Cap::UniformAndStorageBuffer16BitAccess
                                | Cap::StorageBuffer8BitAccess
                                | Cap::UniformAndStorageBuffer8BitAccess
                                | Cap::GroupNonUniformVote
                                | Cap::GroupNonUniformArithmetic
                                | Cap::GroupNonUniformShuffle
                                | Cap::GroupNonUniformShuffleRelative
                                | Cap::ClipDistance
                                | Cap::CullDistance
                        );
                    if !ext_cap
                        && !matches!(
                            c,
                            Cap::Shader
                                | Cap::Matrix
                                | Cap::MeshShadingEXT
                                | Cap::GroupNonUniform
                                | Cap::GroupNonUniformBallot
                        )
                    {
                        return Err(unsupported(format!("mesh capability {c:?}")));
                    }
                    caps.insert(c);
                }
                Op::Extension => match string(a)?.as_str() {
                    "SPV_EXT_mesh_shader" => mesh_ext = true,
                    "SPV_KHR_storage_buffer_storage_class" => (),
                    "SPV_KHR_16bit_storage"
                    | "SPV_KHR_8bit_storage"
                    | "SPV_KHR_non_semantic_info"
                    | "SPV_KHR_vulkan_memory_model"
                        if extended => {}
                    other => return Err(unsupported(format!("mesh extension {other}"))),
                },
                Op::ExtInstImport if string(&a[1..])? != "GLSL.std.450" => {
                    return Err(unsupported("instruction set"))
                }
                Op::MemoryModel if !memory && a == [0, 1] => memory = true,
                Op::MemoryModel => {
                    return Err(unsupported("expected one Logical GLSL450 memory model"))
                }
                Op::EntryPoint => {
                    s.entry = a[1];
                    for &id in &a[2 + (stage.entry.len() + 1).div_ceil(4)..] {
                        if !interfaces.insert(id) {
                            return Err(invalid("duplicate interface variable"));
                        }
                    }
                }
                Op::ExecutionMode | Op::ExecutionModeId => {
                    let mode = Mode::from_u32(a[1])
                        .ok_or_else(|| unsupported("unknown mesh execution mode"))?;
                    if a[0] != s.entry
                        || !modes.insert(mode)
                        || (op == Op::ExecutionModeId) != (mode == Mode::LocalSizeId)
                    {
                        return Err(invalid("duplicate, mistyped or foreign execution mode"));
                    }
                    match (model, mode, &a[2..]) {
                        (Model::Fragment, Mode::OriginUpperLeft, []) => (),
                        (
                            Model::TaskEXT | Model::MeshEXT,
                            Mode::LocalSize | Mode::LocalSizeId,
                            [_, _, _],
                        ) => (),
                        (Model::MeshEXT, Mode::OutputVertices, [n]) => s.vertices = *n,
                        (Model::MeshEXT, Mode::OutputPrimitivesEXT, [n]) => s.primitives = *n,
                        (
                            Model::MeshEXT,
                            m @ (Mode::OutputPoints
                            | Mode::OutputLinesEXT
                            | Mode::OutputTrianglesEXT),
                            [],
                        ) => {
                            let topology = match m {
                                Mode::OutputPoints => Topology::Points,
                                Mode::OutputLinesEXT => Topology::Lines,
                                _ => Topology::Triangles,
                            };
                            if s.topology.replace(topology).is_some() {
                                return Err(invalid("conflicting mesh topologies"));
                            }
                        }
                        _ => {
                            return Err(unsupported(format!(
                                "execution mode {mode:?} on {model:?}"
                            )))
                        }
                    }
                }
                Op::Decorate => s.decorate(a[0], None, &a[1..])?,
                Op::MemberDecorate => s.decorate(a[0], Some(a[1]), &a[2..])?,
                Op::Function if function.is_none() => function = Some(a[1]),
                Op::FunctionEnd if function.is_some() => function = None,
                Op::Function | Op::FunctionEnd => return Err(invalid("function nesting")),
                Op::Variable => {
                    let space =
                        Space::from_u32(a[2]).ok_or_else(|| unsupported("storage class"))?;
                    if (space == Space::Function) != function.is_some() {
                        return Err(invalid("variable scope"));
                    }
                    if function.is_none() {
                        if a.len() != 3 {
                            return Err(unsupported("global initializer"));
                        }
                        if stage.words[1] >= 0x10400
                            || matches!(space, Space::Input | Space::Output)
                        {
                            globals.insert(a[1]);
                        }
                        match space {
                            Space::Input
                            | Space::Uniform
                            | Space::StorageBuffer
                            | Space::Private => (),
                            Space::PushConstant | Space::UniformConstant if extended => (),
                            Space::Output if model != Model::TaskEXT => (),
                            Space::Workgroup if !fragment => (),
                            Space::TaskPayloadWorkgroupEXT if !fragment => {
                                if s.payload.replace(a[1]).is_some() {
                                    return Err(invalid("multiple payloads"));
                                }
                            }
                            _ => return Err(unsupported(format!("mesh storage {space:?}"))),
                        }
                    }
                }
                Op::GroupNonUniformBallot | Op::GroupNonUniformBallotBitCount if !fragment => {
                    s.ballot = true
                }
                Op::GroupNonUniformBallot | Op::GroupNonUniformBallotBitCount => {
                    return Err(unsupported("fragment subgroup"))
                }
                Op::SetMeshOutputsEXT | Op::EmitMeshTasksEXT if function != Some(s.entry) => {
                    return Err(unsupported("mesh group instruction outside entry"))
                }
                Op::Store => {
                    s.stores.insert(a[0]);
                }
                Op::Kill if !fragment => return Err(invalid("non-fragment discard")),
                _ => (),
            }
            s.insts.push(Inst { op, a: a.to_vec() });
        }
        if !memory
            || function.is_some()
            || s.def(s.entry)?.op != Op::Function
            || interfaces != globals
        {
            return Err(invalid(
                "missing memory model, function or mismatched entry interface",
            ));
        }
        if fragment {
            if !caps.contains(&Cap::Shader) || !modes.contains(&Mode::OriginUpperLeft) {
                return Err(invalid("fragment capability or origin"));
            }
        } else if !mesh_ext
            || !caps.contains(&Cap::MeshShadingEXT)
            || (modes.contains(&Mode::LocalSize) && modes.contains(&Mode::LocalSizeId))
        {
            return Err(invalid(
                "missing EXT capability, extension or conflicting local sizes",
            ));
        }
        if s.ballot && !caps.contains(&Cap::GroupNonUniformBallot) {
            return Err(invalid("missing ballot capability"));
        }
        if model == Model::MeshEXT
            && (s.topology.is_none()
                || !(1..=256).contains(&s.vertices)
                || !(1..=512).contains(&s.primitives))
        {
            return Err(unsupported(
                "mesh topology or output maxima outside Metal limits",
            ));
        }
        s.freeze()?;
        s.check_types()?;
        if !fragment {
            s.threads = Some(s.workgroup_size()?);
        }
        s.check_dataflow()?;
        Ok(s)
    }

    // Freeze by SpecId, never by result ID. Composite sizes and every use in
    // the original body see the same effective bits. Reject unsupported ops
    // and exceptional floats before Naga can canonicalize a payload.
    fn freeze(&mut self) -> Result<()> {
        let mut supplied = BTreeMap::new();
        for &(id, bits) in self.stage.specialization {
            if supplied.insert(id, bits).is_some() {
                return Err(invalid("duplicate specialization ID"));
            }
        }
        let mut specs = BTreeMap::new();
        for n in 0..self.insts.len() {
            let i = &self.insts[n];
            if i.op == Op::SpecConstantComposite {
                self.insts[n].op = Op::ConstantComposite;
                continue;
            }
            if !matches!(
                i.op,
                Op::Constant | Op::SpecConstant | Op::SpecConstantTrue | Op::SpecConstantFalse
            ) {
                continue;
            }
            let ty_id = self.insts[n].a[0];
            let ty = self.def(ty_id)?.op;
            let boolean = matches!(i.op, Op::SpecConstantTrue | Op::SpecConstantFalse);
            if (boolean && ty != Op::TypeBool)
                || (!boolean && !matches!(ty, Op::TypeInt | Op::TypeFloat))
            {
                return Err(invalid("scalar constant type"));
            }
            let mut bits = if boolean {
                u32::from(i.op == Op::SpecConstantTrue)
            } else {
                i.a[2]
            };
            if i.op != Op::Constant {
                if let Some(id) = self.dec(i.a[1], None, D::SpecId) {
                    bits = supplied.remove(&id).unwrap_or(bits);
                    if boolean && bits > 1 {
                        return Err(invalid("expected a 0 or 1 Boolean specialization"));
                    }
                    if specs.insert(id, bits).is_some() {
                        return Err(unsupported("shared SpecId"));
                    }
                }
                let i = &mut self.insts[n];
                i.op = if boolean {
                    if bits == 0 {
                        Op::ConstantFalse
                    } else {
                        Op::ConstantTrue
                    }
                } else {
                    i.a[2] = bits;
                    Op::Constant
                };
            }
            if ty == Op::TypeFloat
                && self.def(ty_id)?.a.get(1) == Some(&32)
                && (!f32::from_bits(bits).is_finite() || bits == 0x80000000)
            {
                return Err(unsupported("exceptional float literal"));
            }
        }
        if (!self.extended && !supplied.is_empty())
            || specs.len() != self.decor.keys().filter(|k| k.2 == D::SpecId).count()
        {
            return Err(invalid("unknown or unsupported specialization ID"));
        }
        self.specs = specs.into_iter().collect();
        Ok(())
    }
}
